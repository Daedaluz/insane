"""big-lama for Film Scan's Burn engine (crates/inpaint): the TorchScript model rebuilt as a plain
PyTorch module for one fixed tile size, without FFT ops. The Fourier units' rfft2/irfft2 are
matrix products with cos/sin tables and reflection padding is a gather, so the graph is only
conv, relu, matmul, gather, concat, add/mul and sigmoid, which Burn imports. Batch norms are
folded into the convolutions (the un-normalised activations reach ~2e5, past f16's 65504), and
the export is f16.

    export.py BIG_LAMA.pt check SIZE          compare with the TorchScript model on a test tile
    export.py BIG_LAMA.pt export SIZE OUT.onnx

Needs PyTorch and the onnx package; a GPU (CUDA or ROCm) for the f16 export, which runs the
model once and crawls in f16 on a CPU.
"""
import math, sys
import torch
from torch import nn

MODEL = None  # the TorchScript big-lama.pt, from the command line


def reflect_index(n, p):
    return torch.tensor(list(range(p, 0, -1)) + list(range(n)) + list(range(n - 2, n - 2 - p, -1)))


class RPad(nn.Module):
    """Reflection padding by `p` for an input of h x w, as gathers along each axis."""
    def __init__(self, p, h, w):
        super().__init__()
        self.p = p
        if p:
            self.register_buffer("iy", reflect_index(h, p), persistent=False)
            self.register_buffer("ix", reflect_index(w, p), persistent=False)

    def forward(self, x):
        if not self.p:
            return x
        return x.index_select(2, self.iy).index_select(3, self.ix)


class PadConv(nn.Module):
    """reflect-pad + conv without bias (an FFC branch); keeps the `weight` key."""
    def __init__(self, cin, cout, k, stride, pad, h, w):
        super().__init__()
        self.pad = RPad(pad, h, w)
        self.weight = nn.Parameter(torch.empty(cout, cin, k, k))
        self.bias = None
        self.stride = stride

    def forward(self, x):
        return nn.functional.conv2d(self.pad(x), self.weight, self.bias, self.stride)


class FourierUnit(nn.Module):
    """rfft2 (ortho) → 1x1 conv on (re, im) interleaved → BN → ReLU → irfft2, as matmuls."""
    def __init__(self, c, h, w):
        super().__init__()
        self.conv_layer = nn.Conv2d(2 * c, 2 * c, 1, bias=False)
        self.bn = nn.BatchNorm2d(2 * c)
        self.relu = nn.ReLU()
        kw = w // 2 + 1
        s = 1 / math.sqrt(h * w)
        hh = torch.arange(h, dtype=torch.float64)
        ah = 2 * math.pi * hh[:, None] * hh[None, :] / h                  # (h, h)
        wv, kv = torch.arange(w, dtype=torch.float64), torch.arange(kw, dtype=torch.float64)
        aw = 2 * math.pi * wv[:, None] * kv[None, :] / w                   # (w, kw)
        coef = torch.full((kw,), 2.0, dtype=torch.float64)
        coef[0] = 1
        if w % 2 == 0:
            coef[-1] = 1
        f = lambda t: t.float()[None, None]
        # forward: along w (x @ cw), then along h (ch @ .); scale folded into the w tables
        self.register_buffer("cw", f(torch.cos(aw) * s), persistent=False)
        self.register_buffer("sw", f(-torch.sin(aw) * s), persistent=False)
        self.register_buffer("ch", f(torch.cos(ah)), persistent=False)
        self.register_buffer("sh", f(torch.sin(ah)), persistent=False)
        # inverse along w: out = zr @ icw + zi @ isw (coefficients and scale folded in)
        self.register_buffer("icw", f((torch.cos(aw) * coef * s).T), persistent=False)
        self.register_buffer("isw", f((-torch.sin(aw) * coef * s).T), persistent=False)

    def forward(self, x):
        b, c, h, w = x.shape
        ar, ai = x @ self.cw, x @ self.sw                   # rfft along w: (b, c, h, kw)
        yr = self.ch @ ar + self.sh @ ai                    # fft along h, e^{-i}
        yi = self.ch @ ai - self.sh @ ar
        y = torch.stack([yr, yi], 2).reshape(b, 2 * c, h, -1)   # c0re, c0im, c1re, ...
        y = self.relu(self.bn(self.conv_layer(y)))
        y = y.reshape(b, c, 2, h, -1)
        yr, yi = y[:, :, 0], y[:, :, 1]
        zr = self.ch @ yr - self.sh @ yi                    # inverse along h, e^{+i}
        zi = self.ch @ yi + self.sh @ yr
        return zr @ self.icw + zi @ self.isw                # irfft along w


class SpectralTransform(nn.Module):
    def __init__(self, cin, cout, h, w):
        super().__init__()
        self.conv1 = nn.Sequential(nn.Conv2d(cin, cout // 2, 1, bias=False), nn.BatchNorm2d(cout // 2), nn.ReLU())
        self.fu = FourierUnit(cout // 2, h, w)
        self.conv2 = nn.Conv2d(cout // 2, cout, 1, bias=False)

    def forward(self, x):
        x = self.conv1(x)
        return self.conv2(x + self.fu(x))


class FFC(nn.Module):
    """Local/global convolution; cl/cg channels in, ol/og out (0 = branch absent)."""
    def __init__(self, cl, cg, ol, og, k, stride, pad, h, w):
        super().__init__()
        self.cg, self.og = cg, og
        self.convl2l = PadConv(cl, ol, k, stride, pad, h, w)
        if og:
            self.convl2g = PadConv(cl, og, k, stride, pad, h, w)
        if cg:
            self.convg2l = PadConv(cg, ol, k, stride, pad, h, w)
            self.convg2g = SpectralTransform(cg, og, h, w)

    def forward(self, xl, xg=None):
        l = self.convl2l(xl)
        g = self.convl2g(xl) if self.og else None
        if self.cg:
            l = l + self.convg2l(xg)
            g = g + self.convg2g(xg)
        return l, g


class FFC_BN_ACT(nn.Module):
    def __init__(self, cl, cg, ol, og, k, stride, pad, h, w):
        super().__init__()
        self.ffc = FFC(cl, cg, ol, og, k, stride, pad, h, w)
        self.bn_l, self.act_l = nn.BatchNorm2d(ol), nn.ReLU()
        if og:
            self.bn_g, self.act_g = nn.BatchNorm2d(og), nn.ReLU()

    def forward(self, xl, xg=None):
        l, g = self.ffc(xl, xg)
        l = self.act_l(self.bn_l(l))
        return (l, self.act_g(self.bn_g(g))) if g is not None else (l, None)


class Block(nn.Module):
    def __init__(self, h, w):
        super().__init__()
        self.conv1 = FFC_BN_ACT(128, 384, 128, 384, 3, 1, 1, h, w)
        self.conv2 = FFC_BN_ACT(128, 384, 128, 384, 3, 1, 1, h, w)

    def forward(self, l, g):
        a, b = self.conv1(l, g)
        a, b = self.conv2(a, b)
        return l + a, g + b


class Generator(nn.Module):
    def __init__(self, size):
        super().__init__()
        s = size
        m = {}
        m["0"] = RPad(3, s, s)
        m["1"] = FFC_BN_ACT(4, 0, 64, 0, 7, 1, 0, s + 6, s + 6)
        m["2"] = FFC_BN_ACT(64, 0, 128, 0, 3, 2, 1, s, s)
        m["3"] = FFC_BN_ACT(128, 0, 256, 0, 3, 2, 1, s // 2, s // 2)
        m["4"] = FFC_BN_ACT(256, 0, 128, 384, 3, 2, 1, s // 4, s // 4)
        for i in range(5, 23):
            m[str(i)] = Block(s // 8, s // 8)
        m["24"] = nn.ConvTranspose2d(512, 256, 3, 2, 1, 1)
        m["25"], m["26"] = nn.BatchNorm2d(256), nn.ReLU()
        m["27"] = nn.ConvTranspose2d(256, 128, 3, 2, 1, 1)
        m["28"], m["29"] = nn.BatchNorm2d(128), nn.ReLU()
        m["30"] = nn.ConvTranspose2d(128, 64, 3, 2, 1, 1)
        m["31"], m["32"] = nn.BatchNorm2d(64), nn.ReLU()
        m["33"] = RPad(3, s, s)
        m["34"] = nn.Conv2d(64, 3, 7)
        m["35"] = nn.Sigmoid()
        self.model = nn.ModuleDict(m)

    def forward(self, x):
        m = self.model
        x = m["0"](x)
        l, _ = m["1"](x)
        l, _ = m["2"](l)
        l, _ = m["3"](l)
        l, g = m["4"](l)
        for i in range(5, 23):
            l, g = m[str(i)](l, g)
        x = torch.cat([l, g], 1)
        for i in range(24, 36):
            x = m[str(i)](x)
        return x


class Lama(nn.Module):
    def __init__(self, size):
        super().__init__()
        self.generator = Generator(size)

    def forward(self, img, mask):
        x = torch.cat([img * (1 - mask), mask], 1)
        return mask * self.generator(x) + (1 - mask) * img


def load(size):
    sd = torch.jit.load(MODEL, map_location="cpu").state_dict()
    net = Lama(size).eval()
    missing, unexpected = net.load_state_dict(sd, strict=False)
    missing = [k for k in missing]
    unexpected = [k for k in unexpected if not k.endswith("num_batches_tracked")]
    assert not missing and not unexpected, (missing[:5], unexpected[:5])
    return net


@torch.no_grad()
def fold_bn(net):
    """Folds every BatchNorm into the convolution(s) feeding it (same function), so no
    pre-normalisation activations exist: those reach ~2e5 and overflow f16 (max 65504)."""
    def sb(bn):
        s = bn.weight / torch.sqrt(bn.running_var + bn.eps)
        return s, bn.bias - bn.running_mean * s

    def scale(conv, s, b=None, transposed=False):
        conv.weight.mul_(s[None, :, None, None] if transposed else s[:, None, None, None])
        old = conv.bias * s if conv.bias is not None else 0
        if b is not None:
            conv.bias = nn.Parameter(old + b)
        elif conv.bias is not None:
            conv.bias = nn.Parameter(old)

    for m in net.modules():
        if isinstance(m, FFC_BN_ACT):
            f = m.ffc
            s, b = sb(m.bn_l)
            scale(f.convl2l, s, b)
            if f.cg:
                scale(f.convg2l, s)
            m.bn_l = nn.Identity()
            if f.og:
                s, b = sb(m.bn_g)
                scale(f.convl2g, s, b)
                if f.cg:
                    scale(f.convg2g.conv2, s)
                m.bn_g = nn.Identity()
        elif isinstance(m, SpectralTransform):
            s, b = sb(m.conv1[1])
            scale(m.conv1[0], s, b)
            m.conv1[1] = nn.Identity()
        elif isinstance(m, FourierUnit):
            s, b = sb(m.bn)
            scale(m.conv_layer, s, b)
            m.bn = nn.Identity()
    g = net.generator.model
    for c, n in (("24", "25"), ("27", "28"), ("30", "31")):
        s, b = sb(g[n])
        scale(g[c], s, b, transposed=True)
        g[n] = nn.Identity()
    return net


def sample(size, seed=0):
    g = torch.Generator().manual_seed(seed)
    # A smooth picture with texture, and a few dust-sized holes.
    yy, xx = torch.meshgrid(torch.linspace(0, 1, size), torch.linspace(0, 1, size), indexing="ij")
    img = torch.stack([0.5 + 0.3 * torch.sin(9 * xx + 3 * c) * torch.cos(7 * yy) for c in range(3)])
    img = (img + 0.05 * torch.rand(3, size, size, generator=g)).clamp(0, 1)[None]
    mask = torch.zeros(1, 1, size, size)
    for _ in range(40):
        y, x = torch.randint(8, size - 8, (2,), generator=g).tolist()
        mask[..., y - 4:y + 4, x - 4:x + 4] = 1
    return img, mask


if __name__ == "__main__":
    MODEL, cmd, size = sys.argv[1], sys.argv[2], int(sys.argv[3])
    dev = "cuda" if torch.cuda.is_available() else "cpu"
    net = fold_bn(load(size)).eval()
    img, mask = sample(size)
    if cmd == "check":
        ref = torch.jit.load(MODEL, map_location=dev).eval()
        with torch.inference_mode(), torch.jit.optimized_execution(False):
            a = ref(img.to(dev), mask.to(dev)).float().cpu()
            b = net.to(dev).half()(img.to(dev).half(), mask.to(dev).half()).float().cpu()
        d = (a - b).abs()
        print(f"{size}px f16: max diff {d.max() * 255:.2f} of 255, mean in the holes {d[mask.expand_as(d) > 0].mean() * 255:.3f}")
    elif cmd == "export":
        if dev == "cpu":
            print("no GPU: the f16 export runs the model once on the CPU, which takes very long", file=sys.stderr)
        net = net.to(dev).half()
        with torch.no_grad():
            torch.onnx.export(net, (img.to(dev).half(), mask.to(dev).half()), sys.argv[4],
                              input_names=["img", "mask"], output_names=["out"], opset_version=17, dynamo=False)
        print("wrote", sys.argv[4])

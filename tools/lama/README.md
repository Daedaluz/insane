# LaMa for inSANE

Remove dust fills the mask with [LaMa](https://github.com/advimman/lama) (`big-lama`, Apache 2.0).
There are two engines; inSANE uses the first one it finds.

## On the GPU, in inSANE itself (crates/inpaint)

big-lama written in Rust with Burn (`crates/inpaint/src/net.rs`), run on Vulkan in half
precision: it needs only the graphics driver and big-lama's weights, the TorchScript
`big-lama.pt` (206 MB, the file lama-cleaner and IOPaint use), in `~/.local/share/insane/lama`
(or `$INSANE_LAMA_MODELS`). The Dust tab downloads it from
<https://github.com/Sanster/models/releases/download/add_big_lama/big-lama.pt> and checks its
SHA-256; an existing copy can also simply be put there.

inSANE reads the file itself (`crates/inpaint/src/torchscript.rs`), folds the batch norms
into the convolutions (f16 would overflow otherwise) and computes the Fourier units as matrix
products with cos/sin tables, made per tile size. `cargo run --release -p insane-inpaint
--example netcheck -- big-lama.pt DIR SIZE` compares a tile with PyTorch's output.

## In Python (lama_fill.py), the fallback

`lama_fill.py` runs `big-lama.pt` with PyTorch on the GPU (CUDA or ROCm) or the CPU, and reports
its progress to inSANE. inSANE runs it from `~/.local/opt/lama` (or `$INSANE_LAMA_DIR`),
which holds:

- `lama_fill.py`, from here;
- `big-lama.pt`, the TorchScript model;
- `.venv/`, a Python with PyTorch, numpy, tifffile and opencv-python;
- `dust_mask`, only for `lama_fill.py ... ir` (a mask made from the infrared): the plug-in's
  `run_raw` example, `cargo build --release -p photocraft-dust-mask --example run_raw`, copied
  from `target/release/examples/run_raw`.

```bash
install -m 644 tools/lama/lama_fill.py ~/.local/opt/lama/
```

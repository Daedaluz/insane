# LaMa for Film Scan

Remove dust fills the mask with [LaMa](https://github.com/advimman/lama) (`big-lama`, Apache 2.0).
There are two engines; Film Scan uses the first one it finds.

## On the GPU, in Film Scan itself (crates/inpaint)

big-lama as Burn code, run on Vulkan in half precision: it needs only the graphics driver and the
weights, `lama512.bpk` and `lama1024.bpk` (about 220 MB), in `~/.local/share/filmscan/lama`
(or `$FILMSCAN_LAMA_MODELS`). Make them from the TorchScript `big-lama.pt` with a Python that has
PyTorch (CUDA or ROCm) and the `onnx` package:

```bash
tools/lama/make-models.sh ~/.local/opt/lama/big-lama.pt ~/.local/opt/lama/.venv/bin/python
```

`export.py` rebuilds the network without FFT ops (the Fourier units as matrix products with
cos/sin tables), folds the batch norms into the convolutions (f16 would overflow otherwise) and
exports one ONNX model per tile size; `convert/` turns those into the Rust code in
`crates/inpaint/src/model/` and the weights. The code and the weights belong together, so the
script makes both; `export.py check` compares the rebuilt network with `big-lama.pt`.

## In Python (lama_fill.py), the fallback

`lama_fill.py` runs `big-lama.pt` with PyTorch on the GPU (CUDA or ROCm) or the CPU, and reports
its progress to Film Scan. Film Scan runs it from `~/.local/opt/lama` (or `$FILMSCAN_LAMA_DIR`),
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

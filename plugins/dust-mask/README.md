# photocraft-dust-mask

A [PhotoCraft](https://github.com/storytold/photocraft) filter plug-in (WebAssembly, plug-in ABI v1)
that turns the infrared channel of a film scan into a dust mask: white where dust, hairs and
scratches block the infrared, black elsewhere. Load the mask as a selection and fill it to remove the
dust, the same idea as Digital ICE or SilverFast iSRD.

## How it works

The infrared is smoothed a little first: 3 × 3 for the values judged, more for the background
(radius 1 at 1800 dpi, 2 at 7200). Its pixel noise is about ±2.5 %, and a background taken as a
local maximum would pick up the noise's peaks, so at high sensitivity plain film read as dust.

Dust blocks infrared; the film's dyes mostly don't. The plug-in estimates the clean infrared level
around every pixel with a grey-level closing (local maximum, then local minimum, over a window larger
than the specks), so large dark picture areas and their edges are kept, then marks pixels that are
darker than that background by more than the threshold, with a soft edge, and grows the result by a
few pixels. Areas whose infrared is too low to judge (the slide mount) are left out. See
`src/mask.rs`.

| Parameter | Range | Default | Meaning |
|---|---|---|---|
| Sensitivity | 1–100 | 70 | 70 marks specks that block about 14% of the infrared; 100 about 3%, 1 about 40%. Higher values start marking picture detail that leaks into the infrared (eyes, foliage, print). |
| Size | 1–24 px | 12 | Largest speck radius found. |
| Grow | 0–16 px | 2 | Widens the mask to cover the halo around a speck. |
| Hard edge | on/off | off | Makes the mask 0 or 1 at 50% (what an inpainting fill such as LaMa wants). |
| Expand | 0–8 px | 1 | With Hard edge: grows the hard mask to cover each speck's rim. |

## Build

Part of the Film Scan workspace (which embeds it and installs it into PhotoCraft by itself). From
the workspace root:

```bash
cargo build -p photocraft-dust-mask --profile wasm --target wasm32-unknown-unknown
# -> target/wasm32-unknown-unknown/wasm/photocraft_dust_mask.wasm
cargo test -p photocraft-dust-mask --release
```

The workspace's `rust-toolchain.toml` pins the Rust release PhotoCraft uses (1.100.0) with the
`wasm32-unknown-unknown` target; the `wasm` profile is size-optimised with `panic = "abort"`.

## Use in PhotoCraft

1. Open a scan whose infrared is an extra channel, e.g. a 16-bit RGB TIFF with the infrared as an
   unspecified extra sample (it opens as an alpha channel; named "Infrared" when the file carries
   Photoshop channel names).
2. Filter › Plug-ins › Install Plug-in… and pick the `.wasm` (or put it in the plug-ins folder set in
   Edit › Preferences › Plug-ins).
3. Channels panel: duplicate the Infrared channel if you want to keep the raw infrared, then target
   (click) the channel to turn into a mask.
4. Filter › Plug-ins › Infrared Dust Mask… adjust and OK.
5. Load the channel as a selection (Select › Load Selection, or ⌘/Ctrl-click the channel), click the
   RGB composite, and fill: Edit › Content-Aware Fill.

## Testing

- `cargo run --release -p photocraft-dust-mask --example run_raw -- in.f32 W H out.f32
  [sensitivity size grow]` runs the algorithm natively on a raw little-endian `f32` channel.
- `host-test/` (its own workspace) runs the built `.wasm` through PhotoCraft's own plug-in host
  (sandbox, bands, fuel, 60 s limit) against a local PhotoCraft checkout at
  `~/src/github.com/storytold/photocraft`.

Measured on an OpticFilm 8200i scan, 24-core machine: 4.5 MP (1800 dpi) in 2.0 s and 72.9 MP
(7200 dpi) in 31.6 s through the host; natively 52 ms and 655 ms.

## Known limits

- The infrared shows a little of the picture (cyan dye absorbs some infrared). High sensitivities
  mark that detail too; correcting it with the red channel needs the passes aligned and belongs in
  the scanning program, since a v1 plug-in sees only one channel.
- Context is fixed at 64 px, so specks larger than a 24 px radius (common at 7200 dpi) are missed.
- Very large images on machines with few cores can exceed PhotoCraft's 60 s per-run limit.

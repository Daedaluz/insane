# Cases

Crops of real scans, each at full size through the same five steps: the original, the
infrared, the dust score, the automatic mask (default sensitivity 90) over the original, and
the result after LaMa. What each step is: [the main README](../README.md#the-layers-step-by-step).

Each case was made with the `layers` example from a saved scan:

```bash
cargo run --release -p insane --example layers -- SCAN.tif OUT X Y W H [SENSITIVITY]
```

- [Signs: specks in the sky and on the signs](#signs) (1800 dpi)
- [Aeroplane: hairs and a fibre loop beside an aeroplane](#aeroplane) (3600 dpi)
- [Hairs: curled hairs in open sky](#hairs) (3600 dpi)

All three come from the same slide, of a freeway. None of them has a scratch yet:
a slide with one is still to be scanned.

## Signs

800×520 px of a 1800 dpi scan, at 1003,440. Mostly small specks: 2.1% of the crop is masked.
The lamp post, the railing and the sign letters come through intact.

| | |
|---|---|
| Original | ![](signs/original.jpg) |
| Infrared | ![](signs/infrared.jpg) |
| Dust score | ![](signs/score.png) |
| Mask + original | ![](signs/mask.jpg) |
| Result | ![](signs/result.jpg) |

## Aeroplane

1000×650 px of a 3600 dpi scan, at 2150,250. Two hairs and a fibre loop full of specks, next to
an aeroplane. The aeroplane is not dark in the infrared, so it is not taken for dust and stays.
One mark is big enough to be filled as an object (with grain added to match the film). 5.2% is masked.

The loop's thinnest edge scores too low at sensitivity 90 and is not masked, so a faint ghost
of it is left in the result: a stroke of the brush in Manual corrections (or a higher
sensitivity) is the fix.

| | |
|---|---|
| Original | ![](aeroplane/original.jpg) |
| Infrared | ![](aeroplane/infrared.jpg) |
| Dust score | ![](aeroplane/score.png) |
| Mask + original | ![](aeroplane/mask.jpg) |
| Result | ![](aeroplane/result.jpg) |

## Hairs

1000×650 px of a 3600 dpi scan, at 400,550. Three curled hairs and the specks around them in
an even sky; nothing is left after the fill. 4.6% is masked.

| | |
|---|---|
| Original | ![](hairs/original.jpg) |
| Infrared | ![](hairs/infrared.jpg) |
| Dust score | ![](hairs/score.png) |
| Mask + original | ![](hairs/mask.jpg) |
| Result | ![](hairs/result.jpg) |

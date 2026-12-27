# Brushes

Brush presets and their PNG tips. **ArmaPaint does not read this folder yet**: the plan is to build it into each release.
The format below is the one the program uses on your computer today; the layout of this folder may still change.

## Where to put files

    community/brushes/your-brush-name.json    a list of one or more presets
    community/brushes/tips/your-tip-name.png  tips that those presets use

Use names that say what the brush does. Do not replace someone else's file.

## Preset format

Your own presets are in `%LOCALAPPDATA%\ArmaPaint\brushes\presets.json`, and your tips in the `tips` folder beside it.
The file is a list; copy the presets you want to share into a new `.json` file, keeping the square brackets.

```json
[
  {
    "name": "Worn paint",
    "brush": {
      "tip": { "built-in": "sponge" },
      "size": 0.25,
      "hardness": 0.8,
      "opacity": 1.0,
      "spacing": 0.5,
      "dynamics": {
        "size_jitter": 0.4,
        "opacity_jitter": 0.0,
        "angle_jitter": 1.0,
        "scatter": 0.3,
        "pressure_sizes": true,
        "pressure_fades": false
      }
    }
  }
]
```

Every field is required. A preset does not keep a colour.

| Field | Meaning |
|---|---|
| `tip` | `"round"`; `{ "built-in": "square" }` (or `chalk`, `sponge`, `spatter`, `grain`); or `{ "file": "star.png" }` |
| `size` | diameter on the model in metres, 0.002 to 5 |
| `hardness` | 0 to 1; only the round tip uses it |
| `opacity` | the most one stroke covers, 0.01 to 1 |
| `spacing` | distance between prints as a share of the size, 0.02 to 1 |
| `size_jitter`, `opacity_jitter` | how much smaller or weaker a print may be, 0 to 1 |
| `angle_jitter` | how far a print may be turned, 0 to 1 (1 is any way round) |
| `scatter` | how far a print may be beside the stroke, as a share of the size, 0 to 1 |
| `pressure_sizes`, `pressure_fades` | whether pen pressure changes size or opacity |

## Tips

- A PNG, at most 4096 x 4096. Larger than 1024 is reduced to 1024, so there is no need to go beyond that.
- Black paints and white does not. If any of the picture is see-through, what is opaque paints instead.
- A picture that is not square is put in the middle of a square. An empty picture is refused.

## Trying a shared brush

Close ArmaPaint. Copy the tips into your `tips` folder and add the presets to your `presets.json`. If you have no
`presets.json` yet, save any preset in ArmaPaint first. Keep a copy of the file: if it is damaged, ArmaPaint reports it
and shows no presets until it is repaired or deleted.

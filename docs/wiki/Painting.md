# Painting

The left button paints: in the 3D view across every texture slot under the brush, in the UV view on that slot. Parts that
share a place on the texture, such as mirrored sides, are painted together; **Shared** marks them in pink. Undo is
**Ctrl+Z**, redo **Ctrl+Y**.

## Tools

| Key | Tool |
|---|---|
| **B** | Brush. **[** and **]** change its size; there are also hardness, opacity, smoothing and **Mirror** |
| **E** | Eraser, on the chosen layer |
| **S** | Clone: **Alt**+click where to copy from, then paint |
| **G** | Fill: a whole UV island, or the part of it with a similar colour |
| **I** | Eyedropper (or **Alt**+click with any tool but Clone) |
| **M** | Select by rectangle, lasso, UV island or colour. **Shift** adds, **Alt** subtracts, **Ctrl+D** clears |
| **T** | Transform: move, scale, turn or flip. **Enter** puts it down, **Esc** cancels |

**Ctrl+C** copies the selected paint and **Ctrl+V** puts it on a new layer.

## Brushes

The button showing the tip opens the tips (round, five textured ones, or a PNG of your own), spacing, jitter, scatter,
pen pressure and presets. Pen pressure has not been tried with a tablet yet.

## Layers

One stack covers all slots. Each layer has an opacity and a blend mode. **Ctrl+Shift+N** adds one, **Ctrl+J**
duplicates, **Ctrl+E** merges down; double click to rename, drag to move.

## Seeing under things

**Parts** opens or hides doors, hatches, ramps and the like, where the model can move them. A hidden part gets no paint.
On uniforms, **Backpack** puts on the backpack you opened last, to show what it covers.

# Painting

The left button paints: in the 3D view across every texture slot under the brush, in the UV view on that slot. Undo is
**Ctrl+Z**, redo **Ctrl+Y**. The keys on this page are the ones it comes with; [Settings](Settings.md) can change them.

## Tools

| Key | Tool |
|---|---|
| **B** | Brush. **[** and **]** change its size, and so does **Alt** with a drag of the right button to the side; there are also hardness, opacity, smoothing and **Mirror** (**H**) |
| **E** | Eraser, on the chosen layer |
| **S** | Clone: **Alt**+click where to copy from, then paint |
| **G** | Fill: a whole UV island, or the part of it with a similar colour |
| **I** | Eyedropper (or **Alt**+click with any tool but Clone) |
| **M** | Select by rectangle, lasso, UV island or colour. **Shift** adds, **Alt** subtracts, **Ctrl+Shift+I** inverts, **Ctrl+D** clears. **Delete** takes the selected paint off the chosen layer |
| **T** | Transform: move, scale, turn or flip. **Enter** puts it down, **Esc** cancels |
| **X** | Text: write it at the top, then click where it should go |
| **P** | Picture: a PNG, placed in the same way |

**Ctrl+C** copies the selected paint and **Ctrl+V** puts it on a new layer, ready to be moved.

In the 3D view a selection takes what you can see, not what is behind. Brush, eraser, fill and clone stay inside it.

## Colours

Click the colour to choose another. Below the picker are palettes: click a colour to take it. **New palette** starts one of
your own, **Add colour** puts the current colour in it, and a right click on a colour takes it out again.

**Used last**, below the picker, has the colours that you painted with or chose last.

## Brushes

The button showing the tip opens the tips (round, textured ones, or a PNG of your own), spacing, jitter, scatter, pen
pressure and presets. Presets from the community are listed below your own.

## Texts and pictures

A text or a picture has a layer of its own, lies on the surface across panels and slots, and stays editable: choose its
layer to change, move, turn, scale or flip it. **Another** puts the next one down, **To paint** turns it into ordinary paint.
A click in the UV view lays it flat on that texture.

You can also drop a PNG onto the window: the Picture tool then has it in hand, and the next click puts it on a new layer.

**Decals**, with the Picture tool, has ready-made ones and yours: **Keep the picture in use** adds the picture you have.

**Both sides** puts it on the left and the right of the model, readable on both. Where both sides use the same place on the
texture (most helicopters) only one can be readable, in the game as well; the bottom line says so.

If you open or hide parts later, ArmaLivery asks which view counts before it changes a text or picture. A project shows a text
correctly on a PC without its font, but the font is needed to change it.

## Layers

One stack covers all slots. Each layer has an opacity and a blend mode.

- **Ctrl+Shift+N** adds one, **Ctrl+J** duplicates, **Ctrl+E** merges down, **Delete** deletes. Double click to rename, drag
  to move. A right click on a layer has all of this too, and **Clear**, which takes everything off it.
- While something is selected, **Delete** only takes the selected paint off the chosen layer, on all slots at once. The button
  then says **Delete selected**, and **Clear** in the right click menu becomes **Delete selected paint**; **Delete layer** is
  still there. A text or picture has to be turned into paint first, with **To paint**.
- **Alt**+click on a layer's tick shows only that layer. The same again brings back those that were shown before. If you change
  a tick by hand in between, that counts from then on.
- Deleting the only layer asks first: its paint goes and an empty layer takes its place. Undo brings it back.
- After merging down, a blend mode of the upper layer only counts where the lower layer has paint.
- **Effects** has an outline, a shadow, and hue, saturation and brightness. Outline and shadow are measured on the model, so
  they carry on over seams.

## Shared places

Parts such as mirrored sides, or both sleeves of most uniforms, use the same place on the texture: paint on one is on the
other too, in the game as well. **Shared** (**U**) marks them in pink, and the bottom line names them.

## Variants

Many vehicles come in variants that share some of their textures: every HEMTT has the same cab, but its own box, tank or cover.
**... variants**, next to the model's name, switches to another one and keeps your painting:

- What is painted on a shared texture is on every variant.
- What only one of them has is kept while you are on another, and is there again when you switch back. The **Slots** tab lists it.
- The layers and undo are the same for all. If undo changes something that the open variant does not have, a line at the bottom
  says so.
- A text or picture keeps the look it had. Before it is changed on another variant, ArmaLivery asks: **Show them as they were**
  goes back to the variant it was placed on, **Use what is shown now** lays it on this one.

The project and the [export](Exporting.md#variants) have all of them. ArmaLivery goes by the first texture: two models that only
share a later one, such as a turret, are not painted together.

## Other colours of a vehicle

The game has many vehicles in several colours, often one for each army. **Colour: ...**, after the variants, switches between
them. Your painting stays where it is, and the game's texture under it changes. That is not a step to undo: undo is about what you
painted, whichever colour is shown.

- Paint goes along where both colours have the texture laid out in the same way. Where one lacks the part, or has it laid out
  differently, the paint is kept but not shown, and a line at the bottom says so.
- Some colours have a texture in another size. The painting keeps the size it was begun with, and ArmaLivery says so when you
  open the other colour.
- The project remembers the colour that was open. The export is for [one colour at a time](Exporting.md#colours).

## Squad logo

Many vehicles have small plates that show the logo of a player's squad. To paint them, open the **Slots** tab and press
**Add 256 x 256** (or **512 x 512** for more detail). It adds a transparent square that every plate shows in full; the UV view is
the easiest place to paint it. While it is there, a stroke on the model over a plate paints the plate too. **x** takes it off
again, with its paint; undo does not bring that back. Vehicles without plates do not offer it.

## Seeing under things

**Parts** opens or hides doors, hatches, ramps and the like, where the model can move them. A hidden part gets no paint. The
export does not depend on it, and it is not saved. On uniforms, **Backpack** puts on the backpack you opened last, to show
what it covers.

## Share what you made

**Share** next to a brush preset, palette or decal of your own writes the files and shows how to send them: you open GitHub,
make your own copy of the project there, upload the folder and offer the change. You need a free GitHub account; ArmaLivery
never signs in for you. Only share your own work: no real logos or crests, and nothing from a game.

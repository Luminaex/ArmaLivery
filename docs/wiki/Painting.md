# Painting

The left button paints: in the 3D view across every texture slot under the brush, in the UV view on that slot. Undo is
**Ctrl+Z**, redo **Ctrl+Y**. The keys on this page are the ones it comes with; [Settings](Settings.md) can change them.

## Tools

| Key | Tool |
|---|---|
| **B** | Brush. **[** and **]** change its size, and so does **Alt** with a drag of the right button to the side; there are also hardness, opacity, smoothing and **Mirror** (**H**) |
| **E** | Eraser, on the chosen layer |
| **S** | Clone: **Alt**+click where to copy from, then paint |
| **G** | Fill: a single triangle, a whole UV island, or the part of it with a similar colour. **Fill whole slot** fills everything that the model shows of the slot in the UV view, in one step |
| **I** | Eyedropper (or **Alt**+click with any tool but Clone) |
| **M** | Select by rectangle, lasso, UV island, triangle or colour. With **Island**, click parts one by one to add them, and click one again to take it out. **Triangle** does the same with [single triangles](#single-triangles). With the others **Shift** adds and **Alt** subtracts; **Ctrl+Shift+I** inverts, **Ctrl+D** clears. **Delete** takes the selected paint off the chosen layers |
| **T** | Transform: move, scale, turn or flip. **Enter** puts it down, **Esc** cancels |
| **X** | Text: write it at the top, then click where it should go |
| **P** | Picture: a PNG, WebP, JPEG or other picture file, placed in the same way |

**Ctrl+C** copies the selected paint and **Ctrl+V** puts it on a new layer, ready to be moved. That also works from one
[tab](Getting-started.md#several-things-at-once) to another, where the other model has the same textures or ones that are laid
out alike, such as another colour of the same vehicle.

In the 3D view a selection takes what you can see, not what is behind. Brush, eraser, fill and clone stay inside it.

### Single triangles

With Select and **Triangle** both views show the wireframe, whether it is switched on or not, and the triangle under the pointer is
marked. Click one to add it, and again to take it out. Drag to add all that the pointer passes; a drag that starts on a selected
one takes them out. Each drag is one step to undo. In the 3D view only what you see is picked, and in the UV view every shown part
that uses the place. Zoom in for small ones: a triangle smaller than a pixel of its texture cannot be selected.

## Colours

Click the colour to choose another; beside it are the last few. In the setup [Painter](Settings.md#appearance) the picker is always open. Below it, or
under **Palettes**, are the palettes: click a colour to take it. **New palette** starts one of
your own, **Add colour** puts the current colour in it, and a right click on a colour takes it out again.

**Used last**, below the picker, has the colours that you painted with or chose last.

## Brushes

The button showing the tip opens the tips (round, textured ones, or a picture of your own), spacing, jitter, scatter, pen
pressure and presets. Presets from the community are listed below your own.

## Texts and pictures

A text or a picture has a layer of its own, lies on the surface across panels and slots, and stays editable: choose its
layer to change, move, turn, scale or flip it. **Another** puts the next one down, like the one in hand, and **To paint** turns
it into ordinary paint.
A click in the UV view lays it flat on that texture.

**Spacing**, beside the font, has the letter spacing, the line spacing, a slant for fonts without italics, and whether the lines of a
text start at the left, are centred or end at the right. For wide or narrow letters drag a side of the box.

Drag it, or its corners, sides and knob. A click anywhere else, on the model or beside it, only lets go of it: nothing moves, and
nothing new is placed by that click. After that a click on a text or picture takes hold of it, and with Text or Picture a click
on a free place puts the next one there. **Ctrl**+click brings what you have in hand to the pointer, also from one view to the
other. Transform treats paint in the same way: a click beside the box leaves the paint where it is now.

**Resizing.** A corner keeps the shape and the opposite corner stays where it is; with **Shift** it stretches freely. A side
stretches one way. With **Alt** the middle stays instead, as it always does when several texts and pictures are chosen. The
**arrow keys** move what is in hand by one texel in the UV view or a centimetre on the model, and by ten with **Shift**.

**Snapping.** What you drag catches where it is straight, and a pink line shows by what. Hold **Ctrl** while dragging to move
freely.

- In the UV view, moving and scaling catch at the four borders of the texture. A border goes before anything else that is near;
  zoom in to get at a panel's edge right beside it.
- They also catch at the edges and the middle of the UV panel it lies on, and at the edges and middles of other texts and pictures.
  What is larger than the panel, such as a picture over most of the texture, is not caught by it. A panel counts
  as the upright rectangle around it, so slanted and round edges are not followed.
- Edges and borders only catch when the text or picture stands straight on the texture (0°, 90°, 180° or 270°); its middle always
  catches at other middles.
- Scaling also catches at the width or height of the panel in the UV view, and at the size of another text or picture in both
  views.
- Moving also catches where the gaps between texts and pictures in a row or a column become the same, and shows both gaps.
- Turning catches every 15° and where it is level with the vehicle, also on panels that lie turned on the texture. On a roof there
  is no level, and it catches along and across the vehicle. In the UV view this needs a fairly flat part: on a strong curve only
  the 15° steps are left. With **Shift** it turns only in steps of 15°.

**Fit panel** and **Fit texture** make a picture as large as fits into the upright rectangle around the UV panel under its middle,
or into the whole texture. It keeps its own proportions; drag a side to stretch it. They turn a picture that leans to the nearest quarter turn. They work on one picture.
**Fit panel** also takes one from the 3D view and lays it flat on the texture under its middle, so it no longer runs on to
other panels; **Fit texture** needs it flat already, which **Ctrl**+click in the UV view does. A stretched picture stays stretched
whatever you do with it: to go back, undo it, press a fit button or choose the picture's file again. Projects
saved in ArmaLivery 0.1.4 do not open in 0.1.3 or older.

Dragged over a seam or an edge, paint follows the surface. Where less than half of it would find a place it stays at the last one
that holds it, and the line at the bottom says so. It also says how much is cut off when you put it down, such as over a window or
past the end of the model. A text or picture that went along to where nothing of it can be seen is still in the list of layers.

Texts, pictures and moved paint also cover steps in what they lie on, such as the underside of a ledge, and there the picture is
drawn out along the step. A step has something behind it that is covered too: the belly and the roof of a vehicle get nothing from
its side. Glass has no texture that could be painted.

### Changing a picture itself

Choose the picture's layer and take the brush or the eraser: they paint on the picture and take parts of it away, in both views,
and nothing beside it changes. The bar says **On the picture** then. It stays a picture that you can move, turn, scale and
duplicate, with what you did to it. Choose another layer to paint on that again.

To cut a part out, such as the white background of a logo:

1. Choose its layer and take Select (**M**) with **Colour**.
2. Click the background. With **Everywhere** the same colour inside letters is selected too, and **Tolerance** says how different
   it may be.
3. Press **Delete**.

Rectangle and lasso work in the same way, and the brush and the eraser stay inside what is selected. A colour is selected by the
picture's own pixels, and rectangle and lasso by those of the model's texture. The picture file on your disk stays as it is. Clone and
Fill do not work on a picture, and nothing here does on a text: **To paint** makes ordinary paint of them first.

To move only a part of a picture, select it and take **Transform** (**T**): the box goes round what is selected, and dragging,
turning, scaling and flipping it leaves the rest where it is. **Enter** or another tool puts it down as one step to undo, and
**Esc** puts it back. The place it came from is see-through then, and the picture grows if the part goes out over its edge. The part
stays in the plane of the picture. The box can be a little larger than what you drew where the picture runs over a window or a gap:
its pixels there belong to what is next to them. With nothing selected, Transform moves the whole picture.

You can also drop a picture file onto the window: the Picture tool then has it in hand, and the next click puts it on a new layer.

Pictures can be PNG, WebP, JPEG, BMP, GIF, TGA and TIFF files, at most 8192 pixels wide and high. Of a GIF that moves, the first
picture is used. Whatever the format, the project keeps the picture as a PNG. Videos, such as `.webm` and `.mp4`, cannot be used.

### Several at once

**Shift** or **Ctrl**+click layers in the list to choose several, of any kind. Texts and pictures can also be chosen in a view, with
**Shift**+click and Text, Picture or Transform. The same again lets go of one, and **Esc** leaves only the last. The brush and the
other painting tools work on the brightest one in the list. Everything else goes to all of them, as one step to undo:

- **Transform** has one box around the chosen paint. Texts and pictures go along with it, if they lie where the paint is moved:
  on the model, or flat on the same texture.
- **Delete**, **Duplicate**, **Copy** and **Paste**, the eye, opacity, blend mode and **Effects**. A setting that you do not touch in
  Effects stays what it is on each layer.
- Drag one in the list and the others move with it, and lie next to each other then.
- **Merge** makes them one layer. They must lie directly on each other and be shown, and the lowest needs the blend mode Normal;
  the grey button says what is missing.

With texts and pictures only:

- Drag, turn or scale one, and the others follow as if all were on one sheet that is laid onto the model: round bends and over
  gaps they keep their distances along the surface, and moved back they lie as before. What is on another side of the model only
  goes along. Each has its box; the handles are on the one you used last.
- Font, bold, italic, spacing and colour go to all chosen texts. Opacity, blend mode and **Effects** go to all of them; **Hue** there is
  how to recolour pictures.

They can lie on different slots of the model. What lies flat on another texture than the one you drag, or on the model while you
drag one that is flat, turns and grows but stays where it is.

**Decals**, with the Picture tool, has ready-made ones and yours: **Keep the picture in use** adds the picture you have.

**Both sides** puts it on the left and the right of the model, readable on both. Where both sides use the same place on the
texture (most helicopters) only one can be readable, in the game as well; the bottom line says so.

If you open or hide parts later, ArmaLivery asks which view counts before it changes a text or picture. A project shows a text
correctly on a PC without its font, but the font is needed to change it.

## Material and finish

The **Material** tab, beside Layers and Slots, is about **This layer** or the **Whole slot**: choose at the top. The balls show how each
finish shines; click one to take it. Hold the pointer on a small label there for the whole explanation.

- **This layer**, only where it is painted: from matte to chrome, carbon fibre or metallic paint, with **Relief,
  wear and heat**. It lies over the slot's material and goes to all chosen layers. **Relief** above 0 makes the paint stand out from the surface, and below 0 cuts it in; you see it at the edges of the
  paint.
- **Whole slot**, the whole texture of it: its material, and **Glow**. Glow makes the whole texture shine by itself in the game, not
  only what you paint. Lamps and mirrors on the same slot get the same material.

**Carbon** and **Metallic** are in both. On a layer the weave or the flakes are painted into its colours, as large as the
texture can show them; they are a little coarser, and the lights on them are white. On the whole slot they are finer, and metallic paint can
have lights in a colour of its own.

What a slot reflects at which angle is the same all over it. So on a slot of chrome, a glossy layer reflects more than it would elsewhere.

To change another slot, choose it in the Slots tab or right click it on the model. Only vehicles can have a material or a finish. The
3D view shows both roughly, and **Send to game** as they really are. To use them in a mission or send them,
[export them](Materials-in-a-mission.md).

![The Material tab, and a helicopter with a chrome stripe, a gloss line and a matte belly on metallic paint](../../docs/media/materials.png?raw=true)

**Materials**, over the 3D view, moves the light, which shows best how a finish shines. It also switches materials and finishes off there.

![The same paint as matte, gloss, polished and chrome while the light moves](../../docs/media/finishes.gif?raw=true)

## Fine details

Flat paint hides the panel lines and rivets of the game's texture. The tab **Details** draws them again over your paint, clean and without dirt. Tick what you want; the slider beside it says how strong it is.

- **Panel lines**: the lines between the panels.
- **Rivet rows**: new rivets along panel lines and seams, and round unpainted parts.
- **Plates and bolts**: the edges of small plates and hatches, with a ring of bolts.
- **Edge highlights**: light on raised edges, which also shows on black.
- **Hardware accents**: more contrast on grilles, brackets and the like that you have not painted over.
- **Armour seams**: grooves of doors, hatches and armour.
- **Mesh vents**: fine meshes as an even dark. On white they look grey.

Each kind is a layer of its own, over your paint and under your texts and pictures. They are saved, sent to the game and exported like all others, and your own layers are never changed. You can rename them, move them, or erase a part that you do not want.

Lines go where you have painted, or everywhere while there is no paint at all. After you have painted more, press **Update**. That draws them again, so what you changed on these layers by hand is lost; Ctrl+Z brings it back.

**Relief in the game** also cuts the panel lines in and lets the rivets stand out in the game's light. It needs the [materials of the export](Materials-in-a-mission.md); everything else here is only paint.

The details were tuned on the Ghost Hawk. Other vehicles can have them too, but some can be missing there, and some can be where there is nothing. The program makes them on your PC from your own copy of the game. Uniforms, backpacks and models of your own have none.

## Layers

One stack covers all slots. Each layer has an opacity and a blend mode, under the list. In the list the eye shows or hides it, the small
square has the colour that it has most of, and its finish is at the end of the line. Under all of them is the game's own texture, which
cannot be changed.

- **Ctrl+Shift+N** adds one, **Ctrl+J** duplicates, **Ctrl+E** merges down, **Delete** deletes. Double click to rename, drag
  to move. A right click on a layer has all of this too, and **Clear**, which takes everything off it.
- While something is selected, **Delete** only takes the selected paint off the chosen layers, on all slots at once. The tooltip
  of the bin then says so, and **Clear** in the right click menu becomes **Delete selected paint**; **Delete layer** is
  still there. Of a [picture](#changing-a-picture-itself) it takes that part out; a text has to be turned into paint first,
  with **To paint**.
- **Alt**+click on a layer's eye shows only that layer, or all that are chosen. The same again brings back those that were shown before. If you click
  an eye by hand in between, that counts from then on.
- Deleting the only layer asks first: its paint goes and an empty layer takes its place. Undo brings it back.
- After merging down, a blend mode of the upper layer only counts where the lower layer has paint.
- **Effects** opens a small window; a click beside it closes it. It has an outline, a shadow, and hue, saturation and brightness. Outline and shadow are measured on the model, so
  they carry on over seams.

## Menus

A click beside an open menu closes it and does nothing else, so it does not paint. You still have the same tool, and its keys
work at once. The right and the middle mouse button turn and move the view while a menu is open.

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

Under **Extras** in the same menu are the things a vehicle can be fitted with or without, as in the virtual garage:
light bars, bumpers, doors, benches and the like, where the vehicle has them. Untick one to take it off; **Reset** puts
everything back as the vehicle was opened. This changes only what you see and paint, not the vehicle in the game.

## Share what you made

**Share** next to a brush preset, palette or decal of your own writes the files and shows how to send them: you open GitHub,
make your own copy of the project there, upload the folder and offer the change. You need a free GitHub account; ArmaLivery
never signs in for you. Only share your own work: no real logos or crests, and nothing from a game.

# ArmaPaint

A native Arma 3 texture editor for Windows with a live 3D preview. The name is provisional and the program is in early
development: it paints vehicles, uniforms and backpacks, on layers, with textured brushes, an eraser, a clone tool
and a fill tool, and selects and moves paint. [PLAN.md](PLAN.md) has the phases.

## Run it

You need Arma 3 (installed through Steam), [Rust](https://rustup.rs) and the Visual Studio C++ build tools.

    cargo run --release

or, to open something straight away, `cargo run --release -- C_Hatchback_01_F`. The program itself ends up at
`target\release\armapaint.exe`.

It finds the game through Steam. If that fails, or you want another copy, use **Arma 3 folder...**. Only the official
game and Bohemia's own DLC are read; the game's files are never changed.

## What it does so far

- **Objects**: every public vehicle, uniform and backpack whose textures a script can replace, with a search (name,
  class, faction) and a category filter. Uniforms and backpacks that are not public are found by their exact class name.
- **Uniforms** are shown on the soldier they are worn as, in the model's rest pose, without head, vest, helmet and weapon.
  **Backpack** in the toolbar puts a backpack on, in grey, to see what it covers: the one you opened last. The pointer does
  not go through it, and it is not painted. The bottom line names the part under the pointer (left and right are the
  wearer's) and the parts that share its paint.
- **Shared** in the toolbar marks in pink where several parts use the same place on the texture. On most uniforms the
  sleeves and trouser legs do: paint on the left is on the right too, in the game as well.
- **Painting**: the left button paints, in the 3D view across every slot under the brush and in the UV view on that slot.
  Brush (**B**) and eraser (**E**) with size (**[** and **]**), hardness and opacity. The eraser takes
  the paint of the chosen layer away. Hidden parts and slots that are ticked off are not painted. Parts that share a place
  on the texture, such as mirrored sides and wheels, are painted together. Undo is **Ctrl+Z**, redo **Ctrl+Y**.
- **Brush tips and presets** are behind the button that shows the tip: round, five textured ones, or a PNG of your own
  (black paints, white does not; of a picture with transparency, what is opaque paints). The menu also has spacing, random
  size, opacity and angle, scatter, and what a pen's pressure changes. A preset keeps all of that with size, hardness and
  opacity, but not the colour. **Pen pressure is untested on hardware**: there was no tablet to try it with.
- **Smoothing** steadies a stroke: the brush follows the pointer on a rope of that length.
- **Mirror** paints the same on the other side of the model, left and right, from the 3D view and from the UV view.
- **Clone** (**S**) copies from one place of the model to another, also between slots: **Alt**+click where to copy from, then
  paint. The distance between the two stays the same from stroke to stroke until you choose another source. It copies the
  colours you see onto the chosen layer.
- **Parts** in the toolbar lists the doors, hatches, ramps, landing gear, canopies and the like that the vehicle's model can
  move. Each can be closed, open or hidden, to see and paint what it covers. A hidden part gets no paint. The textures and
  the export do not depend on it, and it is not saved. Some vehicles have doors that the model cannot open.
- **Fill** (**G**), with a click in either view: the whole UV island (everything that hangs together on the texture), or
  the part of it whose colour is similar to the one you click, within a tolerance. It goes by the colours you see, not
  only by those of the chosen layer.
- **Select** (**M**) by rectangle, lasso, UV island or colour (with a tolerance; **Everywhere** finds the colour on the
  whole model), in either view. **Shift** adds, **Alt** subtracts, **Ctrl+Shift+I** inverts, **Ctrl+D** clears. It is one
  selection across all slots, with a dashed edge in both views; brush, eraser, fill and clone stay inside it. In the 3D
  view it takes what you can see, not what is behind. It can be undone, but is not saved in the project.
- **Transform** (**T**) moves the selected paint of the chosen layer, or all of the layer's paint when nothing is
  selected. Drag the box, or click where it should go; corners scale, the round knob turns (**Shift**: in steps of 15
  degrees), and the toolbar has exact numbers and flips. In the 3D view the paint is laid on the surface, so it can go to
  another panel or slot whatever their layouts; in the UV view it moves flat on that texture. **Enter** or another tool
  puts it down, **Esc** cancels. While a large area is dragged it looks coarse until you let go.
- **Copy and paste**: **Ctrl+C** copies the selected paint, **Ctrl+V** puts it on a new layer, ready to be moved. Only
  within the open object.
- **Eyedropper** (**I**, or **Alt**+click with any tool but Clone): takes the colour you see, without the 3D view's lighting.
- **Layers**: one stack for all slots. New (**Ctrl+Shift+N**), duplicate (**Ctrl+J**), merge down (**Ctrl+E**) and
  delete; a tick shows or hides, a double click renames, dragging moves. Each layer has an opacity and one of 17 blend
  modes. All of it can be undone. After merging down, a blend mode of the upper layer only counts where the lower layer
  has paint.
- **Projects** (`.armapaint`): **Ctrl+S** saves, **Ctrl+O** opens. They hold your layers only; the texture under them
  comes from the game each time. Projects from before there were layers still open.
- **Autosave**: unsaved work is copied in the background, at most every 20 seconds (less often for very large projects),
  to a place of ArmaPaint's own. After a crash the next start offers it. Your project file only changes when you save.
- **Export**: a `.paa` and a `.png` for each slot with paint on a layer that is shown, and the code that applies them (see
  below).
- **Export GIF...** saves a looping picture (800 by 500, 4.5 seconds) of the model turning round once, from the height you
  look from. It shows the lighting, glass, open and hidden parts and backpack as the 3D view does, without the grid,
  wireframe and marks.
- **3D**: right drag orbits, middle drag pans, the wheel zooms to the pointer, **F** frames the vehicle. A right click
  selects the slot under the pointer. The toolbar has view presets, lighting, wireframe, the grid, parts the game hides
  at first, helper faces and glass.
- **UV**: the selected slot's texture with its layout. Right or middle drag pans, the wheel zooms, **Fit** shows all of
  it. What the pointer is on is highlighted in the other view, and described at the bottom of the window.
- **Slots**: the class's `hiddenSelections` with their textures; the tick shows or hides one on the vehicle. Textures
  that the game does not have are listed below; such slots start as one plain colour. Some slots cannot be painted,
  and say why: those whose part of the model is missing or gets its texture from another slot, and `insignia`, the patch
  on a soldier's shoulder.

The 3D view shows colour textures with simple lighting. It is not the game's shading: no normal maps or reflections.

## See it in the game

A vehicle:

1. **Export...** to a folder named `textures` inside your mission's folder (next to `mission.sqm`).
2. Paste the code from the export window (also in `..._init.txt`) into the vehicle's init field in the editor, for example

       this setVariable ["BIS_enableRandomization", false];
       this setObjectTexture [0, "textures\c_hatchback_01_f_0_camo1_co.paa"];

3. Preview the mission. The vehicle must be of the class you painted.

A uniform or a backpack:

1. **Export...** to the same `textures` folder.
2. In the editor, give the soldier the uniform or backpack you painted, and the variable name `wearer`.
3. Paste the code from the export window (also in `..._initServer.txt`) into `initServer.sqf` in the mission's folder, for
   example

       waitUntil { time > 0 };
       wearer setObjectTextureGlobal [0, "textures\u_b_combatuniform_mcam_0_camo_co.paa"];
       (backpackContainer wearer) setObjectTextureGlobal [0, "textures\b_kitbag_mcamo_0_camo_co.paa"];

4. Preview the mission.

A mission cannot add a new uniform; it can only put the texture on by script. It is lost when the soldier changes the
uniform or backpack, so the script has to do it again then, and after a respawn.

ArmaPaint keeps its settings, an index of the game's archives, its autosaves and your brushes in `%LOCALAPPDATA%\ArmaPaint`.
The settings and the index can be deleted; the `autosave` folder holds work that was not saved, and `brushes` your presets
and tips.

## Tests

    cargo test                                       needs nothing
    cargo test --release -- --ignored --nocapture    reads the installed game

The second set checks that every class can be read, opens every vehicle model and every uniform and backpack class, tries
the pointer and the layer panel, opens every moving part, mirrors and clones, selects and moves paint, makes GIFs, paints, saves, recovers and exports a van, a uniform and a backpack (to folders in `%TEMP%\ArmaPaintScratch`), measures the speed of a large brush
and of many layers, and draws the window to a PNG in the temporary folder (`ARMAPAINT_CLASS` picks the vehicle,
`ARMAPAINT_POINTER=x,y` places the pointer).

## Licence

[MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE), as you prefer. See [NOTICE](NOTICE) for credits.

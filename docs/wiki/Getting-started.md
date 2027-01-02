# Getting started

## Install it

You need 64-bit Windows and Arma 3 installed through Steam.

1. Download `ArmaLivery-...-windows-x64.zip` from [Releases](https://github.com/Luminaex/ArmaLivery/releases).
2. Unpack it wherever you like and start `armalivery.exe`. There is no installer; to remove it, delete the folder.
3. Windows may show "Windows protected your PC", because the program is not signed. Choose **More info**, then **Run
   anyway**.

ArmaLivery finds the game through Steam. If that fails, it asks for the folder. Only the official game and Bohemia's own
DLC are read, and the game's files are never changed. The first start takes a little longer, as it looks through the archives.

**If you used it while it was called ArmaPaint:** close ArmaPaint before you start ArmaLivery for the first time. Your
settings, brushes and autosaves then move over by themselves, and `.armapaint` projects still open.

## Keep it up to date

At every start ArmaLivery asks GitHub whether a newer version is out. If so, there is a button for it on the start screen and
in the top bar. It shows what is new; **Update** downloads it, checks that it arrived as published, puts it in the place of the
old one and starts it. Unsaved work is asked about first, and your settings, projects and everything else of yours stay as they
are. If anything goes wrong, the version you have stays.

It has to be able to write to its own folder: if you put it under `C:\Program Files`, download the new zip yourself instead.
[Settings](Settings.md#updates) can turn the question off, and ask at once.

## The tutorial and Guided

At the first start you choose how ArmaLivery looks, and can start the tutorial or skip it. **Guided tutorial** on the start screen has it
at any time. It goes with you through five steps: choose what to paint, give it a base colour, add stripes and lettering, choose how
it shines, and see it in the game. What you paint is real and can be saved. **Leave the tutorial**, at the top right, goes
back to your own setup at any time, and what you painted stays open.

If you like to work that way, choose the setup **Guided** in [Settings](Settings.md#appearance). **All tools**, at the top
right, goes from there to the setup Standard.

## Pick something to paint

Choose **New** on the start screen, or later the button with the model's name at the top. The list holds vehicles, uniforms
and backpacks whose textures a script can replace. Search by name, class or faction, or filter by category. Uniforms and
backpacks that are not public are found by their exact class name.

Models that are painted together are one line with an arrow, such as all HEMTTs in both colours: click it to see them. See
[Variants](Painting.md#variants) and [Other colours](Painting.md#other-colours-of-a-vehicle).

The star at the end of a line makes it a favourite. Favourites and what you painted last are at the top of the list, as long as
nothing is typed in the search field.

## Open your own model

For mod makers: **Open your own model...**, on the start screen and in the File menu, opens a `.p3d` from your disk. You can also
drop it onto the window. **Only use it on models that you made or have permission to use.**

It reads models as Object Builder and the Object Builder add-on for Blender save them (MLOD), and binarised ones (ODOL, versions
73 to 75). A file that is encrypted, damaged or of another version is not opened, and the message says why.

A window then lists the textures of the model. Selections whose names start with `camo` come first, each as one slot, because
those are what a config usually lets a script change. Everything else has a slot for each texture that the model names. For each:

- The tick says whether you want to paint it. What is not ticked is only shown.
- The button says what lies under the paint: a `.paa` or `.png` of yours, whose sides must be powers of two, or a blank canvas in the
  size you choose. If the model names one of the game's own textures, that can be used as well.

ArmaLivery looks for the textures in the folders above the model, as the model names them. It takes a `.png` where there is no
`.paa`. If you choose a file for one that is missing, others that lie in the same folder are found too.

**Model and textures...**, in the Slots tab, opens that window again. It also reads the model anew, so use it after you changed
the model. Paint on a slot that is gone is kept in the project.

A project remembers where the model and the textures are, but does not hold them. If a texture is gone, the window comes up to
choose another; if the model is gone, the message says where it was. [Exporting](Exporting.md#your-own-model) says how to get
the textures into your addon.

## Move around

| In | Do | To |
|---|---|---|
| 3D view | right drag | orbit |
| 3D view | middle drag | pan |
| 3D view | wheel | zoom to the pointer |
| 3D view | **F** | show the whole model |
| 3D view | **1** to **8** | look from a corner, the front, the rear, a side, above or below |
| 3D view | right click | select the slot under the pointer |
| UV view | right or middle drag, wheel | pan, zoom |
| UV view | **Shift+F** | show the whole texture |
| both | **V** | go to the other view, where one is behind the other |

[Settings](Settings.md) has other mouse buttons, such as Blender's, and other keys.

**Show**, over the 3D view, has lighting, wireframe, the grid, glass, and parts that the game hides at first.

## Several things at once

Whatever you open gets a tab of its own, in the strip under the top bar. **+** or **Ctrl+T** makes a new one, **Ctrl+PageDown** and
**Ctrl+PageUp** go through them, and **x**, a middle click or **Ctrl+W** closes one. Each keeps its layers, undo, view and unsaved
changes; a star before the name means that something is not saved. Another variant or colour of what you are painting stays in the
same tab. A project that is open already is shown, not opened twice.

Closing a tab asks about unsaved work, and closing ArmaLivery asks once about all tabs. **Send to game** shows all tabs, and
the export is about the one in front. Every tab takes memory, on the graphics card too, so close those you are done with.

## Save your work

**Ctrl+S** saves a project (`.armalivery`), **Ctrl+O** opens one. A project holds your layers only; the texture under them
comes from the game each time, or from your own files. The start screen lists the projects you used last, as far as their files are still there. You can
also drop a project onto the window to open it.

Unsaved work is also copied in the background, and offered again after a crash.

## Where it keeps things

In `%LOCALAPPDATA%\ArmaLivery`:

| | |
|---|---|
| `settings.json`, `pbo_index.json` | settings, and what is in the game's archives; both can be deleted |
| `panels.json` | where you moved the panels; can be deleted |
| `autosave` | work that was not saved |
| `brushes`, `palettes`, `decals` | your own |
| `remembered.json` | recent projects and colours, what you painted last, and favourites; can be deleted |
| `share` | what you chose to share; can be deleted |
| `log.txt`, `log_before.txt` | what was done and what went wrong since the last start, and the time before; can be deleted |
| `reports` | the last [problem report](Limits-and-questions.md#report-a-problem); can be deleted |
| `crash.txt` | what went wrong the last time it had to close; can be deleted |

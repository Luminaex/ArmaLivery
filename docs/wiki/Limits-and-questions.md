# Limits and questions

## What it cannot do

- **Mods and Creator DLC**: only the official game and Bohemia's own DLC are listed. Mod makers can open
  [a model of their own](Getting-started.md#open-your-own-model).
- **Models of your own** are shown as they are saved, in their most detailed view from outside. Their doors do not move, and nothing
  that a config or an `.rvmat` says is taken into account.
- **Vests, helmets and other gear** whose textures a script cannot replace. The same goes for some slots; the Slots tab says
  why. The patches on a soldier's shoulders (`insignia` and the squad's logo) are set in other ways.
- **The game's shading**: the 3D view shows [materials and finishes](Painting.md#material-and-finish) only roughly; **Send to
  game** is the real check. Apart from the gloss finish and Glow, they have been little tried in the game.
- **Materials in your own mission**: only vehicles have them. They are for multiplayer on the game's own maps. They do not work in a
  singleplayer mission that is packed as a `.pbo`. See [Materials in a mission](Materials-in-a-mission.md).
- **Glow, and a colour of the lights of their own, for a layer**: the game has one material for each slot, so only the whole slot can
  have them. Shine, relief, heat and the look of carbon fibre or metallic paint can differ from layer to layer.
- **PSD files and videos**: see [which pictures can be used](Painting.md#texts-and-pictures). Textures are exported as `.paa` and PNG.
- **Posing**: soldiers stand in the model's rest pose, without head, vest, helmet and weapon.
- Text and pictures do not reach the far side, hidden parts or what lies behind something. They stretch where the surface
  bends away steeply.
- Moved paint is laid on in a straight line: beyond a sharp edge it looks stretched, and over a window or past the end of the model
  it is cut off. The line at the bottom says how much, as a rough figure, before you put it down.
- An outline or shadow follows a stroke when it ends, not during it, and paint that is less than half opaque gets no outline.

Pen pressure has not been tried with a real tablet, and the program has been tried on few PCs.

## Questions

**Does it change my game, or can it get me banned?** It only reads the game's files. What you paint goes into a mission
folder.

**Will others see my livery?** Yes, if the textures are in the mission they play and its script puts them on. Nobody needs a mod.

**How do I get my materials into a mission, or send them to somebody?** Export to any folder. All that is in it goes to the folder that you name,
such as `textures` next to the `mission.sqm`, and the code to the vehicle's init field or a server script: [step by step](Materials-in-a-mission.md).

**Can I sell what I make?** Exported textures are based on the game's own. Read Bohemia Interactive's
[usage rules](https://www.bohemia.net/en/community/game-content-usage-rules) first.

**"Arma 3 could not be read".** Choose the folder that holds `arma3.exe`. If the game was just updated, let Steam finish.

**The left side changes when I paint the right.** Both use the same place on the texture. **Shared** shows where.

**Nothing changes in the game after Send to game.** See [Exporting](Exporting.md).

**Can I open a model from a mod?** Only do so if you made it or have permission to use it. ArmaLivery does not look into mods, and
does not open files that are encrypted.

**Does it send anything over the internet?** Only the question whether there is a newer version, to GitHub, at every start.
[Settings](Settings.md#updates) can turn that off.

**The update failed.** The version you have stays. Close other ArmaLivery windows and try again, or download the zip from
[Releases](https://github.com/Luminaex/ArmaLivery/releases) and unpack it over the old folder.

**It closed by itself.** Start it again: it offers the painting that was not saved, and to report what went wrong.

**A project does not open in an older version.** Projects saved in 0.1.4 or newer do not open in 0.1.3 or older, whatever is in
them. Projects from older versions open in newer ones.

**Can I open several vehicles?** Yes, each in a [tab](Getting-started.md#several-things-at-once) of its own.

**Can I open two windows?** Yes, but the settings, favourites and recent projects of the one that changes them last are kept.

**It does not start.** It needs a graphics driver with DirectX 12 or Vulkan. Update the driver, then report it with the message
that you see.

## Report a problem

**Report a problem...**, on the start screen and in the File menu, puts what helps to find a bug into one zip file:

| | |
|---|---|
| `about.txt` | the versions of ArmaLivery and Windows, the graphics card and its driver, and the class that is open |
| `log.txt`, `log_before.txt` | what you did since the last start and the time before, with every error message |
| `crash.txt` | where the program broke off, if it ever closed by itself |
| `settings.json` | your settings |

You can read all of it before it is written. Your user name, the name of your computer and those of your Arma 3 profiles are taken
out; names of your folders and projects can still be in it. Paintings, textures and files of the game are not.

Nothing is sent by itself. **Open GitHub** opens the form for bugs and **Open folder** shows the zip, which you drag into the
form.

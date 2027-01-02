# Exporting to the game

## See it while you paint

1. Press **Send to game**. With several Arma 3 profiles, ArmaLivery asks once which one you play with;
   [Settings](Settings.md) can change it.
   The button beside it chooses the map: **Virtual Reality**, which loads fast, or **Altis**, on the main runway.
2. In Arma 3, open the editor on that map, open the scenario `ArmaLivery_live_test` and play it in singleplayer. Each map has
   a scenario of its own, which shows only what was sent to it. What is open stands in a row in front of you, each tab with its own painting. The action menu (the mouse wheel)
   takes you to each: **Go to ...**.
3. Paint on, press **Send to game** again and switch back to the game: it changes after about a second. What you opened in the
   meantime comes along, and what you closed goes.

The action menu also sets the time of day, and warms or cools the engines of the vehicles. You carry a laser designator, whose
thermal view (the key for night vision, pressed twice) shows layers that are marked as **Thermal**.

It needs no mod, but Arma 3 2.20 or newer. If nothing changes, look whether the scenario is really playing and whether it is
in the profile that you play with. A profile that the game was told to keep elsewhere (`-profiles`) is not found. It has been
tried in the game with one vehicle and with several; uniforms and backpacks not yet. A scenario that is still being played from
ArmaLivery 0.1.2 or older has to be started again once.

The mission is a folder in the profile's `missions`. You may change it in the editor (time of day, weather), but `init.sqf` is
put back to ArmaLivery's own. ArmaLivery never writes to a folder of that name that it did not make. You can delete it while the
game is closed; the next **Send to game** makes it again.

## Use it in your own mission

**Export...**, in the top bar and in the **File** menu, writes a `.paa` and a `.png` for each slot that has paint on a shown layer, and a text file with the code
that applies them. Choose a folder inside your mission's folder, such as `textures` next to `mission.sqm`. Outside a mission it
asks [which folder of the mission](Materials-in-a-mission.md#1-export) you will copy the files to, as the code has that in it. **Open folder**
shows the files afterwards.

## Vehicles

For a vehicle placed in the editor, paste the code from the export window (also in `..._init.txt`) into its init field, for example:

    this setVariable ["BIS_enableRandomization", false];
    this setObjectTexture [0, "textures\c_hatchback_01_f_0_camo1_co.paa"];

Preview the mission. The vehicle must be of the class you painted.

For a vehicle that a script on a multiplayer server makes, `..._init.txt` has a second part. Put it after the line that makes the vehicle,
which the code calls `_vehicle`, and run it on the server only. It reaches every player from there. Run it again after a respawn.

The squad logo has a name instead of a number: `this setObjectTexture ["clan", "textures\..._clan_ca.paa"];`. It has not been
tried in the game yet. When a player whose own squad has a logo gets in, the game may put that one in its place.

## Materials and finishes

If a vehicle has a [material or a finish](Painting.md#material-and-finish), **Export** writes that too, into a folder `materials`. Copy all that
you exported to the folder that you named, such as `textures` next to `mission.sqm`, and use the same code as above. It works in multiplayer, on the game's own maps.

**[Materials in a mission](Materials-in-a-mission.md)** is the full guide: the folders, both codes, maps, packing the mission, sharing it, and what to do
if something is wrong. Exported materials have not been tried in the game yet.

## Variants

If you painted several [variants](Painting.md#variants), every texture is written once. A file is named after the variant that
was open when its texture first came up. The export window shows the code for the open variant, **Code for** that of the others,
and the text file has it for all of them. **Send to game** shows the open one of each tab.

The squad logo is only in the code of the variant that is open.

## Colours

An export has your paint over the [colour](Painting.md#other-colours-of-a-vehicle) that is open, for all variants in that colour.
To have it over another colour too, choose that one and export again: its files have other names, so both fit in one folder.
What you painted on a part that this colour does not have is left out, and the export window says so.

## Uniforms and backpacks

1. In the editor, give the soldier the uniform or backpack you painted, and the variable name `wearer`.
2. Paste the code from the export window (also in `..._initServer.txt`) into `initServer.sqf` in the mission's folder.
3. Preview the mission.

A mission cannot add a new uniform; a script can only put the texture on. It is lost when the soldier changes uniform or
backpack, so the script has to run again then, and after a respawn.

## Your own model

For a [model of your own](Getting-started.md#open-your-own-model) there are only textures: a `.paa` and a `.png` for each slot that has
paint. They have the names that the model has for them, so they can go to the same place in your addon. A slot without a texture is
named after the model and its selection. There is no code, and **Send to game** leaves it out and says so,
because the game does not know the model.

An export never writes over a file that lies under your paint: choose another folder.

## A picture to share

**Export GIF...**, in the **File** menu, saves a looping picture of the model turning round once. The window shows how it
will look; **Turning** plays it.

**Camera.** At first it looks from where the 3D view does, with all of the model in the picture. To change that, drag the picture and scroll over it, or set:

- **Start**: what the first picture shows. 0° is the front, 90° the right side, -90° the left and 180° the rear.
- **Tilt**: 0° is level with the model, 90° looks straight down, and below 0° looks from under it.
- **Zoom**: 100% is as large as it can be all the way round. Above that, parts of it are cut off.
- **Turn the other way**.

**Use the 3D view** takes the direction and the distance that the 3D view has now. **Reset** goes back to how it was at first.

**Behind it:**

- **The background of the 3D view**, as you see it now.
- **Dark**, **Light** or **My own colour**.
- **None**: see-through, so that it shows whatever it is put on. A GIF has no half-transparent pixels, so edges are a little rougher
  than on a colour, and clear glass with nothing behind it becomes a hole.

All of this is kept for the next time.

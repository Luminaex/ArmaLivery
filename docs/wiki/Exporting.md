# Exporting to the game

**Export...** writes a `.paa` and a `.png` for each slot that has paint on a shown layer, and a text file with the code
that applies them. Choose a folder named `textures` inside your mission's folder, next to `mission.sqm`.

## Vehicles

Paste the code from the export window (also in `..._init.txt`) into the vehicle's init field, for example:

    this setVariable ["BIS_enableRandomization", false];
    this setObjectTexture [0, "textures\c_hatchback_01_f_0_camo1_co.paa"];

Preview the mission. The vehicle must be of the class you painted.

## Uniforms and backpacks

1. In the editor, give the soldier the uniform or backpack you painted, and the variable name `wearer`.
2. Paste the code from the export window (also in `..._initServer.txt`) into `initServer.sqf` in the mission's folder.
3. Preview the mission.

A mission cannot add a new uniform; a script can only put the texture on. It is lost when the soldier changes uniform or
backpack, so the script has to run again then, and after a respawn.

## A picture to share

**Export GIF...** saves a looping picture of the model turning round once.

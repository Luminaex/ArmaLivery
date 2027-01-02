# Materials in a mission

How to use a vehicle with a [material or a finish](Painting.md#material-and-finish) in your own mission, or send it to somebody.
For paint alone, see [Exporting](Exporting.md#vehicles).

**In short:** export, put everything in the folder that you named, such as `textures` next to `mission.sqm`, paste the code, and play it in multiplayer.

Exported materials have [not been tried in the game yet](#not-verified-yet). Please [say so](Limits-and-questions.md#report-a-problem) if
something here does not work.

## 1. Export

**Export...**, in the top bar. Choose one of these folders:

| Folder | Good for |
|---|---|
| any folder outside a mission | sending it to somebody, or copying it into a mission yourself |
| the folder `textures` in your own mission | working on that mission: the editor's preview shows the materials too |

Save the mission in the editor before you export into it, so that there is a `mission.sqm`.

Outside a mission ArmaLivery then asks **where it will be in the mission**: the folder that you will copy the files to, as seen from
`mission.sqm`. It starts with `textures`, or what you wrote the last time. The code and the materials have this folder in them, so to use another one later,
export again. In a mission it is not asked, because the folder that you chose is the one.

## 2. Put the files in the mission

If you exported outside the mission, copy **everything** in the folder to the one that you named, here `textures`. It has to look like this, here for a Ghost Hawk:

```
MyMission.Altis
├── mission.sqm
├── initServer.sqf                                (only if you have one)
└── textures
    ├── b_heli_transport_01_f_0_camo1_co.paa      the paint
    ├── b_heli_transport_01_f_0_camo1_co.png      the same to look at; the game does not need it
    ├── b_heli_transport_01_f_init.txt            the code; the game does not need it
    ├── b_heli_transport_01_f_readme.txt          these steps in short; the game does not need it
    └── materials
        ├── b_heli_transport_01_f_0_camo1_smdi.paa     shine
        ├── b_heli_transport_01_f_0_camo1_nohq.paa     relief, if there is any
        ├── b_heli_transport_01_f_0_camo1_altis.rvmat  the material on Altis
        └── b_heli_transport_01_f_0_camo1_vr.rvmat     and one for each other map
```

Do not rename or move anything in it: the materials and the code have these paths in them. There can also be `_ti_ca.paa` (heat) and
`_dt.paa` (the pattern of a whole slot). A material without maps of its own, such as plain chrome, is a single `.rvmat` that works on every map.

If you exported into the mission, leave the files where they are. The code has the right path.

### Several skins for one vehicle

Two skins of the same class have files of the same names, so give each a folder of its own, both for the export and in the mission:

```
MyMission.Altis
├── mission.sqm
└── Data
    └── Textures
        └── Vehicles
            └── Police
                ├── van_skin1
                │   ├── b_gen_van_02_vehicle_f_0_camo1_co.paa
                │   └── materials
                └── van_skin2
                    ├── b_gen_van_02_vehicle_f_0_camo1_co.paa
                    └── materials
```

For the first, write `Data\Textures\Vehicles\Police\van_skin1` when you are asked. This also suits a framework that has a folder for each skin.
Letters from A to Z, digits, spaces and `_` `-` `.` can be in it; a drive or `..` cannot.

## 3. Use the code

`..._init.txt` has two codes. Use **one** of them for a vehicle.

### A vehicle placed in the editor

1. Place the vehicle. It must be of the class that you painted.
2. Double click it and paste the **first** code into its **Init** field. The export window shows the same code.

### A vehicle that a server script makes

Put the **second** code directly after the line that makes the vehicle, and call the vehicle `_vehicle`:

```sqf
// on the server only, for example in initServer.sqf
private _vehicle = createVehicle ["B_Heli_Transport_01_F", getMarkerPos "heli_spawn", [], 0, "NONE"];

// the second code from the text file follows here
```

Run it once, on the server. It reaches the players from there. After a respawn there is a new vehicle, so run it again for that one.

### Several variants

If you painted several [variants](Painting.md#variants), the text file has both codes for each of them, under its name and class.

## 4. Try it

In the editor, choose **Play in Multiplayer**. The plain singleplayer preview shows the materials only if you exported into the mission.

## 5. Put it on a server

1. In the editor, choose **Scenario**, **Export**, **Export to Multiplayer**. That makes `MyMission.Altis.pbo`. Any other tool that packs a
   mission will do as well. Keep the map's name at the end, as in `.Altis`.
2. Copy the `.pbo` into the folder `mpmissions` of the server.

Players get the files with the mission and need no mod.

## Which maps

The game finds the maps of a material only by their whole path, and in multiplayer the name of the map is in it. So there is an `.rvmat` for each of
these, and the code takes the right one:

| Map | Ending |
|---|---|
| Altis | `_altis.rvmat` |
| Stratis | `_stratis.rvmat` |
| Malden | `_malden.rvmat` |
| Tanoa | `_tanoa.rvmat` |
| Livonia | `_enoch.rvmat` |
| Virtual Reality | `_vr.rvmat` |

For a map from a mod, export into a mission on that map: its folder ends in the name of the map, and ArmaLivery adds a file for it.

## Share it

- **Exported outside a mission:** send the whole folder. Nothing of your PC is in it.
- **Exported into a mission:** first delete the files in `materials` that end in `_editor.rvmat`. They are for the preview on your PC and hold the
  path of the folder, which can have your name in it. Multiplayer does not need them.

## If something is wrong

| What you see | What to do |
|---|---|
| The vehicle has its paint but the game's own shine | Play it in multiplayer, not in the singleplayer preview, and on one of the maps above |
| A chat message "ArmaLivery: a material is not shown here, as there is no ..." | That file is missing for this map. Copy the folder `materials` again, or export into a mission on that map. In the singleplayer preview the message is normal if you exported outside the mission |
| The same in the server's log, with "on this map" | The same, for a vehicle from a server script |
| "Picture ... not found", or no paint at all | The files are not in the folder that you named in the export, as seen from `mission.sqm`. With an export into the mission, it was moved since then |
| The preview lost the materials after you moved or renamed the mission | Export again |
| It works in multiplayer, but not in a singleplayer mission packed as a `.pbo` | That is not possible. The paint does work there |
| The shine is gone after the vehicle was damaged | The game may put its own material back. The paint stays |
| It looks different from the 3D view | The 3D view is only rough. Compare with [Send to game](Exporting.md#see-it-while-you-paint) |

## Not verified yet

- No exported material has been tried in the game, in the editor or on a server. **Send to game** shows materials in another way.
- It is not known whether players who join later see the materials that a server script set.

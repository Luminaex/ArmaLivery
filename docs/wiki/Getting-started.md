# Getting started

## What you need

- Windows (64-bit) and Arma 3 installed through Steam.
- [Rust](https://rustup.rs) and the Visual Studio C++ build tools. There is no download of a ready-made program yet.

## Run it

In the folder with the source:

    cargo run --release

The program ends up at `target\release\armapaint.exe`. To open an object straight away, give its class name:

    cargo run --release -- C_Hatchback_01_F

ArmaPaint finds the game through Steam. If that fails, or you want another copy, use **Arma 3 folder...**. Only the
official game and Bohemia's own DLC are read, and the game's files are never changed.

## Pick something to paint

The list holds vehicles, uniforms and backpacks whose textures a script can replace. Search by name, class or faction, or
filter by category. Uniforms and backpacks that are not public are found by their exact class name.

## Move around

| In | Do | To |
|---|---|---|
| 3D view | right drag | orbit |
| 3D view | middle drag | pan |
| 3D view | wheel | zoom to the pointer |
| 3D view | **F** | frame the model |
| 3D view | right click | select the slot under the pointer |
| UV view | right or middle drag, wheel | pan, zoom |

The 3D view shows the colour textures with simple lighting, not the game's shading.

## Save your work

**Ctrl+S** saves a project (`.armapaint`), **Ctrl+O** opens one. A project holds your layers only; the texture under them
comes from the game each time. Unsaved work is also copied in the background, and offered again after a crash. Settings,
autosaves and your brushes are kept in `%LOCALAPPDATA%\ArmaPaint`.

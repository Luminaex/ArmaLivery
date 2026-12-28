# ArmaLivery Reforger

Paint the vehicles of Arma Reforger in 3D, and get a mod that puts the painted vehicle into the game beside the original.

ArmaLivery Reforger is a Windows program that opens the vehicles in your own copy of the game. You paint on the model or on
its flat texture, with layers, brushes, texts and pictures. It is a sibling of
[ArmaLivery](https://github.com/Luminaex/ArmaLivery) for Arma 3, and is not finished.

## What you need

- 64-bit Windows and Arma Reforger from Steam.
- Arma Reforger Tools, free on Steam, to try a mod in the game and to publish it. Painting and exporting work without.

## Try it in the game

**Try in game** packs the painted vehicle as it is now and starts Arma Reforger with it. Close Workbench and the game before.
Then play **Game Master - Everon** or **Arland** from the scenarios, open the **Entity Browser** and search for the mod's name.

The game started this way has settings and saves of its own, in `%LOCALAPPDATA%\ArmaLiveryReforger\game`, and none of your mods
from the Workshop. Your project and your exports stay as they are.

## Publish it

**File > Publish...** leads through it.

1. The first time, you publish the mod yourself: **Open in Workbench** opens it there, and the window lists the steps. Come back
   afterwards and press **It is published**.
2. From then on, write what changed and press **Publish update**. Workbench uploads the new version without a window, with the
   account that you use there. This program never asks for your login.

The project's file keeps which version is on the Workshop.

**Your mod has to be free.** The licence of Arma Reforger Tools allows non-commercial use only, for the tools and for what is made
with them. Everybody who is to see the vehicle on a server needs the mod.

## Build it

This branch builds against ArmaLivery's shared code. Put ArmaLivery's `own-model-and-shared-ui` branch (`master` once that is merged)
beside this folder, under the name `ArmaPaint`. Then `cargo build --release`.

`cargo test` needs no game. `cargo test --release -- --ignored --test-threads=2` reads the installed game, and
`packs_a_mod_for_trying` among those runs Workbench for some seconds, without a window.

## Small print

The code is [MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE), as you prefer; [NOTICE](NOTICE) has the credits. This is a fan
project, not made or endorsed by Bohemia Interactive. It contains no game files and never changes yours.

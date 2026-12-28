# Arma Reforger

ArmaLivery Reforger is the sibling program for Arma Reforger vehicles. It is an early version, with its own download and its code
on the [`reforger` branch](https://github.com/Luminaex/ArmaLivery/tree/reforger).

## Get started

You need 64-bit Windows and Arma Reforger from Steam. To try a mod in the game or publish it you also need Arma Reforger Tools,
free on Steam; painting and exporting work without.

Download the `ArmaLiveryReforger` zip from [Releases](https://github.com/Luminaex/ArmaLivery/releases?q=Reforger), unpack it and
start `armalivery-reforger.exe`. Windows may say that it protected your PC, because the program is not signed: choose
**More info**, then **Run anyway**. It does not look for newer versions, so come back there for them.

It paints the vehicles of the game itself, not those of mods, and no uniforms. Painting works as in
[ArmaLivery](Painting.md).

## Try it

**Try in game** packs the painted vehicle as it is now and starts Arma Reforger with it. It needs Arma Reforger Tools. Close
Workbench and the game before. Then play **Game Master - Everon** or **Arland** from the scenarios, open the **Entity Browser**,
search for the mod's name and place the vehicle.

The game started this way has settings and saves of its own, in `%LOCALAPPDATA%\ArmaLiveryReforger\game`, and none of your mods
from the Workshop. Your project and your exports stay as they are.

## Export it

**File > Export...** writes the mod as a project for Arma Reforger Tools, into a folder of its own. To look at it, start the tools,
choose **Add Existing Project** and open the `addon.gproj` in that folder. The mod has a test world with the painted vehicle
beside the original.

## Publish it

**File > Publish...** leads through it.

1. The first time, you publish the mod yourself: **Open in Workbench** opens it there, and the window lists the steps. Come back
   afterwards and press **It is published**.
2. From then on, write what changed and press **Publish update**. Workbench uploads the new version without a window, with the
   account that you use there. This program never asks for your login.

The project's file keeps which version is on the Workshop.

Publishing from the program is new, and has not been used for a real mod yet. Check on the Workshop that the new version arrived.

**Your mod has to be free.** The licence of Arma Reforger Tools allows non-commercial use only, for the tools and for what is made
with them. Everybody who is to see the vehicle on a server needs the mod.

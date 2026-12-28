# Building

You need Windows, [Rust](https://rustup.rs) (stable), the Visual Studio C++ build tools and Git. The source is on the `reforger`
branch:

    git clone --branch reforger https://github.com/Luminaex/ArmaLivery ArmaLiveryReforger
    cd ArmaLiveryReforger
    cargo run --release

The program ends up at `target\release\armalivery-reforger.exe`. The path of a prefab opens that vehicle straight away:

    cargo run --release -- Prefabs/Vehicles/Wheeled/UAZ469/UAZ469_covered_CIV_blue.et

The painting is shared with ArmaLivery for Arma 3. Cargo fetches it from that repository, at the commit that `Cargo.toml` names.
To take a newer one, change `rev` for both crates there.

## Tests

    cargo test                                             needs nothing
    cargo test --release -- --ignored --test-threads=4     reads the installed game

Of the second set, `packs_a_mod_for_trying` needs Arma Reforger Tools and runs Workbench for some seconds, without a window.
Nothing is published. They write to folders of their own in `%TEMP%\ArmaLiveryReforgerScratch`, never to your settings.

`draws_the_pictures_for_the_readme` draws the pictures in `docs/media`. In its folder there, ffmpeg makes the GIF:

    ffmpeg -framerate 20 -i turntable\%03d.png -vf "split[a][b];[a]palettegen[p];[b][p]paletteuse=dither=bayer" turntable.gif

## The zip

    cargo install cargo-about --locked --features cli
    tools\package\package.ps1

makes `target\package\ArmaLiveryReforger-<version>-windows-x64.zip` with the program, the licences and the list of everything it
is built from, and beside it a `.sha256` file with its checksum.

On GitHub, tag a release `reforger-v<version>` and do not mark it as the latest one: ArmaLivery for Arma 3 takes the latest release
of the repository for an update of its own.

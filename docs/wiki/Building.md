# Building

You need Windows, [Rust](https://rustup.rs) (stable) and the Visual Studio C++ build tools.

    cargo run --release

The program ends up at `target\release\armalivery.exe`. A class name opens that object straight away:

    cargo run --release -- C_Hatchback_01_F

## Tests

    cargo test                                                         needs nothing
    cargo test --release -- --ignored --nocapture --test-threads=4     reads the installed game

Without the limit to four at a time, the second set can fill a graphics card of 12 GB, and the driver then stops it. It writes
to folders of its own in `%TEMP%\ArmaLiveryScratch`, never to your settings or your Arma 3 profile. `ARMALIVERY_CLASS=...`
with the test `draws_a_vehicle` draws the window for one object to a PNG, and `draws_the_pictures_for_the_readme` makes the
pictures in `docs/media`.

## The zip

    cargo install cargo-about --locked --features cli
    tools\package\package.ps1

makes `target\package\ArmaLivery-<version>-windows-x64.zip` with the program, the licences and the list of everything it is
built from, and beside it a `.sha256` file with its checksum.

## Publish a release

1. Set `version` in `Cargo.toml` (three numbers, higher than the last), run `cargo build` so that `Cargo.lock` follows, and
   commit both to `master`.
2. Tag that commit and push the tag: `git tag v0.2.0`, then `git push origin v0.2.0`. The tag must be the version with a `v`.
3. GitHub runs the tests, builds the zip and its checksum, and puts both on a draft release. Nobody else sees that yet.
4. Download the zip from the draft and try it. Write what is new into the draft: ArmaLivery shows that text to everybody as it
   is, so use plain sentences.
5. **Publish release**, as the latest one and not as a pre-release. From then on every ArmaLivery offers it.

Do not rename or replace the two files of a release: an update is only installed if the zip has the published checksum. While the
repository is private nobody is offered anything, as GitHub does not show its releases.

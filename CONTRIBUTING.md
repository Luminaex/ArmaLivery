# Contributing

Thank you for helping. You can report a bug, ask for a feature, change the code, or share brushes, palettes and decals.
ArmaPaint is a working name; the repository is called ArmaLivery.

## The one rule that matters most

**Nothing from Arma 3 or any other game goes in this repository**, and nothing made from such files: no textures,
models, configs, archives, exported liveries or traced copies. This applies to issues and pull requests too.

## Code

You need Windows, [Rust](https://rustup.rs) (stable) and the Visual Studio C++ build tools. [README.md](README.md) says
how to run the program and the tests, and [PLAN.md](PLAN.md) what is planned. For anything large, open an issue first.

Before a pull request:

    cargo fmt --all --check
    cargo clippy --all-targets -- -D warnings
    cargo test

If you have the game and your change touches reading it, painting or export, also run
`cargo test --release -- --ignored --nocapture`. The automated build cannot: it has no game.

- UK spelling in prose, comments and interface text; identifiers and API names as they are.
- Simple over complex, one way to do each thing, no fallbacks. An error says what failed and with which file.
- Tests build their own small files. A test that reads the installed game is `#[ignore]`. Never hard-code the game's
  folder.
- No GPL dependencies. Anything copied or learned from elsewhere gets a line in [NOTICE](NOTICE).

Code is licensed under [MIT](LICENSE-MIT) OR [Apache-2.0](LICENSE-APACHE), at the user's choice. By sending a pull
request you agree that your contribution is licensed that way, without further terms.

## Community content

Brush presets, colour palettes and image decals (stripes, chevrons, hazard marks, generic symbols) go in
[community/](community). Each folder has a README with its format.

- **Original work only.** You made it yourself. Nothing downloaded, traced or taken from someone else.
- **Nothing from Arma 3 or other games.**
- **No real logos, crests or insignia**: no NHS, police, military, Red Cross or company marks.
- **No fonts**, neither font files nor alphabets made into pictures or tips.
- **Released under [CC0 1.0](community/LICENSE)**: anyone may use it for anything, with no credit required. You cannot
  take that back later.

You do not need to know git: on GitHub, open the folder, choose **Add file > Upload files** and GitHub offers to make
the pull request.

## Bugs and ideas

Use the issue forms. For security problems see [SECURITY.md](SECURITY.md).

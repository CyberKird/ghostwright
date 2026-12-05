# Ghostwright

<p align="center">
  <img src="assets/app-icon/ghostwright-1024.png" alt="Ghostwright" width="160">
</p>

Study how any program, website, game, video, picture or 3D model works, with the evidence behind every
answer. Then have a coding agent build your own version and check it against the original with real
measurements. One engine, written in Rust, driven from a desktop app, a command line and an MCP server.

Ghostwright is a fork of [Craft Anything](https://github.com/storytold/craft-anything) by the ArtCraft
Team and contributors (MIT or Apache-2.0). The upstream engine, tools and tests are all here; this fork
renames the product, replaces the brand and icon, and adds what is listed below.

## What this fork adds

- **Video.** `video_decompose`, `video_review_apply`, `video_report_show`, `video_reports_compare` take a
  video apart shot by shot through the optional local program
  [rea-video](https://github.com/JuneYaooo/rea-video) (real footage, AI, 3D or screen recording,
  overlays, subtitles, edit rhythm). It runs on your computer and needs no API key: the connected agent
  looks at the shot images and writes the judgement, and the tool merges it with the pixel statistics.
- **Pictures.** `image_inspect`, `image_palette`, `image_regions`, `image_compare`: size, alpha, EXIF
  (GPS is only reported as present), perceptual hashes, design-token palettes with contrast ratios,
  layout regions, and a rebuilt-versus-original comparison with a heatmap and the differing regions.
- **3D models.** `assets_model_inspect` and `assets_models_compare` read glTF, GLB, OBJ, STL and PLY:
  counts, bounds, materials, textures, UVs, skins, animations and an issues list, with every limit
  stated in the result.
- **Ghidra, easier.** `GHIDRA_INSTALL_DIR` is honoured, so an existing Ghidra is found without settings.
  In Deep mode the pseudo-C comes from Ghidra; the built-in engine stays the fast first look.
- **One agent skill** for every kind of target, installed by `ghostwright-cli setup`: how to route a
  target, the evidence discipline, quality gates and costs.

Heuristic results (palette roles, text-likelihood of a region, unit guesses, AI-or-not verdicts) are
labelled as such in their output.

## Clean room or Deep

- **Clean room** (default): nothing inside the original is read. Ghostwright works from what a visitor
  could see: screenshots, visible text, measured layout, colours, fonts and spacing.
- **Deep**: every tool is available, for your private use: a program's code and files are read with the
  built-in engines and Ghidra, a website's JavaScript is read. Three kinds of file have their own rule: the picture tools read only the paths you give them, in either mode; `video_decompose` reads, in Clean room, only videos you added to the project; the 3D model tools need Deep mode, because a model's meshes and materials are the asset itself.

Switch with `ghostwright-cli settings-set --key deep_mode --value true`, or `--deep` for one run.
This is a rule about what Ghostwright offers; it is not an operating-system sandbox.

## Status

Early alpha, like the upstream project it is forked from. What works, what is partial and what is
next is in [docs/STATUS.md](docs/STATUS.md); the tool-by-tool checklist is
[docs/tool-status.md](docs/tool-status.md). The additions of this fork (video, pictures, 3D models,
the Ghidra variable, the skill) were each run through the real command line on sample files and have
their own tests. Eight upstream tests (Ghidra analysis, command classification and two interface tests) fail on Windows both here and in the untouched upstream commit. A few tests also assume no Ghidra is installed, so run the suite with `GHIDRA_INSTALL_DIR` unset.

**Responsible use.** Use Ghostwright on software you own or are allowed to examine. It never bypasses
DRM, logins or anti-cheat. Rebuilds recreate layout, style and behaviour from evidence; do not copy
logos, photos or text unless you own them or have permission.

## Build and run

Requires Rust 1.97 or newer. On Debian or Ubuntu the desktop app also needs
`build-essential libxkbcommon-dev libxkbcommon-x11-0 libwayland-dev libx11-dev libxrandr-dev libxi-dev libgl1-mesa-dev libgtk-3-dev`.

```
git clone https://github.com/CyberKird/ghostwright && cd ghostwright
cargo run --release -p craft-anything          # the desktop app (binary: ghostwright)
cargo install --path apps/craft-anything-cli   # the CLI (binary: ghostwright-cli)
ghostwright-cli doctor                         # checks the install, agents and engines
ghostwright-cli setup --dry-run                # shows what it would connect, then add --yes
```

The crates keep their upstream `craft-anything-*` names so upstream changes merge cleanly; the
binaries, bundle id and user-visible names are Ghostwright's.

## Ghidra

Ghostwright finds Ghidra through the folder set in Settings, its own engine store, `GHIDRA_INSTALL_DIR`,
PATH or a standard folder. It needs Java 21 or newer.

```
ghostwright-cli settings-set --key engines.ghidra.install_dir --value '"C:/Tools/ghidra"'
ghostwright-cli settings-set --key engines.ghidra.java_home --value '"C:/Program Files/Eclipse Adoptium/jdk-25"'
ghostwright-cli settings-set --key deep_mode --value true
```

The first analysis of a program takes minutes (longer for big ones); the result is cached by the
program's sha256, so later calls take seconds. `ghostwright-cli engines-list` shows what was found.

## Use it from an agent

Every tool is a CLI subcommand and an MCP tool (`ghostwright-cli commands` lists them all, also in
[docs/tools.md](docs/tools.md)). `ghostwright-cli mcp` serves them to any MCP client.
`ghostwright-cli setup` connects Claude Code, Codex, Cursor, Gemini CLI, VS Code and others and installs
the skill. Building needs a coding agent signed in on your computer; see [docs/claude-code.md](docs/claude-code.md)
and the other agent notes in `docs/`.

```
ghostwright-cli core-target-triage /path/to/program
ghostwright-cli image-compare --json '{"original": "a.png", "rebuilt": "b.png"}'
ghostwright-cli rebuild https://example.com "Recreate this website"
```

Installing a project's dependencies runs code. Ghostwright asks before a kind of command it has not
seen in the project; choose "always allow" for npm only for projects whose dependencies you trust.

## Layout

`crates/` holds the layered engine (evidence and formats at the bottom, the egui app at the top),
`apps/` the desktop app, the CLI and the web viewer, `docs/` the guides and the generated tool list.
[AGENTS.md](AGENTS.md) and [docs/extending.md](docs/extending.md) say where each kind of change goes.

## License and credits

Dual-licensed under MIT or Apache-2.0, at your option ([LICENSE-MIT](LICENSE-MIT),
[LICENSE-APACHE](LICENSE-APACHE)). Copyright (c) 2026 the ArtCraft Team and the Craft Anything
contributors for the upstream work; the additions in this fork are under the same terms. Required
notices are in [NOTICE](NOTICE) and [ATTRIBUTION.md](ATTRIBUTION.md). The ArtCraft name, logos and
raven icon are the ArtCraft Team's trademarks and are not part of this fork.

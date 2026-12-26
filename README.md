# vsmod

A lightweight Rust CLI for managing Vintage Story mods, initially on Linux, using the official ModDB API. The current milestone is **read-only**: it never installs, removes, updates, or writes game files.

## Build and use

Requires stable Rust with edition 2024 support.

```sh
cargo build --release
./target/release/vsmod --mods-dir /path/to/VintagestoryData/Mods list
./target/release/vsmod search river
./target/release/vsmod info riveratlas
./target/release/vsmod info https://mods.vintagestory.at/riveratlas
./target/release/vsmod --mods-dir /path/to/VintagestoryData/Mods check --game-version 1.22.8
./target/release/vsmod check --allow-prerelease
```

`list` inspects root `modinfo.json` files in ZIPs and immediate child directories, without extraction or contacting ModDB. Use `list --verbose` to show paths. Entries are sorted by name, case-insensitively. Errors in individual archives are reported as warnings. It ignores directories without metadata and files other than ZIPs. It does not inspect DLL-only mods or nested ZIP metadata. `search`, `info`, and `check` download the ModDB catalog once per invocation; no persistent cache is currently used. Search ranks exact name, ID, and alias matches first. `info` also fetches the selected mod's detail. Ambiguous identifiers are rejected; use the numeric ModDB ID shown by search.

`check` plans updates but never applies them. It requires a target game version and a mods directory. It identifies installed mods using their internal IDs, reports unpublished and ambiguous mods without treating them as broken, and continues when an individual detail request fails. Duplicate installed IDs are ambiguous. Pins are excluded. Malformed local archives are reported as warnings. The `install`, `update`, `remove`, `pin`, and `unpin` commands remain placeholders.

### Release and dependency policy

- A release is eligible only if a game-version tag exactly matches the configured target. Tags are not inferred from mod versions, and a tag for an earlier game patch does not establish support for a later patch. Missing, empty, or unrecognized tags introduce uncertainty and prevent an update proposal.
- Mod versions are compared as dot-separated unsigned integer components, with missing trailing components treated as zero. Recognized prerelease suffixes are `-alpha`, `-beta`, `-pre`, and `-rc`, optionally followed by numeric components such as `.1` or `2`; their order is alpha < beta < pre < rc < stable. A higher numeric core sorts ahead of a lower one. Unsupported syntax, missing versions, and integer overflow are unordered: vsmod reports uncertainty rather than selecting a potentially unsafe update.
- Prereleases are excluded by default. `check --allow-prerelease` enables them for that run; otherwise `allow_prerelease` in the configuration controls the policy. Only newer releases are proposed; a newer compatible prerelease is shown as skipped when no eligible update is proposed.
- Candidate releases on a multi-ID ModDB page must identify the installed mod. Selected releases are only proposals. ModDB does not provide verified candidate archive dependencies here; those must be checked during a future installation step.
- Installed dependency requirements are treated as minimum versions where comparable. `game` is compared against the target; `survival`, `creative`, and `essentials` are treated as built-in components whose versions are not independently verified. Missing, duplicate, older, and unorderable mod dependencies are reported. These are advisory checks, not automatic dependency resolution.

## Configuration

Optionally create `$XDG_CONFIG_HOME/vsmod/config.toml` (normally `~/.config/vsmod/config.toml`):

```toml
mods_dir = "/path/to/VintagestoryData/Mods"
game_version = "1.22.8"
pinned_mods = ["terraprety"]
allow_prerelease = false
```

There is no default mods directory or game version. `--mods-dir` and `--game-version` override the corresponding file settings and can appear before or after a subcommand. Pins are displayed by `list` and honored by `check`; pin management remains a future milestone. Configuration is read only and not created automatically.

## Architecture and development

`src/main.rs` owns CLI and presentation, `src/config.rs` loads configuration, `src/api.rs` handles ModDB and reference resolution, `src/local.rs` inspects local metadata, `src/version.rs` implements conservative version ordering, and `src/planner.rs` produces structured read-only plans. Tests use synthetic responses and temporary directories, not an existing game installation.

```sh
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
```

## Future milestones

Implement persistent pin management, then safe install/update/remove. Before any replacement, show proposed changes, back up existing files, download to temporary files, validate the archive and metadata, preserve originals on failure, report missing dependencies, and avoid duplicates and silent downgrades. Do not assume strict SemVer; never modify saves or ModConfig files. Local-only mods must remain supported.

## ModDB observations and open questions

The observed catalog uses `statuscode` and `mods`; individual results may have null aliases, multiple internal IDs, or no IDs. Detail uses `mod` and release-specific game-version `tags`. Numeric mod IDs worked for detail lookup. Slugs and internal IDs can differ. The complete compatibility semantics of tags and prerelease identification are not established; exact matching is intentionally conservative and can miss releases that actually work. Search currently retrieves the full catalog rather than relying on unverified filtering or pagination behavior.

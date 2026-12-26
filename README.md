# vsmod

A lightweight Rust CLI for managing Vintage Story mods, initially on Linux, using the official ModDB API.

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
./target/release/vsmod install riveratlas --dry-run
./target/release/vsmod install riveratlas@1.22.802
./target/release/vsmod update
./target/release/vsmod update riveratlas --yes
```

`list` inspects root `modinfo.json` files in ZIPs and immediate child directories, without extraction or contacting ModDB. Use `list --verbose` to show paths. Entries are sorted by name, case-insensitively. Errors in individual archives are reported as warnings. It ignores directories without metadata and files other than ZIPs. It does not inspect DLL-only mods or nested ZIP metadata. `search`, `info`, and `check` download the ModDB catalog once per invocation; no persistent cache is currently used. Search ranks exact name, ID, and alias matches first. `info` also fetches the selected mod's detail. Ambiguous identifiers are rejected; use the numeric ModDB ID shown by search.

`check` plans updates but never applies them. It requires a target game version and a mods directory. It identifies installed mods using their internal IDs, reports unpublished and ambiguous mods without treating them as broken, and continues when an individual detail request fails. Duplicate installed IDs are ambiguous. Pins are excluded. Malformed local archives are reported as warnings. `install` accepts a ModDB ID or URL and an optional `@version`; `update` accepts an optional ID or URL. Both require confirmation, or `--yes` for noninteractive use. They accept `--allow-prerelease` and `--dry-run`. Dry runs neither download archives nor create backups; archive integrity and candidate dependencies remain unverified. `remove`, `pin`, and `unpin` remain placeholders.

### Execution and recovery

Close the game before applying changes. vsmod plans all changes first, then downloads ZIPs into a temporary staging directory within Mods, checks ZIP entries and CRCs, verifies mod IDs and versions, and validates dependencies against the projected final installed set. It does not extract archives. Only after validation does it create backups under `$XDG_DATA_HOME/vsmod/backups/` (normally `~/.local/share/vsmod/backups/`), with original filenames and a JSON manifest. It publishes using no-clobber hard links and verifies the result. Unpacked development mods are never intentionally replaced. Malformed discovered ZIPs and DLL/source-only mods block execution because their identities cannot be safely established.

On an application failure, vsmod attempts rollback; failures report the backup and retained staging locations. Multi-file operations are **not atomic**: a crash, power loss, or concurrent game/mod-manager activity can interrupt them. Backups and possibly `.vsmod-stage-*` directories may need manual recovery; there is no rollback command. vsmod does not lock out other programs, so do not modify the Mods directory concurrently. The backup location is outside Mods, and it may be on another filesystem. A filesystem that does not support hard links may reject installation. ZIP CRC and identity checks do not establish publisher authenticity; no trusted release checksum or signature is verified. Saves, ModConfig, and game caches are not intentionally modified.

### Release and dependency policy

- A release is eligible only if a game-version tag exactly matches the configured target. Tags are not inferred from mod versions, and a tag for an earlier game patch does not establish support for a later patch. Missing, empty, or unrecognized tags introduce uncertainty and prevent an update proposal.
- Mod versions are compared as dot-separated unsigned integer components, with missing trailing components treated as zero. Recognized prerelease suffixes are `-alpha`, `-beta`, `-pre`, and `-rc`, optionally followed by numeric components such as `.1` or `2`; their order is alpha < beta < pre < rc < stable. A higher numeric core sorts ahead of a lower one. Unsupported syntax, missing versions, and integer overflow are unordered: vsmod reports uncertainty rather than selecting a potentially unsafe update.
- Prereleases are excluded by default. `check --allow-prerelease` enables them for that run; otherwise `allow_prerelease` in the configuration controls the policy. Only newer releases are proposed; a newer compatible prerelease is shown as skipped when no eligible update is proposed.
- Candidate releases on a multi-ID ModDB page must identify the installed mod. Candidate archive dependencies are checked after downloading and before any installed files are changed.
- Dependency requirements are treated as minimum versions where comparable. `game`, `survival`, and `creative` use the configured target as their **declared** version; this is not independent verification of installed game binaries. `essentials` is not a separate built-in ID. Missing, duplicate, older, and unorderable dependencies block execution. Dependency installation is not automatic.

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

`src/main.rs` owns CLI and presentation, `src/config.rs` loads configuration, `src/api.rs` handles ModDB and reference resolution, `src/local.rs` inspects local metadata, `src/version.rs` implements conservative version ordering, `src/planner.rs` produces structured plans, and `src/install.rs` stages, validates, backs up, applies, and rolls back changes. Tests use synthetic responses and temporary directories, not an existing game installation.

```sh
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
```

## Future milestones

Future work includes persistent pin management, removal, automatic game-version detection, and stronger interruption recovery. Do not assume strict SemVer; never modify saves or ModConfig files. Local-only mods must remain supported.

## ModDB observations and open questions

The observed catalog uses `statuscode` and `mods`; individual results may have null aliases, multiple internal IDs, or no IDs. Detail uses `mod` and release-specific game-version `tags`. Numeric mod IDs worked for detail lookup. Slugs and internal IDs can differ. The complete compatibility semantics of tags and prerelease identification are not established; exact matching is intentionally conservative and can miss releases that actually work. Search currently retrieves the full catalog rather than relying on unverified filtering or pagination behavior.

The official sources for [Essentials](https://github.com/anegostudios/vsessentialsmod/blob/master/Properties/AssemblyInfo.cs), [Survival](https://github.com/anegostudios/vssurvivalmod/blob/master/Properties/AssemblyInfo.cs), and [Creative](https://github.com/anegostudios/vscreativemod/blob/master/Properties/AssemblyInfo.cs) identify their mod IDs as `game`, `survival`, and `creative`, respectively, and use `GameVersion.ShortGameVersion` for their versions. The Essentials DLL is not evidence of a separate built-in mod ID named `essentials`. These are assembly attributes, not root `modinfo.json` files in the user Mods directory. A configured target game version is not proof of the versions or presence of the actual installed assemblies. Automatic game version detection is deferred.

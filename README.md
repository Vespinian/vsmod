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
```

`list` inspects root `modinfo.json` files in ZIPs and immediate child directories, without extraction or contacting ModDB. Errors in individual archives are reported as warnings. It ignores directories without metadata and files other than ZIPs. It does not inspect DLL-only mods or nested ZIP metadata. `search` and `info` download the ModDB catalog for each invocation; no persistent cache is currently used. `info` also fetches the selected mod's detail. Ambiguous identifiers are rejected; use the numeric ModDB ID shown by search.

The `install`, `check`, `update`, `remove`, `pin`, and `unpin` commands are placeholders and return an error without changing anything. Compatibility is not evaluated; release tags are displayed as supplied by ModDB.

## Configuration

Optionally create `$XDG_CONFIG_HOME/vsmod/config.toml` (normally `~/.config/vsmod/config.toml`):

```toml
mods_dir = "/path/to/VintagestoryData/Mods"
game_version = "1.22.8"
pinned_mods = ["terraprety"]
allow_prerelease = false
```

There is no default mods directory or game version. `--mods-dir` and `--game-version` override the corresponding file settings and can appear before or after a subcommand. Pins are displayed by `list`; pin management and prerelease filtering are reserved for future milestones. Configuration is read only and not created automatically.

## Architecture and development

`src/main.rs` owns CLI and presentation, `src/config.rs` loads configuration, `src/api.rs` handles ModDB and reference resolution, and `src/local.rs` inspects local metadata. Tests use synthetic responses and temporary directories, not an existing game installation.

```sh
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
```

## Future milestones

Implement release compatibility and prerelease policy, update checks, pin management, then safe install/update/remove. Before any replacement, show proposed changes, back up existing files, download to temporary files, validate the archive and metadata, preserve originals on failure, report missing dependencies, and avoid duplicates and silent downgrades. Do not assume strict SemVer; never modify saves or ModConfig files. Local-only mods must remain supported.

## ModDB observations and open questions

The observed catalog uses `statuscode` and `mods`; individual results may have null aliases, multiple internal IDs, or no IDs. Detail uses `mod` and release-specific game-version `tags`. Numeric mod IDs worked for detail lookup. Slugs and internal IDs can differ. The complete compatibility semantics of tags and prerelease identification are not established, and no update decision is made from them. Search currently retrieves the full catalog rather than relying on unverified filtering or pagination behavior.

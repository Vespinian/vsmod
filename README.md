# vsmod

A lightweight Rust CLI for managing Vintage Story mods, initially on Linux, using the official ModDB API.

## Build and use

Requires stable Rust with edition 2024 support. Install from the project directory:

```sh
cargo install --path .
vsmod init
vsmod list
vsmod search river
vsmod info https://mods.vintagestory.at/riveratlas
vsmod check --compatibility patch
vsmod install riveratlas --dry-run
vsmod install riveratlas@1.22.802
vsmod update
vsmod update riveratlas --yes
vsmod pin terraprety
vsmod pin --list
vsmod unpin terraprety
vsmod remove watersheds --dry-run
```

`list` inspects root `modinfo.json` files in ZIPs and immediate child directories, without extraction or contacting ModDB. Use `list --verbose` to show paths. Entries are sorted by name, case-insensitively. Errors in individual archives are reported as warnings. It ignores directories without metadata and files other than ZIPs. It does not inspect DLL-only mods or nested ZIP metadata. `search`, `info`, and `check` download the ModDB catalog once per invocation; no persistent cache is currently used. Search ranks exact name, ID, and alias matches first. `info` also fetches the selected mod's detail. Ambiguous identifiers are rejected; use the numeric ModDB ID shown by search.

`check` plans updates but never applies them. It requires a target game version and a mods directory. Unpacked mod directories are locally managed: `check` and `update` report **Local mod (skipped)** without looking them up on ModDB. They remain visible in `list` and participate in duplicate and dependency checks; they are never replaced or removed. ZIPs absent from ModDB are instead reported as not found. Published ZIPs are identified using internal IDs, and individual detail failures do not stop other checks. Duplicate installed IDs are ambiguous. Pins are excluded. Malformed local archives are reported as warnings. `install` accepts a ModDB ID or URL and an optional `@version`; `update` accepts an optional ID or URL. Both require confirmation, or `--yes` for noninteractive use. They accept `--allow-prerelease` and `--dry-run`. Dry runs neither download archives nor create backups; archive integrity and candidate dependencies remain unverified. `check --verbose` and `update --verbose` show additional diagnostics; `info --all` shows the complete release history.

`pin ID`, `unpin ID`, and `pin --list` manage persistent canonical internal IDs. `remove ID` (or exact unambiguous installed name) backs up and removes a ZIP only after confirmation. It blocks pinned, unpacked, duplicate, ambiguous, and reverse-dependent mods. `remove --dry-run` does not make changes. No dependencies are automatically removed. Removing content or world-generation mods can affect saves; review backups before proceeding.

### Execution and recovery

Close the game before applying changes. vsmod plans all changes first, then downloads ZIPs into a temporary staging directory within Mods, checks ZIP entries and CRCs, verifies mod IDs and versions, and validates dependencies against the projected final installed set. It does not extract archives. Only after validation does it create backups under `$XDG_DATA_HOME/vsmod/backups/` (normally `~/.local/share/vsmod/backups/`), with original filenames and a JSON manifest. It publishes using no-clobber hard links and verifies the result. Unpacked development mods are never intentionally replaced. Malformed discovered ZIPs and DLL/source-only mods block execution because their identities cannot be safely established.

On an application failure, vsmod attempts rollback; failures report the backup and retained staging locations. Multi-file operations are **not atomic**: a crash, power loss, or concurrent game/mod-manager activity can interrupt them. Backups and possibly `.vsmod-stage-*` directories may need manual recovery; there is no rollback command. vsmod does not lock out other programs, so do not modify the Mods directory concurrently. The backup location is outside Mods, and it may be on another filesystem. A filesystem that does not support hard links may reject installation. ZIP CRC and identity checks do not establish publisher authenticity; no trusted release checksum or signature is verified. Saves, ModConfig, and game caches are not intentionally modified.

For manual recovery, close the game, inspect the reported backup directory's `manifest.json`, and compare the listed original and installed paths with the files currently in Mods. Restore the saved original archive to its original path only after checking for collisions; do not overwrite an unrelated file. If rollback reported a retained staging directory, preserve it until recovery is complete.

### Release and dependency policy

- `strict` requires an exact game-version tag. `patch` also accepts an earlier stable patch in the same major/minor series; this is an inference, **not a compatibility guarantee**. Newer patches and prerelease tags are not used for inference; an exact prerelease tag is accepted. vsmod chooses the newest eligible mod version, not the closest game tag. `any` explicitly bypasses tag filtering and prints a warning. Compatibility is shown as exact, inferred, or overridden.
- `--compatibility strict|patch|any` overrides configuration. Existing configurations without this field retain `strict`; `init` defaults new configurations to `patch`. Missing, empty, or unrecognized tags can make strict or patch selection uncertain. Mod-version prerelease filtering is independent of game tags.
- Mod versions are compared as dot-separated unsigned integer components, with missing trailing components treated as zero. Recognized prerelease suffixes are `-alpha`, `-beta`, `-pre`, and `-rc`, optionally followed by numeric components such as `.1` or `2`; their order is alpha < beta < pre < rc < stable. A higher numeric core sorts ahead of a lower one. Unsupported syntax, missing versions, and integer overflow are unordered: vsmod reports uncertainty rather than selecting a potentially unsafe update.
- `allow_prerelease` accepts `"auto"`, `"always"`, or `"never"`. Auto allows prerelease mods for a prerelease or release-candidate target game, and otherwise excludes them. Newly initialized configurations use auto; existing configurations without the setting retain the previous never behavior. Legacy boolean `true` means always and `false` means never. `--allow-prerelease` on check/install/update explicitly enables prerelease mods for that invocation. Prerelease policy does not bypass game compatibility. Only newer releases are proposed.
- Candidate releases on a multi-ID ModDB page must identify the installed mod. Candidate archive dependencies are checked after downloading and before any installed files are changed.
- Dependency requirements are treated as minimum versions where comparable. `game`, `survival`, and `creative` use the configured target as their **declared** version; this is not independent verification of installed game binaries. `essentials` is not a separate built-in ID. Missing, duplicate, older, and unorderable dependencies block execution. Dependency installation is not automatic.

## Configuration

Run `vsmod init` interactively to create `$XDG_CONFIG_HOME/vsmod/config.toml` (normally `~/.config/vsmod/config.toml`). Reconfiguration requires confirmation and preserves pins and unrelated settings; TOML formatting and comments are not preserved when vsmod writes the file. `vsmod config show` displays effective settings; `vsmod config path` prints the path. You can also edit the file manually:

At directory prompts, the current or suggested path is pre-filled and editable. Use Tab to complete directory names (press it again to list ambiguous matches); spaces are literal, and `~` or `~/...` expands to your home directory. Relative and absolute paths are accepted. Ctrl+C or Ctrl+D cancels initialization without writing configuration. No input history is saved. `init` still requires an interactive terminal.

```toml
mods_dir = "/path/to/VintagestoryData/Mods"
game_version = "auto"
game_dir = "/path/to/vintagestory"
pinned_mods = ["terraprety"]
allow_prerelease = "auto"
compatibility = "patch"
```

For a fixed target instead, set `game_version = "1.22.8"`; `game_dir` is not required. There is no hardcoded mods directory, installation directory, or game version. `--mods-dir`, `--game-version`, and `--compatibility` override file settings and can appear before or after a subcommand. A CLI game-version override takes precedence over both fixed and automatic configuration.

In automatic mode, vsmod reads the single `assets/version-<version>.txt` marker from `game_dir`, which must also contain `VintagestoryAPI.dll`. The Mods directory is independent of the game installation directory. `init` suggests known Linux installation locations and accepts a custom directory. Missing, malformed, or multiple markers cause an error rather than a fallback; older installations may not have a marker. The marker indicates the **assets version**, not independent verification that all game binaries match. vsmod does not use logs or execute the game. `config show` displays the effective version, source, and configured/effective prerelease policies; a failed detection is shown as unavailable.

### Shell completion

Generate scripts with `vsmod completions fish`, `vsmod completions bash`, or `vsmod completions zsh`. For example, Fish users can save it with:

```fish
mkdir -p ~/.config/fish/completions
vsmod completions fish > ~/.config/fish/completions/vsmod.fish
```

For Bash, save `vsmod completions bash` to a file and source it from your shell configuration. For Zsh, save `vsmod completions zsh` as `_vsmod` in a directory on `$fpath`, then run `compinit`.

## Architecture and development

`src/main.rs` owns CLI and presentation, `src/config.rs` loads configuration, `src/api.rs` handles ModDB and reference resolution, `src/local.rs` inspects local metadata, `src/version.rs` implements conservative version ordering, `src/planner.rs` produces structured plans, and `src/install.rs` stages, validates, backs up, applies, and rolls back changes. Tests use synthetic responses and temporary directories, not an existing game installation.

```sh
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
```

## Future milestones

Future work includes stronger interruption recovery and independent verification of installation binaries. Do not assume strict SemVer; never modify saves or ModConfig files. Local-only mods must remain supported.

## ModDB observations and open questions

The observed catalog uses `statuscode` and `mods`; individual results may have null aliases, multiple internal IDs, or no IDs. Detail uses `mod` and release-specific game-version `tags`. Numeric mod IDs worked for detail lookup. Slugs and internal IDs can differ or collide across entries: `hudclock` is an alias for HUD Clock (#2788) and an internal ID for Simple HUD Clock (#99). In a terminal, ambiguous references show a numbered list with available release and compatibility information; choose a number or enter `q` to cancel. `--yes` never chooses a candidate automatically. Noninteractive use reports the candidates and requires a numeric ModDB ID, unambiguous internal ID, or page URL. The complete compatibility semantics of tags and prerelease identification are not established. Search currently retrieves the full catalog rather than relying on unverified filtering or pagination behavior.

The official sources for [Essentials](https://github.com/anegostudios/vsessentialsmod/blob/master/Properties/AssemblyInfo.cs), [Survival](https://github.com/anegostudios/vssurvivalmod/blob/master/Properties/AssemblyInfo.cs), and [Creative](https://github.com/anegostudios/vscreativemod/blob/master/Properties/AssemblyInfo.cs) identify their mod IDs as `game`, `survival`, and `creative`, respectively, and use `GameVersion.ShortGameVersion` for their versions. The Essentials DLL is not evidence of a separate built-in mod ID named `essentials`. These are assembly attributes, not root `modinfo.json` files in the user Mods directory. A target derived from the assets marker is not proof of the versions of the actual installed assemblies.

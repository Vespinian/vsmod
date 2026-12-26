# Project guidance

- vsmod is a lightweight Rust 2024 Vintage Story CLI using the official ModDB API, initially targeting Linux.
- The current milestone is read-only. Do not add write operations to mods, saves, ModConfig, or user configuration without an explicit request.
- Keep CLI/presentation in `src/main.rs`, configuration in `src/config.rs`, ModDB code in `src/api.rs`, and local metadata discovery in `src/local.rs`. Prefer straightforward code over frameworks.
- API fields may be absent or null; page aliases are distinct from internal mod IDs. Verify API behavior before relying on it.
- Tests must be offline and use temporary fixtures, never a real Vintage Story installation. Run `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, and `cargo test`.
- Future write operations require a visible plan, compatibility checks, backups, temporary downloads and validation before replacement, failure preservation, duplicate prevention, dependency reporting, and no silent downgrade. Never modify saves or ModConfig. Do not assume strict SemVer or remove local-only mods.
- Future work includes safe install/update/remove, update checks, persistent pin management, and a verified prerelease and compatibility policy.

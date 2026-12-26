mod api;
mod compat;
mod config;
mod detect;
mod install;
mod local;
mod planner;
mod prompt;
mod version;

use anyhow::{Context, Result, bail};
use clap::{CommandFactory, Parser, Subcommand};
use std::{
    io::{self, BufRead, IsTerminal, Write},
    path::{Path, PathBuf},
};

#[derive(Parser)]
#[command(version, about = "Vintage Story mod manager")]
struct Cli {
    /// Override the configured mods directory
    #[arg(long, global = true)]
    mods_dir: Option<PathBuf>,
    /// Override the configured target game version
    #[arg(long, global = true)]
    game_version: Option<String>,
    /// Override the compatibility policy
    #[arg(long, global = true, value_enum)]
    compatibility: Option<compat::Policy>,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// List locally installed mods
    List {
        /// Show source paths
        #[arg(short, long)]
        verbose: bool,
    },
    /// Search ModDB
    Search { query: String },
    /// Show details for a ModDB identifier or URL
    Info {
        mod_ref: String,
        #[arg(long)]
        all: bool,
    },
    /// Create or reconfigure the persistent configuration
    Init,
    /// Inspect configuration
    Config {
        #[command(subcommand)]
        command: ConfigCommand,
    },
    /// Generate shell completion scripts
    Completions { shell: clap_complete::Shell },
    /// Install or upgrade a mod
    Install {
        mod_ref: String,
        #[arg(long)]
        dry_run: bool,
        #[arg(long)]
        yes: bool,
        #[arg(long)]
        allow_prerelease: bool,
    },
    /// Plan updates without modifying files
    Check {
        /// Include prerelease mod versions
        #[arg(long)]
        allow_prerelease: bool,
        /// Show detailed diagnostics
        #[arg(short, long)]
        verbose: bool,
    },
    /// Update installed mods
    Update {
        mod_ref: Option<String>,
        #[arg(long)]
        dry_run: bool,
        #[arg(long)]
        yes: bool,
        #[arg(long)]
        allow_prerelease: bool,
        /// Show detailed diagnostics
        #[arg(short, long)]
        verbose: bool,
    },
    /// Remove an installed ZIP after backup
    Remove {
        mod_ref: String,
        #[arg(long)]
        dry_run: bool,
        #[arg(long)]
        yes: bool,
    },
    /// Pin an internal mod ID
    Pin {
        mod_ref: Option<String>,
        #[arg(long, conflicts_with = "mod_ref", required_unless_present = "mod_ref")]
        list: bool,
    },
    /// Remove a pin
    Unpin { mod_ref: String },
}

#[derive(Subcommand)]
enum ConfigCommand {
    Show,
    Path,
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    let cli_game_version = cli.game_version;
    let mut config = config::Config::load()?.with_overrides(cli.mods_dir, None);
    if let Some(policy) = cli.compatibility {
        config.compatibility = policy;
    }
    match cli.command {
        Command::List { verbose } => {
            let dir = config.mods_dir.context(
                "mods directory is not configured; set mods_dir in the config or pass --mods-dir",
            )?;
            let scan = local::discover(&dir)?;
            for warning in scan.warnings {
                eprintln!("warning: {warning}");
            }
            if scan.mods.is_empty() {
                println!("No mods found in {}", dir.display());
            }
            for m in scan.mods {
                let id = m.metadata.modid.as_deref().unwrap_or("unknown ID");
                let name = m.metadata.name.as_deref().unwrap_or("unnamed");
                let version = m.metadata.version.as_deref().unwrap_or("unknown version");
                let pinned = if config
                    .pinned_mods
                    .iter()
                    .any(|p| p.eq_ignore_ascii_case(id))
                {
                    " [pinned]"
                } else {
                    ""
                };
                println!("{name} ({id}) {version}{pinned}");
                if verbose {
                    println!("  {}", m.path.display());
                }
                if let Some(deps) = m.metadata.dependencies.filter(|_| verbose) {
                    for (id, version) in deps {
                        println!("  depends: {id} {version}");
                    }
                }
            }
        }
        Command::Search { query } => {
            let client = api::Client::new()?;
            let mods = client.catalog()?;
            let query = query.to_lowercase();
            let mut matches: Vec<_> = mods.iter().filter(|m| m.matches_search(&query)).collect();
            matches.sort_by_key(|m| {
                let exact = m
                    .name
                    .as_deref()
                    .is_some_and(|s| s.eq_ignore_ascii_case(&query))
                    || m.urlalias
                        .as_deref()
                        .is_some_and(|s| s.eq_ignore_ascii_case(&query))
                    || m.ids().iter().any(|s| s.eq_ignore_ascii_case(&query));
                (!exact, m.name.as_deref().unwrap_or("").to_lowercase())
            });
            for m in matches {
                println!(
                    "{} | IDs: {} | alias: {} | ModDB #{}",
                    m.name.as_deref().unwrap_or("unnamed"),
                    m.ids().join(", "),
                    m.urlalias.as_deref().unwrap_or("none"),
                    m.modid.map_or_else(|| "unknown".into(), |n| n.to_string())
                );
                if let Some(summary) = &m.summary {
                    println!("  {summary}");
                }
            }
        }
        Command::Info { mod_ref, all } => {
            let target = config.resolve_target(cli_game_version.as_deref()).ok();
            let allow_pre = target
                .as_ref()
                .and_then(|t| config.allow_prerelease.allows(&t.version).ok())
                .unwrap_or(false);
            let reference = api::ModRef::parse(&mod_ref)?;
            let client = api::Client::new()?;
            let catalog = client.catalog()?;
            let (entry, cached) = resolve_interactive(
                &catalog,
                &reference,
                &client,
                &config,
                target.as_ref().map(|t| t.version.as_str()),
                allow_pre,
            )?;
            let detail = match cached {
                Some(d) => d,
                None => client.detail(entry.modid.context("ModDB entry has no numeric ID")?)?,
            };
            println!(
                "{} (ModDB #{})",
                detail.name.as_deref().unwrap_or("unnamed"),
                entry.modid.unwrap()
            );
            println!("IDs: {}", entry.ids().join(", "));
            if let Some(alias) = &detail.urlalias {
                println!("Alias: {alias}");
            }
            if let Some(author) = &detail.author {
                println!("Author: {author}");
            }
            if let Some(side) = &detail.side {
                println!("Side: {side}");
            }
            if let Some(target) = &target {
                println!(
                    "Target game version: {} ({}, compatibility not evaluated)",
                    target.version, target.source
                );
            }
            println!("Releases:");
            let releases = detail.releases.unwrap_or_default();
            let count = releases.len();
            for release in releases.into_iter().take(if all { usize::MAX } else { 10 }) {
                println!(
                    "  {} | game tags: {} | ID: {}",
                    release.modversion.as_deref().unwrap_or("unknown version"),
                    release.tags.unwrap_or_default().join(", "),
                    release
                        .releaseid
                        .map_or_else(|| "unknown".into(), |n| n.to_string())
                );
                if let Some(filename) = &release.filename {
                    println!("    File: {filename}");
                }
                if let Some(url) = &release.mainfile {
                    println!("    Download: {url}");
                }
            }
            if !all && count > 10 {
                println!("  ... {} more releases; use --all", count - 10);
            }
        }
        Command::Init => initialize(&config)?,
        Command::Config { command } => match command {
            ConfigCommand::Path => println!("{}", config::Config::path()?.display()),
            ConfigCommand::Show => {
                print!("{}", toml::to_string_pretty(&config)?);
                match config.resolve_target(cli_game_version.as_deref()) {
                    Ok(target) => {
                        println!(
                            "Effective game version: {} ({})",
                            target.version, target.source
                        );
                        println!("Configured prerelease policy: {}", config.allow_prerelease);
                        println!(
                            "Effective prerelease policy: {}",
                            if config.allow_prerelease.allows(&target.version)? {
                                "always"
                            } else {
                                "never"
                            }
                        );
                    }
                    Err(error) => {
                        println!("Effective game version: unavailable ({error:#})");
                        println!("Configured prerelease policy: {}", config.allow_prerelease);
                        println!("Effective prerelease policy: unavailable");
                    }
                }
            }
        },
        Command::Completions { shell } => {
            clap_complete::generate(shell, &mut Cli::command(), "vsmod", &mut io::stdout());
        }
        Command::Check {
            allow_prerelease,
            verbose,
        } => {
            let dir = config.mods_dir.as_deref().context(
                "mods directory is not configured; set mods_dir in the config or pass --mods-dir",
            )?;
            let resolved = config.resolve_target(cli_game_version.as_deref())?;
            let target = resolved.version.as_str();
            let allow_pre = allow_prerelease || config.allow_prerelease.allows(target)?;
            show_policy(target, config.compatibility);
            println!("Target source: {}", resolved.source);
            let scan = local::discover(dir)?;
            for warning in &scan.warnings {
                eprintln!("warning: {warning}");
            }
            let client = if scan.mods.iter().any(|m| m.source == local::Source::Archive) {
                Some(api::Client::new()?)
            } else {
                None
            };
            let catalog = match &client {
                Some(client) => client
                    .catalog()
                    .context("cannot check mods without the ModDB catalog")?,
                None => Vec::new(),
            };
            let plans = planner::plan(
                &scan.mods,
                &catalog,
                target,
                &config.pinned_mods,
                allow_pre,
                config.compatibility,
                |id| {
                    client
                        .as_ref()
                        .ok_or_else(|| "ModDB client unavailable".to_owned())?
                        .detail(id)
                        .map_err(|e| format!("{e:#}"))
                },
            );
            let name_width = plans
                .iter()
                .map(|p| p.name.chars().count())
                .max()
                .unwrap_or(3)
                .max(3);
            let installed_width = plans
                .iter()
                .map(|p| p.installed.as_deref().unwrap_or("-").chars().count())
                .max()
                .unwrap_or(9)
                .max(9);
            let available_width = plans
                .iter()
                .map(|p| {
                    p.selected
                        .as_ref()
                        .and_then(|r| r.modversion.as_deref())
                        .unwrap_or("-")
                        .chars()
                        .count()
                })
                .max()
                .unwrap_or(9)
                .max(9);
            println!(
                "{:<name_width$}  {:<installed_width$}  {:<available_width$}  STATUS",
                "MOD", "INSTALLED", "AVAILABLE"
            );
            for p in &plans {
                println!(
                    "{:<name_width$}  {:<installed_width$}  {:<available_width$}  {}",
                    p.name,
                    p.installed.as_deref().unwrap_or("-"),
                    p.selected
                        .as_ref()
                        .and_then(|r| r.modversion.as_deref())
                        .unwrap_or("-"),
                    p.status.label_for(config.compatibility)
                );
                if let Some(matched) = &p.compatibility {
                    println!("  compatibility: {matched}");
                }
                for diagnostic in &p.diagnostics {
                    if verbose || !diagnostic.starts_with("candidate dependencies cannot") {
                        println!("  ! {diagnostic}");
                    }
                }
            }
            let updates = plans
                .iter()
                .filter(|p| p.status == planner::Status::UpdateAvailable)
                .count();
            println!("\n{updates} updates available.\nNo files modified.");
        }
        Command::Install {
            mod_ref,
            dry_run,
            yes,
            allow_prerelease,
        } => {
            let dir = config
                .mods_dir
                .as_deref()
                .context("set mods_dir or pass --mods-dir")?;
            let resolved = config.resolve_target(cli_game_version.as_deref())?;
            let target = resolved.version.as_str();
            let allow_pre = allow_prerelease || config.allow_prerelease.allows(target)?;
            show_policy(target, config.compatibility);
            println!("Target source: {}", resolved.source);
            let scan = safe_scan(dir)?;
            let (reference, requested) = match mod_ref.rsplit_once('@') {
                Some((name, version)) if !name.is_empty() && !version.is_empty() => {
                    (name, Some(version))
                }
                Some(_) => bail!("invalid mod@version reference"),
                None => (mod_ref.as_str(), None),
            };
            let parsed = api::ModRef::parse(reference)?;
            let client = api::Client::new()?;
            let catalog = client.catalog()?;
            let (entry, cached) =
                resolve_interactive(&catalog, &parsed, &client, &config, Some(target), allow_pre)?;
            let id = select_id(entry, &parsed, &scan.mods)?;
            if config
                .pinned_mods
                .iter()
                .any(|p| p.eq_ignore_ascii_case(&id))
            {
                bail!("{id} is pinned; unpin it in configuration before changing it");
            }
            let matches: Vec<_> = scan
                .mods
                .iter()
                .filter(|m| {
                    m.metadata
                        .modid
                        .as_deref()
                        .is_some_and(|s| s.eq_ignore_ascii_case(&id))
                })
                .collect();
            let previous = match matches.as_slice() {
                [] => None,
                [m] => Some(*m),
                _ => bail!("multiple installed copies of {id}; resolve manually"),
            };
            let detail = match cached {
                Some(d) => d,
                None => client.detail(entry.modid.context("ModDB entry has no numeric ID")?)?,
            };
            let plan = planner::select_install(
                &id,
                previous,
                &detail,
                target,
                allow_pre,
                entry.ids().len() > 1,
                requested,
                config.compatibility,
            );
            if plan.status != planner::Status::UpdateAvailable {
                if let (Some(wanted), Some(installed)) = (
                    requested,
                    previous.and_then(|m| m.metadata.version.as_deref()),
                ) && version::compare(wanted, installed) == Some(std::cmp::Ordering::Less)
                {
                    bail!("refusing downgrade of {id} from {installed} to {wanted}");
                }
                bail!(
                    "cannot install {id}: {}{}",
                    plan.status.label_for(config.compatibility),
                    if plan.diagnostics.is_empty() {
                        String::new()
                    } else {
                        format!(" ({})", plan.diagnostics.join("; "))
                    }
                );
            }
            if let Some(matched) = &plan.compatibility {
                println!("Compatibility: {matched}");
            }
            let change = install::Change {
                id,
                release: plan.selected.context("selected release missing")?,
                previous: previous.map(|m| m.path.clone()),
            };
            run_changes(dir, target, &scan.mods, &[change], dry_run, yes)?;
        }
        Command::Update {
            mod_ref,
            dry_run,
            yes,
            allow_prerelease,
            verbose,
        } => {
            let dir = config
                .mods_dir
                .as_deref()
                .context("set mods_dir or pass --mods-dir")?;
            let resolved = config.resolve_target(cli_game_version.as_deref())?;
            let target = resolved.version.as_str();
            let allow_pre = allow_prerelease || config.allow_prerelease.allows(target)?;
            show_policy(target, config.compatibility);
            println!("Target source: {}", resolved.source);
            let scan = safe_scan(dir)?;
            if let Some(reference) = mod_ref.as_deref()
                && let Some(local) = find_local_update_target(&scan.mods, reference)?
            {
                println!(
                    "{}: {}",
                    local
                        .metadata
                        .name
                        .as_deref()
                        .or(local.metadata.modid.as_deref())
                        .unwrap_or("unnamed"),
                    planner::Status::LocalSkipped.label()
                );
                println!("No updates to apply. No files modified.");
                return Ok(());
            }
            let client = if scan.mods.iter().any(|m| m.source == local::Source::Archive) {
                Some(api::Client::new()?)
            } else {
                None
            };
            let catalog = match &client {
                Some(client) => client.catalog()?,
                None => Vec::new(),
            };
            let mut cached_detail = None;
            let selected_id = if let Some(reference) = mod_ref {
                let client = client
                    .as_ref()
                    .context("no installed ZIP mods to update; unpacked local mods are skipped")?;
                let parsed = api::ModRef::parse(&reference)?;
                let (entry, cached) = resolve_interactive(
                    &catalog,
                    &parsed,
                    client,
                    &config,
                    Some(target),
                    allow_pre,
                )?;
                cached_detail = cached.and_then(|d| entry.modid.map(|id| (id, d)));
                Some(select_id(entry, &parsed, &scan.mods)?)
            } else {
                None
            };
            let plans = planner::plan(
                &scan.mods,
                &catalog,
                target,
                &config.pinned_mods,
                allow_pre,
                config.compatibility,
                |id| {
                    if cached_detail
                        .as_ref()
                        .is_some_and(|(cached_id, _)| *cached_id == id)
                    {
                        Ok(cached_detail.take().unwrap().1)
                    } else {
                        client
                            .as_ref()
                            .ok_or_else(|| "ModDB client unavailable".to_owned())?
                            .detail(id)
                            .map_err(|e| format!("{e:#}"))
                    }
                },
            );
            let mut changes = Vec::new();
            let mut seen_selected = false;
            for (m, p) in scan.mods.iter().zip(plans) {
                let id = m.metadata.modid.as_deref().unwrap_or("");
                if selected_id
                    .as_deref()
                    .is_some_and(|s| !s.eq_ignore_ascii_case(id))
                {
                    continue;
                }
                seen_selected = true;
                if p.status == planner::Status::UpdateAvailable {
                    if let Some(matched) = &p.compatibility {
                        println!("{id}: compatibility {matched}");
                    }
                    changes.push(install::Change {
                        id: id.to_owned(),
                        release: p.selected.context("selected release missing")?,
                        previous: Some(m.path.clone()),
                    });
                } else {
                    println!("{}: {}", p.name, p.status.label_for(config.compatibility));
                    if verbose {
                        for diagnostic in &p.diagnostics {
                            println!("  ! {diagnostic}");
                        }
                    }
                    if selected_id.is_some()
                        && !matches!(
                            p.status,
                            planner::Status::UpToDate | planner::Status::LocalSkipped
                        )
                    {
                        bail!(
                            "cannot update {id}: {}",
                            p.status.label_for(config.compatibility)
                        );
                    }
                }
            }
            if selected_id.is_some() && !seen_selected {
                bail!("requested mod is not installed");
            }
            if changes.is_empty() {
                println!("No updates to apply. No files modified.");
            } else {
                run_changes(dir, target, &scan.mods, &changes, dry_run, yes)?;
            }
        }
        Command::Pin { mod_ref, list } => {
            if list {
                if config.pinned_mods.is_empty() {
                    println!("No pinned mods.");
                }
                for id in &config.pinned_mods {
                    println!("{id}");
                }
            } else {
                let target = config.resolve_target(cli_game_version.as_deref()).ok();
                let id = canonical_pin(
                    mod_ref
                        .as_deref()
                        .context("supply a mod identifier or --list")?,
                    &config,
                    target.as_ref().map(|t| t.version.as_str()),
                )?;
                let changed = config::set_pins(&config::Config::path()?, &id, true)?;
                println!(
                    "{}",
                    if changed {
                        format!("Pinned {id}.")
                    } else {
                        format!("{id} is already pinned.")
                    }
                );
            }
        }
        Command::Unpin { mod_ref } => {
            let target = config.resolve_target(cli_game_version.as_deref()).ok();
            let id = match canonical_pin(
                &mod_ref,
                &config,
                target.as_ref().map(|t| t.version.as_str()),
            ) {
                Ok(id) => id,
                Err(error) if error.to_string().starts_with("mod not found on ModDB:") => {
                    println!("{mod_ref} was not pinned.");
                    return Ok(());
                }
                Err(error) => return Err(error),
            };
            let changed = config::set_pins(&config::Config::path()?, &id, false)?;
            println!(
                "{}",
                if changed {
                    format!("Unpinned {id}.")
                } else {
                    format!("{id} was not pinned.")
                }
            );
        }
        Command::Remove {
            mod_ref,
            dry_run,
            yes,
        } => {
            let dir = config
                .mods_dir
                .as_deref()
                .context("set mods_dir or pass --mods-dir")?;
            let scan = safe_scan(dir)?;
            let selected = install::validate_removal(&scan.mods, &mod_ref, &config.pinned_mods)?;
            println!(
                "Remove {} ({}) {}",
                selected.metadata.name.as_deref().unwrap_or("unnamed"),
                selected.metadata.modid.as_deref().unwrap_or("?"),
                selected.path.display()
            );
            println!(
                "WARNING: removing world-generation or content mods may affect existing saves. Close Vintage Story first."
            );
            if dry_run {
                println!("Dry run: no files modified.");
            } else if confirm(yes)? {
                let backup = install::remove(
                    dir,
                    &scan.mods,
                    &mod_ref,
                    &config.pinned_mods,
                    &install::data_dir()?,
                )?;
                println!("Removed. Backup: {}", backup.display());
            } else {
                println!("Cancelled. No files modified.");
            }
        }
    }
    Ok(())
}

fn show_policy(target: &str, policy: compat::Policy) {
    println!("Target game version: {target} | compatibility: {policy}");
    if policy == compat::Policy::Any {
        eprintln!(
            "WARNING: compatibility filtering is disabled; releases may not work with this game version."
        );
    }
}

fn confirm(yes: bool) -> Result<bool> {
    if yes {
        return Ok(true);
    }
    if !io::stdin().is_terminal() || !io::stdout().is_terminal() {
        bail!("noninteractive execution requires --yes");
    }
    print!("Apply these changes? [y/N] ");
    io::stdout().flush()?;
    let mut answer = String::new();
    io::stdin().read_line(&mut answer)?;
    Ok(matches!(
        answer.trim().to_ascii_lowercase().as_str(),
        "y" | "yes"
    ))
}

fn initialize(config: &config::Config) -> Result<()> {
    if !io::stdin().is_terminal() || !io::stdout().is_terminal() {
        bail!("init requires an interactive terminal");
    }
    let path = config::Config::path()?;
    let mut input = prompt::InitPrompt::new()?;
    let result = initialize_at(config, &path, &mut input, || {
        detect::likely_dirs()
            .into_iter()
            .filter_map(|dir| detect::detect(&dir).ok().map(|detected| (dir, detected)))
            .collect()
    });
    match result {
        Err(error) if error.is::<prompt::Cancelled>() => {
            println!("\nCancelled. Configuration unchanged.");
            Ok(())
        }
        other => other,
    }
}

trait InitInput {
    fn read(&mut self, label: &str, default: &str, directory: bool) -> Result<String>;
}

impl InitInput for prompt::InitPrompt {
    fn read(&mut self, label: &str, default: &str, directory: bool) -> Result<String> {
        prompt::InitPrompt::read(self, label, default, directory)
    }
}

fn initialize_at(
    config: &config::Config,
    path: &Path,
    input: &mut impl InitInput,
    discover: impl FnOnce() -> Vec<(PathBuf, detect::Detected)>,
) -> Result<()> {
    let exists = std::fs::symlink_metadata(path).is_ok();
    if exists {
        println!(
            "Configuration already exists at {}. Reconfigure it?",
            path.display()
        );
        if !matches!(
            input
                .read("Reconfigure? (y/N)", "", false)?
                .to_ascii_lowercase()
                .as_str(),
            "y" | "yes"
        ) {
            println!("Cancelled. Configuration unchanged.");
            return Ok(());
        }
    }
    let suggestion = directories::BaseDirs::new()
        .context("cannot determine home directory")?
        .home_dir()
        .join(".config/VintagestoryData/Mods");
    let default_dir = config
        .mods_dir
        .as_deref()
        .unwrap_or(&suggestion)
        .to_string_lossy();
    let dir = input.read("Mods directory", &default_dir, true)?;
    let dir = prompt::expand_home(&dir)?;
    if !dir.is_dir() {
        bail!(
            "mods directory does not exist or is not a directory: {}",
            dir.display()
        );
    }
    let mut found = Vec::new();
    for (dir, detected) in discover() {
        println!(
            "Detected {} in {} (source: {})",
            detected.version,
            dir.display(),
            detected.marker.display()
        );
        found.push(dir);
    }
    let default_mode = match config.game_version.as_deref() {
        Some("auto") => "auto",
        Some(_) => "manual",
        None if !found.is_empty() => "auto",
        None => "manual",
    };
    let mode = input.read("Game version mode (auto/manual)", default_mode, false)?;
    let mut game_dir = config.game_dir.clone();
    let target = match mode.as_str() {
        "auto" => {
            let suggested = game_dir.as_deref().or_else(|| {
                if found.len() == 1 {
                    found.first().map(PathBuf::as_path)
                } else {
                    None
                }
            });
            let default = suggested.map_or_else(String::new, |p| p.display().to_string());
            let path = input.read(
                "Game installation directory (not the Mods directory)",
                &default,
                true,
            )?;
            if path.is_empty() {
                bail!("a game installation directory is required for auto mode");
            }
            let path = prompt::expand_home(&path)?;
            let detected = detect::detect(&path)?;
            println!(
                "Detected game version {} (source: {})",
                detected.version,
                detected.marker.display()
            );
            game_dir = Some(path);
            "auto".to_owned()
        }
        "manual" => {
            let default = config
                .game_version
                .as_deref()
                .filter(|s| *s != "auto")
                .unwrap_or("");
            let target = input.read("Target game version", default, false)?;
            if version::is_prerelease(&target).is_none() {
                bail!("invalid game version: {target:?}");
            }
            target
        }
        _ => bail!("enter auto or manual"),
    };
    let default_policy = if exists {
        config.compatibility
    } else {
        compat::Policy::Patch
    };
    let policy = input.read(
        "Compatibility (strict/patch/any)",
        &default_policy.to_string(),
        false,
    )?;
    let policy = match policy.as_str() {
        "strict" => compat::Policy::Strict,
        "patch" => compat::Policy::Patch,
        "any" => {
            eprintln!("WARNING: any disables game compatibility filtering.");
            compat::Policy::Any
        }
        _ => bail!("unknown compatibility policy: {policy}"),
    };
    let default_prerelease = if exists {
        config.allow_prerelease
    } else {
        config::Prerelease::Auto
    };
    let prerelease = input.read(
        "Prerelease mod policy (auto/always/never)",
        &default_prerelease.to_string(),
        false,
    )?;
    let prerelease = match prerelease.to_ascii_lowercase().as_str() {
        "auto" => config::Prerelease::Auto,
        "always" => config::Prerelease::Always,
        "never" => config::Prerelease::Never,
        _ => bail!("enter auto, always, or never"),
    };
    config::initialize_file(
        path,
        &dir,
        &target,
        policy,
        prerelease,
        game_dir.as_deref(),
        exists,
    )?;
    println!("Configuration saved to {}", path.display());
    Ok(())
}

fn canonical_pin(reference: &str, config: &config::Config, target: Option<&str>) -> Result<String> {
    let parsed = api::ModRef::parse(reference)?;
    let client = api::Client::new()?;
    let catalog = client.catalog()?;
    let installed = match config.mods_dir.as_deref() {
        Some(dir) => local::discover(dir)?.mods,
        None => Vec::new(),
    };
    let allow_pre = target
        .and_then(|v| config.allow_prerelease.allows(v).ok())
        .unwrap_or(false);
    match resolve_interactive(&catalog, &parsed, &client, config, target, allow_pre) {
        Ok((entry, _)) => select_id(entry, &parsed, &installed),
        Err(error) if error.to_string().starts_with("mod not found on ModDB:") => {
            let matches: Vec<_> = installed
                .iter()
                .filter(|m| {
                    m.metadata
                        .modid
                        .as_deref()
                        .is_some_and(|id| id.eq_ignore_ascii_case(reference))
                })
                .collect();
            match matches.as_slice() {
                [m] => Ok(m.metadata.modid.clone().unwrap()),
                [] => match config
                    .pinned_mods
                    .iter()
                    .find(|id| id.eq_ignore_ascii_case(reference))
                {
                    Some(id) => Ok(id.clone()),
                    None => Err(error),
                },
                _ => bail!("duplicate installed mod ID: {reference}"),
            }
        }
        Err(error) => Err(error),
    }
}

fn resolve_interactive<'a>(
    catalog: &'a [api::CatalogMod],
    reference: &api::ModRef,
    client: &api::Client,
    config: &config::Config,
    target: Option<&str>,
    allow_pre: bool,
) -> Result<(&'a api::CatalogMod, Option<api::Detail>)> {
    let interactive = io::stdin().is_terminal() && io::stdout().is_terminal();
    resolve_prompt(
        catalog,
        reference,
        config,
        target,
        allow_pre,
        interactive,
        &mut io::stdin().lock(),
        &mut io::stdout().lock(),
        |id| client.detail(id),
    )
}

#[allow(clippy::too_many_arguments)]
fn resolve_prompt<'a, R: BufRead, W: Write, F: FnMut(u64) -> Result<api::Detail>>(
    catalog: &'a [api::CatalogMod],
    reference: &api::ModRef,
    config: &config::Config,
    target: Option<&str>,
    allow_pre: bool,
    interactive: bool,
    input: &mut R,
    output: &mut W,
    mut detail: F,
) -> Result<(&'a api::CatalogMod, Option<api::Detail>)> {
    let choices = api::candidates(catalog, reference);
    if choices.len() <= 1 || !interactive {
        return Ok((api::resolve(catalog, reference)?, None));
    }
    if config.compatibility == compat::Policy::Any {
        writeln!(
            output,
            "WARNING: compatibility filtering is disabled; releases may not work with the target game version."
        )?;
    }
    writeln!(output, "Multiple ModDB entries match; choose one:")?;
    let mut details = Vec::new();
    for (index, entry) in choices.iter().enumerate() {
        let data = entry.modid.and_then(|id| detail(id).ok());
        let author = entry
            .author
            .as_deref()
            .or_else(|| data.as_ref().and_then(|d| d.author.as_deref()))
            .unwrap_or("unknown");
        writeln!(
            output,
            "  {}. {} | author: {} | IDs: {} | alias: {} | ModDB #{}",
            index + 1,
            entry.name.as_deref().unwrap_or("unnamed"),
            author,
            if entry.ids().is_empty() {
                "unknown".into()
            } else {
                entry.ids().join(", ")
            },
            entry.urlalias.as_deref().unwrap_or("none"),
            entry
                .modid
                .map_or_else(|| "unknown".into(), |id| id.to_string())
        )?;
        let latest = data
            .as_ref()
            .and_then(|d| d.releases.as_ref())
            .and_then(|releases| {
                if releases.len() == 1 {
                    releases.first()
                } else if releases.iter().all(|r| r.created.is_some()) {
                    releases.iter().max_by_key(|r| r.created.as_deref())
                } else {
                    None
                }
            });
        let published = latest
            .and_then(|r| r.modversion.as_deref())
            .unwrap_or("unknown");
        let date = entry
            .lastreleased
            .as_deref()
            .or_else(|| latest.and_then(|r| r.created.as_deref()))
            .unwrap_or("unknown");
        writeln!(
            output,
            "     latest published: {published} | last release: {date}"
        )?;
        match (&data, target) {
            (Some(data), Some(target)) => {
                let ids = match select_id(entry, reference, &[]) {
                    Ok(id) => vec![id],
                    Err(_) => entry.ids().to_vec(),
                };
                if ids.is_empty() {
                    writeln!(output, "     latest eligible: unknown (no internal ID)")?;
                }
                for id in ids {
                    let p = planner::select_install(
                        &id,
                        None,
                        data,
                        target,
                        allow_pre,
                        entry.ids().len() > 1,
                        None,
                        config.compatibility,
                    );
                    if p.status == planner::Status::UpdateAvailable {
                        writeln!(
                            output,
                            "     latest eligible for {id}: {} | compatibility: {}",
                            p.selected
                                .as_ref()
                                .and_then(|r| r.modversion.as_deref())
                                .unwrap_or("unknown"),
                            p.compatibility
                                .as_ref()
                                .map_or_else(|| "unknown".to_owned(), ToString::to_string)
                        )?;
                    } else {
                        writeln!(
                            output,
                            "     latest eligible for {id}: none | {}",
                            p.status.label_for(config.compatibility)
                        )?;
                    }
                }
            }
            (None, _) => writeln!(output, "     release metadata unavailable")?,
            (_, None) => writeln!(
                output,
                "     latest eligible: unknown (target game version not configured)"
            )?,
        }
        details.push(data);
    }
    loop {
        write!(output, "Choose 1-{} or q to cancel: ", choices.len())?;
        output.flush()?;
        let mut line = String::new();
        if input.read_line(&mut line)? == 0
            || matches!(
                line.trim().to_ascii_lowercase().as_str(),
                "q" | "quit" | "cancel"
            )
        {
            bail!("selection cancelled; no changes made");
        }
        if let Ok(n) = line.trim().parse::<usize>()
            && (1..=choices.len()).contains(&n)
        {
            return Ok((choices[n - 1], details[n - 1].take()));
        }
        writeln!(output, "Invalid selection; enter a listed number or q.")?;
    }
}

fn find_local_update_target<'a>(
    mods: &'a [local::LocalMod],
    reference: &str,
) -> Result<Option<&'a local::LocalMod>> {
    let matches: Vec<_> = mods
        .iter()
        .filter(|m| {
            m.metadata
                .modid
                .as_deref()
                .is_some_and(|id| id.eq_ignore_ascii_case(reference))
                || m.metadata
                    .name
                    .as_deref()
                    .is_some_and(|name| name.eq_ignore_ascii_case(reference))
        })
        .collect();
    if matches.iter().any(|m| m.source == local::Source::Directory) {
        let local = match matches.as_slice() {
            [m] => *m,
            _ => bail!("ambiguous installed mod reference: {reference}"),
        };
        if let Some(id) = local.metadata.modid.as_deref()
            && mods
                .iter()
                .filter(|m| {
                    m.metadata
                        .modid
                        .as_deref()
                        .is_some_and(|other| other.eq_ignore_ascii_case(id))
                })
                .count()
                > 1
        {
            bail!("multiple installed mods have ID {id}; resolve manually");
        }
        return Ok(Some(local));
    }
    Ok(None)
}

fn safe_scan(dir: &Path) -> Result<local::Scan> {
    let scan = local::discover(dir)?;
    if !scan.warnings.is_empty() {
        bail!(
            "cannot safely establish installed mod set:\n{}",
            scan.warnings.join("\n")
        );
    }
    for entry in std::fs::read_dir(dir)? {
        let path = entry?.path();
        if path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("dll") || ext.eq_ignore_ascii_case("cs"))
        {
            bail!(
                "cannot establish mod identity from {}: DLL and source-only mods are not inspected",
                path.display()
            );
        }
    }
    Ok(scan)
}

fn select_id(
    entry: &api::CatalogMod,
    reference: &api::ModRef,
    installed: &[local::LocalMod],
) -> Result<String> {
    if let api::ModRef::Id(id) = reference
        && let Some(found) = entry.ids().iter().find(|s| s.eq_ignore_ascii_case(id))
    {
        return Ok(found.clone());
    }
    if let [id] = entry.ids() {
        return Ok(id.clone());
    }
    let found: Vec<_> = entry
        .ids()
        .iter()
        .filter(|id| {
            installed.iter().any(|m| {
                m.metadata
                    .modid
                    .as_deref()
                    .is_some_and(|s| s.eq_ignore_ascii_case(id))
            })
        })
        .collect();
    match found.as_slice() {
        [id] => Ok((*id).clone()),
        _ => bail!(
            "ModDB page has multiple or no internal IDs; specify an unambiguous internal mod ID"
        ),
    }
}

fn run_changes(
    dir: &Path,
    target: &str,
    installed: &[local::LocalMod],
    changes: &[install::Change],
    dry_run: bool,
    yes: bool,
) -> Result<()> {
    install::validate_plan(dir, changes)?;
    println!("Target game version: {target}");
    for c in changes {
        let from = c
            .previous
            .as_ref()
            .and_then(|p| installed.iter().find(|m| &m.path == p))
            .and_then(|m| m.metadata.version.as_deref())
            .unwrap_or("not installed");
        println!(
            "{}: {} -> {} ({})",
            c.id,
            from,
            c.release.modversion.as_deref().unwrap_or("?"),
            c.release.filename.as_deref().unwrap_or("?")
        );
    }
    println!("Warning: close Vintage Story before applying changes.");
    if dry_run {
        println!(
            "Dry run: archives and candidate dependencies are not verified. No files modified."
        );
        return Ok(());
    }
    if !confirm(yes)? {
        println!("Cancelled. No files modified.");
        return Ok(());
    }
    let backups = install::execute(
        dir,
        changes,
        installed,
        target,
        &install::data_dir()?,
        install::download,
    )?;
    println!(
        "Changes applied and verified. Backups: {}",
        backups.display()
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;

    struct FakeInit {
        replies: VecDeque<Option<&'static str>>,
        seen: Vec<(String, String, bool)>,
    }

    impl InitInput for FakeInit {
        fn read(&mut self, label: &str, default: &str, directory: bool) -> Result<String> {
            self.seen.push((label.into(), default.into(), directory));
            match self.replies.pop_front().expect("missing fake input") {
                Some("<default>") => Ok(default.into()),
                Some(value) => Ok(value.into()),
                None => Err(prompt::Cancelled.into()),
            }
        }
    }

    #[test]
    fn dry_run_does_not_create_staging_or_download() {
        let t = tempfile::tempdir().unwrap();
        let release: api::Release = serde_json::from_str(
            r#"{"modversion":"1.0","filename":"x.zip","mainfile":"https://example.invalid/x.zip"}"#,
        )
        .unwrap();
        let change = install::Change {
            id: "x".into(),
            release,
            previous: None,
        };
        run_changes(t.path(), "1.22.8", &[], &[change], true, false).unwrap();
        assert_eq!(std::fs::read_dir(t.path()).unwrap().count(), 0);
    }

    #[test]
    fn init_reuses_editable_configured_paths_and_preserves_settings() {
        let temp = tempfile::tempdir().unwrap();
        let mods = temp.path().join("Mods with spaces");
        let game = temp.path().join("Game with spaces");
        std::fs::create_dir(&mods).unwrap();
        std::fs::create_dir_all(game.join("assets")).unwrap();
        std::fs::write(game.join("VintagestoryAPI.dll"), b"fixture").unwrap();
        std::fs::write(game.join("assets/version-1.22.8.txt"), b"").unwrap();
        let path = temp.path().join("config.toml");
        let initial = format!(
            "mods_dir = '{}'\ngame_dir = '{}'\ngame_version = 'auto'\npinned_mods = ['localmod']\nextra = 'keep'\n",
            mods.display(),
            game.display()
        );
        std::fs::write(&path, &initial).unwrap();
        let config: config::Config = toml::from_str(&initial).unwrap();
        let mut input = FakeInit {
            replies: [
                "y",
                "<default>",
                "<default>",
                "<default>",
                "<default>",
                "<default>",
            ]
            .into_iter()
            .map(Some)
            .collect(),
            seen: Vec::new(),
        };
        initialize_at(&config, &path, &mut input, Vec::new).unwrap();
        assert!(
            input
                .seen
                .iter()
                .any(|(label, default, directory)| label == "Mods directory"
                    && *directory
                    && default == &mods.display().to_string())
        );
        assert!(input.seen.iter().any(|(label, default, directory)| {
            label.starts_with("Game installation")
                && *directory
                && default == &game.display().to_string()
        }));
        let value: toml::Value = toml::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(value["extra"].as_str(), Some("keep"));
        assert_eq!(value["pinned_mods"][0].as_str(), Some("localmod"));
    }

    #[test]
    fn init_cancellation_leaves_existing_configuration_unchanged() {
        let temp = tempfile::tempdir().unwrap();
        let mods = temp.path().join("Mods");
        std::fs::create_dir(&mods).unwrap();
        let path = temp.path().join("config.toml");
        let initial = format!(
            "mods_dir = '{}'\ngame_version = 'auto'\npinned_mods = ['localmod']\n",
            mods.display()
        );
        std::fs::write(&path, &initial).unwrap();
        let config: config::Config = toml::from_str(&initial).unwrap();
        let mut input = FakeInit {
            replies: vec![Some("y"), Some("<default>"), Some("auto"), None].into(),
            seen: Vec::new(),
        };
        let error = initialize_at(&config, &path, &mut input, Vec::new).unwrap_err();
        assert!(error.is::<prompt::Cancelled>());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), initial);
    }

    #[test]
    fn cancelling_new_init_creates_no_configuration() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("config.toml");
        let mut input = FakeInit {
            replies: vec![None].into(),
            seen: Vec::new(),
        };
        let error =
            initialize_at(&config::Config::default(), &path, &mut input, Vec::new).unwrap_err();
        assert!(error.is::<prompt::Cancelled>());
        assert!(!path.exists());
    }

    fn ambiguous_catalog() -> Vec<api::CatalogMod> {
        serde_json::from_str(r#"[
          {"modid":2788,"name":"HUD Clock","author":"Alice","urlalias":"hudclock","modidstrs":["hudclockpatch"],"lastreleased":"2026-01-01"},
          {"modid":99,"name":"Simple HUD Clock","author":"Bob","urlalias":null,"modidstrs":["hudclock"]}
        ]"#).unwrap()
    }

    #[test]
    fn interactive_selection_retries_and_continues_with_chosen_entry() {
        let catalog = ambiguous_catalog();
        let reference = api::ModRef::parse("hudclock").unwrap();
        let config = config::Config {
            game_version: Some("1.22.8".into()),
            compatibility: compat::Policy::Patch,
            ..Default::default()
        };
        let mut input = io::Cursor::new(b"invalid\n4\n2\n");
        let mut output = Vec::new();
        let (entry, cached) = resolve_prompt(&catalog, &reference, &config, Some("1.22.8"), false, true, &mut input, &mut output, |id| {
            if id == 99 { bail!("offline") }
            Ok(serde_json::from_str(r#"{"releases":[{"modversion":"4.5.3","tags":["1.22.7","1.23.0-pre.5"],"modidstr":"hudclockpatch","created":"2026-01-01"}]}"#).unwrap())
        }).unwrap();
        assert_eq!(entry.modid, Some(99));
        assert_eq!(select_id(entry, &reference, &[]).unwrap(), "hudclock");
        assert!(cached.is_none());
        let output = String::from_utf8(output).unwrap();
        assert!(output.contains("inferred from 1.22.7"));
        assert!(output.contains("4.5.3"));
        assert!(output.contains("release metadata unavailable"));
        assert!(output.contains("Invalid selection"));
    }

    #[test]
    fn selection_cancel_and_noninteractive_flags_never_choose() {
        let catalog = ambiguous_catalog();
        let reference = api::ModRef::parse("hudclock").unwrap();
        let config = config::Config::default();
        let mut output = Vec::new();
        let error = resolve_prompt(
            &catalog,
            &reference,
            &config,
            None,
            false,
            true,
            &mut io::Cursor::new(b"q\n"),
            &mut output,
            |_| bail!("metadata unavailable"),
        )
        .unwrap_err();
        assert!(error.to_string().contains("cancelled"));
        for flags in [
            vec!["install", "hudclock", "--yes"],
            vec!["install", "hudclock", "--dry-run"],
        ] {
            assert!(Cli::try_parse_from(std::iter::once("vsmod").chain(flags)).is_ok());
            let error = resolve_prompt(
                &catalog,
                &reference,
                &config,
                None,
                false,
                false,
                &mut io::Cursor::new(b"1\n"),
                &mut Vec::new(),
                |_| panic!("noninteractive metadata fetch"),
            )
            .unwrap_err();
            assert!(error.to_string().contains("ambiguous"));
        }
    }
}

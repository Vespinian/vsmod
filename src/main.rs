mod api;
mod config;
mod local;
mod planner;
mod version;

use anyhow::{Context, Result, bail};
use clap::{Parser, Subcommand};
use std::path::PathBuf;

#[derive(Parser)]
#[command(version, about = "Read-only Vintage Story mod discovery")]
struct Cli {
    /// Override the configured mods directory
    #[arg(long, global = true)]
    mods_dir: Option<PathBuf>,
    /// Override the configured target game version
    #[arg(long, global = true)]
    game_version: Option<String>,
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
    Info { mod_ref: String },
    /// Not yet implemented
    Install { mod_ref: String },
    /// Plan updates without modifying files
    Check {
        /// Include prerelease mod versions
        #[arg(long)]
        allow_prerelease: bool,
    },
    /// Not yet implemented
    Update,
    /// Not yet implemented
    Remove { mod_ref: String },
    /// Not yet implemented
    Pin { mod_ref: String },
    /// Not yet implemented
    Unpin { mod_ref: String },
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    let config = config::Config::load()?.with_overrides(cli.mods_dir, cli.game_version);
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
                if let Some(deps) = m.metadata.dependencies {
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
        Command::Info { mod_ref } => {
            let reference = api::ModRef::parse(&mod_ref)?;
            let client = api::Client::new()?;
            let catalog = client.catalog()?;
            let entry = api::resolve(&catalog, &reference)?;
            let detail = client.detail(entry.modid.context("ModDB entry has no numeric ID")?)?;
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
            if let Some(target) = &config.game_version {
                println!("Target game version: {target} (compatibility not evaluated)");
            }
            println!("Releases:");
            for release in detail.releases.unwrap_or_default() {
                println!(
                    "  {} | game tags: {} | ID: {}",
                    release.modversion.as_deref().unwrap_or("unknown version"),
                    release.tags.unwrap_or_default().join(", "),
                    release
                        .releaseid
                        .map_or_else(|| "unknown".into(), |n| n.to_string())
                );
            }
        }
        Command::Check { allow_prerelease } => {
            let dir = config.mods_dir.as_deref().context(
                "mods directory is not configured; set mods_dir in the config or pass --mods-dir",
            )?;
            let target = config.game_version.as_deref().context(
                "target game version is not configured; set game_version in the config or pass --game-version",
            )?;
            if target.trim().is_empty() {
                bail!("target game version cannot be empty");
            }
            if version::is_prerelease(target).is_none() {
                bail!(
                    "unsupported target game version {target:?}; use a numeric version such as 1.22.8"
                );
            }
            let scan = local::discover(dir)?;
            for warning in &scan.warnings {
                eprintln!("warning: {warning}");
            }
            let client = api::Client::new()?;
            let catalog = client
                .catalog()
                .context("cannot check mods without the ModDB catalog")?;
            let plans = planner::plan(
                &scan.mods,
                &catalog,
                target,
                &config.pinned_mods,
                allow_prerelease || config.allow_prerelease,
                |id| client.detail(id).map_err(|e| format!("{e:#}")),
            );
            println!("Target game version: {target}\n");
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
                    p.status.label()
                );
                for diagnostic in &p.diagnostics {
                    println!("  ! {diagnostic}");
                }
            }
            let updates = plans
                .iter()
                .filter(|p| p.status == planner::Status::UpdateAvailable)
                .count();
            println!("\n{updates} updates available.\nNo files modified.");
        }
        _ => bail!("this command is not implemented yet; no changes were made"),
    }
    Ok(())
}

mod api;
mod config;
mod install;
mod local;
mod planner;
mod version;

use anyhow::{Context, Result, bail};
use clap::{Parser, Subcommand};
use std::{
    io::{self, IsTerminal, Write},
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
    },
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
                if let Some(filename) = &release.filename {
                    println!("    File: {filename}");
                }
                if let Some(url) = &release.mainfile {
                    println!("    Download: {url}");
                }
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
        Command::Install {
            mod_ref,
            dry_run,
            yes,
            allow_prerelease,
        } => {
            let (dir, target) = execution_config(&config)?;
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
            let entry = api::resolve(&catalog, &parsed)?;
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
            let detail = client.detail(entry.modid.context("ModDB entry has no numeric ID")?)?;
            let plan = planner::select_install(
                &id,
                previous,
                &detail,
                target,
                allow_prerelease || config.allow_prerelease,
                entry.ids().len() > 1,
                requested,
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
                    plan.status.label(),
                    if plan.diagnostics.is_empty() {
                        String::new()
                    } else {
                        format!(" ({})", plan.diagnostics.join("; "))
                    }
                );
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
        } => {
            let (dir, target) = execution_config(&config)?;
            let scan = safe_scan(dir)?;
            let client = api::Client::new()?;
            let catalog = client.catalog()?;
            let selected_id = if let Some(reference) = mod_ref {
                let parsed = api::ModRef::parse(&reference)?;
                let entry = api::resolve(&catalog, &parsed)?;
                Some(select_id(entry, &parsed, &scan.mods)?)
            } else {
                None
            };
            let plans = planner::plan(
                &scan.mods,
                &catalog,
                target,
                &config.pinned_mods,
                allow_prerelease || config.allow_prerelease,
                |id| client.detail(id).map_err(|e| format!("{e:#}")),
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
                    changes.push(install::Change {
                        id: id.to_owned(),
                        release: p.selected.context("selected release missing")?,
                        previous: Some(m.path.clone()),
                    });
                } else {
                    println!("{}: {}", p.name, p.status.label());
                    if selected_id.is_some() && !matches!(p.status, planner::Status::UpToDate) {
                        bail!("cannot update {id}: {}", p.status.label());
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
        _ => bail!("this command is not implemented yet; no changes were made"),
    }
    Ok(())
}

fn execution_config(config: &config::Config) -> Result<(&Path, &str)> {
    let dir = config
        .mods_dir
        .as_deref()
        .context("set mods_dir or pass --mods-dir")?;
    let version = config
        .game_version
        .as_deref()
        .context("set game_version or pass --game-version")?;
    if version::is_prerelease(version).is_none() {
        bail!("unsupported target game version {version:?}");
    }
    Ok((dir, version))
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
    if !yes {
        if !io::stdin().is_terminal() || !io::stdout().is_terminal() {
            bail!("noninteractive execution requires --yes");
        }
        print!("Apply these changes? [y/N] ");
        io::stdout().flush()?;
        let mut answer = String::new();
        io::stdin().read_line(&mut answer)?;
        if !matches!(answer.trim().to_ascii_lowercase().as_str(), "y" | "yes") {
            println!("Cancelled. No files modified.");
            return Ok(());
        }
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
}

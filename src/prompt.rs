//! Interactive initialization prompts; no shell evaluation or persistent history.
use anyhow::{Context as _, Result};
use rustyline::{
    Cmd, Context, Editor, Helper, KeyEvent,
    completion::{Completer, Pair},
    config::CompletionType,
    error::ReadlineError,
    highlight::Highlighter,
    hint::Hinter,
    history::MemHistory,
    validate::Validator,
};
use std::{
    fmt, fs,
    path::{Path, PathBuf},
};

#[derive(Debug)]
pub struct Cancelled;

impl fmt::Display for Cancelled {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("initialization cancelled")
    }
}

impl std::error::Error for Cancelled {}

fn home_dir() -> Result<PathBuf> {
    Ok(directories::BaseDirs::new()
        .context("cannot determine home directory")?
        .home_dir()
        .to_owned())
}

fn expand_with_home(input: &str, home: &Path) -> PathBuf {
    if input == "~" {
        home.to_owned()
    } else if let Some(rest) = input.strip_prefix("~/") {
        home.join(rest.trim_start_matches('/'))
    } else {
        PathBuf::from(input)
    }
}

pub fn expand_home(input: &str) -> Result<PathBuf> {
    if input == "~" || input.starts_with("~/") {
        Ok(expand_with_home(input, &home_dir()?))
    } else {
        Ok(PathBuf::from(input))
    }
}

/// Complete the entire input as one path; whitespace is literal, not shell syntax.
fn directory_candidates(input: &str, home: &Path, cwd: &Path) -> Vec<Pair> {
    if input == "~" {
        return vec![Pair {
            display: "~/".into(),
            replacement: "~/".into(),
        }];
    }
    let split = input.rfind(std::path::is_separator).map_or(0, |n| n + 1);
    let (prefix, partial) = input.split_at(split);
    let directory = if prefix.is_empty() {
        PathBuf::from(".")
    } else {
        expand_with_home(prefix, home)
    };
    let directory = if directory.is_relative() {
        cwd.join(directory)
    } else {
        directory
    };
    let Ok(entries) = fs::read_dir(directory) else {
        return Vec::new();
    };
    let mut candidates: Vec<_> = entries
        .filter_map(|entry| {
            let entry = entry.ok()?;
            let name = entry.file_name().into_string().ok()?;
            if !name.starts_with(partial)
                || (name.starts_with('.') && !partial.starts_with('.'))
                || !entry.path().is_dir()
            {
                return None;
            }
            Some(Pair {
                display: format!("{name}/"),
                replacement: format!("{prefix}{name}/"),
            })
        })
        .collect();
    candidates.sort_by(|a, b| a.replacement.cmp(&b.replacement));
    candidates
}

struct DirectoryHelper {
    enabled: bool,
    home: PathBuf,
}
impl Helper for DirectoryHelper {}
impl Hinter for DirectoryHelper {
    type Hint = String;
}
impl Highlighter for DirectoryHelper {}
impl Validator for DirectoryHelper {}
impl Completer for DirectoryHelper {
    type Candidate = Pair;
    fn complete(
        &self,
        line: &str,
        pos: usize,
        _: &Context<'_>,
    ) -> rustyline::Result<(usize, Vec<Pair>)> {
        let candidates = if self.enabled {
            directory_candidates(&line[..pos], &self.home, Path::new("."))
        } else {
            Vec::new()
        };
        Ok((0, candidates))
    }
}

pub struct InitPrompt {
    editor: Editor<DirectoryHelper, MemHistory>,
}

impl InitPrompt {
    pub fn new() -> Result<Self> {
        let config = rustyline::Config::builder()
            .completion_type(CompletionType::List)
            .auto_add_history(false)
            .build();
        let mut editor = Editor::<DirectoryHelper, MemHistory>::with_config(config)?;
        // Rustyline normally treats Ctrl+D as delete when a default is prefilled.
        editor.bind_sequence(KeyEvent::ctrl('D'), Cmd::Interrupt);
        editor.set_helper(Some(DirectoryHelper {
            enabled: false,
            home: home_dir()?,
        }));
        Ok(Self { editor })
    }

    pub fn read(&mut self, label: &str, default: &str, directory: bool) -> Result<String> {
        self.editor
            .helper_mut()
            .expect("initialization helper")
            .enabled = directory;
        let prompt = if directory {
            format!("{label}: ")
        } else {
            format!("{label} [{default}]: ")
        };
        let initial = if directory { default } else { "" };
        match self.editor.readline_with_initial(&prompt, (initial, "")) {
            Ok(input) if directory => Ok(input),
            Ok(input) if input.trim().is_empty() => Ok(default.to_owned()),
            Ok(input) => Ok(input.trim().to_owned()),
            Err(ReadlineError::Interrupted | ReadlineError::Eof) => Err(Cancelled.into()),
            Err(error) => Err(error).context("cannot read initialization input"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expands_only_home_prefix() {
        let home = Path::new("/home/test");
        assert_eq!(expand_with_home("~", home), home);
        assert_eq!(expand_with_home("~/a b", home), home.join("a b"));
        assert_eq!(expand_with_home("~//etc", home), home.join("etc"));
        assert_eq!(
            expand_with_home("~other/path", home),
            PathBuf::from("~other/path")
        );
        assert_eq!(
            expand_with_home("$HOME/path", home),
            PathBuf::from("$HOME/path")
        );
    }

    #[test]
    fn completes_only_directories_including_spaces_and_home() {
        let temp = tempfile::tempdir().unwrap();
        fs::create_dir(temp.path().join("some folder")).unwrap();
        fs::create_dir(temp.path().join("somewhere")).unwrap();
        fs::write(temp.path().join("some file"), "").unwrap();
        let candidates = directory_candidates("~/some", temp.path(), temp.path());
        assert_eq!(
            candidates
                .iter()
                .map(|c| c.replacement.as_str())
                .collect::<Vec<_>>(),
            vec!["~/some folder/", "~/somewhere/"]
        );
        let common = directory_candidates("~/so", temp.path(), temp.path());
        assert_eq!(
            rustyline::completion::longest_common_prefix(&common),
            Some("~/some")
        );
        let absolute = format!("{}/some", temp.path().display());
        assert_eq!(
            directory_candidates(&absolute, temp.path(), temp.path()).len(),
            2
        );
        assert_eq!(
            directory_candidates("some", temp.path(), temp.path()).len(),
            2
        );
        assert!(directory_candidates("~/missing/path", temp.path(), temp.path()).is_empty());
    }
}

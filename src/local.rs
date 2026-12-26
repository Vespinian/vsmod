use anyhow::{Context, Result, bail};
use serde::Deserialize;
use std::{
    collections::BTreeMap,
    fs::{self, File},
    io::Read,
    path::{Path, PathBuf},
};
use zip::ZipArchive;

const MAX_METADATA: u64 = 1024 * 1024;

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub struct Metadata {
    #[serde(alias = "modID", alias = "modId", alias = "ModID", alias = "ModId")]
    pub modid: Option<String>,
    #[serde(alias = "Name")]
    pub name: Option<String>,
    #[serde(alias = "Version")]
    pub version: Option<String>,
    #[serde(alias = "Dependencies")]
    pub dependencies: Option<BTreeMap<String, String>>,
}

pub struct LocalMod {
    pub metadata: Metadata,
    pub path: PathBuf,
    pub source: Source,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    Archive,
    Directory,
}

pub struct Scan {
    pub mods: Vec<LocalMod>,
    pub warnings: Vec<String>,
}

pub fn parse_metadata(mut input: impl Read) -> Result<Metadata> {
    let mut bytes = Vec::new();
    input
        .by_ref()
        .take(MAX_METADATA + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_METADATA {
        bail!("modinfo.json exceeds 1 MiB");
    }
    serde_json::from_slice(&bytes).context("invalid modinfo.json")
}

fn read_mod(path: &Path) -> Result<Option<(Metadata, Source)>> {
    if path.is_dir() {
        let file = path.join("modinfo.json");
        return match File::open(&file) {
            Ok(f) => parse_metadata(f).map(|m| Some((m, Source::Directory))),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e.into()),
        };
    }
    if !path
        .extension()
        .is_some_and(|s| s.eq_ignore_ascii_case("zip"))
    {
        return Ok(None);
    }
    let mut zip = ZipArchive::new(File::open(path)?).context("invalid ZIP archive")?;
    let file = match zip.by_name("modinfo.json") {
        Ok(f) => f,
        Err(zip::result::ZipError::FileNotFound) => bail!("ZIP has no root modinfo.json"),
        Err(e) => return Err(e.into()),
    };
    parse_metadata(file).map(|m| Some((m, Source::Archive)))
}

pub fn discover(dir: &Path) -> Result<Scan> {
    let mut scan = Scan {
        mods: Vec::new(),
        warnings: Vec::new(),
    };
    let entries = fs::read_dir(dir)
        .with_context(|| format!("cannot read mods directory {}", dir.display()))?;
    for entry in entries {
        let entry = match entry {
            Ok(entry) => entry,
            Err(e) => {
                scan.warnings
                    .push(format!("cannot read directory entry: {e}"));
                continue;
            }
        };
        let path = entry.path();
        match read_mod(&path) {
            Ok(Some((metadata, source))) => scan.mods.push(LocalMod {
                metadata,
                path,
                source,
            }),
            Ok(None) => {}
            Err(e) => scan.warnings.push(format!("{}: {e:#}", path.display())),
        }
    }
    scan.mods.sort_by(|a, b| {
        let name = |m: &LocalMod| {
            m.metadata
                .name
                .as_deref()
                .or(m.metadata.modid.as_deref())
                .unwrap_or("")
                .to_lowercase()
        };
        name(a).cmp(&name(b)).then_with(|| a.path.cmp(&b.path))
    });
    Ok(scan)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use zip::{ZipWriter, write::SimpleFileOptions};

    #[test]
    fn discovers_zip_and_directory_and_warns_on_bad_archive() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("dev");
        fs::create_dir(&folder).unwrap();
        fs::write(folder.join("modinfo.json"), r#"{"modid":"localdev","name":"Local","version":"dev","dependencies":{"game":"1.22.8"}}"#).unwrap();
        let mut zip = ZipWriter::new(File::create(dir.path().join("test.zip")).unwrap());
        zip.start_file("modinfo.json", SimpleFileOptions::default())
            .unwrap();
        zip.write_all(br#"{"ModID":"zipped","Name":"Zip"}"#)
            .unwrap();
        zip.finish().unwrap();
        fs::write(dir.path().join("bad.zip"), b"not a zip").unwrap();
        let scan = discover(dir.path()).unwrap();
        assert_eq!(scan.mods.len(), 2);
        assert_eq!(scan.warnings.len(), 1);
        assert_eq!(
            scan.mods[0].metadata.dependencies.as_ref().unwrap()["game"],
            "1.22.8"
        );
        assert_eq!(scan.mods[0].source, Source::Directory);
        assert_eq!(scan.mods[1].source, Source::Archive);
        assert_eq!(scan.mods[1].metadata.modid.as_deref(), Some("zipped"));
    }
}

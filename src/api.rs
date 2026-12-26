use anyhow::{Context, Result, bail};
use reqwest::blocking::Client as HttpClient;
use serde::Deserialize;
use std::time::Duration;
use url::Url;

const BASE: &str = "https://mods.vintagestory.at";

#[derive(Debug, Deserialize)]
struct Envelope<T> {
    statuscode: Option<String>,
    #[serde(flatten)]
    data: T,
}

#[derive(Deserialize)]
struct CatalogData {
    mods: Option<Vec<CatalogMod>>,
}

#[derive(Deserialize)]
struct DetailData {
    #[serde(rename = "mod")]
    entry: Option<Detail>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct CatalogMod {
    pub modid: Option<u64>,
    pub name: Option<String>,
    pub summary: Option<String>,
    pub urlalias: Option<String>,
    pub modidstrs: Option<Vec<String>>,
}

impl CatalogMod {
    pub fn ids(&self) -> &[String] {
        self.modidstrs.as_deref().unwrap_or_default()
    }

    pub fn matches_search(&self, query: &str) -> bool {
        self.name
            .as_deref()
            .unwrap_or_default()
            .to_lowercase()
            .contains(query)
            || self
                .summary
                .as_deref()
                .unwrap_or_default()
                .to_lowercase()
                .contains(query)
            || self
                .urlalias
                .as_deref()
                .unwrap_or_default()
                .to_lowercase()
                .contains(query)
            || self
                .ids()
                .iter()
                .any(|id| id.to_lowercase().contains(query))
    }
}

#[derive(Debug, Deserialize)]
pub struct Detail {
    pub name: Option<String>,
    pub author: Option<String>,
    pub urlalias: Option<String>,
    pub side: Option<String>,
    pub releases: Option<Vec<Release>>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct Release {
    pub releaseid: Option<u64>,
    pub modversion: Option<String>,
    pub tags: Option<Vec<String>>,
    pub modidstr: Option<String>,
    pub mainfile: Option<String>,
    pub filename: Option<String>,
}

#[derive(Debug)]
pub enum ModRef {
    Id(String),
    Alias(String),
}

impl ModRef {
    pub fn parse(value: &str) -> Result<Self> {
        let value = value.trim();
        if value.starts_with("http://") || value.starts_with("https://") {
            let url = Url::parse(value).context("invalid ModDB URL")?;
            if url.host_str() != Some("mods.vintagestory.at")
                || !url.username().is_empty()
                || url.password().is_some()
                || url.port().is_some()
                || url.query().is_some()
                || url.fragment().is_some()
            {
                bail!("expected a ModDB mod page URL without query or fragment");
            }
            let segments: Vec<_> = url
                .path_segments()
                .context("invalid ModDB URL path")?
                .filter(|s| !s.is_empty())
                .collect();
            if segments.len() != 1 || !valid_identifier(segments[0]) {
                bail!(
                    "expected a ModDB mod page URL such as https://mods.vintagestory.at/riveratlas"
                );
            }
            Ok(Self::Alias(segments[0].to_owned()))
        } else if valid_identifier(value) {
            Ok(Self::Id(value.to_owned()))
        } else {
            bail!("invalid mod identifier or ModDB URL: {value}")
        }
    }
}

fn valid_identifier(s: &str) -> bool {
    !s.is_empty()
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

pub fn resolve<'a>(catalog: &'a [CatalogMod], reference: &ModRef) -> Result<&'a CatalogMod> {
    let matches: Vec<_> = catalog
        .iter()
        .filter(|m| match reference {
            ModRef::Alias(alias) => {
                m.urlalias
                    .as_ref()
                    .is_some_and(|a| a.eq_ignore_ascii_case(alias))
                    || m.modid.is_some_and(|n| n.to_string() == *alias)
            }
            ModRef::Id(id) => {
                m.urlalias
                    .as_ref()
                    .is_some_and(|a| a.eq_ignore_ascii_case(id))
                    || m.ids().iter().any(|s| s.eq_ignore_ascii_case(id))
                    || m.modid.is_some_and(|n| n.to_string() == *id)
            }
        })
        .collect();
    match matches.as_slice() {
        [entry] => Ok(entry),
        [] => bail!("mod not found on ModDB: {reference:?}"),
        _ => bail!("ambiguous ModDB identifier {reference:?}; use a numeric ModDB ID"),
    }
}

pub struct Client {
    http: HttpClient,
}

impl Client {
    pub fn new() -> Result<Self> {
        Ok(Self {
            http: HttpClient::builder()
                .user_agent(concat!("vsmod/", env!("CARGO_PKG_VERSION")))
                .timeout(Duration::from_secs(30))
                .build()
                .context("cannot initialize HTTP client")?,
        })
    }

    fn get<T: serde::de::DeserializeOwned>(&self, path: &str) -> Result<T> {
        let url = format!("{BASE}{path}");
        let response = self
            .http
            .get(&url)
            .send()
            .with_context(|| format!("request failed: {url}"))?
            .error_for_status()
            .with_context(|| format!("ModDB returned an HTTP error for {url}"))?;
        let body: Envelope<T> = response
            .json()
            .with_context(|| format!("invalid ModDB response from {url}"))?;
        if body.statuscode.as_deref() != Some("200") {
            bail!("ModDB returned status {:?} for {url}", body.statuscode);
        }
        Ok(body.data)
    }

    pub fn catalog(&self) -> Result<Vec<CatalogMod>> {
        let data: CatalogData = self.get("/api/mods")?;
        data.mods.context("ModDB catalog response has no mods list")
    }

    pub fn detail(&self, id: u64) -> Result<Detail> {
        let data: DetailData = self.get(&format!("/api/mod/{id}"))?;
        data.entry.context("ModDB response has no mod details")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_identifiers_and_urls() {
        assert!(matches!(
            ModRef::parse("atlasphysics").unwrap(),
            ModRef::Id(_)
        ));
        assert!(matches!(
            ModRef::parse("https://mods.vintagestory.at/atlascore/").unwrap(),
            ModRef::Alias(_)
        ));
        assert!(ModRef::parse("https://evil.example/atlascore").is_err());
        assert!(ModRef::parse("../bad").is_err());
    }

    #[test]
    fn deserialize_and_resolve_distinct_alias() {
        let json = r#"{"statuscode":"200","mods":[{"modid":7,"name":"Atlas","urlalias":"atlascore","modidstrs":["atlasphysics"],"summary":null},{"modid":8,"urlalias":null,"modidstrs":[]}]}"#;
        let response: Envelope<CatalogData> = serde_json::from_str(json).unwrap();
        let mods = response.data.mods.unwrap();
        assert_eq!(
            resolve(&mods, &ModRef::parse("atlasphysics").unwrap())
                .unwrap()
                .modid,
            Some(7)
        );
        assert_eq!(
            resolve(
                &mods,
                &ModRef::parse("https://mods.vintagestory.at/atlascore").unwrap()
            )
            .unwrap()
            .modid,
            Some(7)
        );
        let detail: Envelope<DetailData> = serde_json::from_str(r#"{"statuscode":"200","mod":{"name":"River","releases":[{"releaseid":1,"tags":null,"modversion":"1.22.802","mainfile":"https://mods.vintagestory.at/download/123/mod.zip","filename":"mod.zip"}]}}"#).unwrap();
        let releases = detail.data.entry.unwrap().releases.unwrap();
        assert_eq!(releases[0].modversion.as_deref(), Some("1.22.802"));
        assert_eq!(releases[0].filename.as_deref(), Some("mod.zip"));
        assert_eq!(
            releases[0].mainfile.as_deref(),
            Some("https://mods.vintagestory.at/download/123/mod.zip")
        );
    }
}

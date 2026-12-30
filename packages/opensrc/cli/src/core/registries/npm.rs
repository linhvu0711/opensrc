use std::collections::HashMap;
use std::sync::LazyLock;

use serde::de::IgnoredAny;
use serde::Deserialize;

use crate::core::cache::parse_repo_url;
use crate::core::error::{Error, Result};

use super::repo::parse_repo_spec;
use super::{Registry, ResolvedPackage};

static RE_SCOPED_PKG: LazyLock<regex::Regex> =
    LazyLock::new(|| regex::Regex::new(r"^(@[^/]+/[^@]+)(?:@(.+))?$").unwrap());

const NPM_REGISTRY: &str = "https://registry.npmjs.org";

/// npm's docs allow an object or a string, and old packages hold other things
/// too. One of those must not stop the rest of the package from loading.
#[derive(Deserialize)]
#[serde(untagged)]
enum NpmRepository {
    Object {
        url: String,
        directory: Option<String>,
    },
    Text(String),
    Other(IgnoredAny),
}

impl NpmRepository {
    fn address(&self) -> Option<(&str, Option<&str>)> {
        match self {
            Self::Object { url, directory } => Some((url, directory.as_deref())),
            Self::Text(address) => Some((address, None)),
            Self::Other(_) => None,
        }
    }
}

#[derive(Deserialize)]
struct NpmVersionInfo {
    repository: Option<NpmRepository>,
}

#[derive(Deserialize)]
struct NpmResponse {
    #[serde(rename = "dist-tags")]
    dist_tags: HashMap<String, String>,
    versions: HashMap<String, NpmVersionInfo>,
    repository: Option<NpmRepository>,
}

pub fn parse_npm_spec(spec: &str) -> (String, Option<String>) {
    if spec.starts_with('@') {
        if let Some(caps) = RE_SCOPED_PKG.captures(spec) {
            let name = caps[1].to_string();
            let version = caps.get(2).map(|m| m.as_str().to_string());
            return (name, version);
        }
    }

    // Regular packages: zod@3.22.0
    if let Some(at_idx) = spec.rfind('@') {
        if at_idx > 0 {
            return (
                spec[..at_idx].to_string(),
                Some(spec[at_idx + 1..].to_string()),
            );
        }
    }

    (spec.to_string(), None)
}

fn npm_registry_url(name: &str) -> String {
    let encoded = urlencoding::encode(name);
    format!("{NPM_REGISTRY}/{encoded}")
}

fn fetch_npm_info(name: &str) -> Result<NpmResponse> {
    let url = npm_registry_url(name);

    let client = super::http_client();
    let resp = client
        .get(&url)
        .header("Accept", "application/json")
        .send()?;

    if resp.status() == reqwest::StatusCode::NOT_FOUND {
        return Err(Error::PackageNotFound {
            name: name.to_string(),
            registry: "npm".to_string(),
        });
    }
    if !resp.status().is_success() {
        return Err(Error::HttpStatus {
            context: "package info".to_string(),
            status: resp.status().to_string(),
        });
    }

    Ok(resp.json()?)
}

fn extract_repo_url(
    top_repo: Option<&NpmRepository>,
    version_repo: Option<&NpmRepository>,
) -> Option<(String, Option<String>)> {
    let (raw, directory) = version_repo.or(top_repo)?.address()?;

    let url = raw
        .trim_start_matches("git+")
        .replace("git://", "https://")
        .replace("git+ssh://git@", "https://")
        .replace("ssh://git@", "https://")
        .trim_end_matches(".git")
        .to_string();

    // `owner/repo` and `github:owner/repo` hold no address yet.
    let url = match (parse_repo_url(&url), parse_repo_spec(&url)) {
        (None, Some(spec)) => format!("https://{}/{}/{}", spec.host, spec.owner, spec.repo),
        _ => url,
    };

    Some((url, directory.map(str::to_string)))
}

pub fn resolve_npm_package(name: &str, version: Option<&str>) -> Result<ResolvedPackage> {
    let info = fetch_npm_info(name)?;

    let resolved_version = match version {
        Some(v) => v.to_string(),
        None => info
            .dist_tags
            .get("latest")
            .ok_or_else(|| {
                Error::VersionNotFound(format!("No latest version found for \"{name}\""))
            })?
            .clone(),
    };

    if !info.versions.contains_key(&resolved_version) {
        let mut sorted_versions: Vec<&String> = info.versions.keys().collect();
        sorted_versions.sort();
        let tail: Vec<&str> = sorted_versions
            .iter()
            .rev()
            .take(5)
            .map(|v| v.as_str())
            .collect();
        let versions_str = tail.into_iter().rev().collect::<Vec<_>>().join(", ");
        return Err(Error::VersionNotFound(format!(
            "Version \"{resolved_version}\" not found for \"{name}\". Recent versions: {versions_str}"
        )));
    }

    let version_info = info.versions.get(&resolved_version);
    let (repo_url, repo_directory) = extract_repo_url(
        info.repository.as_ref(),
        version_info.and_then(|v| v.repository.as_ref()),
    )
    .ok_or_else(|| {
        Error::NoRepoUrl(format!(
            "No repository URL found for \"{name}@{resolved_version}\". \
             This package may not have its source published."
        ))
    })?;

    Ok(ResolvedPackage {
        registry: Registry::Npm,
        name: name.to_string(),
        version: resolved_version,
        repo_url,
        repo_directory,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_npm_spec_simple() {
        let (name, version) = parse_npm_spec("zod");
        assert_eq!(name, "zod");
        assert_eq!(version, None);
    }

    #[test]
    fn test_parse_npm_spec_with_version() {
        let (name, version) = parse_npm_spec("zod@3.22.0");
        assert_eq!(name, "zod");
        assert_eq!(version, Some("3.22.0".into()));
    }

    #[test]
    fn test_parse_npm_spec_scoped() {
        let (name, version) = parse_npm_spec("@babel/core@7.0.0");
        assert_eq!(name, "@babel/core");
        assert_eq!(version, Some("7.0.0".into()));
    }

    #[test]
    fn test_parse_npm_spec_scoped_no_version() {
        let (name, version) = parse_npm_spec("@babel/core");
        assert_eq!(name, "@babel/core");
        assert_eq!(version, None);
    }

    #[test]
    fn test_npm_registry_url_unscoped() {
        let url = npm_registry_url("zod");
        assert_eq!(url, "https://registry.npmjs.org/zod");
    }

    #[test]
    fn test_npm_registry_url_scoped() {
        let url = npm_registry_url("@babel/core");
        assert_eq!(url, "https://registry.npmjs.org/%40babel%2Fcore");
    }

    #[test]
    fn string_repository_is_read_and_goes_to_github() {
        // Given: an object on top, a bare name on 1.0.0, an SSH address on 2.0.0
        let info: NpmResponse = serde_json::from_str(
            r#"{
                "dist-tags": {},
                "repository": {"type": "git", "url": "git+https://github.com/zce/other.git"},
                "versions": {
                    "1.0.0": {"repository": "zce/velite"},
                    "2.0.0": {"repository": "git@github.com:zce/velite.git"}
                }
            }"#,
        )
        .unwrap();
        // When
        let address = |version: &str| {
            let own = info.versions[version].repository.as_ref();
            extract_repo_url(info.repository.as_ref(), own).unwrap().0
        };
        // Then
        assert_eq!(
            [address("1.0.0"), address("2.0.0")],
            ["https://github.com/zce/velite", "git@github.com:zce/velite"]
        );
    }
}

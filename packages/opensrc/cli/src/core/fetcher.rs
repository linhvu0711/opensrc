use std::path::PathBuf;

use crate::core::cache::{get_absolute_path, get_saved_package, get_saved_repo, Entry};
use crate::core::error::{Error, Result};
use crate::core::git::{fetch_repo_source, fetch_source};
use crate::core::registries::repo::{parse_repo_spec, resolve_repo};
use crate::core::registries::{detect_input_type, parse_package_spec, resolve_package, Registry};
use crate::core::version::detect_installed_version;

/// The outcome of ensuring a package or repo is cached locally.
pub struct FetchOutcome {
    pub path: PathBuf,
    pub name: String,
    pub version: String,
    pub source_label: String,
    pub from_cache: bool,
}

impl FetchOutcome {
    fn new(entry: Entry, source_label: String, from_cache: bool) -> Result<Self> {
        let path = get_absolute_path(entry.path())?;
        let (name, version) = match entry {
            Entry::Package(package) => (package.name, package.version),
            Entry::Repo(repo) => (repo.name, repo.version),
        };
        Ok(Self {
            path,
            name,
            version,
            source_label,
            from_cache,
        })
    }
}

fn log(verbose: bool, msg: &str) {
    if verbose {
        eprintln!("{msg}");
    }
}

fn ensure_package_cached(spec: &str, cwd: &str, verbose: bool) -> Result<FetchOutcome> {
    let mut parsed = parse_package_spec(spec);
    let label = parsed.registry.label().to_string();

    if parsed.version.is_none() && parsed.registry == Registry::Npm {
        parsed.version = detect_installed_version(&parsed.name, &PathBuf::from(cwd));
    }
    if let Some(version) = &parsed.version {
        if let Some(saved) = get_saved_package(&parsed.name, parsed.registry, version)? {
            return FetchOutcome::new(saved, label, true);
        }
    }

    log(
        verbose,
        &format!("Fetching {} from {label}...", parsed.name),
    );
    let resolved = resolve_package(&parsed)?;
    let entry = fetch_source(&resolved)?;
    log(
        verbose,
        &format!("  → Fetched {}", entry.git_ref().unwrap_or_default()),
    );
    FetchOutcome::new(entry, label, false)
}

fn ensure_repo_cached(spec: &str, verbose: bool) -> Result<FetchOutcome> {
    let repo_spec =
        parse_repo_spec(spec).ok_or_else(|| Error::InvalidRepoSpec(spec.to_string()))?;
    let display = format!("{}/{}/{}", repo_spec.host, repo_spec.owner, repo_spec.repo);

    if let Some(git_ref) = &repo_spec.git_ref {
        if let Some(saved) = get_saved_repo(&display, git_ref)? {
            return FetchOutcome::new(saved, repo_spec.host, true);
        }
    }

    log(
        verbose,
        &format!("Fetching {}/{}...", repo_spec.owner, repo_spec.repo),
    );
    let resolved = resolve_repo(&repo_spec)?;
    let entry = fetch_repo_source(&resolved)?;
    log(
        verbose,
        &format!("  → Fetched {}", entry.git_ref().unwrap_or_default()),
    );
    FetchOutcome::new(entry, repo_spec.host, false)
}

/// Ensure the given spec (package or repo) is cached locally, fetching it if
/// necessary. Returns information about where it ended up on disk.
pub fn ensure_cached(spec: &str, cwd: &str, verbose: bool) -> Result<FetchOutcome> {
    if detect_input_type(spec) == "repo" {
        ensure_repo_cached(spec, verbose)
    } else {
        ensure_package_cached(spec, cwd, verbose)
    }
}

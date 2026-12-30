use std::collections::HashSet;
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use serde::{Deserialize, Serialize};

use super::error::{Error, Result};
use super::registries::Registry;

static RE_HTTPS_REPO: LazyLock<regex::Regex> =
    LazyLock::new(|| regex::Regex::new(r"https?://([^/]+)/([^/]+)/([^/]+)").unwrap());
static RE_SSH_REPO: LazyLock<regex::Regex> =
    LazyLock::new(|| regex::Regex::new(r"git@([^:]+):([^/]+)/(.+)").unwrap());

const OPENSRC_DIR: &str = ".opensrc";
const REPOS_DIR: &str = "repos";
const SOURCES_FILE: &str = "sources.json";
const LOCK_FILE: &str = ".lock";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PackageEntry {
    pub name: String,
    pub version: String,
    pub registry: Registry,
    pub path: String,
    /// The full name of the ref the files came from, such as `refs/tags/v1.2.3`.
    /// Copies saved by opensrc 0.7.3 and older have none.
    #[serde(rename = "gitRef", default, skip_serializing_if = "Option::is_none")]
    pub git_ref: Option<String>,
    #[serde(rename = "fetchedAt")]
    pub fetched_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RepoEntry {
    pub name: String,
    pub version: String,
    pub path: String,
    /// The full name of the ref the files came from, such as `refs/tags/v1.2.3`.
    /// Copies saved by opensrc 0.7.3 and older have none.
    #[serde(rename = "gitRef", default, skip_serializing_if = "Option::is_none")]
    pub git_ref: Option<String>,
    #[serde(rename = "fetchedAt")]
    pub fetched_at: String,
}

/// One record of `sources.json`.
#[derive(Debug, Clone)]
pub enum Entry {
    Package(PackageEntry),
    Repo(RepoEntry),
}

impl Entry {
    pub fn path(&self) -> &str {
        match self {
            Entry::Package(package) => &package.path,
            Entry::Repo(repo) => &repo.path,
        }
    }

    pub fn git_ref(&self) -> Option<&str> {
        match self {
            Entry::Package(package) => package.git_ref.as_deref(),
            Entry::Repo(repo) => repo.git_ref.as_deref(),
        }
    }

    /// The folder of the whole copy. A package's own path can be deeper.
    fn checkout(&self) -> &str {
        first_parts(self.path(), 5)
    }

    /// The folder that holds every copy of the entry's repo.
    fn repo(&self) -> &str {
        first_parts(self.path(), 4)
    }

    pub fn is_in_repo(&self, display_name: &str) -> bool {
        self.repo() == format!("{REPOS_DIR}/{display_name}")
    }

    fn is_same_source(&self, other: &Entry) -> bool {
        match (self, other) {
            (Entry::Package(a), Entry::Package(b)) => {
                (&a.name, &a.version, a.registry) == (&b.name, &b.version, b.registry)
            }
            (Entry::Repo(a), Entry::Repo(b)) => (&a.name, &a.version) == (&b.name, &b.version),
            _ => false,
        }
    }
}

/// A copy lives at `repos/<host>/<owner>/<repo>/<ref>`.
fn first_parts(path: &str, count: usize) -> &str {
    match path.match_indices('/').nth(count - 1) {
        Some((end, _)) => &path[..end],
        None => path,
    }
}

#[derive(Debug, Default, Serialize, Deserialize)]
pub struct SourcesIndex {
    #[serde(rename = "updatedAt", skip_serializing_if = "Option::is_none")]
    pub updated_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub packages: Option<Vec<PackageEntry>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub repos: Option<Vec<RepoEntry>>,
}

pub fn get_opensrc_dir() -> Result<PathBuf> {
    if let Ok(home) = std::env::var("OPENSRC_HOME") {
        return Ok(PathBuf::from(home));
    }
    dirs::home_dir()
        .map(|h| h.join(OPENSRC_DIR))
        .ok_or(Error::HomeDirNotFound)
}

/// Extract host/owner/repo from a git URL.
pub fn parse_repo_url(url: &str) -> Option<(String, String, String)> {
    if let Some(caps) = RE_HTTPS_REPO.captures(url) {
        let repo = caps[3].trim_end_matches(".git").to_string();
        return Some((caps[1].to_string(), caps[2].to_string(), repo));
    }

    if let Some(caps) = RE_SSH_REPO.captures(url) {
        let repo = caps[3].trim_end_matches(".git").to_string();
        return Some((caps[1].to_string(), caps[2].to_string(), repo));
    }

    None
}

pub fn get_repo_display_name(repo_url: &str) -> Option<String> {
    parse_repo_url(repo_url).map(|(host, owner, repo)| format!("{host}/{owner}/{repo}"))
}

/// The folder of one ref's files, relative to the opensrc directory. Each ref
/// has its own: a tag's name, `%branch-<name>`, or `%commit-<id>`. A `/` becomes
/// `%2F`, so a copy is one folder under its repo, and a `%` becomes `%25`, so no
/// tag can look like a branch or a commit.
pub fn get_checkout_path(display_name: &str, git_ref: &str) -> String {
    let encode = |name: &str| name.replace('%', "%25").replace('/', "%2F");
    let folder = if let Some(tag) = git_ref.strip_prefix("refs/tags/") {
        encode(tag)
    } else if let Some(branch) = git_ref.strip_prefix("refs/heads/") {
        format!("%branch-{}", encode(branch))
    } else {
        format!("%commit-{git_ref}")
    };
    format!("{REPOS_DIR}/{display_name}/{folder}")
}

pub fn get_absolute_path(relative_path: &str) -> Result<PathBuf> {
    Ok(get_opensrc_dir()?.join(relative_path))
}

pub fn read_sources() -> Result<SourcesIndex> {
    let path = get_opensrc_dir()?.join(SOURCES_FILE);
    if !path.exists() {
        return Ok(SourcesIndex::default());
    }
    match fs::read_to_string(&path) {
        Ok(content) => match serde_json::from_str(&content) {
            Ok(index) => Ok(index),
            Err(e) => {
                let bak = path.with_extension("json.bak");
                eprintln!(
                    "Warning: {} is corrupt ({}), backing up to {}",
                    path.display(),
                    e,
                    bak.display()
                );
                let _ = fs::copy(&path, &bak);
                Ok(SourcesIndex::default())
            }
        },
        Err(_) => Ok(SourcesIndex::default()),
    }
}

pub fn list_sources() -> Result<(Vec<PackageEntry>, Vec<RepoEntry>)> {
    let index = read_sources()?;
    Ok((
        index.packages.unwrap_or_default(),
        index.repos.unwrap_or_default(),
    ))
}

/// Held while `sources.json` or a copy changes, so two runs cannot drop each
/// other's records. Readers take no lock.
fn lock() -> Result<File> {
    let dir = get_opensrc_dir()?;
    fs::create_dir_all(&dir)?;
    let file = File::create(dir.join(LOCK_FILE))?;
    file.lock()?;
    Ok(file)
}

fn read_entries() -> Result<Vec<Entry>> {
    let (packages, repos) = list_sources()?;
    let packages = packages.into_iter().map(Entry::Package);
    Ok(packages.chain(repos.into_iter().map(Entry::Repo)).collect())
}

fn write_entries(entries: Vec<Entry>) -> Result<()> {
    let mut packages = Vec::new();
    let mut repos = Vec::new();
    for entry in entries {
        match entry {
            Entry::Package(package) => packages.push(package),
            Entry::Repo(repo) => repos.push(repo),
        }
    }
    write_sources(packages, repos)
}

/// Atomic write: serializes to a temp file then renames, so concurrent
/// readers never see a partially-written sources.json.
fn write_sources(packages: Vec<PackageEntry>, repos: Vec<RepoEntry>) -> Result<()> {
    let dir = get_opensrc_dir()?;
    let path = dir.join(SOURCES_FILE);

    if packages.is_empty() && repos.is_empty() {
        if path.exists() {
            fs::remove_file(&path)?;
        }
        return Ok(());
    }

    fs::create_dir_all(&dir)?;

    let index = SourcesIndex {
        updated_at: Some(chrono::Utc::now().to_rfc3339()),
        packages: if packages.is_empty() {
            None
        } else {
            Some(packages)
        },
        repos: if repos.is_empty() { None } else { Some(repos) },
    };

    let json = serde_json::to_string_pretty(&index)?;
    let tmp = dir.join(".sources.json.tmp");
    fs::write(&tmp, json)?;
    fs::rename(&tmp, &path)?;
    Ok(())
}

/// A copy counts as saved only when its record names the ref it came from.
fn find_saved(wanted: impl Fn(&Entry) -> bool) -> Result<Option<Entry>> {
    let home = get_opensrc_dir()?;
    Ok(read_entries()?.into_iter().find(|entry| {
        wanted(entry) && entry.git_ref().is_some() && home.join(entry.checkout()).is_dir()
    }))
}

pub fn get_saved_package(name: &str, registry: Registry, version: &str) -> Result<Option<Entry>> {
    find_saved(|entry| {
        matches!(entry, Entry::Package(p)
            if p.name == name && p.registry == registry && p.version == version)
    })
}

pub fn get_saved_repo(display_name: &str, version: &str) -> Result<Option<Entry>> {
    find_saved(
        |entry| matches!(entry, Entry::Repo(r) if r.name == display_name && r.version == version),
    )
}

/// Whether the files of `checkout` are already on disk, saved for this or
/// another package.
fn has_copy(checkout: &str) -> Result<bool> {
    Ok(find_saved(|entry| entry.checkout() == checkout)?.is_some())
}

/// Records `entry`. Its files are a copy already saved, for another package or by
/// another run, or else `download`, moved into place. With neither, it saves
/// nothing and returns `false`.
pub fn save(entry: &Entry, download: Option<&Path>) -> Result<bool> {
    let _lock = lock()?;
    let checkout = entry.checkout();
    if !has_copy(checkout)? {
        let Some(download) = download else {
            return Ok(false);
        };
        move_into_place(download, &get_absolute_path(checkout)?)?;
    }

    let mut entries = read_entries()?;
    entries.retain(|other| !other.is_same_source(entry));
    entries.push(entry.clone());
    write_entries(entries)?;
    Ok(true)
}

/// A folder already at `target` is a copy with no ref on record. It comes back
/// when the move fails.
fn move_into_place(download: &Path, target: &Path) -> Result<()> {
    if let Some(parent) = target.parent() {
        fs::create_dir_all(parent)?;
    }
    if !target.exists() {
        return Ok(fs::rename(download, target)?);
    }

    let old = download.with_extension("old");
    fs::rename(target, &old)?;
    if let Err(error) = fs::rename(download, target) {
        fs::rename(&old, target)?;
        return Err(error.into());
    }
    let _ = fs::remove_dir_all(&old);
    Ok(())
}

/// What `remove` did.
pub struct Removed {
    pub entries: Vec<Entry>,
    pub copies: usize,
    pub errors: usize,
}

/// Drops the records `drop` picks. In their repos, it deletes each copy that no
/// record left uses.
pub fn remove(drop: impl Fn(&Entry) -> bool) -> Result<Removed> {
    let _lock = lock()?;
    let (dropped, kept): (Vec<Entry>, Vec<Entry>) = read_entries()?.into_iter().partition(drop);
    let mut removed = Removed {
        entries: dropped,
        copies: 0,
        errors: 0,
    };
    if removed.entries.is_empty() {
        return Ok(removed);
    }

    let used: HashSet<&str> = kept.iter().map(Entry::checkout).collect();
    let repos: HashSet<&str> = removed.entries.iter().map(Entry::repo).collect();
    for repo in repos {
        let Ok(copies) = fs::read_dir(get_absolute_path(repo)?) else {
            continue;
        };
        for copy in copies.flatten() {
            let checkout = format!("{repo}/{}", copy.file_name().to_string_lossy());
            if used.contains(checkout.as_str()) || !copy.path().is_dir() {
                continue;
            }
            match fs::remove_dir_all(copy.path()) {
                Ok(()) => removed.copies += 1,
                Err(e) => {
                    eprintln!("Warning: failed to remove {}: {e}", copy.path().display());
                    removed.errors += 1;
                }
            }
        }
        remove_empty_dirs(repo)?;
    }

    write_entries(kept)?;
    Ok(removed)
}

/// Removes `path` and each folder above it, up to the first that holds something.
fn remove_empty_dirs(path: &str) -> Result<()> {
    let home = get_opensrc_dir()?;
    for dir in Path::new(path).ancestors() {
        if dir.as_os_str().is_empty() || fs::remove_dir(home.join(dir)).is_err() {
            break;
        }
    }
    Ok(())
}

pub fn now_iso() -> String {
    chrono::Utc::now().to_rfc3339()
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::sync::Mutex;

    pub(crate) static ENV_LOCK: Mutex<()> = Mutex::new(());

    #[test]
    fn test_parse_repo_url_https() {
        let result = parse_repo_url("https://github.com/colinhacks/zod").unwrap();
        assert_eq!(
            result,
            ("github.com".into(), "colinhacks".into(), "zod".into())
        );
    }

    #[test]
    fn test_parse_repo_url_ssh() {
        let result = parse_repo_url("git@github.com:colinhacks/zod.git").unwrap();
        assert_eq!(
            result,
            ("github.com".into(), "colinhacks".into(), "zod".into())
        );
    }

    #[test]
    fn test_get_repo_display_name() {
        assert_eq!(
            get_repo_display_name("https://github.com/colinhacks/zod"),
            Some("github.com/colinhacks/zod".into())
        );
    }

    #[test]
    fn test_read_sources_corrupt_json_creates_backup() {
        let _env_guard = ENV_LOCK.lock().unwrap();
        let tmp = std::env::temp_dir().join("opensrc_test_corrupt");
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(&tmp).unwrap();

        let sources_path = tmp.join(SOURCES_FILE);
        let backup_path = tmp.join("sources.json.bak");
        fs::write(&sources_path, "NOT VALID JSON {{{").unwrap();

        std::env::set_var("OPENSRC_HOME", tmp.to_str().unwrap());
        let index = read_sources().unwrap();
        std::env::remove_var("OPENSRC_HOME");

        assert!(index.packages.is_none());
        assert!(index.repos.is_none());
        assert!(backup_path.exists(), "backup file should be created");
        let bak_content = fs::read_to_string(&backup_path).unwrap();
        assert_eq!(bak_content, "NOT VALID JSON {{{");

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn test_read_sources_valid_json() {
        let _env_guard = ENV_LOCK.lock().unwrap();
        let tmp = std::env::temp_dir().join("opensrc_test_valid");
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(&tmp).unwrap();

        let sources_path = tmp.join(SOURCES_FILE);
        fs::write(
            &sources_path,
            r#"{"updatedAt":"2024-01-01T00:00:00Z","packages":[{"name":"zod","version":"3.22.0","registry":"npm","path":"repos/github.com/colinhacks/zod/v3.22.0","fetchedAt":"2024-01-01T00:00:00Z"}]}"#,
        )
        .unwrap();

        std::env::set_var("OPENSRC_HOME", tmp.to_str().unwrap());
        let copy = tmp.join("repos/github.com/colinhacks/zod/v3.22.0");
        fs::create_dir_all(copy).unwrap();
        let index = read_sources().unwrap();
        let saved = get_saved_package("zod", Registry::Npm, "3.22.0").unwrap();
        std::env::remove_var("OPENSRC_HOME");

        assert!(saved.is_none(), "a record with no gitRef is not reused");
        assert!(index.packages.is_some());
        assert_eq!(index.packages.unwrap().len(), 1);

        let _ = fs::remove_dir_all(&tmp);
    }
}

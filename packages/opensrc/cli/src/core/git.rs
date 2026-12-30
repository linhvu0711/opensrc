use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use super::cache::{
    get_absolute_path, get_checkout_path, get_repo_display_name, get_repo_path,
    get_repo_relative_path, get_repos_dir,
};
use super::error::{Error, Result};
use super::registries::repo::ResolvedRepo;
use super::registries::{authenticated_clone_url, Registry, ResolvedPackage};

#[derive(Debug)]
pub struct FetchResult {
    pub package: String,
    pub version: String,
    pub path: String,
    pub success: bool,
    pub error: Option<String>,
    pub registry: Option<Registry>,
}

struct CloneResult {
    success: bool,
    error: Option<String>,
}

fn git_clone_output(args: &[&str]) -> std::io::Result<std::process::Output> {
    Command::new("git")
        .args(args)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped())
        .output()
}

fn stderr_string(output: &std::process::Output) -> String {
    String::from_utf8_lossy(&output.stderr).trim().to_string()
}

/// Set when opensrc runs inside a git hook. They point git at the repo the hook
/// belongs to, and a checkout there would change the user's files.
const HOOK_ENV: [&str; 5] = [
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_INDEX_FILE",
    "GIT_OBJECT_DIRECTORY",
    "GIT_COMMON_DIR",
];

fn git(args: &[&str]) -> Result<String> {
    let mut command = Command::new("git");
    command
        .args(args)
        .stdin(std::process::Stdio::null())
        // Nobody is there to answer, so a repo that wants a login must fail.
        .env("GIT_TERMINAL_PROMPT", "0");
    for name in HOOK_ENV {
        command.env_remove(name);
    }

    let output = command
        .output()
        .map_err(|e| Error::CloneFailed(format!("Failed to run git: {e}")))?;
    if !output.status.success() {
        return Err(Error::CloneFailed(format!(
            "git failed: {}",
            stderr_string(&output)
        )));
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

/// The first of `refs`, full names such as `refs/tags/v1.2.3`, that the repo has.
fn find_ref(url: &str, refs: &[String]) -> Result<Option<String>> {
    let mut args = vec!["ls-remote", "--", url];
    args.extend(refs.iter().map(String::as_str));
    let listed = git(&args)?;
    let existing: Vec<&str> = listed
        .lines()
        .filter_map(|line| line.split_once('\t'))
        .map(|(_, name)| name)
        .collect();
    Ok(refs
        .iter()
        .find(|name| existing.contains(&name.as_str()))
        .cloned())
}

/// The files of one ref in a temporary folder, which goes away on drop unless
/// it was moved into place.
struct Download(PathBuf);

impl Drop for Download {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Fetches the ref by its full name. `git clone --branch` takes a short name,
/// and picks a branch over a tag with the same one.
fn download(url: &str, git_ref: &str) -> Result<Download> {
    let stamp = chrono::Utc::now().timestamp_micros();
    let name = format!(".tmp-{}-{stamp}", std::process::id());
    let download = Download(get_repos_dir()?.join(name));
    let dir = download.0.to_string_lossy();

    git(&["init", "--quiet", &dir])?;
    git(&[
        "-C",
        &dir,
        "fetch",
        "--quiet",
        "--depth",
        "1",
        "--no-tags",
        "--",
        url,
        git_ref,
    ])?;
    git(&["-C", &dir, "checkout", "--quiet", "--detach", "FETCH_HEAD"])?;
    remove_git_dir(&download.0);
    Ok(download)
}

fn clone_at_ref(repo_url: &str, target: &Path, git_ref: &str) -> CloneResult {
    let target_str = target.to_string_lossy();

    let output = git_clone_output(&[
        "clone",
        "--depth",
        "1",
        "--branch",
        git_ref,
        "--single-branch",
        repo_url,
        &target_str,
    ]);

    if let Ok(o) = output {
        if o.status.success() {
            return CloneResult {
                success: true,
                error: None,
            };
        }
    }

    let _ = fs::remove_dir_all(target);

    let output = git_clone_output(&["clone", "--depth", "1", repo_url, &target_str]);

    match output {
        Ok(o) if o.status.success() => CloneResult {
            success: true,
            error: Some(format!(
                "Could not find ref \"{git_ref}\", cloned default branch instead"
            )),
        },
        Ok(o) => {
            let stderr = stderr_string(&o);
            let msg = if stderr.is_empty() {
                "Failed to clone repository".to_string()
            } else {
                format!("Failed to clone repository: {stderr}")
            };
            CloneResult {
                success: false,
                error: Some(msg),
            }
        }
        Err(e) => CloneResult {
            success: false,
            error: Some(format!("Failed to run git: {e}")),
        },
    }
}

fn remove_git_dir(repo_path: &Path) {
    let git_dir = repo_path.join(".git");
    if git_dir.exists() {
        let _ = fs::remove_dir_all(&git_dir);
    }
}

pub fn fetch_source(resolved: &ResolvedPackage) -> Result<FetchResult> {
    let display_name = get_repo_display_name(&resolved.repo_url).ok_or_else(|| {
        Error::Other(format!(
            "Could not parse repository URL: {}",
            resolved.repo_url
        ))
    })?;
    let url = authenticated_clone_url(&resolved.repo_url);
    let tags = resolved.tags();
    let refs = tags.each_ref().map(|tag| format!("refs/tags/{tag}"));

    let git_ref = find_ref(&url, &refs)?.ok_or_else(|| {
        Error::RefNotFound(format!(
            "No tag for {}@{} in {display_name}. Tried: {}. \
             To pick a ref yourself, give it as owner/repo@ref.",
            resolved.name,
            resolved.version,
            tags.join(", ")
        ))
    })?;
    let checkout = get_checkout_path(&display_name, &git_ref);
    let target = get_absolute_path(&checkout)?;
    if !target.exists() {
        let download = download(&url, &git_ref)?;
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::rename(&download.0, &target)?;
    }

    Ok(FetchResult {
        package: resolved.name.clone(),
        version: resolved.version.clone(),
        path: match &resolved.repo_directory {
            Some(dir) => format!("{checkout}/{dir}"),
            None => checkout,
        },
        success: true,
        error: None,
        registry: Some(resolved.registry),
    })
}

pub fn fetch_repo_source(resolved: &ResolvedRepo) -> Result<FetchResult> {
    let repo_path = get_repo_path(&resolved.display_name, &resolved.git_ref)?;

    if repo_path.exists() {
        return Ok(FetchResult {
            package: resolved.display_name.clone(),
            version: resolved.git_ref.clone(),
            path: get_repo_relative_path(&resolved.display_name, &resolved.git_ref),
            success: true,
            error: None,
            registry: None,
        });
    }

    if let Some(parent) = repo_path.parent() {
        let _ = fs::create_dir_all(parent);
    }

    let clone_url = authenticated_clone_url(&resolved.repo_url);
    let clone = clone_at_ref(&clone_url, &repo_path, &resolved.git_ref);

    if !clone.success {
        return Ok(FetchResult {
            package: resolved.display_name.clone(),
            version: resolved.git_ref.clone(),
            path: get_repo_relative_path(&resolved.display_name, &resolved.git_ref),
            success: false,
            error: clone.error,
            registry: None,
        });
    }

    remove_git_dir(&repo_path);

    Ok(FetchResult {
        package: resolved.display_name.clone(),
        version: resolved.git_ref.clone(),
        path: get_repo_relative_path(&resolved.display_name, &resolved.git_ref),
        success: true,
        error: clone.error,
        registry: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::cache::tests::ENV_LOCK;

    /// Runs `test` with an empty OPENSRC_HOME and a local repo that git serves
    /// as https://github.com/acme/mono. Each `(ref, text)` becomes a branch
    /// (`main`) or a tag, whose file `version` holds the text.
    fn with_repo(refs: &[(&str, &str)], test: impl FnOnce(PathBuf)) {
        let _env = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let root = std::env::temp_dir().join(format!("opensrc_test_git_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let repo = root.join("remote/acme/mono");
        fs::create_dir_all(&repo).unwrap();

        let run = |args: &[&str]| {
            let status = Command::new("git")
                .arg("-C")
                .arg(&repo)
                .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
                .args(args)
                .status()
                .unwrap();
            assert!(status.success(), "git {args:?}");
        };
        run(&["init", "--quiet", "--initial-branch=main"]);
        for (name, text) in refs {
            fs::write(repo.join("version"), text).unwrap();
            run(&["add", "version"]);
            run(&["commit", "--quiet", "-m", name]);
            if *name != "main" {
                run(&["tag", name]);
            }
        }

        let home = root.join("home");
        let remote = format!("url.file://{}/remote/.insteadOf", root.display());
        let env = [
            ("OPENSRC_HOME", home.to_str().unwrap()),
            ("GIT_CONFIG_COUNT", "1"),
            ("GIT_CONFIG_KEY_0", remote.as_str()),
            ("GIT_CONFIG_VALUE_0", "https://github.com/"),
        ];
        env.iter().for_each(|(k, v)| std::env::set_var(k, v));
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| test(home.clone())));
        env.iter().for_each(|(k, _)| std::env::remove_var(k));
        let _ = fs::remove_dir_all(&root);
        if let Err(panic) = result {
            std::panic::resume_unwind(panic);
        }
    }

    fn package(name: &str, version: &str) -> ResolvedPackage {
        ResolvedPackage {
            registry: Registry::Npm,
            name: name.to_string(),
            version: version.to_string(),
            repo_url: "https://github.com/acme/mono".to_string(),
            repo_directory: None,
        }
    }

    fn version_file(path: &str) -> String {
        fs::read_to_string(get_absolute_path(path).unwrap().join("version")).unwrap()
    }

    #[test]
    fn package_copy_comes_from_its_own_tag() {
        // Given: only `effect@3.22.2` is tagged; the default branch moved on
        with_repo(&[("effect@3.22.2", "3.22.2"), ("main", "4.2.3")], |_| {
            // When
            let saved = fetch_source(&package("effect", "3.22.2")).unwrap();
            // Then
            assert_eq!(version_file(&saved.path), "3.22.2");
        });
    }

    #[test]
    fn same_version_different_tags_get_own_folders() {
        // Given: `v1.0.0` belongs to `b`, and `a` has a tag of its own
        with_repo(&[("a@1.0.0", "a"), ("v1.0.0", "b")], |_| {
            // When
            let a = fetch_source(&package("a", "1.0.0")).unwrap();
            let b = fetch_source(&package("b", "1.0.0")).unwrap();
            // Then
            assert_eq!([version_file(&a.path), version_file(&b.path)], ["a", "b"]);
        });
    }

    #[test]
    fn no_matching_tag_fails_and_saves_nothing() {
        // Given: 3.22.2 is tagged, 3.22.3 is not
        with_repo(&[("effect@3.22.2", "3.22.2"), ("main", "4.2.3")], |home| {
            // When
            let error = fetch_source(&package("effect", "3.22.3")).unwrap_err();
            // Then
            assert_eq!(
                (error.to_string().as_str(), home.exists()),
                (
                    "No tag for effect@3.22.3 in github.com/acme/mono. \
                     Tried: effect@3.22.3, v3.22.3, 3.22.3. \
                     To pick a ref yourself, give it as owner/repo@ref.",
                    false
                )
            );
        });
    }
}

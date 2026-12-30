use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use super::cache::{
    self, get_checkout_path, get_opensrc_dir, get_repo_display_name, now_iso, Entry, PackageEntry,
    RepoEntry,
};
use super::error::{Error, Result};
use super::registries::repo::ResolvedRepo;
use super::registries::{authenticated_clone_url, ResolvedPackage};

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

/// The first of `refs` that the repo has. Each is a full name such as
/// `refs/tags/v1.2.3`, or a commit id, which git does not list and is taken as is.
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
        .find(|name| is_commit_id(name) || existing.contains(&name.as_str()))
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
    let download = Download(get_opensrc_dir()?.join(name));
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

fn remove_git_dir(repo_path: &Path) {
    let git_dir = repo_path.join(".git");
    if git_dir.exists() {
        let _ = fs::remove_dir_all(&git_dir);
    }
}

fn is_commit_id(name: &str) -> bool {
    name.len() == 40 && name.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Saves the files of the first of `refs` the repo has, with the record that
/// `entry` makes from that ref and its folder. `missing` is the error for none.
fn fetch_first(
    repo_url: &str,
    display_name: &str,
    refs: &[String],
    missing: String,
    entry: impl FnOnce(String, String) -> Entry,
) -> Result<Entry> {
    let url = authenticated_clone_url(repo_url);
    let git_ref = find_ref(&url, refs)?.ok_or(Error::RefNotFound(missing))?;
    let checkout = get_checkout_path(display_name, &git_ref);
    let entry = entry(git_ref.clone(), checkout);
    if !cache::save(&entry, None)? {
        let download = download(&url, &git_ref)?;
        cache::save(&entry, Some(&download.0))?;
    }
    Ok(entry)
}

pub fn fetch_source(resolved: &ResolvedPackage) -> Result<Entry> {
    let display_name = get_repo_display_name(&resolved.repo_url).ok_or_else(|| {
        Error::Other(format!(
            "Could not parse repository URL: {}",
            resolved.repo_url
        ))
    })?;
    let tags = resolved.tags();
    let refs = tags.each_ref().map(|tag| format!("refs/tags/{tag}"));
    let missing = format!(
        "No tag for {}@{} in {display_name}. Tried: {}. \
         To pick a ref yourself, give it as owner/repo@ref.",
        resolved.name,
        resolved.version,
        tags.join(", ")
    );

    fetch_first(
        &resolved.repo_url,
        &display_name,
        &refs,
        missing,
        |git_ref, checkout| {
            Entry::Package(PackageEntry {
                name: resolved.name.clone(),
                version: resolved.version.clone(),
                registry: resolved.registry,
                path: match &resolved.repo_directory {
                    Some(dir) => format!("{checkout}/{dir}"),
                    None => checkout,
                },
                git_ref: Some(git_ref),
                fetched_at: now_iso(),
            })
        },
    )
}

pub fn fetch_repo_source(resolved: &ResolvedRepo) -> Result<Entry> {
    let name = &resolved.git_ref;
    let mut refs = vec![format!("refs/heads/{name}"), format!("refs/tags/{name}")];
    let missing = format!(
        "No branch or tag \"{name}\" in {}. Tried: {}. \
         Give a ref as owner/repo@ref; a commit needs its full id.",
        resolved.display_name,
        refs.join(", ")
    );
    if is_commit_id(name) {
        refs.push(name.clone());
    }

    fetch_first(
        &resolved.repo_url,
        &resolved.display_name,
        &refs,
        missing,
        |git_ref, checkout| {
            Entry::Repo(RepoEntry {
                name: resolved.display_name.clone(),
                version: name.clone(),
                path: checkout,
                git_ref: Some(git_ref),
                fetched_at: now_iso(),
            })
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::cache::get_absolute_path;
    use crate::core::cache::tests::ENV_LOCK;
    use crate::core::registries::Registry;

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
        run(&["branch", "v1.0.0"]);

        let home = root.join("home");
        let remote = format!("url.file://{}/remote/.insteadOf", root.display());
        let env = [
            ("OPENSRC_HOME", home.to_str().unwrap()),
            ("GIT_CONFIG_COUNT", "1"),
            ("GIT_CONFIG_KEY_0", remote.as_str()),
            ("GIT_CONFIG_VALUE_0", "https://github.com/"),
        ];
        // A login would change the address that git maps to the local repo.
        let token = std::env::var_os("GITHUB_TOKEN");
        std::env::remove_var("GITHUB_TOKEN");
        env.iter().for_each(|(k, v)| std::env::set_var(k, v));
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| test(home.clone())));
        env.iter().for_each(|(k, _)| std::env::remove_var(k));
        if let Some(token) = token {
            std::env::set_var("GITHUB_TOKEN", token);
        }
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

    fn repo(git_ref: &str) -> ResolvedRepo {
        ResolvedRepo {
            git_ref: git_ref.to_string(),
            repo_url: "https://github.com/acme/mono".to_string(),
            display_name: "github.com/acme/mono".to_string(),
        }
    }

    fn version_file(saved: &Entry) -> String {
        fs::read_to_string(get_absolute_path(saved.path()).unwrap().join("version")).unwrap()
    }

    #[test]
    fn package_copy_comes_from_its_own_tag() {
        // Given: only `effect@3.22.2` is tagged; the default branch moved on
        with_repo(&[("effect@3.22.2", "3.22.2"), ("main", "4.2.3")], |_| {
            // When
            let saved = fetch_source(&package("effect", "3.22.2")).unwrap();
            // Then
            assert_eq!(version_file(&saved), "3.22.2");
        });
    }

    #[test]
    fn each_ref_gets_its_own_folder() {
        // Given: `a` has a tag of its own, `v1.0.0` belongs to `b`, `1.0.0` to
        // neither; the branch `v1.0.0` holds the files of the last commit
        let tags = [("a@1.0.0", "a"), ("v1.0.0", "b"), ("1.0.0", "plain")];
        with_repo(&tags, |_| {
            // When
            let a = fetch_source(&package("a", "1.0.0")).unwrap();
            let b = fetch_source(&package("b", "1.0.0")).unwrap();
            let branch = fetch_repo_source(&repo("v1.0.0")).unwrap();
            // Then
            assert_eq!(
                [version_file(&a), version_file(&b), version_file(&branch)],
                ["a", "b", "plain"]
            );
        });
    }

    #[test]
    fn no_matching_tag_fails_and_saves_nothing() {
        // Given: 3.22.2 is tagged, 3.22.3 is not
        with_repo(&[("effect@3.22.2", "3.22.2"), ("main", "4.2.3")], |home| {
            // When
            let error = fetch_source(&package("effect", "3.22.3")).unwrap_err();
            // Then
            assert!(matches!(&error, Error::RefNotFound(text)
                if text.contains("effect@3.22.3, v3.22.3, 3.22.3") && text.contains("owner/repo@ref")));
            assert!(!home.exists());
        });
    }

    #[test]
    fn missing_repo_ref_fails() {
        // Given: no branch or tag is named `nope`
        with_repo(&[("main", "4.2.3")], |home| {
            // When
            let error = fetch_repo_source(&repo("nope")).unwrap_err();
            // Then
            assert!(matches!(&error, Error::RefNotFound(text)
                if text.contains("refs/heads/nope, refs/tags/nope") && text.contains("owner/repo@ref")));
            assert!(!home.exists());
        });
    }

    #[test]
    fn copy_saved_by_older_opensrc_is_fetched_again() {
        // Given: opensrc 0.7.3 left other files where the copy of tag `1.0.0` goes
        with_repo(&[("1.0.0", "new")], |home| {
            let old = home.join("repos/github.com/acme/mono/1.0.0");
            fs::create_dir_all(&old).unwrap();
            fs::write(old.join("version"), "old").unwrap();
            // When
            let saved = fetch_source(&package("a", "1.0.0")).unwrap();
            // Then
            assert_eq!(version_file(&saved), "new");
        });
    }
}

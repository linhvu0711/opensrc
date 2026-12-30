use crate::core::cache::{self, Entry};
use crate::core::error::{Error, Result};
use crate::core::registries::Registry;

pub fn run(
    clean_packages_flag: bool,
    clean_repos_flag: bool,
    registry: Option<Registry>,
) -> Result<()> {
    let clean_packages = clean_packages_flag || !clean_repos_flag;
    let clean_repos = clean_repos_flag || (!clean_packages_flag && registry.is_none());

    let removed = cache::remove(|entry| match entry {
        Entry::Package(package) => {
            clean_packages && registry.is_none_or(|only| package.registry == only)
        }
        Entry::Repo(_) => clean_repos,
    })?;
    let total = removed.entries.len();
    let repos_removed = removed
        .entries
        .iter()
        .filter(|entry| matches!(entry, Entry::Repo(_)))
        .count();
    let packages_removed = total - repos_removed;

    if clean_packages {
        if let Some(reg) = registry {
            println!("✓ Removed {packages_removed} {} package(s)", reg.label());
        } else if packages_removed > 0 {
            println!("✓ Removed {packages_removed} package(s)");
        } else {
            println!("No packages to remove");
        }
    }

    if clean_repos {
        if repos_removed > 0 {
            println!("✓ Removed {repos_removed} repo(s)");
        } else {
            println!("No repos to remove");
        }
    }

    println!("\nCleaned {total} source(s)");

    if removed.errors > 0 {
        return Err(Error::Other(format!(
            "Failed to remove {} path(s) from disk",
            removed.errors
        )));
    }

    Ok(())
}

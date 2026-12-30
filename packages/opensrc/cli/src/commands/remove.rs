use crate::core::cache::{self, list_sources, Entry};
use crate::core::error::{Error, Result};
use crate::core::registries::repo::{is_repo_spec, parse_repo_spec};
use crate::core::registries::{detect_registry, Registry};

pub fn run(items: &[String]) -> Result<()> {
    let mut removed = 0u32;
    let mut not_found = 0u32;
    let mut had_errors = false;

    for item in items {
        let is_repo = is_repo_spec(item) || (item.contains('/') && !item.contains(':'));

        if is_repo {
            let display_name = match parse_repo_spec(item) {
                Some(spec) => format!("{}/{}/{}", spec.host, spec.owner, spec.repo),
                None => {
                    println!("  ✗ Could not parse repo spec: {item}");
                    had_errors = true;
                    continue;
                }
            };

            let result = cache::remove(|entry| entry.is_in_repo(&display_name))?;
            had_errors |= result.errors > 0;
            if result.entries.is_empty() {
                println!("  ⚠ {item} not found");
                not_found += 1;
            } else {
                println!("  ✓ Removed {display_name}");
                removed += 1;
            }
        } else {
            let detected = detect_registry(item);
            let clean = &detected.clean_spec;

            let (packages, _) = list_sources()?;
            let registries = [
                detected.registry,
                Registry::Npm,
                Registry::PyPI,
                Registry::Crates,
            ];
            let found = registries.into_iter().find(|registry| {
                packages
                    .iter()
                    .any(|p| p.name == *clean && p.registry == *registry)
            });
            let Some(registry) = found else {
                println!("  ⚠ {clean} not found");
                not_found += 1;
                continue;
            };

            let result = cache::remove(
                |entry| matches!(entry, Entry::Package(p) if p.name == *clean && p.registry == registry),
            )?;
            had_errors |= result.errors > 0;
            println!("  ✓ Removed {clean} ({registry})");
            if result.copies > 0 {
                println!("    → Also removed repo (no other packages use it)");
            }
            removed += 1;
        }
    }

    let nf_msg = if not_found > 0 {
        format!(", {not_found} not found")
    } else {
        String::new()
    };
    println!("\nRemoved {removed} source(s){nf_msg}");

    if had_errors {
        return Err(Error::Other("Some items could not be removed".to_string()));
    }

    Ok(())
}

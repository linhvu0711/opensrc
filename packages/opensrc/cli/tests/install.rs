#![cfg(unix)]

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Command;

/// Serves any file as a program, and a checksum list with a wrong hash for each
/// machine.
const CURL: &str = r#"#!/bin/sh
case "$2" in
  */CHECKSUMS.txt)
    for machine in linux-x64 linux-arm64 linux-musl-x64 linux-musl-arm64 darwin-x64 darwin-arm64; do
      echo "0000  opensrc-$machine"
    done > "$4" ;;
  *) echo 'echo opensrc' > "$4" ;;
esac
"#;

#[test]
fn wrong_checksum_keeps_the_installed_copy() {
    // Given: an installed copy, and a release whose file does not match its hash
    let home = std::env::temp_dir().join(format!("opensrc_test_install_{}", std::process::id()));
    let _ = fs::remove_dir_all(&home);
    let bin = home.join(".local/bin");
    let stubs = home.join("stubs");
    fs::create_dir_all(&bin).unwrap();
    fs::create_dir_all(&stubs).unwrap();
    fs::write(bin.join("opensrc"), "old").unwrap();
    fs::write(stubs.join("curl"), CURL).unwrap();
    fs::set_permissions(stubs.join("curl"), fs::Permissions::from_mode(0o755)).unwrap();
    // When
    let output = Command::new("sh")
        .arg(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../install.sh"))
        .env("HOME", &home)
        .env(
            "PATH",
            format!("{}:{}", stubs.display(), std::env::var("PATH").unwrap()),
        )
        .output()
        .unwrap();
    // Then
    let installed = fs::read_to_string(bin.join("opensrc")).unwrap();
    let left = fs::read_dir(&bin).unwrap().count();
    let _ = fs::remove_dir_all(&home);
    assert!(!output.status.success());
    let error = String::from_utf8_lossy(&output.stderr);
    assert!(error.contains("checksum does not match"), "{error}");
    assert_eq!((installed.as_str(), left), ("old", 1));
}

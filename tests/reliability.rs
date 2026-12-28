#![cfg(unix)]
use std::fs;
use std::os::unix::fs::{symlink, PermissionsExt};
use symedit::editor::{atomic_write, execute_move};

#[test]
fn preserves_modes_for_edits_and_both_sides_of_moves() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("cli.py");
    let dst = dir.path().join("lib.py");
    fs::write(&src, "def go(): pass\n").unwrap();
    fs::write(&dst, "x = 1\n").unwrap();
    fs::set_permissions(&src, fs::Permissions::from_mode(0o755)).unwrap();
    fs::set_permissions(&dst, fs::Permissions::from_mode(0o640)).unwrap();
    let mode = |path: &std::path::Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
    atomic_write(&src, "#!/usr/bin/env python3\ndef go(): return 42\n").unwrap();
    assert_eq!(mode(&src), 0o755);
    execute_move(&src, &dst, Some("go"), true, false).unwrap();
    assert_eq!(mode(&src), 0o755);
    assert_eq!(mode(&dst), 0o640);
}

#[test]
fn refuses_to_replace_symlinks_or_clobber_move_targets() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("a.py");
    let dst = dir.path().join("b.py");
    let link = dir.path().join("link.py");
    fs::write(&src, "x = 1").unwrap();
    fs::write(&dst, "x = 2").unwrap();
    symlink(&src, &link).unwrap();
    assert!(atomic_write(&link, "x = 3").is_err());
    assert!(link.is_symlink());
    assert!(execute_move(&src, &dst, None, true, false).is_err());
    assert_eq!(fs::read_to_string(src).unwrap(), "x = 1");
    assert_eq!(fs::read_to_string(dst).unwrap(), "x = 2");
}

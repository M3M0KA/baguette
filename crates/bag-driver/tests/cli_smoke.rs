use std::env;
use std::fs;
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

#[test]
fn bag_binary_version_and_help() {
    let bin = env!("CARGO_BIN_EXE_bag");

    let ver = Command::new(bin).arg("--version").output().unwrap();
    assert!(ver.status.success());
    let ver_stdout = String::from_utf8_lossy(&ver.stdout);
    assert!(ver_stdout.trim().starts_with("bag "));

    let help = Command::new(bin).arg("--help").output().unwrap();
    assert!(help.status.success());
    let help_stdout = String::from_utf8_lossy(&help.stdout);
    assert!(help_stdout.contains("Usage: bag <command>"));
    assert!(help_stdout.contains("build"));
    assert!(help_stdout.contains("run"));
    assert!(help_stdout.contains("check"));
    assert!(help_stdout.contains("explain"));
    assert!(help_stdout.contains("test"));
}

#[test]
fn bag_check_strict_fails_on_style_mismatch() {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = env::temp_dir().join(format!("bag-cli-smoke-{nanos}"));
    fs::create_dir_all(dir.join("src")).unwrap();
    fs::write(
        dir.join("bag.toml"),
        "[package]\nname = \"mismatch\"\nstyle = \"braces\"\n",
    )
    .unwrap();
    fs::write(dir.join("src/main.bag"), "def main():\n    pass\n").unwrap();

    let bin = env!("CARGO_BIN_EXE_bag");

    let non_strict = Command::new(bin).arg("check").arg(&dir).output().unwrap();
    assert!(non_strict.status.success());
    assert!(String::from_utf8_lossy(&non_strict.stderr).contains("L0004"));

    let strict = Command::new(bin)
        .arg("check")
        .arg(&dir)
        .arg("--strict")
        .output()
        .unwrap();
    assert!(!strict.status.success());
    assert!(String::from_utf8_lossy(&strict.stderr).contains("L0004"));

    let _ = fs::remove_dir_all(&dir);
}

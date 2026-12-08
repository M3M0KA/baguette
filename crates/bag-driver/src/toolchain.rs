//! Toolchain discovery and probing helpers (Cranelift backend & `llvm-profdata`).

use std::env;
use std::ffi::OsStr;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{SystemTime, UNIX_EPOCH};

use bag_codegen_llvm::{discover_llvm_tools, NativeToolPaths};

/// Result of probing whether the active `rustc` supports `-Z codegen-backend=cranelift`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CraneliftStatus {
    Supported,
    Unsupported { reason: String },
}

/// Extracts a `key: value` field from `rustc -vV` output.
pub fn parse_rustc_vv_field<'a>(rustc_vv: &'a str, key: &str) -> Option<&'a str> {
    let prefix = format!("{key}:");
    for line in rustc_vv.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix(&prefix) {
            return Some(rest.trim());
        }
    }
    None
}

/// Returns `true` when `rustc -vV` describes a nightly or dev compiler accepting `-Z` options.
pub fn is_nightly_rustc_vv(rustc_vv: &str) -> bool {
    parse_rustc_vv_field(rustc_vv, "release")
        .is_some_and(|rel| rel.contains("nightly") || rel.contains("-dev"))
}

/// Probes whether the active `rustc` toolchain supports `-Z codegen-backend=cranelift`.
pub fn detect_cranelift_support() -> CraneliftStatus {
    let vv_out = match Command::new("rustc").arg("-vV").output() {
        Ok(out) => out,
        Err(err) => {
            return CraneliftStatus::Unsupported {
                reason: format!("failed to execute `rustc -vV`: {err}"),
            };
        }
    };
    if !vv_out.status.success() {
        return CraneliftStatus::Unsupported {
            reason: format!("`rustc -vV` exited with status {}", vv_out.status),
        };
    }

    let vv_text = String::from_utf8_lossy(&vv_out.stdout);
    let release = parse_rustc_vv_field(&vv_text, "release").unwrap_or("unknown");
    if !is_nightly_rustc_vv(&vv_text) {
        return CraneliftStatus::Unsupported {
            reason: format!(
                "active rustc `{release}` is not a nightly toolchain (Cranelift requires nightly + `rustc-codegen-cranelift-preview`)"
            ),
        };
    }

    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let probe_rmeta = env::temp_dir().join(format!("bag-cranelift-probe-{nanos}.rmeta"));

    let mut child = match Command::new("rustc")
        .arg("-")
        .arg("-Z")
        .arg("codegen-backend=cranelift")
        .arg("--crate-type")
        .arg("rlib")
        .arg("--emit=metadata")
        .arg("-o")
        .arg(&probe_rmeta)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
    {
        Ok(c) => c,
        Err(err) => {
            return CraneliftStatus::Unsupported {
                reason: format!("failed to probe `rustc -Z codegen-backend=cranelift`: {err}"),
            };
        }
    };

    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(b"pub fn _bag_cranelift_probe() {}\n");
    }

    let result = match child.wait_with_output() {
        Ok(out) if out.status.success() => CraneliftStatus::Supported,
        Ok(out) => {
            let stderr = String::from_utf8_lossy(&out.stderr);
            let first_line = stderr.lines().next().unwrap_or("").trim();
            let reason = if first_line.is_empty() {
                format!(
                    "`rustc -Z codegen-backend=cranelift` failed with status {}",
                    out.status
                )
            } else {
                first_line.to_owned()
            };
            CraneliftStatus::Unsupported { reason }
        }
        Err(err) => CraneliftStatus::Unsupported {
            reason: format!("failed waiting on cranelift probe: {err}"),
        },
    };

    let _ = fs::remove_file(&probe_rmeta);
    result
}

/// Discovers `llvm-profdata` on `PATH`, inside `$(rustc --print sysroot)/lib/rustlib/<host>/bin/`,
/// or alongside discovered native LLVM tools (`clang`/`opt`/`llc`).
pub fn discover_llvm_profdata() -> Option<PathBuf> {
    let path_env = env::var_os("PATH");
    let sysroot = rustc_sysroot();
    let host = rustc_host_triple();
    let llvm_tools = discover_llvm_tools();
    discover_llvm_profdata_with(
        path_env.as_deref(),
        sysroot.as_deref(),
        host.as_deref(),
        &llvm_tools,
    )
}

/// Deterministic, side-effect-free `llvm-profdata` discovery helper for testing and runtime use.
pub fn discover_llvm_profdata_with(
    path_env: Option<&OsStr>,
    sysroot: Option<&Path>,
    host_triple: Option<&str>,
    llvm_tools: &NativeToolPaths,
) -> Option<PathBuf> {
    let candidates: &[&str] = if cfg!(windows) {
        &["llvm-profdata.exe", "llvm-profdata"]
    } else {
        &["llvm-profdata"]
    };

    if let Some(paths) = path_env {
        for dir in env::split_paths(paths) {
            if let Some(found) = find_exe_in_dir(&dir, candidates) {
                return Some(found);
            }
        }
    }

    if let (Some(root), Some(triple)) = (sysroot, host_triple) {
        let rustlib_bin = root.join("lib").join("rustlib").join(triple).join("bin");
        if let Some(found) = find_exe_in_dir(&rustlib_bin, candidates) {
            return Some(found);
        }
    }

    for tool_path in [&llvm_tools.clang, &llvm_tools.opt, &llvm_tools.llc]
        .into_iter()
        .flatten()
    {
        if let Some(dir) = tool_path.parent() {
            if let Some(found) = find_exe_in_dir(dir, candidates) {
                return Some(found);
            }
        }
    }

    None
}

fn find_exe_in_dir(dir: &Path, names: &[&str]) -> Option<PathBuf> {
    for name in names {
        let candidate = dir.join(name);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

/// Queries `rustc --print sysroot`.
pub fn rustc_sysroot() -> Option<PathBuf> {
    let out = Command::new("rustc")
        .args(["--print", "sysroot"])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    if text.is_empty() {
        None
    } else {
        Some(PathBuf::from(text))
    }
}

/// Queries `rustc -vV` for the active host triple.
pub fn rustc_host_triple() -> Option<String> {
    let out = Command::new("rustc").arg("-vV").output().ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout);
    parse_rustc_vv_field(&text, "host").map(str::to_owned)
}

/// Collects all `.profraw` files under `dir` recursively.
pub fn collect_profraw_files(dir: &Path) -> Result<Vec<PathBuf>, String> {
    if !dir.is_dir() {
        return Err(format!(
            "PGO profile directory does not exist: `{}`",
            dir.display()
        ));
    }
    let mut found = Vec::new();
    walk_profraw_dir(dir, &mut found)?;
    found.sort();
    Ok(found)
}

fn walk_profraw_dir(dir: &Path, out: &mut Vec<PathBuf>) -> Result<(), String> {
    let entries = fs::read_dir(dir)
        .map_err(|e| format!("failed to read PGO dir `{}`: {e}", dir.display()))?;
    for entry in entries {
        let entry = entry.map_err(|e| format!("dir entry error: {e}"))?;
        let path = entry.path();
        if path.is_dir() {
            walk_profraw_dir(&path, out)?;
        } else if path.extension().and_then(|s| s.to_str()) == Some("profraw") {
            out.push(path);
        }
    }
    Ok(())
}

/// Merges `.profraw` files into `out_profdata` using `llvm-profdata merge`.
pub fn merge_profdata(
    llvm_profdata: &Path,
    profraw_files: &[PathBuf],
    out_profdata: &Path,
) -> Result<(), String> {
    if profraw_files.is_empty() {
        return Err("no `.profraw` profile files were generated".to_owned());
    }
    if let Some(parent) = out_profdata.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent).map_err(|e| {
                format!(
                    "failed to create profdata output dir `{}`: {e}",
                    parent.display()
                )
            })?;
        }
    }

    let mut cmd = Command::new(llvm_profdata);
    cmd.arg("merge").arg("-o").arg(out_profdata);
    for file in profraw_files {
        cmd.arg(file);
    }

    let out = cmd
        .output()
        .map_err(|e| format!("failed to execute `{}`: {e}", llvm_profdata.display()))?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        return Err(format!(
            "`llvm-profdata merge` exited with {}: {}",
            out.status,
            stderr.trim()
        ));
    }
    if !out_profdata.is_file() {
        return Err(format!(
            "`llvm-profdata merge` succeeded but `{}` was not created",
            out_profdata.display()
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_rustc_vv_and_detects_nightly() {
        let stable_vv = "\
rustc 1.98.1 (48a229cea 2026-09-01)
binary: rustc
host: x86_64-pc-windows-msvc
release: 1.98.1
";
        assert_eq!(
            parse_rustc_vv_field(stable_vv, "host"),
            Some("x86_64-pc-windows-msvc")
        );
        assert!(!is_nightly_rustc_vv(stable_vv));

        let nightly_vv = "\
rustc 1.99.0-nightly (abc123 2026-09-01)
host: x86_64-unknown-linux-gnu
release: 1.99.0-nightly
";
        assert!(is_nightly_rustc_vv(nightly_vv));
        assert_eq!(
            parse_rustc_vv_field(nightly_vv, "host"),
            Some("x86_64-unknown-linux-gnu")
        );
    }

    #[test]
    fn cranelift_probe_falls_back_cleanly_on_stable() {
        let status = detect_cranelift_support();
        let vv = Command::new("rustc").arg("-vV").output().unwrap();
        let vv_text = String::from_utf8_lossy(&vv.stdout);
        if !is_nightly_rustc_vv(&vv_text) {
            match status {
                CraneliftStatus::Unsupported { reason } => {
                    assert!(reason.contains("nightly"));
                }
                CraneliftStatus::Supported => panic!("stable rustc should not support cranelift"),
            }
        }
    }

    #[test]
    fn discover_llvm_profdata_finds_in_path_and_sysroot() {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = env::temp_dir().join(format!("bag-profdata-disc-{nanos}"));
        let path_dir = root.join("path-bin");
        let sysroot = root.join("sysroot");
        let triple = "x86_64-pc-windows-msvc";
        let rustlib_bin = sysroot.join("lib").join("rustlib").join(triple).join("bin");
        fs::create_dir_all(&path_dir).unwrap();
        fs::create_dir_all(&rustlib_bin).unwrap();

        let exe_name = if cfg!(windows) {
            "llvm-profdata.exe"
        } else {
            "llvm-profdata"
        };

        // Empty -> None
        let empty_tools = NativeToolPaths::default();
        assert_eq!(
            discover_llvm_profdata_with(None, Some(&sysroot), Some(triple), &empty_tools),
            None
        );

        // Found in sysroot/lib/rustlib/<triple>/bin/
        let sysroot_exe = rustlib_bin.join(exe_name);
        fs::write(&sysroot_exe, b"stub").unwrap();
        assert_eq!(
            discover_llvm_profdata_with(None, Some(&sysroot), Some(triple), &empty_tools),
            Some(sysroot_exe.clone())
        );

        // PATH takes precedence when present
        let path_exe = path_dir.join(exe_name);
        fs::write(&path_exe, b"stub").unwrap();
        let joined_path = env::join_paths([&path_dir]).unwrap();
        assert_eq!(
            discover_llvm_profdata_with(
                Some(joined_path.as_os_str()),
                Some(&sysroot),
                Some(triple),
                &empty_tools,
            ),
            Some(path_exe)
        );

        let _ = fs::remove_dir_all(&root);
    }
}

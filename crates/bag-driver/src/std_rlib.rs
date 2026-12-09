//! Automatic builder and FNV-1a content-addressed cache for `libbag_std-<hash>.rlib`.
//!
//! Compiles `runtime/bag-std/src/lib.rs` once per content+toolchain hash into a cached `.rlib`
//! so `bag build`, `bag run`, and `bag-spec-runner` link against `--extern bag_std=...` without
//! re-parsing thousands of lines of embedded prelude on every invocation.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::OnceLock;

use crate::cache::fnv1a_64;

static TMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Returns a deterministic default cache directory for shared `libbag_std.rlib` artifacts.
pub fn default_std_cache_dir() -> PathBuf {
    env::temp_dir().join("baguette-std-cache")
}

/// Locates `runtime/bag-std/src` containing `lib.rs`.
pub fn find_bag_std_src_dir() -> Option<PathBuf> {
    if let Ok(explicit) = env::var("BAG_STD_SRC") {
        let p = PathBuf::from(explicit);
        if p.join("lib.rs").is_file() {
            return Some(p);
        }
        if p.file_name().and_then(|s| s.to_str()) == Some("lib.rs") && p.is_file() {
            return p.parent().map(Path::to_path_buf);
        }
    }

    let manifest_candidate = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("runtime")
        .join("bag-std")
        .join("src");
    if manifest_candidate.join("lib.rs").is_file() {
        return Some(manifest_candidate);
    }

    if let Ok(exe) = env::current_exe() {
        for anc in exe.ancestors() {
            let cand = anc.join("runtime").join("bag-std").join("src");
            if cand.join("lib.rs").is_file() {
                return Some(cand);
            }
        }
    }

    if let Ok(cwd) = env::current_dir() {
        for anc in cwd.ancestors() {
            let cand = anc.join("runtime").join("bag-std").join("src");
            if cand.join("lib.rs").is_file() {
                return Some(cand);
            }
        }
    }

    None
}

fn rustc_version_fingerprint() -> &'static str {
    static VER: OnceLock<String> = OnceLock::new();
    VER.get_or_init(|| {
        Command::new("rustc")
            .arg("-V")
            .output()
            .ok()
            .filter(|o| o.status.success())
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned())
            .unwrap_or_else(|| "rustc-unknown".to_owned())
    })
}

fn collect_rs_files(dir: &Path, out: &mut Vec<PathBuf>) -> Result<(), String> {
    let entries = fs::read_dir(dir)
        .map_err(|e| format!("failed to read `{}`: {e}", dir.display()))?;
    for entry in entries {
        let entry = entry.map_err(|e| format!("dir entry error in `{}`: {e}", dir.display()))?;
        let path = entry.path();
        if path.is_dir() {
            collect_rs_files(&path, out)?;
        } else if path.extension().and_then(|s| s.to_str()) == Some("rs") {
            out.push(path);
        }
    }
    Ok(())
}

/// Computes a deterministic FNV-1a 64-bit hash over every `.rs` source file in `src_dir`,
/// the active `rustc` version, and whether release optimization is enabled.
pub fn hash_bag_std_sources(src_dir: &Path, release: bool) -> Result<u64, String> {
    let mut files = Vec::new();
    collect_rs_files(src_dir, &mut files)?;
    files.sort();

    let mut blob = Vec::new();
    blob.extend_from_slice(rustc_version_fingerprint().as_bytes());
    blob.push(0xff);
    blob.extend_from_slice(if release { b"release-cgu1" } else { b"debug" });
    blob.push(0xff);

    for file in files {
        let rel = file
            .strip_prefix(src_dir)
            .unwrap_or(&file)
            .to_string_lossy()
            .replace('\\', "/");
        blob.extend_from_slice(rel.as_bytes());
        blob.push(0xfe);
        let bytes = fs::read(&file)
            .map_err(|e| format!("failed to read `{}`: {e}", file.display()))?;
        blob.extend_from_slice(&bytes);
        blob.push(0xff);
    }

    Ok(fnv1a_64(&blob))
}

/// Ensures `libbag_std-<hash>.rlib` exists in `cache_dir`, compiling it with `rustc` on cache miss.
///
/// Safe for concurrent calls across parallel test threads via atomic temp-file rename.
pub fn ensure_bag_std_rlib(cache_dir: &Path, release: bool) -> Result<PathBuf, String> {
    let src_dir = find_bag_std_src_dir().ok_or_else(|| {
        "could not locate `runtime/bag-std/src/lib.rs` (set `BAG_STD_SRC` if running outside workspace)"
            .to_owned()
    })?;
    let hash = hash_bag_std_sources(&src_dir, release)?;
    let target = cache_dir.join(format!("libbag_std-{hash:016x}.rlib"));
    if target.is_file() {
        return Ok(target);
    }

    fs::create_dir_all(cache_dir).map_err(|e| {
        format!(
            "failed to create bag-std cache dir `{}`: {e}",
            cache_dir.display()
        )
    })?;

    let seq = TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    let tmp = cache_dir.join(format!("libbag_std-{hash:016x}-{pid}-{seq}.rlib.tmp"));

    let mut cmd = Command::new("rustc");
    cmd.arg("--crate-name")
        .arg("bag_std")
        .arg("--crate-type")
        .arg("rlib")
        .arg("--edition")
        .arg("2021")
        .arg("-C")
        .arg(if release {
            "opt-level=3"
        } else {
            "opt-level=0"
        });
    if release {
        cmd.arg("-C").arg("codegen-units=1");
    }
    cmd.arg(src_dir.join("lib.rs")).arg("-o").arg(&tmp);

    let out = cmd
        .output()
        .map_err(|e| format!("failed to invoke `rustc` to build `bag_std`: {e}"))?;
    if !out.status.success() {
        let _ = fs::remove_file(&tmp);
        let stderr = String::from_utf8_lossy(&out.stderr);
        return Err(format!(
            "failed to compile `bag_std` rlib ({}):\n{}",
            out.status,
            stderr.trim()
        ));
    }

    if let Err(err) = fs::rename(&tmp, &target) {
        if target.is_file() {
            let _ = fs::remove_file(&tmp);
        } else {
            let _ = fs::remove_file(&tmp);
            return Err(format!(
                "failed to install cached `bag_std` rlib at `{}`: {err}",
                target.display()
            ));
        }
    }

    Ok(target)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn builds_and_caches_bag_std_rlib() {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let cache_dir = env::temp_dir().join(format!("bag-std-rlib-test-{nanos}"));
        let rlib1 = ensure_bag_std_rlib(&cache_dir, false).expect("first rlib build");
        assert!(rlib1.is_file());
        let rlib2 = ensure_bag_std_rlib(&cache_dir, false).expect("cached rlib hit");
        assert_eq!(rlib1, rlib2);
        let _ = fs::remove_dir_all(&cache_dir);
    }
}

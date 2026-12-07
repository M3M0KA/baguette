//! Content-hash incremental build cache using FNV-1a 64-bit hashing.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

const FNV1A_OFFSET_BASIS: u64 = 0xcbf2_9ce4_8422_2325;
const FNV1A_PRIME: u64 = 0x0000_0100_0000_01b3;

/// Computes the 64-bit FNV-1a hash of `bytes`.
#[inline]
pub fn fnv1a_64(bytes: &[u8]) -> u64 {
    let mut hash = FNV1A_OFFSET_BASIS;
    for &b in bytes {
        hash ^= b as u64;
        hash = hash.wrapping_mul(FNV1A_PRIME);
    }
    hash
}

/// Computes a deterministic build fingerprint over emitted Rust source, `rustc` flags, and target output.
pub fn compute_build_hash(rust_source: &str, rustc_args: &[String], output_path: &Path) -> u64 {
    let mut hash = FNV1A_OFFSET_BASIS;
    let mut feed = |data: &[u8]| {
        for &b in data {
            hash ^= b as u64;
            hash = hash.wrapping_mul(FNV1A_PRIME);
        }
        hash ^= 0xff;
        hash = hash.wrapping_mul(FNV1A_PRIME);
    };

    feed(rust_source.as_bytes());
    for arg in rustc_args {
        feed(arg.as_bytes());
    }
    feed(output_path.to_string_lossy().as_bytes());
    hash
}

/// File-backed incremental build cache storing `<artifact>.baghash` stamps in a cache directory.
#[derive(Clone, Debug)]
pub struct IncrementalCache {
    dir: PathBuf,
}

impl IncrementalCache {
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self { dir: dir.into() }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    fn stamp_path(&self, artifact: &Path) -> PathBuf {
        let path_hash = fnv1a_64(artifact.to_string_lossy().as_bytes());
        let stem = artifact
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("artifact");
        self.dir.join(format!("{stem}-{path_hash:016x}.baghash"))
    }

    /// Returns `true` if `artifact` already exists on disk and matches `content_hash`.
    pub fn is_hit(&self, artifact: &Path, content_hash: u64) -> bool {
        if !artifact.is_file() {
            return false;
        }
        let stamp = self.stamp_path(artifact);
        let Ok(contents) = fs::read_to_string(stamp) else {
            return false;
        };
        let expected = format!("{content_hash:016x}");
        contents.trim() == expected
    }

    /// Persists `content_hash` for `artifact` so subsequent matching builds hit the cache.
    pub fn record(&self, artifact: &Path, content_hash: u64) -> io::Result<()> {
        fs::create_dir_all(&self.dir)?;
        let stamp = self.stamp_path(artifact);
        fs::write(stamp, format!("{content_hash:016x}\n"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::env;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_dir(label: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        env::temp_dir().join(format!("bag-driver-cache-{label}-{nanos}"))
    }

    #[test]
    fn fnv1a_known_vector_and_sensitivity() {
        assert_eq!(fnv1a_64(b""), 0xcbf2_9ce4_8422_2325);
        assert_eq!(fnv1a_64(b"foobar"), 0x8594_4171_f739_67e8);
        assert_ne!(
            compute_build_hash("fn main() {}", &["-C".into(), "opt-level=0".into()], Path::new("a.exe")),
            compute_build_hash("fn main() {}", &["-C".into(), "opt-level=3".into()], Path::new("a.exe"))
        );
    }

    #[test]
    fn incremental_cache_hit_and_miss_lifecycle() {
        let root = temp_dir("lifecycle");
        let cache = IncrementalCache::new(root.join("cache"));
        let artifact = root.join("app.exe");
        fs::create_dir_all(&root).unwrap();

        let h1 = compute_build_hash("fn main() {}", &[], &artifact);
        // Miss before artifact exists
        assert!(!cache.is_hit(&artifact, h1));

        // Miss even after artifact exists if stamp is not yet written
        fs::write(&artifact, b"bin").unwrap();
        assert!(!cache.is_hit(&artifact, h1));

        // Hit after recording
        cache.record(&artifact, h1).unwrap();
        assert!(cache.is_hit(&artifact, h1));

        // Miss if content hash changes
        let h2 = compute_build_hash("fn main() { println!(\"hi\"); }", &[], &artifact);
        assert!(!cache.is_hit(&artifact, h2));

        let _ = fs::remove_dir_all(&root);
    }
}

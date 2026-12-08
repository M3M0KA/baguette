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

/// PGO mode included in incremental build cache keys.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum PgoCacheMode {
    #[default]
    None,
    Generate {
        dir: PathBuf,
    },
    Use {
        profdata_path: PathBuf,
        profdata_hash: u64,
    },
}

/// Full configuration fingerprint for incremental build caching.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BuildCacheKey<'a> {
    pub source: &'a str,
    pub tool_args: &'a [String],
    pub output_path: &'a Path,
    pub backend: &'a str,
    pub cranelift: bool,
    pub pgo: PgoCacheMode,
    pub emit_llvm_ir: bool,
}

/// Computes the 64-bit FNV-1a hash of a file's contents on disk.
pub fn hash_file_contents(path: &Path) -> io::Result<u64> {
    let bytes = fs::read(path)?;
    Ok(fnv1a_64(&bytes))
}

/// Computes a deterministic build fingerprint over emitted source, tool flags, target output,
/// backend, Cranelift toggle, LLVM IR emission flag, and PGO mode/profdata hash.
pub fn compute_build_hash_for_key(key: &BuildCacheKey<'_>) -> u64 {
    let mut hash = FNV1A_OFFSET_BASIS;
    let mut feed = |data: &[u8]| {
        for &b in data {
            hash ^= b as u64;
            hash = hash.wrapping_mul(FNV1A_PRIME);
        }
        hash ^= 0xff;
        hash = hash.wrapping_mul(FNV1A_PRIME);
    };

    feed(key.source.as_bytes());
    for arg in key.tool_args {
        feed(arg.as_bytes());
    }
    feed(key.output_path.to_string_lossy().as_bytes());
    feed(key.backend.as_bytes());
    feed(if key.cranelift { b"cranelift=1" } else { b"cranelift=0" });
    feed(if key.emit_llvm_ir {
        b"emit_llvm_ir=1"
    } else {
        b"emit_llvm_ir=0"
    });
    match &key.pgo {
        PgoCacheMode::None => feed(b"pgo=none"),
        PgoCacheMode::Generate { dir } => {
            feed(b"pgo=generate");
            feed(dir.to_string_lossy().as_bytes());
        }
        PgoCacheMode::Use {
            profdata_path,
            profdata_hash,
        } => {
            feed(b"pgo=use");
            feed(profdata_path.to_string_lossy().as_bytes());
            feed(&profdata_hash.to_le_bytes());
        }
    }
    hash
}

/// Computes a deterministic build fingerprint over emitted Rust source, `rustc` flags, and target output.
pub fn compute_build_hash(rust_source: &str, rustc_args: &[String], output_path: &Path) -> u64 {
    compute_build_hash_for_key(&BuildCacheKey {
        source: rust_source,
        tool_args: rustc_args,
        output_path,
        backend: "rust",
        cranelift: false,
        pgo: PgoCacheMode::None,
        emit_llvm_ir: false,
    })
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
        self.is_hit_with_extra(artifact, content_hash, None)
    }

    /// Returns `true` if `artifact` (and optional `extra_artifact`) exist on disk and match `content_hash`.
    pub fn is_hit_with_extra(
        &self,
        artifact: &Path,
        content_hash: u64,
        extra_artifact: Option<&Path>,
    ) -> bool {
        if !artifact.is_file() {
            return false;
        }
        if let Some(extra) = extra_artifact {
            if !extra.is_file() {
                return false;
            }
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

    #[test]
    fn build_cache_key_differentiates_backend_cranelift_ir_and_pgo() {
        let out = Path::new("app.exe");
        let base = BuildCacheKey {
            source: "fn main() {}",
            tool_args: &[],
            output_path: out,
            backend: "rust",
            cranelift: false,
            pgo: PgoCacheMode::None,
            emit_llvm_ir: false,
        };
        let h_base = compute_build_hash_for_key(&base);

        let mut llvm_key = base.clone();
        llvm_key.backend = "llvm";
        assert_ne!(h_base, compute_build_hash_for_key(&llvm_key));

        let mut cranelift_key = base.clone();
        cranelift_key.cranelift = true;
        assert_ne!(h_base, compute_build_hash_for_key(&cranelift_key));

        let mut ir_key = base.clone();
        ir_key.emit_llvm_ir = true;
        assert_ne!(h_base, compute_build_hash_for_key(&ir_key));

        let mut pgo_gen_key = base.clone();
        pgo_gen_key.pgo = PgoCacheMode::Generate {
            dir: PathBuf::from("pgo-data"),
        };
        let h_pgo_gen = compute_build_hash_for_key(&pgo_gen_key);
        assert_ne!(h_base, h_pgo_gen);

        let mut pgo_use_1 = base.clone();
        pgo_use_1.pgo = PgoCacheMode::Use {
            profdata_path: PathBuf::from("merged.profdata"),
            profdata_hash: 111,
        };
        let h_pgo_use_1 = compute_build_hash_for_key(&pgo_use_1);
        assert_ne!(h_base, h_pgo_use_1);
        assert_ne!(h_pgo_gen, h_pgo_use_1);

        let mut pgo_use_2 = base;
        pgo_use_2.pgo = PgoCacheMode::Use {
            profdata_path: PathBuf::from("merged.profdata"),
            profdata_hash: 222,
        };
        assert_ne!(h_pgo_use_1, compute_build_hash_for_key(&pgo_use_2));
    }
}

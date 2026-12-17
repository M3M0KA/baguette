//! 3-stage LLVM Profile-Guided Optimization (`bag pgo`) workflow.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use bag_token::BlockStyle;

use crate::toolchain::{
    collect_profraw_files, discover_llvm_profdata_candidates, is_profdata_version_mismatch_error,
    merge_profdata,
};
use crate::{build_file, normalize_exe_path, BuildOptions, BuildOutput};

static PGO_TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Configuration for the turnkey 3-stage `bag pgo` workflow.
#[derive(Clone, Debug, Default)]
pub struct PgoOptions {
    pub output: Option<PathBuf>,
    pub cache_dir: Option<PathBuf>,
    pub strict: bool,
    pub style_override: Option<BlockStyle>,
    pub workload_args: Vec<String>,
    /// Optional explicit directory for `.profraw` / `merged.profdata` artifacts.
    /// Defaults to a unique temporary directory under `std::env::temp_dir()`.
    pub pgo_data_dir: Option<PathBuf>,
}

/// Output produced by [`run_pgo`].
#[derive(Clone, Debug)]
pub struct PgoOutput {
    pub instrumented_build: BuildOutput,
    pub workload_exit_code: Option<i32>,
    pub workload_stdout: String,
    pub workload_stderr: String,
    pub profraw_dir: PathBuf,
    pub profraw_files: Vec<PathBuf>,
    pub llvm_profdata_path: PathBuf,
    pub profdata_path: PathBuf,
    pub final_build: BuildOutput,
}

fn next_pgo_temp_dir(target: &Path) -> PathBuf {
    let pid = std::process::id();
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let seq = PGO_TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let stem = target
        .file_stem()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("bag_pgo");
    env::temp_dir().join(format!("bag-pgo-{stem}-{pid}-{nanos}-{seq}"))
}

struct PgoArtifactGuard {
    inst_dir: PathBuf,
    inst_cache: PathBuf,
    /// Temp-owned `profraw` dir (`None` when the user supplied `pgo_data_dir`).
    profraw_dir: Option<PathBuf>,
    temp_root: PathBuf,
}

impl Drop for PgoArtifactGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.inst_dir);
        let _ = fs::remove_dir_all(&self.inst_cache);
        // `remove_dir` only succeeds on empty directories, so any preserved `.profraw` files or
        // `merged.profdata` keep their directories alive.
        if let Some(profraw_dir) = &self.profraw_dir {
            let _ = fs::remove_dir(profraw_dir);
        }
        let _ = fs::remove_dir(&self.temp_root);
    }
}

/// Executes the full 3-stage LLVM PGO pipeline:
/// 1. Build an instrumented binary with `-C profile-generate=<dir>` into a temp directory.
/// 2. Run the instrumented binary with `opts.workload_args` to collect `.profraw` files.
/// 3. Discover `llvm-profdata` and merge `.profraw` -> `merged.profdata` (preserving `.profraw`
///    and giving actionable `rustup component add llvm-tools-preview` guidance if missing).
/// 4. Rebuild the final binary with `-C profile-use=merged.profdata` and release LTO flags.
pub fn run_pgo(target: &Path, opts: &PgoOptions) -> Result<PgoOutput, String> {
    let temp_root = next_pgo_temp_dir(target);
    let inst_dir = temp_root.join("instrumented");
    let inst_cache = temp_root.join("cache-gen");
    let profraw_dir = opts
        .pgo_data_dir
        .clone()
        .unwrap_or_else(|| temp_root.join("profraw"));

    let _guard = PgoArtifactGuard {
        inst_dir: inst_dir.clone(),
        inst_cache: inst_cache.clone(),
        profraw_dir: opts.pgo_data_dir.is_none().then(|| profraw_dir.clone()),
        temp_root: temp_root.clone(),
    };

    fs::create_dir_all(&inst_dir).map_err(|e| {
        format!(
            "failed to create PGO temp directory `{}`: {e}",
            inst_dir.display()
        )
    })?;
    fs::create_dir_all(&profraw_dir).map_err(|e| {
        format!(
            "failed to create PGO profile data directory `{}`: {e}",
            profraw_dir.display()
        )
    })?;

    let inst_bin_target = normalize_exe_path(inst_dir.join("pgo_instrumented"));
    let step1_opts = BuildOptions {
        release: true,
        strict: opts.strict,
        pgo_generate: Some(Some(profraw_dir.clone())),
        output: Some(inst_bin_target),
        cache_dir: Some(inst_cache),
        style_override: opts.style_override,
        ..BuildOptions::default()
    };

    let instrumented_build = build_file(target, &step1_opts)?;
    if !instrumented_build.ok() {
        return Err(format!(
            "PGO step 1 (instrumented build) failed:\n{}",
            instrumented_build.rendered_diagnostics
        ));
    }

    let inst_bin = instrumented_build
        .binary_path
        .clone()
        .ok_or_else(|| "PGO step 1 succeeded without producing an executable".to_owned())?;

    let workload_out = Command::new(&inst_bin)
        .args(&opts.workload_args)
        .output()
        .map_err(|e| {
            format!(
                "PGO step 2 failed to execute instrumented binary `{}`: {e}",
                inst_bin.display()
            )
        })?;

    let workload_stdout = String::from_utf8_lossy(&workload_out.stdout).into_owned();
    let workload_stderr = String::from_utf8_lossy(&workload_out.stderr).into_owned();
    if !workload_out.status.success() {
        return Err(format!(
            "PGO step 2 workload exited with status {}\nstdout:\n{}\nstderr:\n{}",
            workload_out.status, workload_stdout, workload_stderr
        ));
    }

    let profraw_files = collect_profraw_files(&profraw_dir)?;
    if profraw_files.is_empty() {
        return Err(format!(
            "PGO step 2 completed, but no `.profraw` profile files were written to `{}`",
            profraw_dir.display()
        ));
    }

    let preserved_profdata_err = |reason: String| -> String {
        format!(
            "{reason}\n\
             Install the matching toolchain component with:\n  rustup component add llvm-tools-preview\n\
             Your collected `.profraw` files have been preserved in `{}`.",
            profraw_dir.display()
        )
    };

    let candidates = discover_llvm_profdata_candidates();
    if candidates.is_empty() {
        // Explicitly preserve collected `.profraw` files when `llvm-profdata` is missing.
        return Err(preserved_profdata_err(format!(
            "missing `llvm-profdata` tool required to merge {} `.profraw` profile file(s) in `{}`.",
            profraw_files.len(),
            profraw_dir.display(),
        )));
    }

    let profdata_path = profraw_dir.join("merged.profdata");
    let mut selected_profdata = None;
    let mut mismatch_errors = Vec::new();
    for candidate in candidates {
        match merge_profdata(&candidate, &profraw_files, &profdata_path) {
            Ok(()) => {
                selected_profdata = Some(candidate);
                break;
            }
            Err(err) => {
                let _ = fs::remove_file(&profdata_path);
                if is_profdata_version_mismatch_error(&err) {
                    mismatch_errors.push(format!("  - `{}`: {err}", candidate.display()));
                } else {
                    return Err(err);
                }
            }
        }
    }

    let Some(llvm_profdata_path) = selected_profdata else {
        return Err(preserved_profdata_err(format!(
            "failed to merge {} `.profraw` profile file(s) in `{}` due to raw profile version mismatch:\n{}",
            profraw_files.len(),
            profraw_dir.display(),
            mismatch_errors.join("\n"),
        )));
    };

    let step4_opts = BuildOptions {
        release: true,
        strict: opts.strict,
        pgo_use: Some(profdata_path.clone()),
        output: opts.output.clone(),
        cache_dir: opts.cache_dir.clone(),
        style_override: opts.style_override,
        ..BuildOptions::default()
    };

    let final_build = build_file(target, &step4_opts)?;
    if !final_build.ok() {
        return Err(format!(
            "PGO step 4 (profile-use rebuild) failed:\n{}",
            final_build.rendered_diagnostics
        ));
    }

    Ok(PgoOutput {
        instrumented_build,
        workload_exit_code: workload_out.status.code(),
        workload_stdout,
        workload_stderr,
        profraw_dir,
        profraw_files,
        llvm_profdata_path,
        profdata_path,
        final_build,
    })
}

//! Optional native LLVM toolchain discovery (`opt`, `llc`, `clang`) and compilation pipeline.

use std::env;
use std::ffi::OsStr;
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::verifier::verify_llvm_ir;
use crate::{LlvmCodegenOptions, NativeToolPaths};

/// Result of compiling textual LLVM IR to a native executable via `opt` + `clang`.
#[derive(Clone, Debug)]
pub struct NativeCompileOutput {
    /// Path to the emitted native binary.
    pub output_path: PathBuf,
    /// Path to the intermediate `.ll` file written during compilation.
    pub ir_path: PathBuf,
    /// Path to the optimized `.ll` file if `opt` was invoked.
    pub optimized_ir_path: Option<PathBuf>,
    /// Toolchain paths used for the build.
    pub tools: NativeToolPaths,
}

/// Structured error returned by [`compile_ir_to_native`].
#[derive(Clone, Debug)]
pub enum NativeCompileError {
    /// The input LLVM IR failed built-in structural verification before invoking native tools.
    InvalidIr(Vec<String>),
    /// Required native LLVM tools (`clang`) were not found on `PATH` or standard install locations.
    MissingToolchain {
        found: NativeToolPaths,
        ir_hint: String,
    },
    /// Filesystem I/O failed while writing intermediate `.ll` files.
    IoError { path: PathBuf, message: String },
    /// An external LLVM tool (`opt` or `clang`) exited with a non-zero status.
    CommandFailed {
        tool: String,
        exit_code: Option<i32>,
        stderr: String,
    },
}

impl fmt::Display for NativeCompileError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            NativeCompileError::InvalidIr(errs) => {
                writeln!(
                    f,
                    "LLVM IR verification failed with {} error(s):",
                    errs.len()
                )?;
                for e in errs {
                    writeln!(f, "  - {e}")?;
                }
                Ok(())
            }
            NativeCompileError::MissingToolchain { found, ir_hint } => {
                write!(
                    f,
                    "native LLVM compiler (`clang`) not found on PATH or standard install directories \
                     (discovered: opt={:?}, llc={:?}, clang={:?}).\nTo compile the emitted `.ll` file \
                     manually once LLVM/Clang is installed, run:\n  {ir_hint}",
                    found.opt, found.llc, found.clang
                )
            }
            NativeCompileError::IoError { path, message } => {
                write!(f, "I/O error accessing `{}`: {message}", path.display())
            }
            NativeCompileError::CommandFailed {
                tool,
                exit_code,
                stderr,
            } => {
                write!(
                    f,
                    "`{tool}` failed (exit code: {:?}):\n{}",
                    exit_code,
                    stderr.trim()
                )
            }
        }
    }
}

impl std::error::Error for NativeCompileError {}

/// Discovers available native LLVM toolchain binaries (`opt`, `llc`, `clang`) on `PATH`
/// and common host installation directories.
pub fn discover_llvm_tools() -> NativeToolPaths {
    let path_env = env::var_os("PATH");
    let fallbacks = fallback_llvm_dirs();
    discover_llvm_tools_with(path_env.as_deref(), &fallbacks)
}

/// Deterministic LLVM toolchain discovery helper over explicit `PATH` and fallback directories.
pub fn discover_llvm_tools_with(
    path_env: Option<&OsStr>,
    fallback_dirs: &[PathBuf],
) -> NativeToolPaths {
    NativeToolPaths {
        opt: find_tool_in("opt", path_env, fallback_dirs),
        llc: find_tool_in("llc", path_env, fallback_dirs),
        clang: find_tool_in("clang", path_env, fallback_dirs),
    }
}

fn find_tool_in(
    base_name: &str,
    path_env: Option<&OsStr>,
    fallback_dirs: &[PathBuf],
) -> Option<PathBuf> {
    let exe_name = format!("{base_name}{}", env::consts::EXE_SUFFIX);

    if let Some(path_var) = path_env {
        for dir in env::split_paths(path_var) {
            let candidate = dir.join(&exe_name);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }

    for fallback_dir in fallback_dirs {
        let candidate = fallback_dir.join(&exe_name);
        if candidate.is_file() {
            return Some(candidate);
        }
    }

    None
}

/// Scans a Unix-style `usr/lib` root for versioned `llvm-*/bin` directories (newest version first).
pub fn collect_linux_llvm_dirs(usr_lib: &Path) -> Vec<PathBuf> {
    let mut versioned: Vec<(u32, PathBuf)> = Vec::new();
    if let Ok(entries) = fs::read_dir(usr_lib) {
        for entry in entries.flatten() {
            let path = entry.path();
            if !path.is_dir() {
                continue;
            }
            let Some(name) = path.file_name().and_then(|s| s.to_str()) else {
                continue;
            };
            if let Some(ver_str) = name.strip_prefix("llvm-") {
                let ver = ver_str.parse::<u32>().unwrap_or(0);
                let bin_dir = path.join("bin");
                if bin_dir.is_dir() {
                    versioned.push((ver, bin_dir));
                }
            }
        }
    }
    versioned.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    versioned.into_iter().map(|(_, dir)| dir).collect()
}

/// Returns standard host fallback directories for native LLVM tools (`clang`, `opt`, `llc`, `llvm-profdata`).
pub fn fallback_llvm_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    #[cfg(windows)]
    {
        dirs.push(PathBuf::from(r"C:\Program Files\LLVM\bin"));
        dirs.push(PathBuf::from(r"C:\Program Files (x86)\LLVM\bin"));
        if let Some(local_app_data) = env::var_os("LOCALAPPDATA") {
            dirs.push(
                PathBuf::from(local_app_data)
                    .join("Programs")
                    .join("LLVM")
                    .join("bin"),
            );
        }
        dirs.push(PathBuf::from(r"C:\msys64\ucrt64\bin"));
        dirs.push(PathBuf::from(r"C:\msys64\mingw64\bin"));
    }
    #[cfg(target_os = "macos")]
    {
        dirs.push(PathBuf::from("/opt/homebrew/opt/llvm/bin"));
        dirs.push(PathBuf::from("/usr/local/opt/llvm/bin"));
        dirs.push(PathBuf::from("/usr/bin"));
    }
    #[cfg(target_os = "linux")]
    {
        dirs.extend(collect_linux_llvm_dirs(Path::new("/usr/lib")));
        for fallback in [
            "/usr/lib/llvm-21/bin",
            "/usr/lib/llvm-20/bin",
            "/usr/lib/llvm-19/bin",
            "/usr/lib/llvm-18/bin",
            "/usr/local/bin",
            "/usr/bin",
        ] {
            let p = PathBuf::from(fallback);
            if !dirs.contains(&p) {
                dirs.push(p);
            }
        }
    }
    dirs
}

/// Verifies textual LLVM IR and compiles it to a native executable using `opt` (when present
/// and `opts.opt_level > 0`) + `clang`.
///
/// If native LLVM tools are not installed on the host machine, returns
/// [`NativeCompileError::MissingToolchain`] with exact manual compilation instructions.
pub fn compile_ir_to_native(
    ir: &str,
    output_path: &Path,
    opts: &LlvmCodegenOptions,
) -> Result<NativeCompileOutput, NativeCompileError> {
    verify_llvm_ir(ir).map_err(NativeCompileError::InvalidIr)?;

    let opt_level = opts.opt_level.min(3);
    let tools = discover_llvm_tools();
    let Some(clang_path) = tools.clang.clone() else {
        let out_display = output_path.display();
        let ir_hint = if opt_level > 0 {
            format!(
                "opt -O{opt_level} -S module.ll -o module.opt.ll && clang -O{opt_level} module.opt.ll -o {out_display}"
            )
        } else {
            format!("clang -O0 module.ll -o {out_display}")
        };
        return Err(NativeCompileError::MissingToolchain {
            found: tools,
            ir_hint,
        });
    };

    let ir_path = output_path.with_extension("ll");
    if let Some(parent) = ir_path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent).map_err(|e| NativeCompileError::IoError {
                path: parent.to_path_buf(),
                message: e.to_string(),
            })?;
        }
    }
    fs::write(&ir_path, ir).map_err(|e| NativeCompileError::IoError {
        path: ir_path.clone(),
        message: e.to_string(),
    })?;

    let mut clang_input = ir_path.clone();
    let mut optimized_ir_path = None;

    if opt_level > 0 {
        if let Some(opt_path) = &tools.opt {
            let opt_out = output_path.with_extension("opt.ll");
            let status = Command::new(opt_path)
                .arg(format!("-O{opt_level}"))
                .arg("-S")
                .arg(&ir_path)
                .arg("-o")
                .arg(&opt_out)
                .output()
                .map_err(|e| NativeCompileError::IoError {
                    path: opt_path.clone(),
                    message: e.to_string(),
                })?;
            if !status.status.success() {
                return Err(NativeCompileError::CommandFailed {
                    tool: opt_path.display().to_string(),
                    exit_code: status.status.code(),
                    stderr: String::from_utf8_lossy(&status.stderr).into_owned(),
                });
            }
            clang_input = opt_out.clone();
            optimized_ir_path = Some(opt_out);
        }
    }

    let mut cmd = Command::new(&clang_path);
    cmd.arg(format!("-O{opt_level}"));
    if let Some(triple) = &opts.target_triple {
        cmd.arg(format!("--target={triple}"));
    }
    cmd.arg(&clang_input).arg("-o").arg(output_path);

    let output = cmd.output().map_err(|e| NativeCompileError::IoError {
        path: clang_path.clone(),
        message: e.to_string(),
    })?;

    if !output.status.success() {
        return Err(NativeCompileError::CommandFailed {
            tool: clang_path.display().to_string(),
            exit_code: output.status.code(),
            stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
        });
    }

    Ok(NativeCompileOutput {
        output_path: output_path.to_path_buf(),
        ir_path,
        optimized_ir_path,
        tools,
    })
}

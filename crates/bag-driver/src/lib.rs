//! Baguette compiler driver library.
//!
//! Orchestrates `lex -> parse -> resolve -> typecheck -> lower -> ownership -> codegen-rust`,
//! `bag.toml` manifest loading, `L0004` style enforcement, incremental FNV-1a caching,
//! `rustc --error-format=json` invocation with `bag-diagmap` span mapping, and `bag explain`.

pub mod cache;
pub mod cargo_bridge;
pub mod cli;
pub mod fmt;
pub mod manifest;
pub mod pgo;
pub mod project;
pub mod std_rlib;
pub mod toolchain;

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use bag_bir::{pretty_print, BagiInterface, BirFn, BirModule, SmartPtrKind};
use bag_codegen_llvm::{
    discover_llvm_tools, emit_llvm_ir, verify_llvm_ir, LlvmCodegenOptions,
};
use bag_codegen_rust::CodegenOutput;
use bag_diag::{codes, Diagnostic, DiagnosticBag, LintKind};
use bag_diagmap::{map_rustc_json, SpanMapTable, SpanMapping};
use bag_ownership::OwnershipConfig;
use bag_span::{FileId, SourceMap, Span};
use bag_token::{BlockStyle, TokenKind};

use crate::cache::{
    compute_build_hash_for_key, hash_file_contents, BuildCacheKey, IncrementalCache, PgoCacheMode,
};
use crate::manifest::{find_manifest_upwards, load_manifest, BagManifest};

pub use bag_codegen_rust::{AsyncRuntime, CodegenConfig, CodegenOptions};
pub use fmt::{collect_bag_files, format_paths, FmtCliOptions, FmtReport};
pub use manifest::{AsyncConfig, BackendKind, DependencySpec};
pub use pgo::{run_pgo, PgoOptions, PgoOutput};
pub use std_rlib::{default_std_cache_dir, ensure_bag_std_rlib, find_bag_std_src_dir};
pub use toolchain::{
    collect_profraw_files, detect_cranelift_support, discover_llvm_profdata,
    discover_llvm_profdata_candidates, discover_llvm_profdata_with, discover_sysroot_llvm_profdata,
    is_profdata_version_mismatch_error, merge_profdata, CraneliftStatus,
};

/// Compilation options passed to the frontend + BIR + codegen pipeline.
#[derive(Clone, Debug, Default)]
pub struct CompileOptions {
    /// Promote lints (`implicit-clone`, `implicit-pointer`, `style-mismatch`, etc.) to hard errors.
    pub strict: bool,
    /// Optional project default block style (emits `L0004` `style-mismatch` if a file differs).
    pub project_style: Option<BlockStyle>,
    /// Codegen configuration.
    pub codegen: CodegenConfig,
}

/// Full result of compiling a single in-memory `.bag` source unit through the frontend + codegen.
#[derive(Clone, Debug)]
pub struct CompileResult {
    pub sources: SourceMap,
    pub style: BlockStyle,
    pub bir: BirModule,
    pub interface: BagiInterface,
    pub codegen: CodegenOutput,
    pub span_table: SpanMapTable,
    pub diagnostics: DiagnosticBag,
}

impl CompileResult {
    /// Returns `true` if no error diagnostics were emitted.
    pub fn ok(&self) -> bool {
        !self.diagnostics.has_errors()
    }
}

/// Options for file/project builds (`bag build` / `bag run`).
#[derive(Clone, Debug, Default)]
pub struct BuildOptions {
    pub release: bool,
    pub strict: bool,
    pub emit_rust: bool,
    pub emit_bir: bool,
    pub emit_bagi: bool,
    pub emit_llvm_ir: bool,
    pub backend: Option<BackendKind>,
    pub cranelift: bool,
    /// `None` = disabled, `Some(None)` = default dir, `Some(Some(dir))` = explicit dir.
    pub pgo_generate: Option<Option<PathBuf>>,
    pub pgo_use: Option<PathBuf>,
    pub output: Option<PathBuf>,
    pub cache_dir: Option<PathBuf>,
    pub style_override: Option<BlockStyle>,
    pub codegen: CodegenConfig,
    pub externs: Vec<(String, PathBuf)>,
}

/// Result of building a `.bag` file or project on disk.
#[derive(Clone, Debug)]
pub struct BuildOutput {
    pub compile: CompileResult,
    pub entry_path: PathBuf,
    pub binary_path: Option<PathBuf>,
    pub rust_path: Option<PathBuf>,
    pub bir_path: Option<PathBuf>,
    pub bagi_path: Option<PathBuf>,
    pub llvm_ir_path: Option<PathBuf>,
    pub backend: BackendKind,
    pub cache_hit: bool,
    pub rustc_args: Vec<String>,
    pub rendered_diagnostics: String,
}

impl BuildOutput {
    /// Returns `true` if compilation and backend linking succeeded without errors.
    pub fn ok(&self) -> bool {
        self.compile.ok()
    }
}

/// Result of building and executing a Baguette binary (`bag run`).
#[derive(Clone, Debug)]
pub struct RunOutput {
    pub build: BuildOutput,
    pub exit_code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
}

/// Summary of running `bag test`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TestRunReport {
    pub passed: usize,
    pub failed: Vec<(PathBuf, String)>,
}

impl TestRunReport {
    pub fn total(&self) -> usize {
        self.passed + self.failed.len()
    }

    pub fn is_ok(&self) -> bool {
        self.failed.is_empty()
    }
}

/// Compiles a single `.bag` source file through the full compiler pipeline.
pub fn compile_source(name: &str, source: &str, opts: &CompileOptions) -> CompileResult {
    let mut sources = SourceMap::new();
    let file_id = sources.add_file(name, source);
    let mut diagnostics = DiagnosticBag::with_strict(opts.strict);

    let lex_out = bag_lexer::lex(file_id, source, &mut diagnostics);
    check_project_style(file_id, &lex_out, opts.project_style, &mut diagnostics);

    let parse_out = bag_parser::parse(file_id, source, &lex_out.tokens, &mut diagnostics);
    let module_name = module_name_from_path_str(name);

    compile_from_parsed(sources, file_id, module_name, lex_out, parse_out, diagnostics, opts)
}

pub(crate) fn compile_from_parsed(
    sources: SourceMap,
    file_id: FileId,
    module_name: String,
    lex_out: bag_lexer::LexOutput,
    parse_out: bag_parser::ParseOutput,
    mut diagnostics: DiagnosticBag,
    opts: &CompileOptions,
) -> CompileResult {
    let resolved = bag_resolve::resolve(&parse_out.arena, &parse_out.module, &mut diagnostics);
    let typed = bag_types::typecheck(
        &parse_out.arena,
        &parse_out.module,
        &resolved,
        &mut diagnostics,
    );

    if diagnostics.has_errors() {
        let bir = BirModule::new(module_name, file_id);
        let interface = BagiInterface::from_module(&bir);
        return CompileResult {
            sources,
            style: lex_out.style,
            bir,
            interface,
            codegen: CodegenOutput::default(),
            span_table: SpanMapTable::default(),
            diagnostics,
        };
    }

    let mut bir = bag_lower::lower(
        &module_name,
        &parse_out.arena,
        &parse_out.module,
        &resolved,
        &typed,
        &mut diagnostics,
    );

    bag_ownership::analyze(
        &mut bir,
        &OwnershipConfig {
            strict: opts.strict,
        },
        &mut diagnostics,
    );

    let interface = BagiInterface::from_module(&bir);

    if diagnostics.has_errors() {
        return CompileResult {
            sources,
            style: lex_out.style,
            bir,
            interface,
            codegen: CodegenOutput::default(),
            span_table: SpanMapTable::default(),
            diagnostics,
        };
    }

    let codegen = bag_codegen_rust::emit_rust(&bir, &opts.codegen, &mut diagnostics);
    let mappings = codegen
        .span_map
        .iter()
        .map(|g| SpanMapping {
            rs_line: g.rs_line,
            rs_col: g.rs_col,
            bag_span: g.bag_span,
        })
        .collect();
    let span_table = SpanMapTable::new(mappings);

    CompileResult {
        sources,
        style: lex_out.style,
        bir,
        interface,
        codegen,
        span_table,
        diagnostics,
    }
}

fn check_project_style(
    file_id: FileId,
    lex_out: &bag_lexer::LexOutput,
    project_style: Option<BlockStyle>,
    diagnostics: &mut DiagnosticBag,
) {
    let Some(expected) = project_style else {
        return;
    };
    if lex_out.style == expected {
        return;
    }

    let span = lex_out
        .tokens
        .iter()
        .find(|t| matches!(t.kind, TokenKind::StylePragma(_)))
        .or_else(|| lex_out.tokens.iter().find(|t| !t.is_eof()))
        .map(|t| t.span)
        .unwrap_or_else(|| Span::point(file_id, 0));

    diagnostics.emit(
        Diagnostic::lint(
            LintKind::StyleMismatch,
            format!(
                "file uses `{}` block style, but project specifies `{}`",
                lex_out.style, expected
            ),
        )
        .with_primary_label(span, format!("expected `{expected}` block style here"))
        .with_help(format!(
            "convert this file to `{expected}` style or set `style = \"{}\"` in `bag.toml`",
            lex_out.style
        )),
    );
}

fn module_name_from_path_str(name: &str) -> String {
    let base = name.rsplit(['/', '\\']).next().unwrap_or(name);
    base.strip_suffix(".bag").unwrap_or(base).to_owned()
}

/// Computes `rustc` flags for debug or release builds.
pub fn rustc_flags_for(release: bool, manifest: Option<&BagManifest>) -> Vec<String> {
    let mut args = vec!["--edition".to_owned(), "2021".to_owned()];
    if release {
        let profile = manifest
            .map(|m| m.profile.release.clone())
            .unwrap_or_default();
        args.extend(profile.rustc_args());
    } else {
        args.push("-C".to_owned());
        args.push("opt-level=0".to_owned());
    }
    args
}

/// Normalizes an executable path for the host platform (adding `.exe` on Windows if absent).
pub fn normalize_exe_path(path: PathBuf) -> PathBuf {
    let exe_ext = std::env::consts::EXE_EXTENSION;
    if !exe_ext.is_empty() && path.extension().is_none() {
        path.with_extension(exe_ext)
    } else {
        path
    }
}

/// Compiles generated Rust source with `rustc --error-format=json`, using the FNV-1a incremental
/// cache to skip redundant builds when the Rust source, flags, and output artifact match.
///
/// Returns `Ok(true)` on cache hit and `Ok(false)` when `rustc` ran and succeeded (or failed with
/// diagnostics recorded into `diags`).
pub fn compile_rust_with_rustc(
    rust_source: &str,
    output_exe: &Path,
    rustc_args: &[String],
    span_table: &SpanMapTable,
    diags: &mut DiagnosticBag,
    cache_dir: Option<&Path>,
    externs: &[(String, PathBuf)],
) -> Result<bool, String> {
    let exe_path = normalize_exe_path(output_exe.to_path_buf());
    let key = BuildCacheKey {
        source: rust_source,
        tool_args: rustc_args,
        output_path: &exe_path,
        backend: "rust",
        cranelift: false,
        pgo: PgoCacheMode::None,
        emit_llvm_ir: false,
    };
    compile_rust_with_cache_key(
        &key,
        &exe_path,
        None,
        span_table,
        diags,
        cache_dir,
        externs,
    )
}

fn compile_rust_with_cache_key(
    cache_key: &BuildCacheKey<'_>,
    output_path: &Path,
    extra_artifact: Option<&Path>,
    span_table: &SpanMapTable,
    diags: &mut DiagnosticBag,
    cache_dir: Option<&Path>,
    externs: &[(String, PathBuf)],
) -> Result<bool, String> {
    if let Some(parent) = output_path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("failed to create output dir `{}`: {e}", parent.display()))?;
        }
    }

    let resolved_cache_dir = cache_dir.map(Path::to_path_buf).unwrap_or_else(|| {
        output_path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."))
            .join(".bag-cache")
    });
    let cache = IncrementalCache::new(&resolved_cache_dir);
    let mut build_hash = compute_build_hash_for_key(cache_key);
    for (crate_name, rlib_path) in externs {
        let tag = format!("{crate_name}={}", rlib_path.display());
        build_hash ^= crate::cache::fnv1a_64(tag.as_bytes());
        build_hash = build_hash.wrapping_mul(0x0000_0100_0000_01b3);
    }

    if cache.is_hit_with_extra(output_path, build_hash, extra_artifact) {
        return Ok(true);
    }

    fs::create_dir_all(&resolved_cache_dir).map_err(|e| {
        format!(
            "failed to create cache dir `{}`: {e}",
            resolved_cache_dir.display()
        )
    })?;

    let stem = output_path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("bag_out");
    let temp_rs = resolved_cache_dir.join(format!("{stem}-{build_hash:016x}.rs"));
    fs::write(&temp_rs, cache_key.source)
        .map_err(|e| format!("failed to write Rust source `{}`: {e}", temp_rs.display()))?;

    let mut cmd = Command::new("rustc");
    cmd.arg("--error-format=json")
        .arg(&temp_rs)
        .arg("-o")
        .arg(output_path)
        .args(cache_key.tool_args);

    for (crate_name, rlib_path) in externs {
        cmd.arg("--extern")
            .arg(format!("{crate_name}={}", rlib_path.display()));
    }

    let output = cmd
        .output()
        .map_err(|e| format!("failed to invoke `rustc`: {e}"))?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let before = diags.error_count();
        map_rustc_json(&stderr, span_table, diags);
        if diags.error_count() == before {
            let fallback = stderr.trim();
            let msg = if fallback.is_empty() {
                format!("`rustc` exited with status {}", output.status)
            } else {
                fallback.to_owned()
            };
            diags.emit(Diagnostic::error(codes::E0501, msg));
        }
        return Ok(false);
    }

    let _ = cache.record(output_path, build_hash);
    Ok(false)
}

/// Resolves a file or project directory target into `(entry_bag_path, optional_manifest, project_root)`.
pub fn resolve_target(target: &Path) -> Result<(PathBuf, Option<BagManifest>, PathBuf), String> {
    if target.is_dir() {
        let manifest_path = target.join("bag.toml");
        if manifest_path.is_file() {
            let manifest = load_manifest(&manifest_path)?;
            let entry = manifest.resolve_entry(target)?;
            return Ok((entry, Some(manifest), target.to_path_buf()));
        }
        for rel in ["src/main.bag", "main.bag"] {
            let candidate = target.join(rel);
            if candidate.is_file() {
                return Ok((candidate, None, target.to_path_buf()));
            }
        }
        return Err(format!(
            "no `bag.toml` or entry `.bag` file found in `{}`",
            target.display()
        ));
    }

    if target.is_file() {
        let parent = target
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        if let Some(manifest_path) = find_manifest_upwards(parent) {
            let manifest = load_manifest(&manifest_path)?;
            let root = manifest_path.parent().unwrap_or(parent).to_path_buf();
            return Ok((target.to_path_buf(), Some(manifest), root));
        }
        return Ok((target.to_path_buf(), None, parent.to_path_buf()));
    }

    Err(format!("path does not exist: `{}`", target.display()))
}

fn manifest_error_build_output(target: &Path, err: String, strict: bool) -> BuildOutput {
    let mut sources = SourceMap::new();
    let mut diagnostics = DiagnosticBag::with_strict(strict);
    let manifest_file = if target.is_dir() {
        target.join("bag.toml")
    } else {
        target.to_path_buf()
    };
    let name = manifest_file.to_string_lossy().replace('\\', "/");
    if let Ok(text) = fs::read_to_string(&manifest_file) {
        let fid = sources.add_file(&name, &text);
        diagnostics.emit(
            Diagnostic::error(codes::E0502, err)
                .with_primary_label(Span::point(fid, 0), "invalid project manifest"),
        );
    } else {
        diagnostics.emit(Diagnostic::error(codes::E0502, err));
    }
    let rendered = diagnostics.render_all(&sources);
    let bir = BirModule::new("manifest_error", FileId::DUMMY);
    let interface = BagiInterface::from_module(&bir);
    BuildOutput {
        compile: CompileResult {
            sources,
            style: BlockStyle::Indent,
            bir,
            interface,
            codegen: CodegenOutput::default(),
            span_table: SpanMapTable::default(),
            diagnostics,
        },
        entry_path: target.to_path_buf(),
        binary_path: None,
        rust_path: None,
        bir_path: None,
        bagi_path: None,
        llvm_ir_path: None,
        backend: BackendKind::Rust,
        cache_hit: false,
        rustc_args: Vec::new(),
        rendered_diagnostics: rendered,
    }
}

/// Checks a `.bag` file or project directory without building a native binary.
pub fn check_file(target: &Path, opts: &CompileOptions) -> Result<CompileResult, String> {
    check_file_with_backend(target, opts, None)
}

/// Checks a `.bag` file or project directory, optionally running LLVM IR emission & verification.
pub fn check_file_with_backend(
    target: &Path,
    opts: &CompileOptions,
    backend: Option<BackendKind>,
) -> Result<CompileResult, String> {
    let (entry, manifest, root) = resolve_target(target)?;
    let source = fs::read_to_string(&entry)
        .map_err(|e| format!("failed to read `{}`: {e}", entry.display()))?;
    let mut effective_opts = opts.clone();
    if effective_opts.project_style.is_none() {
        effective_opts.project_style = manifest.as_ref().and_then(|m| m.package.style);
    }
    let mut result = project::compile_project(&entry, &source, &root, &effective_opts)?;

    if result.ok() && backend == Some(BackendKind::Llvm) {
        let llvm_out = emit_llvm_ir(&result.bir, &LlvmCodegenOptions::default());
        result.diagnostics.extend(llvm_out.diagnostics);
        if !result.diagnostics.has_errors() {
            if let Err(errs) = verify_llvm_ir(&llvm_out.ir) {
                result.diagnostics.emit(Diagnostic::error(
                    codes::E0500,
                    format!("LLVM IR verification failed: {}", errs.join("; ")),
                ));
            }
        }
    }

    Ok(result)
}

fn absolutize_path(path: &Path) -> PathBuf {
    if path.is_relative() {
        env::current_dir()
            .map(|cwd| cwd.join(path))
            .unwrap_or_else(|_| path.to_path_buf())
    } else {
        path.to_path_buf()
    }
}

fn resolve_pgo_mode(
    opts: &BuildOptions,
    manifest: Option<&BagManifest>,
    artifact_dir: &Path,
    effective_release: bool,
    diags: &mut DiagnosticBag,
) -> Result<PgoCacheMode, String> {
    if let Some(maybe_dir) = &opts.pgo_generate {
        let raw_dir = maybe_dir
            .clone()
            .unwrap_or_else(|| artifact_dir.join("pgo-data"));
        let abs_dir = absolutize_path(&raw_dir);
        fs::create_dir_all(&abs_dir).map_err(|e| {
            format!(
                "failed to create PGO profile output dir `{}`: {e}",
                abs_dir.display()
            )
        })?;
        return Ok(PgoCacheMode::Generate { dir: abs_dir });
    }

    if let Some(profdata) = &opts.pgo_use {
        if !profdata.is_file() {
            return Err(format!(
                "PGO profile data file not found: `{}`",
                profdata.display()
            ));
        }
        let abs_profdata = absolutize_path(profdata);
        let profdata_hash = hash_file_contents(&abs_profdata).map_err(|e| {
            format!(
                "failed to read PGO profile data `{}`: {e}",
                abs_profdata.display()
            )
        })?;
        return Ok(PgoCacheMode::Use {
            profdata_path: abs_profdata,
            profdata_hash,
        });
    }

    if effective_release && manifest.is_some_and(|m| m.profile.release.pgo) {
        let default_profdata = absolutize_path(&artifact_dir.join("pgo-data").join("merged.profdata"));
        if default_profdata.is_file() {
            let profdata_hash = hash_file_contents(&default_profdata).map_err(|e| {
                format!(
                    "failed to read PGO profile data `{}`: {e}",
                    default_profdata.display()
                )
            })?;
            return Ok(PgoCacheMode::Use {
                profdata_path: default_profdata,
                profdata_hash,
            });
        }
        diags.emit(Diagnostic::note(
            "`[profile.release].pgo = true` is enabled, but no merged `.profdata` was found; run `bag pgo <target>` or pass `--pgo-use=<profdata>`",
        ));
    }

    Ok(PgoCacheMode::None)
}

/// Builds a `.bag` file or project directory through the full pipeline and selected backend.
pub fn build_file(target: &Path, opts: &BuildOptions) -> Result<BuildOutput, String> {
    if opts.pgo_generate.is_some() && opts.pgo_use.is_some() {
        return Err("cannot specify both `--pgo-generate` and `--pgo-use`".to_owned());
    }

    let (entry, manifest, project_root) = match resolve_target(target) {
        Ok(resolved) => resolved,
        Err(err) if target.is_dir() && target.join("bag.toml").is_file() => {
            return Ok(manifest_error_build_output(target, err, opts.strict));
        }
        Err(err) => return Err(err),
    };

    let source = fs::read_to_string(&entry)
        .map_err(|e| format!("failed to read `{}`: {e}", entry.display()))?;

    let project_style = opts
        .style_override
        .or_else(|| manifest.as_ref().and_then(|m| m.package.style));

    let use_extern_bag_std = opts.codegen.link_extern_bag_std
        || std_rlib::find_bag_std_src_dir().is_some()
        || opts.externs.iter().any(|(n, _)| n == "bag_std");

    let mut codegen_cfg = opts.codegen;
    codegen_cfg.link_extern_bag_std = use_extern_bag_std;
    if codegen_cfg.async_runtime == AsyncRuntime::Builtin {
        if let Some(m) = &manifest {
            codegen_cfg.async_runtime = m.async_config.runtime;
        }
    }

    let compile_opts = CompileOptions {
        strict: opts.strict,
        project_style,
        codegen: codegen_cfg,
    };
    let mut compile = project::compile_project(&entry, &source, &project_root, &compile_opts)?;

    let effective_release = opts.release || opts.pgo_generate.is_some() || opts.pgo_use.is_some();
    let backend = opts.backend.unwrap_or_else(|| {
        if effective_release {
            manifest
                .as_ref()
                .and_then(|m| m.profile.release.backend)
                .unwrap_or(BackendKind::Rust)
        } else {
            BackendKind::Rust
        }
    });

    if !compile.ok() {
        let rendered = compile.diagnostics.render_all(&compile.sources);
        return Ok(BuildOutput {
            compile,
            entry_path: entry,
            binary_path: None,
            rust_path: None,
            bir_path: None,
            bagi_path: None,
            llvm_ir_path: None,
            backend,
            cache_hit: false,
            rustc_args: Vec::new(),
            rendered_diagnostics: rendered,
        });
    }

    let module_stem = compile.bir.name.clone();
    let default_name = manifest
        .as_ref()
        .map(|m| m.package.name.as_str())
        .unwrap_or(module_stem.as_str());
    let profile_dir = if effective_release { "release" } else { "debug" };
    let default_out_dir = project_root.join("target").join("bag").join(profile_dir);

    let output_is_ll = opts.output.as_ref().is_some_and(|p| {
        p.extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("ll"))
    });

    let binary_path = if output_is_ll {
        normalize_exe_path(default_out_dir.join(default_name))
    } else {
        normalize_exe_path(
            opts.output
                .clone()
                .unwrap_or_else(|| default_out_dir.join(default_name)),
        )
    };
    let artifact_dir = if output_is_ll {
        opts.output
            .as_ref()
            .and_then(|p| p.parent())
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."))
            .to_path_buf()
    } else {
        binary_path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."))
            .to_path_buf()
    };

    fs::create_dir_all(&artifact_dir)
        .map_err(|e| format!("failed to create output dir `{}`: {e}", artifact_dir.display()))?;

    let mut bir_path = None;
    if opts.emit_bir {
        let p = artifact_dir.join(format!("{module_stem}.bir"));
        fs::write(&p, pretty_print(&compile.bir))
            .map_err(|e| format!("failed to write BIR `{}`: {e}", p.display()))?;
        bir_path = Some(p);
    }

    let mut rust_path = None;
    if opts.emit_rust {
        let p = artifact_dir.join(format!("{module_stem}.rs"));
        fs::write(&p, &compile.codegen.rust_source)
            .map_err(|e| format!("failed to write Rust `{}`: {e}", p.display()))?;
        rust_path = Some(p);
    }

    let mut bagi_path = None;
    if opts.emit_bagi {
        let p = artifact_dir.join(format!("{module_stem}.bagi"));
        fs::write(&p, compile.interface.to_string())
            .map_err(|e| format!("failed to write `.bagi` `{}`: {e}", p.display()))?;
        bagi_path = Some(p);
    }

    let cache_dir = opts
        .cache_dir
        .clone()
        .unwrap_or_else(|| project_root.join("target").join("bag").join("cache"));

    let pgo_mode = resolve_pgo_mode(
        opts,
        manifest.as_ref(),
        &artifact_dir,
        effective_release,
        &mut compile.diagnostics,
    )?;

    let want_cranelift = opts.cranelift
        || (!effective_release
            && manifest
                .as_ref()
                .and_then(|m| m.profile.dev.codegen_backend.as_deref())
                == Some("cranelift"));

    let backend_out = match backend {
        BackendKind::Rust => {
            if let Some(m) = manifest.as_ref().filter(|m| cargo_bridge::should_use_cargo_bridge(Some(m))) {
                let bridged = cargo_bridge::build_with_cargo_bridge(
                    &mut compile,
                    opts,
                    m,
                    &project_root,
                    effective_release,
                    &binary_path,
                    &cache_dir,
                )?;
                BackendBuildResult {
                    binary_path: bridged.binary_path,
                    llvm_ir_path: None,
                    cache_hit: bridged.cache_hit,
                    tool_args: bridged.tool_args,
                }
            } else {
                build_with_rust_backend(
                    &mut compile,
                    opts,
                    manifest.as_ref(),
                    effective_release,
                    want_cranelift,
                    output_is_ll,
                    &binary_path,
                    &cache_dir,
                    pgo_mode,
                    use_extern_bag_std,
                )?
            }
        }
        BackendKind::Llvm => build_with_llvm_backend(
            &mut compile,
            opts,
            manifest.as_ref(),
            effective_release,
            want_cranelift,
            output_is_ll,
            &module_stem,
            &artifact_dir,
            &binary_path,
            &cache_dir,
            pgo_mode,
        )?,
    };

    let rendered_diagnostics = compile.diagnostics.render_all(&compile.sources);

    Ok(BuildOutput {
        compile,
        entry_path: entry,
        binary_path: backend_out.binary_path,
        rust_path,
        bir_path,
        bagi_path,
        llvm_ir_path: backend_out.llvm_ir_path,
        backend,
        cache_hit: backend_out.cache_hit,
        rustc_args: backend_out.tool_args,
        rendered_diagnostics,
    })
}

struct BackendBuildResult {
    binary_path: Option<PathBuf>,
    llvm_ir_path: Option<PathBuf>,
    cache_hit: bool,
    tool_args: Vec<String>,
}

#[allow(clippy::too_many_arguments)]
fn build_with_rust_backend(
    compile: &mut CompileResult,
    opts: &BuildOptions,
    manifest: Option<&BagManifest>,
    effective_release: bool,
    want_cranelift: bool,
    output_is_ll: bool,
    binary_path: &Path,
    cache_dir: &Path,
    pgo_mode: PgoCacheMode,
    use_extern_bag_std: bool,
) -> Result<BackendBuildResult, String> {
    let mut effective_externs = opts.externs.clone();
    if use_extern_bag_std && !effective_externs.iter().any(|(n, _)| n == "bag_std") {
        let rlib = std_rlib::ensure_bag_std_rlib(cache_dir, effective_release)?;
        effective_externs.push(("bag_std".to_owned(), rlib));
    }
    let mut cranelift_active = false;
    if want_cranelift {
        if effective_release {
            compile.diagnostics.emit(Diagnostic::note(
                "ignoring `--cranelift` because release/PGO optimization mode is active",
            ));
        } else {
            match detect_cranelift_support() {
                CraneliftStatus::Supported => cranelift_active = true,
                CraneliftStatus::Unsupported { reason } => {
                    compile.diagnostics.emit(
                        Diagnostic::warning(format!(
                            "Cranelift backend unavailable ({reason}); falling back to standard debug codegen (`-C opt-level=0`)"
                        ))
                        .with_help(
                            "switch to a nightly toolchain and run `rustup component add rustc-codegen-cranelift-preview` to enable Cranelift",
                        ),
                    );
                }
            }
        }
    }

    let mut rustc_args = rustc_flags_for(effective_release, manifest);
    match &pgo_mode {
        PgoCacheMode::None => {}
        PgoCacheMode::Generate { dir } => {
            rustc_args.push("-C".to_owned());
            rustc_args.push(format!("profile-generate={}", dir.display()));
        }
        PgoCacheMode::Use { profdata_path, .. } => {
            rustc_args.push("-C".to_owned());
            rustc_args.push(format!("profile-use={}", profdata_path.display()));
            rustc_args.push("-C".to_owned());
            rustc_args.push("llvm-args=-pgo-warn-missing-function".to_owned());
        }
    }
    if cranelift_active {
        rustc_args.push("-Z".to_owned());
        rustc_args.push("codegen-backend=cranelift".to_owned());
    }

    if output_is_ll {
        let ll_path = opts.output.clone().expect("checked output_is_ll");
        rustc_args.push("--emit=llvm-ir".to_owned());
        let key = BuildCacheKey {
            source: &compile.codegen.rust_source,
            tool_args: &rustc_args,
            output_path: &ll_path,
            backend: "rust",
            cranelift: cranelift_active,
            pgo: pgo_mode,
            emit_llvm_ir: true,
        };
        let cache_hit = compile_rust_with_cache_key(
            &key,
            &ll_path,
            None,
            &compile.span_table,
            &mut compile.diagnostics,
            Some(cache_dir),
            &effective_externs,
        )?;
        let final_ll = compile.ok().then_some(ll_path);
        return Ok(BackendBuildResult {
            binary_path: None,
            llvm_ir_path: final_ll,
            cache_hit,
            tool_args: rustc_args,
        });
    }

    if opts.emit_llvm_ir {
        let ll_path = binary_path.with_extension("ll");
        let ll_str = ll_path.to_string_lossy();
        let separate_ir_pass = ll_str.contains(',');
        if !separate_ir_pass {
            rustc_args.push(format!("--emit=llvm-ir={ll_str}"));
            rustc_args.push("--emit=link".to_owned());
        }
        let key = BuildCacheKey {
            source: &compile.codegen.rust_source,
            tool_args: &rustc_args,
            output_path: binary_path,
            backend: "rust",
            cranelift: cranelift_active,
            pgo: pgo_mode.clone(),
            emit_llvm_ir: true,
        };
        let cache_hit = compile_rust_with_cache_key(
            &key,
            binary_path,
            Some(&ll_path),
            &compile.span_table,
            &mut compile.diagnostics,
            Some(cache_dir),
            &effective_externs,
        )?;
        if separate_ir_pass && compile.ok() && !cache_hit {
            let mut ir_args = rustc_args.clone();
            ir_args.push("--emit=llvm-ir".to_owned());
            let ir_key = BuildCacheKey {
                source: &compile.codegen.rust_source,
                tool_args: &ir_args,
                output_path: &ll_path,
                backend: "rust",
                cranelift: cranelift_active,
                pgo: pgo_mode,
                emit_llvm_ir: true,
            };
            let _ = compile_rust_with_cache_key(
                &ir_key,
                &ll_path,
                None,
                &compile.span_table,
                &mut compile.diagnostics,
                Some(cache_dir),
                &effective_externs,
            )?;
        }
        let final_bin = compile.ok().then(|| binary_path.to_path_buf());
        let final_ll = compile.ok().then_some(ll_path);
        return Ok(BackendBuildResult {
            binary_path: final_bin,
            llvm_ir_path: final_ll,
            cache_hit,
            tool_args: rustc_args,
        });
    }

    let key = BuildCacheKey {
        source: &compile.codegen.rust_source,
        tool_args: &rustc_args,
        output_path: binary_path,
        backend: "rust",
        cranelift: cranelift_active,
        pgo: pgo_mode,
        emit_llvm_ir: false,
    };
    let cache_hit = compile_rust_with_cache_key(
        &key,
        binary_path,
        None,
        &compile.span_table,
        &mut compile.diagnostics,
        Some(cache_dir),
        &effective_externs,
    )?;
    let final_bin = compile.ok().then(|| binary_path.to_path_buf());
    Ok(BackendBuildResult {
        binary_path: final_bin,
        llvm_ir_path: None,
        cache_hit,
        tool_args: rustc_args,
    })
}

#[allow(clippy::too_many_arguments)]
fn build_with_llvm_backend(
    compile: &mut CompileResult,
    opts: &BuildOptions,
    manifest: Option<&BagManifest>,
    effective_release: bool,
    want_cranelift: bool,
    output_is_ll: bool,
    module_stem: &str,
    artifact_dir: &Path,
    binary_path: &Path,
    cache_dir: &Path,
    pgo_mode: PgoCacheMode,
) -> Result<BackendBuildResult, String> {
    if want_cranelift {
        compile.diagnostics.emit(Diagnostic::note(
            "ignoring `--cranelift` because `--backend llvm` is active",
        ));
    }

    let opt_level: u8 = if effective_release {
        manifest
            .and_then(|m| m.profile.release.opt_level.parse::<u8>().ok())
            .map(|n| n.min(3))
            .unwrap_or(3)
    } else {
        0
    };

    let llvm_out = emit_llvm_ir(
        &compile.bir,
        &LlvmCodegenOptions {
            target_triple: None,
            opt_level,
            emit_comments: !effective_release,
        },
    );
    compile.diagnostics.extend(llvm_out.diagnostics);
    if !compile.ok() {
        return Ok(BackendBuildResult {
            binary_path: None,
            llvm_ir_path: None,
            cache_hit: false,
            tool_args: Vec::new(),
        });
    }

    if let Err(errs) = verify_llvm_ir(&llvm_out.ir) {
        compile.diagnostics.emit(Diagnostic::error(
            codes::E0500,
            format!("LLVM IR verification failed: {}", errs.join("; ")),
        ));
        return Ok(BackendBuildResult {
            binary_path: None,
            llvm_ir_path: None,
            cache_hit: false,
            tool_args: Vec::new(),
        });
    }

    let ll_target_path = if output_is_ll {
        opts.output.clone().expect("checked output_is_ll")
    } else {
        artifact_dir.join(format!("{module_stem}.ll"))
    };

    if output_is_ll {
        fs::write(&ll_target_path, &llvm_out.ir).map_err(|e| {
            format!(
                "failed to write LLVM IR `{}`: {e}",
                ll_target_path.display()
            )
        })?;
        return Ok(BackendBuildResult {
            binary_path: None,
            llvm_ir_path: Some(ll_target_path),
            cache_hit: false,
            tool_args: Vec::new(),
        });
    }

    let tools = discover_llvm_tools();
    let Some(clang_path) = tools.clang.as_ref() else {
        fs::write(&ll_target_path, &llvm_out.ir).map_err(|e| {
            format!(
                "failed to write LLVM IR `{}`: {e}",
                ll_target_path.display()
            )
        })?;
        compile.diagnostics.emit(
            Diagnostic::note(format!(
                "native LLVM tools (`clang`/`llc`/`opt`) not found on PATH; emitted verified LLVM IR to `{}`",
                ll_target_path.display()
            ))
            .with_help(format!(
                "compile manually with `clang \"{}\" -o \"{}\"` or use `--backend rust`",
                ll_target_path.display(),
                binary_path.display()
            )),
        );
        return Ok(BackendBuildResult {
            binary_path: None,
            llvm_ir_path: Some(ll_target_path),
            cache_hit: false,
            tool_args: Vec::new(),
        });
    };

    let mut clang_args = vec![format!("-O{opt_level}")];
    match &pgo_mode {
        PgoCacheMode::None => {}
        PgoCacheMode::Generate { dir } => {
            clang_args.push(format!("-fprofile-generate={}", dir.display()));
        }
        PgoCacheMode::Use { profdata_path, .. } => {
            clang_args.push(format!("-fprofile-use={}", profdata_path.display()));
        }
    }

    let cache = IncrementalCache::new(cache_dir);
    let key = BuildCacheKey {
        source: &llvm_out.ir,
        tool_args: &clang_args,
        output_path: binary_path,
        backend: "llvm",
        cranelift: false,
        pgo: pgo_mode,
        emit_llvm_ir: opts.emit_llvm_ir,
    };
    let build_hash = compute_build_hash_for_key(&key);

    if opts.emit_llvm_ir {
        fs::write(&ll_target_path, &llvm_out.ir).map_err(|e| {
            format!(
                "failed to write LLVM IR `{}`: {e}",
                ll_target_path.display()
            )
        })?;
    }

    let extra_ir = opts.emit_llvm_ir.then_some(ll_target_path.as_path());
    if cache.is_hit_with_extra(binary_path, build_hash, extra_ir) {
        return Ok(BackendBuildResult {
            binary_path: Some(binary_path.to_path_buf()),
            llvm_ir_path: opts.emit_llvm_ir.then_some(ll_target_path),
            cache_hit: true,
            tool_args: clang_args,
        });
    }

    fs::create_dir_all(cache_dir).map_err(|e| {
        format!(
            "failed to create cache dir `{}`: {e}",
            cache_dir.display()
        )
    })?;
    let temp_ll = cache_dir.join(format!("{module_stem}-{build_hash:016x}.ll"));
    fs::write(&temp_ll, &llvm_out.ir)
        .map_err(|e| format!("failed to write temp LLVM IR `{}`: {e}", temp_ll.display()))?;

    let mut ll_to_compile = temp_ll.clone();
    if let Some(opt_path) = tools.opt.as_ref().filter(|_| opt_level > 0) {
        let opt_ll = cache_dir.join(format!("{module_stem}-{build_hash:016x}.opt.ll"));
        let opt_out = Command::new(opt_path)
            .arg(format!("-O{opt_level}"))
            .arg("-S")
            .arg(&temp_ll)
            .arg("-o")
            .arg(&opt_ll)
            .output()
            .map_err(|e| format!("failed to invoke `opt`: {e}"))?;
        if !opt_out.status.success() {
            compile.diagnostics.emit(Diagnostic::error(
                codes::E0500,
                format!(
                    "`opt` failed with status {}: {}",
                    opt_out.status,
                    String::from_utf8_lossy(&opt_out.stderr).trim()
                ),
            ));
            return Ok(BackendBuildResult {
                binary_path: None,
                llvm_ir_path: opts.emit_llvm_ir.then_some(ll_target_path),
                cache_hit: false,
                tool_args: clang_args,
            });
        }
        ll_to_compile = opt_ll;
    }

    let clang_out = Command::new(clang_path)
        .args(&clang_args)
        .arg(&ll_to_compile)
        .arg("-o")
        .arg(binary_path)
        .output()
        .map_err(|e| format!("failed to invoke `clang`: {e}"))?;

    if !clang_out.status.success() {
        compile.diagnostics.emit(Diagnostic::error(
            codes::E0500,
            format!(
                "`clang` failed with status {}: {}",
                clang_out.status,
                String::from_utf8_lossy(&clang_out.stderr).trim()
            ),
        ));
        return Ok(BackendBuildResult {
            binary_path: None,
            llvm_ir_path: opts.emit_llvm_ir.then_some(ll_target_path),
            cache_hit: false,
            tool_args: clang_args,
        });
    }

    let _ = cache.record(binary_path, build_hash);
    Ok(BackendBuildResult {
        binary_path: Some(binary_path.to_path_buf()),
        llvm_ir_path: opts.emit_llvm_ir.then_some(ll_target_path),
        cache_hit: false,
        tool_args: clang_args,
    })
}

/// Builds and runs a Baguette file or project, returning its exit code and captured output.
pub fn run_file(
    target: &Path,
    opts: &BuildOptions,
    program_args: &[String],
) -> Result<RunOutput, String> {
    let build = build_file(target, opts)?;
    if !build.ok() {
        return Ok(RunOutput {
            build,
            exit_code: None,
            stdout: String::new(),
            stderr: String::new(),
        });
    }

    let Some(bin) = &build.binary_path else {
        if let Some(ll) = &build.llvm_ir_path {
            return Err(format!(
                "no executable binary was produced (LLVM IR emitted to `{}`; native `clang` is required to link `--backend llvm` binaries)",
                ll.display()
            ));
        }
        return Err("build succeeded but produced no binary path".to_owned());
    };

    let output = Command::new(bin)
        .args(program_args)
        .output()
        .map_err(|e| format!("failed to execute `{}`: {e}", bin.display()))?;

    Ok(RunOutput {
        build,
        exit_code: output.status.code(),
        stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
    })
}

/// Explains the inferred signature, borrow modes, generic bounds, and ownership details of
/// `fn_name` in an in-memory `.bag` source unit.
pub fn explain_fn(
    name: &str,
    source: &str,
    fn_name: &str,
    opts: &CompileOptions,
) -> Result<String, String> {
    let result = compile_source(name, source, opts);
    if !result.ok() {
        return Err(result.diagnostics.render_all(&result.sources));
    }
    format_fn_explanation(&result.bir, fn_name)
}

/// Explains the inferred signature of `fn_name` in a `.bag` file on disk.
pub fn explain_file(path: &Path, fn_name: &str, opts: &CompileOptions) -> Result<String, String> {
    let (entry, manifest, _root) = resolve_target(path)?;
    let source = fs::read_to_string(&entry)
        .map_err(|e| format!("failed to read `{}`: {e}", entry.display()))?;
    let mut effective_opts = opts.clone();
    if effective_opts.project_style.is_none() {
        effective_opts.project_style = manifest.as_ref().and_then(|m| m.package.style);
    }
    let display_name = entry.to_string_lossy().replace('\\', "/");
    explain_fn(&display_name, &source, fn_name, &effective_opts)
}

/// Formats a human-readable explanation of `fn_name` from a [`BirModule`].
pub fn format_fn_explanation(bir: &BirModule, fn_name: &str) -> Result<String, String> {
    let func = find_bir_fn(bir, fn_name).ok_or_else(|| {
        let available: Vec<&str> = bir.functions.iter().map(|f| f.name.as_str()).collect();
        if available.is_empty() {
            format!("function `{fn_name}` not found in module `{}` (no functions)", bir.name)
        } else {
            format!(
                "function `{fn_name}` not found in module `{}` (available: {})",
                bir.name,
                available.join(", ")
            )
        }
    })?;

    let mut out = String::new();
    let vis = if func.is_pub { "pub " } else { "" };
    let async_kw = if func.is_async { "async " } else { "" };
    let generics = if func.generics.is_empty() {
        String::new()
    } else {
        format!("[{}]", bag_bir::format_generics(&func.generics))
    };
    let params: Vec<String> = func
        .params
        .iter()
        .map(|p| {
            if p.is_self {
                format!("{}self", p.borrow.as_prefix())
            } else {
                format!(
                    "{}: {}{}",
                    p.name,
                    p.borrow.as_prefix(),
                    bag_bir::format_type(&p.ty)
                )
            }
        })
        .collect();
    let raises = match &func.err_ty {
        Some(err) => format!(" raises {}", bag_bir::format_type(err)),
        None => String::new(),
    };

    out.push_str(&format!(
        "{vis}{async_kw}def {}{}({}) -> {}{raises}\n",
        func.name,
        generics,
        params.join(", "),
        bag_bir::format_type(&func.ret_ty)
    ));

    if !func.generics.is_empty() {
        out.push_str("  generics:\n");
        for g in &func.generics {
            if g.bounds.is_empty() {
                out.push_str(&format!("    {}\n", g.name));
            } else {
                let bounds: Vec<String> = g
                    .bounds
                    .iter()
                    .map(|b| b.trait_name.clone())
                    .collect();
                out.push_str(&format!("    {}: {}\n", g.name, bounds.join(" + ")));
            }
        }
    }

    if !func.params.is_empty() {
        out.push_str("  params:\n");
        for p in &func.params {
            let is_mut = func
                .local(p.local)
                .map(|l| l.is_mut)
                .unwrap_or(false);
            let mut_note = if is_mut { " (mut)" } else { "" };
            out.push_str(&format!(
                "    {}: {} [borrow: {}]{mut_note}\n",
                p.name,
                bag_bir::format_type(&p.ty),
                p.borrow
            ));
        }
    }

    out.push_str(&format!(
        "  returns: {}\n",
        bag_bir::format_type(&func.ret_ty)
    ));
    if let Some(err) = &func.err_ty {
        out.push_str(&format!("  raises: {}\n", bag_bir::format_type(err)));
    }

    let mut_locals: Vec<String> = func
        .locals
        .iter()
        .filter(|l| {
            !func.params.iter().any(|p| p.local == l.id)
                && (l.is_mut || l.ptr != SmartPtrKind::None)
        })
        .map(|l| {
            let mut tags = Vec::new();
            if l.is_mut {
                tags.push("mut".to_owned());
            }
            if l.ptr != SmartPtrKind::None {
                tags.push(format!("ptr: {}", l.ptr));
            }
            format!(
                "    {}: {} [{}]",
                l.name,
                bag_bir::format_type(&l.ty),
                tags.join(", ")
            )
        })
        .collect();
    if !mut_locals.is_empty() {
        out.push_str("  locals:\n");
        for line in mut_locals {
            out.push_str(&line);
            out.push('\n');
        }
    }

    Ok(out)
}

fn find_bir_fn<'a>(bir: &'a BirModule, fn_name: &str) -> Option<&'a BirFn> {
    if let Some(found) = bir.functions.iter().find(|f| f.name == fn_name) {
        return Some(found);
    }
    if let Some((owner, method)) = fn_name.split_once('.').or_else(|| fn_name.split_once("::")) {
        for s in &bir.structs {
            if s.name == owner {
                for &fid in &s.methods {
                    if let Some(f) = bir.function(fid) {
                        if f.name == method {
                            return Some(f);
                        }
                    }
                }
            }
        }
        for e in &bir.enums {
            if e.name == owner {
                for &fid in &e.methods {
                    if let Some(f) = bir.function(fid) {
                        if f.name == method {
                            return Some(f);
                        }
                    }
                }
            }
        }
    }
    None
}

/// Discovers and runs Baguette tests under `root` (`*_test.bag` or `tests/**/*.bag`).
pub fn discover_and_run_tests(root: &Path, opts: &BuildOptions) -> Result<TestRunReport, String> {
    let mut test_files = Vec::new();
    collect_test_files(root, false, &mut test_files)?;
    test_files.sort();

    let mut report = TestRunReport::default();
    for path in test_files {
        let mut test_opts = opts.clone();
        let stem = path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("test");
        let temp_out = env::temp_dir()
            .join("bag-test")
            .join(format!("{stem}-{}", cache::fnv1a_64(path.to_string_lossy().as_bytes())));
        test_opts.output = Some(temp_out);

        match run_file(&path, &test_opts, &[]) {
            Ok(run) if run.build.ok() && run.exit_code == Some(0) => {
                report.passed += 1;
            }
            Ok(run) if !run.build.ok() => {
                report.failed.push((path, run.build.rendered_diagnostics));
            }
            Ok(run) => {
                report.failed.push((
                    path,
                    format!(
                        "test exited with {:?}\n{}{}",
                        run.exit_code, run.stdout, run.stderr
                    ),
                ));
            }
            Err(err) => report.failed.push((path, err)),
        }
    }
    Ok(report)
}

fn collect_test_files(dir: &Path, in_tests_dir: bool, out: &mut Vec<PathBuf>) -> Result<(), String> {
    if !dir.is_dir() {
        return Err(format!("test directory does not exist: `{}`", dir.display()));
    }
    let entries = fs::read_dir(dir)
        .map_err(|e| format!("failed to read `{}`: {e}", dir.display()))?;
    for entry in entries {
        let entry = entry.map_err(|e| format!("dir entry error: {e}"))?;
        let path = entry.path();
        let name = path.file_name().and_then(|s| s.to_str()).unwrap_or("");
        if path.is_dir() {
            if matches!(name, "target" | ".git" | ".worktrees" | ".bag-cache") {
                continue;
            }
            let child_in_tests = in_tests_dir || name == "tests";
            collect_test_files(&path, child_in_tests, out)?;
        } else if path.extension().and_then(|s| s.to_str()) == Some("bag")
            && (in_tests_dir || name.ends_with("_test.bag"))
        {
            out.push(path);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use bag_bir::builder::{expr_binary, expr_local, expr_move, ModuleBuilder};
    use bag_bir::{BirBinOp, BirStmt, BirStmtKind, BirType, BorrowMode, GenericParam, TraitBound, TypeParamId};
    use bag_diag::Severity;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};

    static TEST_DIR_SEQ: AtomicU64 = AtomicU64::new(0);

    fn unique_temp_dir(label: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let seq = TEST_DIR_SEQ.fetch_add(1, Ordering::Relaxed);
        env::temp_dir().join(format!("bag-driver-test-{label}-{nanos}-{seq}"))
    }

    #[test]
    fn style_mismatch_emits_l0004_and_strict_promotes_to_error() {
        // Stub lexer returns BlockStyle::Indent; setting project_style = Braces triggers L0004.
        let normal = compile_source(
            "demo.bag",
            "def main():\n    pass\n",
            &CompileOptions {
                strict: false,
                project_style: Some(BlockStyle::Braces),
                ..CompileOptions::default()
            },
        );
        assert!(normal.ok());
        assert_eq!(normal.diagnostics.lint_count(), 1);
        assert_eq!(
            normal.diagnostics.diagnostics()[0].lint,
            Some(LintKind::StyleMismatch)
        );
        assert_eq!(
            normal.diagnostics.diagnostics()[0].code,
            Some(codes::L0004)
        );
        assert_eq!(normal.diagnostics.diagnostics()[0].severity, Severity::Lint);

        let strict = compile_source(
            "demo.bag",
            "def main():\n    pass\n",
            &CompileOptions {
                strict: true,
                project_style: Some(BlockStyle::Braces),
                ..CompileOptions::default()
            },
        );
        assert!(!strict.ok());
        assert_eq!(strict.diagnostics.error_count(), 1);
        assert_eq!(strict.diagnostics.diagnostics()[0].severity, Severity::Error);
        assert_eq!(
            strict.diagnostics.diagnostics()[0].code,
            Some(codes::L0004)
        );
    }

    #[test]
    fn rustc_compile_run_and_incremental_cache_work_end_to_end() {
        let dir = unique_temp_dir("rustc-run");
        let exe = normalize_exe_path(dir.join("hello_bin"));
        let cache_dir = dir.join("cache");
        let src = "fn main() {\n    println!(\"baguette-rustc-ok\");\n}\n";
        let flags = rustc_flags_for(false, None);
        let mut diags = DiagnosticBag::new();
        let table = SpanMapTable::default();

        // First compile -> cache miss
        let hit1 = compile_rust_with_rustc(
            src,
            &exe,
            &flags,
            &table,
            &mut diags,
            Some(&cache_dir),
            &[],
        )
        .unwrap();
        assert!(!hit1);
        assert!(!diags.has_errors());
        assert!(exe.is_file());

        // Execute compiled binary
        let out = Command::new(&exe).output().unwrap();
        assert!(out.status.success());
        assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "baguette-rustc-ok");

        // Second compile with identical source & flags -> cache hit
        let hit2 = compile_rust_with_rustc(
            src,
            &exe,
            &flags,
            &table,
            &mut diags,
            Some(&cache_dir),
            &[],
        )
        .unwrap();
        assert!(hit2);

        // Changing flags (e.g. release mode) -> cache miss
        let rel_flags = rustc_flags_for(true, None);
        assert!(rel_flags.contains(&"opt-level=3".to_owned()));
        assert!(rel_flags.contains(&"lto=fat".to_owned()));
        assert!(rel_flags.contains(&"codegen-units=1".to_owned()));
        assert!(rel_flags.contains(&"panic=abort".to_owned()));
        let hit3 = compile_rust_with_rustc(
            src,
            &exe,
            &rel_flags,
            &table,
            &mut diags,
            Some(&cache_dir),
            &[],
        )
        .unwrap();
        assert!(!hit3);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn rustc_error_json_is_mapped_to_bag_span() {
        let dir = unique_temp_dir("rustc-err");
        let exe = normalize_exe_path(dir.join("bad_bin"));
        let cache_dir = dir.join("cache");

        let mut sm = SourceMap::new();
        let bag_src = "def main():\n    x: int = \"oops\"\n";
        let fid = sm.add_file("err.bag", bag_src);
        let bad_off = bag_src.find("\"oops\"").unwrap() as u32;
        let table = SpanMapTable::new(vec![SpanMapping {
            rs_line: 2,
            rs_col: 5,
            bag_span: Span::new(fid, bad_off, bad_off + 6),
        }]);

        let rust_src = "fn main() {\n    let x: i32 = \"oops\";\n}\n";
        let flags = rustc_flags_for(false, None);
        let mut diags = DiagnosticBag::new();

        let hit = compile_rust_with_rustc(
            rust_src,
            &exe,
            &flags,
            &table,
            &mut diags,
            Some(&cache_dir),
            &[],
        )
        .unwrap();
        assert!(!hit);
        assert!(diags.has_errors());
        let rendered = diags.render_all(&sm);
        assert!(rendered.contains("err.bag:2:14"));
        assert!(rendered.contains("type mismatch"));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn build_file_emits_bir_rust_bagi_and_loads_manifest() {
        let dir = unique_temp_dir("emit");
        fs::create_dir_all(dir.join("src")).unwrap();
        fs::write(
            dir.join("bag.toml"),
            "[package]\nname = \"sample\"\nversion = \"0.1.0\"\nstyle = \"indent\"\n",
        )
        .unwrap();
        fs::write(dir.join("src/main.bag"), "def main():\n    pass\n").unwrap();

        let out_bin = dir.join("out_bin");
        let res = build_file(
            &dir,
            &BuildOptions {
                emit_bir: true,
                emit_rust: true,
                emit_bagi: true,
                output: Some(out_bin),
                ..BuildOptions::default()
            },
        )
        .unwrap();

        assert!(res.bir_path.as_ref().unwrap().is_file());
        assert!(res.rust_path.as_ref().unwrap().is_file());
        assert!(res.bagi_path.as_ref().unwrap().is_file());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn explain_formats_inferred_signature_and_borrow_modes() {
        let mut mb = ModuleBuilder::new("math", FileId(0));
        let mut f = mb.start_fn("combine", BirType::Str).set_pub(true);
        let t_id = TypeParamId(0);
        f.add_generic(GenericParam {
            id: t_id,
            name: "T".into(),
            bounds: vec![TraitBound::simple("Add")],
        });
        let t_ty = BirType::TypeParam {
            id: t_id,
            name: "T".into(),
        };
        let a = f.add_param("a", t_ty.clone(), BorrowMode::SharedRef);
        let b = f.add_param("b", t_ty.clone(), BorrowMode::MutRef);
        let mut built = f.build();
        built.ret_ty = t_ty.clone();
        built.err_ty = Some(BirType::Str);
        built.body.push(BirStmt::new(
            BirStmtKind::Return(Some(expr_binary(
                BirBinOp::Add,
                expr_move(expr_local(a, t_ty.clone())),
                expr_move(expr_local(b, t_ty.clone())),
                t_ty,
            ))),
            Span::dummy(),
        ));
        mb.push_fn(built);
        let module = mb.build();

        let explanation = format_fn_explanation(&module, "combine").unwrap();
        assert!(explanation.contains("pub def combine[T: Add](a: &T, b: &mut T) -> T raises str"));
        assert!(explanation.contains("[borrow: &]"));
        assert!(explanation.contains("[borrow: &mut]"));
        assert!(explanation.contains("raises: str"));
    }

    fn recursion_fib_spec_path() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join("tests")
            .join("spec")
            .join("m1_basics")
            .join("recursion_fib.bag")
    }

    #[test]
    fn build_rust_emit_llvm_ir_produces_real_ll_on_recursion_fib() {
        let dir = unique_temp_dir("rust-llvm-ir");
        let cache_dir = dir.join("cache");
        let out_bin = dir.join("fib_out");
        let fib_path = recursion_fib_spec_path();

        let res = build_file(
            &fib_path,
            &BuildOptions {
                emit_llvm_ir: true,
                backend: Some(BackendKind::Rust),
                output: Some(out_bin),
                cache_dir: Some(cache_dir.clone()),
                ..BuildOptions::default()
            },
        )
        .unwrap();

        assert!(res.ok(), "diagnostics: {}", res.rendered_diagnostics);
        assert_eq!(res.backend, BackendKind::Rust);
        let ll_path = res.llvm_ir_path.as_ref().expect("expected .ll path");
        assert!(ll_path.is_file(), "expected `{}` to exist", ll_path.display());
        let ll_text = fs::read_to_string(ll_path).unwrap();
        assert!(
            ll_text.contains("define "),
            "expected LLVM IR `define ` function definitions in {}",
            ll_path.display()
        );

        let exe = res.binary_path.as_ref().expect("expected binary path");
        let run = Command::new(exe).output().unwrap();
        assert!(run.status.success());
        let stdout = String::from_utf8_lossy(&run.stdout).replace("\r\n", "\n");
        assert_eq!(stdout, "0\n1\n55\n");

        // Second identical build hits incremental cache while keeping .ll
        let res2 = build_file(
            &fib_path,
            &BuildOptions {
                emit_llvm_ir: true,
                backend: Some(BackendKind::Rust),
                output: Some(dir.join("fib_out")),
                cache_dir: Some(cache_dir.clone()),
                ..BuildOptions::default()
            },
        )
        .unwrap();
        assert!(res2.cache_hit);

        // Removing .ll triggers a cache miss and regenerates .ll
        fs::remove_file(ll_path).unwrap();
        let res3 = build_file(
            &fib_path,
            &BuildOptions {
                emit_llvm_ir: true,
                backend: Some(BackendKind::Rust),
                output: Some(dir.join("fib_out")),
                cache_dir: Some(cache_dir),
                ..BuildOptions::default()
            },
        )
        .unwrap();
        assert!(!res3.cache_hit);
        assert!(ll_path.is_file());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn build_pgo_generate_creates_instrumented_binary_and_profraw() {
        let dir = unique_temp_dir("pgo-gen");
        let prof_dir = dir.join("pgo-raw");
        let out_bin = dir.join("fib_pgo_gen");
        let cache_dir = dir.join("cache");
        let fib_path = recursion_fib_spec_path();

        let res = build_file(
            &fib_path,
            &BuildOptions {
                pgo_generate: Some(Some(prof_dir.clone())),
                output: Some(out_bin),
                cache_dir: Some(cache_dir),
                ..BuildOptions::default()
            },
        )
        .unwrap();

        assert!(res.ok(), "diagnostics: {}", res.rendered_diagnostics);
        assert!(res.rustc_args.contains(&"opt-level=3".to_owned()));
        assert!(res.rustc_args.contains(&"lto=fat".to_owned()));
        assert!(res.rustc_args.contains(&"codegen-units=1".to_owned()));
        assert!(res.rustc_args.contains(&"panic=abort".to_owned()));
        assert!(res
            .rustc_args
            .iter()
            .any(|a| a.starts_with("profile-generate=")));

        let exe = res.binary_path.as_ref().unwrap();
        let run = Command::new(exe).output().unwrap();
        assert!(run.status.success());
        let stdout = String::from_utf8_lossy(&run.stdout).replace("\r\n", "\n");
        assert_eq!(stdout, "0\n1\n55\n");

        let profraw_files = collect_profraw_files(&prof_dir).unwrap();
        assert!(
            !profraw_files.is_empty(),
            "expected instrumented binary to write `.profraw` into `{}`",
            prof_dir.display()
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn build_cranelift_falls_back_gracefully_and_respects_manifest_dev_profile() {
        let dir = unique_temp_dir("cranelift");
        fs::create_dir_all(dir.join("src")).unwrap();
        fs::write(
            dir.join("bag.toml"),
            "[package]\nname = \"cl_demo\"\n\n[profile.dev]\ncodegen-backend = \"cranelift\"\n",
        )
        .unwrap();
        fs::write(
            dir.join("src/main.bag"),
            "def main():\n    print(42)\n",
        )
        .unwrap();

        let res = build_file(
            &dir,
            &BuildOptions {
                output: Some(dir.join("cl_bin")),
                cache_dir: Some(dir.join("cache")),
                ..BuildOptions::default()
            },
        )
        .unwrap();

        assert!(res.ok(), "diagnostics: {}", res.rendered_diagnostics);
        let exe = res.binary_path.as_ref().unwrap();
        let out = Command::new(exe).output().unwrap();
        assert!(out.status.success());
        assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "42");

        if matches!(detect_cranelift_support(), CraneliftStatus::Unsupported { .. }) {
            assert!(res.rustc_args.contains(&"opt-level=0".to_owned()));
            assert!(
                res.rendered_diagnostics.contains("Cranelift")
                    && res.rendered_diagnostics.contains("falling back"),
                "expected fallback note/warning, got:\n{}",
                res.rendered_diagnostics
            );
        } else {
            assert!(res
                .rustc_args
                .contains(&"codegen-backend=cranelift".to_owned()));
        }

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn build_llvm_backend_emits_and_verifies_ir_with_or_without_native_tools() {
        let dir = unique_temp_dir("llvm-backend");
        let fib_path = recursion_fib_spec_path();
        let ll_out = dir.join("custom_fib.ll");

        let res = build_file(
            &fib_path,
            &BuildOptions {
                backend: Some(BackendKind::Llvm),
                emit_llvm_ir: true,
                output: Some(ll_out.clone()),
                cache_dir: Some(dir.join("cache")),
                ..BuildOptions::default()
            },
        )
        .unwrap();

        assert!(res.ok(), "diagnostics: {}", res.rendered_diagnostics);
        assert_eq!(res.backend, BackendKind::Llvm);
        assert_eq!(res.llvm_ir_path.as_ref(), Some(&ll_out));
        assert!(ll_out.is_file());

        // Without `-o *.ll`: writes `<stem>.ll` and either links with clang or emits actionable message
        let res_no_ll_ext = build_file(
            &fib_path,
            &BuildOptions {
                backend: Some(BackendKind::Llvm),
                emit_llvm_ir: true,
                output: Some(dir.join("bin_dir").join("fib_llvm")),
                cache_dir: Some(dir.join("cache2")),
                ..BuildOptions::default()
            },
        )
        .unwrap();
        assert!(res_no_ll_ext.ok());
        let emitted_ll = res_no_ll_ext.llvm_ir_path.as_ref().unwrap();
        assert!(emitted_ll.is_file());
        if discover_llvm_tools().clang.is_none() {
            assert!(res_no_ll_ext.binary_path.is_none());
            assert!(res_no_ll_ext
                .rendered_diagnostics
                .contains(&emitted_ll.display().to_string()));
        }

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn run_pgo_preserves_profraw_and_guides_when_llvm_profdata_missing() {
        let dir = unique_temp_dir("run-pgo");
        let prof_dir = dir.join("profdata");
        let fib_path = recursion_fib_spec_path();
        let out_bin = dir.join("fib_pgo_final");

        let res = run_pgo(
            &fib_path,
            &PgoOptions {
                output: Some(out_bin.clone()),
                cache_dir: Some(dir.join("cache")),
                pgo_data_dir: Some(prof_dir.clone()),
                ..PgoOptions::default()
            },
        );

        let assert_preserved = |err: &str| {
            assert!(
                err.contains("rustup component add llvm-tools-preview"),
                "unexpected error message: {err}"
            );
            let profraws = collect_profraw_files(&prof_dir).unwrap();
            assert!(
                !profraws.is_empty(),
                "expected `.profraw` files to be preserved in `{}`",
                prof_dir.display()
            );
        };
        let assert_success = |pgo_out: PgoOutput| {
            assert!(pgo_out.profdata_path.is_file());
            assert!(pgo_out.final_build.binary_path.unwrap().is_file());
        };

        if discover_llvm_profdata().is_none() {
            let err = res.expect_err("expected error when llvm-profdata is absent");
            assert_preserved(&err);
        } else if discover_sysroot_llvm_profdata().is_none() {
            match res {
                Ok(pgo_out) => assert_success(pgo_out),
                Err(err) if is_profdata_version_mismatch_error(&err) => assert_preserved(&err),
                Err(err) => panic!("expected PGO run to succeed or report version mismatch: {err}"),
            }
        } else {
            let pgo_out = res.expect("expected full PGO run to succeed with sysroot llvm-profdata");
            assert_success(pgo_out);
        }

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn build_pgo_use_errors_when_profdata_missing() {
        let dir = unique_temp_dir("missing-profdata");
        let fib_path = recursion_fib_spec_path();
        let err = build_file(
            &fib_path,
            &BuildOptions {
                pgo_use: Some(dir.join("does_not_exist.profdata")),
                output: Some(dir.join("out")),
                cache_dir: Some(dir.join("cache")),
                ..BuildOptions::default()
            },
        )
        .unwrap_err();
        assert!(err.contains("not found"));
    }

    #[test]
    fn import_rust_crate_and_manifest_dependencies_hooks_work() {
        let src = "\
import rust.serde_json as sj
from rust.rand import random

def demo():
    x = sj.from_str(\"{}\")
    y = random()
    print(x)
    print(y)
";
        let res = compile_source(
            "interop_hook.bag",
            src,
            &CompileOptions {
                codegen: CodegenConfig {
                    link_extern_bag_std: true,
                    ..CodegenConfig::default()
                },
                ..CompileOptions::default()
            },
        );
        assert!(
            res.ok(),
            "expected import rust.<crate> to compile cleanly:\n{}",
            res.diagnostics.render_all(&res.sources)
        );
        assert!(
            res.codegen.rust_source.contains("use ::serde_json as sj;"),
            "missing alias use:\n{}",
            res.codegen.rust_source
        );
        assert!(
            res.codegen.rust_source.contains("::serde_json::from_str("),
            "missing ::serde_json::from_str:\n{}",
            res.codegen.rust_source
        );
        assert!(
            res.codegen.rust_source.contains("::rand::random("),
            "missing ::rand::random:\n{}",
            res.codegen.rust_source
        );

        let toml = "[package]\nname = \"demo\"\n\n[dependencies]\nserde_json = \"1.0\"\n";
        let manifest = crate::manifest::parse_manifest(toml).unwrap();
        assert_eq!(
            manifest.dependencies.get("serde_json").and_then(|d| d.version.as_deref()),
            Some("1.0")
        );
        assert!(crate::cargo_bridge::should_use_cargo_bridge(Some(&manifest)));
    }
}

#[cfg(test)]
pub(crate) mod test_util {
    use std::env;
    use std::fs;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};

    static TEST_TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

    pub struct TempDirGuard {
        pub path: PathBuf,
    }

    impl TempDirGuard {
        pub fn new(label: &str) -> Self {
            let pid = std::process::id();
            let nanos = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0);
            let seq = TEST_TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
            let path = env::temp_dir().join(format!("bag-test-{label}-{pid}-{nanos}-{seq}"));
            fs::create_dir_all(&path).expect("create test temp dir");
            Self { path }
        }
    }

    impl Drop for TempDirGuard {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }
}

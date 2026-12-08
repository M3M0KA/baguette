//! External Rust crate (`crates.io` / local path / git) cached Cargo bridge & `.bagi` shims.
//!
//! When `bag.toml` declares `[dependencies]`, this module synthesizes a self-contained cached
//! Cargo project under `<cache_dir>/cargo_bridge/<project_hash>/`, discovers and validates any
//! optional `.bagi` type shims, invokes `cargo build --message-format=json`, maps Rust compiler
//! diagnostics back to `.bag` source spans via `bag_diagmap`, and copies the resulting executable
//! to the requested output path. When `[dependencies]` is empty, `should_use_cargo_bridge` returns
//! `false` so builds stay on the fast direct `rustc --extern bag_std=...` path.

use std::collections::BTreeMap;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use bag_diag::{codes, Diagnostic};
use bag_diagmap::json::{parse_json, JsonValue};
use bag_diagmap::map_rustc_json;

use crate::cache::{fnv1a_64, IncrementalCache};
use crate::manifest::{
    format_toml_string, normalize_path_for_toml, AsyncRuntime, BagManifest, ReleaseProfile,
};
use crate::std_rlib::find_bag_std_src_dir;
use crate::{BuildOptions, CompileResult};

/// Result of compiling via the cached Cargo bridge.
#[derive(Clone, Debug)]
pub struct CargoBridgeOutput {
    pub binary_path: Option<PathBuf>,
    pub cache_hit: bool,
    pub tool_args: Vec<String>,
}

/// Parsed `.bagi` type shim describing public declarations of an external Rust crate.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BagiShim {
    pub crate_name: String,
    pub path: PathBuf,
    pub structs: Vec<BagiShimStruct>,
    pub enums: Vec<BagiShimEnum>,
    pub functions: Vec<BagiShimFn>,
}

/// Public struct signature declared in a `.bagi` type shim.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BagiShimStruct {
    pub name: String,
    pub generics: String,
    pub fields: Vec<(String, String, bool)>,
    pub doc: Option<String>,
}

/// Public enum signature declared in a `.bagi` type shim.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BagiShimEnum {
    pub name: String,
    pub generics: String,
    pub variants: Vec<String>,
    pub doc: Option<String>,
}

/// Public function signature declared in a `.bagi` type shim.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BagiShimFn {
    pub name: String,
    pub is_async: bool,
    pub generics: String,
    pub params: Vec<(String, String)>,
    pub ret_ty: String,
    pub err_ty: Option<String>,
    pub doc: Option<String>,
}

impl BagiShim {
    /// Looks up a declared function by name.
    pub fn get_function(&self, name: &str) -> Option<&BagiShimFn> {
        self.functions.iter().find(|f| f.name == name)
    }

    /// Returns `true` if `name` is declared as a function, struct, or enum in this shim.
    pub fn has_symbol(&self, name: &str) -> bool {
        self.functions.iter().any(|f| f.name == name)
            || self.structs.iter().any(|s| s.name == name)
            || self.enums.iter().any(|e| e.name == name)
    }
}

/// Returns `true` when `manifest` declares external Rust crate dependencies or selects
/// `[async] runtime = "tokio"`, requiring the Cargo bridge.
pub fn should_use_cargo_bridge(manifest: Option<&BagManifest>) -> bool {
    manifest.is_some_and(|m| {
        !m.dependencies.is_empty() || m.async_config.runtime == AsyncRuntime::Tokio
    })
}

/// Discovers and parses optional `.bagi` type shims for all dependencies in `manifest`.
///
/// Lookup order for each dependency `<crate>`:
/// 1. Explicit `shim = "..."` (or `bagi-shim = "..."`) configured in `bag.toml` (error if missing).
/// 2. Convention path `<project_root>/shims/<crate>.bagi` (or underscore variant for hyphenated names).
pub fn discover_bagi_shims(
    manifest: &BagManifest,
    project_root: &Path,
) -> Result<BTreeMap<String, BagiShim>, String> {
    let mut shims = BTreeMap::new();
    for (crate_name, dep) in &manifest.dependencies {
        if let Some(rel) = &dep.bagi_shim {
            let candidate = if Path::new(rel).is_absolute() {
                PathBuf::from(rel)
            } else {
                project_root.join(rel)
            };
            if !candidate.is_file() {
                return Err(format!(
                    "configured `.bagi` shim `{rel}` for dependency `{crate_name}` not found at `{}`",
                    candidate.display()
                ));
            }
            let text = fs::read_to_string(&candidate)
                .map_err(|e| format!("failed to read `.bagi` shim `{}`: {e}", candidate.display()))?;
            let shim = parse_bagi_shim(crate_name, candidate, &text)?;
            shims.insert(crate_name.clone(), shim);
            continue;
        }

        let shims_dir = project_root.join("shims");
        let direct = shims_dir.join(format!("{crate_name}.bagi"));
        let underscore = shims_dir.join(format!("{}.bagi", crate_name.replace('-', "_")));
        let found = if direct.is_file() {
            Some(direct)
        } else if underscore != direct && underscore.is_file() {
            Some(underscore)
        } else {
            None
        };

        if let Some(path) = found {
            let text = fs::read_to_string(&path)
                .map_err(|e| format!("failed to read `.bagi` shim `{}`: {e}", path.display()))?;
            let shim = parse_bagi_shim(crate_name, path, &text)?;
            shims.insert(crate_name.clone(), shim);
        }
    }
    Ok(shims)
}

/// Parses a `.bagi` type shim file into a structured [`BagiShim`].
pub fn parse_bagi_shim(crate_name: &str, path: PathBuf, input: &str) -> Result<BagiShim, String> {
    let mut shim = BagiShim {
        crate_name: crate_name.to_owned(),
        path: path.clone(),
        structs: Vec::new(),
        enums: Vec::new(),
        functions: Vec::new(),
    };

    enum BlockCtx {
        None,
        Struct(usize),
        Enum(usize),
    }

    let mut ctx = BlockCtx::None;
    let mut pending_doc: Vec<String> = Vec::new();

    for (idx, raw_line) in input.lines().enumerate() {
        let line_num = idx + 1;
        let trimmed_end = raw_line.trim_end();
        let trimmed = trimmed_end.trim();

        if trimmed.is_empty() {
            if !raw_line.starts_with([' ', '\t']) {
                pending_doc.clear();
            }
            continue;
        }

        if let Some(comment) = trimmed.strip_prefix('#') {
            if !raw_line.starts_with([' ', '\t']) {
                let text = comment.trim();
                if !text.starts_with("bag interface") {
                    pending_doc.push(text.to_owned());
                }
            }
            continue;
        }

        let is_indented = raw_line.starts_with(' ') || raw_line.starts_with('\t');
        if is_indented {
            match ctx {
                BlockCtx::Struct(s_idx) => {
                    let (is_pub, rest) = if let Some(r) = trimmed.strip_prefix("pub ") {
                        (true, r.trim())
                    } else {
                        (false, trimmed)
                    };
                    let Some((fname, fty)) = rest.split_once(':') else {
                        return Err(format!(
                            "{}:{line_num}: expected `field: Type` in `.bagi` struct, found `{trimmed}`",
                            path.display()
                        ));
                    };
                    let fname = fname.trim();
                    let fty = fty.trim();
                    if fname.is_empty() || fty.is_empty() {
                        return Err(format!(
                            "{}:{line_num}: invalid struct field `{trimmed}` in `.bagi` shim",
                            path.display()
                        ));
                    }
                    shim.structs[s_idx]
                        .fields
                        .push((fname.to_owned(), fty.to_owned(), is_pub));
                }
                BlockCtx::Enum(e_idx) => {
                    shim.enums[e_idx].variants.push(trimmed.to_owned());
                }
                BlockCtx::None => {
                    return Err(format!(
                        "{}:{line_num}: unexpected indented line `{trimmed}` outside struct/enum block",
                        path.display()
                    ));
                }
            }
            continue;
        }

        ctx = BlockCtx::None;
        let doc = if pending_doc.is_empty() {
            None
        } else {
            let joined = pending_doc.join("\n");
            pending_doc.clear();
            Some(joined)
        };

        let decl = trimmed.strip_prefix("pub ").unwrap_or(trimmed).trim();

        if let Some(rest) = decl.strip_prefix("async def ") {
            let func = parse_bagi_fn_line(rest, true, doc)
                .map_err(|e| format!("{}:{line_num}: {e}", path.display()))?;
            shim.functions.push(func);
        } else if let Some(rest) = decl.strip_prefix("def ") {
            let func = parse_bagi_fn_line(rest, false, doc)
                .map_err(|e| format!("{}:{line_num}: {e}", path.display()))?;
            shim.functions.push(func);
        } else if let Some(rest) = decl.strip_prefix("struct ") {
            let header = rest.strip_suffix(':').unwrap_or(rest).trim();
            let (name, generics) = split_name_and_generics(header);
            if name.is_empty() {
                return Err(format!(
                    "{}:{line_num}: missing struct name in `.bagi` shim",
                    path.display()
                ));
            }
            let s_idx = shim.structs.len();
            shim.structs.push(BagiShimStruct {
                name: name.to_owned(),
                generics: generics.to_owned(),
                fields: Vec::new(),
                doc,
            });
            if rest.ends_with(':') {
                ctx = BlockCtx::Struct(s_idx);
            }
        } else if let Some(rest) = decl.strip_prefix("enum ") {
            let header = rest.strip_suffix(':').unwrap_or(rest).trim();
            let (name, generics) = split_name_and_generics(header);
            if name.is_empty() {
                return Err(format!(
                    "{}:{line_num}: missing enum name in `.bagi` shim",
                    path.display()
                ));
            }
            let e_idx = shim.enums.len();
            shim.enums.push(BagiShimEnum {
                name: name.to_owned(),
                generics: generics.to_owned(),
                variants: Vec::new(),
                doc,
            });
            if rest.ends_with(':') {
                ctx = BlockCtx::Enum(e_idx);
            }
        } else {
            return Err(format!(
                "{}:{line_num}: unsupported `.bagi` declaration `{trimmed}`",
                path.display()
            ));
        }
    }

    Ok(shim)
}

fn split_name_and_generics(header: &str) -> (&str, &str) {
    if let Some(open) = header.find('[') {
        if let Some(close) = header.rfind(']') {
            if close > open {
                return (header[..open].trim(), header[open + 1..close].trim());
            }
        }
    }
    (header.trim(), "")
}

fn parse_bagi_fn_line(
    rest: &str,
    is_async: bool,
    doc: Option<String>,
) -> Result<BagiShimFn, String> {
    let Some(open_paren) = rest.find('(') else {
        return Err(format!("expected `(` in function declaration `{rest}`"));
    };
    let Some(close_paren) = rest[open_paren + 1..].find(')').map(|i| open_paren + 1 + i) else {
        return Err(format!("missing `)` in function declaration `{rest}`"));
    };

    let (name, generics) = split_name_and_generics(&rest[..open_paren]);
    if name.is_empty() {
        return Err(format!("missing function name in `{rest}`"));
    }

    let params_str = rest[open_paren + 1..close_paren].trim();
    let mut params = Vec::new();
    if !params_str.is_empty() {
        for raw_param in split_params(params_str) {
            let p = raw_param.trim();
            if p.is_empty() {
                continue;
            }
            if let Some((pname, pty)) = p.split_once(':') {
                params.push((pname.trim().to_owned(), pty.trim().to_owned()));
            } else {
                params.push((p.to_owned(), "Self".to_owned()));
            }
        }
    }

    let tail = rest[close_paren + 1..].trim();
    let (ret_part, err_ty) = if let Some((before, after)) = tail.split_once(" raises ") {
        (before.trim(), Some(after.trim().to_owned()))
    } else {
        (tail, None)
    };

    let ret_ty = if let Some(r) = ret_part.strip_prefix("->") {
        r.trim().to_owned()
    } else if ret_part.is_empty() {
        "()".to_owned()
    } else {
        return Err(format!("unexpected trailing tokens `{ret_part}` in `{rest}`"));
    };

    Ok(BagiShimFn {
        name: name.to_owned(),
        is_async,
        generics: generics.to_owned(),
        params,
        ret_ty,
        err_ty,
        doc,
    })
}

fn split_params(s: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut start = 0usize;
    let mut depth = 0usize;
    for (i, ch) in s.char_indices() {
        match ch {
            '(' | '[' | '<' => depth += 1,
            ')' | ']' | '>' => depth = depth.saturating_sub(1),
            ',' if depth == 0 => {
                parts.push(&s[start..i]);
                start = i + 1;
            }
            _ => {}
        }
    }
    parts.push(&s[start..]);
    parts
}

/// Synthesizes a standalone `Cargo.toml` for the cached Cargo bridge project.
pub fn synthesize_cargo_toml(
    manifest: &BagManifest,
    project_root: &Path,
    bag_std_dir: Option<&Path>,
) -> String {
    let pkg_name = sanitize_cargo_pkg_name(&manifest.package.name);
    let mut out = String::new();

    // Prevent Cargo from walking up into a parent workspace (e.g. when cache lives under target/).
    out.push_str("[workspace]\n\n");

    out.push_str("[package]\n");
    out.push_str(&format!("name = {}\n", format_toml_string(&pkg_name)));
    out.push_str(&format!(
        "version = {}\n",
        format_toml_string(&manifest.package.version)
    ));
    out.push_str("edition = \"2021\"\n\n");

    out.push_str("[[bin]]\n");
    out.push_str(&format!("name = {}\n", format_toml_string(&pkg_name)));
    out.push_str("path = \"src/main.rs\"\n\n");

    out.push_str("[dependencies]\n");
    if let Some(std_dir) = bag_std_dir {
        let resolved_std = fs::canonicalize(std_dir).unwrap_or_else(|_| std_dir.to_path_buf());
        let std_path = normalize_path_for_toml(&resolved_std);
        out.push_str(&format!(
            "bag-std = {{ path = {} }}\n",
            format_toml_string(&std_path)
        ));
    }
    for (dep_name, dep_spec) in &manifest.dependencies {
        out.push_str(&dep_spec.to_cargo_toml_line(dep_name, Some(project_root)));
        out.push('\n');
    }
    if manifest.async_config.runtime == AsyncRuntime::Tokio
        && !manifest.dependencies.contains_key("tokio")
    {
        out.push_str("tokio = { version = \"1\", features = [\"full\"] }\n");
    }

    if !manifest.dev_dependencies.is_empty() {
        out.push_str("\n[dev-dependencies]\n");
        for (dep_name, dep_spec) in &manifest.dev_dependencies {
            out.push_str(&dep_spec.to_cargo_toml_line(dep_name, Some(project_root)));
            out.push('\n');
        }
    }

    out.push('\n');
    write_release_profile_toml(&mut out, &manifest.profile.release);
    out
}

fn write_release_profile_toml(out: &mut String, release: &ReleaseProfile) {
    out.push_str("[profile.release]\n");
    if let Ok(level_num) = release.opt_level.parse::<u8>() {
        out.push_str(&format!("opt-level = {level_num}\n"));
    } else {
        out.push_str(&format!(
            "opt-level = {}\n",
            format_toml_string(&release.opt_level)
        ));
    }
    match release.lto.as_str() {
        "off" | "false" => out.push_str("lto = false\n"),
        "true" => out.push_str("lto = true\n"),
        other => out.push_str(&format!("lto = {}\n", format_toml_string(other))),
    }
    out.push_str(&format!("codegen-units = {}\n", release.codegen_units));
    out.push_str(&format!("panic = {}\n", format_toml_string(&release.panic)));
}

fn sanitize_cargo_pkg_name(raw: &str) -> String {
    let mut cleaned: String = raw
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    if cleaned.is_empty() || cleaned.chars().next().is_some_and(|c| c.is_ascii_digit()) {
        cleaned.insert_str(0, "bag_");
    }
    cleaned
}

fn find_bag_std_crate_dir() -> Option<PathBuf> {
    let src_dir = find_bag_std_src_dir()?;
    let crate_dir = src_dir.parent()?;
    if crate_dir.join("Cargo.toml").is_file() {
        Some(crate_dir.to_path_buf())
    } else {
        None
    }
}

fn build_rustflags_for_cargo(
    opts: &BuildOptions,
    manifest: &BagManifest,
    effective_release: bool,
    binary_path: &Path,
) -> Result<Option<String>, String> {
    let mut flags: Vec<String> = Vec::new();
    if let Ok(existing) = env::var("RUSTFLAGS") {
        let trimmed = existing.trim();
        if !trimmed.is_empty() {
            flags.push(trimmed.to_owned());
        }
    }

    if effective_release {
        if let Some(cpu) = &manifest.profile.release.target_cpu {
            flags.push(format!("-C target-cpu={cpu}"));
        }
    }

    if let Some(maybe_dir) = &opts.pgo_generate {
        let raw_dir = maybe_dir.clone().unwrap_or_else(|| {
            binary_path
                .parent()
                .filter(|p| !p.as_os_str().is_empty())
                .unwrap_or_else(|| Path::new("."))
                .join("pgo-data")
        });
        let abs_dir = if raw_dir.is_relative() {
            env::current_dir()
                .map(|cwd| cwd.join(&raw_dir))
                .unwrap_or(raw_dir)
        } else {
            raw_dir
        };
        fs::create_dir_all(&abs_dir).map_err(|e| {
            format!(
                "failed to create PGO profile dir `{}`: {e}",
                abs_dir.display()
            )
        })?;
        flags.push(format!(
            "-C profile-generate={}",
            normalize_path_for_toml(&abs_dir)
        ));
    } else if let Some(profdata) = &opts.pgo_use {
        let abs_profdata = if profdata.is_relative() {
            env::current_dir()
                .map(|cwd| cwd.join(profdata))
                .unwrap_or_else(|_| profdata.clone())
        } else {
            profdata.clone()
        };
        flags.push(format!(
            "-C profile-use={}",
            normalize_path_for_toml(&abs_profdata)
        ));
        flags.push("-C llvm-args=-pgo-warn-missing-function".to_owned());
    }

    if flags.is_empty() {
        Ok(None)
    } else {
        Ok(Some(flags.join(" ")))
    }
}

fn hash_local_dep_sources(manifest: &BagManifest, project_root: &Path) -> u64 {
    let mut blob = Vec::new();
    for (name, dep) in &manifest.dependencies {
        let Some(raw_path) = &dep.path else {
            continue;
        };
        let p = Path::new(raw_path);
        let dep_dir = if p.is_relative() {
            project_root.join(p)
        } else {
            p.to_path_buf()
        };
        blob.extend_from_slice(name.as_bytes());
        blob.push(0xfe);

        let mut files = Vec::new();
        collect_dep_files(&dep_dir, &mut files);
        files.sort();
        for f in files {
            if let Ok(rel) = f.strip_prefix(&dep_dir) {
                blob.extend_from_slice(rel.to_string_lossy().replace('\\', "/").as_bytes());
                blob.push(0xfd);
            }
            if let Ok(bytes) = fs::read(&f) {
                blob.extend_from_slice(&bytes);
                blob.push(0xff);
            }
        }
    }
    fnv1a_64(&blob)
}

fn collect_dep_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let fname = path.file_name().and_then(|s| s.to_str()).unwrap_or("");
        if path.is_dir() {
            if fname == "target" || fname.starts_with('.') {
                continue;
            }
            collect_dep_files(&path, out);
        } else if fname == "Cargo.toml"
            || fname == "Cargo.lock"
            || path.extension().and_then(|s| s.to_str()) == Some("rs")
        {
            out.push(path);
        }
    }
}

fn write_if_changed(path: &Path, content: &str) -> Result<(), String> {
    if let Ok(existing) = fs::read_to_string(path) {
        if existing == content {
            return Ok(());
        }
    }
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("failed to create dir `{}`: {e}", parent.display()))?;
    }
    fs::write(path, content)
        .map_err(|e| format!("failed to write `{}`: {e}", path.display()))
}

/// Builds `compile`'s emitted Rust source via a synthesized cached Cargo project.
#[allow(clippy::too_many_arguments)]
pub fn build_with_cargo_bridge(
    compile: &mut CompileResult,
    opts: &BuildOptions,
    manifest: &BagManifest,
    project_root: &Path,
    effective_release: bool,
    binary_path: &Path,
    cache_dir: &Path,
) -> Result<CargoBridgeOutput, String> {
    // Validate any explicit or convention `.bagi` type shims before invoking Cargo.
    if let Err(shim_err) = discover_bagi_shims(manifest, project_root) {
        compile
            .diagnostics
            .emit(Diagnostic::error(codes::E0502, shim_err));
        return Ok(CargoBridgeOutput {
            binary_path: None,
            cache_hit: false,
            tool_args: Vec::new(),
        });
    }

    let bag_std_dir = find_bag_std_crate_dir();
    let cargo_toml = synthesize_cargo_toml(manifest, project_root, bag_std_dir.as_deref());
    let rustflags = build_rustflags_for_cargo(opts, manifest, effective_release, binary_path)?;

    let project_hash = fnv1a_64(cargo_toml.as_bytes());
    let bridge_dir = cache_dir
        .join("cargo_bridge")
        .join(format!("{project_hash:016x}"));
    let manifest_path = bridge_dir.join("Cargo.toml");
    let main_rs_path = bridge_dir.join("src").join("main.rs");

    let mut tool_args = vec![
        "build".to_owned(),
        "--manifest-path".to_owned(),
        manifest_path.display().to_string(),
        "--message-format=json".to_owned(),
    ];
    if effective_release {
        tool_args.push("--release".to_owned());
    }

    // Compute full incremental cache fingerprint covering Cargo.toml, emitted main.rs,
    // profile mode, RUSTFLAGS, output path, and any local path dependency sources.
    let local_deps_hash = hash_local_dep_sources(manifest, project_root);
    let mut fp = Vec::new();
    fp.extend_from_slice(cargo_toml.as_bytes());
    fp.push(0xff);
    fp.extend_from_slice(compile.codegen.rust_source.as_bytes());
    fp.push(0xff);
    fp.extend_from_slice(if effective_release { b"release" } else { b"debug" });
    fp.push(0xff);
    if let Some(rf) = &rustflags {
        fp.extend_from_slice(rf.as_bytes());
    }
    fp.push(0xff);
    fp.extend_from_slice(binary_path.to_string_lossy().as_bytes());
    fp.push(0xff);
    fp.extend_from_slice(&local_deps_hash.to_le_bytes());
    let full_build_hash = fnv1a_64(&fp);

    let inc_cache = IncrementalCache::new(cache_dir);
    if inc_cache.is_hit(binary_path, full_build_hash) {
        return Ok(CargoBridgeOutput {
            binary_path: Some(binary_path.to_path_buf()),
            cache_hit: true,
            tool_args,
        });
    }

    write_if_changed(&manifest_path, &cargo_toml)?;
    write_if_changed(&main_rs_path, &compile.codegen.rust_source)?;

    let mut cmd = Command::new("cargo");
    cmd.args(&tool_args);
    if let Some(rf) = &rustflags {
        cmd.env("RUSTFLAGS", rf);
    }

    let output = cmd
        .output()
        .map_err(|e| format!("failed to invoke `cargo build`: {e}"))?;

    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    let pkg_name = sanitize_cargo_pkg_name(&manifest.package.name);

    let parsed = parse_cargo_json_output(&stdout, &pkg_name, &manifest_path);

    let errors_before = compile.diagnostics.error_count();
    if !parsed.rustc_json_lines.is_empty() {
        let combined = parsed.rustc_json_lines.join("\n");
        map_rustc_json(&combined, &compile.span_table, &mut compile.diagnostics);
    }

    if !output.status.success() {
        if compile.diagnostics.error_count() == errors_before {
            let fallback = stderr.trim();
            let msg = if fallback.is_empty() {
                format!("`cargo build` exited with status {}", output.status)
            } else {
                fallback.to_owned()
            };
            compile
                .diagnostics
                .emit(Diagnostic::error(codes::E0501, msg));
        }
        return Ok(CargoBridgeOutput {
            binary_path: None,
            cache_hit: false,
            tool_args,
        });
    }

    let built_exe = parsed.executable.unwrap_or_else(|| {
        let profile_subdir = if effective_release { "release" } else { "debug" };
        let exe_name = format!("{pkg_name}{}", env::consts::EXE_SUFFIX);
        bridge_dir.join("target").join(profile_subdir).join(exe_name)
    });

    if !built_exe.is_file() {
        return Err(format!(
            "`cargo build` succeeded but executable was not found at `{}`",
            built_exe.display()
        ));
    }

    if let Some(parent) = binary_path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("failed to create output dir `{}`: {e}", parent.display()))?;
        }
    }
    fs::copy(&built_exe, binary_path).map_err(|e| {
        format!(
            "failed to copy built binary `{}` to `{}`: {e}",
            built_exe.display(),
            binary_path.display()
        )
    })?;

    let _ = inc_cache.record(binary_path, full_build_hash);

    Ok(CargoBridgeOutput {
        binary_path: Some(binary_path.to_path_buf()),
        cache_hit: false,
        tool_args,
    })
}

struct ParsedCargoJson {
    rustc_json_lines: Vec<String>,
    executable: Option<PathBuf>,
}

fn parse_cargo_json_output(
    stdout: &str,
    expected_target_name: &str,
    expected_manifest_path: &Path,
) -> ParsedCargoJson {
    let mut rustc_json_lines = Vec::new();
    let mut executable = None;
    let norm_manifest = normalize_path_for_toml(
        &fs::canonicalize(expected_manifest_path)
            .unwrap_or_else(|_| expected_manifest_path.to_path_buf()),
    );

    for line in stdout.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || !trimmed.starts_with('{') {
            continue;
        }
        let Ok(val) = parse_json(trimmed) else {
            continue;
        };
        let Some(reason) = val.get("reason").and_then(JsonValue::as_str) else {
            continue;
        };

        let is_our_pkg = val
            .get("manifest_path")
            .and_then(JsonValue::as_str)
            .is_some_and(|mp| {
                let norm_mp = normalize_path_for_toml(
                    &fs::canonicalize(mp).unwrap_or_else(|_| PathBuf::from(mp)),
                );
                if cfg!(windows) {
                    norm_mp.eq_ignore_ascii_case(&norm_manifest)
                } else {
                    norm_mp == norm_manifest
                }
            })
            || val
                .get("target")
                .and_then(|t| t.get("name"))
                .and_then(JsonValue::as_str)
                == Some(expected_target_name);

        match reason {
            "compiler-message" => {
                if let Some(msg) = val.get("message") {
                    let is_error = msg
                        .get("level")
                        .and_then(JsonValue::as_str)
                        .is_some_and(|lvl| lvl.starts_with("error"));
                    if is_our_pkg || is_error {
                        rustc_json_lines.push(json_to_string(msg));
                    }
                }
            }
            "compiler-artifact" if is_our_pkg => {
                if let Some(exe) = val.get("executable").and_then(JsonValue::as_str) {
                    executable = Some(PathBuf::from(exe));
                }
            }
            _ => {}
        }
    }

    ParsedCargoJson {
        rustc_json_lines,
        executable,
    }
}

fn json_to_string(val: &JsonValue) -> String {
    let mut out = String::new();
    write_json_value(val, &mut out);
    out
}

fn write_json_value(val: &JsonValue, out: &mut String) {
    match val {
        JsonValue::Null => out.push_str("null"),
        JsonValue::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        JsonValue::Int(i) => out.push_str(&i.to_string()),
        JsonValue::Float(f) => out.push_str(&f.to_string()),
        JsonValue::Str(s) => write_json_str(s, out),
        JsonValue::Array(items) => {
            out.push('[');
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                write_json_value(item, out);
            }
            out.push(']');
        }
        JsonValue::Object(map) => {
            out.push('{');
            for (i, (k, v)) in map.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                write_json_str(k, out);
                out.push(':');
                write_json_value(v, out);
            }
            out.push('}');
        }
    }
}

fn write_json_str(s: &str, out: &mut String) {
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                out.push_str(&format!("\\u{:04x}", c as u32));
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::manifest::parse_manifest;
    use crate::{build_file, run_file, BuildOptions};
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};

    static TEST_SEQ: AtomicU64 = AtomicU64::new(0);

    fn temp_workspace(label: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let seq = TEST_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = env::temp_dir().join(format!("bag-cargo-bridge-{label}-{nanos}-{seq}"));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn should_use_cargo_bridge_only_when_dependencies_non_empty() {
        assert!(!should_use_cargo_bridge(None));

        let empty = parse_manifest("[package]\nname = \"plain\"\n").unwrap();
        assert!(!should_use_cargo_bridge(Some(&empty)));

        let with_dep =
            parse_manifest("[package]\nname = \"ext\"\n[dependencies]\nserde = \"1.0\"\n").unwrap();
        assert!(should_use_cargo_bridge(Some(&with_dep)));

        let with_tokio =
            parse_manifest("[package]\nname = \"async_app\"\n[async]\nruntime = \"tokio\"\n")
                .unwrap();
        assert_eq!(with_tokio.async_config.runtime, AsyncRuntime::Tokio);
        assert!(should_use_cargo_bridge(Some(&with_tokio)));

        let with_builtin =
            parse_manifest("[package]\nname = \"async_app\"\n[async]\nruntime = \"builtin\"\n")
                .unwrap();
        assert_eq!(with_builtin.async_config.runtime, AsyncRuntime::Builtin);
        assert!(!should_use_cargo_bridge(Some(&with_builtin)));

        assert!(
            parse_manifest("[package]\nname = \"bad\"\n[async]\nruntime = \"invalid\"\n").is_err()
        );
    }

    #[test]
    fn synthesize_cargo_toml_injects_tokio_when_async_runtime_is_tokio() {
        let root = temp_workspace("tokio-manifest");
        let manifest = parse_manifest(
            r#"
[package]
name = "tokio-demo"

[async]
runtime = "tokio"
"#,
        )
        .unwrap();
        let toml = synthesize_cargo_toml(&manifest, &root, None);
        assert!(
            toml.contains("tokio = { version = \"1\", features = [\"full\"] }"),
            "expected synthesized Cargo.toml to include default tokio dep:\n{toml}"
        );

        // If user explicitly specifies tokio in [dependencies], do not duplicate it.
        let custom = parse_manifest(
            r#"
[package]
name = "tokio-custom"

[async]
runtime = "tokio"

[dependencies]
tokio = { version = "1.40", features = ["rt-multi-thread", "macros"] }
"#,
        )
        .unwrap();
        let custom_toml = synthesize_cargo_toml(&custom, &root, None);
        assert_eq!(
            custom_toml.matches("tokio =").count(),
            1,
            "expected explicit tokio dep not to be duplicated:\n{custom_toml}"
        );
        assert!(custom_toml.contains("version = \"1.40\""));

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn parses_and_discovers_bagi_shims() {
        let root = temp_workspace("bagi-shims");
        let shims_dir = root.join("shims");
        fs::create_dir_all(&shims_dir).unwrap();

        let convention_shim = r#"
# bag interface v0.1 — module tiny_math_rs
# Multiplies an integer by three.
pub def triple(x: int) -> int
pub def safe_div[T: Copy](a: int, b: int) -> int raises MathError
pub struct Vec2:
    pub x: float
    pub y: float
pub enum Rounding:
    Floor
    Ceil
"#;
        fs::write(shims_dir.join("tiny_math_rs.bagi"), convention_shim).unwrap();

        let explicit_shim = r#"
# Custom explicit shim
pub def greet(name: str) -> str
"#;
        fs::write(root.join("custom_greeter.bagi"), explicit_shim).unwrap();

        let manifest = parse_manifest(
            r#"
[package]
name = "shim-demo"

[dependencies]
tiny_math_rs = { path = "../tiny_math_rs" }

[dependencies.greeter]
path = "../greeter"
shim = "custom_greeter.bagi"
"#,
        )
        .unwrap();

        let discovered = discover_bagi_shims(&manifest, &root).unwrap();
        assert_eq!(discovered.len(), 2);

        let math = &discovered["tiny_math_rs"];
        assert!(math.has_symbol("triple"));
        assert!(math.has_symbol("Vec2"));
        assert!(math.has_symbol("Rounding"));
        assert!(!math.has_symbol("nonexistent"));

        let triple = math.get_function("triple").unwrap();
        assert_eq!(triple.params, vec![("x".to_owned(), "int".to_owned())]);
        assert_eq!(triple.ret_ty, "int");
        assert_eq!(triple.err_ty, None);
        assert_eq!(
            triple.doc.as_deref(),
            Some("Multiplies an integer by three.")
        );

        let sdiv = math.get_function("safe_div").unwrap();
        assert_eq!(sdiv.generics, "T: Copy");
        assert_eq!(sdiv.err_ty.as_deref(), Some("MathError"));
        assert_eq!(math.structs[0].fields.len(), 2);
        assert_eq!(math.enums[0].variants, vec!["Floor", "Ceil"]);

        let greeter = &discovered["greeter"];
        assert!(greeter.has_symbol("greet"));
        assert_eq!(greeter.get_function("greet").unwrap().ret_ty, "str");

        // Missing explicit shim produces a clear error
        let missing = parse_manifest(
            r#"
[package]
name = "missing-shim"
[dependencies.foo]
path = "../foo"
shim = "does_not_exist.bagi"
"#,
        )
        .unwrap();
        assert!(discover_bagi_shims(&missing, &root).is_err());

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn offline_e2e_cargo_bridge_builds_runs_and_caches_local_rust_crate() {
        let ws = temp_workspace("offline-e2e");

        // 1. Create a local Rust library crate `tiny_math_rs` (100% offline, zero crates.io deps)
        let rust_lib_dir = ws.join("tiny_math_rs");
        fs::create_dir_all(rust_lib_dir.join("src")).unwrap();
        fs::write(
            rust_lib_dir.join("Cargo.toml"),
            r#"[workspace]

[package]
name = "tiny_math_rs"
version = "0.1.0"
edition = "2021"
"#,
        )
        .unwrap();
        fs::write(
            rust_lib_dir.join("src").join("lib.rs"),
            "pub fn triple(x: i32) -> i32 { x * 3 }\n",
        )
        .unwrap();

        // 2. Create a Baguette project depending on `tiny_math_rs` via relative `path`
        let bag_proj = ws.join("bag_app");
        fs::create_dir_all(bag_proj.join("shims")).unwrap();
        fs::write(
            bag_proj.join("shims").join("tiny_math_rs.bagi"),
            "# bag interface v0.1 — module tiny_math_rs\npub def triple(x: int) -> int\n",
        )
        .unwrap();
        fs::write(
            bag_proj.join("bag.toml"),
            r#"[package]
name = "bag-interop-app"
version = "0.1.0"

[dependencies]
tiny_math_rs = { path = "../tiny_math_rs" }
"#,
        )
        .unwrap();
        fs::write(
            bag_proj.join("main.bag"),
            r#"import rust.tiny_math_rs as tm

def main():
    print(tm.triple(14))
"#,
        )
        .unwrap();

        let opts = BuildOptions {
            cache_dir: Some(ws.join("cache")),
            ..BuildOptions::default()
        };

        // First run: synthesizes Cargo project, compiles tiny_math_rs + bag-std, runs binary
        let run1 = run_file(&bag_proj, &opts, &[]).expect("first run_file via cargo bridge");
        assert!(
            run1.build.ok(),
            "first build failed:\n{}",
            run1.build.rendered_diagnostics
        );
        assert!(!run1.build.cache_hit, "first build should not be a cache hit");
        assert_eq!(run1.exit_code, Some(0));
        assert_eq!(run1.stdout.trim(), "42");

        // Second run: identical inputs should hit the incremental cache!
        let run2 = run_file(&bag_proj, &opts, &[]).expect("second run_file cached");
        assert!(run2.build.ok());
        assert!(run2.build.cache_hit, "second build should hit cache");
        assert_eq!(run2.exit_code, Some(0));
        assert_eq!(run2.stdout.trim(), "42");

        // Third run: mutating the local Rust path crate invalidates the cache & reflects new output!
        fs::write(
            rust_lib_dir.join("src").join("lib.rs"),
            "pub fn triple(x: i32) -> i32 { x * 4 }\n",
        )
        .unwrap();
        let run3 = run_file(&bag_proj, &opts, &[]).expect("third run_file after dep edit");
        assert!(
            run3.build.ok(),
            "third build failed:\n{}",
            run3.build.rendered_diagnostics
        );
        assert!(
            !run3.build.cache_hit,
            "editing local path dependency must invalidate cache"
        );
        assert_eq!(run3.exit_code, Some(0));
        assert_eq!(run3.stdout.trim(), "56");

        let _ = fs::remove_dir_all(&ws);
    }

    #[test]
    fn offline_e2e_cargo_bridge_maps_rustc_json_diagnostics_on_bad_call() {
        let ws = temp_workspace("error-mapping");

        let rust_lib_dir = ws.join("tiny_math_rs");
        fs::create_dir_all(rust_lib_dir.join("src")).unwrap();
        fs::write(
            rust_lib_dir.join("Cargo.toml"),
            r#"[workspace]

[package]
name = "tiny_math_rs"
version = "0.1.0"
edition = "2021"
"#,
        )
        .unwrap();
        fs::write(
            rust_lib_dir.join("src").join("lib.rs"),
            "pub fn triple(x: i32) -> i32 { x * 3 }\n",
        )
        .unwrap();

        let bag_proj = ws.join("bad_app");
        fs::create_dir_all(&bag_proj).unwrap();
        fs::write(
            bag_proj.join("bag.toml"),
            r#"[package]
name = "bad-interop-app"
version = "0.1.0"

[dependencies]
tiny_math_rs = { path = "../tiny_math_rs" }
"#,
        )
        .unwrap();
        // Calling `triple` with a string instead of an i32 triggers rustc E0308 inside Cargo bridge!
        fs::write(
            bag_proj.join("main.bag"),
            r#"import rust.tiny_math_rs as tm

def main():
    print(tm.triple("not-an-int"))
"#,
        )
        .unwrap();

        let opts = BuildOptions {
            cache_dir: Some(ws.join("cache")),
            ..BuildOptions::default()
        };

        let out = build_file(&bag_proj, &opts).expect("build_file should return diagnostics");
        assert!(!out.ok(), "bad external crate call must fail compilation");
        assert!(out.binary_path.is_none());
        assert!(
            out.compile.diagnostics.has_errors(),
            "expected mapped error diagnostics"
        );
        assert!(
            out.rendered_diagnostics.contains("E0501")
                || out.rendered_diagnostics.contains("type mismatch"),
            "expected bag_diagmap mapped error, got:\n{}",
            out.rendered_diagnostics
        );

        let _ = fs::remove_dir_all(&ws);
    }
}

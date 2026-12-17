//! Zero-dependency `bag.toml` manifest parser and project discovery.

use std::collections::BTreeMap;
use std::env;
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};
use std::str::FromStr;

pub use bag_codegen_rust::AsyncRuntime;
use bag_token::BlockStyle;

/// Codegen backend selected for compilation (`rust` or `llvm`).
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Hash)]
pub enum BackendKind {
    #[default]
    Rust,
    Llvm,
}

impl BackendKind {
    /// Returns `"rust"` or `"llvm"`.
    #[inline]
    pub const fn as_str(self) -> &'static str {
        match self {
            BackendKind::Rust => "rust",
            BackendKind::Llvm => "llvm",
        }
    }
}

impl fmt::Display for BackendKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for BackendKind {
    type Err = ();

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim() {
            "rust" => Ok(BackendKind::Rust),
            "llvm" => Ok(BackendKind::Llvm),
            _ => Err(()),
        }
    }
}

/// External Rust crate dependency declared under `[dependencies]` or `[dev-dependencies]` in `bag.toml`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DependencySpec {
    pub version: Option<String>,
    pub path: Option<String>,
    pub git: Option<String>,
    pub branch: Option<String>,
    pub tag: Option<String>,
    pub rev: Option<String>,
    pub package: Option<String>,
    pub features: Vec<String>,
    pub default_features: Option<bool>,
    pub optional: Option<bool>,
    pub bagi_shim: Option<String>,
}

impl DependencySpec {
    /// Formats this dependency as a valid `Cargo.toml` `[dependencies]` entry.
    ///
    /// When `base_dir` is provided and `self.path` is relative, the path is resolved against
    /// `base_dir` and normalized with forward slashes so synthesized Cargo manifests in cache
    /// directories always locate local path dependencies cleanly on all platforms.
    pub fn to_cargo_toml_line(&self, name: &str, base_dir: Option<&Path>) -> String {
        let key = format_toml_key(name);
        let is_simple_version = self.version.is_some()
            && self.path.is_none()
            && self.git.is_none()
            && self.branch.is_none()
            && self.tag.is_none()
            && self.rev.is_none()
            && self.package.is_none()
            && self.features.is_empty()
            && self.default_features.is_none()
            && self.optional.is_none();

        if is_simple_version {
            let ver = self.version.as_deref().unwrap_or_default();
            return format!("{key} = {}", format_toml_string(ver));
        }

        let mut fields = Vec::new();
        if let Some(pkg) = &self.package {
            fields.push(format!("package = {}", format_toml_string(pkg)));
        }
        if let Some(ver) = &self.version {
            fields.push(format!("version = {}", format_toml_string(ver)));
        }
        if let Some(raw_path) = &self.path {
            let resolved = resolve_dep_path_for_cargo(raw_path, base_dir);
            fields.push(format!("path = {}", format_toml_string(&resolved)));
        }
        if let Some(git) = &self.git {
            fields.push(format!("git = {}", format_toml_string(git)));
        }
        if let Some(branch) = &self.branch {
            fields.push(format!("branch = {}", format_toml_string(branch)));
        }
        if let Some(tag) = &self.tag {
            fields.push(format!("tag = {}", format_toml_string(tag)));
        }
        if let Some(rev) = &self.rev {
            fields.push(format!("rev = {}", format_toml_string(rev)));
        }
        if !self.features.is_empty() {
            let feats: Vec<String> = self
                .features
                .iter()
                .map(|f| format_toml_string(f))
                .collect();
            fields.push(format!("features = [{}]", feats.join(", ")));
        }
        if let Some(df) = self.default_features {
            fields.push(format!("default-features = {df}"));
        }
        if let Some(opt) = self.optional {
            fields.push(format!("optional = {opt}"));
        }

        format!("{key} = {{ {} }}", fields.join(", "))
    }

    fn validate(&self, name: &str) -> Result<(), String> {
        if self.version.is_none() && self.path.is_none() && self.git.is_none() {
            return Err(format!(
                "dependency `{name}` must specify at least one of `version`, `path`, or `git`"
            ));
        }
        let git_refs = usize::from(self.branch.is_some())
            + usize::from(self.tag.is_some())
            + usize::from(self.rev.is_some());
        if git_refs > 0 && self.git.is_none() {
            return Err(format!(
                "dependency `{name}` specifies `branch`, `tag`, or `rev` without `git`"
            ));
        }
        if git_refs > 1 {
            return Err(format!(
                "dependency `{name}` cannot specify more than one of `branch`, `tag`, or `rev`"
            ));
        }
        Ok(())
    }
}

/// `[async]` section of `bag.toml`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AsyncConfig {
    pub runtime: AsyncRuntime,
}

/// Parsed `bag.toml` project manifest.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BagManifest {
    pub package: PackageConfig,
    pub profile: ProfileConfig,
    pub async_config: AsyncConfig,
    pub dependencies: BTreeMap<String, DependencySpec>,
    pub dev_dependencies: BTreeMap<String, DependencySpec>,
}

impl BagManifest {
    /// Resolves the package's entry `.bag` file relative to `project_root`.
    pub fn resolve_entry(&self, project_root: &Path) -> Result<PathBuf, String> {
        if let Some(entry) = &self.package.entry {
            let candidate = project_root.join(entry);
            if candidate.is_file() {
                return Ok(candidate);
            }
            return Err(format!(
                "configured entry file `{}` not found in `{}`",
                entry,
                project_root.display()
            ));
        }
        for default_rel in ["src/main.bag", "main.bag"] {
            let candidate = project_root.join(default_rel);
            if candidate.is_file() {
                return Ok(candidate);
            }
        }
        Err(format!(
            "no entry `.bag` file found in `{}` (expected `src/main.bag`, `main.bag`, or `package.entry`)",
            project_root.display()
        ))
    }
}

/// `[package]` section of `bag.toml`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PackageConfig {
    pub name: String,
    pub version: String,
    pub entry: Option<String>,
    pub style: Option<BlockStyle>,
}

impl Default for PackageConfig {
    fn default() -> Self {
        Self {
            name: "app".to_owned(),
            version: "0.1.0".to_owned(),
            entry: None,
            style: None,
        }
    }
}

/// `[profile]` container in `bag.toml`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ProfileConfig {
    pub dev: DevProfile,
    pub release: ReleaseProfile,
}

/// `[profile.dev]` configuration for debug builds.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DevProfile {
    pub codegen_backend: Option<String>,
}

/// `[profile.release]` configuration for `rustc` optimization flags and PGO.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReleaseProfile {
    pub opt_level: String,
    pub lto: String,
    pub codegen_units: u32,
    pub panic: String,
    pub target_cpu: Option<String>,
    pub pgo: bool,
    pub backend: Option<BackendKind>,
}

impl Default for ReleaseProfile {
    fn default() -> Self {
        Self {
            opt_level: "3".to_owned(),
            lto: "fat".to_owned(),
            codegen_units: 1,
            panic: "abort".to_owned(),
            target_cpu: None,
            pgo: false,
            backend: None,
        }
    }
}

impl ReleaseProfile {
    /// Converts this release profile into `rustc` `-C` flags.
    pub fn rustc_args(&self) -> Vec<String> {
        let mut args = vec![
            "-C".to_owned(),
            format!("opt-level={}", self.opt_level),
            "-C".to_owned(),
            format!("lto={}", self.lto),
            "-C".to_owned(),
            format!("codegen-units={}", self.codegen_units),
            "-C".to_owned(),
            format!("panic={}", self.panic),
        ];
        if let Some(cpu) = &self.target_cpu {
            args.push("-C".to_owned());
            args.push(format!("target-cpu={cpu}"));
        }
        args
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum TomlValue {
    Str(String),
    Int(i64),
    Bool(bool),
    Array(Vec<TomlValue>),
    InlineTable(BTreeMap<String, TomlValue>),
}

impl TomlValue {
    fn as_str_like(&self) -> Option<String> {
        match self {
            TomlValue::Str(s) => Some(s.clone()),
            TomlValue::Int(i) => Some(i.to_string()),
            TomlValue::Bool(b) => Some(b.to_string()),
            TomlValue::Array(_) | TomlValue::InlineTable(_) => None,
        }
    }
}

/// Parses a `bag.toml` manifest string.
pub fn parse_manifest(input: &str) -> Result<BagManifest, String> {
    let mut manifest = BagManifest::default();
    let mut current_section = String::new();
    let mut saw_package_section = false;
    let mut saw_package_name = false;

    for (idx, raw_line) in input.lines().enumerate() {
        let line_num = idx + 1;
        let line = strip_toml_comment(raw_line).trim();
        if line.is_empty() {
            continue;
        }

        if line.starts_with('[') {
            if !line.ends_with(']') {
                return Err(format!("line {line_num}: unclosed section header `{line}`"));
            }
            let inner = line[1..line.len() - 1].trim();
            if inner.is_empty() {
                return Err(format!("line {line_num}: empty section header"));
            }
            current_section = inner
                .split('.')
                .map(str::trim)
                .collect::<Vec<_>>()
                .join(".");
            if current_section == "package" {
                saw_package_section = true;
            }
            continue;
        }

        let Some((raw_key, raw_val)) = split_key_value(line) else {
            return Err(format!(
                "line {line_num}: expected `key = value`, found `{line}`"
            ));
        };
        let key = parse_key(raw_key)
            .ok_or_else(|| format!("line {line_num}: invalid key `{raw_key}`"))?;
        let val = parse_value(raw_val.trim()).map_err(|e| format!("line {line_num}: {e}"))?;

        match current_section.as_str() {
            "package" => match key.as_str() {
                "name" => {
                    let TomlValue::Str(name) = val else {
                        return Err(format!("line {line_num}: `package.name` must be a string"));
                    };
                    if name.trim().is_empty() {
                        return Err(format!("line {line_num}: `package.name` cannot be empty"));
                    }
                    manifest.package.name = name;
                    saw_package_name = true;
                }
                "version" => {
                    let TomlValue::Str(version) = val else {
                        return Err(format!(
                            "line {line_num}: `package.version` must be a string"
                        ));
                    };
                    manifest.package.version = version;
                }
                "entry" => {
                    let TomlValue::Str(entry) = val else {
                        return Err(format!("line {line_num}: `package.entry` must be a string"));
                    };
                    manifest.package.entry = Some(entry);
                }
                "style" => {
                    let TomlValue::Str(style_str) = val else {
                        return Err(format!(
                            "line {line_num}: `package.style` must be \"indent\" or \"braces\""
                        ));
                    };
                    let parsed: BlockStyle = style_str.parse().map_err(|_| {
                        format!(
                            "line {line_num}: invalid `package.style` `{style_str}` (expected \"indent\" or \"braces\")"
                        )
                    })?;
                    manifest.package.style = Some(parsed);
                }
                _ => {}
            },
            "profile.dev" => match key.as_str() {
                "codegen-backend" | "codegen_backend" => {
                    let TomlValue::Str(backend) = val else {
                        return Err(format!(
                            "line {line_num}: `profile.dev.codegen-backend` must be a string"
                        ));
                    };
                    if !matches!(backend.as_str(), "cranelift" | "llvm" | "rust" | "default") {
                        return Err(format!(
                            "line {line_num}: invalid `profile.dev.codegen-backend` `{backend}` (expected \"cranelift\", \"llvm\", \"rust\", or \"default\")"
                        ));
                    }
                    manifest.profile.dev.codegen_backend = Some(backend);
                }
                _ => {}
            },
            "profile.release" => match key.as_str() {
                "opt-level" | "opt_level" => {
                    let s = val.as_str_like().ok_or_else(|| {
                        format!("line {line_num}: `profile.release.opt-level` must be string or integer")
                    })?;
                    manifest.profile.release.opt_level = s;
                }
                "lto" => {
                    let lto = match val {
                        TomlValue::Str(s) => s,
                        TomlValue::Bool(true) => "fat".to_owned(),
                        TomlValue::Bool(false) => "off".to_owned(),
                        TomlValue::Int(_) | TomlValue::Array(_) | TomlValue::InlineTable(_) => {
                            return Err(format!(
                                "line {line_num}: `profile.release.lto` must be a string or boolean"
                            ))
                        }
                    };
                    manifest.profile.release.lto = lto;
                }
                "codegen-units" | "codegen_units" => {
                    let TomlValue::Int(n) = val else {
                        return Err(format!(
                            "line {line_num}: `profile.release.codegen-units` must be a positive integer"
                        ));
                    };
                    if n <= 0 || n > u32::MAX as i64 {
                        return Err(format!(
                            "line {line_num}: `profile.release.codegen-units` out of range: {n}"
                        ));
                    }
                    manifest.profile.release.codegen_units = n as u32;
                }
                "panic" => {
                    let TomlValue::Str(panic_mode) = val else {
                        return Err(format!(
                            "line {line_num}: `profile.release.panic` must be a string"
                        ));
                    };
                    manifest.profile.release.panic = panic_mode;
                }
                "target-cpu" | "target_cpu" => {
                    let TomlValue::Str(cpu) = val else {
                        return Err(format!(
                            "line {line_num}: `profile.release.target-cpu` must be a string"
                        ));
                    };
                    manifest.profile.release.target_cpu = Some(cpu);
                }
                "pgo" => {
                    let TomlValue::Bool(enabled) = val else {
                        return Err(format!(
                            "line {line_num}: `profile.release.pgo` must be a boolean (`true` or `false`)"
                        ));
                    };
                    manifest.profile.release.pgo = enabled;
                }
                "backend" => {
                    let TomlValue::Str(backend_str) = val else {
                        return Err(format!(
                            "line {line_num}: `profile.release.backend` must be \"rust\" or \"llvm\""
                        ));
                    };
                    let parsed: BackendKind = backend_str.parse().map_err(|_| {
                        format!(
                            "line {line_num}: invalid `profile.release.backend` `{backend_str}` (expected \"rust\" or \"llvm\")"
                        )
                    })?;
                    manifest.profile.release.backend = Some(parsed);
                }
                _ => {}
            },
            "async" => {
                if key.as_str() == "runtime" {
                    let TomlValue::Str(rt_str) = val else {
                        return Err(format!(
                            "line {line_num}: `async.runtime` must be \"builtin\" or \"tokio\""
                        ));
                    };
                    let runtime = match rt_str.trim() {
                        "builtin" => AsyncRuntime::Builtin,
                        "tokio" => AsyncRuntime::Tokio,
                        other => {
                            return Err(format!(
                                "line {line_num}: invalid `async.runtime` `{other}` (expected \"builtin\" or \"tokio\")"
                            ));
                        }
                    };
                    manifest.async_config.runtime = runtime;
                }
            }
            "dependencies" => {
                let spec = parse_dependency_value(&key, val)
                    .map_err(|e| format!("line {line_num}: {e}"))?;
                manifest.dependencies.insert(key, spec);
            }
            "dev-dependencies" | "dev_dependencies" => {
                let spec = parse_dependency_value(&key, val)
                    .map_err(|e| format!("line {line_num}: {e}"))?;
                manifest.dev_dependencies.insert(key, spec);
            }
            "" => {
                return Err(format!(
                    "line {line_num}: key `{key}` must appear inside a `[section]`"
                ));
            }
            section => {
                if let Some(crate_name) = section.strip_prefix("dependencies.") {
                    if crate_name.is_empty() || crate_name.contains('.') {
                        return Err(format!(
                            "line {line_num}: invalid dependency section `[{section}]`"
                        ));
                    }
                    let spec = manifest
                        .dependencies
                        .entry(crate_name.to_owned())
                        .or_default();
                    apply_dependency_field(spec, crate_name, &key, val)
                        .map_err(|e| format!("line {line_num}: {e}"))?;
                } else if let Some(crate_name) = section
                    .strip_prefix("dev-dependencies.")
                    .or_else(|| section.strip_prefix("dev_dependencies."))
                {
                    if crate_name.is_empty() || crate_name.contains('.') {
                        return Err(format!(
                            "line {line_num}: invalid dev-dependency section `[{section}]`"
                        ));
                    }
                    let spec = manifest
                        .dev_dependencies
                        .entry(crate_name.to_owned())
                        .or_default();
                    apply_dependency_field(spec, crate_name, &key, val)
                        .map_err(|e| format!("line {line_num}: {e}"))?;
                }
            }
        }
    }

    if saw_package_section && !saw_package_name {
        return Err("missing required `name` in `[package]`".to_owned());
    }

    for (name, spec) in &manifest.dependencies {
        spec.validate(name)?;
    }
    for (name, spec) in &manifest.dev_dependencies {
        spec.validate(name)?;
    }

    Ok(manifest)
}

/// Loads and parses `bag.toml` from disk.
pub fn load_manifest(path: &Path) -> Result<BagManifest, String> {
    let text = fs::read_to_string(path)
        .map_err(|e| format!("failed to read `{}`: {e}", path.display()))?;
    parse_manifest(&text).map_err(|e| format!("{}: {e}", path.display()))
}

/// Searches `start_dir` and its ancestors for `bag.toml`.
pub fn find_manifest_upwards(start_dir: &Path) -> Option<PathBuf> {
    let abs_start = if start_dir.is_relative() {
        env::current_dir()
            .map(|cwd| {
                if start_dir == Path::new(".") || start_dir.as_os_str().is_empty() {
                    cwd
                } else {
                    cwd.join(start_dir)
                }
            })
            .unwrap_or_else(|_| start_dir.to_path_buf())
    } else {
        start_dir.to_path_buf()
    };
    for dir in abs_start.ancestors() {
        let candidate = dir.join("bag.toml");
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

fn strip_toml_comment(line: &str) -> &str {
    let bytes = line.as_bytes();
    let mut in_double = false;
    let mut in_single = false;
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if in_double {
            if b == b'\\' {
                i += 2;
                continue;
            }
            if b == b'"' {
                in_double = false;
            }
        } else if in_single {
            if b == b'\'' {
                in_single = false;
            }
        } else {
            match b {
                b'"' => in_double = true,
                b'\'' => in_single = true,
                b'#' => return &line[..i],
                _ => {}
            }
        }
        i += 1;
    }
    line
}

fn split_key_value(line: &str) -> Option<(&str, &str)> {
    let bytes = line.as_bytes();
    let mut in_double = false;
    let mut in_single = false;
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if in_double {
            if b == b'\\' {
                i += 2;
                continue;
            }
            if b == b'"' {
                in_double = false;
            }
        } else if in_single {
            if b == b'\'' {
                in_single = false;
            }
        } else {
            match b {
                b'"' => in_double = true,
                b'\'' => in_single = true,
                b'=' => return Some((line[..i].trim(), line[i + 1..].trim())),
                _ => {}
            }
        }
        i += 1;
    }
    None
}

fn parse_dependency_value(dep_name: &str, val: TomlValue) -> Result<DependencySpec, String> {
    match val {
        TomlValue::Str(ver) => {
            if ver.trim().is_empty() {
                return Err(format!("dependency `{dep_name}` version cannot be empty"));
            }
            Ok(DependencySpec {
                version: Some(ver),
                ..DependencySpec::default()
            })
        }
        TomlValue::InlineTable(entries) => {
            if entries.is_empty() {
                return Err(format!(
                    "dependency `{dep_name}` inline table cannot be empty"
                ));
            }
            let mut spec = DependencySpec::default();
            for (field, fval) in entries {
                apply_dependency_field(&mut spec, dep_name, &field, fval)?;
            }
            Ok(spec)
        }
        _ => Err(format!(
            "dependency `{dep_name}` must be a version string or inline table `{{ ... }}`"
        )),
    }
}

fn apply_dependency_field(
    spec: &mut DependencySpec,
    dep_name: &str,
    field: &str,
    val: TomlValue,
) -> Result<(), String> {
    let expect_non_empty_str = |v: TomlValue, fname: &str| -> Result<String, String> {
        let TomlValue::Str(s) = v else {
            return Err(format!(
                "dependency `{dep_name}` field `{fname}` must be a string"
            ));
        };
        if s.trim().is_empty() {
            return Err(format!(
                "dependency `{dep_name}` field `{fname}` cannot be empty"
            ));
        }
        Ok(s)
    };

    match field {
        "version" => spec.version = Some(expect_non_empty_str(val, "version")?),
        "path" => spec.path = Some(expect_non_empty_str(val, "path")?),
        "git" => spec.git = Some(expect_non_empty_str(val, "git")?),
        "branch" => spec.branch = Some(expect_non_empty_str(val, "branch")?),
        "tag" => spec.tag = Some(expect_non_empty_str(val, "tag")?),
        "rev" => spec.rev = Some(expect_non_empty_str(val, "rev")?),
        "package" => spec.package = Some(expect_non_empty_str(val, "package")?),
        "shim" | "bagi-shim" | "bagi_shim" => {
            spec.bagi_shim = Some(expect_non_empty_str(val, field)?);
        }
        "features" => {
            let TomlValue::Array(items) = val else {
                return Err(format!(
                    "dependency `{dep_name}` field `features` must be an array of strings"
                ));
            };
            let mut feats = Vec::with_capacity(items.len());
            for item in items {
                let TomlValue::Str(s) = item else {
                    return Err(format!(
                        "dependency `{dep_name}` field `features` elements must be strings"
                    ));
                };
                if s.trim().is_empty() {
                    return Err(format!(
                        "dependency `{dep_name}` field `features` cannot contain empty strings"
                    ));
                }
                feats.push(s);
            }
            spec.features = feats;
        }
        "default-features" | "default_features" => {
            let TomlValue::Bool(b) = val else {
                return Err(format!(
                    "dependency `{dep_name}` field `default-features` must be a boolean"
                ));
            };
            spec.default_features = Some(b);
        }
        "optional" => {
            let TomlValue::Bool(b) = val else {
                return Err(format!(
                    "dependency `{dep_name}` field `optional` must be a boolean"
                ));
            };
            spec.optional = Some(b);
        }
        other => {
            return Err(format!(
                "unknown field `{other}` in dependency `{dep_name}`"
            ));
        }
    }
    Ok(())
}

fn format_toml_key(key: &str) -> String {
    if !key.is_empty()
        && key
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    {
        key.to_owned()
    } else {
        format_toml_string(key)
    }
}

pub(crate) fn format_toml_string(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

pub(crate) fn normalize_path_for_toml(path: &Path) -> String {
    let raw = path.to_string_lossy();
    let stripped = raw.strip_prefix(r"\\?\").unwrap_or(&raw);
    stripped.replace('\\', "/")
}

fn resolve_dep_path_for_cargo(raw_path: &str, base_dir: Option<&Path>) -> String {
    let p = Path::new(raw_path);
    let combined = if p.is_relative() {
        if let Some(base) = base_dir {
            let abs_base = if base.is_relative() {
                env::current_dir()
                    .map(|cwd| cwd.join(base))
                    .unwrap_or_else(|_| base.to_path_buf())
            } else {
                base.to_path_buf()
            };
            abs_base.join(p)
        } else {
            return raw_path.replace('\\', "/");
        }
    } else {
        p.to_path_buf()
    };

    let resolved = fs::canonicalize(&combined).unwrap_or(combined);
    normalize_path_for_toml(&resolved)
}

fn parse_key(raw: &str) -> Option<String> {
    if raw.is_empty() {
        return None;
    }
    if raw.starts_with('"') || raw.starts_with('\'') {
        if let Ok(TomlValue::Str(s)) = parse_value(raw) {
            return Some(s);
        }
        return None;
    }
    if raw
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    {
        Some(raw.to_owned())
    } else {
        None
    }
}

fn parse_value(raw: &str) -> Result<TomlValue, String> {
    if raw.is_empty() {
        return Err("missing value after `=`".to_owned());
    }
    if raw.starts_with('"') {
        return parse_basic_string(raw).map(TomlValue::Str);
    }
    if raw.starts_with('\'') {
        return parse_literal_string(raw).map(TomlValue::Str);
    }
    if raw.starts_with('[') {
        return parse_array(raw).map(TomlValue::Array);
    }
    if raw.starts_with('{') {
        return parse_inline_table(raw).map(TomlValue::InlineTable);
    }
    if raw == "true" {
        return Ok(TomlValue::Bool(true));
    }
    if raw == "false" {
        return Ok(TomlValue::Bool(false));
    }
    let clean_int = raw.replace('_', "");
    if let Ok(i) = clean_int.parse::<i64>() {
        return Ok(TomlValue::Int(i));
    }
    Err(format!("unsupported TOML value `{raw}`"))
}

fn split_top_level_commas(input: &str) -> Result<Vec<&str>, String> {
    let bytes = input.as_bytes();
    let mut parts = Vec::new();
    let mut start = 0usize;
    let mut in_double = false;
    let mut in_single = false;
    let mut bracket_depth = 0usize;
    let mut brace_depth = 0usize;
    let mut i = 0usize;

    while i < bytes.len() {
        let b = bytes[i];
        if in_double {
            if b == b'\\' {
                i += 2;
                continue;
            }
            if b == b'"' {
                in_double = false;
            }
        } else if in_single {
            if b == b'\'' {
                in_single = false;
            }
        } else {
            match b {
                b'"' => in_double = true,
                b'\'' => in_single = true,
                b'[' => bracket_depth += 1,
                b']' => {
                    if bracket_depth == 0 {
                        return Err("unexpected `]` in TOML value".to_owned());
                    }
                    bracket_depth -= 1;
                }
                b'{' => brace_depth += 1,
                b'}' => {
                    if brace_depth == 0 {
                        return Err("unexpected `}` in TOML value".to_owned());
                    }
                    brace_depth -= 1;
                }
                b',' if bracket_depth == 0 && brace_depth == 0 => {
                    parts.push(input[start..i].trim());
                    start = i + 1;
                }
                _ => {}
            }
        }
        i += 1;
    }

    if in_double || in_single {
        return Err("unterminated string literal in TOML value".to_owned());
    }
    if bracket_depth != 0 {
        return Err("unclosed `[` in TOML value".to_owned());
    }
    if brace_depth != 0 {
        return Err("unclosed `{` in TOML value".to_owned());
    }

    parts.push(input[start..].trim());
    Ok(parts)
}

fn parse_array(raw: &str) -> Result<Vec<TomlValue>, String> {
    if !raw.starts_with('[') || !raw.ends_with(']') {
        return Err(format!("unclosed array literal `{raw}`"));
    }
    let inner = raw[1..raw.len() - 1].trim();
    if inner.is_empty() {
        return Ok(Vec::new());
    }
    let parts = split_top_level_commas(inner)?;
    let mut out = Vec::new();
    for (idx, part) in parts.iter().enumerate() {
        if part.is_empty() {
            if idx + 1 == parts.len() {
                // Allow trailing comma in arrays.
                continue;
            }
            return Err(format!("empty element in array literal `{raw}`"));
        }
        out.push(parse_value(part)?);
    }
    Ok(out)
}

fn parse_inline_table(raw: &str) -> Result<BTreeMap<String, TomlValue>, String> {
    if !raw.starts_with('{') || !raw.ends_with('}') {
        return Err(format!("unclosed inline table `{raw}`"));
    }
    let inner = raw[1..raw.len() - 1].trim();
    if inner.is_empty() {
        return Ok(BTreeMap::new());
    }
    let parts = split_top_level_commas(inner)?;
    let mut map = BTreeMap::new();
    for (idx, part) in parts.iter().enumerate() {
        if part.is_empty() {
            if idx + 1 == parts.len() {
                continue;
            }
            return Err(format!("empty entry in inline table `{raw}`"));
        }
        let Some((raw_k, raw_v)) = split_key_value(part) else {
            return Err(format!(
                "expected `key = value` inside inline table, found `{part}`"
            ));
        };
        let key = parse_key(raw_k).ok_or_else(|| format!("invalid inline table key `{raw_k}`"))?;
        let val = parse_value(raw_v)?;
        if map.insert(key.clone(), val).is_some() {
            return Err(format!("duplicate key `{key}` in inline table"));
        }
    }
    Ok(map)
}

fn parse_basic_string(raw: &str) -> Result<String, String> {
    let bytes = raw.as_bytes();
    if bytes.len() < 2 || bytes[0] != b'"' || bytes[bytes.len() - 1] != b'"' {
        return Err(format!("unterminated string literal `{raw}`"));
    }
    let inner = &raw[1..raw.len() - 1];
    let mut out = String::with_capacity(inner.len());
    let mut chars = inner.chars();
    while let Some(ch) = chars.next() {
        if ch == '\\' {
            let esc = chars
                .next()
                .ok_or_else(|| "unterminated escape in string".to_owned())?;
            match esc {
                '"' => out.push('"'),
                '\\' => out.push('\\'),
                'n' => out.push('\n'),
                'r' => out.push('\r'),
                't' => out.push('\t'),
                other => return Err(format!("unknown escape `\\{other}` in string")),
            }
        } else {
            out.push(ch);
        }
    }
    Ok(out)
}

fn parse_literal_string(raw: &str) -> Result<String, String> {
    if raw.len() < 2 || !raw.starts_with('\'') || !raw.ends_with('\'') {
        return Err(format!("unterminated literal string `{raw}`"));
    }
    Ok(raw[1..raw.len() - 1].to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_full_manifest_and_release_profile() {
        let toml = r#"
# Baguette project manifest
[package]
name = "hello-bag"
version = "0.2.0"
entry = "src/app.bag"
style = "braces" # inline comment

[profile.release]
opt-level = "3"
lto = "thin"
codegen-units = 4
panic = "unwind"
target-cpu = "native"
"#;
        let m = parse_manifest(toml).unwrap();
        assert_eq!(m.package.name, "hello-bag");
        assert_eq!(m.package.version, "0.2.0");
        assert_eq!(m.package.entry.as_deref(), Some("src/app.bag"));
        assert_eq!(m.package.style, Some(BlockStyle::Braces));

        let flags = m.profile.release.rustc_args();
        assert_eq!(
            flags,
            vec![
                "-C",
                "opt-level=3",
                "-C",
                "lto=thin",
                "-C",
                "codegen-units=4",
                "-C",
                "panic=unwind",
                "-C",
                "target-cpu=native",
            ]
        );
    }

    #[test]
    fn release_defaults_match_spec() {
        let defaults = ReleaseProfile::default();
        assert_eq!(
            defaults.rustc_args(),
            vec![
                "-C",
                "opt-level=3",
                "-C",
                "lto=fat",
                "-C",
                "codegen-units=1",
                "-C",
                "panic=abort",
            ]
        );
    }

    #[test]
    fn rejects_invalid_style_and_missing_package_name() {
        let bad_style = "[package]\nname = \"x\"\nstyle = \"tabs\"\n";
        assert!(parse_manifest(bad_style).is_err());

        let missing_name = "[package]\nversion = \"0.1.0\"\n";
        assert!(parse_manifest(missing_name).is_err());
    }

    #[test]
    fn parses_dev_cranelift_and_release_pgo_backend() {
        let toml = r#"
[package]
name = "fast-bag"

[profile.dev]
codegen-backend = "cranelift"

[profile.release]
pgo = true
backend = "llvm"
"#;
        let m = parse_manifest(toml).unwrap();
        assert_eq!(m.profile.dev.codegen_backend.as_deref(), Some("cranelift"));
        assert!(m.profile.release.pgo);
        assert_eq!(m.profile.release.backend, Some(BackendKind::Llvm));

        let rust_backend =
            "[package]\nname = \"r\"\n[profile.release]\npgo = false\nbackend = \"rust\"\n";
        let m2 = parse_manifest(rust_backend).unwrap();
        assert!(!m2.profile.release.pgo);
        assert_eq!(m2.profile.release.backend, Some(BackendKind::Rust));
    }

    #[test]
    fn rejects_invalid_profile_dev_and_release_fields() {
        assert!(parse_manifest("[profile.dev]\ncodegen-backend = \"gccjit\"\n").is_err());
        assert!(parse_manifest("[profile.dev]\ncodegen-backend = 123\n").is_err());
        assert!(parse_manifest("[profile.release]\npgo = \"yes\"\n").is_err());
        assert!(parse_manifest("[profile.release]\nbackend = \"c\"\n").is_err());
    }

    #[test]
    fn parses_rich_dependencies_and_generates_cargo_toml_lines() {
        let toml = r#"
[package]
name = "interop-demo"
version = "0.1.0"

[dependencies]
serde_json = "1.0"
serde = { version = "1.0", features = ["derive", "rc"], default-features = false, optional = false }
my_rust_lib = { path = "../my_rust_lib" }
foo = { git = "https://github.com/example/foo.git", branch = "main" }

[dependencies.shimmed_crate]
path = "../shimmed_crate"
shim = "shims/shimmed_crate.bagi"
features = ["fast"]

[dev-dependencies]
criterion = { version = "0.5", features = ["html_reports"] }
"#;
        let m = parse_manifest(toml).unwrap();
        assert_eq!(m.dependencies.len(), 5);
        assert_eq!(m.dev_dependencies.len(), 1);

        let sj = &m.dependencies["serde_json"];
        assert_eq!(sj.version.as_deref(), Some("1.0"));
        assert_eq!(
            sj.to_cargo_toml_line("serde_json", None),
            "serde_json = \"1.0\""
        );

        let serde = &m.dependencies["serde"];
        assert_eq!(serde.version.as_deref(), Some("1.0"));
        assert_eq!(serde.features, vec!["derive", "rc"]);
        assert_eq!(serde.default_features, Some(false));
        assert_eq!(serde.optional, Some(false));
        assert_eq!(
            serde.to_cargo_toml_line("serde", None),
            "serde = { version = \"1.0\", features = [\"derive\", \"rc\"], default-features = false, optional = false }"
        );

        let local = &m.dependencies["my_rust_lib"];
        assert_eq!(local.path.as_deref(), Some("../my_rust_lib"));
        assert_eq!(
            local.to_cargo_toml_line("my_rust_lib", None),
            "my_rust_lib = { path = \"../my_rust_lib\" }"
        );

        let git_dep = &m.dependencies["foo"];
        assert_eq!(
            git_dep.git.as_deref(),
            Some("https://github.com/example/foo.git")
        );
        assert_eq!(git_dep.branch.as_deref(), Some("main"));
        assert_eq!(
            git_dep.to_cargo_toml_line("foo", None),
            "foo = { git = \"https://github.com/example/foo.git\", branch = \"main\" }"
        );

        let shimmed = &m.dependencies["shimmed_crate"];
        assert_eq!(shimmed.path.as_deref(), Some("../shimmed_crate"));
        assert_eq!(
            shimmed.bagi_shim.as_deref(),
            Some("shims/shimmed_crate.bagi")
        );
        assert_eq!(shimmed.features, vec!["fast"]);
        // `.bagi` shim is Baguette-only and must not leak into Cargo.toml!
        let cargo_line = shimmed.to_cargo_toml_line("shimmed_crate", None);
        assert!(!cargo_line.contains("shim ="));
        assert!(!cargo_line.contains(".bagi"));
        assert!(cargo_line.contains("path = \"../shimmed_crate\""));
        assert!(cargo_line.contains("features = [\"fast\"]"));

        let crit = &m.dev_dependencies["criterion"];
        assert_eq!(crit.version.as_deref(), Some("0.5"));
        assert_eq!(crit.features, vec!["html_reports"]);
    }

    #[test]
    fn rejects_malformed_dependencies() {
        // Empty version string
        assert!(parse_manifest("[dependencies]\nfoo = \"\"\n").is_err());
        // Non-string/table value
        assert!(parse_manifest("[dependencies]\nfoo = 123\n").is_err());
        // Empty inline table
        assert!(parse_manifest("[dependencies]\nfoo = {}\n").is_err());
        // Missing version/path/git
        assert!(parse_manifest("[dependencies]\nfoo = { features = [\"a\"] }\n").is_err());
        // Unknown key
        assert!(
            parse_manifest("[dependencies]\nfoo = { version = \"1.0\", bogus = true }\n").is_err()
        );
        // `branch` without `git`
        assert!(
            parse_manifest("[dependencies]\nfoo = { version = \"1.0\", branch = \"main\" }\n")
                .is_err()
        );
        // Both `branch` and `tag`
        assert!(
            parse_manifest("[dependencies]\nfoo = { git = \"https://example.com/a.git\", branch = \"main\", tag = \"v1\" }\n")
                .is_err()
        );
        // Non-string feature element
        assert!(
            parse_manifest("[dependencies]\nfoo = { version = \"1.0\", features = [1] }\n")
                .is_err()
        );
        // Unclosed inline table
        assert!(parse_manifest("[dependencies]\nfoo = { version = \"1.0\"\n").is_err());
        // Unclosed features array
        assert!(
            parse_manifest("[dependencies]\nfoo = { version = \"1.0\", features = [\"a\" }\n")
                .is_err()
        );
    }
}

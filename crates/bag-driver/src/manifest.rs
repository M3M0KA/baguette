//! Zero-dependency `bag.toml` manifest parser and project discovery.

use std::collections::BTreeMap;
use std::env;
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};
use std::str::FromStr;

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

/// External Rust crate dependency declared under `[dependencies]` in `bag.toml` (Lane 8 hook).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DependencySpec {
    pub version: Option<String>,
    pub path: Option<String>,
    pub features: Vec<String>,
    pub default_features: Option<bool>,
    pub bagi_shim: Option<String>,
}

/// Parsed `bag.toml` project manifest.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BagManifest {
    pub package: PackageConfig,
    pub profile: ProfileConfig,
    pub dependencies: BTreeMap<String, DependencySpec>,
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
}

impl TomlValue {
    fn as_str_like(&self) -> Option<String> {
        match self {
            TomlValue::Str(s) => Some(s.clone()),
            TomlValue::Int(i) => Some(i.to_string()),
            TomlValue::Bool(b) => Some(b.to_string()),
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
            return Err(format!("line {line_num}: expected `key = value`, found `{line}`"));
        };
        let key = parse_key(raw_key)
            .ok_or_else(|| format!("line {line_num}: invalid key `{raw_key}`"))?;
        let val = parse_value(raw_val.trim())
            .map_err(|e| format!("line {line_num}: {e}"))?;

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
                    if !matches!(
                        backend.as_str(),
                        "cranelift" | "llvm" | "rust" | "default"
                    ) {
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
                        TomlValue::Int(_) => {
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
            "dependencies" => {
                // Phase M6-0 basic string version hook; Lane 8 (`crate-interop`) extends with inline tables.
                if let TomlValue::Str(ver) = val {
                    manifest.dependencies.insert(
                        key,
                        DependencySpec {
                            version: Some(ver),
                            ..DependencySpec::default()
                        },
                    );
                }
            }
            "" => {
                return Err(format!(
                    "line {line_num}: key `{key}` must appear inside a `[section]`"
                ));
            }
            _ => {}
        }
    }

    if saw_package_section && !saw_package_name {
        return Err("missing required `name` in `[package]`".to_owned());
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
    let idx = line.find('=')?;
    Some((line[..idx].trim(), line[idx + 1..].trim()))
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
        assert_eq!(
            m.profile.dev.codegen_backend.as_deref(),
            Some("cranelift")
        );
        assert!(m.profile.release.pgo);
        assert_eq!(m.profile.release.backend, Some(BackendKind::Llvm));

        let rust_backend = "[package]\nname = \"r\"\n[profile.release]\npgo = false\nbackend = \"rust\"\n";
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
}

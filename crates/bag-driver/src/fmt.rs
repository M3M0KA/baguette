//! Directory walking and formatting integration (`bag fmt`).

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use bag_fmt::{format_source, FormatOptions};
use bag_span::SourceMap;
use bag_token::BlockStyle;

use crate::manifest::{find_manifest_upwards, load_manifest};

/// Options controlling `bag fmt` execution across files and directories.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FmtCliOptions {
    /// Explicit `--style` override; when `None`, falls back to `bag.toml` `package.style`,
    /// and otherwise preserves each file's detected style.
    pub style: Option<BlockStyle>,
    /// Use `\t` instead of spaces for indentation.
    pub use_tabs: bool,
    /// Spaces per indentation level when `use_tabs` is `false`.
    pub indent_width: usize,
    /// Emit or update `#! style:` pragma at the top of formatted files.
    pub emit_style_pragma: bool,
    /// Check formatting without writing changes; fail if any file needs formatting.
    pub check: bool,
}

impl Default for FmtCliOptions {
    fn default() -> Self {
        Self {
            style: None,
            use_tabs: false,
            indent_width: 4,
            emit_style_pragma: false,
            check: false,
        }
    }
}

/// Summary produced by [`format_paths`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FmtReport {
    pub total_files: usize,
    pub changed_files: Vec<PathBuf>,
    pub unformatted_files: Vec<PathBuf>,
    pub error_files: Vec<(PathBuf, String)>,
}

impl FmtReport {
    /// Returns `true` if no syntax/parse errors occurred and (in `--check` mode) all files are formatted.
    pub fn is_ok(&self) -> bool {
        self.error_files.is_empty() && self.unformatted_files.is_empty()
    }
}

/// Recursively collects `.bag` files from explicit files or directories, skipping build/VCS dirs.
pub fn collect_bag_files(paths: &[PathBuf]) -> Result<Vec<PathBuf>, String> {
    let mut collected = Vec::new();
    for path in paths {
        if !path.exists() {
            return Err(format!("path does not exist: `{}`", path.display()));
        }
        if path.is_file() {
            collected.push(path.clone());
        } else if path.is_dir() {
            walk_bag_dir(path, &mut collected)?;
        } else {
            return Err(format!("unsupported path type: `{}`", path.display()));
        }
    }

    collected.sort();
    let mut seen = HashSet::new();
    let mut unique = Vec::with_capacity(collected.len());
    for p in collected {
        let key = fs::canonicalize(&p).unwrap_or_else(|_| p.clone());
        if seen.insert(key) {
            unique.push(p);
        }
    }
    Ok(unique)
}

fn walk_bag_dir(dir: &Path, out: &mut Vec<PathBuf>) -> Result<(), String> {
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
            walk_bag_dir(&path, out)?;
        } else if path.extension().and_then(|s| s.to_str()) == Some("bag") {
            out.push(path);
        }
    }
    Ok(())
}

/// Formats or checks all `.bag` files resolved from `paths` according to `opts`.
pub fn format_paths(paths: &[PathBuf], opts: &FmtCliOptions) -> Result<FmtReport, String> {
    let files = collect_bag_files(paths)?;
    let mut report = FmtReport {
        total_files: files.len(),
        ..FmtReport::default()
    };
    let mut manifest_style_cache: HashMap<PathBuf, Option<BlockStyle>> = HashMap::new();

    for path in files {
        let effective_style = match opts.style {
            Some(style) => Some(style),
            None => lookup_project_style(&path, &mut manifest_style_cache)?,
        };

        let source = fs::read_to_string(&path)
            .map_err(|e| format!("failed to read `{}`: {e}", path.display()))?;
        let display_name = path.to_string_lossy().replace('\\', "/");

        let fmt_opts = FormatOptions {
            style: effective_style,
            indent_width: opts.indent_width,
            use_tabs: opts.use_tabs,
            emit_style_pragma: opts.emit_style_pragma,
        };
        let out = format_source(&source, &display_name, &fmt_opts);

        if out.diagnostics.has_errors() {
            let mut sm = SourceMap::new();
            sm.add_file(&display_name, &source);
            let rendered = out.diagnostics.render_all(&sm);
            report.error_files.push((path, rendered));
            continue;
        }

        if out.changed {
            if opts.check {
                report.unformatted_files.push(path);
            } else {
                fs::write(&path, &out.formatted)
                    .map_err(|e| format!("failed to write `{}`: {e}", path.display()))?;
                report.changed_files.push(path);
            }
        }
    }

    Ok(report)
}

fn lookup_project_style(
    file: &Path,
    cache: &mut HashMap<PathBuf, Option<BlockStyle>>,
) -> Result<Option<BlockStyle>, String> {
    let parent = file
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let Some(manifest_path) = find_manifest_upwards(parent) else {
        return Ok(None);
    };
    if let Some(cached) = cache.get(&manifest_path) {
        return Ok(*cached);
    }
    let manifest = load_manifest(&manifest_path)?;
    let style = manifest.package.style;
    cache.insert(manifest_path, style);
    Ok(style)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::env;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn unique_temp_dir(label: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        env::temp_dir().join(format!("bag-driver-fmt-{label}-{nanos}"))
    }

    #[test]
    fn collect_bag_files_skips_ignored_dirs_and_dedups() {
        let root = unique_temp_dir("walk");
        fs::create_dir_all(root.join("src")).unwrap();
        fs::create_dir_all(root.join("target/debug")).unwrap();
        fs::create_dir_all(root.join(".git/hooks")).unwrap();
        fs::create_dir_all(root.join(".worktrees/foo")).unwrap();

        let main_bag = root.join("src/main.bag");
        let helper_bag = root.join("helper.bag");
        fs::write(&main_bag, "def main():\n    pass\n").unwrap();
        fs::write(&helper_bag, "def helper():\n    pass\n").unwrap();
        fs::write(root.join("target/debug/ignored.bag"), "def x():\n    pass\n").unwrap();
        fs::write(root.join(".git/hooks/ignored.bag"), "def y():\n    pass\n").unwrap();
        fs::write(root.join(".worktrees/foo/ignored.bag"), "def z():\n    pass\n").unwrap();
        fs::write(root.join("README.md"), "not bag").unwrap();

        let files = collect_bag_files(&[root.clone(), main_bag.clone()]).unwrap();
        assert_eq!(files.len(), 2);
        assert!(files.iter().any(|p| p.ends_with("helper.bag")));
        assert!(files.iter().any(|p| p.ends_with("main.bag")));

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn format_paths_errors_on_missing_path() {
        let missing = PathBuf::from("nonexistent_bag_dir_or_file_12345.bag");
        assert!(format_paths(&[missing], &FmtCliOptions::default()).is_err());
    }

    #[test]
    fn format_paths_resolves_manifest_style_and_runs_check_mode() {
        let root = unique_temp_dir("manifest-style");
        fs::create_dir_all(root.join("src")).unwrap();
        fs::write(
            root.join("bag.toml"),
            "[package]\nname = \"fmt_proj\"\nstyle = \"braces\"\n",
        )
        .unwrap();
        let main_bag = root.join("src/main.bag");
        fs::write(&main_bag, "def main() {\n    pass\n}\n").unwrap();

        let report = format_paths(
            std::slice::from_ref(&root),
            &FmtCliOptions {
                style: None,
                check: true,
                ..FmtCliOptions::default()
            },
        )
        .unwrap();
        assert_eq!(report.total_files, 1);
        assert!(report.is_ok());

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn format_paths_check_passes_on_crlf_formatted_file() {
        let root = unique_temp_dir("crlf-check");
        fs::create_dir_all(&root).unwrap();
        let main_bag = root.join("crlf.bag");
        fs::write(&main_bag, "def main():\r\n    pass\r\n").unwrap();

        let report = format_paths(
            std::slice::from_ref(&main_bag),
            &FmtCliOptions {
                check: true,
                ..FmtCliOptions::default()
            },
        )
        .unwrap();
        assert_eq!(report.total_files, 1);
        assert!(
            report.is_ok(),
            "CRLF-only differences must pass `bag fmt --check`: unformatted={:?}",
            report.unformatted_files
        );

        let _ = fs::remove_dir_all(&root);
    }
}

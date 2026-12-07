//! Conformance test discovery, directive parsing, and execution harness for `tests/spec/**/*.bag`.

use std::fs;
use std::path::{Path, PathBuf};

use bag_diag::LintKind;
use bag_driver::{compile_source, CompileOptions};

/// Parsed directive header from a `.bag` spec test file.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SpecHeader {
    /// Expected stdout lines (`//! stdout: <line>`).
    pub expected_stdout: Vec<String>,
    /// Expected error diagnostic codes (`//! error: E0001`).
    pub expected_errors: Vec<String>,
    /// Expected lint names (`//! lint: implicit-clone`).
    pub expected_lints: Vec<LintKind>,
    /// Whether this spec test is marked pending (`//! pending` or `//! pending: reason`).
    pub pending: Option<String>,
    /// Whether to compile under `--strict` (`//! strict`).
    pub strict: bool,
}

/// Discovered spec test case on disk.
#[derive(Clone, Debug)]
pub struct SpecCase {
    pub path: PathBuf,
    pub source: String,
    pub header: SpecHeader,
}

/// Outcome of running a single [`SpecCase`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SpecOutcome {
    Passed,
    Pending(String),
    Failed(String),
}

/// Aggregated report for a spec suite run.
#[derive(Clone, Debug, Default)]
pub struct SuiteReport {
    pub passed: usize,
    pub pending: usize,
    pub failed: Vec<(PathBuf, String)>,
}

impl SuiteReport {
    pub fn total(&self) -> usize {
        self.passed + self.pending + self.failed.len()
    }

    pub fn is_ok(&self) -> bool {
        self.failed.is_empty()
    }
}

/// Parses leading `//! ...` directive headers from a `.bag` test source string.
pub fn parse_header(source: &str) -> Result<SpecHeader, String> {
    let mut header = SpecHeader::default();
    for (idx, raw_line) in source.lines().enumerate() {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }
        let Some(rest) = line.strip_prefix("//!") else {
            // Stop scanning directives at the first non-directive line (allows `#!` pragmas too).
            if line.starts_with("#!") {
                continue;
            }
            break;
        };
        let directive = rest.trim();
        if let Some(val) = directive.strip_prefix("stdout:") {
            header.expected_stdout.push(val.trim_start().to_owned());
        } else if let Some(val) = directive.strip_prefix("error:") {
            let code = val.trim();
            if code.is_empty() {
                return Err(format!("line {}: empty `//! error:` directive", idx + 1));
            }
            header.expected_errors.push(code.to_owned());
        } else if let Some(val) = directive.strip_prefix("lint:") {
            let name = val.trim();
            let kind: LintKind = name
                .parse()
                .map_err(|_| format!("line {}: unknown lint `{name}`", idx + 1))?;
            header.expected_lints.push(kind);
        } else if directive == "pending" {
            header.pending = Some("marked pending".to_owned());
        } else if let Some(reason) = directive.strip_prefix("pending:") {
            header.pending = Some(reason.trim().to_owned());
        } else if directive == "strict" {
            header.strict = true;
        } else {
            return Err(format!(
                "line {}: unknown spec directive `//! {directive}`",
                idx + 1
            ));
        }
    }
    Ok(header)
}

/// Recursively discovers all `.bag` spec files under `root`, sorted deterministically by path.
pub fn discover_specs(root: &Path) -> Result<Vec<SpecCase>, String> {
    let mut paths = Vec::new();
    collect_bag_files(root, &mut paths)?;
    paths.sort();

    let mut cases = Vec::with_capacity(paths.len());
    for path in paths {
        let source = fs::read_to_string(&path)
            .map_err(|e| format!("failed to read {}: {e}", path.display()))?;
        let header =
            parse_header(&source).map_err(|e| format!("{}: {e}", path.display()))?;
        cases.push(SpecCase {
            path,
            source,
            header,
        });
    }
    Ok(cases)
}

fn collect_bag_files(dir: &Path, out: &mut Vec<PathBuf>) -> Result<(), String> {
    let entries = fs::read_dir(dir)
        .map_err(|e| format!("failed to read directory {}: {e}", dir.display()))?;
    for entry in entries {
        let entry = entry.map_err(|e| format!("dir entry error in {}: {e}", dir.display()))?;
        let path = entry.path();
        if path.is_dir() {
            collect_bag_files(&path, out)?;
        } else if path.extension().and_then(|s| s.to_str()) == Some("bag") {
            out.push(path);
        }
    }
    Ok(())
}

/// Executes a single [`SpecCase`], skipping it if marked `//! pending`.
pub fn run_case(case: &SpecCase) -> SpecOutcome {
    if let Some(reason) = &case.header.pending {
        return SpecOutcome::Pending(reason.clone());
    }

    let name = case.path.to_string_lossy().replace('\\', "/");
    let result = compile_source(
        &name,
        &case.source,
        &CompileOptions {
            strict: case.header.strict,
            ..CompileOptions::default()
        },
    );

    let actual_errors: Vec<String> = result
        .diagnostics
        .diagnostics()
        .iter()
        .filter(|d| d.severity == bag_diag::Severity::Error)
        .filter_map(|d| d.code.map(|c| c.as_str().to_owned()))
        .collect();

    let actual_lints: Vec<LintKind> = result
        .diagnostics
        .diagnostics()
        .iter()
        .filter_map(|d| d.lint)
        .collect();

    for expected in &case.header.expected_errors {
        if !actual_errors.iter().any(|e| e == expected) {
            return SpecOutcome::Failed(format!(
                "expected error `{expected}`, got errors {actual_errors:?}\n{}",
                result.diagnostics.render_all(&result.sources)
            ));
        }
    }

    if case.header.expected_errors.is_empty() && !actual_errors.is_empty() {
        return SpecOutcome::Failed(format!(
            "unexpected compilation errors:\n{}",
            result.diagnostics.render_all(&result.sources)
        ));
    }

    for expected_lint in &case.header.expected_lints {
        if !actual_lints.contains(expected_lint) {
            return SpecOutcome::Failed(format!(
                "expected lint `{expected_lint}`, got lints {actual_lints:?}"
            ));
        }
    }

    // Active stdout execution will be hooked into `bag-driver` runtime execution once Lane E + F land.
    if !case.header.expected_stdout.is_empty() {
        return SpecOutcome::Failed(
            "active `//! stdout:` execution requires Lane E+F runtime execution (mark `//! pending` until M1)"
                .to_owned(),
        );
    }

    SpecOutcome::Passed
}

/// Discovers and runs every spec file under `root`.
pub fn run_suite(root: &Path) -> Result<SuiteReport, String> {
    let cases = discover_specs(root)?;
    let mut report = SuiteReport::default();

    for case in cases {
        match run_case(&case) {
            SpecOutcome::Passed => report.passed += 1,
            SpecOutcome::Pending(_) => report.pending += 1,
            SpecOutcome::Failed(msg) => report.failed.push((case.path, msg)),
        }
    }

    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_all_supported_directives() {
        let src = "\
//! stdout: hello
//! stdout: world
//! error: E0001
//! lint: implicit-clone
//! lint: implicit-pointer
//! strict
//! pending: awaiting M1
def main():
    pass
";
        let header = parse_header(src).unwrap();
        assert_eq!(header.expected_stdout, vec!["hello", "world"]);
        assert_eq!(header.expected_errors, vec!["E0001"]);
        assert_eq!(
            header.expected_lints,
            vec![LintKind::ImplicitClone, LintKind::ImplicitPointer]
        );
        assert!(header.strict);
        assert_eq!(header.pending.as_deref(), Some("awaiting M1"));
    }

    #[test]
    fn pending_case_is_skipped_cleanly() {
        let case = SpecCase {
            path: PathBuf::from("tests/spec/m1/hello.bag"),
            source: "//! pending\n//! stdout: hi\ndef main():\n    print(\"hi\")\n".into(),
            header: parse_header("//! pending\n//! stdout: hi\n").unwrap(),
        };
        assert!(matches!(run_case(&case), SpecOutcome::Pending(_)));
    }
}

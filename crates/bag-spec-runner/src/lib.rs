//! Conformance test discovery, directive parsing, and execution harness for `tests/spec/**/*.bag`.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

use bag_diag::LintKind;
use bag_driver::{
    compile_source, default_std_cache_dir, ensure_bag_std_rlib, find_bag_std_src_dir,
    CodegenConfig, CompileOptions,
};
use bag_token::BlockStyle;

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Parsed directive header from a `.bag` spec test file.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SpecHeader {
    /// Expected stdout lines (`//! stdout: <line>`).
    pub expected_stdout: Vec<String>,
    /// Expected error diagnostic codes (`//! error: E0001`).
    pub expected_errors: Vec<String>,
    /// Expected lint kinds (`//! lint: implicit-clone` or `//! lint: L0001`).
    pub expected_lints: Vec<LintKind>,
    /// Whether this spec test is marked pending (`//! pending` or `//! pending: reason`).
    pub pending: Option<String>,
    /// Whether to compile under `--strict` (`//! strict`).
    pub strict: bool,
    /// Optional project default block style (`//! style: indent | braces`).
    pub project_style: Option<BlockStyle>,
    /// Substrings that must appear in the generated `.bagi` interface (`//! bagi-contains: <substr>`).
    pub bagi_contains: Vec<String>,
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

fn parse_lint_specifier(raw: &str) -> Option<LintKind> {
    let trimmed = raw.trim();
    if let Ok(kind) = trimmed.parse::<LintKind>() {
        return Some(kind);
    }
    match trimmed {
        "L0001" => Some(LintKind::ImplicitClone),
        "L0002" => Some(LintKind::ImplicitPointer),
        "L0003" => Some(LintKind::MissingPubTypes),
        "L0004" => Some(LintKind::StyleMismatch),
        _ => None,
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
            let kind = parse_lint_specifier(name)
                .ok_or_else(|| format!("line {}: unknown lint `{name}`", idx + 1))?;
            header.expected_lints.push(kind);
        } else if directive == "pending" {
            header.pending = Some("marked pending".to_owned());
        } else if let Some(reason) = directive.strip_prefix("pending:") {
            header.pending = Some(reason.trim().to_owned());
        } else if directive == "strict" {
            header.strict = true;
        } else if let Some(val) = directive.strip_prefix("style:") {
            let style_str = val.trim();
            let style: BlockStyle = style_str
                .parse()
                .map_err(|_| format!("line {}: unknown style `{style_str}`", idx + 1))?;
            header.project_style = Some(style);
        } else if let Some(val) = directive.strip_prefix("bagi-contains:") {
            let substr = val.trim();
            if substr.is_empty() {
                return Err(format!(
                    "line {}: empty `//! bagi-contains:` directive",
                    idx + 1
                ));
            }
            header.bagi_contains.push(substr.to_owned());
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
        let header = parse_header(&source).map_err(|e| format!("{}: {e}", path.display()))?;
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

struct TempDirGuard {
    path: PathBuf,
}

impl TempDirGuard {
    fn new(prefix: &str) -> Result<Self, String> {
        let id = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let pid = std::process::id();
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let path = std::env::temp_dir().join(format!("{prefix}_{pid}_{nanos}_{id}"));
        fs::create_dir_all(&path)
            .map_err(|e| format!("failed to create temp dir {}: {e}", path.display()))?;
        Ok(Self { path })
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

/// Compiles `rust_source` with `rustc` in a temporary directory, executes the binary,
/// and returns its stdout lines (with `\r\n` normalized to `\n`).
pub fn compile_and_run_rust(rust_source: &str) -> Result<Vec<String>, String> {
    compile_and_run_rust_with_externs(rust_source, &[])
}

/// Compiles `rust_source` with optional `--extern <name>=<rlib>` arguments, executes the binary,
/// and returns its stdout lines (with `\r\n` normalized to `\n`).
pub fn compile_and_run_rust_with_externs(
    rust_source: &str,
    externs: &[(String, PathBuf)],
) -> Result<Vec<String>, String> {
    let temp = TempDirGuard::new("bag_spec_run")?;
    let rs_path = temp.path.join("main.rs");
    let exe_name = format!("main{}", std::env::consts::EXE_SUFFIX);
    let exe_path = temp.path.join(exe_name);

    fs::write(&rs_path, rust_source)
        .map_err(|e| format!("failed to write {}: {e}", rs_path.display()))?;

    let mut cmd = Command::new("rustc");
    cmd.arg("--edition")
        .arg("2021")
        .arg(&rs_path)
        .arg("-o")
        .arg(&exe_path);
    for (crate_name, rlib_path) in externs {
        cmd.arg("--extern")
            .arg(format!("{crate_name}={}", rlib_path.display()));
    }
    let rustc_out = cmd
        .output()
        .map_err(|e| format!("failed to invoke `rustc`: {e}"))?;

    if !rustc_out.status.success() {
        let stderr = String::from_utf8_lossy(&rustc_out.stderr);
        return Err(format!("`rustc` failed:\n{stderr}"));
    }

    let run_out = Command::new(&exe_path)
        .output()
        .map_err(|e| format!("failed to execute {}: {e}", exe_path.display()))?;

    if !run_out.status.success() {
        let stderr = String::from_utf8_lossy(&run_out.stderr);
        return Err(format!(
            "compiled binary exited with status {}:\n{stderr}",
            run_out.status
        ));
    }

    let stdout = String::from_utf8_lossy(&run_out.stdout).replace("\r\n", "\n");
    let lines = stdout.lines().map(str::to_owned).collect();
    Ok(lines)
}

/// Executes a single [`SpecCase`], skipping it if marked `//! pending`.
pub fn run_case(case: &SpecCase) -> SpecOutcome {
    if let Some(reason) = &case.header.pending {
        return SpecOutcome::Pending(reason.clone());
    }

    let use_extern_bag_std = find_bag_std_src_dir().is_some();
    let externs: Vec<(String, PathBuf)> = if use_extern_bag_std {
        match ensure_bag_std_rlib(&default_std_cache_dir(), false) {
            Ok(rlib) => vec![("bag_std".to_owned(), rlib)],
            Err(err) => return SpecOutcome::Failed(err),
        }
    } else {
        Vec::new()
    };

    let name = case.path.to_string_lossy().replace('\\', "/");
    let mut result = compile_source(
        &name,
        &case.source,
        &CompileOptions {
            strict: case.header.strict,
            project_style: case.header.project_style,
            codegen: CodegenConfig {
                link_extern_bag_std: use_extern_bag_std,
                ..CodegenConfig::default()
            },
        },
    );

    if !result.diagnostics.has_errors()
        && !case.header.expected_errors.is_empty()
        && !result.codegen.rust_source.trim().is_empty()
    {
        if let Ok(temp) = TempDirGuard::new("bag_spec_err") {
            let exe_name = if cfg!(windows) { "main.exe" } else { "main" };
            let exe_path = temp.path.join(exe_name);
            let rustc_args = bag_driver::rustc_flags_for(false, None);
            let _ = bag_driver::compile_rust_with_rustc(
                &result.codegen.rust_source,
                &exe_path,
                &rustc_args,
                &result.span_table,
                &mut result.diagnostics,
                Some(&temp.path),
                &externs,
            );
        }
    }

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
                "expected lint `{expected_lint}` ({}), got lints {actual_lints:?}",
                expected_lint.code()
            ));
        }
    }

    if !case.header.bagi_contains.is_empty() {
        let bagi_text = result.interface.to_string();
        for substr in &case.header.bagi_contains {
            if !bagi_text.contains(substr) {
                return SpecOutcome::Failed(format!(
                    "expected `.bagi` interface to contain `{substr}`, got:\n{bagi_text}"
                ));
            }
        }
    }

    if !case.header.expected_stdout.is_empty() {
        let rust_src = result.codegen.rust_source.trim();
        if rust_src.is_empty() {
            return SpecOutcome::Failed(
                "expected stdout, but codegen emitted empty Rust source".to_owned(),
            );
        }
        match compile_and_run_rust_with_externs(&result.codegen.rust_source, &externs) {
            Ok(actual_lines) => {
                if actual_lines != case.header.expected_stdout {
                    return SpecOutcome::Failed(format!(
                        "stdout mismatch:\n  expected: {:?}\n  actual:   {:?}",
                        case.header.expected_stdout, actual_lines
                    ));
                }
            }
            Err(err) => return SpecOutcome::Failed(err),
        }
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
//! lint: L0002
//! strict
//! style: braces
//! bagi-contains: pub fn add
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
        assert_eq!(header.project_style, Some(BlockStyle::Braces));
        assert_eq!(header.bagi_contains, vec!["pub fn add"]);
        assert_eq!(header.pending.as_deref(), Some("awaiting M1"));
    }

    #[test]
    fn rejects_invalid_directives() {
        assert!(parse_header("//! unknown-directive\n").is_err());
        assert!(parse_header("//! error:\n").is_err());
        assert!(parse_header("//! lint: L9999\n").is_err());
        assert!(parse_header("//! style: tabs\n").is_err());
        assert!(parse_header("//! bagi-contains:\n").is_err());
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

    #[test]
    fn compile_and_run_rust_verifies_stdout() {
        let rust_src = r#"
fn main() {
    println!("line one");
    println!("42");
}
"#;
        let lines = compile_and_run_rust(rust_src).expect("rustc should compile and run");
        assert_eq!(lines, vec!["line one", "42"]);
    }

    #[test]
    fn active_case_runs_pipeline_when_no_stdout_required() {
        let case = SpecCase {
            path: PathBuf::from("tests/spec/active_ok.bag"),
            source: "def main():\n    pass\n".into(),
            header: SpecHeader::default(),
        };
        assert_eq!(run_case(&case), SpecOutcome::Passed);
    }

    #[test]
    fn strict_lint_promotion_requires_expected_error_code() {
        let mut diags = bag_diag::DiagnosticBag::with_strict(true);
        diags.emit(bag_diag::Diagnostic::lint(
            LintKind::ImplicitClone,
            "implicit clone inserted",
        ));
        assert!(diags.has_errors());
        let error_codes: Vec<&str> = diags
            .diagnostics()
            .iter()
            .filter(|d| d.severity == bag_diag::Severity::Error)
            .filter_map(|d| d.code.map(|c| c.as_str()))
            .collect();
        assert_eq!(error_codes, vec!["L0001"]);

        // Without `//! error: L0001`, strict mode rejects promoted lints as unexpected errors;
        // with `//! error: L0001` + `//! lint: L0001`, both checks are satisfied.
        let header_with_err =
            parse_header("//! strict\n//! lint: L0001\n//! error: L0001\n").unwrap();
        assert!(header_with_err.strict);
        assert_eq!(
            header_with_err.expected_lints,
            vec![LintKind::ImplicitClone]
        );
        assert_eq!(header_with_err.expected_errors, vec!["L0001"]);

        let header_without_err = parse_header("//! strict\n//! lint: L0001\n").unwrap();
        assert!(header_without_err.expected_errors.is_empty());
    }
}

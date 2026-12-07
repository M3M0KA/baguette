use std::path::PathBuf;

use bag_spec_runner::run_suite;

#[test]
fn conformance_spec_suite() {
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let spec_root = manifest_dir
        .parent()
        .and_then(|p| p.parent())
        .expect("workspace root")
        .join("tests")
        .join("spec");

    let report = run_suite(&spec_root).expect("failed to discover spec tests");
    assert!(
        report.total() >= 8,
        "expected at least 8 initial spec tests in {}, found {}",
        spec_root.display(),
        report.total()
    );

    if !report.is_ok() {
        let mut details = String::new();
        for (path, err) in &report.failed {
            details.push_str(&format!("\n--- {} ---\n{err}\n", path.display()));
        }
        panic!(
            "spec suite failed ({} passed, {} pending, {} failed):{details}",
            report.passed,
            report.pending,
            report.failed.len()
        );
    }
}

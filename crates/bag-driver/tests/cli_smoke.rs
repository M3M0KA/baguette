use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

struct TempDirGuard {
    path: PathBuf,
}

impl TempDirGuard {
    fn new(label: &str) -> Self {
        let pid = std::process::id();
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let path = env::temp_dir().join(format!("bag-cli-smoke-{label}-{pid}-{nanos}-{seq}"));
        fs::create_dir_all(&path).expect("create cli smoke temp dir");
        Self { path }
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn recursion_fib_path() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("tests")
        .join("spec")
        .join("m1_basics")
        .join("recursion_fib.bag")
}

#[test]
fn bag_binary_version_and_help() {
    let bin = env!("CARGO_BIN_EXE_bag");

    let ver = Command::new(bin).arg("--version").output().unwrap();
    assert!(ver.status.success());
    let ver_stdout = String::from_utf8_lossy(&ver.stdout);
    assert!(ver_stdout.trim().starts_with("bag "));

    let help = Command::new(bin).arg("--help").output().unwrap();
    assert!(help.status.success());
    let help_stdout = String::from_utf8_lossy(&help.stdout);
    assert!(help_stdout.contains("Usage: bag <command>"));
    assert!(help_stdout.contains("build"));
    assert!(help_stdout.contains("run"));
    assert!(help_stdout.contains("check"));
    assert!(help_stdout.contains("explain"));
    assert!(help_stdout.contains("test"));
    assert!(help_stdout.contains("fmt"));
    assert!(help_stdout.contains("lsp"));
    assert!(help_stdout.contains("pgo"));
    assert!(help_stdout.contains("--backend"));
    assert!(help_stdout.contains("--emit-llvm-ir"));
    assert!(help_stdout.contains("--cranelift"));
    assert!(help_stdout.contains("--pgo-generate"));
    assert!(help_stdout.contains("--pgo-use"));
}

#[test]
fn bag_check_strict_fails_on_style_mismatch() {
    let guard = TempDirGuard::new("strict-style");
    let dir = &guard.path;
    fs::create_dir_all(dir.join("src")).unwrap();
    fs::write(
        dir.join("bag.toml"),
        "[package]\nname = \"mismatch\"\nstyle = \"braces\"\n",
    )
    .unwrap();
    fs::write(dir.join("src/main.bag"), "def main():\n    pass\n").unwrap();

    let bin = env!("CARGO_BIN_EXE_bag");

    let non_strict = Command::new(bin).arg("check").arg(dir).output().unwrap();
    assert!(non_strict.status.success());
    assert!(String::from_utf8_lossy(&non_strict.stderr).contains("L0004"));

    let strict = Command::new(bin)
        .arg("check")
        .arg(dir)
        .arg("--strict")
        .output()
        .unwrap();
    assert!(!strict.status.success());
    assert!(String::from_utf8_lossy(&strict.stderr).contains("L0004"));
}

#[test]
fn bag_cli_rust_emit_llvm_ir_and_pgo_generate_end_to_end() {
    let bin = env!("CARGO_BIN_EXE_bag");
    let guard = TempDirGuard::new("rust-ir-pgo");
    let dir = &guard.path;
    fs::create_dir_all(dir).unwrap();
    let fib = dir.join("recursion_fib.bag");
    fs::copy(recursion_fib_path(), &fib).unwrap();

    let out_bin = dir.join("fib_rust");
    let build_ir = Command::new(bin)
        .arg("build")
        .arg(&fib)
        .args(["--backend", "rust", "--emit-llvm-ir", "-o"])
        .arg(&out_bin)
        .output()
        .unwrap();
    assert!(
        build_ir.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&build_ir.stderr)
    );
    let ll_file = dir.join("fib_rust.ll");
    assert!(
        ll_file.is_file(),
        "expected `{}` to exist",
        ll_file.display()
    );
    let ir_text = fs::read_to_string(&ll_file).unwrap();
    assert!(ir_text.contains("define "));

    let pgo_dir = dir.join("profraw");
    let pgo_bin = dir.join("fib_pgo");
    let build_pgo = Command::new(bin)
        .arg("build")
        .arg(&fib)
        .arg(format!("--pgo-generate={}", pgo_dir.display()))
        .arg("-o")
        .arg(&pgo_bin)
        .output()
        .unwrap();
    assert!(
        build_pgo.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&build_pgo.stderr)
    );

    let exe = bag_driver::normalize_exe_path(pgo_bin);
    let run_pgo = Command::new(&exe).output().unwrap();
    assert!(run_pgo.status.success());
    let stdout = String::from_utf8_lossy(&run_pgo.stdout).replace("\r\n", "\n");
    assert_eq!(stdout, "0\n1\n55\n");
    let has_profraw = fs::read_dir(&pgo_dir)
        .unwrap()
        .filter_map(Result::ok)
        .any(|e| e.path().extension().and_then(|x| x.to_str()) == Some("profraw"));
    assert!(
        has_profraw,
        "expected .profraw file in {}",
        pgo_dir.display()
    );
}

#[test]
fn bag_cli_llvm_backend_cranelift_fmt_and_lsp_smoke() {
    let bin = env!("CARGO_BIN_EXE_bag");
    let guard = TempDirGuard::new("m5-tools");
    let dir = &guard.path;
    fs::create_dir_all(dir.join("src")).unwrap();
    fs::write(
        dir.join("bag.toml"),
        "[package]\nname = \"smoke\"\nstyle = \"indent\"\n",
    )
    .unwrap();
    fs::write(dir.join("src/main.bag"), "def main():\n    pass\n").unwrap();

    let fib = dir.join("recursion_fib.bag");
    fs::copy(recursion_fib_path(), &fib).unwrap();

    // `bag build --backend llvm --emit-llvm-ir`
    let llvm_out = dir.join("out.ll");
    let llvm_cmd = Command::new(bin)
        .arg("build")
        .arg(&fib)
        .args(["--backend", "llvm", "--emit-llvm-ir", "-o"])
        .arg(&llvm_out)
        .output()
        .unwrap();
    assert!(
        llvm_cmd.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&llvm_cmd.stderr)
    );
    assert!(llvm_out.is_file());

    // `bag check --backend llvm`
    let check_llvm = Command::new(bin)
        .arg("check")
        .arg(&fib)
        .args(["--backend", "llvm"])
        .output()
        .unwrap();
    assert!(check_llvm.status.success());

    // `bag build --cranelift`
    let cl_cmd = Command::new(bin)
        .arg("build")
        .arg(dir)
        .arg("--cranelift")
        .arg("-o")
        .arg(dir.join("cl_bin"))
        .output()
        .unwrap();
    assert!(
        cl_cmd.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&cl_cmd.stderr)
    );

    // `bag fmt --check`
    let fmt_cmd = Command::new(bin)
        .arg("fmt")
        .arg(dir)
        .arg("--check")
        .output()
        .unwrap();
    assert!(
        fmt_cmd.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&fmt_cmd.stderr)
    );

    // `bag lsp` cleanly handles immediate EOF on stdin
    let lsp_child = Command::new(bin)
        .arg("lsp")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let lsp_out = lsp_child.wait_with_output().unwrap();
    assert!(
        lsp_out.status.success(),
        "bag lsp stderr: {}",
        String::from_utf8_lossy(&lsp_out.stderr)
    );

    // `bag pgo` subcommand smoke test
    let pgo_out = Command::new(bin)
        .arg("pgo")
        .arg(&fib)
        .arg("-o")
        .arg(dir.join("pgo_final"))
        .args(["--", "workload-arg"])
        .output()
        .unwrap();
    let assert_preserved_guidance = |stderr: &str| {
        assert!(
            stderr.contains("rustup component add llvm-tools-preview"),
            "expected llvm-tools-preview hint, got:\n{stderr}"
        );
        if let Some(after) = stderr.split("preserved in `").nth(1) {
            if let Some(prof_dir_str) = after.split('`').next() {
                let prof_dir_path = PathBuf::from(prof_dir_str);
                assert!(prof_dir_path.is_dir());
                let _ = fs::remove_dir_all(prof_dir_path.parent().unwrap_or(&prof_dir_path));
            }
        }
    };

    if bag_driver::discover_llvm_profdata().is_none() {
        assert!(!pgo_out.status.success());
        let stderr = String::from_utf8_lossy(&pgo_out.stderr);
        assert_preserved_guidance(&stderr);
    } else if bag_driver::discover_sysroot_llvm_profdata().is_none() && !pgo_out.status.success() {
        let stderr = String::from_utf8_lossy(&pgo_out.stderr);
        assert!(
            bag_driver::is_profdata_version_mismatch_error(&stderr),
            "bag pgo stderr: {stderr}"
        );
        assert_preserved_guidance(&stderr);
    } else {
        assert!(
            pgo_out.status.success(),
            "bag pgo stderr: {}",
            String::from_utf8_lossy(&pgo_out.stderr)
        );
    }
}

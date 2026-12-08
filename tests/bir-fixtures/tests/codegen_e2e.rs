//! End-to-end integration tests: BIR fixture -> `bag_codegen_rust::emit_rust` -> `rustc -D warnings`
//! -> execute compiled binary -> assert exact stdout & exit code 0.

use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

use bag_bir::BirModule;
use bag_codegen_rust::{emit_rust, CodegenConfig, CodegenOutput};
use bag_diag::DiagnosticBag;

static TEST_COUNTER: AtomicU64 = AtomicU64::new(0);

fn compile_and_run(name: &str, module: &BirModule, config: &CodegenConfig) -> (CodegenOutput, String) {
    let mut diags = DiagnosticBag::new();
    let out = emit_rust(module, config, &mut diags);
    assert!(
        !diags.has_errors(),
        "codegen emitted diagnostics for {name}: {:?}",
        diags.diagnostics()
    );

    let uniq = TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    let dir: PathBuf = std::env::temp_dir().join(format!("baguette_e2e_{pid}_{uniq}_{name}"));
    std::fs::create_dir_all(&dir).expect("create temp test dir");

    let rs_path = dir.join(format!("{name}.rs"));
    let bin_name = if cfg!(windows) {
        format!("{name}.exe")
    } else {
        name.to_owned()
    };
    let bin_path = dir.join(&bin_name);

    std::fs::write(&rs_path, &out.rust_source).expect("write generated .rs file");

    let rustc_out = Command::new("rustc")
        .arg("--edition=2021")
        .arg("-D")
        .arg("warnings")
        .arg(&rs_path)
        .arg("-o")
        .arg(&bin_path)
        .output()
        .expect("invoke rustc");

    if !rustc_out.status.success() {
        let stderr = String::from_utf8_lossy(&rustc_out.stderr);
        panic!(
            "rustc failed for `{name}` (status {:?}):\n--- STDERR ---\n{stderr}\n--- GENERATED RUST ---\n{}",
            rustc_out.status.code(),
            out.rust_source
        );
    }

    let run_out = Command::new(&bin_path)
        .output()
        .expect("execute compiled binary");

    // Clean up temp directory best-effort.
    let _ = std::fs::remove_dir_all(&dir);

    assert!(
        run_out.status.success(),
        "binary `{name}` exited with {:?}\nstderr: {}",
        run_out.status.code(),
        String::from_utf8_lossy(&run_out.stderr)
    );

    let stdout = String::from_utf8(run_out.stdout).expect("valid utf-8 stdout");
    (out, stdout)
}

#[test]
fn e2e_hello() {
    let module = bag_bir_fixtures::hello_module();
    let (_, stdout) = compile_and_run("hello", &module, &CodegenConfig::default());
    assert_eq!(stdout.trim_end(), "hello, baguette!");
}

#[test]
fn e2e_fib_10_equals_55() {
    let module = bag_bir_fixtures::fib_module();
    let (_, stdout) = compile_and_run("fib", &module, &CodegenConfig::default());
    assert_eq!(stdout.trim_end(), "55");
}

#[test]
fn e2e_struct_methods_and_deduplication() {
    let module = bag_bir_fixtures::struct_methods_module();
    let cfg = CodegenConfig {
        emit_line_directives: true,
        pretty: false,
        link_extern_bag_std: false,
        ..CodegenConfig::default()
    };
    let (out, stdout) = compile_and_run("struct_methods", &module, &cfg);
    assert_eq!(stdout.trim_end(), "42");
    // Verify methods were emitted inside `impl Counter` and NOT duplicated at top level.
    assert_eq!(out.rust_source.matches("pub fn inc(").count(), 1);
    assert_eq!(out.rust_source.matches("pub fn get(").count(), 1);
    // Verify source-map entries were recorded for non-dummy spans.
    assert!(
        !out.span_map.is_empty(),
        "expected non-empty span_map for struct_methods"
    );
    assert!(out.rust_source.contains("// @bag:0:20:40"));
}

#[test]
fn e2e_enum_match() {
    let module = bag_bir_fixtures::enum_match_module();
    let (_, stdout) = compile_and_run("enum_match", &module, &CodegenConfig::default());
    // Rect(6*7=42) + Square(5*5=25) + Point(0) = 67
    assert_eq!(stdout.trim_end(), "67");
}

#[test]
fn e2e_auto_clone() {
    let module = bag_bir_fixtures::auto_clone_module();
    let (out, stdout) = compile_and_run("auto_clone", &module, &CodegenConfig::default());
    assert!(out.rust_source.contains(".clone()"));
    let lines: Vec<&str> = stdout.lines().collect();
    assert_eq!(lines, vec!["baguette", "baguette"]);
}

#[test]
fn e2e_recursive_box_linked_list() {
    let module = bag_bir_fixtures::recursive_box_list_module();
    let (out, stdout) = compile_and_run("recursive_box_list", &module, &CodegenConfig::default());
    assert!(out.rust_source.contains("Option<Box<Node>>"));
    assert_eq!(stdout.trim_end(), "60");
}

#[test]
fn e2e_raises_and_try_propagate() {
    let module = bag_bir_fixtures::raises_try_module();
    let (out, stdout) = compile_and_run("raises_try", &module, &CodegenConfig::default());
    assert!(out.rust_source.contains("-> Result<(), MathErr>"));
    assert!(out.rust_source.contains("return Result::Err(MathErr::DivByZero);"));
    // 84 / 2 + 8 = 50
    assert_eq!(stdout.trim_end(), "50");
}

#[test]
fn e2e_arc_mutex_spawn() {
    let module = bag_bir_fixtures::arc_mutex_spawn_module();
    let (out, stdout) = compile_and_run("arc_mutex_spawn", &module, &CodegenConfig::default());
    assert!(out.rust_source.contains("Arc<Mutex<i32>>"));
    assert!(out.rust_source.contains("std::thread::spawn"));
    // 10 + 32 = 42
    assert_eq!(stdout.trim_end(), "42");
}

#[test]
fn e2e_kitchen_sink() {
    let module = bag_bir_fixtures::kitchen_sink_module();
    let (out, stdout) = compile_and_run("kitchen_sink", &module, &CodegenConfig::default());
    let lines: Vec<&str> = stdout.lines().collect();
    assert_eq!(lines, vec!["sum=10, combined=12, len=3", "42", "99"]);
    assert!(!out.span_map.is_empty());
}

#[test]
fn e2e_method_len_returns_i32() {
    let module = bag_bir_fixtures::method_len_i32_module();
    let (out, stdout) = compile_and_run("method_len_i32", &module, &CodegenConfig::default());
    assert!(out.rust_source.contains("bag_len("));
    // "alpha"(5) + "beta"(4) = 9, count = 2, "baguette" = 8
    assert_eq!(stdout.trim_end(), "9 2 8");
}

#[test]
fn e2e_try_except_result_block_iife() {
    let module = bag_bir_fixtures::try_except_block_module();
    let (out, stdout) = compile_and_run("try_except_block", &module, &CodegenConfig::default());
    assert!(out.rust_source.contains("(|| -> Result<(), Err> {"));
    let lines: Vec<&str> = stdout.lines().collect();
    assert_eq!(lines, vec!["caught", "1"]);
}

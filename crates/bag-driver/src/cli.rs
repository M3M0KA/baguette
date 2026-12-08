//! Command-line argument parsing and dispatch for the `bag` binary.

use std::path::PathBuf;
use std::process::{Command, ExitCode};

use bag_token::BlockStyle;

use crate::{
    build_file, check_file_with_backend, discover_and_run_tests, explain_file, format_paths,
    run_pgo, BackendKind, BuildOptions, CompileOptions, FmtCliOptions, PgoOptions,
};

/// Parsed CLI command ready for execution.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CliAction {
    Version,
    Help,
    Build {
        target: PathBuf,
        release: bool,
        strict: bool,
        emit_rust: bool,
        emit_bir: bool,
        emit_bagi: bool,
        emit_llvm_ir: bool,
        backend: Option<BackendKind>,
        cranelift: bool,
        pgo_generate: Option<Option<PathBuf>>,
        pgo_use: Option<PathBuf>,
        output: Option<PathBuf>,
        style: Option<BlockStyle>,
    },
    Run {
        target: PathBuf,
        release: bool,
        strict: bool,
        emit_rust: bool,
        emit_bir: bool,
        emit_bagi: bool,
        emit_llvm_ir: bool,
        backend: Option<BackendKind>,
        cranelift: bool,
        pgo_generate: Option<Option<PathBuf>>,
        pgo_use: Option<PathBuf>,
        output: Option<PathBuf>,
        style: Option<BlockStyle>,
        program_args: Vec<String>,
    },
    Check {
        target: PathBuf,
        strict: bool,
        style: Option<BlockStyle>,
        backend: Option<BackendKind>,
    },
    Explain {
        file: PathBuf,
        fn_name: String,
        strict: bool,
        style: Option<BlockStyle>,
    },
    Test {
        dir: PathBuf,
        release: bool,
        strict: bool,
    },
    Fmt {
        paths: Vec<PathBuf>,
        style: Option<BlockStyle>,
        use_tabs: bool,
        indent_width: usize,
        emit_style_pragma: bool,
        check: bool,
    },
    Lsp,
    Pgo {
        target: PathBuf,
        output: Option<PathBuf>,
        strict: bool,
        style: Option<BlockStyle>,
        workload_args: Vec<String>,
    },
}

/// Returns the formatted `--version` output.
pub fn version_text() -> String {
    format!("bag {}", env!("CARGO_PKG_VERSION"))
}

/// Returns the formatted `--help` usage guide.
pub fn help_text() -> String {
    format!(
        "\
bag {} — Baguette language compiler

Usage: bag <command> [options]

Commands:
  build <file|dir> [options]          Compile a Baguette file or project
  run <file|dir> [options] [-- args]  Compile and execute a Baguette program
  check <file|dir> [options]          Typecheck and analyze without building
  explain <file> <fn_name> [options]  Print the inferred signature of a function
  test [dir] [options]                Discover and run Baguette tests
  fmt <path>... [options]             Format Baguette files or convert indent <-> braces style
  lsp                                 Run the Baguette Language Server over stdio
  pgo <file|dir> [options] [-- args]  Run 3-stage LLVM PGO (instrument -> profile -> rebuild)

Options:
  --release                  Enable release optimizations (opt-level=3, lto=fat, panic=abort)
  --strict                   Promote lints (implicit-clone, implicit-pointer, style-mismatch) to errors
  --backend <rust|llvm>      Select codegen backend (default: rust)
  --cranelift                Use Cranelift backend for debug builds when supported by rustc
  --emit-rust                Write generated Rust source (<module>.rs)
  --emit-bir                 Write lowered BIR representation (<module>.bir)
  --emit-bagi                Write inferred public interface (<module>.bagi)
  --emit-llvm-ir             Write LLVM IR (<stem>.ll)
  --pgo-generate[=<dir>]     Compile instrumented binary for PGO profile generation
  --pgo-use=<profdata>       Compile optimized binary using merged LLVM .profdata
  -o, --output <path>        Write output binary (or .ll file) to <path>
  --style <indent|braces>    Override expected/target block style
  --tabs                     (fmt) Use tab indentation
  --indent-width <N>         (fmt) Spaces per indent level (default: 4)
  --pragma                   (fmt) Emit or update `#! style:` pragma
  --check                    (fmt) Check formatting without modifying files
  -h, --help                 Print this help message
  -V, --version              Print version information",
        env!("CARGO_PKG_VERSION")
    )
}

/// Parses CLI arguments (excluding `argv[0]`) into a [`CliAction`].
pub fn parse_cli_args(args: &[String]) -> Result<CliAction, String> {
    let Some(first) = args.first().map(String::as_str) else {
        return Ok(CliAction::Help);
    };

    match first {
        "--version" | "-V" => Ok(CliAction::Version),
        "--help" | "-h" | "help" => Ok(CliAction::Help),
        "build" => parse_build_or_run(&args[1..], false),
        "run" => parse_build_or_run(&args[1..], true),
        "check" => parse_check(&args[1..]),
        "explain" => parse_explain(&args[1..]),
        "test" => parse_test(&args[1..]),
        "fmt" => parse_fmt(&args[1..]),
        "lsp" => parse_lsp(&args[1..]),
        "pgo" => parse_pgo(&args[1..]),
        other => Err(format!(
            "unknown subcommand `{other}` (run `bag --help` for usage)"
        )),
    }
}

fn parse_build_or_run(args: &[String], is_run: bool) -> Result<CliAction, String> {
    let mut target: Option<PathBuf> = None;
    let mut release = false;
    let mut strict = false;
    let mut emit_rust = false;
    let mut emit_bir = false;
    let mut emit_bagi = false;
    let mut emit_llvm_ir = false;
    let mut backend: Option<BackendKind> = None;
    let mut cranelift = false;
    let mut pgo_generate: Option<Option<PathBuf>> = None;
    let mut pgo_use: Option<PathBuf> = None;
    let mut output: Option<PathBuf> = None;
    let mut style: Option<BlockStyle> = None;
    let mut program_args: Vec<String> = Vec::new();

    let mut i = 0;
    while i < args.len() {
        let arg = args[i].as_str();
        if is_run && arg == "--" {
            program_args.extend(args[i + 1..].iter().cloned());
            break;
        }
        match arg {
            "-h" | "--help" => return Ok(CliAction::Help),
            "--release" => release = true,
            "--strict" => strict = true,
            "--emit-rust" => emit_rust = true,
            "--emit-bir" => emit_bir = true,
            "--emit-bagi" => emit_bagi = true,
            "--emit-llvm-ir" => emit_llvm_ir = true,
            "--cranelift" => cranelift = true,
            "--pgo-generate" => pgo_generate = Some(None),
            "--pgo-use" => {
                i += 1;
                let val = args
                    .get(i)
                    .ok_or_else(|| "missing path after `--pgo-use`".to_owned())?;
                if val.is_empty() {
                    return Err("empty path after `--pgo-use`".to_owned());
                }
                pgo_use = Some(PathBuf::from(val));
            }
            "--backend" => {
                i += 1;
                let val = args
                    .get(i)
                    .ok_or_else(|| "missing backend after `--backend`".to_owned())?;
                backend = Some(parse_backend_flag(val)?);
            }
            "-o" | "--output" => {
                i += 1;
                let val = args
                    .get(i)
                    .ok_or_else(|| format!("missing path after `{arg}`"))?;
                output = Some(PathBuf::from(val));
            }
            "--style" => {
                i += 1;
                let val = args
                    .get(i)
                    .ok_or_else(|| "missing style after `--style`".to_owned())?;
                style = Some(parse_style_flag(val)?);
            }
            _ if arg.starts_with("--output=") => {
                output = Some(PathBuf::from(&arg["--output=".len()..]));
            }
            _ if arg.starts_with("--style=") => {
                style = Some(parse_style_flag(&arg["--style=".len()..])?);
            }
            _ if arg.starts_with("--backend=") => {
                backend = Some(parse_backend_flag(&arg["--backend=".len()..])?);
            }
            _ if arg.starts_with("--pgo-generate=") => {
                let dir = &arg["--pgo-generate=".len()..];
                if dir.is_empty() {
                    return Err("missing directory path after `--pgo-generate=`".to_owned());
                }
                pgo_generate = Some(Some(PathBuf::from(dir)));
            }
            _ if arg.starts_with("--pgo-use=") => {
                let path = &arg["--pgo-use=".len()..];
                if path.is_empty() {
                    return Err("missing path after `--pgo-use=`".to_owned());
                }
                pgo_use = Some(PathBuf::from(path));
            }
            _ if arg.starts_with('-') => {
                return Err(format!("unknown flag `{arg}`"));
            }
            _ => {
                if target.is_some() {
                    return Err(format!("unexpected extra argument `{arg}`"));
                }
                target = Some(PathBuf::from(arg));
            }
        }
        i += 1;
    }

    if pgo_generate.is_some() && pgo_use.is_some() {
        return Err("cannot specify both `--pgo-generate` and `--pgo-use`".to_owned());
    }

    let target = target.ok_or_else(|| {
        let cmd = if is_run { "run" } else { "build" };
        format!("`bag {cmd}` requires a <file|dir> argument")
    })?;

    if is_run {
        Ok(CliAction::Run {
            target,
            release,
            strict,
            emit_rust,
            emit_bir,
            emit_bagi,
            emit_llvm_ir,
            backend,
            cranelift,
            pgo_generate,
            pgo_use,
            output,
            style,
            program_args,
        })
    } else {
        Ok(CliAction::Build {
            target,
            release,
            strict,
            emit_rust,
            emit_bir,
            emit_bagi,
            emit_llvm_ir,
            backend,
            cranelift,
            pgo_generate,
            pgo_use,
            output,
            style,
        })
    }
}

fn parse_check(args: &[String]) -> Result<CliAction, String> {
    let mut target: Option<PathBuf> = None;
    let mut strict = false;
    let mut style: Option<BlockStyle> = None;
    let mut backend: Option<BackendKind> = None;

    let mut i = 0;
    while i < args.len() {
        let arg = args[i].as_str();
        match arg {
            "-h" | "--help" => return Ok(CliAction::Help),
            "--strict" => strict = true,
            "--style" => {
                i += 1;
                let val = args
                    .get(i)
                    .ok_or_else(|| "missing style after `--style`".to_owned())?;
                style = Some(parse_style_flag(val)?);
            }
            "--backend" => {
                i += 1;
                let val = args
                    .get(i)
                    .ok_or_else(|| "missing backend after `--backend`".to_owned())?;
                backend = Some(parse_backend_flag(val)?);
            }
            _ if arg.starts_with("--style=") => {
                style = Some(parse_style_flag(&arg["--style=".len()..])?);
            }
            _ if arg.starts_with("--backend=") => {
                backend = Some(parse_backend_flag(&arg["--backend=".len()..])?);
            }
            _ if arg.starts_with('-') => return Err(format!("unknown flag `{arg}`")),
            _ => {
                if target.is_some() {
                    return Err(format!("unexpected extra argument `{arg}`"));
                }
                target = Some(PathBuf::from(arg));
            }
        }
        i += 1;
    }

    let target = target.ok_or_else(|| "`bag check` requires a <file|dir> argument".to_owned())?;
    Ok(CliAction::Check {
        target,
        strict,
        style,
        backend,
    })
}

fn parse_explain(args: &[String]) -> Result<CliAction, String> {
    let mut file: Option<PathBuf> = None;
    let mut fn_name: Option<String> = None;
    let mut strict = false;
    let mut style: Option<BlockStyle> = None;

    let mut i = 0;
    while i < args.len() {
        let arg = args[i].as_str();
        match arg {
            "-h" | "--help" => return Ok(CliAction::Help),
            "--strict" => strict = true,
            "--style" => {
                i += 1;
                let val = args
                    .get(i)
                    .ok_or_else(|| "missing style after `--style`".to_owned())?;
                style = Some(parse_style_flag(val)?);
            }
            _ if arg.starts_with("--style=") => {
                style = Some(parse_style_flag(&arg["--style=".len()..])?);
            }
            _ if arg.starts_with('-') => return Err(format!("unknown flag `{arg}`")),
            _ => {
                if file.is_none() {
                    file = Some(PathBuf::from(arg));
                } else if fn_name.is_none() {
                    fn_name = Some(arg.to_owned());
                } else {
                    return Err(format!("unexpected extra argument `{arg}`"));
                }
            }
        }
        i += 1;
    }

    let file = file.ok_or_else(|| "`bag explain` requires <file> <fn_name>".to_owned())?;
    let fn_name =
        fn_name.ok_or_else(|| "`bag explain` requires <fn_name> after <file>".to_owned())?;
    Ok(CliAction::Explain {
        file,
        fn_name,
        strict,
        style,
    })
}

fn parse_test(args: &[String]) -> Result<CliAction, String> {
    let mut dir: Option<PathBuf> = None;
    let mut release = false;
    let mut strict = false;

    for arg in args {
        match arg.as_str() {
            "-h" | "--help" => return Ok(CliAction::Help),
            "--release" => release = true,
            "--strict" => strict = true,
            s if s.starts_with('-') => return Err(format!("unknown flag `{s}`")),
            s => {
                if dir.is_some() {
                    return Err(format!("unexpected extra argument `{s}`"));
                }
                dir = Some(PathBuf::from(s));
            }
        }
    }

    Ok(CliAction::Test {
        dir: dir.unwrap_or_else(|| PathBuf::from(".")),
        release,
        strict,
    })
}

fn parse_fmt(args: &[String]) -> Result<CliAction, String> {
    let mut paths: Vec<PathBuf> = Vec::new();
    let mut style: Option<BlockStyle> = None;
    let mut use_tabs = false;
    let mut indent_width: usize = 4;
    let mut emit_style_pragma = false;
    let mut check = false;

    let mut i = 0;
    while i < args.len() {
        let arg = args[i].as_str();
        match arg {
            "-h" | "--help" => return Ok(CliAction::Help),
            "--tabs" => use_tabs = true,
            "--pragma" => emit_style_pragma = true,
            "--check" => check = true,
            "--style" => {
                i += 1;
                let val = args
                    .get(i)
                    .ok_or_else(|| "missing style after `--style`".to_owned())?;
                style = Some(parse_style_flag(val)?);
            }
            "--indent-width" => {
                i += 1;
                let val = args
                    .get(i)
                    .ok_or_else(|| "missing integer after `--indent-width`".to_owned())?;
                indent_width = parse_indent_width_flag(val)?;
            }
            _ if arg.starts_with("--style=") => {
                style = Some(parse_style_flag(&arg["--style=".len()..])?);
            }
            _ if arg.starts_with("--indent-width=") => {
                indent_width = parse_indent_width_flag(&arg["--indent-width=".len()..])?;
            }
            _ if arg.starts_with('-') => return Err(format!("unknown flag `{arg}`")),
            _ => paths.push(PathBuf::from(arg)),
        }
        i += 1;
    }

    if paths.is_empty() {
        return Err("`bag fmt` requires at least one <path> argument".to_owned());
    }

    Ok(CliAction::Fmt {
        paths,
        style,
        use_tabs,
        indent_width,
        emit_style_pragma,
        check,
    })
}

fn parse_lsp(args: &[String]) -> Result<CliAction, String> {
    if let Some(arg) = args.first() {
        return match arg.as_str() {
            "-h" | "--help" => Ok(CliAction::Help),
            s if s.starts_with('-') => Err(format!("unknown flag `{s}`")),
            s => Err(format!("unexpected argument `{s}` for `bag lsp`")),
        };
    }
    Ok(CliAction::Lsp)
}

fn parse_pgo(args: &[String]) -> Result<CliAction, String> {
    let mut target: Option<PathBuf> = None;
    let mut output: Option<PathBuf> = None;
    let mut strict = false;
    let mut style: Option<BlockStyle> = None;
    let mut workload_args: Vec<String> = Vec::new();

    let mut i = 0;
    while i < args.len() {
        let arg = args[i].as_str();
        if arg == "--" {
            workload_args.extend(args[i + 1..].iter().cloned());
            break;
        }
        match arg {
            "-h" | "--help" => return Ok(CliAction::Help),
            "--strict" => strict = true,
            "-o" | "--output" => {
                i += 1;
                let val = args
                    .get(i)
                    .ok_or_else(|| format!("missing path after `{arg}`"))?;
                output = Some(PathBuf::from(val));
            }
            "--style" => {
                i += 1;
                let val = args
                    .get(i)
                    .ok_or_else(|| "missing style after `--style`".to_owned())?;
                style = Some(parse_style_flag(val)?);
            }
            _ if arg.starts_with("--output=") => {
                output = Some(PathBuf::from(&arg["--output=".len()..]));
            }
            _ if arg.starts_with("--style=") => {
                style = Some(parse_style_flag(&arg["--style=".len()..])?);
            }
            _ if arg.starts_with('-') => return Err(format!("unknown flag `{arg}`")),
            _ => {
                if target.is_some() {
                    return Err(format!("unexpected extra argument `{arg}`"));
                }
                target = Some(PathBuf::from(arg));
            }
        }
        i += 1;
    }

    let target = target.ok_or_else(|| "`bag pgo` requires a <file|dir> argument".to_owned())?;
    Ok(CliAction::Pgo {
        target,
        output,
        strict,
        style,
        workload_args,
    })
}

fn parse_style_flag(val: &str) -> Result<BlockStyle, String> {
    val.parse::<BlockStyle>()
        .map_err(|_| format!("invalid `--style` value `{val}` (expected `indent` or `braces`)"))
}

fn parse_backend_flag(val: &str) -> Result<BackendKind, String> {
    val.parse::<BackendKind>()
        .map_err(|_| format!("invalid `--backend` value `{val}` (expected `rust` or `llvm`)"))
}

fn parse_indent_width_flag(val: &str) -> Result<usize, String> {
    let width = val
        .parse::<usize>()
        .map_err(|_| format!("invalid `--indent-width` value `{val}` (expected positive integer)"))?;
    if width == 0 {
        return Err("`--indent-width` must be at least 1".to_owned());
    }
    Ok(width)
}

/// Runs the `bag` CLI for the given argument slice.
pub fn run_cli(args: &[String]) -> ExitCode {
    let action = match parse_cli_args(args) {
        Ok(a) => a,
        Err(err) => {
            eprintln!("bag: {err}");
            return ExitCode::FAILURE;
        }
    };

    match action {
        CliAction::Version => {
            println!("{}", version_text());
            ExitCode::SUCCESS
        }
        CliAction::Help => {
            println!("{}", help_text());
            ExitCode::SUCCESS
        }
        CliAction::Build {
            target,
            release,
            strict,
            emit_rust,
            emit_bir,
            emit_bagi,
            emit_llvm_ir,
            backend,
            cranelift,
            pgo_generate,
            pgo_use,
            output,
            style,
        } => {
            let opts = BuildOptions {
                release,
                strict,
                emit_rust,
                emit_bir,
                emit_bagi,
                emit_llvm_ir,
                backend,
                cranelift,
                pgo_generate,
                pgo_use,
                output,
                style_override: style,
                ..BuildOptions::default()
            };
            match build_file(&target, &opts) {
                Ok(out) => {
                    if !out.rendered_diagnostics.is_empty() {
                        eprint!("{}", out.rendered_diagnostics);
                    }
                    if out.ok() {
                        ExitCode::SUCCESS
                    } else {
                        ExitCode::FAILURE
                    }
                }
                Err(err) => {
                    eprintln!("bag: {err}");
                    ExitCode::FAILURE
                }
            }
        }
        CliAction::Run {
            target,
            release,
            strict,
            emit_rust,
            emit_bir,
            emit_bagi,
            emit_llvm_ir,
            backend,
            cranelift,
            pgo_generate,
            pgo_use,
            output,
            style,
            program_args,
        } => {
            let opts = BuildOptions {
                release,
                strict,
                emit_rust,
                emit_bir,
                emit_bagi,
                emit_llvm_ir,
                backend,
                cranelift,
                pgo_generate,
                pgo_use,
                output,
                style_override: style,
                ..BuildOptions::default()
            };
            let build = match build_file(&target, &opts) {
                Ok(b) => b,
                Err(err) => {
                    eprintln!("bag: {err}");
                    return ExitCode::FAILURE;
                }
            };
            if !build.rendered_diagnostics.is_empty() {
                eprint!("{}", build.rendered_diagnostics);
            }
            if !build.ok() {
                return ExitCode::FAILURE;
            }
            let Some(bin) = build.binary_path else {
                if let Some(ll) = &build.llvm_ir_path {
                    eprintln!(
                        "bag: cannot run because no executable binary was linked (LLVM IR written to `{}`)",
                        ll.display()
                    );
                } else {
                    eprintln!("bag: build produced no executable");
                }
                return ExitCode::FAILURE;
            };
            match Command::new(&bin).args(&program_args).status() {
                Ok(status) if status.success() => ExitCode::SUCCESS,
                Ok(status) => {
                    let code = status.code().unwrap_or(1) as u8;
                    ExitCode::from(code.max(1))
                }
                Err(err) => {
                    eprintln!("bag: failed to run `{}`: {err}", bin.display());
                    ExitCode::FAILURE
                }
            }
        }
        CliAction::Check {
            target,
            strict,
            style,
            backend,
        } => {
            let opts = CompileOptions {
                strict,
                project_style: style,
                ..CompileOptions::default()
            };
            match check_file_with_backend(&target, &opts, backend) {
                Ok(res) => {
                    let rendered = res.diagnostics.render_all(&res.sources);
                    if !rendered.is_empty() {
                        eprint!("{rendered}");
                    }
                    if res.ok() {
                        ExitCode::SUCCESS
                    } else {
                        ExitCode::FAILURE
                    }
                }
                Err(err) => {
                    eprintln!("bag: {err}");
                    ExitCode::FAILURE
                }
            }
        }
        CliAction::Explain {
            file,
            fn_name,
            strict,
            style,
        } => {
            let opts = CompileOptions {
                strict,
                project_style: style,
                ..CompileOptions::default()
            };
            match explain_file(&file, &fn_name, &opts) {
                Ok(text) => {
                    print!("{text}");
                    ExitCode::SUCCESS
                }
                Err(err) => {
                    eprintln!("{err}");
                    ExitCode::FAILURE
                }
            }
        }
        CliAction::Test {
            dir,
            release,
            strict,
        } => {
            let opts = BuildOptions {
                release,
                strict,
                ..BuildOptions::default()
            };
            match discover_and_run_tests(&dir, &opts) {
                Ok(report) => {
                    for (path, err) in &report.failed {
                        eprintln!("FAIL {}: {err}", path.display());
                    }
                    println!(
                        "bag test: {} passed, {} failed (total {})",
                        report.passed,
                        report.failed.len(),
                        report.total()
                    );
                    if report.is_ok() {
                        ExitCode::SUCCESS
                    } else {
                        ExitCode::FAILURE
                    }
                }
                Err(err) => {
                    eprintln!("bag: {err}");
                    ExitCode::FAILURE
                }
            }
        }
        CliAction::Fmt {
            paths,
            style,
            use_tabs,
            indent_width,
            emit_style_pragma,
            check,
        } => {
            let opts = FmtCliOptions {
                style,
                use_tabs,
                indent_width,
                emit_style_pragma,
                check,
            };
            match format_paths(&paths, &opts) {
                Ok(report) => {
                    for (_, diag) in &report.error_files {
                        eprint!("{diag}");
                    }
                    if check {
                        for path in &report.unformatted_files {
                            eprintln!("unformatted: {}", path.display());
                        }
                        if report.is_ok() {
                            println!(
                                "bag fmt --check: {} file(s) properly formatted",
                                report.total_files
                            );
                            ExitCode::SUCCESS
                        } else {
                            eprintln!(
                                "bag fmt --check: {} unformatted, {} error(s) out of {} file(s)",
                                report.unformatted_files.len(),
                                report.error_files.len(),
                                report.total_files
                            );
                            ExitCode::FAILURE
                        }
                    } else {
                        for path in &report.changed_files {
                            println!("formatted: {}", path.display());
                        }
                        println!(
                            "bag fmt: formatted {} of {} file(s)",
                            report.changed_files.len(),
                            report.total_files
                        );
                        if report.error_files.is_empty() {
                            ExitCode::SUCCESS
                        } else {
                            ExitCode::FAILURE
                        }
                    }
                }
                Err(err) => {
                    eprintln!("bag fmt: {err}");
                    ExitCode::FAILURE
                }
            }
        }
        CliAction::Lsp => match bag_lsp::run_stdio() {
            Ok(()) => ExitCode::SUCCESS,
            Err(err) => {
                eprintln!("bag lsp: {err}");
                ExitCode::FAILURE
            }
        },
        CliAction::Pgo {
            target,
            output,
            strict,
            style,
            workload_args,
        } => {
            let opts = PgoOptions {
                output,
                strict,
                style_override: style,
                workload_args,
                ..PgoOptions::default()
            };
            match run_pgo(&target, &opts) {
                Ok(out) => {
                    if !out.final_build.rendered_diagnostics.is_empty() {
                        eprint!("{}", out.final_build.rendered_diagnostics);
                    }
                    let bin_display = out
                        .final_build
                        .binary_path
                        .as_ref()
                        .map(|p| p.display().to_string())
                        .unwrap_or_else(|| "<none>".to_owned());
                    println!(
                        "bag pgo: merged {} profile(s) into `{}` and built `{}`",
                        out.profraw_files.len(),
                        out.profdata_path.display(),
                        bin_display
                    );
                    ExitCode::SUCCESS
                }
                Err(err) => {
                    eprintln!("bag pgo: {err}");
                    ExitCode::FAILURE
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vec_args(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn parses_build_flags_and_emit_options() {
        let action = parse_cli_args(&vec_args(&[
            "build",
            "src/main.bag",
            "--release",
            "--strict",
            "--emit-rust",
            "--emit-bir",
            "--emit-bagi",
            "-o",
            "out/mybin",
        ]))
        .unwrap();
        assert_eq!(
            action,
            CliAction::Build {
                target: PathBuf::from("src/main.bag"),
                release: true,
                strict: true,
                emit_rust: true,
                emit_bir: true,
                emit_bagi: true,
                emit_llvm_ir: false,
                backend: None,
                cranelift: false,
                pgo_generate: None,
                pgo_use: None,
                output: Some(PathBuf::from("out/mybin")),
                style: None,
            }
        );
    }

    #[test]
    fn parses_run_with_passthrough_args() {
        let action = parse_cli_args(&vec_args(&[
            "run",
            ".",
            "--release",
            "--strict",
            "--",
            "--port",
            "8080",
        ]))
        .unwrap();
        assert_eq!(
            action,
            CliAction::Run {
                target: PathBuf::from("."),
                release: true,
                strict: true,
                emit_rust: false,
                emit_bir: false,
                emit_bagi: false,
                emit_llvm_ir: false,
                backend: None,
                cranelift: false,
                pgo_generate: None,
                pgo_use: None,
                output: None,
                style: None,
                program_args: vec_args(&["--port", "8080"]),
            }
        );
    }

    #[test]
    fn parses_check_explain_test_help_version() {
        assert_eq!(
            parse_cli_args(&vec_args(&["check", "app.bag", "--strict"])).unwrap(),
            CliAction::Check {
                target: PathBuf::from("app.bag"),
                strict: true,
                style: None,
                backend: None,
            }
        );
        assert_eq!(
            parse_cli_args(&vec_args(&["explain", "lib.bag", "fib"])).unwrap(),
            CliAction::Explain {
                file: PathBuf::from("lib.bag"),
                fn_name: "fib".to_owned(),
                strict: false,
                style: None,
            }
        );
        assert_eq!(
            parse_cli_args(&vec_args(&["test"])).unwrap(),
            CliAction::Test {
                dir: PathBuf::from("."),
                release: false,
                strict: false,
            }
        );
        assert_eq!(
            parse_cli_args(&vec_args(&["--version"])).unwrap(),
            CliAction::Version
        );
        assert_eq!(
            parse_cli_args(&vec_args(&["--help"])).unwrap(),
            CliAction::Help
        );
        assert!(parse_cli_args(&vec_args(&["bogus"])).is_err());
    }

    #[test]
    fn parses_m5_fmt_lsp_backend_cranelift_and_pgo_flags() {
        assert_eq!(
            parse_cli_args(&vec_args(&[
                "fmt",
                "src",
                "main.bag",
                "--check",
                "--style",
                "braces",
                "--tabs",
                "--indent-width",
                "2",
                "--pragma",
            ]))
            .unwrap(),
            CliAction::Fmt {
                paths: vec![PathBuf::from("src"), PathBuf::from("main.bag")],
                style: Some(BlockStyle::Braces),
                use_tabs: true,
                indent_width: 2,
                emit_style_pragma: true,
                check: true,
            }
        );
        assert!(parse_cli_args(&vec_args(&["fmt"])).is_err());
        assert!(parse_cli_args(&vec_args(&["fmt", "a.bag", "--indent-width", "0"])).is_err());

        assert_eq!(parse_cli_args(&vec_args(&["lsp"])).unwrap(), CliAction::Lsp);
        assert!(parse_cli_args(&vec_args(&["lsp", "extra"])).is_err());

        assert_eq!(
            parse_cli_args(&vec_args(&[
                "build",
                "app.bag",
                "--backend",
                "llvm",
                "--emit-llvm-ir",
                "--cranelift",
                "--pgo-generate",
            ]))
            .unwrap(),
            CliAction::Build {
                target: PathBuf::from("app.bag"),
                release: false,
                strict: false,
                emit_rust: false,
                emit_bir: false,
                emit_bagi: false,
                emit_llvm_ir: true,
                backend: Some(BackendKind::Llvm),
                cranelift: true,
                pgo_generate: Some(None),
                pgo_use: None,
                output: None,
                style: None,
            }
        );

        assert_eq!(
            parse_cli_args(&vec_args(&[
                "build",
                "app.bag",
                "--pgo-generate=target/pgo-prof",
            ]))
            .unwrap(),
            CliAction::Build {
                target: PathBuf::from("app.bag"),
                release: false,
                strict: false,
                emit_rust: false,
                emit_bir: false,
                emit_bagi: false,
                emit_llvm_ir: false,
                backend: None,
                cranelift: false,
                pgo_generate: Some(Some(PathBuf::from("target/pgo-prof"))),
                pgo_use: None,
                output: None,
                style: None,
            }
        );

        assert_eq!(
            parse_cli_args(&vec_args(&[
                "build",
                "app.bag",
                "--pgo-use=merged.profdata",
            ]))
            .unwrap(),
            CliAction::Build {
                target: PathBuf::from("app.bag"),
                release: false,
                strict: false,
                emit_rust: false,
                emit_bir: false,
                emit_bagi: false,
                emit_llvm_ir: false,
                backend: None,
                cranelift: false,
                pgo_generate: None,
                pgo_use: Some(PathBuf::from("merged.profdata")),
                output: None,
                style: None,
            }
        );

        assert!(parse_cli_args(&vec_args(&[
            "build",
            "app.bag",
            "--pgo-generate",
            "--pgo-use=merged.profdata",
        ]))
        .is_err());

        assert_eq!(
            parse_cli_args(&vec_args(&[
                "pgo",
                "app.bag",
                "-o",
                "out/fast_app",
                "--",
                "arg1",
                "--flag",
            ]))
            .unwrap(),
            CliAction::Pgo {
                target: PathBuf::from("app.bag"),
                output: Some(PathBuf::from("out/fast_app")),
                strict: false,
                style: None,
                workload_args: vec_args(&["arg1", "--flag"]),
            }
        );

        assert_eq!(
            parse_cli_args(&vec_args(&["check", "app.bag", "--backend", "llvm"])).unwrap(),
            CliAction::Check {
                target: PathBuf::from("app.bag"),
                strict: false,
                style: None,
                backend: Some(BackendKind::Llvm),
            }
        );

        assert_eq!(
            parse_cli_args(&vec_args(&[
                "run",
                "app.bag",
                "--backend=rust",
                "--emit-llvm-ir",
                "--cranelift",
                "--",
                "x",
            ]))
            .unwrap(),
            CliAction::Run {
                target: PathBuf::from("app.bag"),
                release: false,
                strict: false,
                emit_rust: false,
                emit_bir: false,
                emit_bagi: false,
                emit_llvm_ir: true,
                backend: Some(BackendKind::Rust),
                cranelift: true,
                pgo_generate: None,
                pgo_use: None,
                output: None,
                style: None,
                program_args: vec_args(&["x"]),
            }
        );
    }
}

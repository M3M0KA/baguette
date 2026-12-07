//! Command-line argument parsing and dispatch for the `bag` binary.

use std::path::PathBuf;
use std::process::{Command, ExitCode};

use bag_token::BlockStyle;

use crate::{
    build_file, check_file, discover_and_run_tests, explain_file, BuildOptions, CompileOptions,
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
        output: Option<PathBuf>,
        style: Option<BlockStyle>,
        program_args: Vec<String>,
    },
    Check {
        target: PathBuf,
        strict: bool,
        style: Option<BlockStyle>,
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

Options:
  --release               Enable release optimizations (opt-level=3, lto=fat, panic=abort)
  --strict                Promote lints (implicit-clone, implicit-pointer, style-mismatch) to errors
  --emit-rust             Write generated Rust source (<module>.rs)
  --emit-bir              Write lowered BIR representation (<module>.bir)
  --emit-bagi             Write inferred public interface (<module>.bagi)
  -o, --output <path>     Write output binary to <path>
  --style <indent|braces> Override expected project block style
  -h, --help              Print this help message
  -V, --version           Print version information",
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
            output,
            style,
        })
    }
}

fn parse_check(args: &[String]) -> Result<CliAction, String> {
    let mut target: Option<PathBuf> = None;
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

fn parse_style_flag(val: &str) -> Result<BlockStyle, String> {
    val.parse::<BlockStyle>()
        .map_err(|_| format!("invalid `--style` value `{val}` (expected `indent` or `braces`)"))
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
            output,
            style,
        } => {
            let opts = BuildOptions {
                release,
                strict,
                emit_rust,
                emit_bir,
                emit_bagi,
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
                eprintln!("bag: build produced no executable");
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
        } => {
            let opts = CompileOptions {
                strict,
                project_style: style,
                ..CompileOptions::default()
            };
            match check_file(&target, &opts) {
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
}

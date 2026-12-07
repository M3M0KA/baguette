//! `bag` CLI entrypoint (Lane F).

use std::env;
use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("--version") | Some("-V") => {
            println!("bag {}", env!("CARGO_PKG_VERSION"));
            ExitCode::SUCCESS
        }
        Some("--help") | Some("-h") | None => {
            println!("bag {} — Baguette language compiler", env!("CARGO_PKG_VERSION"));
            println!();
            println!("Usage: bag <command> [options]");
            println!();
            println!("Commands:");
            println!("  build     Compile a Baguette file or project");
            println!("  run       Compile and execute a Baguette program");
            println!("  test      Run Baguette tests");
            println!("  explain   Print the inferred signature of a function");
            ExitCode::SUCCESS
        }
        Some(cmd) => {
            eprintln!("bag: subcommand `{cmd}` is not yet implemented (Lane F)");
            ExitCode::FAILURE
        }
    }
}

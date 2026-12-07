//! `bag` CLI entrypoint (Lane F).

use std::env;
use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    bag_driver::cli::run_cli(&args)
}

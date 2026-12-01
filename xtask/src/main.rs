//! Repository build tooling, replacing the former bun/TypeScript scripts.
//!
//! Usage:
//!   cargo run --locked -p xtask -- digest [--config <path>]
//!   cargo run --locked -p xtask -- build --out <dir> --target <triple>
//!   cargo run --locked -p xtask -- contract-check [-]
//!   cargo run --locked -p xtask -- package-check <dir> [<dir>]
//!
//! Every command runs from the repository root, which is the parent of this
//! crate's manifest directory.

use std::env;
use std::path::PathBuf;
use std::process::ExitCode;

use xtask::{Failure, build, contract_check, digest, package_check};

fn usage() -> String {
    [
        "usage: cargo run --locked -p xtask -- <command>",
        "  digest [--config <path>]                compute and check the source digest",
        "  build --out <dir> --target <triple>     build the plugin package directory",
        "  contract-check [-]                      validate HostCapacity JSON",
        "  package-check <dir> [<dir>]             check a built package directory",
    ]
    .join("\n")
}

fn run() -> Result<(), Failure> {
    let mut arguments = env::args().skip(1);
    let command = arguments.next();
    let rest: Vec<String> = arguments.collect();
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("xtask lives in a crate directory")
        .to_path_buf();
    match command.as_deref() {
        Some("digest") => digest::run(&root, &rest),
        Some("build") => build::run(&root, &rest),
        Some("contract-check") => contract_check::run(&root, &rest),
        Some("package-check") => package_check::run(&root, &rest),
        Some("-h" | "--help" | "help") => {
            println!("{}", usage());
            Ok(())
        }
        _ => Err(Failure::new(usage(), 2)),
    }
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(failure) => {
            if !failure.message.is_empty() {
                eprintln!("{}", failure.message);
            }
            ExitCode::from(failure.code)
        }
    }
}

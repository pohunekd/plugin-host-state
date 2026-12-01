//! Validates HostCapacity JSON against `contracts/v1/host-capacity.schema.json`.
//!
//! Usage: `cargo run --locked --manifest-path xtask/Cargo.toml -- contract-check`  (the committed fixtures)
//!        `cargo run --locked --manifest-path xtask/Cargo.toml -- contract-check -` (one JSON document from stdin)
//!
//! Rust equivalent of the former `scripts/host-capacity-check.ts`: draft 2020-12
//! with `format` assertions enabled (the ajv-formats behaviour), same labels, same
//! exit codes.

use std::fs;
use std::io::Read;
use std::path::Path;

use jsonschema::{Draft, Validator};
use serde_json::Value;

use crate::Failure;

const SCHEMA_PATH: &str = "contracts/v1/host-capacity.schema.json";
const FIXTURES: [&str; 3] = [
    "contracts/v1/fixtures/host-capacity.json",
    "contracts/v1/fixtures/host-capacity-busy.json",
    "contracts/v1/fixtures/host-capacity-low-battery.json",
];

pub fn build_validator(root: &Path) -> Result<Validator, Failure> {
    let schema_path = root.join(SCHEMA_PATH);
    let text = fs::read_to_string(&schema_path).map_err(|error| {
        Failure::new(
            format!("{}: cannot read: {error}", schema_path.display()),
            1,
        )
    })?;
    let schema: Value = serde_json::from_str(&text).map_err(|error| {
        Failure::new(format!("{}: not JSON: {error}", schema_path.display()), 1)
    })?;
    jsonschema::options()
        .with_draft(Draft::Draft202012)
        .should_validate_formats(true)
        .build(&schema)
        .map_err(|error| Failure::new(format!("{SCHEMA_PATH}: invalid schema: {error}"), 1))
}

/// Returns one message per violated constraint, empty when the document is valid.
pub fn validate(validator: &Validator, value: &Value) -> Vec<String> {
    validator
        .iter_errors(value)
        .map(|error| format!("  {}: {}", error.instance_path(), error))
        .collect()
}

fn check(validator: &Validator, label: &str, value: &Value) -> bool {
    let errors = validate(validator, value);
    if errors.is_empty() {
        println!("ok host-capacity <- {label}");
        true
    } else {
        eprintln!("FAIL host-capacity <- {label}");
        for error in errors {
            eprintln!("{error}");
        }
        false
    }
}

/// Parses a JSON document, reporting a failure instead of panicking.
fn parse(text: &str, label: &str, failed: &mut i64, describe: &str) -> Option<Value> {
    match serde_json::from_str(text) {
        Ok(value) => Some(value),
        Err(error) => {
            eprintln!("FAIL host-capacity <- {label} ({describe}: {error})");
            *failed += 1;
            None
        }
    }
}

pub fn run(root: &Path, args: &[String]) -> Result<(), Failure> {
    let validator = build_validator(root)?;
    let mut failed: i64 = 0;
    match args.first().map(String::as_str) {
        Some("-") => {
            let mut text = String::new();
            std::io::stdin()
                .read_to_string(&mut text)
                .map_err(|error| Failure::new(format!("cannot read stdin: {error}"), 1))?;
            match serde_json::from_str(&text) {
                Ok(value) => {
                    if !check(&validator, "stdin", &value) {
                        failed += 1;
                    }
                }
                Err(_) => {
                    eprintln!("FAIL host-capacity <- stdin (not JSON)");
                    return Err(Failure::new("", 1));
                }
            }
        }
        None => {
            for relative in FIXTURES {
                let path = root.join(relative);
                let text = fs::read_to_string(&path).map_err(|error| {
                    Failure::new(format!("{relative}: cannot read: {error}"), 1)
                })?;
                if let Some(value) = parse(&text, relative, &mut failed, "not JSON") {
                    if !check(&validator, relative, &value) {
                        failed += 1;
                    }
                }
            }
        }
        Some(_) => {
            return Err(Failure::new(
                "Usage: cargo run --locked --manifest-path xtask/Cargo.toml -- contract-check [-]",
                1,
            ));
        }
    }
    if failed > 0 {
        return Err(Failure::new(
            format!("{failed} document(s) failed validation"),
            1,
        ));
    }
    Ok(())
}

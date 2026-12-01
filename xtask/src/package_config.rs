//! Loads `config/package.json`, the plugin package facts.
//!
//! Every key is required and validated; a missing, extra or malformed key fails
//! and nothing is defaulted. This is the Rust equivalent of the former
//! `scripts/package-config.ts`.

use std::fs;
use std::path::Path;

use regex::Regex;
use serde_json::Value;

use crate::Failure;

#[derive(Debug)]
pub struct PackageConfig {
    pub id: String,
    pub version: String,
    pub source_digest: String,
    pub command: String,
}

const EXPECTED_KEYS: [&str; 4] = ["id", "version", "sourceDigest", "command"];

fn invalid(key: &str) -> Failure {
    Failure::new(format!("config package.json: invalid {key}"), 2)
}

pub fn load(path: &Path) -> Result<PackageConfig, Failure> {
    let text = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) => {
            return Err(Failure::new(
                format!(
                    "config package.json: cannot read {}: {error}",
                    path.display()
                ),
                2,
            ));
        }
    };
    let raw: Value = match serde_json::from_str(&text) {
        Ok(value) => value,
        Err(error) => {
            return Err(Failure::new(
                format!(
                    "config package.json: cannot read {}: {error}",
                    path.display()
                ),
                2,
            ));
        }
    };
    let Value::Object(fields) = raw else {
        return Err(invalid("package"));
    };
    for key in EXPECTED_KEYS {
        if !fields.contains_key(key) {
            return Err(invalid(key));
        }
    }
    for key in fields.keys() {
        if !EXPECTED_KEYS.contains(&key.as_str()) {
            return Err(invalid(key));
        }
    }
    let id = string_field(&fields, "id")?;
    if !Regex::new(r"^[a-z][a-z0-9-]*(\.[a-z][a-z0-9-]*)+$")
        .expect("valid pattern")
        .is_match(&id)
    {
        return Err(invalid("id"));
    }
    let version = string_field(&fields, "version")?;
    if !Regex::new(r"^(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)$")
        .expect("valid pattern")
        .is_match(&version)
    {
        return Err(invalid("version"));
    }
    let source_digest = string_field(&fields, "sourceDigest")?;
    if !Regex::new(r"^sha256:[0-9a-f]{64}$")
        .expect("valid pattern")
        .is_match(&source_digest)
    {
        return Err(invalid("sourceDigest"));
    }
    let command = string_field(&fields, "command")?;
    if !Regex::new(r"^[a-z][a-z0-9-]{0,31}$")
        .expect("valid pattern")
        .is_match(&command)
    {
        return Err(invalid("command"));
    }
    Ok(PackageConfig {
        id,
        version,
        source_digest,
        command,
    })
}

fn string_field(fields: &serde_json::Map<String, Value>, key: &str) -> Result<String, Failure> {
    match fields.get(key) {
        Some(Value::String(text)) => Ok(text.clone()),
        _ => Err(invalid(key)),
    }
}

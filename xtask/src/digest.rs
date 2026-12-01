//! Computes the host-state plugin source digest.
//!
//! Inputs: `Cargo.toml`, `Cargo.lock`, `crates/moc-host-state/Cargo.toml`, every
//! file under `crates/moc-host-state/src/` (recursive), `config/plugin.json`,
//! `config/probe.json`, `config/scenarios/*.json`. The digest is the sha256 of
//! one `<relative path>\t<sha256 of the file>\n` line per input, in sorted order.
//!
//! Rust equivalent of the former `scripts/host-state-digest.ts`: same inputs,
//! same guards, same messages and the same exit codes.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use regex::Regex;
use sha2::{Digest, Sha256};
use toml::Value;

use crate::{Failure, package_config};

const SRC_BASE: &str = "crates/moc-host-state/src";
const CRATE_MANIFEST: &str = "crates/moc-host-state/Cargo.toml";

const FORBIDDEN_PATHS: [&str; 5] = [
    "crates/moc-host-state/build.rs",
    ".cargo/config.toml",
    ".cargo/config",
    "rust-toolchain",
    "rust-toolchain.toml",
];

const DEP_TABLES: [&str; 3] = ["dependencies", "dev-dependencies", "build-dependencies"];

fn fail(message: impl Into<String>) -> Failure {
    Failure::new(format!("plugin:digest: {}", message.into()), 2)
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    let digest = hasher.finalize();
    let mut out = String::with_capacity(digest.len() * 2);
    for byte in digest {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

/// Digest inputs as repo-relative, `/`-separated paths, sorted and deduplicated.
pub fn list_inputs(root: &Path) -> Result<Vec<String>, Failure> {
    let mut inputs: BTreeSet<String> = BTreeSet::new();
    inputs.insert("Cargo.toml".to_string());
    inputs.insert("Cargo.lock".to_string());
    inputs.insert(CRATE_MANIFEST.to_string());
    collect_src_files(&root.join(SRC_BASE), SRC_BASE, &mut inputs)?;
    inputs.insert("config/plugin.json".to_string());
    inputs.insert("config/probe.json".to_string());
    let scenario_dir = root.join("config/scenarios");
    let entries = fs::read_dir(&scenario_dir)
        .map_err(|error| fail(format!("config/scenarios: cannot read: {error}")))?;
    for entry in entries {
        let entry =
            entry.map_err(|error| fail(format!("config/scenarios: cannot read: {error}")))?;
        let name = entry.file_name().to_string_lossy().to_string();
        if name.ends_with(".json") {
            inputs.insert(format!("config/scenarios/{name}"));
        }
    }
    Ok(inputs.into_iter().collect())
}

fn collect_src_files(dir: &Path, base: &str, out: &mut BTreeSet<String>) -> Result<(), Failure> {
    let entries =
        fs::read_dir(dir).map_err(|error| fail(format!("{base}: cannot read: {error}")))?;
    for entry in entries {
        let entry = entry.map_err(|error| fail(format!("{base}: cannot read: {error}")))?;
        let name = entry.file_name().to_string_lossy().to_string();
        let relative = format!("{base}/{name}");
        let file_type = entry
            .file_type()
            .map_err(|error| fail(format!("{relative}: cannot stat: {error}")))?;
        if file_type.is_symlink() {
            // `entry.file_type` does not follow the link, so a symlink would
            // otherwise drop out of the digest while still being compiled.
            return Err(fail(format!(
                "{relative} is not allowed (symlinked source file)"
            )));
        }
        if file_type.is_dir() {
            collect_src_files(&entry.path(), &relative, out)?;
        } else if file_type.is_file() {
            out.insert(relative);
        }
    }
    Ok(())
}

fn check_forbidden(root: &Path) -> Result<(), Failure> {
    for relative in FORBIDDEN_PATHS {
        if root.join(relative).exists() {
            return Err(fail(format!(
                "{relative} is not allowed (it changes the build outside the digest inputs)"
            )));
        }
    }
    Ok(())
}

fn check_manifest(root: &Path, relative: &str, is_root: bool) -> Result<(), Failure> {
    let path = root.join(relative);
    let text = fs::read_to_string(&path)
        .map_err(|error| fail(format!("{relative}: cannot read: {error}")))?;
    let parsed: Value = match toml::from_str(&text) {
        Ok(value) => value,
        Err(_) => return Err(fail(format!("{relative}: cannot parse manifest"))),
    };

    if let Some(package) = parsed.get("package").and_then(Value::as_table) {
        if let Some(build) = package.get("build") {
            if build.as_bool() != Some(false) {
                return Err(fail(format!("{relative}: package.build is not allowed")));
            }
        }
    }

    if let Some(lib) = parsed.get("lib").and_then(Value::as_table) {
        if let Some(path) = lib.get("path").and_then(Value::as_str) {
            if !path.starts_with("src/") || path.split('/').any(|part| part == "..") {
                return Err(fail(format!("{relative}: lib.path is not allowed")));
            }
        }
    }

    if let Some(bin) = parsed.get("bin").and_then(Value::as_array) {
        for entry in bin {
            if let Some(path) = entry.get("path").and_then(Value::as_str) {
                if !path.starts_with("src/") || path.split('/').any(|part| part == "..") {
                    return Err(fail(format!("{relative}: bin.path is not allowed")));
                }
            }
        }
    }

    for table_name in DEP_TABLES {
        if let Some(table) = parsed.get(table_name).and_then(Value::as_table) {
            for (dependency, value) in table {
                if value.get("path").is_some() {
                    return Err(fail(format!(
                        "{relative}: {table_name}.{dependency}.path is not allowed"
                    )));
                }
            }
        }
    }

    if let Some(targets) = parsed.get("target").and_then(Value::as_table) {
        for (target_name, target) in targets {
            for table_name in DEP_TABLES {
                if let Some(table) = target.get(table_name).and_then(Value::as_table) {
                    for (dependency, value) in table {
                        if value.get("path").is_some() {
                            return Err(fail(format!(
                                "{relative}: target.{target_name}.{table_name}.{dependency}.path is not allowed"
                            )));
                        }
                    }
                }
            }
        }
    }

    if is_root {
        if let Some(workspace) = parsed.get("workspace").and_then(Value::as_table) {
            if let Some(deps) = workspace.get("dependencies").and_then(Value::as_table) {
                for (dependency, value) in deps {
                    if value.get("path").is_some() {
                        return Err(fail(format!(
                            "{relative}: workspace.dependencies.{dependency}.path is not allowed"
                        )));
                    }
                }
            }
        }
        if parsed.get("patch").is_some() {
            return Err(fail(format!("{relative}: patch is not allowed")));
        }
        if parsed.get("replace").is_some() {
            return Err(fail(format!("{relative}: replace is not allowed")));
        }
    }
    Ok(())
}

/// Guards that keep the crate source free of out-of-band file inclusion.
fn check_src_guards(root: &Path, inputs: &[String]) -> Result<(), Failure> {
    let include_bytes = Regex::new(r"\binclude_(str|bytes)\b").expect("valid pattern");
    let include = Regex::new(r"\binclude\b").expect("valid pattern");
    let cfg_attr = Regex::new(r"\bcfg_attr\b").expect("valid pattern");
    let path_attr = Regex::new(r"#\s*!?\s*\[\s*path\b").expect("valid pattern");
    for relative in inputs {
        if !relative.starts_with(SRC_BASE) {
            continue;
        }
        let bytes = fs::read(root.join(relative))
            .map_err(|error| fail(format!("{relative}: cannot read: {error}")))?;
        let text = String::from_utf8_lossy(&bytes);
        if include_bytes.is_match(&text) {
            return Err(fail(format!(
                "{relative}: include_str!/include_bytes! is not allowed"
            )));
        }
        if include.is_match(&text) || cfg_attr.is_match(&text) || path_attr.is_match(&text) {
            return Err(fail(format!("{relative}: include!/#[path] is not allowed")));
        }
    }
    Ok(())
}

pub fn compute(root: &Path) -> Result<String, Failure> {
    check_forbidden(root)?;
    check_manifest(root, CRATE_MANIFEST, false)?;
    check_manifest(root, "Cargo.toml", true)?;

    let inputs = list_inputs(root)?;
    check_src_guards(root, &inputs)?;

    let mut text = String::new();
    for relative in &inputs {
        let bytes = fs::read(root.join(relative))
            .map_err(|error| fail(format!("{relative}: cannot read: {error}")))?;
        text.push_str(relative);
        text.push('\t');
        text.push_str(&sha256_hex(&bytes));
        text.push('\n');
    }
    Ok(format!("sha256:{}", sha256_hex(text.as_bytes())))
}

/// Computes the digest, prints it and checks it against the committed value.
pub fn check(root: &Path, config_path: Option<&Path>) -> Result<String, Failure> {
    let computed = compute(root)?;
    println!("{computed}");
    let config_path = match config_path {
        Some(path) => path.to_path_buf(),
        None => root.join("config/package.json"),
    };
    let config = package_config::load(&config_path)?;
    if computed != config.source_digest {
        return Err(fail(format!(
            "expected {}, computed {computed}",
            config.source_digest
        )));
    }
    Ok(computed)
}

pub fn run(root: &Path, args: &[String]) -> Result<(), Failure> {
    let mut config_path: Option<PathBuf> = None;
    let mut index = 0;
    while index < args.len() {
        let arg = args[index].as_str();
        if arg == "--config" {
            let Some(value) = args.get(index + 1) else {
                return Err(fail("missing value for --config"));
            };
            let candidate = PathBuf::from(value);
            config_path = Some(if candidate.is_absolute() {
                candidate
            } else {
                root.join(candidate)
            });
            index += 2;
            continue;
        }
        index += 1;
    }
    check(root, config_path.as_deref())?;
    Ok(())
}

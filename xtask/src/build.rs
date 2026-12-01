//! Builds the host-state plugin package directory.
//!
//! Usage: `cargo run --locked --manifest-path xtask/Cargo.toml -- build --out <dir> --target <triple>`
//!
//! The authoritative guard for external file inclusion is the dep-info check
//! after cargo succeeds: it reads `target/<triple>/release/moc-host-state.d` and
//! ensures every prerequisite is a digest input or under
//! `<cargo home>/registry/src/`. Fast early checks for include/cfg_attr and
//! manifest restrictions live in the digest command.
//!
//! Rust equivalent of the former `scripts/host-state-build.ts`: same package
//! layout, same `build.json` fields, same `runtime.toml`, same messages.

use std::collections::BTreeSet;
use std::env;
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde::Serialize;

use crate::digest::{self, sha256_hex};
use crate::{Failure, package_config};

const ALLOWED_TARGETS: [(&str, &str); 2] = [
    ("x86_64-unknown-linux-musl", "linux"),
    ("aarch64-apple-darwin", "darwin"),
];

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct BuildJson {
    package_id: String,
    version: String,
    command: String,
    git_commit: String,
    source_digest: String,
    rustc_version: String,
    cargo_target: String,
    binary_sha256: String,
}

fn fail(message: impl Into<String>) -> Failure {
    Failure::new(format!("plugin:build: {}", message.into()), 2)
}

fn usage_error(message: impl Into<String>) -> Failure {
    fail(message)
}

fn platform_name() -> &'static str {
    if cfg!(target_os = "macos") {
        "darwin"
    } else if cfg!(target_os = "linux") {
        "linux"
    } else {
        "unknown"
    }
}

fn parse_args(args: &[String]) -> Result<(String, String), Failure> {
    let mut out: Option<String> = None;
    let mut target: Option<String> = None;
    let mut index = 0;
    while index < args.len() {
        let arg = args[index].as_str();
        if arg == "--out" && index + 1 < args.len() {
            out = Some(args[index + 1].clone());
            index += 2;
        } else if arg == "--target" && index + 1 < args.len() {
            target = Some(args[index + 1].clone());
            index += 2;
        } else {
            return Err(usage_error(format!("unknown argument {arg}")));
        }
    }
    match (out, target) {
        (Some(out), Some(target)) => Ok((out, target)),
        _ => Err(usage_error(
            "usage: cargo run --locked --manifest-path xtask/Cargo.toml -- build --out <dir> --target <triple>",
        )),
    }
}

fn run_capture(program: &str, args: &[&str]) -> Result<String, Failure> {
    let output = Command::new(program)
        .args(args)
        .output()
        .map_err(|error| Failure::new(format!("plugin:build: cannot run {program}: {error}"), 2))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(Failure::new(stderr.trim_end().to_string(), 2));
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
}

pub fn index_of_unescaped_colon(line: &str) -> Option<usize> {
    let bytes = line.as_bytes();
    for (index, byte) in bytes.iter().enumerate() {
        if *byte == b':' && (index == 0 || bytes[index - 1] != b'\\') {
            return Some(index);
        }
    }
    None
}

/// Splits the prerequisite list of one dep-info rule, honouring escaped spaces.
///
/// Works on characters, not bytes, so a non-ASCII checkout path survives intact.
pub fn split_prerequisites(input: &str) -> Vec<String> {
    let mut tokens: Vec<String> = Vec::new();
    let mut current = String::new();
    let mut previous_was_escape = false;
    for character in input.chars() {
        let is_whitespace = matches!(character, ' ' | '\t' | '\n' | '\r');
        if is_whitespace && !previous_was_escape {
            if !current.is_empty() {
                tokens.push(std::mem::take(&mut current));
            }
        } else {
            current.push(character);
        }
        previous_was_escape = character == '\\' && !previous_was_escape;
    }
    if !current.is_empty() {
        tokens.push(current);
    }
    tokens
        .into_iter()
        .map(|token| token.replace("\\ ", " "))
        .filter(|token| !token.is_empty())
        .collect()
}

fn check_dep_info(root: &Path, built_binary: &Path, cargo_home: &Path) -> Result<(), Failure> {
    let dep_info = built_binary.with_extension("d");
    if !dep_info.exists() {
        return Err(fail(format!("{}: dep-info not found", dep_info.display())));
    }
    let content = fs::read_to_string(&dep_info)
        .map_err(|error| fail(format!("{}: cannot read: {error}", dep_info.display())))?;
    let expected_target = built_binary.to_string_lossy().to_string();
    let mut target_line: Option<&str> = None;
    for raw_line in content.split('\n') {
        if raw_line.trim().is_empty() || raw_line.trim_start().starts_with('#') {
            continue;
        }
        let Some(colon) = index_of_unescaped_colon(raw_line) else {
            continue;
        };
        let matched = raw_line[..colon].trim().replace("\\ ", " ");
        if matched == expected_target {
            target_line = Some(raw_line);
            break;
        }
    }
    let Some(target_line) = target_line else {
        return Err(fail(format!(
            "{}: no rule for {}",
            dep_info.display(),
            built_binary.display()
        )));
    };
    let colon = index_of_unescaped_colon(target_line).expect("target line has a colon");
    let prerequisites = split_prerequisites(&target_line[colon + 1..]);
    let digest_inputs = digest::list_inputs(root)?;
    let allowed: BTreeSet<PathBuf> = digest_inputs
        .iter()
        .map(|relative| root.join(relative))
        .collect();
    let registry_prefix = cargo_home.join("registry/src");
    let mut offending: Vec<String> = Vec::new();
    for prerequisite in prerequisites {
        if prerequisite.is_empty() {
            continue;
        }
        let path = PathBuf::from(&prerequisite);
        if allowed.contains(&path) {
            continue;
        }
        if path.starts_with(&registry_prefix) {
            continue;
        }
        offending.push(prerequisite);
    }
    if !offending.is_empty() {
        let message = offending
            .iter()
            .map(|path| format!("plugin:build: {path} is not a digest input"))
            .collect::<Vec<String>>()
            .join("\n");
        return Err(Failure::new(message, 2));
    }
    Ok(())
}

fn copy_dir_json(source: &Path, destination: &Path) -> Result<(), Failure> {
    let entries = fs::read_dir(source)
        .map_err(|error| fail(format!("{}: cannot read: {error}", source.display())))?;
    for entry in entries {
        let entry =
            entry.map_err(|error| fail(format!("{}: cannot read: {error}", source.display())))?;
        let name = entry.file_name();
        if name.to_string_lossy().ends_with(".json") {
            fs::copy(entry.path(), destination.join(&name)).map_err(|error| {
                fail(format!("{}: cannot copy: {error}", entry.path().display()))
            })?;
        }
    }
    Ok(())
}

pub fn run(root: &Path, args: &[String]) -> Result<(), Failure> {
    let (out, target) = parse_args(args)?;
    let out_dir = if Path::new(&out).is_absolute() {
        PathBuf::from(&out)
    } else {
        root.join(&out)
    };

    let Some((_, platform)) = ALLOWED_TARGETS.iter().find(|(name, _)| *name == target) else {
        return Err(usage_error(format!("unknown target {target}")));
    };
    if *platform != platform_name() {
        return Err(usage_error(format!(
            "target {target} cannot be built on {}",
            platform_name()
        )));
    }

    // The digest command compares the computed digest with the committed one and
    // fails on mismatch, so a stale digest cannot be built.
    digest::check(root, None)?;

    let config = package_config::load(&root.join("config/package.json"))?;
    let version = config.version.clone();
    let source_digest = config.source_digest.clone();

    if out_dir.exists() {
        if !out_dir.is_dir() {
            return Err(usage_error(format!("output path {out} is not a directory")));
        }
        let empty = fs::read_dir(&out_dir)
            .map_err(|error| fail(format!("{out}: cannot read: {error}")))?
            .next()
            .is_none();
        if !empty {
            return Err(usage_error(format!("output directory {out} is not empty")));
        }
    } else {
        fs::create_dir_all(&out_dir)
            .map_err(|error| fail(format!("{out}: cannot create: {error}")))?;
    }

    let git_commit = run_capture("git", &["rev-parse", "HEAD"])?;

    let rustc = env::var("RUSTC").unwrap_or_else(|_| "rustc".to_string());
    let rustc_version = run_capture(&rustc, &["--version"])?;

    let cargo_home = match env::var("CARGO_HOME") {
        Ok(value) => PathBuf::from(value),
        Err(_) => match env::var("HOME") {
            Ok(home) => PathBuf::from(home).join(".cargo"),
            Err(_) => return Err(usage_error("CARGO_HOME or HOME must be set")),
        },
    };

    // Third remap for rust-src sysroot to make binary deterministic
    let sysroot =
        run_capture(&rustc, &["--print", "sysroot"]).map_err(|_| fail("cannot read sysroot"))?;
    if sysroot.is_empty() {
        return Err(fail("cannot read sysroot"));
    }
    let verbose = run_capture(&rustc, &["-vV"]).map_err(|_| fail("cannot read commit hash"))?;
    let commit_hash = verbose
        .lines()
        .find_map(|line| line.strip_prefix("commit-hash:"))
        .map(str::trim)
        .unwrap_or_default()
        .to_string();
    if commit_hash.is_empty() {
        return Err(fail("cannot read commit hash"));
    }

    let remap_flags = [
        format!("--remap-path-prefix={}=.", root.to_string_lossy()),
        format!("--remap-path-prefix={}=cargo", cargo_home.to_string_lossy()),
        format!("--remap-path-prefix={sysroot}/lib/rustlib/src/rust=/rustc/{commit_hash}"),
    ];
    let encoded_rustflags = remap_flags.join("\u{1f}");

    let target_dir = root.join("target");
    let status = {
        let mut command = Command::new("cargo");
        command
            .args([
                "build",
                "--release",
                "--locked",
                "--target",
                &target,
                "--target-dir",
            ])
            .arg(&target_dir)
            .args(["-p", "moc-host-state"])
            // The tooling is its own workspace, so cargo must be told which
            // workspace to build even when xtask is invoked from elsewhere.
            .current_dir(root)
            .env_remove("RUSTFLAGS")
            .env_remove("CARGO_ENCODED_RUSTFLAGS")
            .env_remove("CARGO_BUILD_DEP_INFO_BASEDIR")
            .env("CARGO_ENCODED_RUSTFLAGS", OsString::from(encoded_rustflags));
        command
            .status()
            .map_err(|error| fail(format!("cannot run cargo: {error}")))?
    };
    if !status.success() {
        return Err(Failure::new(String::new(), 2));
    }

    let built_binary = target_dir
        .join(&target)
        .join("release")
        .join("moc-host-state");
    check_dep_info(root, &built_binary, &cargo_home)?;

    let package_dir = out_dir.join(format!("moc-host-state-{version}-{target}"));
    let bin_dir = package_dir.join("bin");
    fs::create_dir_all(&bin_dir)
        .map_err(|error| fail(format!("{}: cannot create: {error}", bin_dir.display())))?;
    let bin_path = bin_dir.join("moc-host-state");
    fs::copy(&built_binary, &bin_path)
        .map_err(|error| fail(format!("{}: cannot copy: {error}", bin_path.display())))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut permissions = fs::metadata(&bin_path)
            .map_err(|error| fail(format!("{}: cannot stat: {error}", bin_path.display())))?
            .permissions();
        permissions.set_mode(0o755);
        fs::set_permissions(&bin_path, permissions)
            .map_err(|error| fail(format!("{}: cannot chmod: {error}", bin_path.display())))?;
    }
    let config_dir = package_dir.join("config/scenarios");
    fs::create_dir_all(&config_dir)
        .map_err(|error| fail(format!("{}: cannot create: {error}", config_dir.display())))?;
    for name in ["plugin.json", "probe.json"] {
        fs::copy(
            root.join("config").join(name),
            package_dir.join("config").join(name),
        )
        .map_err(|error| fail(format!("config/{name}: cannot copy: {error}")))?;
    }
    copy_dir_json(&root.join("config/scenarios"), &config_dir)?;

    let binary_bytes = fs::read(&bin_path)
        .map_err(|error| fail(format!("{}: cannot read: {error}", bin_path.display())))?;
    let build_json = BuildJson {
        package_id: config.id.clone(),
        version: version.clone(),
        command: config.command.clone(),
        git_commit,
        source_digest,
        rustc_version,
        cargo_target: target.clone(),
        binary_sha256: sha256_hex(&binary_bytes),
    };
    let mut rendered = serde_json::to_string_pretty(&build_json)
        .map_err(|error| fail(format!("cannot serialize build.json: {error}")))?;
    rendered.push('\n');
    fs::write(package_dir.join("build.json"), rendered)
        .map_err(|error| fail(format!("build.json: cannot write: {error}")))?;

    let runtime_toml = [
        "schema = 1".to_string(),
        format!("id = \"{}\"", config.id),
        format!("version = \"{version}\""),
        "runtime_api = 1".to_string(),
        "requires = [\"package-commands-v1\"]".to_string(),
        String::new(),
        format!("[commands.{}]", config.command),
        "program = \"bin/moc-host-state\"".to_string(),
        "args = []".to_string(),
        "expose = \"peers\"".to_string(),
        String::new(),
    ]
    .join("\n");
    fs::write(package_dir.join("runtime.toml"), runtime_toml)
        .map_err(|error| fail(format!("runtime.toml: cannot write: {error}")))?;

    println!("plugin:build: wrote 1 package(s) to {out}");
    Ok(())
}

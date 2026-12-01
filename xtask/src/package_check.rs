//! Checks a built plugin package directory.
//!
//! Usage: `cargo run --locked --manifest-path xtask/Cargo.toml -- package-check <dir> [<dir>]`
//!
//! With one directory it verifies the binary mode (`0755`), that `build.json`
//! carries every expected field and that `binarySha256` matches the binary. With
//! two directories it also requires both binaries to be identical, which is the
//! reproducibility check the release workflow runs after a clean rebuild.

use std::fs;
use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::Failure;
use crate::digest::sha256_hex;

struct Package {
    dir: PathBuf,
    build_json: Value,
}

fn load(dir: &Path) -> Result<Package, Failure> {
    let build_path = dir.join("build.json");
    let text = fs::read_to_string(&build_path).map_err(|error| {
        Failure::new(format!("{}: cannot read: {error}", build_path.display()), 1)
    })?;
    let build_json: Value = serde_json::from_str(&text)
        .map_err(|error| Failure::new(format!("{}: not JSON: {error}", build_path.display()), 1))?;
    Ok(Package {
        dir: dir.to_path_buf(),
        build_json,
    })
}

fn string_field(build_json: &Value, key: &str) -> Result<String, Failure> {
    match build_json.get(key) {
        Some(Value::String(text)) => Ok(text.clone()),
        Some(_) => Err(Failure::new(
            format!("build.json: {key} is not a string"),
            1,
        )),
        None => Err(Failure::new(format!("build.json: missing {key}"), 1)),
    }
}

fn verify(package: &Package) -> Result<(), Failure> {
    for key in [
        "packageId",
        "version",
        "command",
        "gitCommit",
        "sourceDigest",
        "rustcVersion",
        "cargoTarget",
        "binarySha256",
    ] {
        string_field(&package.build_json, key)?;
    }
    let expected_dir = format!(
        "moc-host-state-{}-{}",
        string_field(&package.build_json, "version")?,
        string_field(&package.build_json, "cargoTarget")?
    );
    let actual_dir = package
        .dir
        .file_name()
        .map(|name| name.to_string_lossy().to_string())
        .unwrap_or_default();
    if actual_dir != expected_dir {
        return Err(Failure::new(
            format!(
                "{}: expected directory name {expected_dir}",
                package.dir.display()
            ),
            1,
        ));
    }
    let bin = package.dir.join("bin").join("moc-host-state");
    let metadata = fs::metadata(&bin)
        .map_err(|error| Failure::new(format!("{}: cannot stat: {error}", bin.display()), 1))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = metadata.permissions().mode() & 0o777;
        if mode != 0o755 {
            return Err(Failure::new(
                format!("{}: mode {mode:o} != 755", bin.display()),
                1,
            ));
        }
    }
    let bytes = fs::read(&bin)
        .map_err(|error| Failure::new(format!("{}: cannot read: {error}", bin.display()), 1))?;
    let actual = sha256_hex(&bytes);
    let expected = string_field(&package.build_json, "binarySha256")?;
    if actual != expected {
        return Err(Failure::new(
            format!("{}: binarySha256 {expected} != {actual}", bin.display()),
            1,
        ));
    }
    Ok(())
}

pub fn run(_root: &Path, args: &[String]) -> Result<(), Failure> {
    if args.is_empty() || args.len() > 2 {
        return Err(Failure::new(
            "Usage: cargo run --locked --manifest-path xtask/Cargo.toml -- package-check <dir> [<dir>]",
            1,
        ));
    }
    let mut packages = Vec::new();
    for dir in args {
        let package = load(Path::new(dir))?;
        verify(&package)?;
        println!("ok package <- {dir}");
        packages.push(package);
    }
    if packages.len() == 2 {
        let first = string_field(&packages[0].build_json, "binarySha256")?;
        let second = string_field(&packages[1].build_json, "binarySha256")?;
        println!("sha {}: {first}", args[0]);
        println!("sha {}: {second}", args[1]);
        if first != second {
            return Err(Failure::new(
                format!("binarySha256 changed {first} vs {second}"),
                1,
            ));
        }
    }
    Ok(())
}

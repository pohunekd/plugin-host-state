//! Behaviour tests for the build tooling: digest inputs and guards, package
//! config validation, contract validation and the dep-info parsers.

use std::fs;
use std::path::{Path, PathBuf};

use serde_json::json;
use xtask::build::{index_of_unescaped_colon, split_prerequisites};
use xtask::{contract_check, digest, package_check, package_config};

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("xtask lives in a crate directory")
        .to_path_buf()
}

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "xtask-test-{name}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .subsec_nanos()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn write(path: &Path, text: &str) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(path, text).unwrap();
}

/// A minimal tree that satisfies the digest input list.
fn minimal_tree(root: &Path) {
    write(&root.join("Cargo.toml"), "[workspace]\nmembers = []\n");
    write(&root.join("Cargo.lock"), "version = 4\n");
    write(
        &root.join("crates/moc-host-state/Cargo.toml"),
        "[package]\nname = \"moc-host-state\"\nversion = \"0.0.0\"\n",
    );
    write(
        &root.join("crates/moc-host-state/src/lib.rs"),
        "pub fn f() {}\n",
    );
    write(&root.join("config/plugin.json"), "{}\n");
    write(&root.join("config/probe.json"), "{}\n");
    write(&root.join("config/scenarios/desktop.json"), "{}\n");
}

#[test]
fn digest_matches_the_committed_source_digest() {
    let root = repo_root();
    let config = package_config::load(&root.join("config/package.json")).unwrap();
    let computed = digest::compute(&root).unwrap();
    assert_eq!(computed, config.source_digest);
}

#[test]
fn digest_covers_exactly_the_documented_inputs() {
    let root = scratch("digest-inputs");
    minimal_tree(&root);
    write(
        &root.join("crates/moc-host-state/src/nested/deep.rs"),
        "//\n",
    );
    write(&root.join("crates/moc-host-state/src/notes.txt"), "note\n");
    write(&root.join("crates/moc-host-state/README.md"), "readme\n");
    write(&root.join("config/scenarios/extra.json"), "{}\n");
    write(&root.join("config/scenarios/ignored.txt"), "text\n");
    let inputs = digest::list_inputs(&root).unwrap();
    assert_eq!(
        inputs,
        vec![
            "Cargo.lock".to_string(),
            "Cargo.toml".to_string(),
            "config/plugin.json".to_string(),
            "config/probe.json".to_string(),
            "config/scenarios/desktop.json".to_string(),
            "config/scenarios/extra.json".to_string(),
            "crates/moc-host-state/Cargo.toml".to_string(),
            "crates/moc-host-state/src/lib.rs".to_string(),
            "crates/moc-host-state/src/nested/deep.rs".to_string(),
            "crates/moc-host-state/src/notes.txt".to_string(),
        ]
    );
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn digest_is_sensitive_to_every_input() {
    let root = scratch("digest-sensitive");
    minimal_tree(&root);
    let baseline = digest::compute(&root).unwrap();
    for relative in [
        "Cargo.toml",
        "Cargo.lock",
        "crates/moc-host-state/Cargo.toml",
        "crates/moc-host-state/src/lib.rs",
        "config/plugin.json",
        "config/probe.json",
        "config/scenarios/desktop.json",
    ] {
        let path = root.join(relative);
        let original = fs::read_to_string(&path).unwrap();
        write(&path, &format!("{original}\n"));
        let changed = digest::compute(&root).unwrap();
        assert_ne!(baseline, changed, "{relative} is not covered by the digest");
        write(&path, &original);
    }
    assert_eq!(digest::compute(&root).unwrap(), baseline);
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn digest_rejects_a_cargo_config() {
    let root = scratch("digest-cargo-config");
    minimal_tree(&root);
    write(&root.join(".cargo/config.toml"), "[alias]\n");
    let error = digest::compute(&root).unwrap_err();
    assert_eq!(error.code, 2);
    assert_eq!(
        error.message,
        "plugin:digest: .cargo/config.toml is not allowed (it changes the build outside the digest inputs)"
    );
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn digest_rejects_path_dependencies() {
    let root = scratch("digest-path-dep");
    minimal_tree(&root);
    write(
        &root.join("crates/moc-host-state/Cargo.toml"),
        "[package]\nname = \"moc-host-state\"\nversion = \"0.0.0\"\n\n[dependencies]\nhelper = { path = \"../helper\" }\n",
    );
    let error = digest::compute(&root).unwrap_err();
    assert_eq!(
        error.message,
        "plugin:digest: crates/moc-host-state/Cargo.toml: dependencies.helper.path is not allowed"
    );
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn digest_rejects_external_file_inclusion() {
    let root = scratch("digest-include");
    minimal_tree(&root);
    write(
        &root.join("crates/moc-host-state/src/lib.rs"),
        "pub const X: &str = include_str!(\"../../config/plugin.json\");\n",
    );
    let error = digest::compute(&root).unwrap_err();
    assert_eq!(
        error.message,
        "plugin:digest: crates/moc-host-state/src/lib.rs: include_str!/include_bytes! is not allowed"
    );
    write(
        &root.join("crates/moc-host-state/src/lib.rs"),
        "include!(\"x.rs\");\n",
    );
    let error = digest::compute(&root).unwrap_err();
    assert_eq!(
        error.message,
        "plugin:digest: crates/moc-host-state/src/lib.rs: include!/#[path] is not allowed"
    );
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn digest_rejects_a_build_script() {
    let root = scratch("digest-build-rs");
    minimal_tree(&root);
    write(
        &root.join("crates/moc-host-state/build.rs"),
        "fn main() {}\n",
    );
    let error = digest::compute(&root).unwrap_err();
    assert!(
        error
            .message
            .ends_with("build.rs is not allowed (it changes the build outside the digest inputs)")
    );
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn digest_rejects_a_symlinked_source_file() {
    let root = scratch("digest-symlink");
    minimal_tree(&root);
    let real = root.join("src-outside.rs");
    write(&real, "pub fn g() {}\n");
    let link = root.join("crates/moc-host-state/src/linked.rs");
    #[cfg(unix)]
    std::os::unix::fs::symlink(&real, &link).unwrap();
    let error = digest::compute(&root).unwrap_err();
    assert_eq!(
        error.message,
        "plugin:digest: crates/moc-host-state/src/linked.rs is not allowed (symlinked source file)"
    );
    let _ = fs::remove_dir_all(&root);
}

/// The build tooling must stay out of the repository workspace: a shared lockfile
/// would move the digest of an already released version and ship two different
/// binaries under one version.
#[test]
fn tooling_is_its_own_workspace() {
    let root = repo_root();
    let manifest = fs::read_to_string(root.join("xtask/Cargo.toml")).unwrap();
    assert!(
        manifest.contains("[workspace]"),
        "xtask/Cargo.toml must declare its own workspace"
    );
    assert!(
        root.join("xtask/Cargo.lock").is_file(),
        "xtask/Cargo.lock must be committed"
    );
    let workspace: toml::Value =
        toml::from_str(&fs::read_to_string(root.join("Cargo.toml")).unwrap()).unwrap();
    let members = workspace
        .get("workspace")
        .and_then(|table| table.get("members"))
        .and_then(|value| value.as_array())
        .expect("the root manifest lists workspace members");
    let members: Vec<&str> = members.iter().filter_map(|value| value.as_str()).collect();
    assert_eq!(members, vec!["crates/moc-host-state"]);
}

#[test]
fn package_config_accepts_the_committed_file() {
    let config = package_config::load(&repo_root().join("config/package.json")).unwrap();
    assert_eq!(config.id, "moc.host-state");
    assert_eq!(config.command, "host-state");
    assert!(config.version.starts_with("0.6."));
}

#[test]
fn package_config_rejects_extra_missing_and_malformed_keys() {
    let root = scratch("package-config");
    let path = root.join("package.json");
    let valid = json!({
        "id": "moc.host-state",
        "version": "0.6.0",
        "sourceDigest": format!("sha256:{}", "a".repeat(64)),
        "command": "host-state",
    });

    write(&path, &serde_json::to_string_pretty(&valid).unwrap());
    assert!(package_config::load(&path).is_ok());

    let mut missing = valid.clone();
    missing.as_object_mut().unwrap().remove("command");
    write(&path, &missing.to_string());
    assert_eq!(
        package_config::load(&path).unwrap_err().message,
        "config package.json: invalid command"
    );

    let mut extra = valid.clone();
    extra
        .as_object_mut()
        .unwrap()
        .insert("surprise".to_string(), json!(1));
    write(&path, &extra.to_string());
    assert_eq!(
        package_config::load(&path).unwrap_err().message,
        "config package.json: invalid surprise"
    );

    for (key, value) in [
        ("id", json!("Moc.Host-State")),
        ("version", json!("0.6")),
        ("sourceDigest", json!("sha256:abc")),
        ("command", json!("Host_State")),
    ] {
        let mut malformed = valid.clone();
        malformed
            .as_object_mut()
            .unwrap()
            .insert(key.to_string(), value);
        write(&path, &malformed.to_string());
        assert_eq!(
            package_config::load(&path).unwrap_err().message,
            format!("config package.json: invalid {key}")
        );
    }

    write(&path, "[]");
    assert_eq!(
        package_config::load(&path).unwrap_err().message,
        "config package.json: invalid package"
    );
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn contract_accepts_the_fixtures() {
    contract_check::run(&repo_root(), &[]).unwrap();
}

#[test]
fn contract_rejects_a_hostile_document() {
    let root = repo_root();
    let validator = contract_check::build_validator(&root).unwrap();
    let text = fs::read_to_string(root.join("contracts/v1/fixtures/host-capacity.json")).unwrap();
    let valid: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert!(contract_check::validate(&validator, &valid).is_empty());

    let mut hostile = valid.clone();
    hostile
        .as_object_mut()
        .unwrap()
        .insert("surprise".to_string(), json!(1));
    assert!(!contract_check::validate(&validator, &hostile).is_empty());

    let mut missing = valid.clone();
    missing.as_object_mut().unwrap().remove("gpu");
    assert!(!contract_check::validate(&validator, &missing).is_empty());

    let mut bad_timestamp = valid;
    bad_timestamp
        .as_object_mut()
        .unwrap()
        .insert("timestamp".to_string(), json!("2026-13-45T99:99:99Z"));
    assert!(!contract_check::validate(&validator, &bad_timestamp).is_empty());
}

#[test]
fn dep_info_prerequisites_split_on_unescaped_whitespace() {
    assert_eq!(
        split_prerequisites("/a/b\\ c/d.rs /e/f.rs\t/g/h.rs"),
        vec![
            "/a/b c/d.rs".to_string(),
            "/e/f.rs".to_string(),
            "/g/h.rs".to_string(),
        ]
    );
    assert_eq!(split_prerequisites("  \n\t "), Vec::<String>::new());
}

#[test]
fn dep_info_prerequisites_keep_non_ascii_paths_intact() {
    assert_eq!(
        split_prerequisites("/tmp/slo\u{017e}k/a b.rs /tmp/c"),
        vec![
            "/tmp/slo\u{017e}k/a".to_string(),
            "b.rs".to_string(),
            "/tmp/c".to_string()
        ]
    );
    assert_eq!(
        split_prerequisites("/tmp/slo\u{017e}k/a\\ b.rs"),
        vec!["/tmp/slo\u{017e}k/a b.rs".to_string()]
    );
}

#[test]
fn dep_info_target_uses_the_first_unescaped_colon() {
    assert_eq!(index_of_unescaped_colon("/a/b: c"), Some(4));
    assert_eq!(index_of_unescaped_colon("/a/b\\:c: d"), Some(7));
    assert_eq!(index_of_unescaped_colon("/a/b"), None);
}

#[test]
fn package_check_rejects_an_inconsistent_package() {
    let root = scratch("package-check");
    let package = root.join("moc-host-state-0.6.0-x86_64-unknown-linux-musl");
    write(&package.join("bin/moc-host-state"), "binary\n");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut permissions = fs::metadata(package.join("bin/moc-host-state"))
            .unwrap()
            .permissions();
        permissions.set_mode(0o755);
        fs::set_permissions(package.join("bin/moc-host-state"), permissions).unwrap();
    }
    let digest = digest::sha256_hex(b"binary\n");
    let build_json = json!({
        "packageId": "moc.host-state",
        "version": "0.6.0",
        "command": "host-state",
        "gitCommit": "0".repeat(40),
        "sourceDigest": format!("sha256:{}", "a".repeat(64)),
        "rustcVersion": "rustc 1.99.1",
        "cargoTarget": "x86_64-unknown-linux-musl",
        "binarySha256": digest,
    });
    write(
        &package.join("build.json"),
        &serde_json::to_string_pretty(&build_json).unwrap(),
    );
    let package_arg = package.to_string_lossy().to_string();
    package_check::run(&root, std::slice::from_ref(&package_arg)).unwrap();

    let mut mismatched = build_json.clone();
    mismatched
        .as_object_mut()
        .unwrap()
        .insert("binarySha256".to_string(), json!("b".repeat(64)));
    write(
        &package.join("build.json"),
        &serde_json::to_string_pretty(&mismatched).unwrap(),
    );
    let error = package_check::run(&root, &[package_arg]).unwrap_err();
    assert!(error.message.contains("binarySha256"));

    write(&package.join("bin/moc-host-state"), "binary\n");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut permissions = fs::metadata(package.join("bin/moc-host-state"))
            .unwrap()
            .permissions();
        permissions.set_mode(0o644);
        fs::set_permissions(package.join("bin/moc-host-state"), permissions).unwrap();
    }
    let error = package_check::run(&root, &[package.to_string_lossy().to_string()]).unwrap_err();
    assert!(error.message.contains("mode 644"));
    let _ = fs::remove_dir_all(&root);
}

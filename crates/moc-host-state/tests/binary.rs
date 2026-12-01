use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;
use std::time::{Duration, SystemTime};

/// A fully materialized plugin package directory: the binary under test plus
/// the configuration it resolves relative to itself.
struct Fixture {
    bin: PathBuf,
    config: PathBuf,
}

impl Fixture {
    fn scenario(&self, name: &str) -> PathBuf {
        self.config.join("scenarios").join(format!("{}.json", name))
    }
}

fn workspace_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../")
}

fn tmp_dir(prefix: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "moc-binary-test-{}-{}-{}",
        prefix,
        std::process::id(),
        SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .subsec_nanos()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

/// Removes fixture directories left behind by earlier, crashed or killed runs.
///
/// The shared fixture is created once per test process and cannot be removed by
/// a test, because the sibling test may still need it. Fresh directories are
/// never touched, so a concurrently running test process is safe.
fn sweep_stale_fixtures() {
    let entries = match fs::read_dir(std::env::temp_dir()) {
        Ok(entries) => entries,
        Err(_) => return,
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        if !name.to_string_lossy().starts_with("moc-binary-test-") {
            continue;
        }
        let stale = fs::metadata(entry.path())
            .and_then(|meta| meta.modified())
            .ok()
            .and_then(|modified| SystemTime::now().duration_since(modified).ok())
            .map(|age| age > Duration::from_secs(3600))
            .unwrap_or(false);
        if stale {
            let _ = fs::remove_dir_all(entry.path());
        }
    }
}

/// Copies the configuration that the binary resolves relative to itself.
fn copy_config(config_dst: &Path) {
    fs::create_dir_all(config_dst.join("scenarios")).unwrap();
    let root = workspace_root();
    fs::copy(
        root.join("config/plugin.json"),
        config_dst.join("plugin.json"),
    )
    .unwrap();
    fs::copy(
        root.join("config/probe.json"),
        config_dst.join("probe.json"),
    )
    .unwrap();
    for entry in fs::read_dir(root.join("config/scenarios")).unwrap() {
        let entry = entry.unwrap();
        let name = entry.file_name();
        if name.to_string_lossy().ends_with(".json") {
            fs::copy(entry.path(), config_dst.join("scenarios").join(&name)).unwrap();
        }
    }
}

/// The plugin package under test, materialized once per test process.
///
/// Building it must never overlap a `fork`: `fs::copy` opens the destination with
/// `O_WRONLY`, and `O_CLOEXEC` closes a descriptor at `exec`, not at `fork`. A
/// child forked by the sibling test while such a copy is in flight inherits the
/// write descriptor and blocks `execve` of that very file with `ETXTBSY` ("Text
/// file busy") until the child reaches its own `exec`. Building the fixture
/// exactly once, behind `OnceLock`, makes the sibling test wait for the copy
/// instead of forking, so no write descriptor exists once any test executes the
/// fixture (issue 1).
fn fixture() -> &'static Fixture {
    static FIXTURE: OnceLock<Fixture> = OnceLock::new();
    FIXTURE.get_or_init(|| {
        sweep_stale_fixtures();
        let dir =
            std::env::temp_dir().join(format!("moc-binary-test-fixture-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let bin_dir = dir.join("bin");
        fs::create_dir_all(&bin_dir).unwrap();
        let bin = bin_dir.join("moc-host-state");
        fs::copy(PathBuf::from(env!("CARGO_BIN_EXE_moc-host-state")), &bin).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mut perms = fs::metadata(&bin).unwrap().permissions();
            perms.set_mode(0o755);
            fs::set_permissions(&bin, perms).unwrap();
        }
        let config = dir.join("config");
        copy_config(&config);
        // Point plugin.json at a missing host file so the run never depends on
        // the machine's /etc content (the facts carry the hostAlias instead).
        // Written once, before any test can fork, so no assertion observes a
        // partially written configuration.
        let missing_host = dir.join("absent").join("host.json");
        fs::write(
            config.join("plugin.json"),
            format!("{{\"hostFile\":\"{}\"}}", missing_host.to_string_lossy()),
        )
        .unwrap();
        Fixture { bin, config }
    })
}

fn minify_json(text: &str) -> String {
    let mut out = String::new();
    let mut in_str = false;
    let mut escape = false;
    for ch in text.chars() {
        if in_str {
            out.push(ch);
            if escape {
                escape = false;
            } else if ch == '\\' {
                escape = true;
            } else if ch == '"' {
                in_str = false;
            }
        } else if ch == '"' {
            in_str = true;
            out.push(ch);
        } else if ch.is_whitespace() {
            continue;
        } else {
            out.push(ch);
        }
    }
    out
}

fn run_bin(bin: &Path, args: &[&str]) -> std::process::Output {
    let mut cmd = Command::new(bin);
    cmd.args(args);
    cmd.env("TZ", "UTC");
    cmd.output().unwrap()
}

#[test]
fn binary_runs_in_package_layout() {
    let package = fixture();
    let bin = package.bin.as_path();

    let root = workspace_root();
    let golden_path = root.join("tests/fixtures/probe/scenarios/desktop-mains.json");
    let golden_text = fs::read_to_string(&golden_path).unwrap();
    let minified = minify_json(&golden_text);
    let expected = minified + "\n";

    // --scenario desktop-mains
    let out = run_bin(bin, &["--scenario", "desktop-mains"]);
    assert_eq!(
        out.status.code(),
        Some(0),
        "scenario exit 0, stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(out.stderr.len(), 0, "stderr empty for success");
    let stdout = String::from_utf8(out.stdout).unwrap();
    assert_eq!(stdout, expected, "scenario desktop-mains mismatch");

    // --facts <desktop-mains> --scenario login-active (facts win)
    let scenario_path = package.scenario("desktop-mains");
    let out2 = run_bin(
        bin,
        &[
            "--facts",
            scenario_path.to_str().unwrap(),
            "--scenario",
            "login-active",
        ],
    );
    assert_eq!(
        out2.status.code(),
        Some(0),
        "facts+scenario exit 0, stderr: {}",
        String::from_utf8_lossy(&out2.stderr)
    );
    assert_eq!(out2.stderr.len(), 0);
    let stdout2 = String::from_utf8(out2.stdout).unwrap();
    assert_eq!(stdout2, expected, "facts win mismatch");

    // -- --scenario desktop-mains (leading -- dropped, Bun argv parity)
    let out3 = run_bin(bin, &["--", "--scenario", "desktop-mains"]);
    assert_eq!(
        out3.status.code(),
        Some(0),
        "leading -- exit 0, stderr: {}",
        String::from_utf8_lossy(&out3.stderr)
    );
    assert_eq!(out3.stderr.len(), 0);
    let stdout3 = String::from_utf8(out3.stdout).unwrap();
    assert_eq!(stdout3, expected, "leading -- scenario mismatch");

    // --scenario x/../desktop-mains (path.join lexical normalization)
    let out4 = run_bin(bin, &["--scenario", "x/../desktop-mains"]);
    assert_eq!(
        out4.status.code(),
        Some(0),
        "x/../ exit 0, stderr: {}",
        String::from_utf8_lossy(&out4.stderr)
    );
    assert_eq!(out4.stderr.len(), 0);
    let stdout4 = String::from_utf8(out4.stdout).unwrap();
    assert_eq!(stdout4, expected, "x/../desktop-mains mismatch");

    // last-wins and empty-as-absent: --facts "" --scenario login-active --scenario desktop-mains
    let out5 = run_bin(
        bin,
        &[
            "--facts",
            "",
            "--scenario",
            "login-active",
            "--scenario",
            "desktop-mains",
        ],
    );
    assert_eq!(
        out5.status.code(),
        Some(0),
        "last-wins exit 0, stderr: {}",
        String::from_utf8_lossy(&out5.stderr)
    );
    assert_eq!(out5.stderr.len(), 0);
    let stdout5 = String::from_utf8(out5.stdout).unwrap();
    assert_eq!(stdout5, expected, "last-wins mismatch");
}

#[test]
fn binary_exit_codes() {
    let package = fixture();
    let bin = package.bin.as_path();
    let tmp = tmp_dir("exit");

    // --bogus
    let out = run_bin(bin, &["--bogus"]);
    assert_eq!(out.status.code(), Some(2));
    assert_eq!(out.stdout.len(), 0);
    assert_eq!(
        String::from_utf8(out.stderr).unwrap(),
        "moc-host-state: unknown argument\n"
    );

    // trailing --facts without value
    let out = run_bin(bin, &["--facts"]);
    assert_eq!(out.status.code(), Some(2));
    assert_eq!(out.stdout.len(), 0);
    assert_eq!(
        String::from_utf8(out.stderr).unwrap(),
        "moc-host-state: unknown argument\n"
    );

    // --scenario alone
    let out = run_bin(bin, &["--scenario"]);
    assert_eq!(out.status.code(), Some(2));
    assert_eq!(out.stdout.len(), 0);
    assert_eq!(
        String::from_utf8(out.stderr).unwrap(),
        "moc-host-state: unknown argument\n"
    );

    // missing host file (no hostAlias fact, plugin.json points at absent)
    let empty_facts = tmp.join("empty.json");
    fs::write(&empty_facts, "{}").unwrap();
    let out = run_bin(bin, &["--facts", empty_facts.to_str().unwrap()]);
    assert_eq!(
        out.status.code(),
        Some(1),
        "missing host should exit 1, stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(out.stdout.len(), 0);
    assert!(
        !out.stderr.is_empty(),
        "stderr should contain error for missing host"
    );

    // invalid facts file
    let bad_facts = tmp.join("bad.json");
    fs::write(&bad_facts, "{ not json").unwrap();
    let out = run_bin(bin, &["--facts", bad_facts.to_str().unwrap()]);
    assert_eq!(
        out.status.code(),
        Some(1),
        "invalid facts should exit 1, stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(out.stdout.len(), 0);
    assert!(!out.stderr.is_empty());

    // --facts --scenario (flag takes next argument whatever it is)
    let out = run_bin(bin, &["--facts", "--scenario"]);
    assert_eq!(out.status.code(), Some(1));
    assert_eq!(out.stdout.len(), 0);
    assert_eq!(
        String::from_utf8(out.stderr).unwrap(),
        "--scenario: ENOENT\n"
    );

    let _ = fs::remove_dir_all(&tmp);
}

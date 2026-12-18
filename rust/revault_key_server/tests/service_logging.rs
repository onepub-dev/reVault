use std::process::Command;

#[test]
fn version_is_successful_and_only_printed_to_stdout() {
    for flag in ["--version", "-V"] {
        let output = Command::new(env!("CARGO_BIN_EXE_revault_key_server"))
            .arg(flag)
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        assert!(output.stderr.is_empty());
        assert_eq!(
            String::from_utf8(output.stdout).unwrap().trim(),
            format!("revault_key_server {}", env!("CARGO_PKG_VERSION"))
        );
    }
}

#[test]
fn journal_mode_reports_a_startup_failure_once_without_a_file() {
    let directory = tempfile::tempdir().unwrap();
    let log = directory.path().join("server.log");
    let output = Command::new(env!("CARGO_BIN_EXE_revault_key_server"))
        .args(["run", "--config"])
        .arg(directory.path().join("missing.toml"))
        .env("REVAULT_KEY_SERVER_JOURNAL", "1")
        .env("REVAULT_KEY_SERVER_LOG", &log)
        .output()
        .unwrap();
    assert!(!output.status.success());
    let error = String::from_utf8(output.stderr).unwrap();
    assert!(
        error.starts_with("<3>ERROR TOML configuration is no longer supported"),
        "{error}"
    );
    assert!(error.contains("signed Lockbox"));
    assert_eq!(error.lines().count(), 1);
    assert!(output.stdout.is_empty());
    assert!(!log.exists());
}

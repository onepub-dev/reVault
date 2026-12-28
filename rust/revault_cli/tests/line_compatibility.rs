//! Bidirectional persisted-format compatibility with an already released CLI.
//! Run explicitly with REVAULT_COMPAT_BASELINE_BIN pointing to the release binary.
mod common;

use common::{CommandTestExt, TestAgentGuard, TestTempDir};
use std::path::Path;
use std::process::{Command, Output};

#[test]
#[ignore = "requires the published compatibility-line baseline CLI"]
fn published_baseline_matches_the_declared_compatibility_role() {
    let baseline = std::env::var_os("REVAULT_COMPAT_BASELINE_BIN")
        .expect("REVAULT_COMPAT_BASELINE_BIN must identify the published baseline CLI");
    let baseline = Path::new(&baseline);
    let candidate = Path::new(env!("CARGO_BIN_EXE_lockbox"));
    let declaration: serde_json::Value =
        serde_json::from_str(include_str!("../../release-compatibility.json")).unwrap();
    if declaration["baseline_role"] == "migration_source" {
        // The first release of a line has no published same-line reader.
        // Require the same pinned binary that the migration test exercises.
        assert_eq!(env!("CARGO_PKG_VERSION_PATCH"), "0");
        assert_eq!(
            declaration["public_line"],
            env!("CARGO_PKG_VERSION").split('-').next().unwrap()
        );
        let previous = declaration["baseline_cli_version"].as_str().unwrap();
        let mut parts = previous.split('.');
        assert_eq!(parts.next(), Some("0"));
        assert!(
            parts.next().unwrap().parse::<u32>().unwrap()
                < env!("CARGO_PKG_VERSION_MINOR").parse::<u32>().unwrap()
        );
        assert_eq!(
            declaration["baseline_cli_version"],
            declaration["migration_baseline"]["baseline_cli_version"]
        );
        let migration = std::env::var_os("REVAULT_MIGRATION_BASELINE_BIN").unwrap();
        assert!(
            std::fs::read(baseline).unwrap() == std::fs::read(migration).unwrap(),
            "the published baseline must match the tested migration source"
        );
        return;
    }
    assert_eq!(
        declaration["baseline_role"], "compatibility",
        "patch releases must test the published baseline in both directions"
    );
    let expected_baseline = declaration["baseline_cli_version"].as_str().unwrap();
    let line: Vec<&str> = declaration["public_line"]
        .as_str()
        .unwrap()
        .split('.')
        .collect();

    for (origin, peer, name) in [
        (baseline, candidate, "baseline-origin"),
        (candidate, baseline, "candidate-origin"),
    ] {
        let root = TestTempDir::new(name);
        let vault = root.path().join("vault");
        let agent = common::agent_socket_dir(&root.path().join("agent"));
        let _guard = TestAgentGuard::new(&agent, Some(&vault));
        let run = |binary: &Path, args: &[&str]| -> Output {
            Command::new(binary)
                .current_dir(root.path())
                .args(args)
                .env("LOCKBOX_VAULT_DIR", &vault)
                .env(
                    "LOCKBOX_VAULT_PASSWORD",
                    "compatibility fixture vault password",
                )
                .env("LOCKBOX_KEY", "compatibility fixture archive content key")
                .env_remove("LOCKBOX_PASSWORD")
                .env("LOCKBOX_PLATFORM_SECRET_STORE", "disabled")
                .env("LOCKBOX_SESSION_AGENT_DIR", &agent)
                .env("LOCKBOX_SESSION_AGENT_LOG", root.path().join("agent.log"))
                .test_output()
                .unwrap()
        };
        let success = |binary: &Path, args: &[&str]| -> Vec<u8> {
            let output = run(binary, args);
            assert!(
                output.status.success(),
                "{} {args:?}\nstdout: {}\nstderr: {}",
                binary.display(),
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
            output.stdout
        };
        for binary in [origin, peer] {
            let version = success(binary, &["--version"]);
            let output = String::from_utf8_lossy(&version);
            let actual = output
                .split_whitespace()
                .find(|word| word.as_bytes().first().is_some_and(u8::is_ascii_digit))
                .expect("CLI reports a semantic version");
            let parts: Vec<&str> = actual.split('.').collect();
            assert!(
                parts.len() == 3 && parts[0] == line[0] && (line[0] != "0" || parts[1] == line[1]),
                "wrong compatibility line: {output}"
            );
            if binary == baseline {
                assert_eq!(
                    actual, expected_baseline,
                    "test must use the declared released baseline"
                );
            }
        }
        success(
            origin,
            &["vault", if origin == baseline { "init" } else { "create" }],
        );
        success(origin, &["vault", "profile", "create", "origin-profile"]);
        success(
            origin,
            &[
                "vault",
                "profile",
                "export",
                "origin.pub",
                "--format",
                "raw",
            ],
        );
        let profile = std::fs::read(root.path().join("origin.pub")).unwrap();
        success(origin, &["shared.lbox", "create", "--signing", "none"]);
        let original = b"first persisted payload\0\xff".repeat(4097);
        std::fs::write(root.path().join("input"), &original).unwrap();
        success(origin, &["shared.lbox", "add", "input", "--to", "/payload"]);
        success(
            origin,
            &["shared.lbox", "variable", "set", "VALUE", "original"],
        );
        success(origin, &["vault", "lockbox", "remember", "shared.lbox"]);
        success(origin, &["session", "stop"]);

        assert_eq!(success(peer, &["shared.lbox", "cat", "/payload"]), original);
        assert_eq!(
            success(peer, &["shared.lbox", "variable", "get", "VALUE"]),
            b"original\n"
        );
        assert!(
            String::from_utf8_lossy(&success(peer, &["vault", "profile", "list"]))
                .contains("origin-profile")
        );
        assert!(
            String::from_utf8_lossy(&success(peer, &["vault", "lockbox", "list"]))
                .contains("shared.lbox")
        );
        success(
            peer,
            &["vault", "profile", "export", "peer.pub", "--format", "raw"],
        );
        assert_eq!(
            std::fs::read(root.path().join("peer.pub")).unwrap(),
            profile
        );
        success(peer, &["vault", "profile", "create", "peer-profile"]);
        let replacement = b"peer replacement persisted payload\0\xfe".repeat(8193);
        std::fs::write(root.path().join("input"), &replacement).unwrap();
        success(
            peer,
            &[
                "shared.lbox",
                "add",
                "input",
                "--to",
                "/payload",
                "--overwrite",
            ],
        );
        success(peer, &["shared.lbox", "variable", "set", "VALUE", "peer"]);
        success(peer, &["session", "stop"]);

        assert_eq!(
            success(origin, &["shared.lbox", "cat", "/payload"]),
            replacement
        );
        assert_eq!(
            success(origin, &["shared.lbox", "variable", "get", "VALUE"]),
            b"peer\n"
        );
        assert!(
            String::from_utf8_lossy(&success(origin, &["vault", "profile", "list"]))
                .contains("peer-profile")
        );
        assert!(
            String::from_utf8_lossy(&success(origin, &["vault", "lockbox", "list"]))
                .contains("shared.lbox")
        );
        success(origin, &["shared.lbox", "remove", "/payload", "--force"]);
        success(origin, &["session", "stop"]);
        assert!(!run(peer, &["shared.lbox", "cat", "/payload"])
            .status
            .success());
        success(peer, &["session", "stop"]);

        // Native descriptions must survive writes by every release in this line.
        success(
            candidate,
            &[
                "shared.lbox",
                "variables",
                "description",
                "set",
                "VALUE",
                "Purpose\nSecond line",
            ],
        );
        success(
            candidate,
            &[
                "shared.lbox",
                "forms",
                "define",
                "login",
                "--field",
                "username:text",
            ],
        );
        success(
            candidate,
            &["shared.lbox", "forms", "add", "/account", "--type", "login"],
        );
        success(
            candidate,
            &[
                "shared.lbox",
                "forms",
                "field-description",
                "set",
                "login",
                "username",
                "Full email\nInclude domain",
            ],
        );
        success(
            candidate,
            &[
                "shared.lbox",
                "forms",
                "description",
                "set",
                "/account",
                "Company account",
            ],
        );
        success(
            candidate,
            &[
                "vault",
                "forms",
                "define",
                "login",
                "--field",
                "username:text",
            ],
        );
        success(
            candidate,
            &[
                "vault",
                "forms",
                "field-description",
                "set",
                "login",
                "username",
                "Vault guidance",
            ],
        );
        success(candidate, &["session", "stop"]);
        success(
            baseline,
            &["shared.lbox", "variables", "set", "VALUE", "legacy update"],
        );
        success(
            baseline,
            &["vault", "profile", "create", "description-compat"],
        );
        success(baseline, &["session", "stop"]);
        assert_eq!(
            success(
                candidate,
                &["shared.lbox", "variables", "description", "get", "VALUE"]
            ),
            b"Purpose\nSecond line"
        );
        assert_eq!(
            success(
                candidate,
                &[
                    "shared.lbox",
                    "forms",
                    "field-description",
                    "get",
                    "login",
                    "username"
                ]
            ),
            b"Full email\nInclude domain"
        );
        assert_eq!(
            success(
                candidate,
                &["shared.lbox", "forms", "description", "get", "/account"]
            ),
            b"Company account"
        );
        assert_eq!(
            success(
                candidate,
                &[
                    "vault",
                    "forms",
                    "field-description",
                    "get",
                    "login",
                    "username"
                ]
            ),
            b"Vault guidance"
        );
        success(candidate, &["session", "stop"]);
    }
}

#[test]
#[ignore = "requires the published previous-line baseline CLI"]
fn published_previous_line_migrates_without_losing_persisted_content() {
    let baseline = std::env::var_os("REVAULT_MIGRATION_BASELINE_BIN")
        .expect("REVAULT_MIGRATION_BASELINE_BIN must identify the published previous-line CLI");
    let declaration: serde_json::Value =
        serde_json::from_str(include_str!("../../release-compatibility.json")).unwrap();
    published_previous_line_migrates(
        Path::new(&baseline),
        Path::new(env!("CARGO_BIN_EXE_lockbox")),
        &declaration["migration_baseline"],
        6,
    );
    if std::env::var_os("REVAULT_TEST_INSTALLED_EXPORTERS").is_some() {
        let format5 = std::env::var_os("REVAULT_FORMAT5_BASELINE_BIN")
            .expect("registry qualification requires the published format-5 CLI");
        published_previous_line_migrates(
            Path::new(&format5),
            Path::new(env!("CARGO_BIN_EXE_lockbox")),
            &declaration["format5_baseline"],
            5,
        );
        let historical = std::env::var_os("REVAULT_FORMAT4_BASELINE_BIN")
            .expect("registry qualification requires the published format-4 CLI");
        published_previous_line_migrates(
            Path::new(&historical),
            Path::new(env!("CARGO_BIN_EXE_lockbox")),
            &declaration["format4_baseline"],
            4,
        );
    }
}

fn published_previous_line_migrates(
    baseline: &Path,
    candidate: &Path,
    declaration: &serde_json::Value,
    format: u32,
) {
    let root = TestTempDir::new("previous-line-migration");
    let vault = root.path().join("vault");
    let agent = common::agent_socket_dir(&root.path().join("agent"));
    let _guard = TestAgentGuard::new(&agent, Some(&vault));
    let run = |binary: &Path, args: &[&str]| {
        Command::new(binary)
            .current_dir(root.path())
            .args(args)
            .env("LOCKBOX_VAULT_DIR", &vault)
            .env("LOCKBOX_VAULT_PASSWORD", "migration fixture vault password")
            .env_remove("LOCKBOX_KEY")
            .env_remove("LOCKBOX_PASSWORD")
            .env("LOCKBOX_PLATFORM_SECRET_STORE", "disabled")
            .env("LOCKBOX_SESSION_AGENT_DIR", &agent)
            .env("LOCKBOX_SESSION_AGENT_LOG", root.path().join("agent.log"))
            .test_output()
            .unwrap()
    };
    let success = |binary: &Path, args: &[&str]| {
        let out = run(binary, args);
        assert!(
            out.status.success(),
            "{} {args:?}\n{}\n{}",
            binary.display(),
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        out.stdout
    };
    let version = success(baseline, &["--version"]);
    assert!(String::from_utf8_lossy(&version)
        .split_whitespace()
        .any(|part| Some(part) == declaration["baseline_cli_version"].as_str()));
    success(baseline, &["vault", "init"]);
    success(
        baseline,
        &["vault", "profile", "create", "migration-profile"],
    );
    success(
        baseline,
        &[
            "vault",
            "profile",
            "export",
            "before.pub",
            "--format",
            "raw",
        ],
    );
    success(baseline, &["shared.lbox", "create"]);
    success(baseline, &["shared.lbox", "open"]);
    let payload = b"migration payload\0\xff".repeat(4097);
    std::fs::write(root.path().join("input"), &payload).unwrap();
    success(
        baseline,
        &["shared.lbox", "add", "input", "--to", "/payload"],
    );
    success(
        baseline,
        &["shared.lbox", "variable", "set", "VALUE", "original"],
    );
    success(baseline, &["vault", "lockbox", "remember", "shared.lbox"]);
    success(baseline, &["session", "stop"]);
    let old_archive = std::fs::read(root.path().join("shared.lbox")).unwrap();
    let old_vault = std::fs::read(vault.join("local-vault.lbox")).unwrap();
    if format == 6 {
        // Only the Vault structure changed. Existing format-6 Lockboxes and
        // their recipient keys must survive a structure-only upgrade.
        assert!(!run(candidate, &["vault", "profiles", "list"])
            .status
            .success());
        success(candidate, &["doctor", "migrate", "all", "--replace"]);
        success(
            candidate,
            &["vault", "profile", "export", "after.pub", "--format", "raw"],
        );
        assert_eq!(
            std::fs::read(root.path().join("before.pub")).unwrap(),
            std::fs::read(root.path().join("after.pub")).unwrap()
        );
        assert_eq!(
            std::fs::read(root.path().join("shared.lbox")).unwrap(),
            old_archive
        );
        // The baseline session was stopped. Reopen with the migrated Vault
        // before checking the payload and variable through the new CLI.
        success(candidate, &["shared.lbox", "open"]);
        assert_eq!(
            success(candidate, &["shared.lbox", "cat", "/payload"]),
            payload
        );
        assert_eq!(
            success(candidate, &["shared.lbox", "variable", "get", "VALUE"]),
            b"original\n"
        );
        assert!(
            String::from_utf8_lossy(&success(candidate, &["vault", "fido2", "list"]))
                .contains("No registered FIDO2 keys")
        );
        assert!(std::fs::read_dir(root.path())
            .unwrap()
            .flatten()
            .any(|entry| {
                entry.file_name().to_string_lossy().starts_with("vault.")
                    && std::fs::read(entry.path().join("local-vault.lbox"))
                        .is_ok_and(|bytes| bytes == old_vault)
            }));
        success(candidate, &["doctor", "migrate", "vault", "--replace"]);
        success(candidate, &["session", "stop"]);
        assert!(!run(baseline, &["vault", "profile", "list"])
            .status
            .success());
        return;
    }
    assert!(!run(candidate, &["shared.lbox", "cat", "/payload"])
        .status
        .success());
    let exporters = std::env::var_os("REVAULT_TEST_INSTALLED_EXPORTERS")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| candidate.parent().unwrap().to_owned());
    let vault_exporter = exporters.join(format!(
        "revault-migrate-vault-v{format}{}",
        std::env::consts::EXE_SUFFIX
    ));
    let archive_exporter = exporters.join(format!(
        "revault-migrate-archive-v{format}{}",
        std::env::consts::EXE_SUFFIX
    ));
    assert!(
        vault_exporter.is_file() && archive_exporter.is_file(),
        "missing format-{format} exporters in {}",
        exporters.display()
    );
    success(
        candidate,
        &[
            "doctor",
            "migrate",
            "vault",
            "--replace",
            "--exporter",
            vault_exporter.to_str().unwrap(),
        ],
    );
    success(
        candidate,
        &["vault", "profile", "export", "after.pub", "--format", "raw"],
    );
    assert_ne!(
        std::fs::read(root.path().join("before.pub")).unwrap(),
        std::fs::read(root.path().join("after.pub")).unwrap()
    );
    assert!(
        String::from_utf8_lossy(&success(candidate, &["vault", "lockbox", "list"]))
            .contains("shared.lbox")
    );
    success(
        candidate,
        &[
            "doctor",
            "migrate",
            "lockbox",
            "shared.lbox",
            "--replace",
            "--exporter",
            archive_exporter.to_str().unwrap(),
        ],
    );
    success(candidate, &["shared.lbox", "open"]);
    assert_eq!(
        success(candidate, &["shared.lbox", "cat", "/payload"]),
        payload
    );
    assert_eq!(
        success(candidate, &["shared.lbox", "variable", "get", "VALUE"]),
        b"original\n"
    );
    success(
        candidate,
        &[
            "shared.lbox",
            "variables",
            "description",
            "set",
            "VALUE",
            "Native\nDescription",
        ],
    );
    assert_eq!(
        success(
            candidate,
            &["shared.lbox", "variables", "description", "get", "VALUE"]
        ),
        b"Native\nDescription"
    );
    success(candidate, &["session", "stop"]);
    assert!(!run(baseline, &["shared.lbox", "cat", "/payload"])
        .status
        .success());
    assert!(!run(baseline, &["vault", "profile", "list"])
        .status
        .success());
    assert_eq!(
        std::fs::read(
            root.path()
                .join(format!("shared.lbox.v{format}-v6.pre-migration"))
        )
        .unwrap(),
        old_archive
    );
    assert_eq!(
        std::fs::read(
            root.path()
                .join("vault.v3-v4.pre-migration/local-vault.lbox")
        )
        .unwrap(),
        old_vault
    );
    assert_ne!(
        std::fs::read(root.path().join("shared.lbox")).unwrap(),
        old_archive
    );
    success(candidate, &["doctor", "migrate", "vault", "--replace"]);
    success(
        candidate,
        &["doctor", "migrate", "lockbox", "shared.lbox", "--replace"],
    );
    success(candidate, &["shared.lbox", "open"]);
    assert_eq!(
        success(candidate, &["shared.lbox", "cat", "/payload"]),
        payload
    );
}

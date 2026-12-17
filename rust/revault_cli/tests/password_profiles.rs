use std::io::Write;
use std::process::{Command, Output, Stdio};

struct Fixture {
    root: tempfile::TempDir,
}
impl Fixture {
    fn new() -> Self {
        Self {
            root: tempfile::Builder::new()
                .prefix("lbx-pw-")
                .tempdir()
                .unwrap(),
        }
    }
    fn command(&self, server: bool, args: &[&str]) -> Command {
        self.command_with_binary(
            std::path::Path::new(env!("CARGO_BIN_EXE_lockbox")),
            server,
            args,
        )
    }
    fn command_with_binary(
        &self,
        binary: &std::path::Path,
        server: bool,
        args: &[&str],
    ) -> Command {
        let mut command = Command::new(binary);
        command
            .current_dir(self.root.path())
            .args(args)
            .env_remove("LOCKBOX_KEY")
            .env_remove("LOCKBOX_PASSWORD")
            .env("LOCKBOX_PLATFORM_SECRET_STORE", "disabled")
            // These public persistence tests explicitly opt out of OS power
            // policy; separate headless tests validate capability admission.
            .env("LOCKBOX_AGENT_PREVENT_SLEEP", "false")
            .env("LOCKBOX_AGENT_TERMINATE_ON_SUSPEND", "false")
            .env(
                "LOCKBOX_VAULT_DIR",
                self.root
                    .path()
                    .join(if server { "server-vault" } else { "vault" }),
            )
            .env(
                "LOCKBOX_SESSION_AGENT_DIR",
                self.root.path().join(if server { "sa" } else { "oa" }),
            )
            .env(
                "LOCKBOX_SESSION_AGENT_LOG",
                self.root
                    .path()
                    .join(if server { "sa.log" } else { "oa.log" }),
            );
        if server {
            command.env_remove("LOCKBOX_VAULT_PASSWORD");
        } else {
            command.env("LOCKBOX_VAULT_PASSWORD", "password profile test vault");
        }
        command
    }
    fn run(&self, server: bool, args: &[&str]) -> Output {
        self.command(server, args).output().unwrap()
    }
    fn ok(&self, server: bool, args: &[&str]) -> Vec<u8> {
        let out = self.run(server, args);
        assert!(
            out.status.success(),
            "{args:?}: {} {}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        out.stdout
    }
    fn fail(&self, server: bool, args: &[&str]) {
        assert!(!self.run(server, args).status.success(), "{args:?}");
    }
    fn open_server(&self, file: &str) {
        self.ok(true, &["shared.lbox", "open", "--password-file", file]);
    }
    fn slots(&self) -> usize {
        let output = self.ok(
            false,
            &["shared.lbox", "access", "list", "--format", "json"],
        );
        serde_json::Deserializer::from_slice(&output)
            .into_iter::<serde_json::Value>()
            .map(Result::unwrap)
            .count()
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        for server in [false, true] {
            let _ = self.run(server, &["session", "stop"]);
        }
    }
}

#[test]
#[ignore = "requires the original format-6 development CLI (8d9fa146)"]
fn original_suite_upgrades_vault_and_password_grants_once() {
    let fixture = Fixture::new();
    let old = std::path::PathBuf::from(std::env::var_os("REVAULT_SUITE1_CLI").unwrap());
    let current = std::path::Path::new(env!("CARGO_BIN_EXE_lockbox"));
    let run = |binary: &std::path::Path, args: &[&str]| {
        let output = fixture
            .command_with_binary(binary, false, args)
            .env("LOCKBOX_PASSWORD", "legacy value")
            .output()
            .unwrap();
        assert!(output.status.success(), "{args:?}: {output:?}");
        output.stdout
    };
    let payload = b"suite migration\0\xff";
    let root = fixture.root.path();
    std::fs::write(root.join("input"), payload).unwrap();
    run(&old, &["vault", "init"]);
    run(&old, &["shared.lbox", "create", "--password"]);
    run(&old, &["shared.lbox", "open"]);
    run(&old, &["shared.lbox", "add", "input", "--to", "/payload"]);
    run(&old, &["vault", "lockbox", "remember", "shared.lbox"]);
    run(&old, &["session", "stop"]);
    let original = std::fs::read(root.join("shared.lbox")).unwrap();
    let original_vault = std::fs::read(root.join("vault/local-vault.lbox")).unwrap();
    let refused = fixture.run(false, &["vault", "profile", "list"]);
    assert!(!refused.status.success());
    assert!(String::from_utf8_lossy(&refused.stderr).contains("migrate"));
    run(current, &["doctor", "migrate", "all", "--replace"]);
    let migrated = std::fs::read(root.join("shared.lbox")).unwrap();
    assert_ne!(original, migrated);
    // Only the host filesystem can verify the preserved backups byte for byte.
    for (prefix, expected) in [
        ("shared.lbox.suite-", original),
        ("vault.suite-", original_vault),
    ] {
        let path = std::fs::read_dir(root)
            .unwrap()
            .flatten()
            .find(|entry| entry.file_name().to_string_lossy().starts_with(prefix))
            .expect("retained suite backup")
            .path();
        let file = if path.is_dir() {
            path.join("local-vault.lbox")
        } else {
            path
        };
        assert_eq!(std::fs::read(file).unwrap(), expected);
    }
    run(current, &["doctor", "migrate", "all", "--replace"]);
    assert_eq!(std::fs::read(root.join("shared.lbox")).unwrap(), migrated);
    run(current, &["session", "stop"]);
    run(current, &["shared.lbox", "open"]);
    assert_eq!(run(current, &["shared.lbox", "cat", "/payload"]), payload);
}

#[test]
fn new_password_policy_is_consistent_without_changing_unlock_rules() {
    let fixture = Fixture::new();
    for password in ["short", "Password123456789", "aaaaaaaaaaaaaaaaaaaa"] {
        for (args, variable) in [
            (&["vault", "init"][..], "LOCKBOX_VAULT_PASSWORD"),
            (
                &["blocked.lbox", "create", "--password"][..],
                "LOCKBOX_PASSWORD",
            ),
        ] {
            let isolated = Fixture::new();
            let result = isolated
                .command(false, args)
                .env(variable, password)
                .output()
                .unwrap();
            assert!(
                !result.status.success(),
                "{args:?} unexpectedly accepted a weak credential"
            );
            let message = String::from_utf8_lossy(&result.stderr);
            assert!(
                message.contains("15 characters") || message.contains("too predictable"),
                "{message}"
            );
            assert!(!message.contains(password));
        }
    }
    let password = "a unique credential for this test";
    for args in [
        &["allowed.lbox", "create", "--password"][..],
        &["allowed.lbox", "open"][..],
        &["allowed.lbox", "variables", "set", "CHECK", "persisted"][..],
        &["allowed.lbox", "close"][..],
        &["allowed.lbox", "open"][..],
        &["allowed.lbox", "variables", "get", "CHECK"][..],
    ] {
        let result = fixture
            .command(false, args)
            .env("LOCKBOX_PASSWORD", password)
            .output()
            .unwrap();
        assert!(result.status.success(), "{args:?}: {result:?}");
        if args.contains(&"get") {
            assert_eq!(result.stdout, b"persisted\n");
        }
    }
}

#[test]
fn password_profile_default_allows_recipient_writes_without_owner_vault() {
    let f = Fixture::new();
    f.ok(false, &["vault", "init"]);
    f.ok(
        false,
        &["vault", "profile", "create", "recipient", "--password"],
    );
    f.ok(
        false,
        &[
            "vault",
            "profile",
            "password",
            "recipient",
            "--output",
            "credential",
        ],
    );
    f.ok(false, &["shared.lbox", "create", "--for", "recipient"]);
    let status = f.ok(false, &["vault", "lockboxes", "doctor", "shared.lbox"]);
    assert!(String::from_utf8_lossy(&status).contains("signing: none"));
    let access = f.ok(
        false,
        &["shared.lbox", "access", "list", "--format", "json"],
    );
    assert!(String::from_utf8_lossy(&access).contains("recipient"));
    let before_budget_refusal = std::fs::read(f.root.path().join("shared.lbox")).unwrap();
    let refused = f.run(
        true,
        &[
            "shared.lbox",
            "open",
            "--password-file",
            "credential",
            "--password-slot-budget",
            "0",
        ],
    );
    assert!(!refused.status.success());
    assert!(String::from_utf8_lossy(&refused.stderr).contains("password slot work budget"));
    assert_eq!(
        std::fs::read(f.root.path().join("shared.lbox")).unwrap(),
        before_budget_refusal
    );
    f.ok(
        true,
        &[
            "shared.lbox",
            "open",
            "--password-file",
            "credential",
            "--password-slot-budget",
            "1",
        ],
    );
    f.ok(true, &["shared.lbox", "close"]);
    f.open_server("credential");
    assert!(!f.root.path().join("server-vault/local-vault.lbox").exists());
    std::fs::write(
        f.root.path().join("recipient-input"),
        b"recipient-written bytes",
    )
    .unwrap();
    f.ok(
        true,
        &["shared.lbox", "add", "recipient-input", "--to", "/shared"],
    );
    assert_eq!(
        f.ok(false, &["shared.lbox", "cat", "/shared"]),
        b"recipient-written bytes"
    );
    f.ok(
        true,
        &["shared.lbox", "variable", "set", "/recipient", "persisted"],
    );
    assert!(String::from_utf8_lossy(
        &f.ok(false, &["shared.lbox", "variable", "get", "/recipient"])
    )
    .contains("persisted"));
    f.ok(true, &["shared.lbox", "close"]);
    f.open_server("credential");
    assert_eq!(
        f.ok(true, &["shared.lbox", "cat", "/shared"]),
        b"recipient-written bytes"
    );
}

#[test]
fn password_profile_lifecycle_and_vaultless_server_access() {
    let f = Fixture::new();
    f.ok(false, &["vault", "init"]);
    f.ok(
        false,
        &[
            "vault",
            "profile",
            "create",
            "production-server",
            "--password",
        ],
    );
    let password = f.ok(
        false,
        &["vault", "profile", "password", "production-server"],
    );
    assert_eq!(password.len(), 65);
    assert!(password[..64].iter().all(u8::is_ascii_hexdigit));
    let list = f.ok(false, &["vault", "profile", "list", "--format", "json"]);
    assert!(String::from_utf8_lossy(&list).contains("password"));
    assert!(!list.windows(64).any(|bytes| bytes == &password[..64]));
    f.fail(
        false,
        &[
            "vault",
            "profile",
            "create",
            "production-server",
            "--password",
        ],
    );
    f.fail(false, &["vault", "profile", "create", "production-server"]);
    assert_eq!(
        password,
        f.ok(
            false,
            &["vault", "profile", "password", "production-server"]
        )
    );
    f.fail(false, &["vault", "profile", "password", "default"]);
    f.fail(
        false,
        &[
            "vault",
            "profile",
            "export",
            "server.pub",
            "--name",
            "production-server",
        ],
    );
    f.ok(
        false,
        &[
            "vault",
            "profile",
            "password",
            "production-server",
            "--output",
            "credential",
        ],
    );
    assert_eq!(
        std::fs::read(f.root.path().join("credential")).unwrap(),
        password[..64]
    );
    f.fail(
        false,
        &[
            "vault",
            "profile",
            "password",
            "production-server",
            "--output",
            "credential",
        ],
    );
    f.ok(
        false,
        &[
            "vault",
            "profile",
            "password",
            "production-server",
            "--output",
            "credential",
            "--overwrite",
        ],
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            std::fs::metadata(f.root.path().join("credential"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o600
        );
    }
    f.ok(false, &["shared.lbox", "create"]);
    f.ok(false, &["shared.lbox", "open"]);
    let content = b"server payload\0\xff\n";
    std::fs::write(f.root.path().join("payload"), content).unwrap();
    f.ok(false, &["shared.lbox", "add", "payload"]);
    f.ok(
        false,
        &["shared.lbox", "access", "grant", "production-server"],
    );
    assert_eq!(f.slots(), 2);
    f.ok(
        false,
        &[
            "shared.lbox",
            "access",
            "grant",
            "profile:production-server",
        ],
    );
    assert_eq!(f.slots(), 2);
    f.open_server("credential");
    assert!(!f.root.path().join("server-vault/local-vault.lbox").exists());
    assert_eq!(f.ok(true, &["shared.lbox", "cat", "payload"]), content);
    f.ok(true, &["shared.lbox", "extract", "payload", "extracted"]);
    assert_eq!(
        std::fs::read(f.root.path().join("extracted")).unwrap(),
        content
    );
    f.ok(true, &["shared.lbox", "close"]);
    let mut child = f
        .command(true, &["shared.lbox", "open", "--password-stdin"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(&password).unwrap();
    assert!(child.wait_with_output().unwrap().status.success());
    assert_eq!(f.ok(true, &["shared.lbox", "cat", "payload"]), content);

    f.ok(
        false,
        &[
            "vault",
            "profile",
            "backup",
            "profile.backup",
            "--name",
            "production-server",
        ],
    );
    f.ok(
        false,
        &["vault", "profile", "remove", "production-server", "--force"],
    );
    f.fail(
        false,
        &["vault", "profile", "password", "production-server"],
    );
    f.ok(false, &["vault", "profile", "restore", "profile.backup"]);
    assert_eq!(
        password,
        f.ok(
            false,
            &["vault", "profile", "password", "production-server"]
        )
    );
    f.fail(false, &["vault", "profile", "restore", "profile.backup"]);
    f.ok(
        false,
        &[
            "vault",
            "profile",
            "restore",
            "profile.backup",
            "--overwrite",
        ],
    );
    assert_eq!(
        password,
        f.ok(
            false,
            &["vault", "profile", "password", "production-server"]
        )
    );

    f.ok(
        false,
        &["vault", "profile", "create", "replacement", "--password"],
    );
    f.ok(
        false,
        &[
            "vault",
            "profile",
            "password",
            "replacement",
            "--output",
            "replacement-credential",
        ],
    );
    f.ok(false, &["shared.lbox", "access", "grant", "replacement"]);
    assert_eq!(f.slots(), 3);
    f.ok(
        false,
        &["shared.lbox", "access", "revoke", "production-server"],
    );
    f.ok(false, &["shared.lbox", "open"]);
    assert_eq!(f.slots(), 2);
    f.ok(true, &["shared.lbox", "close"]);
    f.fail(
        true,
        &["shared.lbox", "open", "--password-file", "credential"],
    );
    f.open_server("replacement-credential");
    assert_eq!(f.ok(true, &["shared.lbox", "cat", "payload"]), content);
    assert_eq!(f.ok(false, &["shared.lbox", "cat", "payload"]), content);
    f.ok(
        false,
        &["password-only.lbox", "create", "--for", "replacement"],
    );
    f.fail(
        false,
        &["password-only.lbox", "access", "revoke", "replacement"],
    );
}

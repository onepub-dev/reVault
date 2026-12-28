mod common;
use common::CommandTestExt;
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
        // A session agent can outlive the CLI and retain inherited pipe handles.
        // Capture to files and wait for the CLI itself with a bounded timeout.
        self.command(server, args).test_output().unwrap()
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
fn profile_pin_rejects_unattended_setup_without_changing_access() {
    let f = Fixture::new();
    f.ok(false, &["vault", "create"]);
    f.ok(
        false,
        &["vault", "profiles", "work", "create", "--type", "password"],
    );
    let reveal = ["vault", "profiles", "work", "password"];
    let original = f.ok(false, &reveal);
    assert!(!original.is_empty());
    for args in [
        &[
            "vault",
            "profiles",
            "work",
            "protect",
            "pin",
            "--profile-stdin",
        ][..],
        &[
            "vault",
            "profiles",
            "newowner",
            "create",
            "--protect",
            "pin",
        ][..],
    ] {
        let result = f.run(false, args);
        assert!(!result.status.success());
        assert!(String::from_utf8_lossy(&result.stderr).contains("PIN entry via stdin is disabled"));
    }
    assert!(original == f.ok(false, &reveal));
    let list = f.ok(false, &["vault", "profiles", "list", "--format", "tsv"]);
    assert!(!String::from_utf8_lossy(&list).contains("newowner"));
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
            (&["vault", "create"][..], "LOCKBOX_VAULT_PASSWORD"),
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
    f.ok(false, &["vault", "create"]);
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
    f.ok(false, &["vault", "create"]);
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
            "--to",
            "profile.backup",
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
    f.fail(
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

#[test]
fn password_profile_independent_protection_preserves_password_and_access() {
    let f = Fixture::new();
    f.ok(false, &["vault", "create"]);
    let run = |args: &[&str], input: &str, success: bool| {
        let mut child = f
            .command(false, args)
            .arg("--profile-stdin")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let _ = child.stdin.take().unwrap().write_all(input.as_bytes());
        let out = child.wait_with_output().unwrap();
        assert_eq!(
            out.status.success(),
            success,
            "{args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        if !success {
            assert!(out.stdout.is_empty());
        }
        out.stdout
    };
    let old = "unique separate profile phrase\n";
    let new = "updated independent profile phrase\n";
    let reveal = ["vault", "profiles", "deploy", "password"];
    run(
        &[
            "vault",
            "profiles",
            "deploy",
            "create",
            "--type",
            "password",
            "--protect",
            "passphrase",
        ],
        &old.repeat(2),
        true,
    );
    let original = run(&reveal, old, true);
    assert_eq!(original.len(), 65);
    run(&reveal, new, false);
    f.fail(false, &reveal);
    f.fail(
        false,
        &[
            "vault",
            "profiles",
            "deploy",
            "keys",
            "export",
            "invalid.pub",
        ],
    );
    f.fail(
        false,
        &["vault", "profiles", "deploy", "backup", "invalid.backup"],
    );
    let listing = f.ok(false, &["vault", "profiles", "list", "--format", "tsv"]);
    assert!(String::from_utf8_lossy(&listing)
        .lines()
        .any(|l| l.contains("deploy") && l.contains("password") && l.contains("passphrase")));
    std::fs::write(f.root.path().join("item"), b"preserved payload").unwrap();
    run(&["recipient.lbox", "create", "--for", "deploy"], old, true);
    run(
        &["recipient.lbox", "add", "item", "--profile", "deploy"],
        old,
        true,
    );
    assert_eq!(
        run(&["recipient.lbox", "cat", "item"], old, true),
        b"preserved payload"
    );
    f.fail(false, &["recipient.lbox", "cat", "item"]);
    let selected = |args: &[&str]| {
        let mut command = vec!["recipient.lbox"];
        command.extend_from_slice(args);
        command.extend(["--profile", "deploy"]);
        run(&command, old, true)
    };
    selected(&["move", "/item", "/renamed"]);
    assert!(String::from_utf8_lossy(&selected(&["list"])).contains("renamed"));
    selected(&["extract", "/renamed", "restored"]);
    assert_eq!(
        std::fs::read(f.root.path().join("restored")).unwrap(),
        b"preserved payload"
    );
    selected(&["remove", "--force", "/renamed"]);
    assert!(!String::from_utf8_lossy(&selected(&["list"])).contains("renamed"));
    f.ok(false, &["existing.lbox", "create"]);
    f.ok(false, &["existing.lbox", "open"]);
    f.ok(false, &["existing.lbox", "add", "item"]);
    run(&["existing.lbox", "access", "grant", "deploy"], old, true);
    assert_eq!(
        run(
            &["existing.lbox", "cat", "item", "--profile", "deploy"],
            old,
            true
        ),
        b"preserved payload"
    );
    run(
        &["protected.lbox", "create", "--profile", "deploy"],
        old,
        true,
    );
    run(
        &["protected.lbox", "add", "item", "--profile", "deploy"],
        old,
        true,
    );
    let read = ["protected.lbox", "cat", "item", "--profile", "deploy"];
    assert_eq!(run(&read, old, true), b"preserved payload");
    run(&read, new, false);
    f.fail(false, &["protected.lbox", "cat", "item"]);
    run(
        &["vault", "profiles", "deploy", "passphrase"],
        &format!("{old}{new}{new}"),
        true,
    );
    run(&reveal, old, false);
    assert_eq!(run(&reveal, new, true), original);
    run(
        &["vault", "profiles", "deploy", "protect", "vault"],
        new,
        true,
    );
    assert_eq!(f.ok(false, &reveal), original);
    run(
        &["vault", "profiles", "deploy", "protect", "passphrase"],
        &old.repeat(2),
        true,
    );
    f.fail(false, &reveal);
    run(
        &["vault", "profiles", "deploy", "rename", "production"],
        old,
        true,
    );
    assert_eq!(
        run(&["vault", "profiles", "production", "password"], old, true),
        original
    );
    assert_eq!(
        run(
            &["protected.lbox", "cat", "item", "--profile", "production"],
            old,
            true
        ),
        b"preserved payload"
    );
    run(
        &["vault", "profiles", "production", "remove", "--force"],
        old,
        true,
    );
    f.fail(false, &["vault", "profiles", "production", "password"]);
}

#[test]
fn signed_writes_choose_owner_among_local_recipients() {
    let f = Fixture::new();
    f.ok(false, &["vault", "create"]);
    let run = |args: &[&str], input: &str, success: bool| {
        let mut child = f
            .command(false, args)
            .arg("--profile-stdin")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(input.as_bytes())
            .unwrap();
        let out = child.wait_with_output().unwrap();
        assert_eq!(out.status.success(), success, "{args:?} {out:?}");
        out.stdout
    };
    let owner = "independent signer passphrase\n";
    let reader = "independent reader passphrase\n";
    for (name, password) in [("zowner", owner), ("areader", reader)] {
        run(
            &[
                "vault",
                "profiles",
                name,
                "create",
                "--protect",
                "passphrase",
            ],
            &password.repeat(2),
            true,
        );
    }
    run(
        &["shared.lbox", "create", "--profile", "zowner"],
        owner,
        true,
    );
    run(
        &["shared.lbox", "access", "grant", "profile:areader"],
        owner,
        true,
    );
    let write = ["shared.lbox", "variables", "set", "SERVER_ID", "0"];
    run(&write, reader, false);
    run(&write, owner, true);
    run(
        &[
            "shared.lbox",
            "variables",
            "set",
            "SERVER_ID",
            "1",
            "--profile",
            "areader",
        ],
        reader,
        false,
    );
    run(
        &["shared.lbox", "variables", "get", "SERVER_ID"],
        owner,
        false,
    );
    assert_eq!(
        run(
            &[
                "shared.lbox",
                "variables",
                "get",
                "SERVER_ID",
                "--profile",
                "areader"
            ],
            reader,
            true
        ),
        b"0\n"
    );
    run(&["shared.lbox", "access", "revoke", "areader"], owner, true);
    assert_eq!(
        run(
            &["shared.lbox", "variables", "get", "SERVER_ID"],
            owner,
            true
        ),
        b"0\n"
    );
}

#[test]
fn migration_discovers_protected_owner_and_accepts_named_password_recipient() {
    let f = Fixture::new();
    f.ok(false, &["vault", "create"]);
    let root = f.root.path();
    let content = b"protected migration\0payload";
    std::fs::write(root.join("payload"), content).unwrap();
    let run = |args: &[&str], input: &str, success: bool| {
        let out = f
            .command(false, args)
            .arg("--profile-stdin")
            .test_output_with_input(input.as_bytes())
            .unwrap();
        assert_eq!(
            out.status.success(),
            success,
            "{args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        out.stdout
    };
    let passphrase = "independent migration credential\n";
    let wrong = "incorrect migration credential\n";
    run(
        &[
            "vault",
            "profiles",
            "prod",
            "create",
            "--protect",
            "passphrase",
        ],
        &passphrase.repeat(2),
        true,
    );
    run(
        &["first.lbox", "create", "--profile", "prod"],
        passphrase,
        true,
    );
    run(&["first.lbox", "add", "payload"], passphrase, true);
    f.ok(false, &["session", "stop"]);
    let before = std::fs::read(root.join("first.lbox")).unwrap();
    let skipped = f.ok(false, &["doctor", "migrate", "all", "--replace"]);
    assert!(String::from_utf8_lossy(&skipped).contains("Contents were not verified"));
    assert_eq!(std::fs::read(root.join("first.lbox")).unwrap(), before);
    let migrate = [
        "doctor",
        "migrate",
        "lockbox",
        "first.lbox",
        "--output",
        "copy.lbox",
    ];
    run(&migrate, wrong, false);
    assert!(!root.join("copy.lbox").exists());
    run(&migrate, passphrase, true);
    f.fail(false, &["copy.lbox", "cat", "payload"]);
    assert_eq!(
        run(&["copy.lbox", "cat", "payload"], passphrase, true),
        content
    );
    run(
        &[
            "vault",
            "profiles",
            "deploy",
            "create",
            "--type",
            "password",
            "--protect",
            "passphrase",
        ],
        &passphrase.repeat(2),
        true,
    );
    run(
        &["recipient.lbox", "create", "--for", "deploy"],
        passphrase,
        true,
    );
    run(
        &["recipient.lbox", "add", "payload", "--profile", "deploy"],
        passphrase,
        true,
    );
    run(
        &[
            "doctor",
            "migrate",
            "lockbox",
            "recipient.lbox",
            "--profile",
            "deploy",
            "--output",
            "protected-copy.lbox",
        ],
        passphrase,
        true,
    );
    assert_eq!(
        run(&["protected-copy.lbox", "cat", "payload"], passphrase, true),
        content
    );
}

#[test]
fn protected_profile_is_command_scoped_and_survives_factor_replacement() {
    let f = Fixture::new();
    f.ok(false, &["vault", "create"]);
    let root = f.root.path();
    let content = b"production\0payload\xff";
    std::fs::write(root.join("payload"), content).unwrap();

    let run = |args: &[&str], input: &str, success: bool| {
        let out = f
            .command(false, args)
            .arg("--profile-stdin")
            .test_output_with_input(input.as_bytes())
            .unwrap();
        assert_eq!(
            out.status.success(),
            success,
            "{args:?}, status {:?}",
            out.status.code()
        );
        out.stdout
    };
    let old = "fresh independent unlock\n";
    let new = "different replacement credential\n";
    let create = ["vault", "profiles", "prod", "create", "--passphrase"];
    run(&create, &"password profile test vault\n".repeat(2), false);
    run(&create, &old.repeat(2), true);
    run(&create, &new.repeat(2), false);
    let listed = f.ok(false, &["vault", "profiles", "list"]);
    assert!(String::from_utf8_lossy(&listed).contains("prod"));
    let export = ["vault", "profiles", "prod", "export", "prod.pub"];
    // Public operations need no independent approval. Changing or removing
    // protection must still fail after a successful public operation.
    f.ok(
        false,
        &["vault", "profiles", "prod", "export", "initial.pub"],
    );
    f.fail(false, &["vault", "profiles", "prod", "protect", "--vault"]);
    f.fail(false, &["vault", "profiles", "prod", "passphrase"]);
    f.fail(false, &["vault", "profiles", "prod", "add-spare"]);
    for action in ["add", "remove"] {
        f.fail(
            false,
            &["vault", "profiles", "prod", "keys", action, "office"],
        );
    }
    f.fail(false, &["vault", "profiles", "prod", "keys", "list"]);
    f.fail(
        false,
        &[
            "vault",
            "profiles",
            "prod",
            "verify",
            "--fido-key",
            "office",
        ],
    );
    run(&["vault", "profiles", "prod", "verify"], old, true);
    f.ok(false, &export);
    let public = std::fs::read(root.join("prod.pub")).unwrap();
    assert_eq!(public, std::fs::read(root.join("initial.pub")).unwrap());
    assert!(!public.is_empty());
    for file in ["first.lbox", "second.lbox"] {
        let created = run(&[file, "create", "--profile", "prod"], old, true);
        let created = String::from_utf8(created).unwrap();
        assert!(created.contains("1 contact-key slots, 0 password slots"));
        assert!(created.contains("Each can independently grant reads"));
        let owners = f.ok(false, &["vaults", "lockboxes", "ls", "--format", "json"]);
        assert!(String::from_utf8_lossy(&owners)
            .lines()
            .any(|row| row.contains(file) && row.contains("\"owner_profile\":\"prod\"")));
        run(&[file, "add", "payload"], old, true);
        let alias = file.strip_suffix(".lbox").unwrap();
        let open = f.run(false, &[alias, "open"]);
        assert!(!open.status.success());
        let error = String::from_utf8_lossy(&open.stderr);
        assert!(error.contains("protected Profile 'prod'"), "{error}");
        assert!(error.contains("authentication for each command"), "{error}");
        assert!(error.contains("cannot open a reusable session"), "{error}");
        assert!(error.contains(&format!("lbx {alias} list")), "{error}");
        f.fail(false, &[file, "cat", "payload"]);
        let read = [file, "cat", "payload"];
        assert_eq!(run(&read, old, true), content);
        f.fail(false, &[file, "cat", "payload"]);
        f.fail(false, &[file, "cat", "payload", "--profile", "prod"]);
        run(&read, new, false);
    }
    f.ok(false, &["session", "stop"]);
    f.ok(false, &["vault", "backup", "before.backup"]);
    run(
        &["vault", "profiles", "prod", "passphrase"],
        &format!("{old}{new}{new}"),
        true,
    );
    f.ok(false, &export);
    assert_eq!(std::fs::read(root.join("prod.pub")).unwrap(), public);
    let read = ["first.lbox", "cat", "payload", "--profile", "prod"];
    run(&read, old, false);
    assert_eq!(run(&read, new, true), content);
    f.fail(false, &["first.lbox", "cat", "payload"]);
    f.ok(false, &["vault", "restore", "before.backup", "--overwrite"]);
    run(&read, new, false);
    assert_eq!(run(&read, old, true), content);
    f.ok(false, &["vault", "profiles", "create", "ordinary"]);
    f.ok(
        false,
        &[
            "vault",
            "profiles",
            "email",
            "ordinary",
            "ordinary@example.org",
        ],
    );
    f.ok(false, &["vault", "profiles", "fingerprint", "ordinary"]);
    // A protected owner can grant a public file, revoke, and recover the
    // generated database key after the Lockbox content key has rotated.
    f.ok(
        false,
        &["vault", "profiles", "ordinary", "export", "worker.pub"],
    );
    run(
        &[
            "second.lbox",
            "variables",
            "generate",
            "DATABASE_KEY",
            "--profile",
            "prod",
        ],
        old,
        true,
    );
    let get_key = [
        "second.lbox",
        "variables",
        "get",
        "--secret",
        "DATABASE_KEY",
        "--profile",
        "prod",
    ];
    let original = run(&get_key, old, true);
    assert_eq!(original.len(), 65);
    run(
        &[
            "second.lbox",
            "access",
            "grant",
            "worker",
            "worker.pub",
            "--profile",
            "prod",
        ],
        old,
        true,
    );
    run(
        &[
            "second.lbox",
            "access",
            "revoke",
            "worker",
            "--profile",
            "prod",
        ],
        old,
        true,
    );
    run(
        &["second.lbox", "access", "list", "--profile", "prod"],
        old,
        true,
    );
    assert_eq!(run(&get_key, old, true), original);
    let granted = run(
        &[
            "first.lbox",
            "access",
            "grant",
            "ordinary",
            "--profile",
            "prod",
        ],
        old,
        true,
    );
    assert!(String::from_utf8(granted)
        .unwrap()
        .contains("2 contact-key slots, 0 password slots"));
    f.ok(false, &["first.lbox", "open"]);
    f.fail(false, &["first.lbox", "cat", "payload"]);
    assert_eq!(
        f.ok(
            false,
            &["first.lbox", "cat", "payload", "--profile", "ordinary"]
        ),
        content
    );
    // A separate recipient has content access, not the signed owner's
    // authority. Even with a warm ordinary session a write must fail unchanged.
    let before = std::fs::read(root.join("first.lbox")).unwrap();
    let denied = f.run(
        false,
        &[
            "first.lbox",
            "remove",
            "payload",
            "--profile",
            "ordinary",
            "--force",
        ],
    );
    assert!(
        !denied.status.success(),
        "non-owner signed removal must fail"
    );
    assert!(String::from_utf8_lossy(&denied.stderr)
        .contains("does not match the established lockbox owner"));
    assert_eq!(std::fs::read(root.join("first.lbox")).unwrap(), before);
    assert_eq!(run(&read, old, true), content);
    let revoked = run(
        &[
            "first.lbox",
            "access",
            "revoke",
            "ordinary",
            "--profile",
            "prod",
        ],
        old,
        true,
    );
    let report = String::from_utf8(revoked).unwrap();
    assert!(report.contains("1 contact-key slots, 0 password slots"));
    assert!(report.contains("Earlier copies retain their previous access"));
    f.fail(false, &["first.lbox", "cat", "payload"]);
    assert_eq!(run(&read, old, true), content);
    // An independent recipient can still read the shared archive. Selecting
    // the protected Profile must require its own credential even with a warm cache.
    f.ok(false, &["shared.lbox", "create"]);
    f.ok(false, &["shared.lbox", "open"]);
    f.ok(false, &["shared.lbox", "add", "payload"]);
    f.ok(false, &["shared.lbox", "access", "grant", "prod"]);
    assert_eq!(
        f.ok(
            false,
            &["shared.lbox", "cat", "payload", "--profile", "default"]
        ),
        content
    );
    let shared = ["shared.lbox", "cat", "payload", "--profile", "prod"];
    run(&shared, new, false);
    assert_eq!(run(&shared, old, true), content);

    let protected = run(
        &["vault", "profiles", "ordinary", "protect", "--passphrase"],
        &old.repeat(2),
        true,
    );
    let report = String::from_utf8(protected).unwrap();
    assert!(report.contains("Existing sessions cleared"));
    assert!(
        report.contains("Other recipients, issued handles and earlier backups retain their access")
    );
    run(
        &["vault", "profiles", "ordinary", "rename", "renamed"],
        old,
        true,
    );
    run(&["vault", "profiles", "renamed", "verify"], old, true);
    let downgraded = run(
        &["vault", "profiles", "renamed", "protect", "--vault"],
        old,
        true,
    );
    assert!(String::from_utf8(downgraded).unwrap().contains(
        "Opening the Vault now permits use of this Profile without independent approval"
    ));
    f.ok(false, &["vault", "profiles", "renamed", "fingerprint"]);
    // Provision a separate server Vault offline. Only its public key crosses
    // to the owner. The server gets the encrypted archive via a file copy.
    let server = |args: &[&str], success: bool| {
        let out = f
            .command(true, args)
            .env(
                "LOCKBOX_VAULT_PASSWORD",
                "independent runner vault password",
            )
            .test_output()
            .unwrap();
        assert_eq!(
            out.status.success(),
            success,
            "{args:?}, status {:?}",
            out.status.code()
        );
        out.stdout
    };
    server(&["vault", "create"], true);
    server(&["vault", "profiles", "runner", "create"], true);
    let export = server(
        &["vault", "profiles", "runner", "export", "runner.pub"],
        true,
    );
    let export = String::from_utf8(export).unwrap();
    let code = export
        .lines()
        .find_map(|line| line.strip_prefix("public_key_fingerprint="))
        .unwrap();
    let import = |fingerprint| {
        [
            "vault",
            "contacts",
            "import",
            "runner",
            "runner.pub",
            "--fingerprint",
            fingerprint,
            "--fingerprint-channel",
            "in-person",
        ]
    };
    f.fail(false, &import("00000000000000000000"));
    f.ok(false, &import(code));
    let source = root.join("second.lbox");
    let deployed = root.join("deployed.lbox");
    std::fs::copy(&source, &deployed).unwrap();
    server(&["deployed.lbox", "open"], false);
    run(
        &[
            "second.lbox",
            "access",
            "grant",
            "runner",
            "--profile",
            "prod",
        ],
        old,
        true,
    );
    std::fs::copy(&source, &deployed).unwrap();
    server(&["vault", "lockboxes", "remember", "deployed.lbox"], true);
    let known = server(&["vault", "lockboxes", "list"], true);
    assert!(String::from_utf8_lossy(&known).contains("deployed.lbox"));
    server(&["deployed.lbox", "open"], true);
    assert_eq!(server(&["deployed.lbox", "cat", "payload"], true), content);
    f.fail(false, &["second.lbox", "cat", "payload"]);
    let remove = ["vault", "profiles", "prod", "remove", "--force"];
    run(&remove, new, false);
    assert_eq!(run(&read, old, true), content);
    run(&remove, old, true);
    f.fail(false, &["vault", "profiles", "prod", "fingerprint"]);
    f.fail(false, &["first.lbox", "cat", "payload"]);
}

#[cfg(target_os = "linux")]
#[test]
fn desktop_policy_covers_warm_reads_without_logging_values() {
    let f = Fixture::new();
    f.ok(false, &["vault", "create"]);
    f.ok(false, &["shared.lbox", "create"]);
    f.ok(false, &["shared.lbox", "open"]);
    let factor = "synthetic scoped approval credential\n";
    let scoped = |args: &[&str], input: &str| {
        f.command(false, args)
            .arg("--profile-stdin")
            .env_remove("DISPLAY")
            .env_remove("WAYLAND_DISPLAY")
            .env_remove("DBUS_SESSION_BUS_ADDRESS")
            .test_output_with_input(input.as_bytes())
            .unwrap()
    };
    for (args, input) in [
        (
            &["vault", "profiles", "scoped", "create", "--passphrase"][..],
            factor.repeat(2),
        ),
        (
            &["scoped.lbox", "create", "--profile", "scoped"][..],
            factor.to_owned(),
        ),
        (
            &[
                "scoped.lbox",
                "variables",
                "set",
                "SCOPED_TOKEN",
                "scoped-fixture-value",
                "--profile",
                "scoped",
            ][..],
            factor.to_owned(),
        ),
    ] {
        assert!(
            scoped(args, &input).status.success(),
            "scoped fixture setup failed: {args:?}"
        );
    }
    let scoped_read = [
        "scoped.lbox",
        "variables",
        "get",
        "SCOPED_TOKEN",
        "--profile",
        "scoped",
    ];
    assert!(f.ok(false, &["session", "access", "history"]).is_empty());
    let headless = |args: &[&str]| {
        f.command(false, args)
            .env_remove("DISPLAY")
            .env_remove("WAYLAND_DISPLAY")
            .env_remove("DBUS_SESSION_BUS_ADDRESS")
            .test_output()
            .unwrap()
    };
    f.ok(false, &["session", "access", "notify"]);
    for (name, marker) in [
        ("API_TOKEN", "secret-fixture-value"),
        ("SECOND_TOKEN", "second-fixture-value"),
    ] {
        let write = headless(&["shared.lbox", "variables", "set", name, marker]);
        assert!(write.status.success(), "notify write failed");
    }
    std::fs::write(
        f.root.path().join("synthetic-secret-config.json"),
        br#"{"IMPORT_TOKEN":"import-fixture-value"}"#,
    )
    .unwrap();
    assert!(headless(&[
        "shared.lbox",
        "variables",
        "import",
        "synthetic-secret-config.json"
    ])
    .status
    .success());
    let wrong = scoped(&scoped_read, "wrong scoped credential\n");
    assert!(!wrong.status.success() && wrong.stdout.is_empty());
    let approved = scoped(&scoped_read, factor);
    assert!(approved.status.success());
    assert!(String::from_utf8(approved.stdout)
        .unwrap()
        .contains("scoped-fixture-value"));
    // read_worker_policy rejects an invalid dispatch option after the request
    // has already started. This used to leave a request without an outcome.
    std::fs::write(f.root.path().join("payload.txt"), b"synthetic file").unwrap();
    let failed = headless(&["shared.lbox", "add", "payload.txt", "--jobs", "invalid"]);
    assert!(!failed.status.success());
    let previous = f.ok(false, &["session", "access", "history"]);
    f.ok(false, &["session", "access", "silent"]);
    let read = ["shared.lbox", "variables", "get", "API_TOKEN"];
    assert!(String::from_utf8(f.ok(false, &read))
        .unwrap()
        .contains("secret-fixture-value"));
    assert_eq!(f.ok(false, &["session", "access", "history"]), previous);

    f.ok(false, &["session", "access", "approve"]);
    std::thread::scope(|scope| {
        let first = scope.spawn(|| headless(&read));
        let second = scope.spawn(|| headless(&["shared.lbox", "variables", "get", "SECOND_TOKEN"]));
        for denied in [first.join().unwrap(), second.join().unwrap()] {
            assert!(!denied.status.success() && denied.stdout.is_empty());
        }
    });
    let denied_again = headless(&read);
    assert!(!denied_again.status.success() && denied_again.stdout.is_empty());
    // Ordinary desktop approve remains an additional requirement even with
    // a correct independent passphrase. A headless request cannot bypass it.
    let scoped_denied = scoped(&scoped_read, factor);
    assert!(!scoped_denied.status.success() && scoped_denied.stdout.is_empty());
    let history = String::from_utf8(f.ok(false, &["session", "access", "history"])).unwrap();
    assert!(!history.contains("secret-fixture-value"));
    assert!(!history.contains("second-fixture-value"));
    for omitted in [
        "scoped-fixture-value",
        "import-fixture-value",
        "synthetic-secret-config.json",
        factor.trim(),
        "wrong scoped credential",
    ] {
        assert!(
            !history.contains(omitted),
            "audit history included disallowed synthetic input"
        );
    }
    let mut requests = std::collections::BTreeMap::<u64, Vec<serde_json::Value>>::new();
    for line in history.lines() {
        let row: serde_json::Value = serde_json::from_str(line).unwrap();
        let pid = row["pid"].as_u64().unwrap();
        requests.entry(pid).or_default().push(row);
    }
    // Four completed (two writes, one import, scoped read), two failed
    // (dispatch and wrong independent factor), four ordinary approval denials.
    assert_eq!(requests.len(), 10);
    let mut outcomes = std::collections::BTreeMap::<String, usize>::new();
    for rows in requests.values() {
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0]["status"], "requested");
        assert_eq!(rows[0]["request"], rows[1]["request"]);
        let request = &rows[0]["request"];
        let target = request["target"].as_str().unwrap();
        assert!(target.contains("shared.lbox (ID ") || target.contains("scoped.lbox (ID "));
        assert!(!request["parents"].is_null());
        assert!(!request["profile"].is_null());
        if target.contains("scoped.lbox") {
            assert_eq!(request["profile"], "scoped");
        }
        let outcome = rows[1]["status"].as_str().unwrap();
        *outcomes.entry(outcome.to_owned()).or_default() += 1;
        let operation = request["operation"].as_str().unwrap();
        if outcome == "failed" {
            assert!(operation.starts_with("add ") || operation.contains("SCOPED_TOKEN"));
        }
        if operation.starts_with("variables import") {
            assert!(operation.contains("[secret values omitted]"));
        }
    }
    assert_eq!(outcomes.get("completed"), Some(&4));
    assert_eq!(outcomes.get("failed"), Some(&2));
    assert_eq!(outcomes.get("denied"), Some(&4));
    assert!(!headless(&["session", "access", "silent"]).status.success());
}

#[test]
fn invalid_machine_envelope_refuses_password_fallback() {
    let f = Fixture::new();
    f.ok(false, &["vault", "create"]);
    f.fail(false, &["vault", "create", "--machine"]);
    f.fail(false, &["vault", "create", "--system"]);
    f.fail(
        false,
        &[
            "vault", "profiles", "default", "keys", "export", "user.pub", "--system",
        ],
    );
    assert!(!f.root.path().join("user.pub").exists());
    f.fail(false, &["vault", "profiles", "list", "--system"]);
    f.fail(false, &["vault", "create", "--machine", "--system"]);
    f.ok(false, &["vault", "profiles", "list"]);
    // No public command creates a corrupted binding.
    std::fs::write(f.root.path().join("vault/local-vault.machine"), b"invalid").unwrap();
    f.fail(false, &["vault", "profiles", "list"]);
}

#[cfg(target_os = "linux")]
#[test]
fn system_export_uses_the_machine_vault_and_hashes_the_written_file() {
    use sha2::{Digest, Sha256};
    let f = Fixture::new();
    // The CLI cannot provision a synthetic systemd credential without a TPM.
    // Create the Profile and its reference public key through the ordinary CLI.
    let password = "0123456789abcdef0123456789abcdef";
    for args in [
        &["vault", "create"][..],
        &[
            "vault",
            "profiles",
            "default",
            "keys",
            "export",
            "reference.pub",
        ],
    ] {
        let out = f
            .command(true, args)
            .env("LOCKBOX_VAULT_PASSWORD", password)
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
    }
    let root = f.root.path();
    let mut envelope = b"RVS1".to_vec();
    envelope.extend([0; 16]);
    envelope.extend(b"YWJj");
    std::fs::write(root.join("server-vault/local-vault.machine"), envelope).unwrap();
    std::fs::write(
        root.join("revault-00000000000000000000000000000000"),
        password,
    )
    .unwrap();
    let out = f
        .command(
            true,
            &[
                "vault",
                "profiles",
                "default",
                "keys",
                "export",
                "server.pub",
                "--system",
                "--format",
                "lockbox-pem",
            ],
        )
        .env("CREDENTIALS_DIRECTORY", root)
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    let listing = f
        .command(true, &["vault", "profiles", "ls", "--system"])
        .env("CREDENTIALS_DIRECTORY", root)
        .output()
        .unwrap();
    assert!(listing.status.success(), "{listing:?}");
    assert!(String::from_utf8_lossy(&listing.stderr).contains("server-vault"));
    assert!(String::from_utf8_lossy(&listing.stdout).contains("default"));
    let bytes = std::fs::read(root.join("server.pub")).unwrap();
    let legacy = f
        .command(
            true,
            &["vault", "profiles", "export", "legacy.pub", "--system"],
        )
        .env("CREDENTIALS_DIRECTORY", root)
        .output()
        .unwrap();
    assert!(legacy.status.success(), "{legacy:?}");
    assert_eq!(std::fs::read(root.join("legacy.pub")).unwrap(), bytes);
    assert_eq!(bytes, std::fs::read(root.join("reference.pub")).unwrap());
    let hash = revault_vault_api::encode_hex(&Sha256::digest(&bytes));
    assert!(String::from_utf8_lossy(&out.stdout).contains(&format!("file_sha256={hash}")));
}

#[cfg(target_os = "linux")]
#[test]
#[ignore = "requires root in an isolated Linux VM with TPM2 and systemd-creds"]
fn system_machine_vault_exports_stable_default_public_key() {
    let f = Fixture::new();
    f.ok(true, &["vault", "create", "--machine", "--system"]);
    f.ok(
        true,
        &["vault", "profiles", "default", "export", "before.pub"],
    );
    f.ok(true, &["session", "stop"]);
    f.ok(true, &["vault", "verify"]);
    f.ok(
        true,
        &["vault", "profiles", "default", "export", "after.pub"],
    );
    let public = std::fs::read(f.root.path().join("before.pub")).unwrap();
    assert!(!public.is_empty());
    assert_eq!(
        public,
        std::fs::read(f.root.path().join("after.pub")).unwrap()
    );
}

#[cfg(target_os = "linux")]
#[test]
#[ignore = "needs the systemd user credential service and a TPM"]
fn machine_vault_reopens_after_agent_shutdown() {
    let f = Fixture::new();
    f.ok(true, &["vault", "create", "--machine"]);
    let status = f.ok(true, &["session", "auto-open", "status"]);
    assert!(String::from_utf8(status).unwrap().contains("TPM"));
    f.ok(true, &["vault", "profiles", "runner", "create"]);
    f.ok(true, &["service.lbox", "create", "--profile", "runner"]);
    f.ok(true, &["service.lbox", "open"]);
    f.ok(
        true,
        &[
            "service.lbox",
            "variables",
            "set",
            "PROBE",
            "machine-roundtrip",
        ],
    );
    f.ok(true, &["session", "stop"]);
    f.ok(true, &["vault", "verify"]);
    f.ok(true, &["vault", "lockboxes", "remember", "./service.lbox"]);
    // The standard fixture disables Auto Open. Use the persisted machine scope after restart.
    let output = f
        .command(true, &["service.lbox", "variables", "get", "PROBE"])
        .env_remove("LOCKBOX_PLATFORM_SECRET_STORE")
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert!(String::from_utf8(output.stdout)
        .unwrap()
        .contains("machine-roundtrip"));
    f.fail(true, &["vault", "create", "--overwrite"]);
}

#[test]
fn configuration_import_is_atomic_and_secret_by_default() {
    let f = Fixture::new();
    f.ok(false, &["vault", "create"]);
    f.ok(false, &["app.lbox", "create"]);
    f.ok(false, &["app.lbox", "open"]);
    let root = f.root.path();
    let write = |name: &str, data: &str| std::fs::write(root.join(name), data).unwrap();
    let get = |name: &str| f.ok(false, &["app.lbox", "var", "get", "--secret", name]);
    let absent = |name: &str| f.fail(false, &["app.lbox", "variables", "get", "--secret", name]);
    write(
        "app.json",
        r#"{"servers":[{"host":"café\ncanary"}],"enabled":true,"ports":[[42]]}"#,
    );
    let preview = f.ok(
        false,
        &[
            "app.lbox",
            "variables",
            "import",
            "app.json",
            "--dry-run",
            "--prefix",
            "/app",
        ],
    );
    let text = String::from_utf8(preview).unwrap();
    assert!(text.contains("/app/servers/_0/host") && !text.contains("canary"));
    absent("/app/enabled");
    f.ok(
        false,
        &["app.lbox", "var", "import", "app.json", "--prefix", "/app"],
    );
    assert_eq!(get("/app/servers/_0/host"), "café\ncanary\n".as_bytes());
    assert_eq!(get("/app/ports/_0/_0"), b"42\n");
    assert_eq!(get("/app/enabled"), b"true\n");
    write(
        "new.yaml",
        "app:\n  enabled: false\n  note: |\n    one\n    two\n",
    );
    f.fail(false, &["app.lbox", "var", "import", "new.yaml"]);
    absent("/app/note");
    f.ok(false, &["app.lbox", "var", "import", "new.yaml", "--skip"]);
    assert_eq!(get("/app/note"), b"one\ntwo\n\n");
    assert_eq!(get("/app/enabled"), b"true\n");
    write("deploy.conf", "[app]\nenabled = false\n");
    f.ok(
        false,
        &[
            "app.lbox",
            "var",
            "import",
            "deploy.conf",
            "--format",
            "toml",
            "--overwrite",
        ],
    );
    assert_eq!(get("/app/enabled"), b"false\n");
    for (name, data) in [
        ("bad.yaml", "a: &ref canary\nb: *ref"),
        ("bad.yaml", "a: !tag canary"),
        ("bad.yaml", "a: canary\na: two"),
        ("bad.toml", "a='canary'\na=2"),
        ("bad.json", r#"{"a":"canary","a":"two"}"#),
        ("bad.json", r#"{"a":"canary","app":2}"#),
        ("bad.json", r#"{"a":"canary","bad":null}"#),
        ("bad.json", r#"{"a":"canary","bad":{"_0":1}}"#),
        ("bad.json", r#"{"a":"canary","bad":[]}"#),
        ("bad.json", r#"{"a":"canary","b":}"#),
    ] {
        write(name, data);
        let failed = f.run(false, &["app.lbox", "var", "import", name, "--overwrite"]);
        assert!(!failed.status.success());
        assert!(!String::from_utf8_lossy(&failed.stderr).contains("canary"));
    }
    absent("a");
    assert_eq!(get("/app/enabled"), b"false\n");
    f.ok(false, &["session", "stop"]);
}

#[test]
fn configuration_import_exact_numbers_and_unencrypted_acknowledgement() {
    let f = Fixture::new();
    f.ok(false, &["vault", "create"]);
    f.ok(
        false,
        &[
            "plain.lbox",
            "create",
            "--encryption",
            "none",
            "--signing",
            "none",
        ],
    );
    let root = f.root.path();
    let archive = root.join("plain.lbox");
    let before = std::fs::read(&archive).unwrap();
    let marker = "DisposableImportMarker";
    std::fs::write(root.join("precise.json"), format!(r#"{{"sample":"{marker}","big":18446744073709551616,"precise":12345678901234567890.123456789,"exponent":1.23456789e+500,"quoted":"18446744073709551616"}}"#)).unwrap();
    let dry_run = f.run(
        false,
        &[
            "plain.lbox",
            "variables",
            "import",
            "precise.json",
            "--dry-run",
        ],
    );
    assert!(dry_run.status.success());
    assert!(String::from_utf8_lossy(&dry_run.stderr).contains("unencrypted"));
    assert!(!String::from_utf8_lossy(&dry_run.stdout).contains(marker));
    assert_eq!(std::fs::read(&archive).unwrap(), before);
    let refused = f.run(
        false,
        &["plain.lbox", "variables", "import", "precise.json"],
    );
    assert!(!refused.status.success());
    let err = String::from_utf8_lossy(&refused.stderr);
    assert!(
        err.contains("unencrypted") && err.contains("--allow-unencrypted") && !err.contains(marker)
    );
    assert_eq!(std::fs::read(&archive).unwrap(), before);
    let accepted = f.run(
        false,
        &[
            "plain.lbox",
            "variables",
            "import",
            "precise.json",
            "--allow-unencrypted",
        ],
    );
    assert!(accepted.status.success());
    assert!(String::from_utf8_lossy(&accepted.stderr).contains("Anyone with the file can read"));
    assert!(!String::from_utf8_lossy(&accepted.stdout).contains(marker));
    for (name, expected) in [
        ("big", "18446744073709551616\n"),
        ("precise", "12345678901234567890.123456789\n"),
        ("exponent", "1.23456789e+500\n"),
        ("quoted", "18446744073709551616\n"),
    ] {
        assert_eq!(
            f.ok(false, &["plain.lbox", "var", "get", "--secret", name]),
            expected.as_bytes()
        );
    }
    assert_eq!(
        f.ok(false, &["plain.lbox", "var", "get", "--secret", "sample"]),
        format!("{marker}\n").as_bytes()
    );
    // Even explicit consent for plaintext cannot permit a partial/rounded write.
    let before_invalid = std::fs::read(&archive).unwrap();
    std::fs::write(
        root.join("invalid.toml"),
        "extra = 1\nbig = 18446744073709551616\n",
    )
    .unwrap();
    let invalid = f.run(
        false,
        &[
            "plain.lbox",
            "var",
            "import",
            "invalid.toml",
            "--allow-unencrypted",
            "--overwrite",
        ],
    );
    assert!(!invalid.status.success());
    assert!(String::from_utf8_lossy(&invalid.stderr).contains("Quote unsupported numeric values"));
    assert_eq!(std::fs::read(&archive).unwrap(), before_invalid);
    f.ok(false, &["session", "stop"]);
}

#[test]
fn restored_vault_does_not_unlock_independent_profiles() {
    exercise_restored(None);
}

#[cfg(target_os = "linux")]
#[test]
#[ignore = "requires dbus-daemon and gnome-keyring-daemon"]
fn isolated_secret_service_auto_open() {
    use std::io::BufRead;
    struct Bus(std::process::Child);
    impl Drop for Bus {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
    let home = tempfile::tempdir().unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(home.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
    let mut daemon = Command::new("dbus-daemon");
    private_desktop(&mut daemon, home.path());
    let mut bus = Bus(daemon
        .args(["--session", "--nofork", "--print-address=1"])
        .stdout(Stdio::piped())
        .spawn()
        .unwrap());
    let mut address = String::new();
    std::io::BufReader::new(bus.0.stdout.take().unwrap())
        .read_line(&mut address)
        .unwrap();
    let address = address.trim();
    assert!(address.starts_with("unix:"));
    let mut keyring = Command::new("gnome-keyring-daemon");
    private_desktop(&mut keyring, home.path());
    keyring.env("DBUS_SESSION_BUS_ADDRESS", address);
    assert!(keyring
        .args(["--unlock", "--components=secrets"])
        .test_output_with_input(b"disposable keyring password")
        .unwrap()
        .status
        .success());
    exercise_restored(Some((home.path(), address)));
}

fn private_desktop(cmd: &mut Command, home: &std::path::Path) {
    cmd.env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", home)
        .env("XDG_RUNTIME_DIR", home)
        .env("XDG_DATA_HOME", home.join("data"))
        .env("XDG_CONFIG_HOME", home.join("config"))
        .env("XDG_CACHE_HOME", home.join("cache"));
}

fn exercise_restored(desktop: Option<(&std::path::Path, &str)>) {
    let f = Fixture::new();
    let factor = "separate synthetic approval phrase\n";
    let request = |copy: bool, args: &[&str], input: Option<&str>, expected: bool| {
        let mut cmd = f.command(copy, args);
        cmd.env("LOCKBOX_VAULT_PASSWORD", "password profile test vault");
        if let Some((home, address)) = desktop.filter(|_| copy) {
            let overrides: Vec<_> = cmd
                .get_envs()
                .filter_map(|(k, v)| v.map(|v| (k.to_owned(), v.to_owned())))
                .collect();
            private_desktop(&mut cmd, home);
            cmd.envs(overrides)
                .env("DBUS_SESSION_BUS_ADDRESS", address)
                .env_remove("LOCKBOX_PLATFORM_SECRET_STORE");
            if !matches!(
                args,
                ["vault", "restore", _] | ["vault", "verify"] | ["session", "auto-open", _]
            ) {
                cmd.env_remove("LOCKBOX_VAULT_PASSWORD");
            }
        }
        if input.is_some() {
            cmd.arg("--profile-stdin");
        }
        let out = cmd
            .test_output_with_input(input.unwrap_or_default().as_bytes())
            .unwrap();
        assert_eq!(
            out.status.success(),
            expected,
            "{args:?}, status {:?}",
            out.status.code()
        );
        if !expected && matches!(args.get(1), Some(&"cat") | Some(&"remove")) {
            assert!(
                out.stdout.is_empty(),
                "denied operation returned output: {args:?}"
            );
        }
        out.stdout
    };
    let payload = b"original signed bytes\0\xff";
    std::fs::write(f.root.path().join("payload"), payload).unwrap();
    request(false, &["vault", "create"], None, true);
    request(false, &["ordinary.lbox", "create"], None, true);
    request(false, &["ordinary.lbox", "open"], None, true);
    request(false, &["ordinary.lbox", "add", "payload"], None, true);
    let cases = [
        ("owner", "key-pair", "owner.lbox"),
        ("deploy", "password", "deploy.lbox"),
    ];
    for (name, kind, file) in cases {
        request(
            false,
            &[
                "vault",
                "profiles",
                name,
                "create",
                "--type",
                kind,
                "--protect",
                "passphrase",
            ],
            Some(&factor.repeat(2)),
            true,
        );
        request(
            false,
            &[file, "create", "--profile", name],
            Some(factor),
            true,
        );
        request(
            false,
            &[file, "add", "payload", "--profile", name],
            Some(factor),
            true,
        );
    }
    request(false, &["vault", "backup", "portable.backup"], None, true);
    request(false, &["session", "stop"], None, true);
    // A literal container copy is distinct from the documented backup/restore
    // path. No CLI creates this adversarial copy, so copy the closed encrypted
    // file into a second private Vault directory.
    if desktop.is_none() {
        let raw_dir = f.root.path().join("raw-copy-vault");
        std::fs::create_dir(&raw_dir).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&raw_dir, std::fs::Permissions::from_mode(0o700)).unwrap();
        }
        std::fs::copy(
            f.root.path().join("vault/local-vault.lbox"),
            raw_dir.join("local-vault.lbox"),
        )
        .unwrap();
        let raw = |args: &[&str], input: Option<&str>, expected: bool| {
            let mut cmd = f.command(true, args);
            cmd.env("LOCKBOX_VAULT_DIR", &raw_dir)
                .env("LOCKBOX_VAULT_PASSWORD", "password profile test vault");
            if input.is_some() {
                cmd.arg("--profile-stdin");
            }
            let result = cmd
                .test_output_with_input(input.unwrap_or_default().as_bytes())
                .unwrap();
            assert_eq!(result.status.success(), expected, "copied Vault: {args:?}");
            if !expected {
                assert!(
                    result.stdout.is_empty(),
                    "denied copied Vault operation returned output"
                );
            }
            result.stdout
        };
        raw(&["vault", "verify"], None, true);
        raw(&["ordinary.lbox", "open"], None, true);
        assert_eq!(
            raw(&["ordinary.lbox", "cat", "payload"], None, true),
            payload
        );
        for (name, _, file) in cases {
            let original = std::fs::read(f.root.path().join(file)).unwrap();
            let read = [file, "cat", "payload", "--profile", name];
            raw(&[file, "cat", "payload"], None, false);
            raw(&read, None, false);
            raw(
                &[file, "remove", "payload", "--profile", name, "--force"],
                None,
                false,
            );
            assert_eq!(std::fs::read(f.root.path().join(file)).unwrap(), original);
            assert_eq!(raw(&read, Some(factor), true), payload);
            raw(&read, None, false);
        }
        // Clear the disposable copy's agent before restoring a separate Vault.
        raw(&["session", "stop"], None, true);
    }
    request(true, &["vault", "restore", "portable.backup"], None, true);
    request(true, &["vault", "verify"], None, true);
    if desktop.is_some() {
        request(true, &["session", "auto-open", "vault"], None, true);
        request(true, &["session", "auto-open", "lockboxes"], None, true);
        request(true, &["session", "stop"], None, true);
        assert_eq!(
            request(true, &["ordinary.lbox", "cat", "payload"], None, true),
            payload
        );
    }
    for (name, _, file) in cases {
        let read = [file, "cat", "payload", "--profile", name];
        let path = f.root.path().join(file);
        let original = std::fs::read(&path).unwrap();
        let assert_denied = |args: &[&str], input: Option<&str>| {
            request(true, args, input, false);
            assert_eq!(std::fs::read(&path).unwrap(), original);
            assert_eq!(request(true, &read, Some(factor), true), payload);
        };

        assert_denied(&[file, "cat", "payload"], None);
        assert_denied(&read, None);
        assert_denied(&read, Some("incorrect synthetic approval\n"));
        assert_denied(&read, Some("")); // cancelled/EOF credential pipe
        request(true, &["ordinary.lbox", "open"], None, true);
        assert_eq!(
            request(true, &["ordinary.lbox", "cat", "payload"], None, true),
            payload
        );
        assert_denied(&[file, "remove", "payload", "--force"], None);
        let write = [file, "remove", "payload", "--profile", name, "--force"];
        assert_denied(&write, None);
        assert_denied(&write, Some("incorrect synthetic approval\n"));
        assert_denied(&write, Some(""));
        let sessions = request(true, &["session", "--format", "json"], None, true);
        let sessions = String::from_utf8(sessions).unwrap();
        assert!(
            sessions.contains("ordinary.lbox"),
            "warm ordinary session absent"
        );
        assert!(
            !sessions.contains(file),
            "protected access populated a session"
        );

        request(true, &["session", "close-all"], None, true);
        assert_denied(&read, None);
        assert_denied(&write, None);
        if desktop.is_none() {
            request(true, &["ordinary.lbox", "open"], None, true);
        }
        assert_eq!(
            request(true, &["ordinary.lbox", "cat", "payload"], None, true),
            payload
        );
        request(true, &["session", "stop"], None, true);
        assert_denied(&read, None);
        assert_denied(&write, None);
        if desktop.is_none() {
            request(true, &["ordinary.lbox", "open"], None, true);
        }
        assert_eq!(
            request(true, &["ordinary.lbox", "cat", "payload"], None, true),
            payload
        );
    }
    // Grant independent read access, then copy into a new signed archive using
    // a fresh protected owner. The old recipient can still read the old copy.
    request(
        true,
        &[
            "owner.lbox",
            "access",
            "grant",
            "default",
            "--profile",
            "owner",
        ],
        Some(factor),
        true,
    );
    let previous = ["owner.lbox", "cat", "payload", "--profile", "default"];
    assert_eq!(request(true, &previous, None, true), payload);
    request(
        true,
        &["owner.lbox", "cat", "payload", "--profile", "owner"],
        None,
        false,
    );
    request(
        true,
        &["vault", "profiles", "fresh", "create", "--passphrase"],
        Some(&factor.repeat(2)),
        true,
    );
    request(
        true,
        &["fresh.lbox", "create", "--profile", "fresh"],
        Some(factor),
        true,
    );
    request(
        true,
        &["fresh.lbox", "add", "payload", "--profile", "fresh"],
        Some(factor),
        true,
    );
    for old in ["default", "owner"] {
        request(
            true,
            &["fresh.lbox", "cat", "payload", "--profile", old],
            if old == "owner" { Some(factor) } else { None },
            false,
        );
    }
    assert_eq!(
        request(
            true,
            &["fresh.lbox", "cat", "payload", "--profile", "fresh"],
            Some(factor),
            true
        ),
        payload
    );
    let owner_rows = |file: &str, profile: &str| {
        let rows = request(
            true,
            &[
                file,
                "access",
                "ls",
                "--profile",
                profile,
                "--format",
                "json",
            ],
            Some(factor),
            true,
        );
        serde_json::Deserializer::from_slice(&rows)
            .into_iter::<serde_json::Value>()
            .map(Result::unwrap)
            .collect::<Vec<_>>()
    };
    let old_owner = owner_rows("owner.lbox", "owner");
    let new_owner = owner_rows("fresh.lbox", "fresh");
    assert_eq!(old_owner.len(), 2); // owner and the previously granted ordinary recipient
    assert_eq!(new_owner.len(), 1);
    assert_eq!(old_owner[0]["owner_profile"], "owner");
    assert_eq!(new_owner[0]["owner_profile"], "fresh");
    assert_eq!(old_owner[0]["owner_signed"], "yes");
    assert_eq!(new_owner[0]["owner_signed"], "yes");
    assert_ne!(old_owner[0]["owner"], new_owner[0]["owner"]);
    assert_eq!(request(true, &previous, None, true), payload);
}

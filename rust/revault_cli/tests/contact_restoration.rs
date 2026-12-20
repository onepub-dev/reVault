mod common;

use common::{agent_socket_dir, CommandTestExt, TestAgentGuard, TestTempDir};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

struct User {
    vault: PathBuf,
    agent: PathBuf,
    _guard: TestAgentGuard,
}

impl User {
    fn new(root: &Path, name: &str) -> Self {
        let vault = root.join(format!("{name}-vault"));
        let agent = agent_socket_dir(&root.join(format!("{name}-agent")));
        Self {
            _guard: TestAgentGuard::new(&agent, Some(&vault)),
            vault,
            agent,
        }
    }
    fn run(&self, cli: &Path, args: &[&str]) -> Output {
        Command::new(cli)
            .args(args)
            .env("LOCKBOX_VAULT_DIR", &self.vault)
            .env("LOCKBOX_SESSION_AGENT_DIR", &self.agent)
            .env("LOCKBOX_VAULT_PASSWORD", "restoration test passphrase")
            .env("LOCKBOX_PLATFORM_SECRET_STORE", "disabled")
            .env_remove("LOCKBOX_KEY")
            .env_remove("LOCKBOX_PASSWORD")
            .test_output()
            .unwrap()
    }
    fn ok(&self, cli: &Path, args: &[&str]) -> Vec<u8> {
        let output = self.run(cli, args);
        assert!(output.status.success(), "{args:?}: {output:?}");
        output.stdout
    }
    fn exchange(&self, cli: &Path, other: &User, public: &str) {
        let export = other.ok(cli, &["vault", "profiles", "export", public]);
        let export = String::from_utf8(export).unwrap();
        let fingerprint = export
            .lines()
            .find_map(|line| line.strip_prefix("public_key_fingerprint="))
            .unwrap();
        self.ok(
            cli,
            &[
                "vault",
                "contact",
                "import",
                "Alice",
                public,
                "--fingerprint",
                fingerprint,
                "--fingerprint-channel",
                "phone-call-to-owner",
            ],
        );
    }
}

#[test]
fn interrupted_restoration_verifies_the_persisted_grant_and_clears_only_its_recipient() {
    use revault_lockbox_api::{Lockbox, LockboxOpen, SecretString};
    use revault_vault_api::{public_key_fingerprint, RestorationReceipt, VaultDirectory};
    let cli = Path::new(env!("CARGO_BIN_EXE_lbx"));
    let temp = TestTempDir::new("interrupted-contact-restore");
    let root = temp.path();
    let owner = User::new(root, "owner");
    let alice = User::new(root, "alice");
    owner.ok(cli, &["vault", "create"]);
    alice.ok(cli, &["vault", "create"]);
    owner.exchange(cli, &alice, root.join("alice.pub").to_str().unwrap());
    let archive = root.join("accounts.lbox");
    let path = archive.to_str().unwrap();
    owner.ok(cli, &[path, "create"]);
    owner.ok(cli, &[path, "open"]);
    owner.ok(cli, &[path, "variables", "set", "CHECK", "preserved"]);
    owner.ok(cli, &[path, "access", "grant", "contact:Alice"]);
    // Only the crash window between the archive commit and clearing the
    // Vault reminder needs API setup. The public CLI cannot stop there.
    {
        let password = SecretString::try_from_slice(b"restoration test passphrase").unwrap();
        let vault = VaultDirectory::open_or_create(&owner.vault, &password).unwrap();
        let lb = Lockbox::open(
            &archive,
            LockboxOpen::ContactKeyPair(vault.load_private_key("default").unwrap()),
        )
        .unwrap();
        let id = lb.lockbox_id();
        let grant = lb.list_key_slots().into_iter().map(|s| s.id).max().unwrap();
        vault
            .save_contact_restoration(id, path, [("Alice".to_owned(), None)].into(), 1, 2)
            .unwrap();
        let mut pending = vault.pending_contact_restorations().unwrap().pop().unwrap();
        pending.contacts.get_mut("Alice").unwrap().receipt = Some(RestorationReceipt {
            grant,
            digest: lb.wrapped_grant_digest(grant).unwrap().unwrap(),
            fingerprint: public_key_fingerprint(&vault.load_contact("Alice").unwrap()),
        });
        vault.update_contact_restoration(&pending).unwrap();
    }
    let listing = owner.ok(cli, &["vault", "contacts", "pending", "--format", "json"]);
    let rows = serde_json::Deserializer::from_slice(&listing)
        .into_iter::<serde_json::Value>()
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    assert!(rows.iter().any(|row| row["former_recipient"] == "Alice"));
    let before = std::fs::read(path).unwrap();
    owner.ok(
        cli,
        &[
            "vault",
            "contact",
            "restore",
            "Alice",
            "--lockbox",
            path,
            "--yes",
        ],
    );
    assert_eq!(
        std::fs::read(path).unwrap(),
        before,
        "a retry appended another grant"
    );
    let pending = String::from_utf8(owner.ok(cli, &["vault", "contact", "pending"])).unwrap();
    assert!(
        pending.contains("unidentified") && !pending.contains("Alice") && !pending.contains("slot"),
        "{pending}"
    );
    owner.ok(
        cli,
        &[
            "vault",
            "contact",
            "dismiss",
            "--unidentified",
            "--lockbox",
            path,
            "--yes",
        ],
    );
    assert!(
        !String::from_utf8(owner.ok(cli, &["vault", "contact", "pending"]))
            .unwrap()
            .contains("unidentified")
    );
    let pending = String::from_utf8(owner.ok(cli, &["vault", "contact", "pending"])).unwrap();
    assert!(pending.contains("2 password grant(s)"));
    owner.ok(
        cli,
        &[
            "vault",
            "contact",
            "dismiss",
            "--passwords",
            "--lockbox",
            path,
            "--yes",
        ],
    );
    assert!(
        !String::from_utf8(owner.ok(cli, &["vault", "contact", "pending"]))
            .unwrap()
            .contains("password grant")
    );
    alice.ok(cli, &[path, "open"]);
    assert!(
        String::from_utf8(alice.ok(cli, &[path, "variables", "get", "CHECK"]))
            .unwrap()
            .contains("preserved")
    );
}

#[test]
#[ignore = "requires released format-5 CLI and the built v5 migration exporters"]
fn migrated_contact_regains_access_only_after_verified_replacement() {
    let old_cli =
        PathBuf::from(std::env::var_os("REVAULT_FORMAT5_CLI").expect("released format-5 CLI"));
    let helpers = PathBuf::from(
        std::env::var_os("REVAULT_FORMAT5_EXPORTERS").expect("directory of format-5 helpers"),
    );
    let cli = Path::new(env!("CARGO_BIN_EXE_lbx"));
    let temp = TestTempDir::new("restore-foreign-contact");
    let root = temp.path();
    let owner = User::new(root, "owner");
    let alice = User::new(root, "alice-old");
    let replacement = User::new(root, "alice-new");
    let archive = root.join("accounts.lbox");
    let path = archive.to_str().unwrap();
    owner.ok(&old_cli, &["vault", "create"]);
    alice.ok(&old_cli, &["vault", "create"]);
    owner.exchange(&old_cli, &alice, root.join("old.pub").to_str().unwrap());
    owner.ok(&old_cli, &[path, "create"]);
    owner.ok(&old_cli, &[path, "open"]);
    let payload = b"Contact restoration\0\xff";
    let input = root.join("payload");
    std::fs::write(&input, payload).unwrap();
    owner.ok(
        &old_cli,
        &[path, "add", input.to_str().unwrap(), "--to", "/payload"],
    );
    owner.ok(&old_cli, &[path, "access", "grant", "contact:Alice"]);
    alice.ok(&old_cli, &[path, "open"]);
    assert_eq!(alice.ok(&old_cli, &[path, "cat", "/payload"]), payload);
    owner.ok(&old_cli, &["session", "stop"]);
    alice.ok(&old_cli, &["session", "stop"]);
    let original = std::fs::read(path).unwrap();
    owner.ok(
        cli,
        &[
            "doctor",
            "migrate",
            "vault",
            "--replace",
            "--exporter",
            helpers.join("revault-migrate-vault-v5").to_str().unwrap(),
        ],
    );
    let backup = root.join("owner.backup");
    owner.ok(cli, &["vault", "backup", backup.to_str().unwrap()]);
    let restored = User::new(root, "restored-owner");
    restored.ok(cli, &["vault", "restore", backup.to_str().unwrap()]);
    let owner = restored;
    owner.ok(
        cli,
        &[
            "doctor",
            "migrate",
            "lockbox",
            path,
            "--replace",
            "--exporter",
            helpers.join("revault-migrate-archive-v5").to_str().unwrap(),
        ],
    );
    let old_copy = archive.with_file_name("accounts.lbox.v5-v6.pre-migration");
    assert_eq!(std::fs::read(&old_copy).unwrap(), original);
    assert!(!alice.run(&old_cli, &[path, "open"]).status.success());
    let old_copy = old_copy.to_str().unwrap();
    alice.ok(&old_cli, &[old_copy, "open"]);
    assert_eq!(alice.ok(&old_cli, &[old_copy, "cat", "/payload"]), payload);
    let pending = String::from_utf8(owner.ok(cli, &["vault", "contact", "pending"])).unwrap();
    assert!(
        pending.contains("Alice") && pending.contains(path),
        "{pending}"
    );
    assert!(!pending.to_lowercase().contains("slot"));
    let reminders = root.join("reminders.backup");
    owner.ok(cli, &["vault", "backup", reminders.to_str().unwrap()]);
    let reviewer = User::new(root, "reviewer");
    reviewer.ok(cli, &["vault", "restore", reminders.to_str().unwrap()]);
    assert_eq!(
        String::from_utf8(reviewer.ok(cli, &["vault", "contact", "pending"])).unwrap(),
        pending
    );
    reviewer.ok(cli, &["vault", "contact", "dismiss", "Alice", "--yes"]);
    assert!(
        !String::from_utf8(reviewer.ok(cli, &["vault", "contact", "pending"]))
            .unwrap()
            .contains("Alice")
    );
    replacement.ok(cli, &["vault", "create"]);
    assert!(!replacement.run(cli, &[path, "open"]).status.success());
    assert!(!owner
        .run(cli, &["vault", "contact", "restore", "Alice", "--yes"])
        .status
        .success());
    owner.exchange(
        cli,
        &replacement,
        root.join("replacement.pub").to_str().unwrap(),
    );
    owner.ok(cli, &[path, "open"]);
    owner.ok(
        cli,
        &[
            "vault",
            "contact",
            "restore",
            "Alice",
            "--lockbox",
            "a@accounts",
            "--yes",
        ],
    );
    assert!(
        !String::from_utf8(owner.ok(cli, &["vault", "contact", "pending"]))
            .unwrap()
            .contains("Alice")
    );
    owner.ok(cli, &["vault", "contact", "restore", "Alice", "--yes"]);
    replacement.ok(cli, &[path, "open"]);
    assert_eq!(replacement.ok(cli, &[path, "cat", "/payload"]), payload);
    assert_eq!(owner.ok(cli, &[path, "cat", "/payload"]), payload);
}

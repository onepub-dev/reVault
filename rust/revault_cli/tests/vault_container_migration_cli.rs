mod common;

use archive_v3::{
    ListOptions, Lockbox, LockboxEntryKind, LockboxOpen, LockboxPath, SecretString,
    VariableSensitivity,
};
use common::{agent_socket_dir, CommandTestExt, TestTempDir};
use revault_lockbox_api_structure_v2 as old;
use revault_vault_api::VaultDirectory;
use std::path::Path;
use std::process::{Command, Output};

const PASSWORD: &str = "container migration test password";

fn run(root: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_lbx"))
        .args(args)
        .env("LOCKBOX_VAULT_DIR", root.join("vault"))
        .env("LOCKBOX_VAULT_PASSWORD", PASSWORD)
        .env_remove("LOCKBOX_PASSWORD")
        .env("LOCKBOX_KEY", "container-migration-fixture-key")
        .env("LOCKBOX_PLATFORM_SECRET_STORE", "disabled")
        .env(
            "LOCKBOX_SESSION_AGENT_DIR",
            agent_socket_dir(&root.join("agent")),
        )
        .env("LOCKBOX_SESSION_AGENT_LOG", root.join("agent.log"))
        .test_output()
        .unwrap()
}

fn success(root: &Path, args: &[&str]) -> Output {
    let output = run(root, args);
    assert!(
        output.status.success(),
        "{args:?}: {}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    output
}

// Exception: the current CLI cannot create historical keys or containers.
// Use the genuine structure-3 historical Vault implementation, then the pinned
// format-2 writer to reproduce the supported mixed-version state. Only alias
// and known-path metadata created through the current CLI is copied across.
fn rewrite_as_container_two(root: &Path) -> (Vec<u8>, vault_v3::ProfileHistory) {
    let path = root.join("vault/local-vault.lbox");
    let current_password =
        revault_lockbox_api::SecretString::try_from_slice(PASSWORD.as_bytes()).unwrap();
    let current = VaultDirectory::open_or_create(root.join("vault"), &current_password).unwrap();
    let profile_password = current
        .load_profile_password("server")
        .unwrap()
        .with_bytes(vault_v3::SecretString::try_from_slice)
        .unwrap()
        .unwrap();
    drop(current);
    let current = revault_lockbox_api::Lockbox::open(
        &path,
        revault_lockbox_api::LockboxOpen::Password(&current_password),
    )
    .unwrap();
    let slash = revault_lockbox_api::LockboxPath::new("/").unwrap();
    let mut options = revault_lockbox_api::ListOptions::new(&slash);
    options.recursive = true;
    let mut metadata = Vec::new();
    for entry in current.list(options).unwrap() {
        let entry = entry.unwrap();
        if entry.kind == revault_lockbox_api::LockboxEntryKind::File
            && (entry.path.as_str().starts_with("/lockbox_aliases/")
                || entry.path.as_str().starts_with("/known_lockboxes/"))
        {
            metadata.push((
                entry.path.to_string(),
                current.get_file(&entry.path).unwrap(),
            ));
        }
    }
    drop(current);
    let password = SecretString::try_from_slice(PASSWORD.as_bytes()).unwrap();
    let historical_root = root.join("historical-vault");
    let historical = vault_v3::VaultDirectory::replace(&historical_root, &password).unwrap();
    historical
        .store_private_key("default", &archive_v3::ContactKeyPair::generate().unwrap())
        .unwrap();
    historical
        .store_password_profile("server", &profile_password, false)
        .unwrap();
    let history = historical.rotate_private_key("default").unwrap();
    let signing_record = historical
        .load_owner_signing_key_generation("default", 1)
        .unwrap()
        .private_key_record()
        .unwrap();
    drop(historical);
    let source = Lockbox::open(
        &historical_root.join("local-vault.lbox"),
        LockboxOpen::Password(&password),
    )
    .unwrap();
    let signer = old::OwnerSigningKeyPair::from_private_key_record(
        signing_record
            .with_bytes(old::SecretVec::try_from_slice)
            .unwrap()
            .unwrap(),
    )
    .unwrap();
    let old_password = old::SecretString::try_from_slice(PASSWORD.as_bytes()).unwrap();
    let mut destination =
        old::Lockbox::create_in_memory(old::LockboxProtection::Password(&old_password), &signer)
            .unwrap();
    let root_path = LockboxPath::new("/").unwrap();
    let mut options = ListOptions::new(&root_path);
    options.recursive = true;
    for entry in source.list(options).unwrap() {
        let entry = entry.unwrap();
        let old_path = old::LockboxPath::new(entry.path.as_str()).unwrap();
        match entry.kind {
            LockboxEntryKind::Directory => destination.create_dir(&old_path, true).unwrap(),
            LockboxEntryKind::File => destination
                .add_file(&old_path, &source.get_file(&entry.path).unwrap(), false)
                .unwrap(),
            LockboxEntryKind::Symlink => panic!("unexpected symlink in Vault fixture"),
        }
    }
    for (name, sensitivity) in source.list_variables().unwrap() {
        let old_name = old::VariableName::new(name.as_str()).unwrap();
        match sensitivity {
            VariableSensitivity::Normal => destination
                .set_variable(&old_name, &source.get_variable(&name).unwrap().unwrap())
                .unwrap(),
            VariableSensitivity::Secret => {
                let secret = source
                    .with_secret_variable(&name, |value| {
                        value.with_bytes(old::SecretString::try_from_slice)
                    })
                    .unwrap()
                    .unwrap()
                    .unwrap()
                    .unwrap();
                destination.set_secret_variable(&old_name, &secret).unwrap();
            }
        }
    }
    for (path, bytes) in metadata {
        let path = old::LockboxPath::new(path).unwrap();
        let parent = path.parent().unwrap().unwrap();
        if destination.stat(&parent).is_none() {
            destination.create_dir(&parent, true).unwrap();
        }
        destination.add_file(&path, &bytes, false).unwrap();
    }
    destination.commit().unwrap();
    let bytes = destination.try_to_bytes().unwrap();
    assert_eq!(
        revault_lockbox_api::probe_lockbox_format_version(&bytes).unwrap(),
        2
    );
    drop(source);
    std::fs::write(&path, &bytes).unwrap();
    (bytes, history)
}

fn historical_exporter() -> std::path::PathBuf {
    let binary = format!("revault-migrate-vault-v2{}", std::env::consts::EXE_SUFFIX);
    if let Some(root) = std::env::var_os("REVAULT_TEST_INSTALLED_EXPORTERS") {
        return Path::new(&root).join(binary);
    }
    let output = Command::new(env!("CARGO"))
        .current_dir(Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap())
        .args([
            "build",
            "--locked",
            "--offline",
            "-p",
            "revault_migrate_v2",
            "--bin",
            "revault-migrate-vault-v2",
            "--message-format=json",
        ])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout)
        .unwrap()
        .lines()
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
        .find_map(|value| {
            value
                .get("executable")
                .and_then(|v| v.as_str())
                .map(std::path::PathBuf::from)
        })
        .unwrap()
}

#[test]
fn current_vault_structure_in_old_container_preserves_metadata_and_rotates_keys() {
    let temp = TestTempDir::new("vault-container-only-migration");
    let root = temp.path();
    let archive = root.join("personal.lbox");
    let archive_path = archive.to_str().unwrap();
    success(root, &["vault", "create"]);
    success(root, &[archive_path, "create"]);
    let payload = root.join("payload.txt");
    std::fs::write(&payload, b"preserved alias target bytes\0\xff").unwrap();
    success(
        root,
        &[
            archive_path,
            "add",
            payload.to_str().unwrap(),
            "--to",
            "/payload",
        ],
    );
    success(
        root,
        &[
            "vault",
            "lockboxes",
            "aliases",
            "set",
            "personal",
            archive_path,
        ],
    );
    success(
        root,
        &["vault", "profiles", "create", "server", "--password"],
    );
    success(root, &["vault", "profiles", "rotate", "default"]);
    let queries: &[&[&str]] = &[
        &["vault", "lockboxes", "aliases", "list", "--format", "json"],
        &["vault", "profiles", "list", "--format", "json"],
        &[
            "vault", "profiles", "history", "default", "--format", "json",
        ],
        &["vault", "profiles", "password", "server"],
    ];
    let before: Vec<_> = queries
        .iter()
        .map(|query| success(root, query).stdout)
        .collect();
    let (old_bytes, history) = rewrite_as_container_two(root);
    let refused = run(root, &["vault", "lockboxes", "aliases", "list"]);
    assert!(!refused.status.success());
    assert!(String::from_utf8_lossy(&refused.stderr).contains("migrate vault"));
    let report = success(root, &["doctor"]);
    let report = String::from_utf8_lossy(&report.stdout);
    assert!(report.contains("container format version: 2"), "{report}");
    assert!(
        report.contains("structure version: not read (unsupported container)"),
        "{report}"
    );
    assert!(report.contains("upgrade required"), "{report}");
    let selected = success(root, &["vault", "lockboxes", "doctor", archive_path]);
    let selected = String::from_utf8_lossy(&selected.stdout);
    assert!(
        selected.contains("Local vault\n  container format version: 2"),
        "{selected}"
    );
    assert!(
        selected.contains("structure version: not read (unsupported container)"),
        "{selected}"
    );
    assert!(selected.contains("upgrade required"), "{selected}");
    assert!(
        !selected.contains("key-directory backup: error"),
        "{selected}"
    );
    assert_eq!(
        std::fs::read(root.join("vault/local-vault.lbox")).unwrap(),
        old_bytes
    );

    // The CLI cannot create a backup from an earlier container upgrade.
    let previous = root.join("vault.v3-v3.pre-migration");
    std::fs::create_dir(&previous).unwrap();
    let previous_container = previous.join("local-vault.lbox");
    std::fs::write(&previous_container, b"earlier backup").unwrap();
    let exporter = historical_exporter();
    let migrate = [
        "doctor",
        "migrate",
        "vault",
        "--replace",
        "--exporter",
        exporter.to_str().unwrap(),
    ];
    let destination = root.join(format!(
        "vault.v3.container-v2-v{}.pre-migration",
        revault_lockbox_api::LOCKBOX_FORMAT_VERSION
    ));
    // Even an empty directory must survive a collision at the fallback path.
    std::fs::create_dir(&destination).unwrap();
    let blocked = run(root, &migrate);
    assert!(!blocked.status.success());
    assert!(String::from_utf8_lossy(&blocked.stderr).contains("migration backup already exists"));
    assert_eq!(
        std::fs::read(root.join("vault/local-vault.lbox")).unwrap(),
        old_bytes
    );
    std::fs::remove_dir(&destination).unwrap();
    let resumed = success(root, &migrate);
    assert!(String::from_utf8_lossy(&resumed.stdout).contains(&*destination.to_string_lossy()));
    assert_eq!(
        std::fs::read(&previous_container).unwrap(),
        b"earlier backup"
    );
    let backup = destination.join("local-vault.lbox");
    assert_eq!(std::fs::read(&backup).unwrap(), old_bytes);
    let migrated = std::fs::read(root.join("vault/local-vault.lbox")).unwrap();
    assert_eq!(
        revault_lockbox_api::probe_lockbox_format_version(&migrated).unwrap(),
        revault_lockbox_api::LOCKBOX_FORMAT_VERSION
    );
    for index in [0, 3] {
        assert_eq!(
            success(root, queries[index]).stdout,
            before[index],
            "{:?}",
            queries[index]
        );
    }
    let password = revault_lockbox_api::SecretString::try_from_slice(PASSWORD.as_bytes()).unwrap();
    let vault = VaultDirectory::open_or_create(root.join("vault"), &password).unwrap();
    assert_eq!(vault.list_private_keys().unwrap(), vec!["default"]);
    assert_eq!(vault.list_password_profiles().unwrap(), vec!["server"]);
    let actual = vault.list_profile_generations("default").unwrap();
    assert_eq!(actual.active_generation, history.active_generation);
    assert_eq!(actual.generations.len(), history.generations.len());
    for (new, old) in actual.generations.iter().zip(&history.generations) {
        assert_eq!(new.index, old.index);
        assert_eq!(format!("{:?}", new.status), format!("{:?}", old.status));
        assert_eq!(new.created_at_unix_ms, old.created_at_unix_ms);
        assert_eq!(new.retired_at_unix_ms, old.retired_at_unix_ms);
        assert_ne!(new.contact_fingerprint, old.contact_fingerprint);
        vault
            .load_private_key_generation("default", new.index)
            .unwrap();
        vault
            .load_owner_signing_key_generation("default", new.index)
            .unwrap();
    }
    vault.verify_migration_profile_rotation().unwrap();
    drop(vault);
    let migrated_queries: Vec<_> = queries
        .iter()
        .map(|query| success(root, query).stdout)
        .collect();
    // Separate public invocations verify alias resolution and a usable retained
    // signing/profile history, including after another persistent mutation.
    assert_eq!(
        success(root, &["a@personal", "cat", "/payload"]).stdout,
        b"preserved alias target bytes\0\xff"
    );
    success(
        root,
        &[
            "vault",
            "lockboxes",
            "aliases",
            "set",
            "second",
            archive_path,
        ],
    );
    let aliases = success(root, &["vault", "lockboxes", "aliases", "list"]);
    assert!(String::from_utf8_lossy(&aliases.stdout).contains("second"));
    success(root, &["vault", "lockboxes", "aliases", "remove", "second"]);
    assert_eq!(success(root, queries[0]).stdout, before[0]);
    let current_bytes = std::fs::read(root.join("vault/local-vault.lbox")).unwrap();
    let repeated = success(root, &["doctor", "migrate", "vault", "--replace"]);
    assert!(String::from_utf8_lossy(&repeated.stdout).contains("No migration needed"));
    assert_eq!(
        std::fs::read(root.join("vault/local-vault.lbox")).unwrap(),
        current_bytes
    );
    assert_eq!(std::fs::read(&backup).unwrap(), old_bytes);
    assert_eq!(success(root, queries[3]).stdout, before[3]);

    let copy_root = root.join("copy");
    let copy_vault = copy_root.join("vault");
    success(
        root,
        &[
            "doctor",
            "migrate",
            "vault",
            "--output",
            copy_vault.to_str().unwrap(),
        ],
    );
    for (query, expected) in queries.iter().zip(&migrated_queries) {
        assert_eq!(
            &success(&copy_root, query).stdout,
            expected,
            "copied {query:?}"
        );
    }
    assert_eq!(
        std::fs::read(root.join("vault/local-vault.lbox")).unwrap(),
        current_bytes
    );
    assert_eq!(std::fs::read(&backup).unwrap(), old_bytes);
}

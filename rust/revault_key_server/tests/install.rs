#![cfg(target_os = "linux")]

use std::process::Command;

#[test]
fn missing_machine_vault_fails_without_creating_state() {
    let dir = tempfile::tempdir().unwrap();
    let result = Command::new(env!("CARGO_BIN_EXE_revault_key_server"))
        .args(["run", "--config", "service.lbox", "--profile", "service"])
        .env("LOCKBOX_VAULT_DIR", dir.path())
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(!result.status.success());
    assert!(String::from_utf8_lossy(&result.stderr).contains("machine credential"));
    assert!(!dir.path().join("local-vault.lbox").exists());
}

#[test]
fn signed_machine_variables_migrate_and_survive_access_rotation() {
    use revault_lockbox_api::{
        ContactKeyPair, Lockbox, LockboxProtection, OwnerSigningKeyPair, SecretString, VariableName,
    };
    use revault_vault_api::VaultDirectory;
    use std::fs;
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    // No public CLI can provision a synthetic systemd credential without TPM hardware.
    // Exercise the real service credential reader with a disposable directory and Vault.
    let provision = |name: &str| {
        let home = root.join(name);
        let pass = SecretString::try_from_slice(&[17; 32]).unwrap();
        let vault = VaultDirectory::create_file(home.join("local-vault.lbox"), &pass).unwrap();
        let key = ContactKeyPair::generate().unwrap();
        vault.store_private_key("worker", &key).unwrap();
        let mut envelope = b"RVS1".to_vec();
        envelope.extend([0; 16]);
        envelope.extend(b"YWJj");
        fs::write(home.join("local-vault.machine"), envelope).unwrap();
        fs::write(
            home.join("revault-00000000000000000000000000000000"),
            [17; 32],
        )
        .unwrap();
        key.public_key()
    };
    let first = provision("old");
    let second = provision("new");
    let owner = ContactKeyPair::generate().unwrap();
    let signer = OwnerSigningKeyPair::generate().unwrap();
    let path = root.join("service.lbox");
    let mut archive = Lockbox::create_file(
        &path,
        LockboxProtection::ContactPublicKey {
            name: None,
            contact: owner.public_key(),
        },
        &signer,
    )
    .unwrap();
    let encrypted = root.join("encrypted");
    let plain = root.join("plain");
    fs::write(
        root.join("legacy.toml"),
        format!("state_dir = {plain:?}\nindex_cache_entries = 1\n"),
    )
    .unwrap();
    for (name, value) in [
        ("STATE_DIR", encrypted.to_str().unwrap()),
        ("INDEX_CACHE_ENTRIES", "1"),
        ("TOPOLOGY_SERVER_0", "0=https://example.org/v1/publish"),
        ("ROUTE_0", "0=0"),
    ] {
        archive
            .set_variable(&VariableName::new(name).unwrap(), value)
            .unwrap();
    }
    archive.commit().unwrap();
    archive.add_contact(&first).unwrap();
    archive.commit().unwrap();
    let fingerprint = archive.owner_inspection().unwrap().fingerprint.unwrap();
    let invoke = |vault: &str, args: &[&str], success: bool| {
        let out = Command::new(env!("CARGO_BIN_EXE_revault_key_server"))
            .current_dir(root)
            .env("LOCKBOX_VAULT_DIR", root.join(vault))
            .env("CREDENTIALS_DIRECTORY", root.join(vault))
            .args(args)
            .output()
            .unwrap();
        let result = format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(!result.contains(&"a7".repeat(32)));
        assert_eq!(out.status.success(), success, "{result}");
        result
    };
    let bench = [
        "bench-store",
        "--dev",
        "--requests",
        "12",
        "--config",
        "service.lbox",
        "--profile",
        "worker",
        "--owner",
        &fingerprint,
    ];
    let migrate = [
        "encrypt-state",
        "--config",
        "service.lbox",
        "--profile",
        "worker",
        "--owner",
        &fingerprint,
        "--from",
        plain.to_str().unwrap(),
    ];
    drop(archive);
    assert!(invoke(
        "old",
        &[
            "bench-store",
            "--dev",
            "--requests",
            "12",
            "--config",
            "legacy.toml"
        ],
        true
    )
    .contains("live=12"));
    assert!(invoke("old", &migrate, false).contains("DATABASE_KEY"));
    let open = || {
        Lockbox::open_for_write(
            &path,
            revault_lockbox_api::LockboxOpen::ContactKeyPair(
                ContactKeyPair::from_private_key_record(owner.private_key_record().unwrap())
                    .unwrap(),
            ),
            &signer,
        )
        .unwrap()
    };
    let mut archive = open();
    let variable = VariableName::new("DATABASE_KEY").unwrap();
    archive
        .set_secret_variable(
            &variable,
            &SecretString::try_from_slice("a7".repeat(32).as_bytes()).unwrap(),
        )
        .unwrap();
    archive.commit().unwrap();
    drop(archive);
    let mut bad = migrate;
    bad[6] = "untrusted";
    assert!(invoke("old", &bad, false).contains("signer"));
    invoke("old", &migrate, true);
    invoke("old", &migrate, false);
    assert!(invoke("old", &bench, true).contains("live=24"));
    invoke("new", &bench, false);
    let mut archive = open();
    archive
        .replace_content_key_with_access(
            &[
                ("owner".into(), owner.public_key()),
                ("replacement".into(), second),
            ],
            &[],
        )
        .unwrap();
    drop(archive);
    invoke("old", &bench, false);
    assert!(invoke("new", &bench, true).contains("live=36"));
}

#[test]
fn missing_sudo_stops_install_before_any_system_changes() {
    // Never reach the system installer or invoke real sudo.
    if unsafe { libc::geteuid() } == 0 {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_revault_key_server"))
        .env("PATH", dir.path())
        .env("REVAULT_KEY_SERVER_LOG", dir.path().join("test.log"))
        .arg("install")
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("could not start sudo"));
}

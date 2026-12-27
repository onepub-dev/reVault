use revault_lockbox_api as current;
use revault_migrate_v5::{archive_reader as old, export_archive, vault_reader};

#[test]
fn format5_vault_migration_preserves_zero_ended_raw_records() {
    let root = tempfile::tempdir().unwrap();
    let source = root.path().join("source");
    let old_password = old::SecretString::try_from_slice(b"synthetic migration password").unwrap();
    let vault = vault_reader::VaultDirectory::open_or_create(&source, &old_password).unwrap();
    vault
        .store_private_key("default", &old::ContactKeyPair::generate().unwrap())
        .unwrap();
    // KnownLockbox encodes its millisecond timestamp as a big-endian u64.
    // Choosing an exact multiple of 256 guarantees a real persisted record
    // ending in zero, instead of depending on CI wall-clock timing.
    let known_path = root
        .path()
        .join("remembered.lbox")
        .to_string_lossy()
        .into_owned();
    vault
        .restore_known_lockbox(vault_reader::KnownLockbox {
            lockbox_id: old::LockboxId::from_bytes([42; 16]),
            path: known_path.clone(),
            last_seen_unix_ms: 256,
        })
        .unwrap();
    drop(vault);

    let source_path = source.join("local-vault.lbox");
    let mut previous = old::Lockbox::open_with_signer(
        &source_path,
        old::LockboxOpen::Password(&old_password),
        vault_reader::VaultDirectory::migration_container_signing_key,
    )
    .unwrap();
    assert_eq!(previous.format_version(), 5);
    // This models an ordinary raw binary Vault record whose final byte happens
    // to be zero. The current importer uses a seekable file writer that stores
    // such zero bytes as an implicit hole, even though the exporter does not.
    let fixtures: [(&str, &[u8]); 3] = [
        ("/vault/a-synthetic-trailing", b"binary payload\0"),
        ("/vault/b-synthetic-leading", b"\0binary payload"),
        ("/vault/c-synthetic-zero", b"\0\0\0"),
    ];
    for (name, bytes) in fixtures {
        previous
            .add_file(&old::LockboxPath::new(name).unwrap(), bytes, false)
            .unwrap();
    }
    previous.commit().unwrap();
    let original = std::fs::read(&source_path).unwrap();
    let export = root.path().join("old.migration");
    export_archive::export_archive(&previous, &export, b"artifact password", [7; 16]).unwrap();
    drop(previous);

    let output = root.path().join("output");
    let password = current::SecretString::try_from_slice(b"synthetic migration password").unwrap();
    revault_migration::import_rekeyed_vault(&export, b"artifact password", &output, &password)
        .unwrap();
    let migrated = current::Lockbox::open(
        &output.join("local-vault.lbox"),
        current::LockboxOpen::Password(&password),
    )
    .unwrap();
    assert_eq!(migrated.format_version(), current::LOCKBOX_FORMAT_VERSION);
    migrated.inspector().verify_storage().unwrap();
    for (name, bytes) in fixtures {
        assert_eq!(
            migrated
                .get_file(&current::LockboxPath::new(name).unwrap())
                .unwrap(),
            bytes
        );
    }
    drop(migrated);
    let migrated_vault =
        revault_vault_api::VaultDirectory::open_or_create(&output, &password).unwrap();
    let known = migrated_vault.list_known_lockboxes().unwrap();
    assert_eq!(known.len(), 1);
    assert_eq!(known[0].path, known_path);
    assert_eq!(known[0].last_seen_unix_ms, 256);
    assert_eq!(*known[0].lockbox_id.as_bytes(), [42; 16]);
    drop(migrated_vault);

    // The raw historical source remains unchanged and independently readable.
    assert_eq!(std::fs::read(&source_path).unwrap(), original);
    let reopened =
        old::Lockbox::open(&source_path, old::LockboxOpen::Password(&old_password)).unwrap();
    for (name, bytes) in fixtures {
        assert_eq!(
            reopened
                .get_file(&old::LockboxPath::new(name).unwrap())
                .unwrap(),
            bytes
        );
    }
}

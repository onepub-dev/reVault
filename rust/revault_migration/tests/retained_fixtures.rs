//! Permanent native fixtures: release tests read these bytes, never regenerate them.
use revault_lockbox_api::{
    Lockbox, LockboxOpen, LockboxPath, OwnerSigningKeyPair, SecretString, LOCKBOX_FORMAT_VERSION,
};
use revault_migration::*;
use revault_vault_api::{VaultDirectory, CURRENT_VAULT_STRUCTURE_VERSION};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
};

const PASSWORD: &[u8] = b"PUBLIC fixture password - never use outside tests";
const ARTIFACT_PASSWORD: &[u8] = b"PUBLIC migration artifact password";

#[derive(Serialize, Deserialize)]
struct Manifest {
    kind: String,
    native_version: u32,
    container_version: u16,
    writer: String,
    migrated_archive_mode: Option<u16>,
    sha256: String,
    password: String,
    coverage: Vec<String>,
}

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/retained")
}
fn password() -> SecretString {
    SecretString::try_from_slice(PASSWORD).unwrap()
}
fn digest(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

// Compare logical records, independent of stream order and encryption randomness.
// Native version/mode and Start/End framing are verified separately. Raw file
// frames retain their file id and offset in the digest, checking every file byte.
// Synthetic private credentials are represented by hashes in reviewable snapshots.
fn snapshot(path: &Path) -> Vec<Value> {
    let mut reader = ArtifactReader::new(fs::File::open(path).unwrap(), ARTIFACT_PASSWORD).unwrap();
    let mut records = Vec::new();
    while let Some((kind, bytes)) = reader.next_frame().unwrap() {
        if kind == RAW_FRAME_TYPE {
            records.push(json!({"file_chunk_sha256": digest(&bytes), "length": bytes.len()}));
            continue;
        }
        assert_eq!(kind, JSON_FRAME_TYPE);
        let mut value: Value = serde_json::from_slice(&bytes).unwrap();
        let record = &mut value["record"];
        if record["type"] == "end" {
            continue;
        }
        if record["type"] == "start" {
            let body = record["value"].as_object_mut().unwrap();
            body.remove("format_version");
            body.remove("structure_version");
            body.remove("format_mode");
        }
        hash_bytes(&mut value);
        records.push(value);
    }
    assert!(reader.is_complete());
    records.sort_by_cached_key(|value| value.to_string());
    records
}

fn hash_bytes(value: &mut Value) {
    match value {
        Value::Array(items)
            if !items.is_empty() && items.iter().all(|v| v.as_u64().is_some_and(|n| n <= 255)) =>
        {
            let bytes: Vec<u8> = items.iter().map(|v| v.as_u64().unwrap() as u8).collect();
            *value = json!({"sha256": digest(&bytes), "length": bytes.len()});
        }
        Value::Array(items) => items.iter_mut().for_each(hash_bytes),
        Value::Object(items) => items.values_mut().for_each(hash_bytes),
        _ => {}
    }
}

fn export_fixture(dir: &Path, manifest: &Manifest, output: &Path) {
    let bytes = fs::read(dir.join("native.bin")).unwrap();
    assert_eq!(
        digest(&bytes),
        manifest.sha256,
        "retained native bytes changed: {}",
        dir.display()
    );
    assert_eq!(
        revault_lockbox_api::probe_lockbox_format_version(&bytes).unwrap(),
        manifest.container_version
    );
    assert_eq!(manifest.password.as_bytes(), PASSWORD);
    match (manifest.kind.as_str(), manifest.native_version) {
        ("archive", 1) => {
            use revault_lockbox_api_export_v1 as old;
            let password = old::SecretString::try_from_slice(PASSWORD).unwrap();
            let archive =
                old::Lockbox::open_bytes(bytes, old::LockboxOpen::Password(&password)).unwrap();
            revault_migrate_archive_v1::export_archive_v1(
                &archive,
                output,
                ARTIFACT_PASSWORD,
                [1; 16],
            )
            .unwrap();
        }
        ("archive", 2 | 3) => {
            let password = archive_v3::SecretString::try_from_slice(PASSWORD).unwrap();
            let archive = archive_v3::Lockbox::open_bytes(
                bytes,
                archive_v3::LockboxOpen::Password(&password),
            )
            .unwrap();
            assert_eq!(u32::from(archive.format_version()), manifest.native_version);
            revault_migrate_archive_v3::export_archive(
                &archive,
                output,
                ARTIFACT_PASSWORD,
                [1; 16],
            )
            .unwrap();
        }
        ("archive", 4) => {
            use revault_migrate_v4::archive_reader as old;
            let password = old::SecretString::try_from_slice(PASSWORD).unwrap();
            let archive =
                old::Lockbox::open_bytes(bytes, old::LockboxOpen::Password(&password)).unwrap();
            revault_migrate_v4::export_archive::export_archive(
                &archive,
                output,
                ARTIFACT_PASSWORD,
                [1; 16],
            )
            .unwrap();
        }
        ("archive", 5) => {
            use revault_migrate_v5::archive_reader as old;
            let password = old::SecretString::try_from_slice(PASSWORD).unwrap();
            let archive =
                old::Lockbox::open_bytes(bytes, old::LockboxOpen::Password(&password)).unwrap();
            revault_migrate_v5::export_archive::export_archive(
                &archive,
                output,
                ARTIFACT_PASSWORD,
                [1; 16],
            )
            .unwrap();
        }
        ("archive", version) if version == u32::from(LOCKBOX_FORMAT_VERSION) => {
            let archive = Lockbox::open_bytes(bytes, LockboxOpen::Password(&password())).unwrap();
            assert_eq!(u32::from(archive.format_version()), manifest.native_version);
            export_archive(&archive, output, ARTIFACT_PASSWORD, [1; 16]).unwrap();
        }
        ("vault", version) => {
            let temp = tempfile::tempdir().unwrap();
            let source = temp.path().join("vault");
            fs::create_dir(&source).unwrap();
            fs::write(source.join("local-vault.lbox"), &bytes).unwrap();
            match version {
                _ if manifest.container_version == 1 => {
                    revault_migrate_vault_v1::export_vault_v1(
                        &source,
                        PASSWORD,
                        output,
                        ARTIFACT_PASSWORD,
                        [1; 16],
                    )
                    .unwrap();
                }
                2 => {
                    let password =
                        revault_vault_api_v2::SecretString::try_from_slice(PASSWORD).unwrap();
                    let vault =
                        revault_vault_api_v2::VaultDirectory::open_or_create(&source, &password)
                            .unwrap();
                    assert_eq!(vault.structure_version().unwrap(), 2);
                    revault_migrate_vault_v2::export_vault_v2(
                        &vault,
                        output,
                        ARTIFACT_PASSWORD,
                        [1; 16],
                    )
                    .unwrap();
                }
                3 if manifest.container_version == 3 => {
                    let password = vault_v3::SecretString::try_from_slice(PASSWORD).unwrap();
                    let vault =
                        vault_v3::VaultDirectory::open_or_create(&source, &password).unwrap();
                    assert_eq!(vault.structure_version().unwrap(), version);
                    revault_migrate_archive_v3::export_vault(
                        &vault,
                        output,
                        ARTIFACT_PASSWORD,
                        [1; 16],
                    )
                    .unwrap();
                }
                3 if manifest.container_version == 4 => {
                    use revault_migrate_v4::vault_reader as old;
                    let password = old::SecretString::try_from_slice(PASSWORD).unwrap();
                    let vault = old::VaultDirectory::open_or_create(&source, &password).unwrap();
                    revault_migrate_v4::export_archive::export_vault(
                        &vault,
                        output,
                        ARTIFACT_PASSWORD,
                        [1; 16],
                    )
                    .unwrap();
                }
                3 if manifest.container_version == 5 => {
                    use revault_migrate_v5::vault_reader as old;
                    let password = old::SecretString::try_from_slice(PASSWORD).unwrap();
                    let vault = old::VaultDirectory::open_or_create(&source, &password).unwrap();
                    revault_migrate_v5::export_archive::export_vault(
                        &vault,
                        output,
                        ARTIFACT_PASSWORD,
                        [1; 16],
                    )
                    .unwrap();
                }
                _ if matches!(version, 3 | CURRENT_VAULT_STRUCTURE_VERSION)
                    && manifest.container_version == LOCKBOX_FORMAT_VERSION =>
                {
                    // A writable Vault cannot open an original-suite container.
                    // Rewrap only the temporary copy, following the CLI's raw
                    // container migration path before comparing logical records.
                    let mut current = source.clone();
                    if revault_lockbox_api::probe_suite_migration(&bytes).unwrap() {
                        let mut archive = Lockbox::open(
                            &current.join("local-vault.lbox"),
                            LockboxOpen::Password(&password()),
                        )
                        .unwrap();
                        archive.prepare_suite_migration(&[&password()]).unwrap();
                        let artifact = temp.path().join("container.migration");
                        export_archive(&archive, &artifact, ARTIFACT_PASSWORD, [1; 16]).unwrap();
                        let signer =
                            vault_container_signing_key_from_artifact(&artifact, ARTIFACT_PASSWORD)
                                .unwrap();
                        current = temp.path().join("current");
                        fs::create_dir(&current).unwrap();
                        import_archive(
                            &artifact,
                            ARTIFACT_PASSWORD,
                            &current.join("local-vault.lbox"),
                            &signer,
                        )
                        .unwrap();
                        verify_imported_archive(
                            &artifact,
                            ARTIFACT_PASSWORD,
                            &current.join("local-vault.lbox"),
                        )
                        .unwrap();
                    }
                    #[cfg(unix)]
                    {
                        use std::os::unix::fs::PermissionsExt;
                        fs::set_permissions(&current, fs::Permissions::from_mode(0o700)).unwrap();
                    }
                    let vault = if version == 3 {
                        VaultDirectory::open_staged_v3(&current, &password()).unwrap()
                    } else {
                        let vault = VaultDirectory::open_or_create(&current, &password()).unwrap();
                        assert_eq!(vault.device_directory().unwrap().entries().count(), 0);
                        vault
                    };
                    assert_eq!(vault.structure_version().unwrap(), version);
                    export_vault(&vault, output, ARTIFACT_PASSWORD, [1; 16]).unwrap();
                }
                _ => panic!("unregistered vault structure/container combination"),
            }
            assert_eq!(
                fs::read(source.join("local-vault.lbox")).unwrap(),
                bytes,
                "export modified source"
            );
        }
        _ => panic!("unregistered fixture kind"),
    }
}

// The optional archive owner fingerprint was absent in historical exporters.
// Only its explicit null representation is equivalent to omission. A real
// fingerprint remains part of the comparison, including for signed archives.
fn canonical_snapshot_record(value: &Value) -> Value {
    let mut value = value.clone();
    if value["artifact"] == "archive" && value["record"]["type"] == "start" {
        if let Some(body) = value["record"]["value"].as_object_mut() {
            if body.get("owner_fingerprint") == Some(&Value::Null) {
                body.remove("owner_fingerprint");
            }
        }
    }
    value
}

#[test]
fn historical_optional_owner_normalization_preserves_real_fingerprints() {
    let absent =
        json!({"artifact":"archive","record":{"type":"start","value":{"description":null}}});
    let mut explicit_null = absent.clone();
    explicit_null["record"]["value"]["owner_fingerprint"] = Value::Null;
    assert_eq!(
        canonical_snapshot_record(&absent),
        canonical_snapshot_record(&explicit_null)
    );
    let mut signed = absent.clone();
    signed["record"]["value"]["owner_fingerprint"] = json!("owner-a");
    let mut different = signed.clone();
    different["record"]["value"]["owner_fingerprint"] = json!("owner-b");
    assert_ne!(
        canonical_snapshot_record(&signed),
        canonical_snapshot_record(&absent)
    );
    assert_ne!(
        canonical_snapshot_record(&signed),
        canonical_snapshot_record(&different)
    );
    assert_eq!(canonical_snapshot_record(&signed), signed);
    let mut missing_description = absent.clone();
    missing_description["record"]["value"]
        .as_object_mut()
        .unwrap()
        .remove("description");
    assert_ne!(
        canonical_snapshot_record(&absent),
        canonical_snapshot_record(&missing_description)
    );
    let other =
        json!({"artifact":"vault","record":{"type":"start","value":{"owner_fingerprint":null}}});
    assert_eq!(canonical_snapshot_record(&other), other);
}

fn assert_snapshot(path: &Path, expected: &[Value], fixture: &Path) {
    let actual = snapshot(path);
    assert_eq!(
        actual.len(),
        expected.len(),
        "record count: {}",
        fixture.display()
    );
    for (index, (actual, expected)) in actual.iter().zip(expected).enumerate() {
        assert_eq!(
            canonical_snapshot_record(actual),
            canonical_snapshot_record(expected),
            "record {index}: {}",
            fixture.display()
        );
    }
}

fn archive_key_directory(path: &Path) -> Vec<u8> {
    let mut reader = ArtifactReader::new(fs::File::open(path).unwrap(), ARTIFACT_PASSWORD).unwrap();
    let Some(MigrationRecord::Archive(ArchiveRecord::Start { key_directory, .. })) =
        reader.next_json::<MigrationRecord>().unwrap()
    else {
        panic!("missing archive start");
    };
    key_directory.as_slice().to_vec()
}

fn assert_imported_archive_snapshot(
    source: &Path,
    imported: &Path,
    assigned_owner: &str,
    expected: &[Value],
    fixture: &Path,
) {
    let mut source_keys = archive_key_directory(source);
    let mut imported_keys = archive_key_directory(imported);
    // Import publishes a new key-directory generation. Only the generation word
    // may differ; compare all UUID, slot, wrapping and reserved bytes exactly.
    // This is a migration-library assertion of the exported backup representation,
    // not manipulation of the native fixture or CLI test state.
    for bytes in [&mut source_keys, &mut imported_keys] {
        assert!(bytes.len() >= 64);
        assert_eq!(&bytes[..8], b"LBX1KEY\0");
        assert_eq!(u16::from_le_bytes(bytes[8..10].try_into().unwrap()), 2);
        assert_eq!(u32::from_le_bytes(bytes[12..16].try_into().unwrap()), 64);
        bytes[24..32].fill(0);
    }
    assert_eq!(
        source_keys,
        imported_keys,
        "access slots changed: {}",
        fixture.display()
    );
    let mut expected = expected.to_vec();
    for record in &mut expected {
        if record["record"]["type"] == "start" {
            let owner = &mut record["record"]["value"]["owner_fingerprint"];
            if owner.is_null() {
                *owner = json!(assigned_owner);
            } else {
                assert_eq!(
                    owner.as_str(),
                    Some(assigned_owner),
                    "established owner must be preserved"
                );
            }
        }
    }
    let mut actual = snapshot(imported);
    assert_eq!(
        archive_owner_fingerprint(imported, ARTIFACT_PASSWORD)
            .unwrap()
            .as_deref(),
        Some(assigned_owner)
    );
    let original_start = expected
        .iter()
        .find(|r| r["record"]["type"] == "start")
        .unwrap();
    for record in &mut actual {
        if record["record"]["type"] == "start" {
            record["record"]["value"]["key_directory"] =
                original_start["record"]["value"]["key_directory"].clone();
        }
    }
    assert_eq!(actual.len(), expected.len());
    for (index, (actual, expected)) in actual.iter().zip(&expected).enumerate() {
        assert_eq!(
            canonical_snapshot_record(actual),
            canonical_snapshot_record(expected),
            "imported record {index}: {}",
            fixture.display()
        );
    }
}

fn require_content_inventory(manifest: &Manifest, records: &[Value]) {
    let kinds: std::collections::BTreeSet<_> = records
        .iter()
        .filter_map(|r| r["record"]["type"].as_str())
        .collect();
    let required: &[&str] = if manifest.kind == "archive" {
        &[
            "start",
            "directory",
            "file_start",
            "file_end",
            "symlink",
            "variable",
            "form_definition",
            "form_record",
        ]
    } else {
        &[
            "start",
            "profile",
            "contact",
            "form_definition",
            "known_lockbox",
            "access_label",
            "lockbox_password",
            "key_directory",
        ]
    };
    for kind in required {
        assert!(kinds.contains(kind), "fixture lacks {kind}");
    }
    assert!(!manifest.coverage.is_empty());
    if manifest.kind == "archive" && manifest.native_version >= 5 {
        for kind in [
            "variable_with_description",
            "form_definition_with_descriptions",
            "form_record_with_description",
        ] {
            assert!(kinds.contains(kind), "format-5 fixture lacks {kind}");
        }
    }
    if manifest.kind == "archive" {
        let field_kinds: std::collections::BTreeSet<_> = records
            .iter()
            .filter(|r| r["record"]["type"] == "form_definition")
            .flat_map(|r| r["record"]["value"]["fields"].as_array().unwrap())
            .map(|f| f["kind"].as_str().unwrap())
            .collect();
        for kind in [
            "text", "secret", "url", "email", "date", "month", "notes", "number",
        ] {
            assert!(
                field_kinds.contains(kind),
                "fixture lacks form field kind {kind}"
            );
        }
        for name in [
            "/.revault/mirrors/remove",
            "/.revault/mirrors/retain",
            "/env/NORMAL",
            "/env/SECRET",
            "/env/EMPTY",
        ] {
            assert!(
                records
                    .iter()
                    .any(|r| r["record"]["type"] == "variable"
                        && r["record"]["value"]["name"] == name),
                "fixture lacks variable {name}"
            );
        }
        assert!(records.iter().any(|r| r.get("file_chunk_sha256").is_some()));
    } else {
        assert_eq!(
            kinds.contains("password_profile"),
            manifest.native_version >= 3
        );
        assert!(records.iter().any(|r| r["record"]["type"] == "profile"
            && r["record"]["value"]["generations"]
                .as_array()
                .unwrap()
                .len()
                >= 2));
    }
}

#[test]
fn historical_fixtures_export_with_frozen_readers() {
    // Keep routing independently testable when a later schema/ownership check
    // blocks the full release matrix. This does not replace that stricter test.
    let mut count = 0;
    for entry in fs::read_dir(root()).unwrap() {
        let dir = entry.unwrap().path();
        if !dir.is_dir() {
            continue;
        }
        let manifest: Manifest =
            serde_json::from_slice(&fs::read(dir.join("manifest.json")).unwrap()).unwrap();
        if manifest.container_version >= LOCKBOX_FORMAT_VERSION {
            continue;
        }
        let temp = tempfile::tempdir().unwrap();
        let artifact = temp.path().join("export.migration");
        export_fixture(&dir, &manifest, &artifact);
        let reader =
            ArtifactReader::new(fs::File::open(&artifact).unwrap(), ARTIFACT_PASSWORD).unwrap();
        assert_eq!(
            reader.header().source_native_version,
            manifest.native_version
        );
        drop(reader);
        require_content_inventory(&manifest, &snapshot(&artifact));
        count += 1;
    }
    assert_eq!(
        count, 11,
        "update the explicit historical fixture inventory"
    );
}

#[test]
fn retained_versions_cover_migration_or_established_owner_refusal() {
    let mut unavailable_owners = std::collections::BTreeSet::new();
    let mut covered = std::collections::BTreeSet::new();
    for entry in fs::read_dir(root()).unwrap() {
        let dir = entry.unwrap().path();
        if !dir.is_dir() {
            continue;
        }
        let manifest: Manifest =
            serde_json::from_slice(&fs::read(dir.join("manifest.json")).unwrap()).unwrap();
        assert!(
            covered.insert((
                manifest.kind.clone(),
                manifest.native_version,
                manifest.container_version
            )),
            "duplicate version"
        );
        let mut expected: Vec<Value> =
            serde_json::from_slice(&fs::read(dir.join("expected.json")).unwrap()).unwrap();
        // Historical snapshots predate the owner field. Authenticate the native
        // archive independently before supplementing only that omitted field.
        if manifest.kind == "archive" && matches!(manifest.native_version, 2 | 3) {
            let bytes = fs::read(dir.join("native.bin")).unwrap();
            assert_eq!(digest(&bytes), manifest.sha256);
            let credential = archive_v3::SecretString::try_from_slice(PASSWORD).unwrap();
            let archive = archive_v3::Lockbox::open_bytes(
                bytes,
                archive_v3::LockboxOpen::Password(&credential),
            )
            .unwrap();
            let owner = archive.owner_inspection().unwrap().fingerprint.unwrap();
            let starts: Vec<_> = expected
                .iter_mut()
                .filter(|record| {
                    record["artifact"] == "archive" && record["record"]["type"] == "start"
                })
                .collect();
            assert_eq!(starts.len(), 1);
            for start in starts {
                let body = start["record"]["value"].as_object_mut().unwrap();
                if let Some(previous) = body.get("owner_fingerprint") {
                    assert_eq!(previous, &json!(owner));
                } else {
                    body.insert("owner_fingerprint".into(), json!(owner));
                }
            }
        }
        assert!(!expected.is_empty());
        require_content_inventory(&manifest, &expected);
        let temp = tempfile::tempdir().unwrap();
        let artifact = temp.path().join("export.migration");
        export_fixture(&dir, &manifest, &artifact);
        let exported_reader =
            ArtifactReader::new(fs::File::open(&artifact).unwrap(), ARTIFACT_PASSWORD).unwrap();
        assert_eq!(
            exported_reader.header().source_native_version,
            manifest.native_version
        );
        drop(exported_reader);
        let upgraded = temp.path().join("upgraded.migration");
        let reexport = temp.path().join("reexport.migration");
        if manifest.kind == "archive" {
            upgrade_archive_artifact(&artifact, &upgraded, ARTIFACT_PASSWORD).unwrap();
            verify_archive_artifact(&upgraded, ARTIFACT_PASSWORD).unwrap();
            assert_snapshot(&upgraded, &expected, &dir);
            let destination = temp.path().join("current.lbox");
            let established = archive_owner_fingerprint(&upgraded, ARTIFACT_PASSWORD).unwrap();
            let retained = dir.join("PUBLIC-TEST-owner-private.bin");
            let legacy = manifest.container_version < LOCKBOX_FORMAT_VERSION;
            if legacy && !retained.exists() {
                // No owner private record was retained for these immutable fixtures.
                let before = fs::read(&upgraded).unwrap();
                let wrong = OwnerSigningKeyPair::generate().unwrap();
                assert!(
                    matches!(import_archive(&upgraded, ARTIFACT_PASSWORD, &destination, &wrong),
                    Err(MigrationError::InvalidHeader(message)) if message.contains("must be rekeyed"))
                );
                assert!(!destination.exists());
                assert_eq!(fs::read(&upgraded).unwrap(), before);
                assert!(unavailable_owners.insert(manifest.native_version));
                continue;
            }
            let record = fs::read(retained).unwrap();
            assert_eq!(
                digest(&record),
                fs::read_to_string(dir.join("PUBLIC-TEST-owner-private.sha256"))
                    .unwrap()
                    .trim()
            );
            let (upgraded, signer) = if legacy {
                let old_owner = match manifest.container_version {
                    4 => {
                        use revault_migrate_v4::archive_reader as old;
                        old::OwnerSigningKeyPair::from_private_key_record(
                            old::SecretVec::try_from_slice(&record).unwrap(),
                        )
                        .unwrap()
                        .fingerprint()
                        .unwrap()
                    }
                    5 => {
                        use revault_migrate_v5::archive_reader as old;
                        old::OwnerSigningKeyPair::from_private_key_record(
                            old::SecretVec::try_from_slice(&record).unwrap(),
                        )
                        .unwrap()
                        .fingerprint()
                        .unwrap()
                    }
                    other => panic!("missing historical signer reader for {other}"),
                };
                assert_eq!(established.as_deref(), Some(old_owner.as_str()));
                let mut reader =
                    ArtifactReader::new(fs::File::open(&upgraded).unwrap(), ARTIFACT_PASSWORD)
                        .unwrap();
                let Some(MigrationRecord::Archive(ArchiveRecord::Start {
                    archive_id,
                    format_mode,
                    ..
                })) = reader.next_json().unwrap()
                else {
                    panic!("missing archive identity")
                };
                let signer = OwnerSigningKeyPair::generate().unwrap();
                let mut key = [0; 32];
                getrandom::fill(&mut key).unwrap();
                let mut template = Lockbox::create_with_lockbox_id(
                    key,
                    revault_lockbox_api::LockboxId::from_bytes(archive_id),
                );
                template.set_owner_signing_key(signer.try_clone().unwrap());
                template
                    .import_migration_format_mode(format_mode.unwrap_or(0))
                    .unwrap();
                template.add_password(&password()).unwrap();
                template.commit().unwrap();
                let rotated = temp.path().join("rotated.migration");
                rekey_archive_artifact(&upgraded, &rotated, ARTIFACT_PASSWORD, &template).unwrap();
                // Compare every logical record against the immutable source snapshot.
                let actual = snapshot(&rotated);
                let old_start = expected
                    .iter_mut()
                    .find(|r| r["record"]["type"] == "start")
                    .unwrap();
                let new_start = actual
                    .iter()
                    .find(|r| r["record"]["type"] == "start")
                    .unwrap();
                for key in ["content_key", "key_directory", "owner_fingerprint"] {
                    assert_ne!(
                        old_start["record"]["value"][key],
                        new_start["record"]["value"][key]
                    );
                    old_start["record"]["value"][key] = new_start["record"]["value"][key].clone();
                }
                assert_snapshot(&rotated, &expected, &dir);
                (rotated, signer)
            } else {
                let signer = OwnerSigningKeyPair::from_private_key_record(
                    revault_lockbox_api::SecretVec::try_from_slice(&record).unwrap(),
                )
                .unwrap();
                assert_eq!(established, Some(signer.fingerprint().unwrap()));
                let bytes = fs::read(dir.join("native.bin")).unwrap();
                if revault_lockbox_api::probe_suite_migration(&bytes).unwrap() {
                    // Verify the original snapshot above, then rewrap the grant
                    // before import, as doctor migrate does for the original suite.
                    let mut source =
                        Lockbox::open_bytes(bytes, LockboxOpen::Password(&password())).unwrap();
                    source.prepare_suite_migration(&[&password()]).unwrap();
                    let rebound = temp.path().join("rebound.migration");
                    export_archive(&source, &rebound, ARTIFACT_PASSWORD, [1; 16]).unwrap();
                    let actual = snapshot(&rebound);
                    let start = expected
                        .iter_mut()
                        .find(|r| r["record"]["type"] == "start")
                        .unwrap();
                    let new_start = actual
                        .iter()
                        .find(|r| r["record"]["type"] == "start")
                        .unwrap();
                    let directory = &mut start["record"]["value"]["key_directory"];
                    let replacement = &new_start["record"]["value"]["key_directory"];
                    assert_ne!(directory, replacement);
                    *directory = replacement.clone();
                    assert_snapshot(&rebound, &expected, &dir);
                    (rebound, signer)
                } else {
                    (upgraded, signer)
                }
            };
            import_archive(&upgraded, ARTIFACT_PASSWORD, &destination, &signer).unwrap();
            let archive = Lockbox::open(&destination, LockboxOpen::Password(&password())).unwrap();
            assert_eq!(archive.format_version(), LOCKBOX_FORMAT_VERSION);
            assert_eq!(
                Some(archive.export_migration_format_mode()),
                manifest.migrated_archive_mode,
                "encryption/signing/compression changed: {}",
                dir.display()
            );
            export_archive(&archive, &reexport, ARTIFACT_PASSWORD, [2; 16]).unwrap();
            assert_imported_archive_snapshot(
                &upgraded,
                &reexport,
                &signer.fingerprint().unwrap(),
                &expected,
                &dir,
            );
            assert_eq!(archive.list_mirror_projects().unwrap().len(), 2);
            assert_eq!(
                archive
                    .get_file(&LockboxPath::new("/binary.bin").unwrap())
                    .unwrap(),
                (0..5 * 1024 * 1024 + 137)
                    .map(|i| (i % 251) as u8)
                    .collect::<Vec<_>>()
            );
            drop(archive);
            let mut writable =
                Lockbox::open_with_signer(&destination, LockboxOpen::Password(&password()), |_| {
                    signer.try_clone()
                })
                .unwrap();
            let path = LockboxPath::new("/mirrors/remove/file.txt").unwrap();
            assert!(writable.add_file(&path, b"outside mirror", true).is_err());
            writable
                .with_mirror_project_mutation("remove", |archive, _| {
                    archive.add_file(&path, b"after migration", true)
                })
                .unwrap();
            writable.commit().unwrap();
            drop(writable);
            let reopened = Lockbox::open(&destination, LockboxOpen::Password(&password())).unwrap();
            assert_eq!(reopened.get_file(&path).unwrap(), b"after migration");
        } else {
            upgrade_vault_artifact(&artifact, &upgraded, ARTIFACT_PASSWORD).unwrap();
            verify_vault_artifact(&upgraded, ARTIFACT_PASSWORD).unwrap();
            assert_snapshot(&upgraded, &expected, &dir);
            let destination = temp.path().join("vault");
            let legacy = manifest.container_version < LOCKBOX_FORMAT_VERSION;
            if legacy {
                import_rekeyed_logical_vault(
                    &upgraded,
                    ARTIFACT_PASSWORD,
                    &destination,
                    &password(),
                )
                .unwrap();
            } else {
                import_vault(&upgraded, ARTIFACT_PASSWORD, &destination, &password()).unwrap();
            }
            let vault = VaultDirectory::open_or_create(&destination, &password()).unwrap();
            assert_eq!(
                vault.structure_version().unwrap(),
                CURRENT_VAULT_STRUCTURE_VERSION
            );
            export_vault(&vault, &reexport, ARTIFACT_PASSWORD, [2; 16]).unwrap();
            if legacy {
                let new = snapshot(&reexport);
                expected.retain(|r| {
                    !matches!(
                        r["record"]["type"].as_str(),
                        Some("contact" | "key_directory" | "access_label")
                    )
                });
                for profile in expected
                    .iter_mut()
                    .filter(|r| r["record"]["type"] == "profile")
                {
                    let original = &mut profile["record"]["value"];
                    let replacement = new
                        .iter()
                        .find(|r| {
                            r["record"]["type"] == "profile"
                                && r["record"]["value"]["name"] == original["name"]
                        })
                        .unwrap();
                    for (i, generation) in original["generations"]
                        .as_array_mut()
                        .unwrap()
                        .iter_mut()
                        .enumerate()
                    {
                        let renewed = &replacement["record"]["value"]["generations"][i];
                        for field in [
                            "contact_fingerprint",
                            "owner_signing_key",
                            "private_open_key",
                        ] {
                            assert_ne!(generation[field], renewed[field]);
                            generation[field] = renewed[field].clone();
                        }
                    }
                }
                expected.sort_by_cached_key(|r| r.to_string());
            }
            assert_snapshot(&reexport, &expected, &dir);
            vault.create_password_profile("post-migration").unwrap();
            let credential = vault.load_profile_password("post-migration").unwrap();
            drop(vault);
            let reopened = VaultDirectory::open_or_create(&destination, &password()).unwrap();
            assert_eq!(
                reopened.load_profile_password("post-migration").unwrap(),
                credential
            );
        }
        eprintln!(
            "verified retained {} v{}",
            manifest.kind, manifest.native_version
        );
    }
    assert_eq!(unavailable_owners, [1, 2, 3].into_iter().collect());
    // Positive known-owner v2/v3 migration is exercised separately by ordinary
    // ephemeral fixtures; these retained originals are not counted as imports.
    // Pin known historical combinations as well as the current versions.
    // Vault structure and archive container versions advance independently.
    for required in [
        ("vault", 1, 1),
        ("vault", 2, 1),
        ("vault", 2, 2),
        ("vault", 3, 3),
    ] {
        assert!(
            covered.contains(&(required.0.to_string(), required.1, required.2)),
            "missing historical fixture: {required:?}"
        );
    }
    for version in 1..=u32::from(LOCKBOX_FORMAT_VERSION) {
        assert!(
            covered.contains(&("archive".to_string(), version, version as u16)),
            "retain archive version {version} before releasing"
        );
    }
    for version in 1..=CURRENT_VAULT_STRUCTURE_VERSION {
        assert!(
            covered
                .iter()
                .any(|(kind, native, _)| kind == "vault" && *native == version),
            "retain vault structure {version} before releasing"
        );
    }
    assert!(
        covered.contains(&(
            "vault".to_string(),
            CURRENT_VAULT_STRUCTURE_VERSION,
            LOCKBOX_FORMAT_VERSION
        )),
        "retain the current vault/container combination before releasing"
    );
}

#[path = "retained/generate.rs"]
mod generate;

mod common;

use common::{
    add_file, add_file_from_path, add_file_from_reader, add_file_with_permissions, add_symlink, p,
    password, public_api_unique_dir as unique_dir, signing_key, variable,
};
use revault_lockbox_api::{
    ContactKeyPair, ContactPublicKey, ContactWrappedKey, ExtractPolicy, ListOptions, Lockbox,
    LockboxId, LockboxKeySlotAlgorithm, LockboxKeySlotProtection, LockboxOpen, LockboxProtection,
    MirrorMissingFilePolicy, MirrorProject, RecoveryReportOptions, RecoveryScanner, SecretString,
    SecretVec, VariableValueRef, WorkloadProfile,
};
use std::io::Cursor;

const KEY: &[u8] = b"public api suite key";

#[cfg(unix)]
#[test]
fn host_file_import_rejects_a_symlink_in_place_of_the_checked_file() {
    use std::fs;
    use std::os::unix::fs::symlink;
    let root = unique_dir("nofollow-import");
    fs::create_dir_all(&root).unwrap();
    let source = root.join("selected.bin");
    let outside = root.join("outside.bin");
    fs::write(&source, b"initial selected content").unwrap();
    fs::write(&outside, b"synthetic private content outside selection").unwrap();
    assert!(fs::symlink_metadata(&source).unwrap().is_file());
    // Deterministically model the swap after a caller's metadata check. The
    // public import API must refuse the new symlink at the actual open.
    fs::remove_file(&source).unwrap();
    symlink(&outside, &source).unwrap();
    let path = root.join("archive.lbox");
    let mut archive = Lockbox::create_file(
        &path,
        LockboxProtection::ContentKey(SecretVec::try_from_slice(KEY).unwrap()),
        &signing_key(),
    )
    .unwrap();
    assert!(archive
        .add_file_from_path(&source, &p("/selected.bin"), false)
        .is_err());
    assert!(archive.stat(&p("/selected.bin")).is_none());
    archive.commit().unwrap();
    drop(archive);
    let reopened = Lockbox::open(
        &path,
        LockboxOpen::ContentKey(SecretVec::try_from_slice(KEY).unwrap()),
    )
    .unwrap();
    assert!(reopened.stat(&p("/selected.bin")).is_none());
    assert_eq!(
        fs::read(&outside).unwrap(),
        b"synthetic private content outside selection"
    );
    drop(reopened);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn public_api_files_listing_variables_symlink_and_rename_flow() {
    let root = unique_dir("files");
    let lockbox_path = root.join("files.lbox");
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();

    let mut lb = Lockbox::create_file(
        &lockbox_path,
        LockboxProtection::ContentKey(SecretVec::try_from_slice(KEY).unwrap()),
        &signing_key(),
    )
    .unwrap();
    add_file_with_permissions(
        &mut lb,
        &p("/app/config.json"),
        br#"{"mode":"test"}"#,
        0o640,
        false,
    )
    .unwrap();
    add_file_from_reader(
        &mut lb,
        &p("/app/logs/today.txt"),
        Cursor::new(b"hello from a reader"),
        false,
    )
    .unwrap();
    add_symlink(
        &mut lb,
        &p("/app/latest.log"),
        &p("/app/logs/today.txt"),
        false,
    )
    .unwrap();
    lb.set_variable(&variable("DATABASE_URL"), "postgres://localhost/app")
        .unwrap();
    lb.set_variable(&variable("API_TOKEN"), "secret-token")
        .unwrap();
    lb.create_dir(&p("/srv"), false).unwrap();
    lb.rename(&p("/app"), &p("/srv/app")).unwrap();
    lb.commit().unwrap();

    drop(lb);
    let reopened = Lockbox::open(
        &lockbox_path,
        LockboxOpen::ContentKey(SecretVec::try_from_slice(KEY).unwrap()),
    )
    .unwrap();
    assert_eq!(
        reopened.get_file(&p("/srv/app/config.json")).unwrap(),
        br#"{"mode":"test"}"#
    );
    assert_eq!(
        reopened
            .read_file_range(&p("/srv/app/logs/today.txt"), 6, 4)
            .unwrap(),
        b"from"
    );
    assert_eq!(
        reopened.permissions(&p("/srv/app/config.json")),
        Some(0o640)
    );
    assert!(reopened.is_symlink(&p("/srv/app/latest.log")));
    assert_eq!(
        reopened
            .get_symlink_target(&p("/srv/app/latest.log"))
            .unwrap(),
        "/app/logs/today.txt"
    );

    let entries = reopened
        .list(ListOptions {
            path: p("/srv"),
            glob: Some("**/*.txt".to_string()),
            recursive: true,
            include_files: true,
            include_symlinks: false,
            include_directories: true,
            limit: None,
        })
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].path, "/srv/app/logs/today.txt");

    let mut variables = std::collections::BTreeMap::new();
    reopened
        .visit_variables(|name, value| {
            let VariableValueRef::Normal(value) = value else {
                panic!("fixture stores normal variable values");
            };
            variables.insert(
                name.to_string(),
                (
                    value.to_string(),
                    revault_lockbox_api::VariableSensitivity::Normal,
                ),
            );
            Ok(())
        })
        .unwrap();
    assert_eq!(
        variables
            .get("/DATABASE_URL")
            .map(|(value, sensitivity)| (value.as_str(), *sensitivity)),
        Some((
            "postgres://localhost/app",
            revault_lockbox_api::VariableSensitivity::Normal
        ))
    );
    assert_eq!(
        variables
            .get("/API_TOKEN")
            .map(|(value, sensitivity)| (value.as_str(), *sensitivity)),
        Some((
            "secret-token",
            revault_lockbox_api::VariableSensitivity::Normal
        ))
    );
    assert!(reopened
        .list(ListOptions::new(&p("/srv")))
        .unwrap()
        .all(|entry| {
            let entry = entry.unwrap();
            !entry.path.contains("DATABASE_URL") && !entry.path.contains("API_TOKEN")
        }));

    let all_entries = reopened
        .list(ListOptions {
            path: p("/srv"),
            glob: None,
            recursive: true,
            include_files: true,
            include_symlinks: true,
            include_directories: true,
            limit: None,
        })
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    assert!(all_entries
        .iter()
        .any(|entry| { entry.path == "/srv/app/config.json" && entry.permissions == 0o640 }));
    assert!(all_entries
        .iter()
        .any(|entry| { entry.path == "/srv/app/latest.log" }));

    let mut streamed = Vec::new();
    reopened
        .extract_file_to_writer(&p("/srv/app/config.json"), &mut streamed)
        .unwrap();
    assert_eq!(streamed, br#"{"mode":"test"}"#);

    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn public_api_password_and_contact_key_management_flow() {
    let root = unique_dir("keys");
    let lockbox_path = root.join("shared.lbox");
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();

    let contact = ContactKeyPair::generate().unwrap();
    let old_password = password("old-password");
    let new_password = password("new-password");
    let signing_key = signing_key();
    let mut lb = Lockbox::create_file(
        &lockbox_path,
        LockboxProtection::Password(&old_password),
        &signing_key,
    )
    .unwrap();
    let password_slot = lb.list_key_slots()[0].id;
    let contact_slot = lb.add_contact(&contact.public_key()).unwrap();
    let slots = lb.list_key_slots();
    assert!(slots.iter().any(|slot| {
        slot.id == password_slot
            && slot.protection == LockboxKeySlotProtection::Password
            && slot.algorithm == LockboxKeySlotAlgorithm::Argon2idChaCha20Poly1305
    }));
    assert!(slots.iter().any(|slot| {
        slot.id == contact_slot
            && slot.protection == LockboxKeySlotProtection::Contact
            && slot.algorithm == LockboxKeySlotAlgorithm::X25519MlKem1024ChaCha20Poly1305
    }));

    lb.add_file(&p("/secret.txt"), b"shared", false).unwrap();
    lb.commit().unwrap();
    drop(lb);

    assert_eq!(
        Lockbox::open(&lockbox_path, LockboxOpen::Password(&old_password))
            .unwrap()
            .get_file(&p("/secret.txt"))
            .unwrap(),
        b"shared"
    );
    assert_eq!(
        Lockbox::open(&lockbox_path, LockboxOpen::ContactKeyPair(contact))
            .unwrap()
            .get_file(&p("/secret.txt"))
            .unwrap(),
        b"shared"
    );

    let mut reopened = Lockbox::open_for_write(
        &lockbox_path,
        LockboxOpen::Password(&old_password),
        &signing_key,
    )
    .unwrap();
    let new_slot = reopened
        .replace_password(&old_password, &new_password)
        .unwrap();
    reopened.commit().unwrap();

    let slots = reopened.list_key_slots();
    assert!(slots
        .iter()
        .any(|slot| slot.id == new_slot && slot.protection == LockboxKeySlotProtection::Password));
    assert!(slots.iter().all(|slot| slot.id != password_slot));
    drop(reopened);
    assert!(Lockbox::open(&lockbox_path, LockboxOpen::Password(&new_password)).is_ok());

    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn public_api_recovery_scanner_reports_and_salvages_intact_files() {
    let root = unique_dir("recovery");
    let lockbox_path = root.join("recovery.lbox");
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();

    let mut lb = Lockbox::create_file(
        &lockbox_path,
        LockboxProtection::ContentKey(SecretVec::try_from_slice(KEY).unwrap()),
        &signing_key(),
    )
    .unwrap();
    add_file(&mut lb, &p("/docs/a.txt"), b"alpha", false).unwrap();
    add_file(&mut lb, &p("/docs/b.txt"), b"bravo", false).unwrap();
    add_file(&mut lb, &p("/photos/c.jpg"), b"image", false).unwrap();
    lb.commit().unwrap();

    // Release the writable file lock before reading a copy to corrupt for recovery.
    drop(lb);
    let mut damaged = std::fs::read(&lockbox_path).unwrap();
    damaged[0] ^= 0xff;

    // A current-format commit seals both header slots. One damaged slot still
    // permits TOC recovery, including directories. With both magics damaged, recovery may
    // repair only the magic bytes before authenticating the selected header,
    // publication chain and TOC; this does not authorize historical page scanning.
    let redundant = RecoveryScanner::scan_bytes(damaged.clone(), KEY);
    assert!(redundant.toc_recovered);
    assert_eq!(
        redundant
            .intact_files
            .iter()
            .filter(|entry| entry.kind == revault_lockbox_api::LockboxEntryKind::File)
            .count(),
        3
    );
    assert_eq!(&damaged[192..200], b"LBX6HDR\0");
    damaged[192] ^= 0xff;

    let report = RecoveryScanner::scan_bytes(damaged.clone(), KEY);
    assert!(report.toc_recovered);
    assert_eq!(report.intact_file_count, 5); // Three files and two directories.
    let mut recovered_entries = report
        .intact_files
        .iter()
        .map(|entry| (entry.path.as_str(), entry.kind.clone()))
        .collect::<Vec<_>>();
    recovered_entries.sort_by_key(|(path, _)| *path);
    use revault_lockbox_api::LockboxEntryKind::{Directory, File};
    assert_eq!(
        recovered_entries,
        vec![
            ("/docs", Directory),
            ("/docs/a.txt", File),
            ("/docs/b.txt", File),
            ("/photos", Directory),
            ("/photos/c.jpg", File),
        ]
    );
    assert!(report
        .render(&RecoveryReportOptions::default())
        .contains("Intact files"));

    let salvaged = RecoveryScanner::salvage_bytes(damaged, KEY, &signing_key()).unwrap();
    let mut salvaged_entries = salvaged
        .list(ListOptions {
            path: p("/"),
            glob: None,
            recursive: true,
            include_files: true,
            include_symlinks: true,
            include_directories: true,
            limit: None,
        })
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    salvaged_entries.sort_by(|a, b| a.path.as_str().cmp(b.path.as_str()));
    assert_eq!(
        salvaged_entries
            .iter()
            .map(|entry| (entry.path.as_str(), entry.kind.clone()))
            .collect::<Vec<_>>(),
        recovered_entries
    );
    assert_eq!(salvaged.get_file(&p("/docs/a.txt")).unwrap(), b"alpha");
    assert_eq!(salvaged.get_file(&p("/docs/b.txt")).unwrap(), b"bravo");
    assert_eq!(salvaged.get_file(&p("/photos/c.jpg")).unwrap(), b"image");

    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn public_api_secret_lockbox_id_and_hybrid_wrappers_flow() {
    let mut secret = SecretString::new();
    assert!(secret.is_empty());
    secret.try_push_byte(b'a').unwrap();
    secret.try_push_byte(b'b').unwrap();
    secret.try_push_utf8_char('c').unwrap();
    assert_eq!(secret.with_str(|text| text.to_owned()).unwrap(), "abc");
    secret
        .with_bytes(|bytes| assert_eq!(bytes, b"abc"))
        .unwrap();
    assert_eq!(secret.try_pop_byte().unwrap(), Some(b'c'));
    secret.zeroize().unwrap();
    assert!(secret.is_empty());
    assert!(format!("{secret:?}").contains("redacted"));

    let secret_vec = SecretVec::try_from_vec(vec![1, 2, 3]).unwrap();
    secret_vec
        .with_bytes(|bytes| assert_eq!(bytes, &[1, 2, 3]))
        .unwrap();
    assert!(format!("{secret_vec:?}").contains("redacted"));

    let lockbox_id = LockboxId::from_bytes([
        0x12, 0x34, 0x56, 0x78, 0x9a, 0xbc, 0x4d, 0xef, 0x80, 0x12, 0x34, 0x56, 0x78, 0x9a, 0xbc,
        0xde,
    ]);
    assert_eq!(lockbox_id.as_bytes()[0], 0x12);
    assert_eq!(
        lockbox_id.to_string(),
        "12345678-9abc-4def-8012-3456789abcde"
    );
    let random_id = LockboxId::new_random().unwrap();
    assert_eq!(random_id.as_bytes()[6] & 0xf0, 0x40);
    assert_eq!(random_id.as_bytes()[8] & 0xc0, 0x80);

    let keypair = ContactKeyPair::generate().unwrap();
    let from_record =
        ContactKeyPair::from_private_key_record(keypair.private_key_record().unwrap()).unwrap();
    let contact = keypair.public_key();
    let contact = ContactPublicKey::from_bytes(&contact.to_bytes()).unwrap();
    let wrapped = contact.encrypt(b"content-key").unwrap();
    let wrapped = ContactWrappedKey::from_parts(
        wrapped.x25519_ephemeral_public_key().to_vec(),
        wrapped.ciphertext_bytes().to_vec(),
        wrapped.encrypted_key().to_vec(),
    )
    .unwrap();
    assert_eq!(from_record.decrypt(&wrapped).unwrap(), b"content-key");
    assert_eq!(
        from_record
            .encrypt(b"another-key")
            .unwrap()
            .encrypted_key()
            .len(),
        27
    );
}

#[test]
fn public_api_path_inspector_and_file_helpers_flow() {
    let root = unique_dir("helpers");
    let lockbox_path = root.join("helpers.lbox");
    let source_path = root.join("source.txt");
    let extract_path = root.join("extracted.txt");
    let extract_dir = root.join("extract-dir");
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(&source_path, b"from disk").unwrap();

    let mut lb = Lockbox::create_file(
        &lockbox_path,
        LockboxProtection::ContentKey(SecretVec::try_from_slice(KEY).unwrap()),
        &signing_key(),
    )
    .unwrap();
    assert_eq!(lb.workload_profile(), WorkloadProfile::Interactive);
    lb.set_workload_profile(WorkloadProfile::ReadMostly);
    assert_eq!(lb.workload_profile(), WorkloadProfile::ReadMostly);

    add_file_from_path(&mut lb, &source_path, &p("/docs/source.txt"), false).unwrap();
    add_file_from_reader(
        &mut lb,
        &p("/docs/reader.txt"),
        Cursor::new(b"from reader"),
        false,
    )
    .unwrap();
    lb.set_variable(&variable("TEMP"), "1").unwrap();
    lb.delete_variable(&variable("TEMP")).unwrap();
    lb.commit().unwrap();

    let entries = lb.list(ListOptions::new(&p("/docs"))).unwrap();
    assert_eq!(entries.count(), 2);
    let mut out = Vec::new();
    lb.extract_file_to_writer(&p("/docs/source.txt"), &mut out)
        .unwrap();
    assert_eq!(out, b"from disk");
    out.clear();
    lb.extract_file_to_writer(&p("/docs/reader.txt"), &mut out)
        .unwrap();
    assert_eq!(out, b"from reader");
    lb.extract_file_to(&p("/docs/source.txt"), &extract_path, false)
        .unwrap();
    assert_eq!(std::fs::read(&extract_path).unwrap(), b"from disk");
    assert!(matches!(
        lb.extract_file_to(&p("/docs/source.txt"), &extract_path, false),
        Err(revault_lockbox_api::Error::AlreadyExists(_))
    ));
    lb.extract_file_to(&p("/docs/reader.txt"), &extract_path, true)
        .unwrap();
    assert_eq!(std::fs::read(&extract_path).unwrap(), b"from reader");
    let missing_extract_path = root.join("missing-extract.txt");
    assert!(matches!(
        lb.extract_file_to(&p("/docs/source.txt"), &missing_extract_path, true),
        Err(revault_lockbox_api::Error::NotFound(_))
    ));
    lb.extract_to_directory(&extract_dir, &ExtractPolicy::default())
        .unwrap();
    assert_eq!(
        std::fs::read(extract_dir.join("docs/source.txt")).unwrap(),
        b"from disk"
    );

    let inspector = lb.inspector();
    assert!(inspector.storage_len().unwrap() > 0);
    assert!(!inspector.inspect_pages().unwrap().is_empty());
    let _ = inspector.cache_stats();
    drop(lb);
    assert_eq!(
        RecoveryScanner::scan_path(&lockbox_path, KEY).intact_file_count,
        3
    );

    let reopened = Lockbox::open(
        &lockbox_path,
        LockboxOpen::ContentKey(SecretVec::try_from_slice(KEY).unwrap()),
    )
    .unwrap();
    assert_eq!(
        reopened.get_file(&p("/docs/source.txt")).unwrap(),
        b"from disk"
    );

    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn public_api_password_contact_open_file_flow() {
    let root = unique_dir("open");
    let password_path = root.join("password.lbox");
    let contact_path = root.join("contact.lbox");
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();

    let password = password("shared-password");
    let mut by_password = Lockbox::create_file(
        &password_path,
        LockboxProtection::Password(&password),
        &signing_key(),
    )
    .unwrap();
    by_password
        .add_file(&p("/secret.txt"), b"password", false)
        .unwrap();
    by_password.commit().unwrap();
    drop(by_password);
    assert_eq!(
        Lockbox::open(&password_path, LockboxOpen::Password(&password))
            .unwrap()
            .get_file(&p("/secret.txt"))
            .unwrap(),
        b"password"
    );

    let contact = ContactKeyPair::generate().unwrap();
    let mut by_contact = Lockbox::create_file(
        &contact_path,
        LockboxProtection::ContactPublicKey {
            name: Some("contact".to_string()),
            contact: contact.public_key(),
        },
        &signing_key(),
    )
    .unwrap();
    by_contact
        .add_file(&p("/secret.txt"), b"contact", false)
        .unwrap();
    by_contact.commit().unwrap();
    drop(by_contact);
    assert_eq!(
        Lockbox::open(&contact_path, LockboxOpen::ContactKeyPair(contact))
            .unwrap()
            .get_file(&p("/secret.txt"))
            .unwrap(),
        b"contact"
    );

    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn public_api_password_contact_open_bytes_flow() {
    let password = password("shared-password");
    let mut by_password =
        Lockbox::create_in_memory(LockboxProtection::Password(&password), &signing_key())
            .expect("create password protected in-memory lockbox");
    by_password
        .add_file(&p("/secret.txt"), b"password", false)
        .unwrap();
    by_password.commit().unwrap();
    let password_bytes = by_password.try_to_bytes().unwrap();
    assert_eq!(
        Lockbox::open_bytes(password_bytes, LockboxOpen::Password(&password))
            .unwrap()
            .get_file(&p("/secret.txt"))
            .unwrap(),
        b"password"
    );

    let contact = ContactKeyPair::generate().unwrap();
    let mut by_contact = Lockbox::create_in_memory(
        LockboxProtection::ContactPublicKey {
            name: Some("contact".to_string()),
            contact: contact.public_key(),
        },
        &signing_key(),
    )
    .expect("create contact protected in-memory lockbox");
    by_contact
        .add_file(&p("/secret.txt"), b"contact", false)
        .unwrap();
    by_contact.commit().unwrap();
    let contact_bytes = by_contact.try_to_bytes().unwrap();
    assert_eq!(
        Lockbox::open_bytes(contact_bytes, LockboxOpen::ContactKeyPair(contact))
            .unwrap()
            .get_file(&p("/secret.txt"))
            .unwrap(),
        b"contact"
    );
}

#[test]
fn public_api_plain_open_returns_read_only_and_write_open_requires_signer() {
    let root = unique_dir("commit-requires-signer");
    let lockbox_path = root.join("signed.lbox");
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();

    let password = password("shared-password");
    let signing_key = signing_key();
    let mut created = Lockbox::create_file(
        &lockbox_path,
        LockboxProtection::Password(&password),
        &signing_key,
    )
    .unwrap();
    add_file(&mut created, &p("/docs/a.txt"), b"alpha", false).unwrap();
    created.commit().unwrap();
    drop(created);

    let opened_without_signer =
        Lockbox::open(&lockbox_path, LockboxOpen::Password(&password)).unwrap();
    assert_read_only_lockbox(&opened_without_signer);
    assert_eq!(
        opened_without_signer.get_file(&p("/docs/a.txt")).unwrap(),
        b"alpha"
    );

    drop(opened_without_signer);
    let mut opened_with_signer = Lockbox::open_for_write(
        &lockbox_path,
        LockboxOpen::Password(&password),
        &signing_key,
    )
    .unwrap();
    add_file(&mut opened_with_signer, &p("/docs/b.txt"), b"bravo", false).unwrap();
    opened_with_signer.commit().unwrap();
    drop(opened_with_signer);

    let reopened = Lockbox::open(&lockbox_path, LockboxOpen::Password(&password)).unwrap();
    assert_eq!(reopened.get_file(&p("/docs/b.txt")).unwrap(), b"bravo");

    let _ = std::fs::remove_dir_all(root);
}

fn assert_read_only_lockbox(_: &Lockbox<revault_lockbox_api::ReadOnly>) {}

#[test]
fn public_api_mirror_projects_enforce_exclusive_subtree_ownership() {
    let mut lockbox = Lockbox::create_in_memory(
        LockboxProtection::Password(&password("mirror")),
        &signing_key(),
    )
    .unwrap();
    let project = MirrorProject {
        name: "docs".to_string(),
        source: std::env::current_dir()
            .unwrap()
            .canonicalize()
            .unwrap()
            .display()
            .to_string(),
        destination: p("/projects/docs"),
        includes: vec!["**/*.md".to_string()],
        excludes: vec!["target/**".to_string()],
        missing_file_policy: MirrorMissingFilePolicy::Remove,
        strict: false,
        host_identity: Some("test-host".to_string()),
    };

    lockbox
        .create_mirror_project(project.clone(), false)
        .unwrap();
    assert_eq!(
        lockbox.list_mirror_projects().unwrap(),
        vec![project.clone()]
    );
    assert_eq!(lockbox.mirror_project("docs").unwrap(), Some(project));
    let mut moved = lockbox.mirror_project("docs").unwrap().unwrap();
    moved.destination = p("/other");
    assert!(lockbox
        .update_mirror_project(&moved)
        .unwrap_err()
        .to_string()
        .contains("destination cannot be changed"));

    let ordinary = lockbox.add_file(&p("/projects/docs/readme.md"), b"managed", false);
    assert!(ordinary
        .unwrap_err()
        .to_string()
        .contains("managed by mirror"));

    lockbox
        .with_mirror_project_mutation("docs", |lockbox, _| {
            lockbox.create_parent_dirs_for(&p("/projects/docs/readme.md"))?;
            lockbox.add_file(&p("/projects/docs/readme.md"), b"managed", false)?;
            assert!(lockbox
                .add_file(&p("/outside.txt"), b"outside", false)
                .unwrap_err()
                .to_string()
                .contains("outside the selected mirror"));
            Ok(())
        })
        .unwrap();
    assert_eq!(
        lockbox.get_file(&p("/projects/docs/readme.md")).unwrap(),
        b"managed"
    );

    lockbox.forget_mirror_project("docs").unwrap();
    lockbox
        .add_file(&p("/projects/docs/manual.md"), b"unmanaged", false)
        .unwrap();
}

#[test]
fn released_format_five_requires_external_migration() {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../revault_migration/tests/retained/archive-v5/native.bin");
    let bytes = std::fs::read(path).unwrap();
    assert_eq!(
        revault_lockbox_api::probe_lockbox_format_version(&bytes).unwrap(),
        5
    );
    let error = Lockbox::open_bytes(bytes, LockboxOpen::Unencrypted)
        .err()
        .unwrap();
    assert!(matches!(
        error,
        revault_lockbox_api::Error::UnsupportedFormatVersion {
            found: 5,
            supported: 6,
            ..
        }
    ));
    assert!(error.guidance().contains("migrate"));
}

use crate::{
    ArtifactKind, ArtifactReader, ArtifactWriter, FormDefinitionRecord, FormFieldRecord,
    MigrationError, MigrationHeader, MigrationPassphrase, MigrationRecord, ProfileGenerationRecord,
    ProfileRecord, Result, SecretBytes, VaultRecord,
};
use revault_lockbox_api::{
    ContactKeyPair, ContactPublicKey, FormDefinition, FormFieldDefinition, FormFieldKind,
    FormTypeId, LockboxId, OwnerSigningKeyPair, OwnerSigningPublicKey, SecretString, SecretVec,
};
use revault_vault_api::{
    AccessSlotLabel, KnownLockbox, ProfileGeneration, ProfileGenerationStatus, ProfileHistory,
    VaultDirectory, CURRENT_VAULT_STRUCTURE_VERSION,
};
use std::fs::{File, OpenOptions};
use std::io::{BufReader, BufWriter};
use std::path::Path;

fn migration_escrow_password() -> Result<SecretString> {
    let mut bytes = zeroize::Zeroizing::new(vec![0_u8; 32]);
    getrandom::fill(&mut bytes).map_err(core_error)?;
    SecretString::try_from_bytes(revault_vault_api::encode_hex(&bytes).into_bytes())
        .map_err(core_error)
}

/// Rotates logical historical Vault exports, retaining opaque old profile
/// generations for the historical archive migration helpers.
pub fn import_rekeyed_logical_vault<P: MigrationPassphrase + ?Sized>(
    artifact: &Path,
    passphrase: &P,
    output_root: &Path,
    password: &SecretString,
) -> Result<()> {
    use sha2::{Digest, Sha256};
    verify_vault_artifact(artifact, passphrase)?;
    if output_root.exists() {
        return Err(MigrationError::Io(
            "Vault migration destination exists".into(),
        ));
    }
    let parent = output_root
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    std::fs::create_dir_all(parent).map_err(io_error)?;
    let scratch = tempfile::Builder::new()
        .prefix(".revault-vault-rekey-")
        .tempdir_in(parent)
        .map_err(io_error)?;
    let rekeyed = scratch.path().join("rekeyed.migration");
    let mut reader = ArtifactReader::new_with_passphrase(
        BufReader::new(File::open(artifact).map_err(io_error)?),
        passphrase,
    )?;
    let mut writer = ArtifactWriter::new_with_passphrase(
        BufWriter::new(create_new(&rekeyed)?),
        reader.header().clone(),
        passphrase,
    )?;
    let mut old_profiles = Vec::new();
    let mut old_metadata = Vec::new();
    let mut count = 0;
    while let Some(record) = reader.next_json::<MigrationRecord>()? {
        if let MigrationRecord::Vault(
            value @ (VaultRecord::Contact { .. }
            | VaultRecord::KeyDirectory { .. }
            | VaultRecord::LockboxPassword { .. }
            | VaultRecord::PasswordProfile { .. }
            | VaultRecord::KnownLockbox { .. }
            | VaultRecord::AccessLabel { .. }),
        ) = &record
        {
            old_metadata.push(value.clone());
        }
        let record = match record {
            MigrationRecord::Vault(VaultRecord::Profile(mut profile)) => {
                old_profiles.push(profile.clone());
                for generation in &mut profile.generations {
                    let contact = ContactKeyPair::generate().map_err(core_error)?;
                    let signing = OwnerSigningKeyPair::generate().map_err(core_error)?;
                    generation.contact_fingerprint =
                        Sha256::digest(contact.public_key().to_bytes())[..16].to_vec();
                    generation.private_open_key = SecretBytes::new(secret_bytes(
                        &contact.private_key_record().map_err(core_error)?,
                    )?);
                    generation.owner_signing_key = SecretBytes::new(secret_bytes(
                        &signing.private_key_record().map_err(core_error)?,
                    )?);
                }
                MigrationRecord::Vault(VaultRecord::Profile(profile))
            }
            MigrationRecord::Vault(
                VaultRecord::Contact { .. }
                | VaultRecord::KeyDirectory { .. }
                | VaultRecord::AccessLabel { .. },
            ) => continue,
            MigrationRecord::Vault(VaultRecord::End { .. }) => {
                MigrationRecord::Vault(VaultRecord::End {
                    record_count: count,
                })
            }
            other => other,
        };
        writer.write_json(&record)?;
        count += 1;
    }
    if !reader.is_complete() {
        return Err(MigrationError::Incomplete);
    }
    writer.finish()?;
    import_vault(&rekeyed, passphrase, output_root, password)?;
    let escrow_password = migration_escrow_password()?;
    let escrow_root = scratch.path().join("migration-keys");
    let historical =
        VaultDirectory::open_or_create(&escrow_root, &escrow_password).map_err(core_error)?;
    for record in old_metadata {
        match record {
            VaultRecord::Contact {
                name,
                public_key,
                signing_public_key,
            } => historical
                .store_opaque_migration_contact(&name, &public_key, signing_public_key.as_deref())
                .map_err(core_error)?,
            VaultRecord::KeyDirectory { lockbox_id, bytes } => historical
                .store_key_directory_backup(LockboxId::from_bytes(lockbox_id), bytes.as_slice())
                .map_err(core_error)?,
            VaultRecord::LockboxPassword { lockbox_id, value } => historical
                .remember_lockbox_password(
                    LockboxId::from_bytes(lockbox_id),
                    &SecretString::try_from_bytes(value.into_vec()).map_err(core_error)?,
                )
                .map_err(core_error)?,
            VaultRecord::PasswordProfile { name, password } => historical
                .store_password_profile(
                    &name,
                    &SecretString::try_from_bytes(password.into_vec()).map_err(core_error)?,
                    false,
                )
                .map_err(core_error)?,
            VaultRecord::KnownLockbox {
                lockbox_id,
                path,
                last_seen_unix_ms,
            } => historical
                .restore_known_lockbox(KnownLockbox {
                    lockbox_id: LockboxId::from_bytes(lockbox_id),
                    path,
                    last_seen_unix_ms,
                })
                .map_err(core_error)?,
            VaultRecord::AccessLabel {
                lockbox_id,
                slot_id,
                name,
                updated_at_unix_ms,
            } => historical
                .restore_access_slot_label(AccessSlotLabel {
                    lockbox_id: LockboxId::from_bytes(lockbox_id),
                    slot_id,
                    name,
                    updated_at_unix_ms,
                })
                .map_err(core_error)?,
            _ => unreachable!("only migration escrow metadata collected"),
        }
    }
    for profile in old_profiles {
        let mut generations = Vec::new();
        let mut keys = Vec::new();
        for item in profile.generations {
            generations.push(ProfileGeneration {
                index: item.index,
                status: parse_generation_status(&item.status)?,
                contact_fingerprint: item.contact_fingerprint,
                created_at_unix_ms: item.created_at_unix_ms,
                retired_at_unix_ms: item.retired_at_unix_ms,
            });
            keys.push((
                item.index,
                SecretVec::try_from_vec(item.private_open_key.into_vec()).map_err(core_error)?,
                SecretVec::try_from_vec(item.owner_signing_key.into_vec()).map_err(core_error)?,
            ));
        }
        historical
            .restore_opaque_migration_profile(
                &ProfileHistory {
                    name: profile.name,
                    active_generation: profile.active_generation,
                    generations,
                },
                keys,
            )
            .map_err(core_error)?;
    }
    historical.migration_profile_records().map_err(core_error)?;
    drop(historical);
    let live = VaultDirectory::open_or_create(output_root, password).map_err(core_error)?;
    live.store_migration_vault_password(&escrow_password)
        .map_err(core_error)?;
    live.mark_migration_rekey_complete(&escrow_root)
        .map_err(core_error)?;
    std::fs::remove_file(rekeyed).map_err(io_error)?;
    Ok(())
}

/// Imports all raw Vault records under fresh container cryptography, retains
/// opaque historical keys in a separately encrypted migration-only Vault, and
/// replaces local profile keys while revoking foreign contacts.
pub fn import_rekeyed_vault<P: MigrationPassphrase + ?Sized>(
    artifact: &Path,
    artifact_passphrase: &P,
    output_root: &Path,
    vault_password: &SecretString,
) -> Result<()> {
    use revault_lockbox_api::Lockbox;
    crate::verify_archive_artifact(artifact, artifact_passphrase)?;
    let mut reader = ArtifactReader::new_with_passphrase(
        BufReader::new(File::open(artifact).map_err(io_error)?),
        artifact_passphrase,
    )?;
    let Some(MigrationRecord::Archive(crate::ArchiveRecord::Start { archive_id, .. })) =
        reader.next_json()?
    else {
        return Err(MigrationError::CorruptFrame(
            "missing Vault container identity".into(),
        ));
    };
    drop(reader);
    if output_root.exists() {
        return Err(MigrationError::Io(
            "Vault migration destination exists".into(),
        ));
    }
    std::fs::create_dir_all(output_root).map_err(io_error)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(output_root, std::fs::Permissions::from_mode(0o700))
            .map_err(io_error)?;
    }
    let scratch = tempfile::Builder::new()
        .prefix(".revault-vault-rekey-")
        .tempdir_in(output_root)
        .map_err(io_error)?;
    let rekeyed = scratch.path().join("container.migration");
    let historical_root = scratch.path().join("migration-keys");
    std::fs::create_dir(&historical_root).map_err(io_error)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&historical_root, std::fs::Permissions::from_mode(0o700))
            .map_err(io_error)?;
    }
    // Both copies are validated against every raw source record before their
    // dedicated container signer is installed. No application record is lost.
    let escrow_password = migration_escrow_password()?;
    for root in [historical_root.as_path(), output_root] {
        let password = if root == output_root {
            vault_password
        } else {
            &escrow_password
        };
        let signer = OwnerSigningKeyPair::generate().map_err(core_error)?;
        let mut random = zeroize::Zeroizing::new(vec![0_u8; 32]);
        getrandom::fill(&mut random).map_err(core_error)?;
        let mut template =
            Lockbox::create_with_lockbox_id(random.as_slice(), LockboxId::from_bytes(archive_id));
        template.set_owner_signing_key(signer.try_clone().map_err(core_error)?);
        template.add_password(password).map_err(core_error)?;
        template.commit().map_err(core_error)?;
        crate::rekey_archive_artifact(artifact, &rekeyed, artifact_passphrase, &template)?;
        let path = root.join("local-vault.lbox");
        crate::import_archive(&rekeyed, artifact_passphrase, &path, &signer)?;
        crate::verify_imported_archive(&rekeyed, artifact_passphrase, &path)?;
        let vault = VaultDirectory::open_rekeyed_for_migration(root, password, &signer)
            .map_err(core_error)?;
        // Ensure the recovery material is readable before replacing live keys.
        vault.migration_profile_records().map_err(core_error)?;
        if root == output_root {
            vault.rekey_profiles_for_migration().map_err(core_error)?;
            vault
                .store_migration_vault_password(&escrow_password)
                .map_err(core_error)?;
            vault
                .mark_migration_rekey_complete(&historical_root)
                .map_err(core_error)?;
        }
        std::fs::remove_file(&rekeyed).map_err(io_error)?;
    }
    Ok(())
}

/// Recovers the established Vault container signer from a fully authenticated
/// raw-container migration artifact, without opening the historical archive.
///
/// The selected key must match the owner fingerprint recorded by the frozen
/// reader. This preserves the container owner even after profile rotation.
pub fn vault_container_signing_key_from_artifact<P: MigrationPassphrase + ?Sized>(
    artifact: &Path,
    passphrase: &P,
) -> Result<OwnerSigningKeyPair> {
    crate::verify_archive_artifact(artifact, passphrase)?;
    let expected = crate::archive_owner_fingerprint(artifact, passphrase)?.ok_or_else(|| {
        MigrationError::CorruptFrame("Vault container artifact has no established owner".into())
    })?;
    let mut reader = ArtifactReader::new_with_passphrase(
        BufReader::new(File::open(artifact).map_err(io_error)?),
        passphrase,
    )?;
    let default = format!(
        "LOCKBOX_VAULT_SIGNING_KEY_{}",
        revault_vault_api::encode_hex(b"default").to_ascii_uppercase()
    );
    let generation = format!("{default}_GEN_");
    let mut owner = None;
    while let Some((kind, bytes)) = reader.next_frame()? {
        let bytes = zeroize::Zeroizing::new(bytes);
        if kind != crate::JSON_FRAME_TYPE {
            continue;
        }
        let record: MigrationRecord = serde_json::from_slice(&bytes)
            .map_err(|error| MigrationError::Serialization(error.to_string()))?;
        let MigrationRecord::Archive(crate::ArchiveRecord::Variable { name, value, .. }) = record
        else {
            continue;
        };
        let name = name.strip_prefix('/').unwrap_or(&name);
        let dedicated = name == "LOCKBOX_VAULT_CONTAINER_SIGNING_KEY";
        if !dedicated && name != default && !name.starts_with(&generation) {
            continue;
        }
        let encoded = std::str::from_utf8(value.as_slice())
            .map_err(|error| MigrationError::Serialization(error.to_string()))?;
        let key = OwnerSigningKeyPair::from_private_key_record(
            SecretVec::try_from_vec(revault_vault_api::decode_hex(encoded).map_err(io_error)?)
                .map_err(core_error)?,
        )
        .map_err(core_error)?;
        if key.fingerprint().map_err(core_error)? == expected {
            owner = Some(key);
        } else if dedicated {
            return Err(MigrationError::CorruptFrame(
                "Vault container signer does not match its established owner".into(),
            ));
        }
    }
    if !reader.is_complete() {
        return Err(MigrationError::Incomplete);
    }
    owner.ok_or_else(|| {
        MigrationError::CorruptFrame(
            "Vault artifact lacks its established container signing key".into(),
        )
    })
}

/// Exports the current vault structure, including password profiles.
pub fn export_vault<P: MigrationPassphrase + ?Sized>(
    vault: &VaultDirectory,
    output: &Path,
    artifact_passphrase: &P,
    operation_id: [u8; 16],
) -> Result<u64> {
    // Logical artifacts cannot represent nested Profile bindings to the
    // original container. Refuse a lossy export before creating a file.
    if vault
        .device_directory()
        .map_err(core_error)?
        .entries()
        .next()
        .is_some()
        || !vault
            .list_protected_profiles()
            .map_err(core_error)?
            .is_empty()
    {
        return Err(MigrationError::CorruptFrame(
            "Use doctor migrate vault --output DIR to preserve devices and protected Profiles"
                .into(),
        ));
    }
    let file = create_new(output)?;
    let header = MigrationHeader {
        artifact_kind: ArtifactKind::Vault,
        source_native_version: vault.structure_version().map_err(core_error)?,
        migration_schema_version: crate::schema::CURRENT,
        target_native_version: Some(CURRENT_VAULT_STRUCTURE_VERSION),
        operation_id,
    };
    let mut writer =
        ArtifactWriter::new_with_passphrase(BufWriter::new(file), header, artifact_passphrase)?;
    writer.write_json(&MigrationRecord::Vault(VaultRecord::Start {
        structure_version: vault.structure_version().map_err(core_error)?,
    }))?;

    for name in vault.list_private_keys().map_err(core_error)? {
        let history = vault.list_profile_generations(&name).map_err(core_error)?;
        let mut generations = Vec::with_capacity(history.generations.len());
        for item in &history.generations {
            let private = vault
                .load_private_key_generation(&name, item.index)
                .map_err(core_error)?
                .private_key_record()
                .map_err(core_error)?;
            let signing = vault
                .load_owner_signing_key_generation(&name, item.index)
                .map_err(core_error)?
                .private_key_record()
                .map_err(core_error)?;
            generations.push(ProfileGenerationRecord {
                index: item.index,
                status: generation_status_name(item.status).to_string(),
                created_at_unix_ms: item.created_at_unix_ms,
                retired_at_unix_ms: item.retired_at_unix_ms,
                contact_fingerprint: item.contact_fingerprint.clone(),
                private_open_key: SecretBytes::new(secret_bytes(&private)?),
                owner_signing_key: SecretBytes::new(secret_bytes(&signing)?),
            });
        }
        writer.write_json(&MigrationRecord::Vault(VaultRecord::Profile(
            ProfileRecord {
                name: name.clone(),
                active_generation: history.active_generation,
                email: vault.profile_email(&name).map_err(core_error)?,
                generations,
            },
        )))?;
    }

    for name in vault.list_password_profiles().map_err(core_error)? {
        let password = vault.load_profile_password(&name).map_err(core_error)?;
        let bytes = password
            .with_bytes(|bytes| bytes.to_vec())
            .map_err(core_error)?;
        writer.write_json(&MigrationRecord::Vault(VaultRecord::PasswordProfile {
            name,
            password: SecretBytes::new(bytes),
        }))?;
    }

    for contact in vault.list_contacts().map_err(core_error)? {
        let signing_public_key = vault
            .load_contact_signing_key(&contact.name)
            .map(|key| key.to_bytes())
            .ok();
        writer.write_json(&MigrationRecord::Vault(VaultRecord::Contact {
            name: contact.name,
            public_key: contact.key.to_bytes(),
            signing_public_key,
        }))?;
    }

    for latest in vault.list_form_definitions().map_err(core_error)? {
        for definition in vault
            .list_form_definition_revisions(&latest.type_id)
            .map_err(core_error)?
        {
            let field_descriptions = vault
                .form_field_descriptions(&definition)
                .map_err(core_error)?;
            let definition = form_to_record(definition);
            let record = if field_descriptions.is_empty() {
                VaultRecord::FormDefinition(definition)
            } else {
                VaultRecord::FormDefinitionWithDescriptions {
                    definition,
                    field_descriptions,
                }
            };
            writer.write_json(&MigrationRecord::Vault(record))?;
        }
    }

    for known in vault.list_known_lockboxes().map_err(core_error)? {
        writer.write_json(&MigrationRecord::Vault(VaultRecord::KnownLockbox {
            lockbox_id: *known.lockbox_id.as_bytes(),
            path: known.path,
            last_seen_unix_ms: known.last_seen_unix_ms,
        }))?;
        for label in vault
            .list_access_slot_labels(known.lockbox_id)
            .map_err(core_error)?
        {
            writer.write_json(&MigrationRecord::Vault(VaultRecord::AccessLabel {
                lockbox_id: *label.lockbox_id.as_bytes(),
                slot_id: label.slot_id,
                name: label.name,
                updated_at_unix_ms: label.updated_at_unix_ms,
            }))?;
        }
        if let Some(password) = vault
            .remembered_lockbox_password(known.lockbox_id)
            .map_err(core_error)?
        {
            let value = password
                .with_bytes(|bytes| bytes.to_vec())
                .map_err(core_error)?;
            writer.write_json(&MigrationRecord::Vault(VaultRecord::LockboxPassword {
                lockbox_id: *known.lockbox_id.as_bytes(),
                value: SecretBytes::new(value),
            }))?;
        }
        if let Ok(bytes) = vault.load_key_directory_backup(known.lockbox_id) {
            writer.write_json(&MigrationRecord::Vault(VaultRecord::KeyDirectory {
                lockbox_id: *known.lockbox_id.as_bytes(),
                bytes: SecretBytes::new(bytes),
            }))?;
        }
    }
    let count = writer.records_written();
    writer.write_json(&MigrationRecord::Vault(VaultRecord::End {
        record_count: count,
    }))?;
    writer.finish()?;
    Ok(count + 1)
}

/// Imports supported migration records into the current vault structure.
pub fn import_vault<P: MigrationPassphrase + ?Sized>(
    artifact: &Path,
    artifact_passphrase: &P,
    output_root: &Path,
    vault_password: &SecretString,
) -> Result<u64> {
    if output_root.exists() {
        return Err(MigrationError::Io(format!(
            "destination already exists: {}",
            output_root.display()
        )));
    }
    let file = File::open(artifact).map_err(io_error)?;
    let mut reader =
        ArtifactReader::new_with_passphrase(BufReader::new(file), artifact_passphrase)?;
    require_vault_header(reader.header())?;
    let upgrade = crate::schema::Upgrade::new(reader.header())?;
    let vault_owner_signing = migration_vault_owner_signing_key(artifact, artifact_passphrase)?;
    let expected_owner_public = vault_owner_signing.public_key().to_bytes();
    let vault =
        VaultDirectory::replace_for_migration(output_root, vault_password, &vault_owner_signing)
            .map_err(core_error)?;
    let mut records = 0u64;
    let mut saw_start = false;
    let mut saw_end = false;
    while let Some(record) = reader.next_json::<MigrationRecord>()? {
        let MigrationRecord::Vault(record) = upgrade.record(record)? else {
            return Err(MigrationError::CorruptFrame(
                "archive record found in vault artifact".to_string(),
            ));
        };
        match record {
            VaultRecord::Start { .. } => {
                if saw_start || records != 0 {
                    return Err(MigrationError::CorruptFrame(
                        "duplicate or misplaced vault start".to_string(),
                    ));
                }
                saw_start = true;
            }
            VaultRecord::PasswordProfile { name, password } => {
                let password =
                    SecretString::try_from_bytes(password.into_vec()).map_err(core_error)?;
                vault
                    .store_password_profile(&name, &password, false)
                    .map_err(core_error)?;
            }
            VaultRecord::Profile(profile) => {
                import_profile(&vault, profile, &expected_owner_public)?
            }
            VaultRecord::Contact {
                name,
                public_key,
                signing_public_key,
            } => {
                let key = ContactPublicKey::from_bytes(&public_key).map_err(core_error)?;
                if vault.contact_exists(&name).map_err(core_error)? {
                    vault.delete_contact(&name).map_err(core_error)?;
                }
                vault.store_contact(&name, &key).map_err(core_error)?;
                if let Some(bytes) = signing_public_key {
                    let key = OwnerSigningPublicKey::from_bytes(&bytes).map_err(core_error)?;
                    vault
                        .store_contact_signing_key(&name, &key)
                        .map_err(core_error)?;
                }
            }
            VaultRecord::FormDefinitionWithDescriptions {
                definition,
                field_descriptions,
            } => {
                vault
                    .import_form_definition_with_descriptions(
                        form_from_record(definition)?,
                        field_descriptions,
                    )
                    .map_err(core_error)?;
            }
            VaultRecord::FormDefinition(value) => {
                vault
                    .import_form_definition(form_from_record(value)?)
                    .map_err(core_error)?;
            }
            VaultRecord::KnownLockbox {
                lockbox_id,
                path,
                last_seen_unix_ms,
            } => vault
                .restore_known_lockbox(KnownLockbox {
                    lockbox_id: LockboxId::from_bytes(lockbox_id),
                    path,
                    last_seen_unix_ms,
                })
                .map_err(core_error)?,
            VaultRecord::AccessLabel {
                lockbox_id,
                slot_id,
                name,
                updated_at_unix_ms,
            } => vault
                .restore_access_slot_label(AccessSlotLabel {
                    lockbox_id: LockboxId::from_bytes(lockbox_id),
                    slot_id,
                    name,
                    updated_at_unix_ms,
                })
                .map_err(core_error)?,
            VaultRecord::LockboxPassword { lockbox_id, value } => {
                let password =
                    SecretString::try_from_bytes(value.into_vec()).map_err(core_error)?;
                vault
                    .remember_lockbox_password(LockboxId::from_bytes(lockbox_id), &password)
                    .map_err(core_error)?;
            }
            VaultRecord::KeyDirectory { lockbox_id, bytes } => vault
                .store_key_directory_backup(LockboxId::from_bytes(lockbox_id), bytes.as_slice())
                .map_err(core_error)?,
            VaultRecord::End { record_count } => {
                if record_count != records {
                    return Err(MigrationError::CorruptFrame(format!(
                        "vault record count mismatch: expected {record_count}, got {records}"
                    )));
                }
                saw_end = true;
            }
        }
        records = records.saturating_add(1);
    }
    if !reader.is_complete() || !saw_start || !saw_end {
        return Err(MigrationError::Incomplete);
    }
    if vault.structure_version().map_err(core_error)? != CURRENT_VAULT_STRUCTURE_VERSION {
        return Err(MigrationError::CorruptFrame(
            "imported vault has the wrong structure version".to_string(),
        ));
    }
    Ok(records)
}

/// Re-encrypts and advances a vault migration artifact through each registered
/// logical schema step. Schema 3 adds password profiles; existing schema 1 and
/// 2 records remain valid and require no credential conversion.
pub fn upgrade_vault_artifact<P: MigrationPassphrase + ?Sized>(
    input: &Path,
    output: &Path,
    passphrase: &P,
) -> Result<u64> {
    let file = File::open(input).map_err(io_error)?;
    let mut reader = ArtifactReader::new_with_passphrase(BufReader::new(file), passphrase)?;
    require_vault_header(reader.header())?;
    let upgrade = crate::schema::Upgrade::new(reader.header())?;
    let header = MigrationHeader {
        artifact_kind: ArtifactKind::Vault,
        source_native_version: reader.header().source_native_version,
        migration_schema_version: crate::schema::CURRENT,
        target_native_version: Some(CURRENT_VAULT_STRUCTURE_VERSION),
        operation_id: reader.header().operation_id,
    };
    let mut writer = ArtifactWriter::new_with_passphrase(
        BufWriter::new(create_new(output)?),
        header,
        passphrase,
    )?;
    let mut count = 0u64;
    while let Some(record) = reader.next_json::<MigrationRecord>()? {
        writer.write_json(&upgrade.record(record)?)?;
        count = count.saturating_add(1);
    }
    if !reader.is_complete() {
        return Err(MigrationError::Incomplete);
    }
    writer.finish()?;
    Ok(count)
}

/// Verifies vault artifact.
pub fn verify_vault_artifact<P: MigrationPassphrase + ?Sized>(
    path: &Path,
    passphrase: &P,
) -> Result<u64> {
    let file = File::open(path).map_err(io_error)?;
    let mut reader = ArtifactReader::new_with_passphrase(BufReader::new(file), passphrase)?;
    require_vault_header(reader.header())?;
    let mut count = 0u64;
    let mut saw_start = false;
    let mut saw_end = false;
    while let Some(record) = reader.next_json::<MigrationRecord>()? {
        let MigrationRecord::Vault(record) = record else {
            return Err(MigrationError::CorruptFrame(
                "archive record found in vault artifact".to_string(),
            ));
        };
        match record {
            VaultRecord::Start { .. } if !saw_start && count == 0 => saw_start = true,
            VaultRecord::Start { .. } => {
                return Err(MigrationError::CorruptFrame(
                    "duplicate or misplaced vault start".to_string(),
                ));
            }
            VaultRecord::End { record_count } if saw_start && !saw_end => {
                if record_count != count {
                    return Err(MigrationError::CorruptFrame(format!(
                        "vault record count mismatch: expected {record_count}, got {count}"
                    )));
                }
                saw_end = true;
            }
            VaultRecord::End { .. } => {
                return Err(MigrationError::CorruptFrame(
                    "duplicate or misplaced vault end".to_string(),
                ));
            }
            _ if !saw_start || saw_end => {
                return Err(MigrationError::CorruptFrame(
                    "vault record appears outside start/end".to_string(),
                ));
            }
            _ => {}
        }
        count = count.saturating_add(1);
    }
    if !reader.is_complete() || !saw_start || !saw_end {
        return Err(MigrationError::Incomplete);
    }
    Ok(count)
}

fn import_profile(
    vault: &VaultDirectory,
    profile: ProfileRecord,
    expected_owner_public: &[u8],
) -> Result<()> {
    let is_default = profile.name == VaultDirectory::DEFAULT_KEY_NAME;
    let active_generation = profile.active_generation;
    let mut history_items = Vec::with_capacity(profile.generations.len());
    let mut key_items = Vec::with_capacity(profile.generations.len());
    for item in profile.generations {
        let key = ContactKeyPair::from_private_key_record(
            SecretVec::try_from_vec(item.private_open_key.into_vec()).map_err(core_error)?,
        )
        .map_err(core_error)?;
        let signing = OwnerSigningKeyPair::from_private_key_record(
            SecretVec::try_from_vec(item.owner_signing_key.into_vec()).map_err(core_error)?,
        )
        .map_err(core_error)?;
        if is_default
            && item.index == active_generation
            && signing.public_key().to_bytes() != expected_owner_public
        {
            return Err(MigrationError::CorruptFrame(
                "default profile signer changed while importing the vault".to_string(),
            ));
        }
        history_items.push(ProfileGeneration {
            index: item.index,
            status: parse_generation_status(&item.status)?,
            contact_fingerprint: item.contact_fingerprint,
            created_at_unix_ms: item.created_at_unix_ms,
            retired_at_unix_ms: item.retired_at_unix_ms,
        });
        key_items.push((item.index, key, signing));
    }
    vault
        .restore_profile_generations(
            ProfileHistory {
                name: profile.name,
                active_generation: profile.active_generation,
                generations: history_items,
            },
            key_items,
            profile.email.as_deref(),
            true,
        )
        .map_err(core_error)
}

fn migration_vault_owner_signing_key<P: MigrationPassphrase + ?Sized>(
    artifact: &Path,
    artifact_passphrase: &P,
) -> Result<OwnerSigningKeyPair> {
    let file = File::open(artifact).map_err(io_error)?;
    let mut reader =
        ArtifactReader::new_with_passphrase(BufReader::new(file), artifact_passphrase)?;
    require_vault_header(reader.header())?;
    let mut owner = None;
    while let Some(record) = reader.next_json::<MigrationRecord>()? {
        let MigrationRecord::Vault(VaultRecord::Profile(profile)) = record else {
            continue;
        };
        if profile.name != VaultDirectory::DEFAULT_KEY_NAME {
            continue;
        }
        if owner.is_some() {
            return Err(MigrationError::CorruptFrame(
                "vault artifact contains duplicate default profiles".to_string(),
            ));
        }
        let generation = profile
            .generations
            .into_iter()
            .find(|item| item.index == profile.active_generation)
            .ok_or_else(|| {
                MigrationError::CorruptFrame(
                    "default profile active signing generation is missing".to_string(),
                )
            })?;
        owner = Some(
            OwnerSigningKeyPair::from_private_key_record(
                SecretVec::try_from_vec(generation.owner_signing_key.into_vec())
                    .map_err(core_error)?,
            )
            .map_err(core_error)?,
        );
    }
    if !reader.is_complete() {
        return Err(MigrationError::Incomplete);
    }
    owner.map_or_else(|| OwnerSigningKeyPair::generate().map_err(core_error), Ok)
}

fn require_vault_header(header: &MigrationHeader) -> Result<()> {
    if !(1..=crate::schema::CURRENT).contains(&header.migration_schema_version) {
        return Err(MigrationError::InvalidHeader(format!(
            "unsupported vault migration schema {}",
            header.migration_schema_version
        )));
    }
    if header.artifact_kind != ArtifactKind::Vault {
        return Err(MigrationError::InvalidHeader(
            "artifact is not a vault migration".to_string(),
        ));
    }
    Ok(())
}

pub(super) fn form_to_record(value: FormDefinition) -> FormDefinitionRecord {
    FormDefinitionRecord {
        type_id: value.type_id.to_string(),
        alias: value.alias,
        revision: value.revision,
        name: value.name,
        description: value.description,
        fields: value
            .fields
            .into_iter()
            .map(|field| FormFieldRecord {
                id: field.id,
                label: field.label,
                kind: format!("{:?}", field.kind).to_ascii_lowercase(),
                required: field.required,
            })
            .collect(),
    }
}

fn form_from_record(value: FormDefinitionRecord) -> Result<FormDefinition> {
    Ok(FormDefinition {
        type_id: FormTypeId::new(value.type_id).map_err(core_error)?,
        alias: value.alias,
        revision: value.revision,
        name: value.name,
        description: value.description,
        fields: value
            .fields
            .into_iter()
            .map(|field| {
                Ok(FormFieldDefinition {
                    description: None,
                    id: field.id,
                    label: field.label,
                    kind: parse_form_kind(&field.kind)?,
                    required: field.required,
                })
            })
            .collect::<Result<Vec<_>>>()?,
    })
}

fn parse_form_kind(value: &str) -> Result<FormFieldKind> {
    match value {
        "text" => Ok(FormFieldKind::Text),
        "secret" => Ok(FormFieldKind::Secret),
        "url" => Ok(FormFieldKind::Url),
        "email" => Ok(FormFieldKind::Email),
        "date" => Ok(FormFieldKind::Date),
        "month" => Ok(FormFieldKind::Month),
        "notes" => Ok(FormFieldKind::Notes),
        "number" => Ok(FormFieldKind::Number),
        other => Err(MigrationError::Serialization(format!(
            "unknown form field kind {other}"
        ))),
    }
}

fn generation_status_name(value: ProfileGenerationStatus) -> &'static str {
    match value {
        ProfileGenerationStatus::Active => "active",
        ProfileGenerationStatus::Retired => "retired",
        ProfileGenerationStatus::Compromised => "compromised",
    }
}

fn parse_generation_status(value: &str) -> Result<ProfileGenerationStatus> {
    match value {
        "active" => Ok(ProfileGenerationStatus::Active),
        "retired" => Ok(ProfileGenerationStatus::Retired),
        "compromised" => Ok(ProfileGenerationStatus::Compromised),
        other => Err(MigrationError::Serialization(format!(
            "unknown profile generation status {other}"
        ))),
    }
}

fn secret_bytes(value: &SecretVec) -> Result<Vec<u8>> {
    value.with_bytes(|bytes| bytes.to_vec()).map_err(core_error)
}

fn create_new(path: &Path) -> Result<File> {
    OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(path)
        .map_err(io_error)
}

fn core_error(err: impl std::fmt::Display) -> MigrationError {
    MigrationError::Serialization(err.to_string())
}

fn io_error(err: std::io::Error) -> MigrationError {
    MigrationError::Io(err.to_string())
}

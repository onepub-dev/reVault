use crate::{
    ArchiveRecord, ArtifactKind, ArtifactReader, ArtifactWriter, FormDefinitionRecord,
    FormFieldRecord, FormRecordValue, FormValueRecord, MigrationError, MigrationHeader,
    MigrationPassphrase, MigrationRecord, Result, SecretBytes, JSON_FRAME_TYPE, RAW_FRAME_TYPE,
};
use revault_lockbox_api::{
    FormDefinition, FormFieldDefinition, FormFieldKind, FormFieldValue, FormRecord, FormTypeId,
    FormValue, ListOptions, Lockbox, LockboxEntryKind, LockboxId, LockboxPath, OpenFileOptions,
    OwnerSigningKeyPair, SecretString, SecretVec, VariableName, VariableSensitivity,
    LOCKBOX_FORMAT_VERSION,
};
use sha2::{Digest, Sha256};
use std::fs::{File, OpenOptions};
use std::io::{BufReader, BufWriter, Read, Write};
use std::path::Path;
use zeroize::{Zeroize, Zeroizing};

const FILE_CHUNK_BYTES: usize = 4 * 1024 * 1024;

/// Replaces historical access material with a freshly keyed, caller-authorized
/// template while preserving every logical source record and archive identity.
/// The caller must verify source ownership before constructing the template.
pub fn rekey_archive_artifact<P: MigrationPassphrase + ?Sized>(
    input: &Path,
    output: &Path,
    passphrase: &P,
    template: &Lockbox,
) -> Result<u64> {
    verify_archive_artifact(input, passphrase)?;
    let mut reader = ArtifactReader::new_with_passphrase(
        BufReader::new(File::open(input).map_err(io_error)?),
        passphrase,
    )?;
    let mut header = reader.header().clone();
    let upgrade = crate::schema::Upgrade::new(&header)?;
    header.migration_schema_version = crate::schema::CURRENT;
    header.target_native_version = Some(u32::from(LOCKBOX_FORMAT_VERSION));
    let mut writer = ArtifactWriter::new_with_passphrase(
        BufWriter::new(create_new(output)?),
        header,
        passphrase,
    )?;
    let mut count = 0;
    while let Some((kind, payload)) = reader.next_frame()? {
        let payload = Zeroizing::new(payload);
        if count == 0 {
            let record: MigrationRecord = serde_json::from_slice(&payload)
                .map_err(|error| MigrationError::Serialization(error.to_string()))?;
            let MigrationRecord::Archive(ArchiveRecord::Start {
                archive_id,
                description,
                ..
            }) = upgrade.record(record)?
            else {
                return Err(MigrationError::CorruptFrame(
                    "missing archive identity".into(),
                ));
            };
            if archive_id != *template.lockbox_id().as_bytes() {
                return Err(MigrationError::CorruptFrame(
                    "rekey template changed archive identity".into(),
                ));
            }
            let (key, directory) = template
                .export_migration_key_material()
                .map_err(core_error)?;
            writer.write_json(&MigrationRecord::Archive(ArchiveRecord::Start {
                archive_id,
                format_version: u32::from(LOCKBOX_FORMAT_VERSION),
                format_mode: Some(template.export_migration_format_mode()),
                owner_fingerprint: template.owner_inspection().map_err(core_error)?.fingerprint,
                content_key: SecretBytes::new(secret_bytes(&key)?),
                key_directory: SecretBytes::new(directory),
                description,
            }))?;
        } else if kind == RAW_FRAME_TYPE {
            writer.write_raw(&payload)?;
        } else {
            let record: MigrationRecord = serde_json::from_slice(&payload)
                .map_err(|error| MigrationError::Serialization(error.to_string()))?;
            writer.write_json(&upgrade.record(record)?)?;
        }
        count += 1;
    }
    writer.finish()?;
    Ok(count)
}

/// Exports archive.
pub fn export_archive<State, P: MigrationPassphrase + ?Sized>(
    lockbox: &Lockbox<State>,
    output: &Path,
    artifact_passphrase: &P,
    operation_id: [u8; 16],
) -> Result<u64> {
    let header = MigrationHeader {
        artifact_kind: ArtifactKind::Archive,
        source_native_version: u32::from(lockbox.format_version()),
        migration_schema_version: crate::schema::CURRENT,
        target_native_version: Some(u32::from(LOCKBOX_FORMAT_VERSION)),
        operation_id,
    };
    let mut writer = ArtifactWriter::new_with_passphrase(
        BufWriter::new(create_new(output)?),
        header,
        artifact_passphrase,
    )?;
    let (content_key, key_directory) = lockbox
        .export_migration_key_material()
        .map_err(core_error)?;
    writer.write_json(&MigrationRecord::Archive(ArchiveRecord::Start {
        archive_id: *lockbox.lockbox_id().as_bytes(),
        format_version: u32::from(lockbox.format_version()),
        format_mode: Some(lockbox.export_migration_format_mode()),
        owner_fingerprint: lockbox.owner_inspection().map_err(core_error)?.fingerprint,
        content_key: SecretBytes::new(secret_bytes(&content_key)?),
        key_directory: SecretBytes::new(key_directory),
        description: lockbox.description().map_err(core_error)?,
    }))?;

    let root = LockboxPath::new("/").map_err(core_error)?;
    let mut options = ListOptions::new(&root);
    options.recursive = true;
    let mut file_id = 0u64;
    for entry in lockbox.list(options).map_err(core_error)? {
        let entry = entry.map_err(core_error)?;
        match entry.kind {
            LockboxEntryKind::Directory => {
                writer.write_json(&MigrationRecord::Archive(ArchiveRecord::Directory {
                    path: entry.path.to_string(),
                    permissions: Some(entry.permissions),
                }))?;
            }
            LockboxEntryKind::Symlink => {
                let target = lockbox
                    .get_symlink_target(&entry.path)
                    .map_err(core_error)?;
                writer.write_json(&MigrationRecord::Archive(ArchiveRecord::Symlink {
                    path: entry.path.to_string(),
                    target: target.to_string(),
                    permissions: Some(entry.permissions),
                }))?;
            }
            LockboxEntryKind::File => {
                file_id = file_id.saturating_add(1);
                writer.write_json(&MigrationRecord::Archive(ArchiveRecord::FileStart {
                    file_id,
                    path: entry.path.to_string(),
                    size: entry.len,
                    permissions: Some(entry.permissions),
                }))?;
                let mut reader = lockbox.open_file(&entry.path).map_err(core_error)?;
                let mut offset = 0u64;
                let mut digest = Sha256::new();
                let mut chunk = vec![0u8; FILE_CHUNK_BYTES];
                loop {
                    let read = reader.read(&mut chunk).map_err(io_error)?;
                    if read == 0 {
                        break;
                    }
                    digest.update(&chunk[..read]);
                    let mut frame = Vec::with_capacity(16 + read);
                    frame.extend_from_slice(&file_id.to_le_bytes());
                    frame.extend_from_slice(&offset.to_le_bytes());
                    frame.extend_from_slice(&chunk[..read]);
                    writer.write_raw(&frame)?;
                    offset = offset.saturating_add(read as u64);
                }
                writer.write_json(&MigrationRecord::Archive(ArchiveRecord::FileEnd {
                    file_id,
                    size: offset,
                    sha256: digest.finalize().into(),
                }))?;
            }
        }
    }

    for (name, sensitivity) in lockbox.list_variables().map_err(core_error)? {
        let value = match sensitivity {
            VariableSensitivity::Normal => lockbox
                .get_variable(&name)
                .map_err(core_error)?
                .unwrap_or_default()
                .into_bytes(),
            VariableSensitivity::Secret => lockbox
                .with_secret_variable(&name, |value| value.with_bytes(|bytes| bytes.to_vec()))
                .map_err(core_error)?
                .ok_or_else(|| MigrationError::CorruptFrame("missing secret variable".into()))?
                .map_err(core_error)?,
        };
        let description = lockbox.variable_description(&name).map_err(core_error)?;
        let sensitivity = match sensitivity {
            VariableSensitivity::Normal => "normal",
            VariableSensitivity::Secret => "secret",
        }
        .to_string();
        let name = name.to_string();
        let value = SecretBytes::new(value);
        let record = if description.is_some() {
            ArchiveRecord::VariableWithDescription {
                name,
                sensitivity,
                value,
                description,
            }
        } else {
            ArchiveRecord::Variable {
                name,
                sensitivity,
                value,
            }
        };
        writer.write_json(&MigrationRecord::Archive(record))?;
    }

    for latest in lockbox.list_form_definitions().map_err(core_error)? {
        for definition in lockbox
            .list_form_definition_revisions(&latest.type_id)
            .map_err(core_error)?
        {
            let field_descriptions = lockbox
                .form_field_descriptions(&definition)
                .map_err(core_error)?;
            let definition = form_to_record(definition);
            let record = if field_descriptions.is_empty() {
                ArchiveRecord::FormDefinition(definition)
            } else {
                ArchiveRecord::FormDefinitionWithDescriptions {
                    definition,
                    field_descriptions,
                }
            };
            writer.write_json(&MigrationRecord::Archive(record))?;
        }
    }
    for record in lockbox.list_form_records().map_err(core_error)? {
        let mut values = Vec::with_capacity(record.values.len());
        for value in record.values {
            let (secret, bytes) = match value.value {
                FormValue::Normal(value) => (false, value.into_bytes()),
                FormValue::Secret(value) => (
                    true,
                    value
                        .with_bytes(|bytes| bytes.to_vec())
                        .map_err(core_error)?,
                ),
            };
            values.push(FormValueRecord {
                field_id: value.field_id,
                captured_label: value.captured_label,
                kind: form_kind_name(value.kind).to_string(),
                secret,
                value: SecretBytes::new(bytes),
            });
        }
        let description = record.description;
        let record = FormRecordValue {
            path: record.path.to_string(),
            name: record.name,
            type_id: record.type_id.to_string(),
            definition_alias: record.definition_alias,
            definition_revision: record.definition_revision,
            values,
        };
        let record = if description.is_some() {
            ArchiveRecord::FormRecordWithDescription {
                record,
                description,
            }
        } else {
            ArchiveRecord::FormRecord(record)
        };
        writer.write_json(&MigrationRecord::Archive(record))?;
    }
    let count = writer.records_written();
    writer.write_json(&MigrationRecord::Archive(ArchiveRecord::End {
        record_count: count,
    }))?;
    writer.finish()?;
    Ok(count + 1)
}

/// Imports archive.
pub fn import_archive<P: MigrationPassphrase + ?Sized>(
    artifact: &Path,
    artifact_passphrase: &P,
    output: &Path,
    signing_key: &OwnerSigningKeyPair,
) -> Result<u64> {
    import_with_owner(artifact, artifact_passphrase, output, |created, owner| {
        if owner.is_some_and(|expected| signing_key.fingerprint().ok().as_deref() != Some(expected))
        {
            return Err(MigrationError::InvalidHeader(
                "the established owner's signing key is required".into(),
            ));
        }
        created.set_owner_signing_key(signing_key.try_clone().map_err(core_error)?);
        Ok(())
    })
}

/// Import a signed archive using an unlocked Profile without exporting its keys.
pub fn import_archive_with_profile<P: MigrationPassphrase + ?Sized>(
    artifact: &Path,
    artifact_passphrase: &P,
    output: &Path,
    profile: &revault_vault_api::ProtectedProfile,
) -> Result<u64> {
    import_with_owner(artifact, artifact_passphrase, output, |created, owner| {
        let owner =
            owner.ok_or_else(|| MigrationError::InvalidHeader("missing archive owner".into()))?;
        profile
            .sign_migration_destination(created, owner)
            .map_err(core_error)
    })
}

fn import_with_owner<P: MigrationPassphrase + ?Sized>(
    artifact: &Path,
    artifact_passphrase: &P,
    output: &Path,
    attach: impl Fn(&mut Lockbox, Option<&str>) -> Result<()>,
) -> Result<u64> {
    if output.exists() {
        return Err(MigrationError::Io(format!(
            "destination already exists: {}",
            output.display()
        )));
    }
    let file = File::open(artifact).map_err(io_error)?;
    let mut reader =
        ArtifactReader::new_with_passphrase(BufReader::new(file), artifact_passphrase)?;
    if reader.header().artifact_kind != ArtifactKind::Archive {
        return Err(MigrationError::InvalidHeader(
            "artifact is not an archive migration".to_string(),
        ));
    }
    let mut lockbox: Option<Lockbox> = None;
    let upgrade = crate::schema::Upgrade::new(reader.header())?;
    let mut count = 0u64;
    let mut saw_end = false;
    while let Some((frame_type, payload)) = reader.next_frame()? {
        let mut payload = Zeroizing::new(payload);
        if frame_type != JSON_FRAME_TYPE {
            return Err(MigrationError::CorruptFrame(
                "file chunk appears outside a file record".to_string(),
            ));
        }
        let record: MigrationRecord = serde_json::from_slice(&payload)
            .map_err(|err| MigrationError::Serialization(err.to_string()))?;
        payload.zeroize();
        let MigrationRecord::Archive(record) = upgrade.record(record)? else {
            return Err(MigrationError::CorruptFrame(
                "vault record found in archive artifact".to_string(),
            ));
        };
        let (record, variable_description) = match record {
            ArchiveRecord::VariableWithDescription {
                name,
                sensitivity,
                value,
                description,
            } => (
                ArchiveRecord::Variable {
                    name,
                    sensitivity,
                    value,
                },
                description,
            ),
            other => (other, None),
        };
        match record {
            ArchiveRecord::VariableWithDescription { .. } => {
                unreachable!("variable record normalized")
            }
            ArchiveRecord::FormDefinitionWithDescriptions {
                definition,
                field_descriptions,
            } => {
                lockbox
                    .as_mut()
                    .ok_or_else(|| MigrationError::CorruptFrame("archive start is missing".into()))?
                    .import_form_definition_with_descriptions(
                        form_from_record(definition)?,
                        field_descriptions,
                    )
                    .map_err(core_error)?;
            }
            ArchiveRecord::FormRecordWithDescription {
                record,
                description,
            } => {
                import_form_record(
                    lockbox.as_mut().ok_or_else(|| {
                        MigrationError::CorruptFrame("archive start is missing".into())
                    })?,
                    record,
                    description,
                )?;
            }
            ArchiveRecord::Start {
                archive_id,
                content_key,
                key_directory,
                description,
                format_mode,
                format_version,
                owner_fingerprint,
                ..
            } => {
                if lockbox.is_some() || count != 0 {
                    return Err(MigrationError::CorruptFrame(
                        "duplicate or misplaced archive start".to_string(),
                    ));
                }
                if format_version < u32::from(LOCKBOX_FORMAT_VERSION) {
                    return Err(MigrationError::InvalidHeader(
                        "legacy archive access must be rekeyed before format-6 import".into(),
                    ));
                }
                let mut created =
                    Lockbox::create_with_lockbox_id(content_key, LockboxId::from_bytes(archive_id));
                if !(1..=u32::from(LOCKBOX_FORMAT_VERSION)).contains(&format_version)
                    || (format_version == 3 && format_mode.unwrap_or(0) == 0)
                    || (format_version < 3 && format_mode.unwrap_or(0) != 0)
                {
                    return Err(MigrationError::CorruptFrame(
                        "archive version and format choices are inconsistent or unsupported".into(),
                    ));
                }
                attach(&mut created, owner_fingerprint.as_deref())?;
                created
                    .import_migration_key_directory(key_directory.as_slice())
                    .map_err(core_error)?;
                created
                    .import_migration_format_mode(format_mode.unwrap_or(0))
                    .map_err(core_error)?;
                if let Some(description) = description {
                    created.set_description(&description).map_err(core_error)?;
                }
                lockbox = Some(created);
            }
            ArchiveRecord::Directory { path, permissions } => {
                let lockbox = lockbox.as_mut().ok_or_else(|| {
                    MigrationError::CorruptFrame("archive start is missing".to_string())
                })?;
                let path = LockboxPath::new(path).map_err(core_error)?;
                lockbox.create_dir(&path, true).map_err(core_error)?;
                if let Some(permissions) = permissions {
                    lockbox
                        .set_permissions(&path, permissions)
                        .map_err(core_error)?;
                }
            }
            ArchiveRecord::FileStart {
                file_id,
                path,
                size,
                permissions,
            } => {
                let lockbox = lockbox.as_mut().ok_or_else(|| {
                    MigrationError::CorruptFrame("archive start is missing".to_string())
                })?;
                let path = LockboxPath::new(path).map_err(core_error)?;
                let mut handle = lockbox
                    .open_file_for_write(
                        &path,
                        OpenFileOptions {
                            create: true,
                            truncate: true,
                            permissions,
                        },
                    )
                    .map_err(core_error)?;
                let mut offset = 0u64;
                let mut digest = Sha256::new();
                loop {
                    let Some((next_type, next_payload)) = reader.next_frame()? else {
                        return Err(MigrationError::Incomplete);
                    };
                    let mut next_payload = Zeroizing::new(next_payload);
                    if next_type == RAW_FRAME_TYPE {
                        if next_payload.len() < 16 {
                            return Err(MigrationError::CorruptFrame(
                                "file chunk header is truncated".to_string(),
                            ));
                        }
                        let chunk_file = u64::from_le_bytes(next_payload[0..8].try_into().unwrap());
                        let chunk_offset =
                            u64::from_le_bytes(next_payload[8..16].try_into().unwrap());
                        if chunk_file != file_id || chunk_offset != offset {
                            return Err(MigrationError::CorruptFrame(
                                "file chunk sequence is invalid".to_string(),
                            ));
                        }
                        let bytes = &next_payload[16..];
                        handle.write_all(bytes).map_err(io_error)?;
                        digest.update(bytes);
                        offset = offset.saturating_add(bytes.len() as u64);
                        count = count.saturating_add(1);
                        next_payload.zeroize();
                        continue;
                    }
                    if next_type != JSON_FRAME_TYPE {
                        return Err(MigrationError::CorruptFrame(
                            "unexpected frame in file record".to_string(),
                        ));
                    }
                    let end: MigrationRecord = serde_json::from_slice(&next_payload)
                        .map_err(|err| MigrationError::Serialization(err.to_string()))?;
                    next_payload.zeroize();
                    let MigrationRecord::Archive(ArchiveRecord::FileEnd {
                        file_id: end_id,
                        size: end_size,
                        sha256,
                    }) = end
                    else {
                        return Err(MigrationError::CorruptFrame(
                            "file record does not end with file_end".to_string(),
                        ));
                    };
                    let actual_sha256: [u8; 32] = digest.clone().finalize().into();
                    if end_id != file_id
                        || end_size != size
                        || offset != size
                        || sha256 != actual_sha256
                    {
                        return Err(MigrationError::CorruptFrame(
                            "file size or checksum mismatch".to_string(),
                        ));
                    }
                    handle.flush().map_err(core_error)?;
                    count = count.saturating_add(1);
                    break;
                }
            }
            ArchiveRecord::Symlink {
                path,
                target,
                permissions,
            } => {
                let lockbox = lockbox.as_mut().ok_or_else(|| {
                    MigrationError::CorruptFrame("archive start is missing".into())
                })?;
                let path = LockboxPath::new(path).map_err(core_error)?;
                lockbox
                    .add_symlink(&path, &LockboxPath::new(target).map_err(core_error)?, false)
                    .map_err(core_error)?;
                if let Some(permissions) = permissions {
                    lockbox
                        .set_permissions(&path, permissions)
                        .map_err(core_error)?;
                }
            }
            ArchiveRecord::Variable {
                name,
                sensitivity,
                value,
            } => {
                let lockbox = lockbox.as_mut().ok_or_else(|| {
                    MigrationError::CorruptFrame("archive start is missing".into())
                })?;
                let name = VariableName::new(name).map_err(core_error)?;
                match sensitivity.as_str() {
                    "normal" => lockbox
                        .set_variable(
                            &name,
                            &String::from_utf8(value.into_vec()).map_err(|_| {
                                MigrationError::Serialization(
                                    "normal variable is not UTF-8".to_string(),
                                )
                            })?,
                        )
                        .map_err(core_error)?,
                    "secret" => lockbox
                        .set_secret_variable(
                            &name,
                            &SecretString::try_from_bytes(value.into_vec()).map_err(core_error)?,
                        )
                        .map_err(core_error)?,
                    _ => {
                        return Err(MigrationError::Serialization(format!(
                            "unknown variable sensitivity {sensitivity}"
                        )))
                    }
                }
                if let Some(description) = variable_description {
                    lockbox
                        .set_variable_description(&name, &description)
                        .map_err(core_error)?;
                }
            }
            ArchiveRecord::FormDefinition(value) => {
                lockbox
                    .as_mut()
                    .ok_or_else(|| MigrationError::CorruptFrame("archive start is missing".into()))?
                    .import_form_definition(form_from_record(value)?)
                    .map_err(core_error)?;
            }
            ArchiveRecord::FormRecord(value) => {
                import_form_record(
                    lockbox.as_mut().ok_or_else(|| {
                        MigrationError::CorruptFrame("archive start is missing".into())
                    })?,
                    value,
                    None,
                )?;
            }
            ArchiveRecord::End { record_count } => {
                if record_count != count {
                    return Err(MigrationError::CorruptFrame(format!(
                        "archive record count mismatch: expected {record_count}, got {count}"
                    )));
                }
                saw_end = true;
            }
            ArchiveRecord::FileChunk { .. } | ArchiveRecord::FileEnd { .. } => {
                return Err(MigrationError::CorruptFrame(
                    "misplaced file record".to_string(),
                ));
            }
        }
        count = count.saturating_add(1);
    }
    if !reader.is_complete() || !saw_end {
        return Err(MigrationError::Incomplete);
    }
    let mut lockbox = lockbox.ok_or(MigrationError::Incomplete)?;
    lockbox.commit().map_err(core_error)?;
    lockbox.write_to_path(output).map_err(core_error)?;
    Ok(count)
}

/// Verifies archive artifact.
pub fn verify_archive_artifact<P: MigrationPassphrase + ?Sized>(
    path: &Path,
    passphrase: &P,
) -> Result<u64> {
    let file = File::open(path).map_err(io_error)?;
    let mut reader = ArtifactReader::new_with_passphrase(BufReader::new(file), passphrase)?;
    if reader.header().artifact_kind != ArtifactKind::Archive {
        return Err(MigrationError::InvalidHeader(
            "artifact is not an archive migration".to_string(),
        ));
    }
    let mut count = 0u64;
    let mut saw_start = false;
    let mut saw_end = false;
    let mut file_state: Option<(u64, u64, u64, Sha256)> = None;
    while let Some((frame_type, payload)) = reader.next_frame()? {
        let mut payload = Zeroizing::new(payload);
        if saw_end {
            return Err(MigrationError::CorruptFrame(
                "archive record appears after end".to_string(),
            ));
        }
        if frame_type == RAW_FRAME_TYPE {
            let Some((file_id, expected_size, offset, digest)) = file_state.as_mut() else {
                return Err(MigrationError::CorruptFrame(
                    "file chunk appears outside a file record".to_string(),
                ));
            };
            if payload.len() < 16 {
                return Err(MigrationError::CorruptFrame(
                    "file chunk header is truncated".to_string(),
                ));
            }
            let chunk_file = u64::from_le_bytes(payload[0..8].try_into().unwrap());
            let chunk_offset = u64::from_le_bytes(payload[8..16].try_into().unwrap());
            if chunk_file != *file_id || chunk_offset != *offset {
                return Err(MigrationError::CorruptFrame(
                    "file chunk sequence is invalid".to_string(),
                ));
            }
            let bytes = &payload[16..];
            *offset = offset.saturating_add(bytes.len() as u64);
            if *offset > *expected_size {
                return Err(MigrationError::CorruptFrame(
                    "file chunks exceed the declared size".to_string(),
                ));
            }
            digest.update(bytes);
            count = count.saturating_add(1);
            payload.zeroize();
            continue;
        }
        if frame_type != JSON_FRAME_TYPE {
            return Err(MigrationError::CorruptFrame(
                "unknown archive migration frame".to_string(),
            ));
        }
        let record: MigrationRecord = serde_json::from_slice(&payload)
            .map_err(|err| MigrationError::Serialization(err.to_string()))?;
        payload.zeroize();
        let MigrationRecord::Archive(record) = record else {
            return Err(MigrationError::CorruptFrame(
                "vault record found in archive artifact".to_string(),
            ));
        };
        match record {
            ArchiveRecord::Start { .. } if !saw_start && count == 0 => saw_start = true,
            ArchiveRecord::Start { .. } => {
                return Err(MigrationError::CorruptFrame(
                    "duplicate or misplaced archive start".to_string(),
                ));
            }
            ArchiveRecord::FileStart { file_id, size, .. } if saw_start && file_state.is_none() => {
                file_state = Some((file_id, size, 0, Sha256::new()));
            }
            ArchiveRecord::FileEnd {
                file_id,
                size,
                sha256,
            } => {
                let Some((open_id, expected_size, offset, digest)) = file_state.take() else {
                    return Err(MigrationError::CorruptFrame(
                        "file end appears outside a file record".to_string(),
                    ));
                };
                let actual: [u8; 32] = digest.finalize().into();
                if file_id != open_id
                    || size != expected_size
                    || offset != expected_size
                    || sha256 != actual
                {
                    return Err(MigrationError::CorruptFrame(
                        "file size or checksum mismatch".to_string(),
                    ));
                }
            }
            ArchiveRecord::FileChunk { .. } => {
                return Err(MigrationError::CorruptFrame(
                    "JSON file chunk is not supported".to_string(),
                ));
            }
            ArchiveRecord::End { record_count }
                if saw_start && file_state.is_none() && !saw_end =>
            {
                if record_count != count {
                    return Err(MigrationError::CorruptFrame(format!(
                        "archive record count mismatch: expected {record_count}, got {count}"
                    )));
                }
                saw_end = true;
            }
            ArchiveRecord::End { .. } => {
                return Err(MigrationError::CorruptFrame(
                    "misplaced archive end".to_string(),
                ));
            }
            _ if !saw_start || file_state.is_some() => {
                return Err(MigrationError::CorruptFrame(
                    "archive record appears in an invalid position".to_string(),
                ));
            }
            _ => {}
        }
        count = count.saturating_add(1);
    }
    if !reader.is_complete() || !saw_start || !saw_end || file_state.is_some() {
        return Err(MigrationError::Incomplete);
    }
    Ok(count)
}

/// Re-encrypts and advances an archive migration artifact through each
/// registered logical schema step. Schema 2 adds explicit directories,
/// symlink permissions, and archive descriptions. Schema-1 artifacts remain
/// readable, but data never recorded by schema 1 cannot be reconstructed.
pub fn upgrade_archive_artifact<P: MigrationPassphrase + ?Sized>(
    input: &Path,
    output: &Path,
    passphrase: &P,
) -> Result<u64> {
    let file = File::open(input).map_err(io_error)?;
    let mut reader = ArtifactReader::new_with_passphrase(BufReader::new(file), passphrase)?;
    if reader.header().artifact_kind != ArtifactKind::Archive {
        return Err(MigrationError::InvalidHeader(
            "artifact is not an archive migration".to_string(),
        ));
    }
    let upgrade = crate::schema::Upgrade::new(reader.header())?;
    let header = MigrationHeader {
        artifact_kind: ArtifactKind::Archive,
        source_native_version: reader.header().source_native_version,
        migration_schema_version: crate::schema::CURRENT,
        target_native_version: Some(u32::from(LOCKBOX_FORMAT_VERSION)),
        operation_id: reader.header().operation_id,
    };
    let mut writer = ArtifactWriter::new_with_passphrase(
        BufWriter::new(create_new(output)?),
        header,
        passphrase,
    )?;
    let mut count = 0u64;
    while let Some((frame_type, payload)) = reader.next_frame()? {
        let mut payload = Zeroizing::new(payload);
        match frame_type {
            JSON_FRAME_TYPE => {
                let record: MigrationRecord = serde_json::from_slice(&payload)
                    .map_err(|err| MigrationError::Serialization(err.to_string()))?;
                writer.write_json(&upgrade.record(record)?)?;
                payload.zeroize();
            }
            RAW_FRAME_TYPE => {
                writer.write_raw(&payload)?;
                payload.zeroize();
            }
            _ => {
                return Err(MigrationError::CorruptFrame(
                    "unknown archive migration frame".to_string(),
                ));
            }
        }
        count = count.saturating_add(1);
    }
    if !reader.is_complete() {
        return Err(MigrationError::Incomplete);
    }
    writer.finish()?;
    Ok(count)
}

fn import_form_record(
    lockbox: &mut Lockbox,
    value: FormRecordValue,
    description: Option<String>,
) -> Result<()> {
    let path = LockboxPath::new(value.path).map_err(core_error)?;
    let mut values = Vec::with_capacity(value.values.len());
    for field in value.values {
        let text = String::from_utf8(field.value.into_vec()).map_err(|_| {
            MigrationError::Serialization("form field value is not UTF-8".to_string())
        })?;
        let form_value = if field.secret {
            FormValue::secret(SecretString::try_from_bytes(text.into_bytes()).map_err(core_error)?)
        } else {
            FormValue::normal(text)
        };
        values.push(FormFieldValue {
            field_id: field.field_id,
            captured_label: field.captured_label,
            kind: parse_form_kind(&field.kind)?,
            value: form_value,
        });
    }
    lockbox
        .import_migration_form_record(FormRecord {
            description,
            path,
            name: value.name,
            type_id: FormTypeId::new(value.type_id).map_err(core_error)?,
            definition_alias: value.definition_alias,
            definition_revision: value.definition_revision,
            values,
        })
        .map_err(core_error)
}

fn form_to_record(value: FormDefinition) -> FormDefinitionRecord {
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
                kind: form_kind_name(field.kind).to_string(),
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

fn form_kind_name(value: FormFieldKind) -> &'static str {
    match value {
        FormFieldKind::Text => "text",
        FormFieldKind::Secret => "secret",
        FormFieldKind::Url => "url",
        FormFieldKind::Email => "email",
        FormFieldKind::Date => "date",
        FormFieldKind::Month => "month",
        FormFieldKind::Notes => "notes",
        FormFieldKind::Number => "number",
    }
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

/// Read the verified source owner recorded in an encrypted migration artifact.
pub fn archive_owner_fingerprint<P: MigrationPassphrase + ?Sized>(
    artifact: &Path,
    passphrase: &P,
) -> Result<Option<String>> {
    let mut reader = ArtifactReader::new_with_passphrase(
        BufReader::new(File::open(artifact).map_err(io_error)?),
        passphrase,
    )?;
    match reader.next_json::<MigrationRecord>()? {
        Some(MigrationRecord::Archive(ArchiveRecord::Start {
            owner_fingerprint, ..
        })) => Ok(owner_fingerprint),
        _ => Err(MigrationError::CorruptFrame(
            "missing archive identity".into(),
        )),
    }
}

/// Stream-verify every exported logical record and byte against a migration output.
/// The temporary comparison artifact is encrypted and removed on success or error.
pub fn verify_imported_archive<P: MigrationPassphrase + ?Sized>(
    artifact: &Path,
    passphrase: &P,
    output: &Path,
) -> Result<()> {
    verify_archive_artifact(artifact, passphrase)?;
    let mut source = ArtifactReader::new_with_passphrase(
        BufReader::new(File::open(artifact).map_err(io_error)?),
        passphrase,
    )?;
    let Some(MigrationRecord::Archive(ArchiveRecord::Start { content_key, .. })) =
        source.next_json::<MigrationRecord>()?
    else {
        return Err(MigrationError::CorruptFrame(
            "missing archive identity".into(),
        ));
    };
    let opened = Lockbox::open(output, revault_lockbox_api::LockboxOpen::Unencrypted)
        .or_else(|_| {
            Lockbox::open(
                output,
                revault_lockbox_api::LockboxOpen::ContentKey(SecretVec::try_from_slice(
                    content_key.as_slice(),
                )?),
            )
        })
        .map_err(core_error)?;
    opened.inspector().verify_storage().map_err(core_error)?;
    let mut id = [0u8; 16];
    getrandom::fill(&mut id).map_err(|err| MigrationError::Io(err.to_string()))?;
    let temporary = output.with_file_name(format!(
        ".migration-verify-{:032x}",
        u128::from_le_bytes(id)
    ));
    let result = (|| {
        export_archive(&opened, &temporary, passphrase, id)?;
        let mut expected = ArtifactReader::new_with_passphrase(
            BufReader::new(File::open(artifact).map_err(io_error)?),
            passphrase,
        )?;
        let mut actual = ArtifactReader::new_with_passphrase(
            BufReader::new(File::open(&temporary).map_err(io_error)?),
            passphrase,
        )?;
        loop {
            match (expected.next_frame()?, actual.next_frame()?) {
                (None, None) => return Ok(()),
                (Some((a_type, a)), Some((b_type, b))) if a_type == b_type => {
                    let a = Zeroizing::new(a);
                    let b = Zeroizing::new(b);
                    let matches = if a_type == RAW_FRAME_TYPE {
                        *a == *b
                    } else {
                        let a_record: MigrationRecord = serde_json::from_slice(&a)
                            .map_err(|err| MigrationError::Serialization(err.to_string()))?;
                        let b_record: MigrationRecord = serde_json::from_slice(&b)
                            .map_err(|err| MigrationError::Serialization(err.to_string()))?;
                        match (&a_record, &b_record) {
                            (MigrationRecord::Archive(ArchiveRecord::Start { archive_id:a_id, content_key:a_key, key_directory:a_dir, description:a_desc, format_mode:a_mode, owner_fingerprint:a_owner, .. }),
                             MigrationRecord::Archive(ArchiveRecord::Start { archive_id:b_id, content_key:b_key, key_directory:b_dir, description:b_desc, format_mode:b_mode, owner_fingerprint:b_owner, .. })) => {
                                a_id == b_id && a_key.as_slice() == b_key.as_slice() && a_desc == b_desc
                                && (a_mode.unwrap_or(0) == 0 || a_mode == b_mode)
                                && (a_owner.is_none() || a_owner == b_owner)
                                && Lockbox::<revault_lockbox_api::ReadOnly>::migration_access_identity(a_dir.as_slice()).map_err(core_error)? == Lockbox::<revault_lockbox_api::ReadOnly>::migration_access_identity(b_dir.as_slice()).map_err(core_error)?
                            },
                            _ => Zeroizing::new(serde_json::to_vec(&a_record).map_err(|err| MigrationError::Serialization(err.to_string()))?) == Zeroizing::new(serde_json::to_vec(&b_record).map_err(|err| MigrationError::Serialization(err.to_string()))?),
                        }
                    };
                    if !matches {
                        return Err(MigrationError::CorruptFrame(
                            "migration output differs from the authoritative source".into(),
                        ));
                    }
                }
                _ => {
                    return Err(MigrationError::CorruptFrame(
                        "migration output record count differs from source".into(),
                    ))
                }
            }
        }
    })();
    if temporary.exists() {
        std::fs::remove_file(&temporary).map_err(io_error)?;
    }
    result
}

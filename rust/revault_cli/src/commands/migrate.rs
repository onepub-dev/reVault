use super::context::{
    cli_error, default_vault, open_default_vault_with_password, open_existing_read_only,
    remember_default_vault_password_with_warning, vault_password_without_open, Access, CliResult,
};
use super::migration_exporters::{capabilities_match, ExporterRelease};
use crate::secret_prompt::prompt_secret;
use clap::ArgMatches;
use revault_lockbox_api::{
    probe_lockbox_format_version, Lockbox, LockboxOpen, OwnerSigningKeyPair, SecretString,
    SecretVec, LOCKBOX_FORMAT_VERSION,
};
use revault_migration::{
    export_archive, export_vault, import_archive, import_vault, upgrade_archive_artifact,
    upgrade_vault_artifact, verify_archive_artifact, verify_vault_artifact, ArtifactKind,
    MigrationJournal, MigrationPassphrase, MigrationStage,
};
use revault_vault_api::{
    default_vault_dir, ContentKeyStore, VaultDirectory, CURRENT_VAULT_STRUCTURE_VERSION,
};
use sha2::{Digest, Sha256};
use std::env;
use std::fs::{self, File};
use std::io::{BufRead, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

pub(crate) fn run_matches(matches: &ArgMatches, access: &Access) -> CliResult<()> {
    match matches.subcommand() {
        Some(("vault", sub)) => vault_matches(sub),
        Some(("lockbox", sub)) => lockbox_matches(sub, access),
        Some(("all", sub)) => migrate_all(access, sub),
        Some((other, _)) => Err(cli_error(format!("unknown migration command: {other}"))),
        None => Err(cli_error("migrate requires vault, lockbox, or all")),
    }
}

fn migrate_all(access: &Access, args: &ArgMatches) -> CliResult<()> {
    if super::command_lockbox().is_some() {
        return Err(cli_error(
            "migrate all is not lockbox-scoped; run `lbx doctor migrate all --replace`",
        ));
    }
    let vault_root = default_vault_dir()?;
    if !vault_root.join("local-vault.lbox").try_exists()? {
        let password = vault_password_without_open()?;
        if !recover_interrupted_replacement(&vault_root, ArtifactKind::Vault, &password)? {
            return Err(cli_error(
                "migrate all requires an existing local Vault; no Vault was created",
            ));
        }
    }
    println!("Migrating Vault: {}", vault_root.display());
    migrate_vault(true, None, None)?;
    let known = default_vault()?.list_known_lockboxes()?;
    let mut paths = std::collections::BTreeSet::new();
    let mut succeeded = 0;
    let mut failed = 0;
    for lockbox in known {
        if !paths.insert(lockbox.path.clone()) {
            continue;
        }
        println!("Migrating Lockbox: {}", lockbox.path);
        super::set_command_lockbox(Some(lockbox.path.clone()));
        super::COMMAND_LOCKBOX_ID.with(|id| *id.borrow_mut() = Some(lockbox.lockbox_id));
        let result = (|| {
            if !Path::new(&lockbox.path).try_exists()? {
                let password = vault_password_without_open()?;
                if !recover_interrupted_replacement(
                    Path::new(&lockbox.path),
                    ArtifactKind::Archive,
                    &password,
                )? {
                    return Err(cli_error("known Lockbox is missing; restore it at its recorded path and retry, or forget its Vault record"));
                }
            }
            let version = probe_archive_path(Path::new(&lockbox.path))?;
            if version == u32::from(LOCKBOX_FORMAT_VERSION) {
                super::aliases::check_identity(&lockbox.path, lockbox.lockbox_id)?;
            }
            // Historical formats need their frozen exporters. The imported output's
            // preserved identity is checked before replacing the source below.
            migrate_archive(PathBuf::from(&lockbox.path), true, None, None, access, args)
        })();
        super::set_command_lockbox(None);
        super::COMMAND_LOCKBOX_ID.with(|id| *id.borrow_mut() = None);
        match result {
            Ok(()) => {
                succeeded += 1;
                println!("Completed Lockbox: {}", lockbox.path);
            }
            Err(error) => {
                failed += 1;
                eprintln!("Failed Lockbox {}: {error}", lockbox.path);
            }
        }
    }
    println!("Migration summary: Vault complete; {succeeded} Lockboxes complete; {failed} failed.");
    let pending = default_vault()?.pending_contact_restorations()?;
    for entry in &pending {
        for name in entry.contacts.keys() {
            println!("Pending Contact: {name} on {}", entry.path);
        }
        if entry.removed_passwords > 0 {
            println!("Password access needs review on {}", entry.path);
        }
        if entry.unidentified != 0 {
            println!(
                "{} unidentified recipient(s) on {}",
                entry.unidentified, entry.path
            );
        }
    }
    if !pending.is_empty() {
        println!("Review former recipients with lbx vault contact pending.");
    }
    if failed > 0 {
        return Err(cli_error("some known Lockboxes could not be migrated; resolve the reported failures and rerun `lbx doctor migrate all --replace`"));
    }
    Ok(())
}

fn vault_matches(matches: &ArgMatches) -> CliResult<()> {
    match matches.subcommand() {
        Some(("export", sub)) => vault_export(sub),
        Some(("upgrade", sub)) => vault_upgrade(sub),
        Some(("import", sub)) => vault_import(sub),
        Some(("verify", sub)) => vault_verify(sub),
        Some((other, _)) => Err(cli_error(format!(
            "unknown vault migration command: {other}"
        ))),
        None => migrate_vault_direct(matches),
    }
}

fn lockbox_matches(matches: &ArgMatches, access: &Access) -> CliResult<()> {
    match matches.subcommand() {
        Some(("export", sub)) => archive_export(sub, access),
        Some(("upgrade", sub)) => archive_upgrade(sub),
        Some(("import", sub)) => archive_import(sub),
        Some(("verify", sub)) => archive_verify(sub),
        Some((other, _)) => Err(cli_error(format!(
            "unknown lockbox migration command: {other}"
        ))),
        None => migrate_archive_direct(matches, access),
    }
}

fn vault_export(matches: &ArgMatches) -> CliResult<()> {
    let output = required_path(matches, "output")?;
    let stdin_vault = matches.get_flag("vault-password-stdin");
    let stdin_artifact = matches.get_flag("migration-password-stdin");
    let mut stdin_secrets =
        read_secret_lines_stdin(usize::from(stdin_vault) + usize::from(stdin_artifact))?
            .into_iter();
    let vault_password = stdin_vault.then(|| stdin_secrets.next().expect("vault stdin secret"));
    let artifact_password = if stdin_artifact {
        stdin_secrets.next().expect("migration stdin secret")
    } else {
        migration_password()?
    };
    let vault = match vault_password {
        Some(password) => super::context::open_default_vault_with_password(&password)?,
        None => default_vault()?,
    };
    let operation_id = random_id()?;
    let count = export_vault(&vault, &output, &artifact_password, operation_id)?;
    println!(
        "Exported {count} vault migration records to {}",
        output.display()
    );
    Ok(())
}

fn vault_upgrade(matches: &ArgMatches) -> CliResult<()> {
    let input = required_path(matches, "artifact")?;
    let output = required_path(matches, "output")?;
    let password = migration_password()?;
    let count = upgrade_vault_artifact(&input, &output, &password)?;
    println!(
        "Upgraded {count} vault migration records to {}",
        output.display()
    );
    Ok(())
}

fn vault_import(matches: &ArgMatches) -> CliResult<()> {
    let input = required_path(matches, "artifact")?;
    let output = required_path(matches, "output")?;
    let artifact_password = migration_password()?;
    let vault_password = vault_password_without_open()?;
    let count = verify_vault_artifact(&input, &artifact_password)?;
    revault_migration::import_rekeyed_logical_vault(
        &input,
        &artifact_password,
        &output,
        &vault_password,
    )?;
    println!(
        "Imported {count} vault migration records into {}",
        output.display()
    );
    Ok(())
}

fn vault_verify(matches: &ArgMatches) -> CliResult<()> {
    let input = required_path(matches, "artifact")?;
    let password = migration_password()?;
    let count = verify_vault_artifact(&input, &password)?;
    println!("Vault migration artifact is valid ({count} records).");
    Ok(())
}

fn archive_source(matches: &ArgMatches) -> CliResult<String> {
    match (
        super::command_lockbox(),
        matches.get_one::<String>("lockbox"),
    ) {
        (Some(_), Some(_)) => Err(cli_error(
            "pass the lockbox either before doctor or as the migration argument, not both",
        )),
        (Some(path), None) => Ok(path),
        (None, Some(value)) => {
            let (path, identity) = super::aliases::resolve(value)?;
            super::COMMAND_LOCKBOX_ID.with(|id| *id.borrow_mut() = identity);
            super::set_command_lockbox(Some(path.clone()));
            Ok(path)
        }
        (None, None) => super::default_lockbox_for_command(),
    }
}

fn archive_export(matches: &ArgMatches, access: &Access) -> CliResult<()> {
    let source = archive_source(matches)?;
    let output = required_path(matches, "output")?;
    let artifact_password = if matches.get_flag("migration-password-stdin") {
        read_secret_lines_stdin(1)?.remove(0)
    } else {
        migration_password()?
    };
    let lockbox = open_existing_read_only(&source, access)?;
    let operation_id = random_id()?;
    let count = export_archive(&lockbox, &output, &artifact_password, operation_id)?;
    println!(
        "Exported {count} lockbox migration records to {}",
        output.display()
    );
    Ok(())
}

fn archive_import(matches: &ArgMatches) -> CliResult<()> {
    let input = required_path(matches, "artifact")?;
    let output = PathBuf::from(super::aliases::resolve(&required_string(matches, "output")?)?.0);
    let password = migration_password()?;
    let signing = default_signing_key()?;
    let count = import_archive(&input, &password, &output, &signing)?;
    println!(
        "Imported {count} lockbox migration records into {}",
        output.display()
    );
    Ok(())
}

fn archive_upgrade(matches: &ArgMatches) -> CliResult<()> {
    let input = required_path(matches, "artifact")?;
    let output = required_path(matches, "output")?;
    let password = migration_password()?;
    let count = upgrade_archive_artifact(&input, &output, &password)?;
    println!(
        "Upgraded {count} lockbox migration frames to {}",
        output.display()
    );
    Ok(())
}

fn archive_verify(matches: &ArgMatches) -> CliResult<()> {
    let input = required_path(matches, "artifact")?;
    let password = migration_password()?;
    let count = verify_archive_artifact(&input, &password)?;
    println!("Lockbox migration artifact is valid ({count} frames).");
    Ok(())
}

fn migrate_vault_direct(matches: &ArgMatches) -> CliResult<()> {
    let replace = matches.get_flag("replace");
    let requested_output = matches.get_one::<String>("output").map(PathBuf::from);
    let exporter = matches.get_one::<String>("exporter").map(PathBuf::from);
    migrate_vault(replace, requested_output, exporter)
}

fn migrate_vault(
    replace: bool,
    requested_output: Option<PathBuf>,
    exporter: Option<PathBuf>,
) -> CliResult<()> {
    require_destination(replace, requested_output.as_deref(), "vault")?;
    let source = default_vault_dir()?;
    let source_password = vault_password_without_open()?;
    if !source.exists()
        && recover_interrupted_replacement(&source, ArtifactKind::Vault, &source_password)?
    {
        remember_default_vault_password_with_warning(
            &source_password,
            "the interrupted vault replacement completed successfully",
        );
        println!("Completed the interrupted vault replacement.");
        return Ok(());
    }
    let source_container_version = probe_archive_path(&source.join("local-vault.lbox"))?;
    let upgrade_suite = source_container_version == u32::from(LOCKBOX_FORMAT_VERSION)
        && needs_suite_migration(&source.join("local-vault.lbox"))?;
    let source_version = if matches!(source_container_version, 4 | 5) {
        3 // Both frozen exporters require Vault structure 3 for raw records.
    } else {
        probe_vault_source_version(&source, &source_password, exporter.as_deref())?
    };
    if source_version > CURRENT_VAULT_STRUCTURE_VERSION {
        return Err(cli_error(
            "this build cannot migrate a newer Vault structure; use the release that created it",
        ));
    }
    if replace
        && source_version == CURRENT_VAULT_STRUCTURE_VERSION
        && source_container_version == u32::from(LOCKBOX_FORMAT_VERSION)
        && !upgrade_suite
    {
        remember_default_vault_password_with_warning(
            &source_password,
            "the vault passphrase was verified successfully",
        );
        println!(
            "Vault already uses container format {LOCKBOX_FORMAT_VERSION} and structure version {CURRENT_VAULT_STRUCTURE_VERSION}. No migration needed."
        );
        return Ok(());
    }
    // A current structure needs only a container rewrite. Preserve every raw
    // record through the archive workflow, including aliases and credentials
    // that are not represented by historical Vault migration schemas.
    let preserve_records = source_version >= 3;
    let upgrade_devices =
        source_version == 3 && source_container_version == u32::from(LOCKBOX_FORMAT_VERSION);
    let rekey = source_container_version < u32::from(LOCKBOX_FORMAT_VERSION);
    let fingerprint = fingerprint_path(&source.join("local-vault.lbox"))?;
    let operation_id = deterministic_operation_id(
        ArtifactKind::Vault,
        &source,
        requested_output.as_deref(),
        fingerprint,
    );
    let output =
        requested_output.unwrap_or_else(|| temporary_vault_destination(&source, operation_id));
    let work_dir = migration_work_dir(&source, operation_id)?;
    let artifact = work_dir.join("vault.source.migration");
    let upgraded = work_dir.join("vault.latest.migration");
    let journal_path = work_dir.join("vault.migration-state");
    let _operation_guard = revault_lockbox_api::ScopedFileLock::acquire(
        &work_dir.join("vault-operation"),
        revault_lockbox_api::FileLockScope::Vault,
    )?;
    reject_unowned_destination(&journal_path, &output)?;
    let initial_journal = new_journal(
        operation_id,
        ArtifactKind::Vault,
        source.clone(),
        source_version,
        CURRENT_VAULT_STRUCTURE_VERSION,
        fingerprint,
        vec![artifact.clone(), upgraded.clone(), output.clone()],
    )?;
    let mut journal = load_or_create_journal(&journal_path, &source_password, initial_journal)?;
    validate_resume(
        &journal,
        ArtifactKind::Vault,
        &source,
        source_version,
        fingerprint,
        &output,
    )?;
    ensure_artifact_key(&mut journal)?;
    let migration_key = journal.artifact_key.try_clone()?;

    if journal.current_stage == MigrationStage::Export {
        let complete = artifact.exists()
            && if preserve_records {
                verify_archive_artifact(&artifact, &migration_key).is_ok()
            } else {
                verify_vault_artifact(&artifact, &migration_key).is_ok()
            };
        if !complete {
            remove_partial(&artifact)?;
            if preserve_records && source_container_version == u32::from(LOCKBOX_FORMAT_VERSION) {
                let mut lockbox = Lockbox::open(
                    &source.join("local-vault.lbox"),
                    LockboxOpen::Password(&source_password),
                )?;
                lockbox.prepare_suite_migration(&[&source_password])?;
                export_archive(&lockbox, &artifact, &migration_key, operation_id)?;
            } else {
                let exporter =
                    resolve_exporter(ArtifactKind::Vault, source_container_version, exporter)?;
                let artifact_password = SecretString::from_secure_vec(migration_key.try_clone()?);
                run_historical_vault_exporter(
                    &exporter,
                    &source,
                    &artifact,
                    &source_password,
                    &artifact_password,
                    preserve_records,
                )?;
                journal.exporter_version = Some(exporter.display().to_string());
            }
        }
        journal.current_stage = MigrationStage::Upgrade;
        save_journal(&mut journal, &journal_path, &source_password)?;
    }
    if journal.current_stage == MigrationStage::Upgrade {
        let complete = upgraded.exists()
            && if preserve_records {
                verify_archive_artifact(&upgraded, &migration_key).is_ok()
            } else {
                verify_vault_artifact(&upgraded, &migration_key).is_ok()
            };
        if !complete {
            remove_partial(&upgraded)?;
            if preserve_records {
                upgrade_archive_artifact(&artifact, &upgraded, &migration_key)?;
            } else {
                upgrade_vault_artifact(&artifact, &upgraded, &migration_key)?;
            }
        }
        journal.current_stage = MigrationStage::Import;
        save_journal(&mut journal, &journal_path, &source_password)?;
    }
    if journal.current_stage == MigrationStage::Import {
        // Rebuild interrupted device conversions from the authenticated artifact.
        let complete = !upgrade_devices
            && output.exists()
            && probe_archive_path(&output.join("local-vault.lbox"))
                .is_ok_and(|version| version == u32::from(LOCKBOX_FORMAT_VERSION))
            && !needs_suite_migration(&output.join("local-vault.lbox"))?
            && VaultDirectory::open_or_create(&output, &source_password)
                .and_then(|vault| {
                    Ok(
                        vault.structure_version()? == CURRENT_VAULT_STRUCTURE_VERSION
                            && (!rekey || vault.migration_rekey_complete()?),
                    )
                })
                .unwrap_or(false);
        if !complete {
            remove_partial(&output)?;
            if preserve_records && rekey {
                revault_migration::import_rekeyed_vault(
                    &upgraded,
                    &migration_key,
                    &output,
                    &source_password,
                )?;
            } else if preserve_records {
                let signer = revault_migration::vault_container_signing_key_from_artifact(
                    &upgraded,
                    &migration_key,
                )?;
                fs::create_dir_all(&output)?;
                fs::set_permissions(&output, fs::metadata(&source)?.permissions())?;
                import_archive(
                    &upgraded,
                    &migration_key,
                    &output.join("local-vault.lbox"),
                    &signer,
                )?;
                fs::set_permissions(
                    output.join("local-vault.lbox"),
                    fs::metadata(source.join("local-vault.lbox"))?.permissions(),
                )?;
                if upgrade_devices {
                    let container = output.join("local-vault.lbox");
                    revault_migration::verify_imported_archive(
                        &upgraded,
                        &migration_key,
                        &container,
                    )?;
                    let staged = VaultDirectory::open_staged_v3(&output, &source_password)?;
                    super::protected::devices::migrate_v3(&staged)?;
                    staged.finish_device_migration()?;
                    drop(staged);
                    journal.verified_output_fingerprint = Some(fingerprint_path(&container)?);
                }
            } else if rekey {
                revault_migration::import_rekeyed_logical_vault(
                    &upgraded,
                    &migration_key,
                    &output,
                    &source_password,
                )?;
            } else {
                import_vault(&upgraded, &migration_key, &output, &source_password)?;
            }
        }
        journal.current_stage = MigrationStage::Validate;
        save_journal(&mut journal, &journal_path, &source_password)?;
    }
    if journal.current_stage == MigrationStage::Validate {
        if probe_archive_path(&output.join("local-vault.lbox"))?
            != u32::from(LOCKBOX_FORMAT_VERSION)
            || needs_suite_migration(&output.join("local-vault.lbox"))?
        {
            return Err(cli_error("migrated vault container validation failed"));
        }
        if preserve_records && !rekey && !upgrade_devices {
            revault_migration::verify_imported_archive(
                &upgraded,
                &migration_key,
                &output.join("local-vault.lbox"),
            )?;
        }
        // Opening the writable Vault exclusively locks its archive on Windows.
        // Require the same output before and after validating it.
        let container = output.join("local-vault.lbox");
        let before_validation = fingerprint_path(&container)?;
        if upgrade_devices && journal.verified_output_fingerprint != Some(before_validation) {
            return Err(cli_error(
                "Staged Vault changed after device migration. Source preserved.",
            ));
        }
        let imported = VaultDirectory::open_file(&container, &source_password)?;
        imported.verify_device_migration()?;
        if imported.structure_version()? != CURRENT_VAULT_STRUCTURE_VERSION {
            return Err(cli_error("migrated vault validation failed"));
        }
        if rekey && !imported.migration_rekey_complete()? {
            return Err(cli_error("migrated vault key rotation is incomplete"));
        }
        if rekey {
            imported.verify_migration_profile_rotation()?;
        }
        drop(imported);
        if fingerprint_path(&container)? != before_validation {
            return Err(cli_error("migrated vault changed during validation"));
        }
        journal.verified_output_fingerprint = Some(before_validation);
        journal.current_stage = if replace {
            MigrationStage::Replace
        } else {
            MigrationStage::Complete
        };
        save_journal(&mut journal, &journal_path, &source_password)?;
    }
    if replace {
        if journal.current_stage != MigrationStage::Replace {
            return Err(cli_error(
                "vault migration journal has an invalid replacement stage",
            ));
        }
        let source_container = source.join("local-vault.lbox");
        let output_container = output.join("local-vault.lbox");
        let _source_guard = revault_lockbox_api::ScopedFileLock::acquire(
            &source_container,
            revault_lockbox_api::FileLockScope::Vault,
        )?;
        let _output_guard = revault_lockbox_api::ScopedFileLock::acquire(
            &output_container,
            revault_lockbox_api::FileLockScope::Vault,
        )?;
        if Some(fingerprint_path(&output_container)?) != journal.verified_output_fingerprint {
            return Err(cli_error(
                "Migrated Vault changed after validation. Source preserved.",
            ));
        }
        if fingerprint_path(&source_container)? != fingerprint {
            return Err(cli_error(
                "source vault changed during migration; source was not replaced",
            ));
        }
        let mut backup = if upgrade_suite {
            suite_backup_path(&source, operation_id)
        } else {
            versioned_backup_path(&source, source_version, CURRENT_VAULT_STRUCTURE_VERSION)
        };
        // Successive container upgrades can share the same Vault structure.
        // Keep the original name when free and preserve any earlier backup.
        if preserve_records && rekey && backup.is_dir() {
            let mut name = source.file_name().unwrap_or_default().to_os_string();
            name.push(format!(
                ".v{source_version}.container-v{source_container_version}-v{LOCKBOX_FORMAT_VERSION}.pre-migration"
            ));
            backup = source.with_file_name(name);
        }
        if backup.try_exists()? || backup.is_symlink() {
            return Err(cli_error(format!(
                "migration backup already exists: {}",
                backup.display()
            )));
        }
        fs::rename(&source, &backup)?;
        if let Err(err) = fs::rename(&output, &source) {
            let _ = fs::rename(&backup, &source);
            return Err(err.into());
        }
        println!("Vault migrated to container format {LOCKBOX_FORMAT_VERSION} and structure version {CURRENT_VAULT_STRUCTURE_VERSION}.");
        println!("Previous vault retained at {}", backup.display());
        remember_default_vault_password_with_warning(
            &source_password,
            "the vault migrated successfully",
        );
    } else {
        println!("Vault migrated to {}", output.display());
    }
    cleanup_work_dir(&work_dir);
    Ok(())
}

fn migrate_archive_direct(matches: &ArgMatches, access: &Access) -> CliResult<()> {
    let source = PathBuf::from(archive_source(matches)?);
    let replace = matches.get_flag("replace");
    let requested_output = matches
        .get_one::<String>("output")
        .map(|value| super::aliases::resolve(value).map(|(path, _)| PathBuf::from(path)))
        .transpose()?;
    let exporter = matches.get_one::<String>("exporter").map(PathBuf::from);
    migrate_archive(source, replace, requested_output, exporter, access, matches)
}

fn migrate_archive(
    source: PathBuf,
    replace: bool,
    requested_output: Option<PathBuf>,
    exporter: Option<PathBuf>,
    access: &Access,
    args: &ArgMatches,
) -> CliResult<()> {
    require_destination(replace, requested_output.as_deref(), "lockbox")?;
    let vault_root = default_vault_dir()?;
    if !vault_root.join("local-vault.lbox").exists() {
        return Err(cli_error(
            "lockbox migration requires a current vault; run `lockbox vault create` first",
        ));
    }
    let vault_password = vault_password_without_open()?;
    probe_archive_path(&vault_root.join("local-vault.lbox"))?;
    let vault_version = VaultDirectory::probe_structure_version(&vault_root, &vault_password)?;
    if vault_version < CURRENT_VAULT_STRUCTURE_VERSION {
        return Err(cli_error(format!(
            "lockbox migration requires the vault to be migrated first; vault format version {vault_version} is older than the current version {CURRENT_VAULT_STRUCTURE_VERSION}. Run `lockbox doctor migrate vault --replace` or migrate it with `--output <directory>`"
        )));
    }
    if vault_version > CURRENT_VAULT_STRUCTURE_VERSION {
        return Err(cli_error(format!(
            "lockbox migration cannot run with a newer vault format version {vault_version}; this build supports version {CURRENT_VAULT_STRUCTURE_VERSION}. Install a newer reVault release"
        )));
    }
    if !source.exists()
        && recover_interrupted_replacement(&source, ArtifactKind::Archive, &vault_password)?
    {
        println!("Completed the interrupted lockbox replacement.");
        return Ok(());
    }
    let source_version = probe_archive_path(&source)?;
    let upgrade_suite =
        source_version == u32::from(LOCKBOX_FORMAT_VERSION) && needs_suite_migration(&source)?;
    if upgrade_suite && exporter.is_some() {
        return Err(cli_error(
            "A cryptographic suite upgrade uses the built-in reader. Omit --exporter.",
        ));
    }
    if replace
        && !upgrade_suite
        && source_version == u32::from(LOCKBOX_FORMAT_VERSION)
        && exporter.is_none()
    {
        let inspection = Lockbox::inspect_file(&source)?;
        // Raw-key and plaintext Lockboxes can have no key directory.
        // Only public format and identity are checked for a no-op.
        if !inspection.header_readable {
            return Err(cli_error("Cannot inspect the current Lockbox header"));
        }
        if super::COMMAND_LOCKBOX_ID.with(|id| {
            id.borrow()
                .is_some_and(|expected| expected != inspection.lockbox_id)
        }) {
            return Err(cli_error("Lockbox identity changed"));
        }
        println!("Lockbox already uses format version {LOCKBOX_FORMAT_VERSION}. No migration needed. Contents were not verified.");
        return Ok(());
    }
    let explicit = args
        .try_get_one::<String>("migration-profile")
        .ok()
        .flatten();
    let builtin = source_version == u32::from(LOCKBOX_FORMAT_VERSION) && exporter.is_none();
    let selected = if let Some(name) = explicit {
        if !builtin || !matches!(access, Access::CacheOnly) {
            return Err(cli_error(
                "--profile requires the built-in reader without a raw key override",
            ));
        }
        Some(name.clone())
    } else if builtin && matches!(access, Access::CacheOnly) {
        super::protected::discover_for_migration(&source.to_string_lossy(), &vault_password)?
    } else {
        None
    };
    let scoped;
    let access = if let Some(name) = selected {
        let vault = open_default_vault_with_password(&vault_password)?;
        let profile = if vault.protected_profile_exists(&name)? {
            super::protected::unlock(&vault, &name, args, "migrate", true)?
        } else {
            vault.select_key_pair(&name)?
        };
        scoped = Access::Protected(Box::new(profile));
        &scoped
    } else {
        access
    };
    let fingerprint = fingerprint_path(&source)?;
    let operation_id = deterministic_operation_id(
        ArtifactKind::Archive,
        &source,
        requested_output.as_deref(),
        fingerprint,
    );
    let output =
        requested_output.unwrap_or_else(|| temporary_archive_destination(&source, operation_id));
    let work_dir = migration_work_dir(&source, operation_id)?;
    let _operation_guard = revault_lockbox_api::ScopedFileLock::acquire(
        &work_dir.join("archive-operation"),
        revault_lockbox_api::FileLockScope::Vault,
    )?;
    let mut source_guard = Some(revault_lockbox_api::ScopedFileLock::read_archive(&source)?);
    if fingerprint_path(&source)? != fingerprint {
        return Err(cli_error(
            "source archive changed before migration acquired its lock",
        ));
    }
    let artifact = work_dir.join("archive.migration");
    let upgraded = work_dir.join("archive.latest.migration");
    let journal_path = work_dir.join("archive.migration-state");
    reject_unowned_destination(&journal_path, &output)?;
    let initial_journal = new_journal(
        operation_id,
        ArtifactKind::Archive,
        source.clone(),
        source_version,
        u32::from(LOCKBOX_FORMAT_VERSION),
        fingerprint,
        vec![artifact.clone(), upgraded.clone(), output.clone()],
    )?;
    let mut journal = load_or_create_journal(&journal_path, &vault_password, initial_journal)?;
    validate_resume(
        &journal,
        ArtifactKind::Archive,
        &source,
        source_version,
        fingerprint,
        &output,
    )?;
    ensure_artifact_key(&mut journal)?;
    let migration_key = journal.artifact_key.try_clone()?;
    if journal.current_stage == MigrationStage::Export {
        let complete =
            artifact.exists() && verify_archive_artifact(&artifact, &migration_key).is_ok();
        if !complete {
            remove_partial(&artifact)?;
            if source_version == u32::from(LOCKBOX_FORMAT_VERSION) && exporter.is_none() {
                let mut lockbox =
                    super::context::open_existing_for_migration(&source.to_string_lossy(), access)
                        .map_err(|error| archive_source_error(&source, error))?;
                if upgrade_suite {
                    prepare_archive_suite_upgrade(&mut lockbox, &vault_password, access)?;
                }
                export_archive(&lockbox, &artifact, &migration_key, operation_id)
                    .map_err(|error| archive_source_error(&source, Box::new(error)))?;
            } else {
                let exporter = resolve_exporter(ArtifactKind::Archive, source_version, exporter)?;
                let artifact_password = SecretString::from_secure_vec(migration_key.try_clone()?);
                let vault = open_archive_migration_keys(&vault_password)?;
                run_historical_archive_exporter(
                    &exporter,
                    &source,
                    &artifact,
                    vault.as_deref(),
                    &vault_password,
                    &artifact_password,
                    access,
                )?;
                journal.exporter_version = Some(exporter.display().to_string());
            }
        }
        journal.current_stage = MigrationStage::Upgrade;
        save_journal(&mut journal, &journal_path, &vault_password)?;
    }
    if journal.current_stage == MigrationStage::Upgrade {
        let complete = upgraded.exists()
            && verify_archive_artifact(&upgraded, &migration_key).is_ok()
            && archive_artifact_has_current_access(&upgraded, &migration_key)?;
        if !complete {
            remove_partial(&upgraded)?;
            if source_version < u32::from(LOCKBOX_FORMAT_VERSION) {
                if fingerprint_path(&source)? != fingerprint {
                    return Err(cli_error(lockbox_not_migrated(
                        &source,
                        "The Lockbox changed during migration.",
                    )));
                }
                let exporter = match journal.exporter_version.as_ref() {
                    Some(path) => PathBuf::from(path),
                    None => resolve_exporter(ArtifactKind::Archive, source_version, None)?,
                };
                let template = archive_rotation_template(
                    &source,
                    &artifact,
                    &migration_key,
                    &vault_password,
                    &exporter,
                    if replace { &source } else { &output },
                    access,
                )?;
                revault_migration::rekey_archive_artifact(
                    &artifact,
                    &upgraded,
                    &migration_key,
                    &template,
                )?;
            } else {
                upgrade_archive_artifact(&artifact, &upgraded, &migration_key)?;
            }
        }
        journal.current_stage = MigrationStage::Import;
        save_journal(&mut journal, &journal_path, &vault_password)?;
    }
    if journal.current_stage == MigrationStage::Import {
        let complete = output.exists()
            && revault_migration::verify_imported_archive(&upgraded, &migration_key, &output)
                .is_ok();
        if !complete {
            remove_partial(&output)?;
            let vault = open_default_vault_with_password(&vault_password)?;
            let owner = revault_migration::archive_owner_fingerprint(&upgraded, &migration_key)?;
            let signing = match owner {
                Some(ref fingerprint) => vault.find_owner_signing_key(fingerprint)?,
                None => Some(vault.load_owner_signing_key(VaultDirectory::DEFAULT_KEY_NAME)?),
            };
            drop(vault);
            if let Some(signing) = signing {
                import_archive(&upgraded, &migration_key, &output, &signing)?;
            } else if let Access::Protected(profile) = access {
                revault_migration::import_archive_with_profile(
                    &upgraded,
                    &migration_key,
                    &output,
                    profile,
                )?;
            } else {
                return Err(cli_error(
                    "the established archive owner's signing key is unavailable",
                ));
            }
        }
        journal.current_stage = MigrationStage::Validate;
        save_journal(&mut journal, &journal_path, &vault_password)?;
    }
    if journal.current_stage == MigrationStage::Validate {
        revault_migration::verify_imported_archive(&upgraded, &migration_key, &output)?;
        journal.current_stage = if replace {
            MigrationStage::Replace
        } else {
            MigrationStage::Complete
        };
        save_journal(&mut journal, &journal_path, &vault_password)?;
    }
    let verified_guard = revault_lockbox_api::ScopedFileLock::read_archive(&output)?;
    revault_migration::verify_imported_archive(&upgraded, &migration_key, &output)?;
    if needs_suite_migration(&output)? {
        return Err(cli_error(
            "Migration output still uses an obsolete cryptographic suite. Source preserved.",
        ));
    }
    let output_id = Lockbox::inspect_file(&output)?.lockbox_id;
    let upgraded_directory = if upgrade_suite && replace {
        let verified =
            super::context::open_existing_for_migration(&output.to_string_lossy(), access)?;
        Some(
            revault_lockbox_api::vault_integration::VaultOpen::export_key_directory_backup(
                &verified,
            )?,
        )
    } else {
        None
    };
    let verified_output = fingerprint_path(&output)?;
    drop(verified_guard);
    if replace {
        source_guard.take();
    }
    let replacement_guard = if replace {
        Some(revault_lockbox_api::ScopedFileLock::acquire(
            &source,
            revault_lockbox_api::FileLockScope::Lockbox,
        )?)
    } else {
        None
    };
    let output_guard = revault_lockbox_api::ScopedFileLock::acquire(
        &output,
        revault_lockbox_api::FileLockScope::Lockbox,
    )?;
    if output_guard.locked_archive_sha256(&output)? != verified_output {
        return Err(cli_error(lockbox_not_migrated(
            &source,
            "The new Lockbox changed after validation.",
        )));
    }
    let guard = replacement_guard
        .as_ref()
        .or(source_guard.as_ref())
        .ok_or_else(|| cli_error("migration lost its source lock"))?;
    if guard.locked_archive_sha256(&source)? != fingerprint {
        return Err(cli_error(lockbox_not_migrated(
            &source,
            "The Lockbox changed during migration.",
        )));
    }
    if replace {
        if let Some(expected) = super::COMMAND_LOCKBOX_ID.with(|id| *id.borrow()) {
            if output_id != expected {
                return Err(cli_error(lockbox_not_migrated(
                    &source,
                    "The new Lockbox ID does not match the ID recorded in the Vault.",
                )));
            }
        }
        let _ = revault_vault_api::local_vault()
            .store()
            .forget_content_key(output_id);
        let backup = if upgrade_suite {
            suite_backup_path(&source, operation_id)
        } else {
            versioned_backup_path(&source, source_version, u32::from(LOCKBOX_FORMAT_VERSION))
        };
        if backup.exists() {
            return Err(cli_error(format!(
                "migration backup already exists: {}",
                backup.display()
            )));
        }
        fs::rename(&source, &backup)?;
        if let Err(err) = fs::rename(&output, &source) {
            let _ = fs::rename(&backup, &source);
            return Err(err.into());
        }
        if let Some(directory) = upgraded_directory {
            let vault = open_default_vault_with_password(&vault_password)?;
            vault.store_key_directory_backup(output_id, &directory)?;
        }
        println!("Lockbox migrated to format version {LOCKBOX_FORMAT_VERSION}.");
        println!("Previous lockbox retained at {}", backup.display());
    } else {
        println!("Lockbox migrated to {}", output.display());
    }
    cleanup_work_dir(&work_dir);
    eprintln!("Rotate stored credentials at their issuer; archive migration cannot invalidate previously exposed credentials.");
    Ok(())
}

fn open_archive_migration_keys(
    password: &SecretString,
) -> CliResult<Option<revault_vault_api::MigrationVault>> {
    let vault = open_default_vault_with_password(password)?;
    // A new Vault has no historical Profiles. Unsigned Lockboxes can still
    // open without credentials or with an explicitly supplied password.
    if vault.migration_rekey_complete()? {
        return Ok(Some(vault.open_migration_vault()?));
    }
    Ok(None)
}

fn archive_artifact_has_current_access(path: &Path, key: &SecretVec) -> CliResult<bool> {
    let mut reader = revault_migration::ArtifactReader::new_with_passphrase(
        std::io::BufReader::new(File::open(path)?),
        key,
    )?;
    Ok(
        matches!(reader.next_json()?, Some(revault_migration::MigrationRecord::Archive(
        revault_migration::ArchiveRecord::Start { format_version, .. }
    )) if format_version == u32::from(LOCKBOX_FORMAT_VERSION)),
    )
}

fn lockbox_not_migrated(path: &Path, reason: &str) -> String {
    let name = path
        .file_name()
        .unwrap_or(path.as_os_str())
        .to_string_lossy();
    format!("{name} was not migrated. {reason}")
}

fn archive_rotation_template(
    source: &Path,
    artifact: &Path,
    migration_key: &SecretVec,
    vault_password: &SecretString,
    exporter: &Path,
    destination: &Path,
    access: &Access,
) -> CliResult<Lockbox> {
    let historical = open_archive_migration_keys(vault_password)?;
    let mut reader = revault_migration::ArtifactReader::new_with_passphrase(
        std::io::BufReader::new(File::open(artifact)?),
        migration_key,
    )?;
    let Some(revault_migration::MigrationRecord::Archive(
        revault_migration::ArchiveRecord::Start {
            archive_id,
            format_mode,
            owner_fingerprint,
            ..
        },
    )) = reader.next_json()?
    else {
        return Err(cli_error("migration artifact is missing source identity"));
    };
    let id = revault_lockbox_api::LockboxId::from_bytes(archive_id);
    if super::COMMAND_LOCKBOX_ID
        .with(|expected| expected.borrow().is_some_and(|expected| expected != id))
    {
        return Err(cli_error(lockbox_not_migrated(
            source,
            "The Lockbox ID does not match the ID recorded in the Vault.",
        )));
    }
    let profiles = historical
        .as_ref()
        .map(|vault| vault.migration_profile_records())
        .transpose()?
        .unwrap_or_default();
    let mut records = Vec::new();
    for profile in &profiles {
        records.push(profile.private_open_key.try_clone()?);
        records.push(profile.owner_signing_key.try_clone()?);
    }
    let mut passwords = Vec::new();
    if let Some(historical) = &historical {
        for name in historical.list_password_profiles()? {
            passwords.push((
                format!("profile:{name}"),
                historical.load_profile_password(&name)?,
            ));
        }
        if let Some(password) = historical.remembered_lockbox_password(id)? {
            passwords.push(("remembered password".into(), password));
        }
    }
    if let Some(password) = SecretString::try_from_env("LOCKBOX_PASSWORD")? {
        passwords.push(("migration password".into(), password));
    }
    for (_, password) in &passwords {
        let mut value = SecretVec::new();
        password.append_to_secure_vec(&mut value)?;
        records.push(value);
    }
    let mut command = Command::new(exporter);
    command.args(["migrate", "archive", "export"]).arg(source);
    if let Access::ContentKey(key) = access {
        records.insert(0, key.try_clone()?);
        command.arg("--framed-key");
    }
    let mut child = command
        .args(["--classify-access", "--output"])
        .arg(artifact)
        .arg("--password-count")
        .arg(passwords.len().to_string())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()?;
    let artifact_password = SecretString::from_secure_vec(migration_key.try_clone()?);
    write_subprocess_secrets(&mut child, &[vault_password, &artifact_password], &records)?;
    let result = child.wait_with_output()?;
    if !result.status.success() {
        return Err(cli_error(lockbox_not_migrated(
            source,
            "The historical exporter could not determine who has access to this Lockbox.",
        )));
    }
    #[derive(serde::Deserialize)]
    struct Classification {
        owner_profile: Option<usize>,
        local_profiles: Vec<usize>,
        local_passwords: Vec<usize>,
        removed_slots: Vec<u64>,
        removed_passwords: u64,
    }
    let classified: Classification = serde_json::from_slice(&result.stdout)?;
    let vault = open_default_vault_with_password(vault_password)?;
    let mut key = zeroize::Zeroizing::new([0u8; 32]);
    getrandom::fill(key.as_mut())?;
    let mut template = Lockbox::create_with_lockbox_id(key.as_ref(), id);
    template.import_migration_format_mode(format_mode.unwrap_or(0))?;
    // Only an explicit unsigned mode permits proceeding without a local owner.
    // A missing Profile match alone never authorizes a change of ownership.
    let owner = match template.format_options().signing {
        revault_lockbox_api::SigningMode::Owner => {
            let index = classified.owner_profile.ok_or_else(|| {
                cli_error(lockbox_not_migrated(
                    source,
                    "reVault opened the Lockbox but could not find the owner's signing key in this Vault. \
                     Retry with the Vault that contains that key, or ask the owner to migrate the Lockbox.",
                ))
            })?;
            let owner = profiles
                .get(index)
                .ok_or_else(|| cli_error("invalid historical owner classification"))?;
            template.set_owner_signing_key(vault.load_owner_signing_key(&owner.name)?);
            Some(owner)
        }
        revault_lockbox_api::SigningMode::None => {
            if owner_fingerprint.is_some() || classified.owner_profile.is_some() {
                return Err(cli_error(lockbox_not_migrated(
                    source,
                    "Conflicting signing information.",
                )));
            }
            None
        }
    };
    let mut granted = std::collections::BTreeSet::new();
    let mut new_labels = Vec::new();
    for index in classified.local_profiles {
        let profile = profiles
            .get(index)
            .ok_or_else(|| cli_error("invalid historical access classification"))?;
        if granted.insert(profile.name.clone()) {
            let slot =
                template.add_contact(&vault.load_private_key(&profile.name)?.public_key())?;
            new_labels.push((slot, format!("profile:{}", profile.name)));
        }
    }
    for index in classified.local_passwords {
        let (name, password) = passwords
            .get(index)
            .ok_or_else(|| cli_error("invalid historical password classification"))?;
        let slot = template.add_password(password)?;
        new_labels.push((slot, name.clone()));
    }
    if new_labels.is_empty()
        && template.format_options().encryption != revault_lockbox_api::EncryptionMode::None
    {
        let owner = owner.ok_or_else(|| {
            cli_error(lockbox_not_migrated(
                source,
                "No password or recipient key could be retained. Supply the Lockbox password and retry.",
            ))
        })?;
        // A verified local owner may have opened a raw-key-only archive. Give
        // its replacement a usable grant to that owner's newly generated key.
        let slot = template.add_contact(&vault.load_private_key(&owner.name)?.public_key())?;
        new_labels.push((slot, format!("profile:{}", owner.name)));
    }
    template.commit()?;
    if template.format_options().encryption == revault_lockbox_api::EncryptionMode::None {
        return Ok(template);
    }
    let historical = historical.as_deref().unwrap_or(&vault);
    let labels = historical.list_access_slot_labels(id)?;
    let mut contacts = std::collections::BTreeMap::new();
    let mut unidentified = 0;
    for removed in classified.removed_slots {
        if let Some(label) = labels.iter().find(|label| label.slot_id == removed) {
            if let Some(name) = label.name.strip_prefix("contact:") {
                contacts.insert(
                    name.to_string(),
                    historical.migration_contact_fingerprint(name)?,
                );
            } else if !label.name.starts_with("profile:")
                && historical.contact_exists(&label.name)?
            {
                contacts.insert(
                    label.name.clone(),
                    historical.migration_contact_fingerprint(&label.name)?,
                );
            } else {
                unidentified += 1;
            }
        } else {
            unidentified += 1;
        }
    }
    vault.save_contact_restoration(
        id,
        &destination.to_string_lossy(),
        contacts.clone(),
        unidentified,
        classified.removed_passwords,
    )?;
    for name in contacts.keys() {
        println!("Pending Contact: {name} on {}", destination.display());
    }
    if unidentified > 0 {
        println!(
            "{unidentified} unidentified recipient(s) on {}",
            destination.display()
        );
    }
    if classified.removed_passwords > 0 {
        println!(
            "Some password grants could not be restored. Add fresh password access if needed."
        );
    }
    for label in vault.list_access_slot_labels(id)? {
        vault.forget_access_slot_label(id, label.slot_id)?;
    }
    for (slot, name) in new_labels {
        vault.remember_access_slot_label(id, slot, &name)?;
    }
    let (_, directory) = template.export_migration_key_material()?;
    vault.store_key_directory_backup(id, &directory)?;
    let _ = revault_vault_api::local_vault()
        .store()
        .forget_content_key(id);
    Ok(template)
}

fn resolve_exporter(
    kind: ArtifactKind,
    source_version: u32,
    explicit: Option<PathBuf>,
) -> CliResult<PathBuf> {
    let release = exporter_release(kind, source_version).ok_or_else(|| {
        cli_error(format!(
            "no crates.io exporter is registered for {kind:?} format version {source_version}"
        ))
    })?;
    if let Some(path) = explicit {
        validate_exporter_capabilities(&path, release)?;
        return Ok(path);
    }
    let binary_name = if cfg!(windows) {
        format!("{}.exe", release.binary)
    } else {
        release.binary.to_string()
    };
    if env::var_os("LOCKBOX_TEST_IGNORE_INSTALLED_EXPORTER").is_none() {
        if let Some(binary) = installed_exporter(&binary_name) {
            // A previous release may have installed a same-named executable
            // with an older protocol. Only an explicit --exporter is binding;
            // automatic discovery must fall through to the registered package.
            if validate_exporter_capabilities(&binary, release).is_ok() {
                return Ok(binary);
            }
        }
    }
    let root = exporter_cache_root()?.join(format!("{}-{}", release.package, release.version));
    let binary = root.join("bin").join(binary_name);
    if binary.exists() {
        validate_exporter_capabilities(&binary, release)?;
        return Ok(binary);
    }
    eprintln!(
        "Installing historical reVault exporter {} {} from crates.io...",
        release.package, release.version
    );
    let install = Command::new(env::var_os("CARGO").unwrap_or_else(|| "cargo".into()))
        .args([
            "install",
            "--quiet",
            release.package,
            "--version",
            release.version,
            // Vault and archive exporters share a package and build graph.
            // Cache both so migrating the other artifact needs no second build.
            "--bins",
            "--locked",
            "--root",
        ])
        .arg(&root)
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .output()?;
    if !install.status.success() || !binary.exists() {
        let detail = String::from_utf8_lossy(&install.stderr);
        let detail = detail.trim();
        let detail = if detail.is_empty() {
            String::new()
        } else {
            format!("\nCargo reported:\n{detail}")
        };
        return Err(cli_error(format!(
            "failed to install {} {} from crates.io; install it manually and pass --exporter <path>{detail}",
            release.package, release.version,
        )));
    }
    eprintln!(
        "Historical reVault exporter {} {} is ready.",
        release.package, release.version
    );
    validate_exporter_capabilities(&binary, release)?;
    Ok(binary)
}

fn archive_source_error(
    source: &Path,
    error: Box<dyn std::error::Error>,
) -> Box<dyn std::error::Error> {
    let corrupt = matches!(
        error.downcast_ref::<revault_lockbox_api::Error>(),
        Some(
            revault_lockbox_api::Error::CorruptHeader
                | revault_lockbox_api::Error::CorruptRecord
                | revault_lockbox_api::Error::Truncated
        )
    ) || matches!(
        error.downcast_ref::<revault_migration::MigrationError>(),
        Some(revault_migration::MigrationError::SourceCorrupt(_))
    );
    if !corrupt {
        return error;
    }
    let source_arg = recovery_command_path(source);
    super::context::cli_diagnostic(
        super::error_output::ExitCode::CorruptData,
        lockbox_not_migrated(source, "reVault could not read damaged Lockbox data"),
        vec![("Lockbox".into(), source.display().to_string()), ("Cause".into(), error.to_string())],
        format!("Inspect recoverable content with this reVault build:\n  lbx {source_arg} doctor recover --dry-run\nRecover to a new Lockbox, retaining incomplete fragments separately when needed:\n  lbx {source_arg} doctor recover\nRecovery reports the recovered Lockbox and any partial-file directory with a manifest of missing ranges. Verify recovered content and retain the original. Use --output to choose the recovered Lockbox path."),
    )
}

fn recovery_command_path(path: &Path) -> String {
    let value = path.to_string_lossy();
    #[cfg(windows)]
    {
        format!("'{}'", value.replace('\'', "''"))
    }
    #[cfg(not(windows))]
    {
        format!("'{}'", value.replace('\'', "'\\''"))
    }
}

fn installed_exporter(binary_name: &str) -> Option<PathBuf> {
    let binary = env::current_exe().ok()?.parent()?.join(binary_name);
    binary.is_file().then_some(binary)
}

fn exporter_release(kind: ArtifactKind, source_version: u32) -> Option<ExporterRelease> {
    let artifact = match kind {
        ArtifactKind::Archive => "archive",
        ArtifactKind::Vault => "vault",
        ArtifactKind::Journal => return None,
    };
    super::migration_exporters::EXPORTERS
        .iter()
        .copied()
        .find(|release| release.artifact == artifact && release.native_version == source_version)
}

fn validate_exporter_capabilities(path: &Path, release: ExporterRelease) -> CliResult<()> {
    let output = Command::new(path).arg("capabilities").output()?;
    if !output.status.success() {
        return Err(cli_error("historical exporter capability check failed"));
    }
    if !capabilities_match(&output.stdout, release) {
        return Err(cli_error(
            "historical exporter capabilities do not match the registered format",
        ));
    }
    Ok(())
}

fn run_historical_vault_exporter(
    exporter: &Path,
    source: &Path,
    output: &Path,
    vault_password: &SecretString,
    artifact_password: &SecretString,
    preserve_records: bool,
) -> CliResult<()> {
    let mut command = Command::new(exporter);
    command
        .args(["migrate", "vault", "export", "--output"])
        .arg(output)
        .arg("--source")
        .arg(source)
        .stdin(Stdio::piped());
    if preserve_records {
        command.arg("--preserve-records");
    }
    let mut child = command.spawn()?;
    write_subprocess_secrets(&mut child, &[vault_password, artifact_password], &[])?;
    let status = child.wait()?;
    if !status.success() {
        return Err(cli_error(format!(
            "historical vault exporter exited with {status}"
        )));
    }
    Ok(())
}

fn run_historical_archive_exporter(
    exporter: &Path,
    source: &Path,
    output: &Path,
    vault: Option<&VaultDirectory>,
    vault_password: &SecretString,
    artifact_password: &SecretString,
    access: &Access,
) -> CliResult<()> {
    let mut contact_keys = Vec::new();
    let mut password_count = 0;
    if let Some(vault) = vault {
        contact_keys = migration_contact_keys(vault)?;
        let passwords = vault.list_password_profiles()?;
        password_count = passwords.len();
        for name in &passwords {
            let password = vault.load_profile_password(name)?;
            let mut record = SecretVec::new();
            password.append_to_secure_vec(&mut record)?;
            contact_keys.push(record);
        }
        for known in vault.list_known_lockboxes()? {
            if same_replacement_source(Path::new(&known.path), source) {
                if let Some(password) = vault.remembered_lockbox_password(known.lockbox_id)? {
                    let mut record = SecretVec::new();
                    password.append_to_secure_vec(&mut record)?;
                    contact_keys.push(record);
                    password_count += 1;
                }
            }
        }
    }
    let mut command = Command::new(exporter);
    command.args(["migrate", "archive", "export"]).arg(source);
    if let Access::ContentKey(key) = access {
        contact_keys.insert(0, key.try_clone()?);
        command.arg("--framed-key");
    }
    let mut child = command
        .arg("--output")
        .arg(output)
        .arg("--password-count")
        .arg(password_count.to_string())
        .stdin(Stdio::piped())
        .spawn()?;
    write_subprocess_secrets(
        &mut child,
        &[vault_password, artifact_password],
        &contact_keys,
    )?;
    let status = child.wait()?;
    if !status.success() {
        if status.code() == Some(42) {
            return Err(archive_source_error(source, Box::new(revault_migration::MigrationError::SourceCorrupt("historical exporter could unlock the archive but its reachable contents failed authentication or integrity validation".into()))));
        }
        return Err(cli_error(format!(
            "historical lockbox exporter exited with {status}"
        )));
    }
    Ok(())
}

fn write_subprocess_secrets(
    child: &mut std::process::Child,
    secrets: &[&SecretString],
    binary_secrets: &[SecretVec],
) -> CliResult<()> {
    let mut stdin = child
        .stdin
        .take()
        .ok_or_else(|| cli_error("exporter stdin unavailable"))?;
    stdin.write_all(b"LBXMIPC1")?;
    stdin.write_all(
        &u32::try_from(secrets.len() + binary_secrets.len())
            .map_err(|_| cli_error("too many migration secrets"))?
            .to_le_bytes(),
    )?;
    for secret in secrets {
        secret.with_bytes(|bytes| -> std::io::Result<()> {
            let len = u32::try_from(bytes.len()).map_err(|_| {
                std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    "migration secret too long",
                )
            })?;
            stdin.write_all(&len.to_le_bytes())?;
            stdin.write_all(bytes)
        })??;
    }
    for secret in binary_secrets {
        secret.with_bytes(|bytes| -> std::io::Result<()> {
            let len = u32::try_from(bytes.len()).map_err(|_| {
                std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    "migration secret too long",
                )
            })?;
            stdin.write_all(&len.to_le_bytes())?;
            stdin.write_all(bytes)
        })??;
    }
    drop(stdin);
    Ok(())
}

fn migration_contact_keys(vault: &VaultDirectory) -> CliResult<Vec<SecretVec>> {
    if vault.root().ends_with("migration-keys") {
        return Ok(vault
            .migration_profile_records()?
            .into_iter()
            .map(|profile| profile.private_open_key)
            .collect());
    }
    let mut records = Vec::new();
    for profile in vault.list_private_keys()? {
        let active = vault.load_private_key(&profile)?;
        records.push(active.private_key_record()?);
        if let Ok(history) = vault.list_profile_generations(&profile) {
            for generation in history.generations {
                if generation.index == history.active_generation {
                    continue;
                }
                let key = vault.load_private_key_generation(&profile, generation.index)?;
                records.push(key.private_key_record()?);
            }
        }
    }
    Ok(records)
}

pub(crate) struct HistoricalRecoveryOptions<'a> {
    pub(super) source: &'a Path,
    pub(super) output: Option<&'a Path>,
    pub(super) overwrite: bool,
    pub(super) dry_run: bool,
    pub(super) format: &'a str,
    pub(super) quiet: bool,
    pub(super) access: &'a Access,
    pub(super) directory: Option<&'a Path>,
}

pub(crate) fn recover_historical_archive(
    options: HistoricalRecoveryOptions<'_>,
    telemetry: &super::recovery_telemetry::RecoveryTelemetry,
) -> CliResult<()> {
    let HistoricalRecoveryOptions {
        source,
        output,
        overwrite,
        dry_run,
        format,
        quiet,
        access,
        directory,
    } = options;
    telemetry.event("selecting_exporter", None);
    let exporter = resolve_exporter(ArtifactKind::Archive, 2, None)?;
    if directory.is_some() {
        let capabilities = Command::new(&exporter).arg("capabilities").output()?;
        let capabilities: serde_json::Value = serde_json::from_slice(&capabilities.stdout)?;
        if capabilities["recovery_directory_protocol"] != 1 {
            return Err(cli_error("the installed format-2 exporter does not support recovery directories; use an exporter build with recovery-directory protocol 1"));
        }
    }
    let password = vault_password_without_open()?;
    let vault = open_default_vault_with_password(&password)?;
    let historical = if vault.migration_rekey_complete()? {
        Some(vault.open_migration_vault()?)
    } else {
        None
    };
    let profiles = historical
        .as_ref()
        .map(|vault| vault.migration_profile_records())
        .transpose()?
        .unwrap_or_default();
    let artifact_key = SecretString::from_secure_vec(generated_migration_key()?);
    let mut keys = match access {
        Access::ContentKey(key) => vec![key.try_clone()?],
        Access::CacheOnly => Vec::new(),
        Access::Protected(_) | Access::PromptPassword => {
            return Err(cli_error(
                "historical recovery requires an opening credential",
            ))
        }
    };
    let has_raw_key = !keys.is_empty();
    let mut signing_count = 0;
    if !dry_run {
        for profile in &profiles {
            keys.push(profile.owner_signing_key.try_clone()?);
            signing_count += 1;
        }
    }
    for profile in &profiles {
        keys.push(profile.private_open_key.try_clone()?);
    }
    let mut recovery_passwords = Vec::new();
    if let Some(history) = &historical {
        for name in history.list_password_profiles()? {
            recovery_passwords.push(history.load_profile_password(&name)?);
        }
        for known in history.list_known_lockboxes()? {
            if same_replacement_source(Path::new(&known.path), source) {
                if let Some(password) = history.remembered_lockbox_password(known.lockbox_id)? {
                    recovery_passwords.push(password);
                }
            }
        }
    }
    for password in &recovery_passwords {
        let mut record = SecretVec::new();
        password.append_to_secure_vec(&mut record)?;
        keys.push(record);
    }
    let temporary = tempfile::tempdir()?;
    let artifact = temporary.path().join("recovery.migration");
    let partial_artifact = temporary.path().join("partial.migration");
    let mut command = Command::new(exporter);
    command
        .args(["migrate", "archive", "recover"])
        .arg(source)
        .arg("--output")
        .arg(&artifact)
        .arg("--partial-output")
        .arg(&partial_artifact)
        .arg("--signing-key-count")
        .arg(signing_count.to_string())
        .arg("--password-count")
        .arg(recovery_passwords.len().to_string())
        .arg("--raw-key")
        .arg(if has_raw_key { "true" } else { "false" })
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if dry_run {
        command.arg("--dry-run");
    }
    let mut child = command.spawn()?;
    write_subprocess_secrets(&mut child, &[&password, &artifact_key], &keys)?;
    let stderr = child
        .stderr
        .take()
        .ok_or_else(|| cli_error("missing exporter error stream"))?;
    let result = std::thread::scope(|scope| {
        let reader = scope.spawn(move || -> std::io::Result<()> {
            use std::io::BufRead;
            for line in std::io::BufReader::new(stderr).lines() {
                let line = line?;
                if !telemetry.helper_event(&line) {
                    eprintln!("{line}");
                }
            }
            Ok(())
        });
        let result = child.wait_with_output();
        let _ = reader.join();
        result
    })?;
    if !result.status.success() {
        return Err(cli_error(format!(
            "historical recovery exporter exited with {}; the source was not changed",
            result.status
        )));
    }
    let mut report: serde_json::Value = serde_json::from_slice(&result.stdout)?;
    telemetry.counts(&report["file_recovery_plan"]);
    let mut partial_writer = None;
    if let Some(directory) = directory {
        if !dry_run && super::recovery_directory::has_partial_files(&report["file_recovery_plan"]) {
            let mut reader = revault_migration::ArtifactReader::new_with_passphrase(
                File::open(&partial_artifact)?,
                &artifact_key,
            )?;
            if reader.header().artifact_kind != ArtifactKind::Journal
                || reader.header().source_native_version != 2
            {
                return Err(cli_error("unexpected recovery-range artifact"));
            }
            let mut writer = super::recovery_directory::DirectoryWriter::new(directory)?;
            let mut manifest = None;
            while let Some((kind, bytes)) = reader.next_frame()? {
                let bytes = zeroize::Zeroizing::new(bytes);
                if manifest.is_some() {
                    return Err(cli_error("unexpected data after recovery manifest"));
                }
                match kind {
                    revault_migration::RAW_FRAME_TYPE if bytes.len() > 16 => {
                        let id = u64::from_le_bytes(bytes[..8].try_into().unwrap());
                        let offset = u64::from_le_bytes(bytes[8..16].try_into().unwrap());
                        writer.range(id, offset, &bytes[16..])?;
                    }
                    revault_migration::JSON_FRAME_TYPE => {
                        manifest = Some(serde_json::from_slice::<serde_json::Value>(&bytes)?)
                    }
                    _ => return Err(cli_error("invalid recovery-range artifact frame")),
                }
            }
            if manifest.as_ref() != Some(&report["file_recovery_plan"]) {
                return Err(cli_error(
                    "recovery artifact manifest disagrees with the report",
                ));
            }
            partial_writer = Some(writer);
        }
        super::recovery_directory::set_archive_destination(
            &mut report["file_recovery_plan"],
            output.ok_or_else(|| cli_error("missing recovery archive destination"))?,
            directory,
            dry_run,
        )?;
    }
    if !dry_run {
        telemetry.event("importing_archive", None);
        verify_archive_artifact(&artifact, &artifact_key)?;
        let owner_index = report["owner_profile"]
            .as_u64()
            .ok_or_else(|| cli_error("historical recovery did not authenticate local ownership"))?
            as usize;
        let owner = profiles
            .get(owner_index)
            .ok_or_else(|| cli_error("historical recovery owner mapping is invalid"))?;
        let signer = vault.load_owner_signing_key(&owner.name)?;
        let destination =
            output.ok_or_else(|| cli_error("historical recovery requires a separate --output"))?;
        let parent = destination
            .parent()
            .filter(|path| !path.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        let staged = tempfile::tempdir_in(parent)?;
        let staged_path = staged.path().join("recovered.lbox");
        let mut reader = revault_migration::ArtifactReader::new_with_passphrase(
            File::open(&artifact)?,
            &artifact_key,
        )?;
        let Some(revault_migration::MigrationRecord::Archive(
            revault_migration::ArchiveRecord::Start {
                archive_id,
                format_mode,
                ..
            },
        )) = reader.next_json()?
        else {
            return Err(cli_error("recovery artifact is missing its identity"));
        };
        let id = revault_lockbox_api::LockboxId::from_bytes(archive_id);
        let mut random = zeroize::Zeroizing::new([0u8; 32]);
        getrandom::fill(random.as_mut())?;
        let mut template = Lockbox::create_with_lockbox_id(random.as_ref(), id);
        template.set_owner_signing_key(signer.try_clone()?);
        template.import_migration_format_mode(format_mode.unwrap_or(0))?;
        let mut granted = std::collections::BTreeSet::new();
        granted.insert(owner.name.clone());
        for index in report["local_profiles"]
            .as_array()
            .ok_or_else(|| cli_error("missing recovery access classification"))?
        {
            let profile = index
                .as_u64()
                .and_then(|index| profiles.get(index as usize))
                .ok_or_else(|| cli_error("invalid recovery access mapping"))?;
            granted.insert(profile.name.clone());
        }
        if format_mode.unwrap_or(0) & 1 == 0 {
            for name in granted {
                template.add_contact(&vault.load_private_key(&name)?.public_key())?;
            }
            for index in report["local_passwords"]
                .as_array()
                .ok_or_else(|| cli_error("missing recovery password classification"))?
            {
                let password = index
                    .as_u64()
                    .and_then(|index| recovery_passwords.get(index as usize))
                    .ok_or_else(|| cli_error("invalid recovery password mapping"))?;
                template.add_password(password)?;
            }
            if report["retain_password"].as_bool() == Some(true) {
                let password = SecretString::try_from_env("LOCKBOX_PASSWORD")?
                    .ok_or_else(|| cli_error("recovery password disappeared"))?;
                template.add_password(&password)?;
            }
        }
        template.commit()?;
        let rekeyed = temporary.path().join("recovery.rekeyed.migration");
        revault_migration::rekey_archive_artifact(&artifact, &rekeyed, &artifact_key, &template)?;
        import_archive(&rekeyed, &artifact_key, &staged_path, &signer)?;
        telemetry.event("verifying_archive", None);
        revault_migration::verify_imported_archive(&rekeyed, &artifact_key, &staged_path)?;
        if let Some(expected) = super::COMMAND_LOCKBOX_ID.with(|id| *id.borrow()) {
            if Lockbox::inspect_file(&staged_path)?.lockbox_id != expected {
                return Err(cli_error(
                    "historical recovery source identity changed; output was not published",
                ));
            }
        }
        fs::File::open(&staged_path)?.sync_all()?;
        let history = historical
            .as_ref()
            .ok_or_else(|| cli_error("historical recovery ownership escrow is unavailable"))?;
        let labels = history.list_access_slot_labels(id)?;
        let mut contacts = std::collections::BTreeMap::new();
        let mut unidentified = 0;
        for slot in report["removed_contacts"]
            .as_array()
            .ok_or_else(|| cli_error("missing recovery recipient classification"))?
        {
            let slot = slot
                .as_u64()
                .ok_or_else(|| cli_error("invalid recovery recipient classification"))?;
            if let Some(name) = labels
                .iter()
                .find(|label| label.slot_id == slot)
                .and_then(|label| label.name.strip_prefix("contact:"))
            {
                contacts.insert(
                    name.to_string(),
                    history.migration_contact_fingerprint(name)?,
                );
            } else {
                unidentified += 1;
            }
        }
        vault.save_contact_restoration(
            id,
            &destination.to_string_lossy(),
            contacts,
            unidentified,
            report["removed_passwords"]
                .as_u64()
                .ok_or_else(|| cli_error("missing recovery password grant count"))?,
        )?;
        let _ = revault_vault_api::local_vault()
            .store()
            .forget_content_key(id);
        telemetry.event("publishing_outputs", None);
        if let Some(writer) = partial_writer {
            writer.finish(report["file_recovery_plan"].clone())?;
        }
        let publication = if overwrite {
            fs::rename(&staged_path, destination)
        } else {
            fs::hard_link(&staged_path, destination)
        };
        publication.map_err(|error| cli_error(format!("could not publish recovered archive: {error}; any completed partial-file recovery remains at {}", directory.map_or_else(|| "(none)".to_owned(), |path| path.display().to_string()))))?;
        #[cfg(unix)]
        fs::File::open(parent)?.sync_all()?;
    }
    telemetry.event("complete", None);
    let output_format = match format {
        "json" => super::output::OutputFormat::Json,
        "tsv" => super::output::OutputFormat::Tsv,
        _ => super::output::OutputFormat::Table,
    };
    if !quiet || dry_run {
        super::output::print_recovery_records(
            historical_recovery_report_rows(&report),
            output_format,
        )?;
    }
    if report.get("file_recovery_plan").is_some() {
        super::recovery_directory::print_plan(&report["file_recovery_plan"], output_format)?;
    }
    Ok(())
}

fn historical_recovery_report_rows(report: &serde_json::Value) -> Vec<Vec<String>> {
    let mut rows: Vec<Vec<String>> = ["intact_files", "partial_files", "corrupt_records"]
        .into_iter()
        .map(|name| {
            vec![
                if name == "partial_files" {
                    "source_partial_files".to_owned()
                } else {
                    name.to_owned()
                },
                report[name].to_string(),
            ]
        })
        .collect();
    let details = report
        .get("partial_file_details")
        .and_then(serde_json::Value::as_array);
    if let Some(toc_recovered) = report
        .get("toc_recovered")
        .and_then(serde_json::Value::as_bool)
    {
        rows.push(vec!["toc_recovered".to_owned(), toc_recovered.to_string()]);
    }
    rows.push(vec![
        "partial_file_details".to_owned(),
        details.map_or_else(
            || "[]".to_owned(),
            |details| serde_json::Value::Array(details.clone()).to_string(),
        ),
    ]);
    let unidentified = report["partial_files"]
        .as_u64()
        .unwrap_or(0)
        .saturating_sub(details.map_or(0, |details| details.len() as u64));
    rows.push(vec![
        "unidentified_partial_files".to_owned(),
        unidentified.to_string(),
    ]);
    rows
}

fn migration_password() -> CliResult<SecretString> {
    if let Some(value) = SecretString::try_from_env("LOCKBOX_MIGRATION_PASSWORD")? {
        return Ok(value);
    }
    prompt_secret("Migration artifact pass phrase: ").map_err(Into::into)
}

fn default_signing_key() -> CliResult<OwnerSigningKeyPair> {
    Ok(default_vault()?.load_owner_signing_key(VaultDirectory::DEFAULT_KEY_NAME)?)
}

fn random_id() -> CliResult<[u8; 16]> {
    let mut id = [0u8; 16];
    getrandom::fill(&mut id)?;
    Ok(id)
}

fn generated_migration_key() -> CliResult<SecretVec> {
    let mut key = SecretVec::new();
    key.resize_zeroed(32)?;
    key.with_mut_bytes(getrandom::fill)??;
    Ok(key)
}

fn prepare_archive_suite_upgrade(
    archive: &mut Lockbox<revault_lockbox_api::ReadOnly>,
    vault_password: &SecretString,
    access: &Access,
) -> CliResult<()> {
    if !archive
        .list_key_slots()
        .iter()
        .any(|slot| slot.protection == revault_lockbox_api::LockboxKeySlotProtection::Password)
    {
        return Ok(());
    }
    let vault = open_default_vault_with_password(vault_password)?;
    let mut credentials = Vec::new();
    if let Access::Protected(profile) = access {
        if let Some(password) = profile.password()? {
            credentials.push(password);
        }
    }
    if let Some(password) = SecretString::try_from_env("LOCKBOX_PASSWORD")? {
        credentials.push(password);
    }
    if let Some(password) = vault.remembered_lockbox_password(archive.lockbox_id())? {
        credentials.push(password);
    }
    for profile in vault.list_password_profiles()? {
        credentials.push(vault.load_profile_password(&profile)?);
    }
    drop(vault);
    if credentials.is_empty() {
        credentials.push(prompt_secret("Password to upgrade the Lockbox grant: ")?);
    }
    archive.prepare_suite_migration(&credentials.iter().collect::<Vec<_>>())?;
    Ok(())
}

fn needs_suite_migration(path: &Path) -> CliResult<bool> {
    let mut header = [0u8; 384];
    File::open(path)?.read_exact(&mut header)?;
    Ok(revault_lockbox_api::probe_suite_migration(&header)?)
}

fn probe_archive_path(path: &Path) -> CliResult<u32> {
    let mut header = Vec::new();
    File::open(path)?.take(384).read_to_end(&mut header)?;
    let version = u32::from(probe_lockbox_format_version(&header)?);
    if version > u32::from(LOCKBOX_FORMAT_VERSION) {
        return Err(cli_error(format!("archive format {version} is newer than this build supports; use a compatible newer build. Automatic downgrade is not supported")));
    }
    Ok(version)
}

fn probe_vault_source_version(
    root: &Path,
    password: &SecretString,
    exporter: Option<&Path>,
) -> CliResult<u32> {
    match VaultDirectory::probe_structure_version(root, password) {
        Ok(version) => Ok(version),
        Err(revault_lockbox_api::Error::UnsupportedFormatVersion {
            artifact: revault_lockbox_api::ArtifactKind::Lockbox,
            found: version @ 1..=2,
            ..
        }) => {
            let exporter = resolve_exporter(
                ArtifactKind::Vault,
                version,
                exporter.map(Path::to_path_buf),
            )?;
            let mut child = Command::new(exporter)
                .args(["migrate", "vault", "probe", "--source"])
                .arg(root)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()?;
            write_subprocess_secrets(&mut child, &[password, password], &[])?;
            let result = child.wait_with_output()?;
            if !result.status.success() {
                return Err(cli_error("historical Vault structure probe failed"));
            }
            let structure: u32 = std::str::from_utf8(&result.stdout)?.trim().parse()?;
            if (version == 1 && !matches!(structure, 1 | 2))
                || (version == 2 && !matches!(structure, 2 | 3))
            {
                return Err(cli_error(
                    "historical Vault structure probe returned unsupported version",
                ));
            }
            Ok(structure)
        }
        Err(revault_lockbox_api::Error::UnsupportedFormatVersion {
            artifact: revault_lockbox_api::ArtifactKind::Lockbox,
            found: 3,
            ..
        }) => Ok(3),
        Err(error) => Err(error.into()),
    }
}

fn deterministic_operation_id(
    kind: ArtifactKind,
    source: &Path,
    output: Option<&Path>,
    fingerprint: [u8; 32],
) -> [u8; 16] {
    let mut digest = Sha256::new();
    digest.update(match kind {
        ArtifactKind::Vault => b"vault".as_slice(),
        ArtifactKind::Archive => b"archive".as_slice(),
        ArtifactKind::Journal => b"journal".as_slice(),
    });
    digest.update(source.as_os_str().as_encoded_bytes());
    if let Some(output) = output {
        digest.update([0]);
        digest.update(output.as_os_str().as_encoded_bytes());
    }
    digest.update(fingerprint);
    let value = digest.finalize();
    let mut id = [0u8; 16];
    id.copy_from_slice(&value[..16]);
    id
}

fn load_or_create_journal<P: MigrationPassphrase + ?Sized>(
    path: &Path,
    passphrase: &P,
    initial: MigrationJournal,
) -> CliResult<MigrationJournal> {
    if path.exists() {
        let saved = MigrationJournal::load(path, passphrase)?;
        if !restart_obsolete_migration(path, &saved, &initial)? {
            return Ok(saved);
        }
    }
    initial.save(path, passphrase)?;
    Ok(initial)
}

/// Retain an obsolete attempt intact before exporting the original source again.
/// Never reuse its artifacts or key: their schema and destination format belong
/// to the release that created the journal.
fn restart_obsolete_migration(
    path: &Path,
    saved: &MigrationJournal,
    initial: &MigrationJournal,
) -> CliResult<bool> {
    if saved.artifact_kind != initial.artifact_kind
        || saved.source_path != initial.source_path
        || saved.source_format_version != initial.source_format_version
        || saved.source_fingerprint != initial.source_fingerprint
        || saved.temporary_paths != initial.temporary_paths
        || !initial.source_path.exists()
    {
        return Ok(false);
    }
    // Future journals and containers must still fail without changing anything.
    if saved.target_format_version > initial.target_format_version
        || saved.source_format_version > initial.target_format_version
    {
        return Ok(false);
    }
    let output = initial
        .temporary_paths
        .last()
        .ok_or_else(|| cli_error("migration journal has no destination"))?;
    let work = path
        .parent()
        .ok_or_else(|| cli_error("migration journal has no directory"))?;
    let retained_output = work.join("previous-output");
    if initial.source_path.starts_with(output)
        || output.starts_with(&initial.source_path)
        || work.starts_with(output)
        || output.starts_with(work)
    {
        return Err(cli_error(
            "migration destination overlaps the source or migration state",
        ));
    }
    if output.exists() {
        let resolved_output = fs::canonicalize(output)?;
        for protected in [initial.source_path.as_path(), work] {
            let protected = fs::canonicalize(protected)?;
            if protected.starts_with(&resolved_output) || resolved_output.starts_with(&protected) {
                return Err(cli_error(
                    "migration destination overlaps the source or migration state",
                ));
            }
        }
    }
    let probe_output = if output.exists() {
        output
    } else {
        &retained_output
    };
    let container = if saved.artifact_kind == ArtifactKind::Vault {
        probe_output.join("local-vault.lbox")
    } else {
        probe_output.clone()
    };
    let output_version = if container.exists() {
        let mut header = Vec::new();
        File::open(&container)?.take(384).read_to_end(&mut header)?;
        match probe_lockbox_format_version(&header) {
            Ok(version) => Some(version),
            Err(
                revault_lockbox_api::Error::CorruptHeader
                | revault_lockbox_api::Error::Truncated
                | revault_lockbox_api::Error::CorruptRecord,
            ) => None,
            Err(error) => return Err(error.into()),
        }
    } else {
        None
    };
    if output_version.is_some_and(|version| version > LOCKBOX_FORMAT_VERSION) {
        return Ok(false);
    }
    let obsolete_suite =
        output_version == Some(LOCKBOX_FORMAT_VERSION) && needs_suite_migration(&container)?;
    if saved.target_format_version == initial.target_format_version
        && !obsolete_suite
        && output_version.is_none_or(|version| version >= LOCKBOX_FORMAT_VERSION)
    {
        return Ok(false);
    }
    // The output is normally beside the work directory, including --output.
    // Moving it into that directory first makes an interrupted preservation
    // retry safe: the saved journal remains available until the final rename.
    if output.exists() {
        if retained_output.exists() {
            return Err(cli_error(
                "cannot preserve obsolete migration: previous-output already exists",
            ));
        }
        fs::rename(output, &retained_output)?;
    }
    let preserved = work.with_file_name(format!(
        ".revault-preserved-migration-{}",
        hex_id(random_id()?)
    ));
    fs::rename(work, &preserved)?;
    fs::create_dir(work)?;
    println!(
        "Preserved the previous migration at {}; restarting from the unchanged source for the current format.",
        preserved.display()
    );
    Ok(true)
}

fn validate_resume(
    journal: &MigrationJournal,
    kind: ArtifactKind,
    source: &Path,
    source_version: u32,
    fingerprint: [u8; 32],
    output: &Path,
) -> CliResult<()> {
    validate_journal_versions(journal)?;
    if journal.temporary_paths.last().map(PathBuf::as_path) != Some(output) {
        return Err(cli_error(
            "migration output is not owned by the authenticated journal",
        ));
    }
    if fs::symlink_metadata(output).is_ok_and(|metadata| metadata.file_type().is_symlink()) {
        return Err(cli_error("migration output must not be a symbolic link"));
    }
    if let Some(output) = journal.temporary_paths.last() {
        let container = if kind == ArtifactKind::Vault {
            output.join("local-vault.lbox")
        } else {
            output.clone()
        };
        if container.exists() {
            // Probe both known header layouts before a resumed Import can
            // remove_partial, including a structure-3 Vault in a newer container.
            let mut header = Vec::new();
            File::open(&container)?.take(384).read_to_end(&mut header)?;
            let probe = probe_lockbox_format_version(&header);
            if let Err(revault_lockbox_api::Error::InvalidOperation(reason)) = &probe {
                return Err(cli_error(format!("Cannot resume migration. {reason}")));
            }
            if let Ok(version) = probe {
                if version == LOCKBOX_FORMAT_VERSION
                    && revault_lockbox_api::probe_suite_migration(&header)?
                {
                    return Err(cli_error("Saved migration output requires a cryptographic suite upgrade. Preserve it and restart migration."));
                }
                if version != LOCKBOX_FORMAT_VERSION {
                    let guidance = if version > LOCKBOX_FORMAT_VERSION {
                        "use a compatible newer build. Automatic downgrade is not supported"
                    } else {
                        "use the explicit migration workflow to upgrade this older archive"
                    };
                    return Err(cli_error(format!("saved migration output uses unsupported format {version}; this build requires format {LOCKBOX_FORMAT_VERSION}; {guidance}")));
                }
            }
        }
    }
    if journal.artifact_kind != kind
        || journal.source_path != source
        || journal.source_format_version != source_version
        || journal.source_fingerprint != fingerprint
    {
        return Err(cli_error(
            "the saved migration does not match the current source; the source may have changed",
        ));
    }
    if journal.current_stage == MigrationStage::Export && output.exists() {
        return Err(cli_error(format!(
            "migration destination already exists without a completed import: {}",
            output.display()
        )));
    }
    Ok(())
}

fn ensure_artifact_key(journal: &mut MigrationJournal) -> CliResult<()> {
    if !journal.artifact_key.is_empty() {
        return Ok(());
    }
    if journal.current_stage != MigrationStage::Export {
        return Err(cli_error(
            "the saved migration state predates generated migration keys; remove the incomplete migration state and retry",
        ));
    }
    journal.artifact_key = generated_migration_key()?;
    Ok(())
}

fn save_journal<P: MigrationPassphrase + ?Sized>(
    journal: &mut MigrationJournal,
    path: &Path,
    journal_password: &P,
) -> CliResult<()> {
    journal.save(path, journal_password)?;
    Ok(())
}

fn reject_unowned_destination(journal_path: &Path, output: &Path) -> CliResult<()> {
    if !journal_path.exists() && output.exists() {
        return Err(cli_error(format!(
            "migration destination already exists: {}",
            output.display()
        )));
    }
    Ok(())
}

fn validate_journal_versions(journal: &MigrationJournal) -> revault_migration::Result<()> {
    let current = match journal.artifact_kind {
        ArtifactKind::Vault => CURRENT_VAULT_STRUCTURE_VERSION,
        ArtifactKind::Archive => u32::from(LOCKBOX_FORMAT_VERSION),
        ArtifactKind::Journal => {
            return Err(revault_migration::MigrationError::InvalidHeader(
                "unexpected journal artifact kind".into(),
            ))
        }
    };
    if journal.source_format_version > current || journal.target_format_version != current {
        let guidance = if journal.source_format_version > current
            || journal.target_format_version > current
        {
            "use a compatible newer build. Automatic downgrade is not supported"
        } else {
            "resume with the original compatible build, then explicitly migrate to the current format"
        };
        return Err(revault_migration::MigrationError::InvalidHeader(format!(
            "saved migration targets format {}; this build requires format {current}; {guidance}",
            journal.target_format_version,
        )));
    }
    Ok(())
}

fn recover_interrupted_replacement<P: MigrationPassphrase + ?Sized>(
    source: &Path,
    kind: ArtifactKind,
    passphrase: &P,
) -> revault_migration::Result<bool> {
    let Some(parent) = source.parent() else {
        return Ok(false);
    };
    let entries = match fs::read_dir(parent) {
        Ok(entries) => entries,
        Err(_) => return Ok(false),
    };
    for entry in entries.flatten() {
        let work_dir = entry.path();
        if !work_dir
            .file_name()
            .is_some_and(|name| name.to_string_lossy().starts_with(".revault-migration-"))
        {
            continue;
        }
        let journal_path = work_dir.join(match kind {
            ArtifactKind::Vault => "vault.migration-state",
            ArtifactKind::Archive => "archive.migration-state",
            ArtifactKind::Journal => continue,
        });
        let Ok(journal) = MigrationJournal::load(&journal_path, passphrase) else {
            continue;
        };
        if journal.artifact_kind != kind
            || !same_replacement_source(&journal.source_path, source)
            || journal.current_stage != MigrationStage::Replace
        {
            continue;
        }
        validate_journal_versions(&journal)?;
        let Some(output) = journal.temporary_paths.last() else {
            continue;
        };
        let suite_backup = suite_backup_path(source, journal.operation_id);
        let backup = if suite_backup.exists() {
            suite_backup
        } else {
            versioned_backup_path(
                source,
                journal.source_format_version,
                journal.target_format_version,
            )
        };
        if source.exists() || !backup.exists() || !output.exists() {
            continue;
        }
        let container = if kind == ArtifactKind::Vault {
            output.join("local-vault.lbox")
        } else {
            output.clone()
        };
        let output_version = probe_archive_path(&container)
            .map_err(|error| revault_migration::MigrationError::InvalidHeader(error.to_string()))?;
        if output_version == u32::from(LOCKBOX_FORMAT_VERSION)
            && needs_suite_migration(&container)
                .map_err(|e| revault_migration::MigrationError::InvalidHeader(e.to_string()))?
        {
            return Err(revault_migration::MigrationError::InvalidHeader(
                "saved migration output uses an obsolete cryptographic suite, keep the backup and restart migration".into()
            ));
        }
        if output_version != u32::from(LOCKBOX_FORMAT_VERSION) {
            return Err(revault_migration::MigrationError::InvalidHeader(format!(
                "saved migration output uses older format {output_version}; explicitly migrate it before completing replacement"
            )));
        }
        let mut _archive_output_guard = None;
        let mut _archive_backup_guard = None;
        if kind == ArtifactKind::Vault {
            let backup_container = backup.join("local-vault.lbox");
            let to_error = |e: Box<dyn std::error::Error>| {
                revault_migration::MigrationError::Io(e.to_string())
            };
            _archive_output_guard = Some(
                revault_lockbox_api::ScopedFileLock::acquire(
                    &container,
                    revault_lockbox_api::FileLockScope::Vault,
                )
                .map_err(|e| to_error(Box::new(e)))?,
            );
            _archive_backup_guard = Some(
                revault_lockbox_api::ScopedFileLock::acquire(
                    &backup_container,
                    revault_lockbox_api::FileLockScope::Vault,
                )
                .map_err(|e| to_error(Box::new(e)))?,
            );
            if fingerprint_path(&backup_container).map_err(to_error)? != journal.source_fingerprint
                || Some(fingerprint_path(&container).map_err(to_error)?)
                    != journal.verified_output_fingerprint
            {
                return Err(revault_migration::MigrationError::InvalidHeader(
                    "Vault source or verified output differs from the encrypted migration journal"
                        .into(),
                ));
            }
        }
        if kind == ArtifactKind::Archive {
            _archive_backup_guard = Some(
                revault_lockbox_api::ScopedFileLock::read_archive(&backup)
                    .map_err(|error| revault_migration::MigrationError::Io(error.to_string()))?,
            );
            let actual = fingerprint_path(&backup)
                .map_err(|error| revault_migration::MigrationError::Io(error.to_string()))?;
            if actual != journal.source_fingerprint {
                return Err(revault_migration::MigrationError::InvalidHeader(
                    "migration backup no longer matches the authenticated source".into(),
                ));
            }
            let artifact = work_dir.join("archive.latest.migration");
            let verified_guard = revault_lockbox_api::ScopedFileLock::read_archive(output)
                .map_err(|error| revault_migration::MigrationError::Io(error.to_string()))?;
            revault_migration::verify_imported_archive(&artifact, &journal.artifact_key, output)?;
            let id = Lockbox::inspect_file(output)
                .map_err(|error| {
                    revault_migration::MigrationError::InvalidHeader(error.to_string())
                })?
                .lockbox_id;
            if super::COMMAND_LOCKBOX_ID
                .with(|expected| expected.borrow().is_some_and(|expected| expected != id))
            {
                return Err(revault_migration::MigrationError::InvalidHeader(
                    "known Lockbox identity changed; interrupted replacement was not completed"
                        .into(),
                ));
            }
            let verified = fingerprint_path(output)
                .map_err(|error| revault_migration::MigrationError::Io(error.to_string()))?;
            drop(verified_guard);
            let output_guard = revault_lockbox_api::ScopedFileLock::acquire(
                output,
                revault_lockbox_api::FileLockScope::Lockbox,
            )
            .map_err(|error| revault_migration::MigrationError::Io(error.to_string()))?;
            if output_guard
                .locked_archive_sha256(output)
                .map_err(|error| revault_migration::MigrationError::Io(error.to_string()))?
                != verified
            {
                return Err(revault_migration::MigrationError::InvalidHeader(
                    "migration output changed after validation".into(),
                ));
            }
            _archive_output_guard = Some(output_guard);
            let _ = revault_vault_api::local_vault()
                .store()
                .forget_content_key(id);
        }
        fs::rename(output, source).map_err(|err| {
            revault_migration::MigrationError::Io(format!(
                "failed to finish interrupted replacement: {err}"
            ))
        })?;
        cleanup_work_dir(&work_dir);
        return Ok(true);
    }
    Ok(false)
}

fn same_replacement_source(saved: &Path, requested: &Path) -> bool {
    if saved == requested {
        return true;
    }
    // The source itself is absent between replacement renames. Canonicalize
    // its existing parent so a bulk run can resume a prior relative-path run.
    let normalize = |path: &Path| -> Option<PathBuf> {
        let parent = path.parent()?;
        let parent = if parent.as_os_str().is_empty() {
            Path::new(".")
        } else {
            parent
        };
        Some(fs::canonicalize(parent).ok()?.join(path.file_name()?))
    };
    normalize(saved)
        .is_some_and(|saved| normalize(requested).is_some_and(|requested| saved == requested))
}

fn remove_partial(path: &Path) -> CliResult<()> {
    if !path.exists() {
        return Ok(());
    }
    if path.is_dir() {
        fs::remove_dir_all(path)?;
    } else {
        fs::remove_file(path)?;
    }
    Ok(())
}

fn fingerprint_path(path: &Path) -> CliResult<[u8; 32]> {
    let mut file = File::open(path)?;
    let mut digest = Sha256::new();
    // Windows CLI stacks cannot accommodate a 1 MiB local array.
    let mut buffer = vec![0u8; 1024 * 1024];
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        digest.update(&buffer[..read]);
    }
    Ok(digest.finalize().into())
}

fn new_journal(
    operation_id: [u8; 16],
    artifact_kind: ArtifactKind,
    source_path: PathBuf,
    source_format_version: u32,
    target_format_version: u32,
    source_fingerprint: [u8; 32],
    temporary_paths: Vec<PathBuf>,
) -> CliResult<MigrationJournal> {
    let journal = MigrationJournal {
        operation_id,
        artifact_kind,
        source_path,
        source_format_version,
        source_fingerprint,
        verified_output_fingerprint: None,
        target_format_version,
        current_stage: MigrationStage::Export,
        temporary_paths,
        exporter_version: None,
        artifact_key: generated_migration_key()?,
    };
    Ok(journal)
}

fn require_destination(replace: bool, output: Option<&Path>, kind: &str) -> CliResult<()> {
    if !replace && output.is_none() {
        return Err(cli_error(format!(
            "{kind} migration requires --output <path>, or pass --replace to retain a backup and replace the source"
        )));
    }
    Ok(())
}

fn migration_work_dir(source: &Path, operation_id: [u8; 16]) -> CliResult<PathBuf> {
    let parent = source
        .parent()
        .ok_or_else(|| cli_error("migration source has no parent"))?;
    Ok(parent.join(format!(".revault-migration-{}", hex_id(operation_id))))
}

fn temporary_vault_destination(source: &Path, id: [u8; 16]) -> PathBuf {
    source.with_file_name(format!(".vault-migrated-{}", hex_id(id)))
}

fn temporary_archive_destination(source: &Path, id: [u8; 16]) -> PathBuf {
    source.with_file_name(format!(".archive-migrated-{}.lbox", hex_id(id)))
}

// Multiple suite upgrades can occur without changing either structure version.
fn suite_backup_path(source: &Path, operation_id: [u8; 16]) -> PathBuf {
    let mut name = source.file_name().unwrap_or_default().to_os_string();
    name.push(format!(".suite-{}.pre-migration", hex_id(operation_id)));
    source.with_file_name(name)
}

fn versioned_backup_path(source: &Path, source_version: u32, target_version: u32) -> PathBuf {
    let name = source
        .file_name()
        .map(|value| value.to_string_lossy().into_owned())
        .unwrap_or_else(|| "artifact".to_string());
    source.with_file_name(format!(
        "{name}.v{source_version}-v{target_version}.pre-migration"
    ))
}

fn exporter_cache_root() -> CliResult<PathBuf> {
    let home = env::var_os("HOME")
        .or_else(|| env::var_os("USERPROFILE"))
        .ok_or_else(|| cli_error("home directory is unavailable"))?;
    Ok(PathBuf::from(home).join(".cache/revault/exporters"))
}

fn cleanup_work_dir(path: &Path) {
    let _ = fs::remove_dir_all(path);
}

fn hex_id(id: [u8; 16]) -> String {
    id.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn required_string(matches: &ArgMatches, name: &str) -> CliResult<String> {
    matches
        .get_one::<String>(name)
        .cloned()
        .ok_or_else(|| cli_error(format!("missing {name}")))
}

fn required_path(matches: &ArgMatches, name: &str) -> CliResult<PathBuf> {
    required_string(matches, name).map(PathBuf::from)
}

fn read_secret_lines_stdin(count: usize) -> CliResult<Vec<SecretString>> {
    let stdin = std::io::stdin();
    let mut stdin = stdin.lock();
    let mut values = Vec::with_capacity(count);
    for _ in 0..count {
        let mut bytes = Vec::new();
        stdin.read_until(b'\n', &mut bytes)?;
        while bytes
            .last()
            .is_some_and(|byte| matches!(byte, b'\n' | b'\r'))
        {
            bytes.pop();
        }
        values.push(SecretString::try_from_bytes(bytes)?);
    }
    Ok(values)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn older_recovery_helper_reports_unidentified_partial_files() {
        let rows = historical_recovery_report_rows(&serde_json::json!({
            "intact_files": 66, "partial_files": 3, "corrupt_records": 0,
        }));
        assert!(rows.contains(&vec!["partial_file_details".to_owned(), "[]".to_owned()]));
        assert!(rows.contains(&vec![
            "unidentified_partial_files".to_owned(),
            "3".to_owned()
        ]));
    }

    #[test]
    fn source_corruption_guidance_is_typed_and_does_not_mislabel_io_failures() {
        let source = Path::new("/tmp/source.lbox");
        let corrupt = archive_source_error(
            source,
            Box::new(revault_migration::MigrationError::SourceCorrupt(
                "damaged record".into(),
            )),
        );
        assert!(corrupt.to_string().contains("doctor recover --dry-run"));
        assert!(corrupt.to_string().contains("source.lbox was not migrated"));
        for error in [
            revault_migration::MigrationError::Io("permission denied".into()),
            revault_migration::MigrationError::Io("corrupt lockbox page or record".into()),
        ] {
            assert!(!archive_source_error(source, Box::new(error))
                .to_string()
                .contains("recover"));
        }
    }

    #[test]
    fn direct_migration_identity_is_stable_and_destination_specific() {
        let fingerprint = [9; 32];
        let first = deterministic_operation_id(
            ArtifactKind::Archive,
            Path::new("/tmp/source.lbox"),
            Some(Path::new("/tmp/output.lbox")),
            fingerprint,
        );
        assert_eq!(
            first,
            deterministic_operation_id(
                ArtifactKind::Archive,
                Path::new("/tmp/source.lbox"),
                Some(Path::new("/tmp/output.lbox")),
                fingerprint,
            )
        );
        assert_ne!(
            first,
            deterministic_operation_id(
                ArtifactKind::Archive,
                Path::new("/tmp/source.lbox"),
                Some(Path::new("/tmp/other.lbox")),
                fingerprint,
            )
        );
    }

    #[test]
    fn obsolete_attempt_restarts_and_preserves_source_artifacts_and_output() {
        for stage in [
            MigrationStage::Export,
            MigrationStage::Import,
            MigrationStage::Replace,
        ] {
            let temp = tempfile::tempdir().unwrap();
            let source = temp.path().join("source.lbox");
            fs::write(&source, b"unchanged original").unwrap();
            let fingerprint = fingerprint_path(&source).unwrap();
            let work = temp.path().join(".revault-migration-test");
            fs::create_dir(&work).unwrap();
            let path = work.join("archive.migration-state");
            let artifact = work.join("archive.migration");
            fs::write(&artifact, b"encrypted old artifact").unwrap();
            // A user-selected output is outside the working directory.
            let output = temp.path().join("explicit-output.lbox");
            fs::write(&output, b"old output").unwrap();
            let make_initial = || {
                new_journal(
                    [1; 16],
                    ArtifactKind::Archive,
                    source.clone(),
                    2,
                    u32::from(LOCKBOX_FORMAT_VERSION),
                    fingerprint,
                    vec![artifact.clone(), output.clone()],
                )
                .unwrap()
            };
            let mut old = make_initial();
            old.target_format_version = 3;
            old.current_stage = stage;
            old.source_fingerprint = [0; 32];
            assert!(!restart_obsolete_migration(&path, &old, &make_initial()).unwrap());
            assert_eq!(fs::read(&output).unwrap(), b"old output");
            old.source_fingerprint = fingerprint;
            old.target_format_version = u32::from(LOCKBOX_FORMAT_VERSION) + 1;
            assert!(!restart_obsolete_migration(&path, &old, &make_initial()).unwrap());
            assert_eq!(fs::read(&output).unwrap(), b"old output");
            old.target_format_version = 3;
            old.save(&path, b"test password").unwrap();
            let old_bytes = fs::read(&path).unwrap();
            if stage == MigrationStage::Replace {
                // Simulate interruption between preserving the output and
                // renaming the old working directory.
                fs::rename(&output, work.join("previous-output")).unwrap();
            }
            let resumed = load_or_create_journal(&path, b"test password", make_initial()).unwrap();
            assert_eq!(resumed.current_stage, MigrationStage::Export);
            assert_eq!(
                resumed.target_format_version,
                u32::from(LOCKBOX_FORMAT_VERSION)
            );
            assert!(old
                .artifact_key
                .with_bytes(|old_key| resumed
                    .artifact_key
                    .with_bytes(|new_key| old_key != new_key)
                    .unwrap())
                .unwrap());
            assert_eq!(fs::read(&source).unwrap(), b"unchanged original");
            assert!(!output.exists());
            assert!(!artifact.exists());
            let preserved = fs::read_dir(temp.path())
                .unwrap()
                .map(|entry| entry.unwrap().path())
                .find(|entry| {
                    entry
                        .file_name()
                        .unwrap()
                        .to_string_lossy()
                        .starts_with(".revault-preserved-migration-")
                })
                .unwrap();
            assert_eq!(
                fs::read(preserved.join("archive.migration-state")).unwrap(),
                old_bytes
            );
            assert_eq!(
                fs::read(preserved.join("archive.migration")).unwrap(),
                b"encrypted old artifact"
            );
            assert_eq!(
                fs::read(preserved.join("previous-output")).unwrap(),
                b"old output"
            );
            // A repeat resumes the new attempt with the same key.
            let repeated = load_or_create_journal(&path, b"test password", make_initial()).unwrap();
            assert!(resumed
                .artifact_key
                .with_bytes(|key| repeated
                    .artifact_key
                    .with_bytes(|other| key == other)
                    .unwrap())
                .unwrap());
        }
    }

    #[test]
    fn direct_migration_key_is_random_and_zeroizing() {
        let first = generated_migration_key().unwrap();
        let second = generated_migration_key().unwrap();
        assert_eq!(first.len(), 32);
        assert_eq!(second.len(), 32);
        assert!(first
            .with_bytes(|first| second.with_bytes(|second| first != second).unwrap())
            .unwrap());
    }

    #[test]
    fn resume_rejects_a_changed_source() {
        let journal = new_journal(
            [1; 16],
            ArtifactKind::Archive,
            PathBuf::from("source.lbox"),
            1,
            u32::from(LOCKBOX_FORMAT_VERSION),
            [2; 32],
            vec![PathBuf::from("output.lbox")],
        )
        .unwrap();
        let error = validate_resume(
            &journal,
            ArtifactKind::Archive,
            Path::new("source.lbox"),
            1,
            [3; 32],
            Path::new("output.lbox"),
        )
        .unwrap_err();
        assert!(error.to_string().contains("source may have changed"));
    }

    #[test]
    fn interrupted_replace_is_finished_from_the_encrypted_journal() {
        let temp = tempfile::tempdir().unwrap();
        fs::create_dir(temp.path().join("nested")).unwrap();
        let source = temp.path().join("secrets.lbox");
        let backup = versioned_backup_path(&source, 1, u32::from(LOCKBOX_FORMAT_VERSION));
        let output = temp.path().join("migrated.lbox");
        fs::write(&backup, b"old").unwrap();
        let signer = OwnerSigningKeyPair::generate().unwrap();
        let original = Lockbox::create_in_memory(
            revault_lockbox_api::LockboxProtection::ContentKey(
                SecretVec::try_from_slice(b"resume fixture").unwrap(),
            ),
            &signer,
        )
        .unwrap();
        let expected = original.try_to_bytes().unwrap();
        fs::write(&output, &expected).unwrap();
        let work = temp.path().join(".revault-migration-test");
        fs::create_dir(&work).unwrap();
        let mut journal = new_journal(
            [4; 16],
            ArtifactKind::Archive,
            temp.path().join("nested/../secrets.lbox"),
            1,
            u32::from(LOCKBOX_FORMAT_VERSION),
            fingerprint_path(&backup).unwrap(),
            vec![work.join("archive.migration"), output.clone()],
        )
        .unwrap();
        journal.current_stage = MigrationStage::Replace;
        export_archive(
            &original,
            &work.join("archive.latest.migration"),
            &journal.artifact_key,
            [4; 16],
        )
        .unwrap();
        journal
            .save(&work.join("archive.migration-state"), b"resume password")
            .unwrap();

        // Neither a substituted backup nor a substituted output may be
        // installed merely because it has a supported format header.
        fs::write(&backup, b"changed").unwrap();
        assert!(recover_interrupted_replacement(
            &source,
            ArtifactKind::Archive,
            b"resume password"
        )
        .is_err());
        assert!(!source.exists());
        fs::write(&backup, b"old").unwrap();
        let unrelated = Lockbox::create_in_memory(
            revault_lockbox_api::LockboxProtection::ContentKey(
                SecretVec::try_from_slice(b"different key").unwrap(),
            ),
            &signer,
        )
        .unwrap();
        fs::write(&output, unrelated.try_to_bytes().unwrap()).unwrap();
        assert!(recover_interrupted_replacement(
            &source,
            ArtifactKind::Archive,
            b"resume password"
        )
        .is_err());
        assert!(!source.exists());
        fs::write(&output, &expected).unwrap();

        assert!(recover_interrupted_replacement(
            &source,
            ArtifactKind::Archive,
            b"resume password"
        )
        .unwrap());
        assert_eq!(fs::read(&source).unwrap(), expected);
        assert_eq!(fs::read(&backup).unwrap(), b"old");
        assert!(!work.exists());
    }

    #[test]
    fn newer_format_replacement_is_refused_without_modifying_files() {
        for kind in [ArtifactKind::Archive, ArtifactKind::Vault] {
            let current_target = match kind {
                ArtifactKind::Archive => u32::from(LOCKBOX_FORMAT_VERSION),
                ArtifactKind::Vault => CURRENT_VAULT_STRUCTURE_VERSION,
                ArtifactKind::Journal => unreachable!("fixture covers only archives and Vaults"),
            };
            for target in [current_target - 1, current_target, current_target + 1] {
                for slot_offset in [0, 192] {
                    let temp = tempfile::tempdir().unwrap();
                    let source = temp.path().join("source");
                    let output = temp.path().join("output");
                    let container = if kind == ArtifactKind::Vault {
                        fs::create_dir(&output).unwrap();
                        output.join("local-vault.lbox")
                    } else {
                        output.clone()
                    };
                    // No current CLI can create a future header or damage its
                    // first slot. Keep opaque synthetic bytes for this refusal
                    // fixture, including a valid marker only in slot two.
                    let mut future = vec![0_u8; 384];
                    future[slot_offset..slot_offset + 8].copy_from_slice(b"LBX6HDR\0");
                    let future_version = LOCKBOX_FORMAT_VERSION + 1;
                    future[slot_offset + 8..slot_offset + 10]
                        .copy_from_slice(&future_version.to_le_bytes());
                    // The discriminator accepts only checksum-valid future
                    // headers; random corruption must not imply a new format.
                    let mut checksum = Sha256::new();
                    checksum.update(b"lockbox-v1-public-checksum/sha256");
                    checksum.update(160_u64.to_le_bytes());
                    checksum.update(&future[slot_offset..slot_offset + 160]);
                    future[slot_offset + 160..slot_offset + 192]
                        .copy_from_slice(&checksum.finalize());
                    assert_eq!(
                        probe_lockbox_format_version(&future).unwrap(),
                        future_version
                    );
                    fs::write(&container, &future).unwrap();
                    let backup = versioned_backup_path(&source, 1, target);
                    fs::write(&backup, b"original backup").unwrap();
                    let work = temp.path().join(".revault-migration-future");
                    fs::create_dir(&work).unwrap();
                    let mut journal = new_journal(
                        [6; 16],
                        kind,
                        source.clone(),
                        1,
                        target,
                        [7; 32],
                        vec![output.clone()],
                    )
                    .unwrap();
                    journal.current_stage = MigrationStage::Replace;
                    let journal_path = work.join(if kind == ArtifactKind::Vault {
                        "vault.migration-state"
                    } else {
                        "archive.migration-state"
                    });
                    journal.save(&journal_path, b"resume password").unwrap();
                    let journal_bytes = fs::read(&journal_path).unwrap();
                    let error = recover_interrupted_replacement(&source, kind, b"resume password")
                        .unwrap_err();
                    let expected = if target == current_target {
                        "downgrade"
                    } else {
                        "saved migration targets format"
                    };
                    assert!(error.to_string().contains(expected), "{error}");
                    let error =
                        validate_resume(&journal, kind, &source, 1, [7; 32], &output).unwrap_err();
                    assert!(error.to_string().contains(expected), "{error}");
                    // The same resume guard is called before Import can discard
                    // an incomplete output. Assert that stage separately too.
                    journal.current_stage = MigrationStage::Import;
                    assert!(validate_resume(&journal, kind, &source, 1, [7; 32], &output).is_err());
                    // With a present original, the restart helper must also
                    // preserve a future-format output before resume rejects it.
                    fs::write(&source, b"original source").unwrap();
                    let initial = new_journal(
                        journal.operation_id,
                        kind,
                        source.clone(),
                        1,
                        current_target,
                        [7; 32],
                        vec![output.clone()],
                    )
                    .unwrap();
                    assert!(
                        !restart_obsolete_migration(&journal_path, &journal, &initial).unwrap()
                    );
                    assert_eq!(fs::read(&source).unwrap(), b"original source");
                    fs::remove_file(&source).unwrap();
                    assert!(!source.exists());
                    assert_eq!(fs::read(&container).unwrap(), future);
                    assert_eq!(fs::read(&backup).unwrap(), b"original backup");
                    assert_eq!(fs::read(&journal_path).unwrap(), journal_bytes);
                }
            }
        }
    }

    #[test]
    fn older_saved_output_is_not_deleted_or_installed_by_resume() {
        // Historical native setup has no current CLI writer. Use the pinned
        // released format-2 API solely to create the unsupported old output.
        use revault_lockbox_api_structure_v2 as old;
        let secret = old::SecretString::try_from_slice(b"old-output-password").unwrap();
        let signer = old::OwnerSigningKeyPair::generate().unwrap();
        let archive =
            old::Lockbox::create_in_memory(old::LockboxProtection::Password(&secret), &signer)
                .unwrap();
        let bytes = archive.try_to_bytes().unwrap();
        assert_eq!(probe_lockbox_format_version(&bytes).unwrap(), 2);
        for kind in [ArtifactKind::Archive, ArtifactKind::Vault] {
            let target = match kind {
                ArtifactKind::Archive => u32::from(LOCKBOX_FORMAT_VERSION),
                ArtifactKind::Vault => CURRENT_VAULT_STRUCTURE_VERSION,
                ArtifactKind::Journal => unreachable!("fixture covers only archives and Vaults"),
            };
            let temp = tempfile::tempdir().unwrap();
            let source = temp.path().join("source");
            let output = temp.path().join("output");
            let container = if kind == ArtifactKind::Vault {
                fs::create_dir(&output).unwrap();
                output.join("local-vault.lbox")
            } else {
                output.clone()
            };
            fs::write(&container, &bytes).unwrap();
            let backup = versioned_backup_path(&source, 1, target);
            fs::write(&backup, b"original backup").unwrap();
            let work = temp.path().join(".revault-migration-old-output");
            fs::create_dir(&work).unwrap();
            let mut journal = new_journal(
                [8; 16],
                kind,
                source.clone(),
                1,
                target,
                [9; 32],
                vec![output.clone()],
            )
            .unwrap();
            journal.current_stage = MigrationStage::Replace;
            let journal_path = work.join(if kind == ArtifactKind::Vault {
                "vault.migration-state"
            } else {
                "archive.migration-state"
            });
            journal.save(&journal_path, b"resume password").unwrap();
            let journal_bytes = fs::read(&journal_path).unwrap();
            let error =
                recover_interrupted_replacement(&source, kind, b"resume password").unwrap_err();
            assert!(
                error
                    .to_string()
                    .contains("saved migration output uses older format 2"),
                "{error}"
            );
            for stage in [MigrationStage::Import, MigrationStage::Replace] {
                journal.current_stage = stage;
                let error =
                    validate_resume(&journal, kind, &source, 1, [9; 32], &output).unwrap_err();
                assert!(
                    error
                        .to_string()
                        .contains("saved migration output uses unsupported format 2"),
                    "{error}"
                );
            }
            assert!(!source.exists());
            assert_eq!(fs::read(&container).unwrap(), bytes);
            assert_eq!(fs::read(&backup).unwrap(), b"original backup");
            assert_eq!(fs::read(&journal_path).unwrap(), journal_bytes);

            // Once an intact original is available, the high-level loader can
            // safely restart even when a Vault's structure target is unchanged
            // but its saved output uses an older container format.
            let source_container = if kind == ArtifactKind::Vault {
                fs::create_dir(&source).unwrap();
                source.join("local-vault.lbox")
            } else {
                source.clone()
            };
            fs::write(&source_container, b"original source").unwrap();
            journal.source_fingerprint = fingerprint_path(&source_container).unwrap();
            journal.save(&journal_path, b"resume password").unwrap();
            let initial = new_journal(
                journal.operation_id,
                kind,
                source.clone(),
                1,
                target,
                journal.source_fingerprint,
                vec![output.clone()],
            )
            .unwrap();
            let restarted =
                load_or_create_journal(&journal_path, b"resume password", initial).unwrap();
            assert_eq!(restarted.current_stage, MigrationStage::Export);
            assert!(!output.exists());
            assert_eq!(fs::read(&source_container).unwrap(), b"original source");
        }
    }

    #[test]
    fn exporter_registry_and_capability_contract_are_exact() {
        for version in 1..=5 {
            for kind in [ArtifactKind::Vault, ArtifactKind::Archive] {
                let release = exporter_release(kind, version).unwrap();
                assert_eq!(release.package, format!("revault_migrate_v{version}"));
                assert_eq!(
                    release.version,
                    match version {
                        2 | 4 => "0.1.2",
                        1 | 3 => "0.1.1",
                        _ => "0.1.0",
                    }
                );
            }
        }
        let raw = exporter_release(ArtifactKind::Vault, 3).unwrap();
        let recovery = exporter_release(ArtifactKind::Archive, 2).unwrap();
        assert!(!capabilities_match(
            br#"{"protocol":3,"artifact":"archive","native_version":2,"migration_schema":3}"#,
            recovery
        ));
        assert!(!capabilities_match(br#"{"protocol":3,"artifact":"archive","native_version":2,"migration_schema":3,"recovery":true}"#, recovery));
        assert!(capabilities_match(br#"{"protocol":3,"artifact":"archive","native_version":2,"migration_schema":3,"classify_access":true,"recovery":true,"recovery_directory_protocol":1}"#, recovery));
        let mut capability = serde_json::json!({"protocol":4,"artifact":"vault","native_version":3,"migration_schema":3,"container_version":3,"structure_versions":[3],"migration_schemas":[3],"raw_container_export":true,"verified_container_owner":true});
        assert!(capabilities_match(
            &serde_json::to_vec(&capability).unwrap(),
            raw
        ));
        capability["raw_container_export"] = false.into();
        assert!(!capabilities_match(
            &serde_json::to_vec(&capability).unwrap(),
            raw
        ));
        let vault_v2 = exporter_release(ArtifactKind::Vault, 2).unwrap();
        assert_eq!(vault_v2.package, "revault_migrate_v2");
        assert!(capabilities_match(
            br#"{"protocol":4,"artifact":"vault","native_version":2,"migration_schema":3,"container_version":2,"structure_versions":[2,3],"migration_schemas":[2,3],"probe_structure_version":true,"raw_container_export":true,"verified_container_owner":true}"#,
            vault_v2
        ));
        assert!(!capabilities_match(
            br#"{"protocol":2,"artifact":"vault","native_version":2,"migration_schema":2,"container_version":1,"structure_versions":[2],"migration_schemas":[2]}"#,
            vault_v2
        ));
        let vault = exporter_release(ArtifactKind::Vault, 1).unwrap();
        assert_eq!(vault.package, "revault_migrate_v1");
        assert_eq!(vault.binary, "revault-migrate-vault-v1");

        assert!(capabilities_match(
            br#"{"protocol":2,"artifact":"vault","native_version":1,"migration_schema":2,"container_version":1,"structure_versions":[1,2],"migration_schemas":[1,2],"probe_structure_version":true}"#,
            vault
        ));
        assert!(!capabilities_match(
            br#"{"protocol":1,"artifact":"archive","native_version":1,"migration_schema":1}"#,
            vault
        ));

        let archive = exporter_release(ArtifactKind::Archive, 1).unwrap();
        assert_eq!(archive.package, "revault_migrate_v1");
        assert_eq!(archive.binary, "revault-migrate-archive-v1");

        assert!(capabilities_match(
            br#"{"protocol":3,"artifact":"archive","native_version":1,"migration_schema":2,"classify_access":true}"#,
            archive
        ));
        assert!(!capabilities_match(
            br#"{"protocol":1,"artifact":"archive","native_version":1,"migration_schema":1}"#,
            archive
        ));
    }
}

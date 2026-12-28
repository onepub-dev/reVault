use super::context::{
    cli_error, default_vault, ensure_default_vault_initialized, ensure_lockbox_path_accessible,
    load_contact_file, load_contact_from_arg, load_contact_from_vault, load_private_key_from_arg,
    mirror_key_directory, mirror_key_directory_with_vault, open_existing, read_new_password,
    read_password, require_arg, Access, CliResult,
};
use super::output::{output_format_from_matches, print_records, OutputFormat};
use super::session::clear_default_if_matches;
use super::{
    command_lockbox, default_lockbox_for_command, looks_like_lockbox_path,
    optional_lockbox_positionals, optional_lockbox_value, positional_values,
};
use clap::ArgMatches;
use revault_lockbox_api::vault_integration::VaultOpen;
use revault_lockbox_api::{
    ContactKeyPair, ContactPublicKey, Error, Lockbox, LockboxKeySlotProtection, LockboxOpen,
    LockboxProtection,
};
use revault_vault_api::{
    auto_open_scope, encode_hex, export_private_key, list as list_open_lockboxes, local_vault,
    AutoOpenScope, ContentKeyStore, KeyFormat, NoopStore, SecretVec, Vault, VaultDirectory,
};
use std::collections::{BTreeMap, BTreeSet};
use std::env;
use std::fs;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

pub(crate) fn create_matches(matches: &ArgMatches, access: &Access) -> CliResult<()> {
    let selected = super::selected_lockbox(super::aliases::TargetPolicy::MustBeMissing)?;
    let path = create_path(&selected)?;
    validate_creation_options(matches)?;
    if matches!(access, Access::Protected(_)) && configured_creation(matches) {
        return Err(cli_error("protected creation requires default encryption, signing and compression and a single Profile"));
    }
    // Explicit invalid input is rejected before touching the destination. A
    // filename-derived name cannot prevent otherwise valid archive creation.
    let name = if let Some(name) = matches.get_one::<String>("alias") {
        Ok(revault_vault_api::normalize_lockbox_alias_name(name)?)
    } else {
        path.file_stem()
            .and_then(|name| name.to_str())
            .ok_or_else(|| {
                Error::InvalidInput("filename is not UTF-8; choose --alias explicitly".into())
            })
            .and_then(revault_vault_api::derive_lockbox_alias_name)
    };
    ensure_new_lockbox_path(&path)?;
    let needs_vault =
        !configured_creation(matches) || configured_creation_needs_vault(matches, access);
    let mut vault = None;
    let aliases = aliases_for_recreated_path(&path, needs_vault, &mut vault)?;
    if (configured_creation(matches) && needs_vault)
        || (!configured_creation(matches)
            && (matches.get_flag("password")
                || matches.contains_id("for")
                || matches!(access, Access::PromptPassword)))
    {
        ensure_default_vault_initialized()?;
    }
    // Reuse any Vault opened for alias recovery. Standalone unsigned creation
    // only opens a Vault when an explicit alias or unlocked Vault requests it.
    if needs_vault
        || vault.is_some()
        || matches.contains_id("alias")
        || super::completion::read_only_vault().is_some()
    {
        creation_vault(&mut vault)?;
    }
    let machine = vault.is_some() && super::machine::configured()?;
    create_without_alias(matches, access, vault.as_ref())?;
    if let Ok(info) = Lockbox::inspect_file(&path) {
        if info
            .format_options
            .is_some_and(|f| f.encryption == revault_lockbox_api::EncryptionMode::None)
        {
            println!("Access: unencrypted. Anyone with the file can read it.");
        } else if info.key_slots.is_empty() {
            println!("Access: content key only. Keep the key separately.");
        } else {
            report_access(info.key_slots.iter().map(|slot| slot.protection));
        }
    }
    if machine {
        eprintln!("Machine Vault: ensure an independently recoverable owner can open this Lockbox before relying on it.");
    }
    let Some(vault) = vault.as_ref() else {
        eprintln!("Warning: lockbox created, but no alias was created: no unlocked Vault is available. Register an alias later with `lbx vault lockbox alias set`.");
        return Ok(());
    };
    let register = || -> CliResult<()> {
        let identity = Lockbox::inspect_file(&path)?.lockbox_id;
        vault.remember_known_lockbox(identity, &path)?;
        // A recreated path gets a new identity. Preserve its aliases without
        // copying credentials associated with the previous archive.
        for alias in aliases {
            vault.set_lockbox_alias(&alias, identity)?;
        }
        let name = name?;
        if let Some(existing) = vault
            .list_lockbox_aliases()?
            .iter()
            .find(|alias| alias.name == name)
        {
            if existing.lockbox_id != identity {
                return Err(cli_error(format!(
                    "alias '{name}' already exists; its mapping is unchanged"
                )));
            }
            return Ok(());
        }
        vault.set_lockbox_alias(&name, identity)?;
        println!("Alias created: a@{name}");
        Ok(())
    };
    if let Err(error) = register() {
        eprintln!("Warning: lockbox created, but no alias was created: {error}");
    }
    Ok(())
}

// Capture references before creation replaces the known-path record. The new
// archive receives a fresh identity; only aliases, never old credentials, follow.
fn aliases_for_recreated_path(
    path: &Path,
    vault_required: bool,
    vault: &mut Option<VaultDirectory>,
) -> CliResult<Vec<String>> {
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        env::current_dir()?.join(path)
    };
    let absolute = absolute
        .parent()
        .and_then(|parent| fs::canonicalize(parent).ok())
        .and_then(|parent| absolute.file_name().map(|name| parent.join(name)))
        .unwrap_or(absolute);
    let (known, aliases) = if let Some(vault) = super::completion::read_only_vault() {
        (vault.list_known_lockboxes()?, vault.list_lockbox_aliases()?)
    } else if (super::command_lockbox_is_reference() || vault_required)
        && revault_vault_api::default_vault_path()?.exists()
    {
        let vault = creation_vault(vault)?;
        (vault.list_known_lockboxes()?, vault.list_lockbox_aliases()?)
    } else {
        return Ok(Vec::new());
    };
    let identities = known
        .into_iter()
        .filter(|known| Path::new(&known.path) == absolute)
        .map(|known| known.lockbox_id)
        .collect::<Vec<_>>();
    Ok(aliases
        .into_iter()
        .filter(|alias| identities.contains(&alias.lockbox_id))
        .map(|alias| alias.name)
        .collect())
}

// Keep a prompted Vault open for this command only: inventory, creation and
// alias rebinding must not independently request the same passphrase.
fn creation_vault(vault: &mut Option<VaultDirectory>) -> CliResult<&VaultDirectory> {
    if vault.is_none() {
        *vault = Some(default_vault()?);
    }
    Ok(vault.as_ref().unwrap())
}

fn configured_creation(matches: &ArgMatches) -> bool {
    matches.get_flag("password")
        || matches.contains_id("for")
        || matches.get_flag("no-size-padding")
        || ["encryption", "signing", "compression", "compression-level"]
            .iter()
            .any(|name| matches.contains_id(name))
}

fn configured_creation_needs_vault(matches: &ArgMatches, access: &Access) -> bool {
    let signed = matches
        .get_one::<String>("signing")
        .map_or(!matches.get_flag("password"), |mode| mode == "owner");
    let plaintext = matches
        .get_one::<String>("encryption")
        .is_some_and(|mode| mode == "none");
    signed
        || matches.contains_id("for")
        || (!plaintext && !matches.get_flag("password") && !matches!(access, Access::ContentKey(_)))
}

fn create_without_alias(
    matches: &ArgMatches,
    access: &Access,
    vault: Option<&VaultDirectory>,
) -> CliResult<()> {
    if configured_creation(matches) {
        return create_configured(matches, access, vault);
    }
    let mut args = Vec::new();
    if matches.get_flag("password") {
        args.push("--password".to_string());
    }
    if let Some(contact) = matches.get_one::<String>("for") {
        args.push("--contact".to_string());
        args.push(contact.clone());
    }
    let lockbox = command_lockbox()
        .ok_or_else(|| cli_error("missing lockbox; use `lockbox LOCKBOX create`"))?;
    args.push(lockbox);
    create_with_description(
        &args,
        access,
        matches.get_one::<String>("description").map(String::as_str),
        vault.ok_or_else(|| cli_error("creation requires an unlocked Vault"))?,
    )
}

fn validate_creation_options(matches: &ArgMatches) -> CliResult<()> {
    if matches
        .get_one::<String>("compression")
        .is_some_and(|mode| mode == "none")
        && matches.contains_id("compression-level")
    {
        return Err(cli_error("--compression-level requires --compression zstd"));
    }
    let plaintext = matches
        .get_one::<String>("encryption")
        .is_some_and(|mode| mode == "none");
    if plaintext
        && (matches.get_flag("password")
            || matches.contains_id("for")
            || matches.contains_id("key"))
    {
        return Err(cli_error(
            "--encryption none does not accept decryption credentials",
        ));
    }
    Ok(())
}

fn create_configured(
    matches: &ArgMatches,
    access: &Access,
    vault: Option<&VaultDirectory>,
) -> CliResult<()> {
    use revault_lockbox_api::{Compression, Encryption, LockboxCreateOptions, Signing, ZstdLevel};
    let plaintext = matches
        .get_one::<String>("encryption")
        .is_some_and(|mode| mode == "none");
    let compression = if matches
        .get_one::<String>("compression")
        .is_some_and(|mode| mode == "none")
    {
        Compression::None
    } else {
        Compression::Zstd {
            level: ZstdLevel::new(*matches.get_one::<u8>("compression-level").unwrap_or(&3))?,
        }
    };
    let path = create_path(&command_lockbox().ok_or_else(|| cli_error("missing lockbox"))?)?;
    ensure_new_lockbox_path(&path)?;
    let mut password = None;
    let mut independently_protected = false;
    let mut cache_key = None;
    let encryption = if plaintext {
        Encryption::None
    } else {
        let protection = if matches.get_flag("password") {
            password = Some(read_new_password()?);
            LockboxProtection::Password(password.as_ref().unwrap())
        } else if let Some(contact_name) = matches.get_one::<String>("for") {
            let vault = vault.unwrap();
            password = resolve_profile_password(contact_name, vault, Some((matches, "create")))?;
            independently_protected = password.is_some()
                && vault.protected_profile_exists(
                    contact_name
                        .strip_prefix("profile:")
                        .unwrap_or(contact_name),
                )?;
            if let Some(password) = password.as_ref() {
                super::context::validate_new_password(password, "Lockbox password")?;
                LockboxProtection::Password(password)
            } else {
                let contact = load_contact_from_vault(contact_name, vault)?;
                LockboxProtection::ContactPublicKey {
                    name: contact.name.map(|name| access_entry_name(&name)),
                    contact: contact.public_key,
                }
            }
        } else if let Access::ContentKey(key) = access {
            LockboxProtection::ContentKey(key.try_clone()?)
        } else {
            let contact =
                load_contact_from_vault(VaultDirectory::DEFAULT_KEY_NAME, vault.unwrap())?;
            LockboxProtection::ContactPublicKey {
                name: contact.name.map(|name| access_entry_name(&name)),
                contact: contact.public_key,
            }
        };
        Encryption::Encrypted(protection)
    };
    let signed = matches
        .get_one::<String>("signing")
        .map_or(password.is_none(), |mode| mode == "owner");
    let signing_key = if signed {
        Some(
            vault
                .ok_or_else(|| cli_error("owner signing requires an unlocked Vault"))?
                .load_owner_signing_key(VaultDirectory::DEFAULT_KEY_NAME)?,
        )
    } else {
        None
    };
    let signing = signing_key.as_ref().map_or(Signing::None, Signing::Owner);
    let mut lb = Lockbox::create_file_with_options(
        &path,
        LockboxCreateOptions {
            compression,
            size_padding: if matches.get_flag("no-size-padding") {
                revault_lockbox_api::SizePadding::None
            } else {
                revault_lockbox_api::SizePadding::Default
            },
            ..LockboxCreateOptions::new(encryption, signing)
        },
    )?;
    set_initial_description(
        &mut lb,
        matches.get_one::<String>("description").map(String::as_str),
    )?;
    if let Some(password) = password.as_ref() {
        if let Some(profile) = matches.get_one::<String>("for") {
            let slot = lb
                .list_key_slots()
                .into_iter()
                .find(|slot| slot.protection == LockboxKeySlotProtection::Password)
                .ok_or_else(|| cli_error("created password slot is missing"))?;
            vault
                .ok_or_else(|| cli_error("password profile requires an unlocked Vault"))?
                .remember_access_slot_label(lb.lockbox_id(), slot.id, profile)?;
        }
        if !independently_protected {
            let backup = VaultOpen::export_key_directory_backup(&lb)?;
            let opened = VaultOpen::key_directory_backup_with_password(&backup, password)?;
            cache_key = Some(opened.try_clone_key()?);
            if let Some(vault) = vault {
                remember_lockbox_password_if_enabled_with_vault(&lb, password, vault)?;
            }
        }
    }
    if let Some(key) = cache_key {
        local_vault()
            .store()
            .put_content_key_for_path(lb.lockbox_id(), key, &path)?;
    }
    if let Some(vault) = vault {
        mirror_key_directory_with_vault(&lb, &path, vault)?;
    }
    println!("Lockbox created: {}", path.display());
    Ok(())
}

fn create_with_description(
    args: &[String],
    access: &Access,
    description: Option<&str>,
    vault: &VaultDirectory,
) -> CliResult<()> {
    if args.first().map(String::as_str) == Some("--password") {
        let lockbox_path = create_path(require_arg(args, 1, "lockbox")?)?;
        ensure_new_lockbox_path(&lockbox_path)?;
        let signing_key = vault.load_owner_signing_key(VaultDirectory::DEFAULT_KEY_NAME)?;
        println!("Creating lockbox: {}", lockbox_path.display());
        let password = read_new_password()?;
        let mut lb = local_vault().create_lockbox_with_signing_key(
            &lockbox_path,
            LockboxProtection::Password(&password),
            &signing_key,
        )?;
        set_initial_description(&mut lb, description)?;
        remember_lockbox_password_if_enabled_with_vault(&lb, &password, vault)?;
        mirror_key_directory_with_vault(&lb, &lockbox_path, vault)?;
        println!("Lockbox created: {}", lockbox_path.display());
        return Ok(());
    }
    if args.first().map(String::as_str) == Some("--contact") {
        let contact_name = require_arg(args, 1, "contact")?;
        let lockbox_path = create_path(require_arg(args, 2, "lockbox")?)?;
        ensure_new_lockbox_path(&lockbox_path)?;
        let signing_key = vault.load_owner_signing_key(VaultDirectory::DEFAULT_KEY_NAME)?;
        if let Some(password) = resolve_profile_password(contact_name, vault, None)? {
            super::context::validate_new_password(&password, "Lockbox password")?;
            let mut lb = local_vault().create_lockbox_with_signing_key(
                &lockbox_path,
                LockboxProtection::Password(&password),
                &signing_key,
            )?;
            set_initial_description(&mut lb, description)?;
            mirror_key_directory_with_vault(&lb, &lockbox_path, vault)?;
            let slot = lb
                .list_key_slots()
                .into_iter()
                .find(|slot| slot.protection == LockboxKeySlotProtection::Password)
                .ok_or_else(|| cli_error("created password slot is missing"))?;
            vault.remember_access_slot_label(lb.lockbox_id(), slot.id, contact_name)?;
            println!("Lockbox created: {}", lockbox_path.display());
            return Ok(());
        }
        let contact = load_contact_from_vault(contact_name, vault)?;
        println!("Creating lockbox: {}", lockbox_path.display());
        let mut lb = Vault::new(NoopStore).create_lockbox_with_signing_key(
            &lockbox_path,
            LockboxProtection::ContactPublicKey {
                name: contact.name.map(|name| access_entry_name(&name)),
                contact: contact.public_key,
            },
            &signing_key,
        )?;
        set_initial_description(&mut lb, description)?;
        mirror_key_directory_with_vault(&lb, &lockbox_path, vault)?;
        println!("Lockbox created: {}", lockbox_path.display());
        return Ok(());
    }
    let lockbox_path = create_path(require_arg(args, 0, "lockbox")?)?;
    ensure_new_lockbox_path(&lockbox_path)?;
    println!("Creating lockbox: {}", lockbox_path.display());
    match access {
        Access::Protected(profile) => {
            let mut lb = if profile.is_password()? {
                let password = profile
                    .password()?
                    .ok_or_else(|| cli_error("Missing Profile password."))?;
                super::context::validate_new_password(&password, "Lockbox password")?;
                let signer = vault.load_owner_signing_key(VaultDirectory::DEFAULT_KEY_NAME)?;
                profile.create_password_lockbox(&lockbox_path, &signer)?
            } else {
                profile.create(&lockbox_path)?
            };
            set_initial_description(&mut lb, description)?;
            mirror_key_directory_with_vault(&lb, &lockbox_path, vault)?;
            let slot = lb
                .list_key_slots()
                .into_iter()
                .next()
                .ok_or_else(|| cli_error("missing protected recipient"))?;
            vault.remember_access_slot_label(
                lb.lockbox_id(),
                slot.id,
                profile.recipient_label(),
            )?;
        }
        Access::ContentKey(key) => {
            let signing_key = vault.load_owner_signing_key(VaultDirectory::DEFAULT_KEY_NAME)?;
            let mut lb = Vault::new(NoopStore).create_lockbox_with_signing_key(
                &lockbox_path,
                LockboxProtection::ContentKey(key.try_clone()?),
                &signing_key,
            )?;
            set_initial_description(&mut lb, description)?;
            mirror_key_directory_with_vault(&lb, &lockbox_path, vault)?;
        }
        Access::PromptPassword => {
            let signing_key = vault.load_owner_signing_key(VaultDirectory::DEFAULT_KEY_NAME)?;
            let contact = load_contact_from_vault(VaultDirectory::DEFAULT_KEY_NAME, vault)?;
            let mut lb = Vault::new(NoopStore).create_lockbox_with_signing_key(
                &lockbox_path,
                LockboxProtection::ContactPublicKey {
                    name: contact.name.map(|name| access_entry_name(&name)),
                    contact: contact.public_key,
                },
                &signing_key,
            )?;
            set_initial_description(&mut lb, description)?;
            mirror_key_directory_with_vault(&lb, &lockbox_path, vault)?;
        }
        Access::CacheOnly => {
            return Err(Error::InvalidInput("create requires an open method".to_string()).into());
        }
    }
    println!("Lockbox created: {}", lockbox_path.display());
    Ok(())
}

fn set_initial_description(lockbox: &mut Lockbox, description: Option<&str>) -> CliResult<()> {
    if let Some(description) = description {
        lockbox.set_description(description)?;
        lockbox.commit()?;
    }
    Ok(())
}

pub(crate) fn open_matches(matches: &ArgMatches, target: Option<&str>) -> CliResult<()> {
    open_options(OpenOptions::from_matches(matches)?, target)
}

fn open_options(options: OpenOptions, target: Option<&str>) -> CliResult<()> {
    ensure_lockbox_path_accessible(&options.lockbox_path)?;
    // Probe for credential-free opening, but defer inspection failures until
    // after credential selection so the vault-init diagnostic retains priority.
    let inspection = Lockbox::inspect_file(&options.lockbox_path);
    if inspection
        .as_ref()
        .ok()
        .and_then(|inspection| inspection.format_options)
        .is_some_and(|format| format.encryption == revault_lockbox_api::EncryptionMode::None)
    {
        drop(Lockbox::open(
            Path::new(&options.lockbox_path),
            LockboxOpen::Unencrypted,
        )?);
        println!("Lockbox opened: {}", options.lockbox_path);
        return Ok(());
    }
    if !matches!(options.password_source, PasswordSource::Prompt)
        || (env::var_os("LOCKBOX_PASSWORD").is_some()
            && !revault_vault_api::default_vault_path()?.exists())
    {
        let password = options.read_password()?;
        local_vault().open_password_read_only_with_budget(
            &options.lockbox_path,
            &password,
            options.ttl_seconds,
            options.password_slot_budget,
        )?;
        println!("Lockbox opened: {}", options.lockbox_path);
        return Ok(());
    }
    // Opening a lockbox must never initialise the local vault as a side
    // effect.  Apart from being surprising, doing so makes an arbitrary
    // passphrase look like a successful vault setup and can produce a
    // misleading "no password access" error below.
    ensure_default_vault_initialized()?;
    let inspection = inspection?;
    let has_password_slot = inspection
        .key_slots
        .iter()
        .any(|slot| slot.protection == LockboxKeySlotProtection::Password);
    let vault = default_vault()?;
    if matches!(options.password_source, PasswordSource::Prompt) {
        if let Some(lb) = open_with_vault_profile(&options, &vault)? {
            mirror_key_directory_with_vault(&lb, &options.lockbox_path, &vault)?;
            println!("Lockbox opened: {}", options.lockbox_path);
            return Ok(());
        }
        if !has_password_slot {
            let slots: Vec<_> = inspection
                .key_slots
                .iter()
                .filter(|slot| slot.protection == LockboxKeySlotProtection::Contact)
                .map(|slot| slot.id)
                .collect();
            let profiles = vault.protected_recipients(inspection.lockbox_id, &slots)?;
            if let Some(profile) = profiles.first() {
                let target = match target {
                    None => String::new(),
                    Some(s)
                        if s.bytes()
                            .all(|b| b.is_ascii_alphanumeric() || b"./_@-".contains(&b)) =>
                    {
                        format!(" {s}")
                    }
                    Some(_) => " LOCKBOX".to_string(),
                };
                let select = if slots.len() > 1 {
                    format!(" --profile {profile}")
                } else {
                    String::new()
                };
                return Err(super::context::cli_diagnostic(
                    super::error_output::ExitCode::General,
                    format!(
                        "The protected Profile '{profile}' cannot open a reusable session. \
                         Protected Profiles require authentication for each command."
                    ),
                    Vec::new(),
                    format!("Run the command directly, for example `lbx{target} list{select}`."),
                ));
            }
            return Err(cli_error(format!(
                "none of the local vault profiles can open {}; the lockbox has no password access",
                options.lockbox_path
            )));
        }
    }
    let password = options.read_password()?;
    let lb = local_vault().open_lockbox_with_read_only(
        &options.lockbox_path,
        LockboxOpen::PasswordWithBudget {
            password: &password,
            max_derivations: options.password_slot_budget,
        },
        options.ttl_seconds,
    )?;
    mirror_key_directory_with_vault(&lb, &options.lockbox_path, &vault)?;
    remember_lockbox_password_if_enabled_with_vault(&lb, &password, &vault)?;
    // The duration-aware open above already cached this authenticated key
    // with the requested TTL; do not repeat password derivations here.
    println!("Lockbox opened: {}", options.lockbox_path);
    Ok(())
}

fn open_with_vault_profile(
    options: &OpenOptions,
    vault: &VaultDirectory,
) -> CliResult<Option<Lockbox<revault_lockbox_api::ReadOnly>>> {
    let mut profiles = vault.list_private_keys()?;
    if let Some(index) = profiles
        .iter()
        .position(|name| name == VaultDirectory::DEFAULT_KEY_NAME)
    {
        let default = profiles.remove(index);
        profiles.insert(0, default);
    }
    for profile in profiles {
        let keypair = vault.load_private_key(&profile)?;
        let opened = local_vault().open_lockbox_with_read_only(
            &options.lockbox_path,
            LockboxOpen::ContactKeyPair(keypair),
            options.ttl_seconds,
        );
        match opened {
            Ok(lockbox) => return Ok(Some(lockbox)),
            Err(Error::InvalidKey) => {}
            Err(err) => return Err(err.into()),
        }
    }
    for name in vault.list_password_profiles()? {
        let password = vault.load_profile_password(&name)?;
        let opened = local_vault().open_lockbox_with_read_only(
            &options.lockbox_path,
            LockboxOpen::PasswordWithBudget {
                password: &password,
                max_derivations: options.password_slot_budget,
            },
            options.ttl_seconds,
        );
        match opened {
            Ok(lockbox) => return Ok(Some(lockbox)),
            Err(Error::InvalidKey) => {}
            Err(err) => return Err(err.into()),
        }
    }
    Ok(None)
}

fn remember_lockbox_password_if_enabled_with_vault<State>(
    lockbox: &Lockbox<State>,
    password: &revault_vault_api::SecretString,
    vault: &VaultDirectory,
) -> CliResult<()> {
    if auto_open_scope()? == AutoOpenScope::Lockboxes {
        vault.remember_lockbox_password(lockbox.lockbox_id(), password)?;
    }
    Ok(())
}

pub(crate) fn close_matches(matches: &ArgMatches) -> CliResult<()> {
    close(&[optional_lockbox_value(matches, "lockbox")?])
}

pub(crate) fn close(args: &[String]) -> CliResult<()> {
    let lockbox_path = require_arg(args, 0, "lockbox")?;
    if lockbox_path == "--all" {
        return Err(Error::InvalidInput(
            "close --all has been removed; use `lockbox session close-all`".to_string(),
        )
        .into());
    }
    let was_open = lockbox_is_open(lockbox_path);
    local_vault().close_lockbox(lockbox_path)?;
    clear_default_if_matches(lockbox_path)?;
    if was_open {
        println!("Lockbox closed: {lockbox_path}");
    } else {
        println!("Lockbox was already closed: {lockbox_path}");
    }
    Ok(())
}

fn lockbox_is_open(lockbox_path: &str) -> bool {
    let Ok(lockbox_id) = VaultOpen::read_lockbox_id(Path::new(lockbox_path)) else {
        return false;
    };
    list_open_lockboxes()
        .map(|lockboxes| {
            lockboxes
                .iter()
                .any(|lockbox| lockbox.id == lockbox_id.to_string())
        })
        .unwrap_or(false)
}

pub(crate) fn keygen_matches(matches: &ArgMatches) -> CliResult<()> {
    keygen(&[
        required_value(matches, "private-key"),
        required_value(matches, "public-key"),
    ])
}

pub(crate) fn keygen(args: &[String]) -> CliResult<()> {
    let private_path = require_arg(args, 0, "private key path")?;
    let public_path = require_arg(args, 1, "public key path")?;
    let keypair = ContactKeyPair::generate()?;
    write_private_key(
        private_path,
        &export_private_key(&keypair, KeyFormat::RawHex)?,
    )?;
    fs::write(public_path, encode_hex(&keypair.public_key().to_bytes()))?;
    println!("Keypair created: {private_path}, {public_path}");
    Ok(())
}

pub(crate) fn open_key_matches(matches: &ArgMatches) -> CliResult<()> {
    let values = positional_values(matches, "args");
    let args = match values.as_slice() {
        [] => vec![default_lockbox_for_command()?],
        [first] if looks_like_lockbox_path(first) => vec![first.clone()],
        [key] => vec![default_lockbox_for_command()?, key.clone()],
        [lockbox, key] if looks_like_lockbox_path(lockbox) => vec![lockbox.clone(), key.clone()],
        [lockbox, _] => {
            return Err(cli_error(format!(
                "lockbox path must end with .lbox: {lockbox}"
            )))
        }
        _ => unreachable!("clap limits open-key positional arguments"),
    };
    open_key(&args)
}

pub(crate) fn open_key(args: &[String]) -> CliResult<()> {
    let lockbox_path = require_arg(args, 0, "lockbox")?;
    let keypair = load_private_key_from_arg(args.get(1).map(String::as_str))?;
    let lb = local_vault().open_lockbox_with(lockbox_path, LockboxOpen::ContactKeyPair(keypair))?;
    mirror_key_directory(&lb, lockbox_path)?;
    println!("Lockbox opened: {lockbox_path}");
    Ok(())
}

pub(crate) fn access_matches(matches: &ArgMatches, access: &Access) -> CliResult<()> {
    let (command, sub) = matches
        .subcommand()
        .ok_or_else(|| Error::InvalidInput("missing access command".to_string()))?;
    match command {
        "grant" => grant_access(
            sub,
            &optional_lockbox_positionals(
                sub.get_one::<String>("recipient")
                    .into_iter()
                    .chain(sub.get_one::<String>("public-key"))
                    .cloned()
                    .collect(),
                1,
            )?,
            access,
        ),
        "list" | "ls" => list_access_with_format(
            &[default_lockbox_for_command()?],
            access,
            output_format_from_matches(sub)?,
            sub.get_flag("verbose"),
        ),
        "refresh" => {
            let positionals = positional_values(sub, "args");
            let scope = if sub.get_flag("all") {
                if positionals.len() > 1 {
                    return Err(cli_error(
                        "access refresh --all accepts at most one profile argument",
                    ));
                }
                RefreshScope::All {
                    profile: positionals.first().cloned(),
                }
            } else {
                let args = optional_lockbox_positionals(positionals, 1)?;
                if args.len() > 2 {
                    return Err(cli_error(
                        "access refresh requires lockbox and profile arguments",
                    ));
                }
                RefreshScope::One {
                    lockbox_path: require_arg(&args, 0, "lockbox")?.to_string(),
                    profile: require_arg(&args, 1, "profile")?.to_string(),
                }
            };
            refresh_access_request(
                RefreshAccessRequest {
                    scope,
                    dry_run: sub.get_flag("dry-run"),
                    yes: sub.get_flag("yes"),
                },
                access,
            )
        }
        "revoke" => revoke_access(
            sub,
            &optional_lockbox_positionals(positional_values(sub, "args"), 1)?,
            access,
        ),
        _ => Err(Error::InvalidInput(format!("unknown access command: {command}")).into()),
    }
}

fn report_access(slots: impl Iterator<Item = LockboxKeySlotProtection>) {
    let (mut contacts, mut passwords) = (0, 0);
    for slot in slots {
        match slot {
            LockboxKeySlotProtection::Contact => contacts += 1,
            LockboxKeySlotProtection::Password => passwords += 1,
            _ => continue,
        }
    }
    println!("Access: {contacts} contact-key slots, {passwords} password slots. Each can independently grant reads. Profile approval covers only that Profile.");
}

fn grant_access(options: &ArgMatches, args: &[String], access: &Access) -> CliResult<()> {
    let lockbox_path = require_arg(args, 0, "lockbox")?;
    let contact_arg = require_arg(args, 1, "profile or contact")?;
    if args.len() == 2 {
        let password = {
            let vault = default_vault()?;
            resolve_profile_password(contact_arg, &vault, Some((options, "access grant")))?
        };
        if let Some(password) = password {
            let mut lb = open_existing(lockbox_path, access)?;
            let vault = default_vault()?;
            let name = access_entry_name(contact_arg);
            for label in vault.list_access_slot_labels(lb.lockbox_id())? {
                if !label.name.starts_with("contact:") && access_entry_name(&label.name) == name {
                    if lb.password_opens_slot(label.slot_id, &password)? {
                        println!("Access already granted: {contact_arg}");
                        return Ok(());
                    }
                    return Err(cli_error("profile credential differs from its existing access entry; revoke that entry before granting the replacement"));
                }
            }
            super::context::validate_new_password(&password, "Lockbox password")?;
            let slot_id = lb.add_password(&password)?;
            lb.commit()?;
            mirror_key_directory_with_vault(&lb, lockbox_path, &vault)?;
            vault.remember_access_slot_label(lb.lockbox_id(), slot_id, contact_arg)?;
            println!("Access granted: slot {slot_id}");
            report_access(lb.list_key_slots().into_iter().map(|slot| slot.protection));
            return Ok(());
        }
    }
    let contact = if let Some(public_key_path) = args.get(2) {
        load_contact_file(contact_arg, public_key_path)?
    } else {
        if Path::new(contact_arg).exists() {
            return Err(cli_error(
                "public key files require a contact name: lockbox <lockbox> access grant <name> <public-key>",
            ));
        }
        load_contact_from_arg(contact_arg)?
    };
    let name = contact.name.ok_or_else(|| {
        cli_error(
            "access entries require a name; use lockbox <lockbox> access grant <name> <public-key>",
        )
    })?;
    let mut lb = open_existing(lockbox_path, access)?;
    let slot_id = lb.add_contact_named(access_entry_name(&name), &contact.public_key)?;
    lb.commit()?;
    mirror_key_directory(&lb, lockbox_path)?;
    default_vault()?.remember_access_slot_label(lb.lockbox_id(), slot_id, name)?;
    println!("Access granted: slot {slot_id}");
    report_access(lb.list_key_slots().into_iter().map(|slot| slot.protection));
    Ok(())
}

fn resolve_profile_password(
    arg: &str,
    vault: &VaultDirectory,
    request: Option<(&ArgMatches, &str)>,
) -> CliResult<Option<revault_vault_api::SecretString>> {
    if arg.starts_with("contact:") || Path::new(arg).exists() {
        return Ok(None);
    }
    let name = arg.strip_prefix("profile:").unwrap_or(arg);
    let independent = vault.protected_profile_exists(name)?
        && vault.protected_unlock_info(name)?.contact.is_none();
    if !independent && !vault.password_profile_exists(name)? {
        return Ok(None);
    }
    if name == arg && vault.contact_exists(name)? {
        return Err(cli_error(format!(
            "ambiguous access target: {name}; use profile:{name} or contact:{name}"
        )));
    }
    if independent {
        let (options, operation) = request
            .ok_or_else(|| cli_error("Unlock the protected password Profile explicitly."))?;
        return Ok(super::protected::unlock(vault, name, options, operation, true)?.password()?);
    }
    Ok(Some(vault.load_profile_password(name)?))
}

fn required_value(matches: &ArgMatches, name: &str) -> String {
    matches
        .get_one::<String>(name)
        .unwrap_or_else(|| panic!("clap did not provide required argument {name}"))
        .clone()
}

fn list_access_with_format(
    args: &[String],
    access: &Access,
    format: OutputFormat,
    verbose: bool,
) -> CliResult<()> {
    let lockbox_path = require_arg(args, 0, "lockbox")?;
    let lb = super::context::open_for_reading(lockbox_path, access)?;
    if matches!(access, Access::Protected(_)) && lb.list_key_slots().len() > 1 {
        eprintln!("Warning: additional access slots may allow opening without this Profile.");
    }
    let owner = lb.owner_inspection()?;
    let owner_fingerprint = owner.fingerprint.unwrap_or_else(|| "-".to_string());
    let owner_signed = if owner.signed { "yes" } else { "no" }.to_string();
    let metadata = fs::metadata(lockbox_path).ok();
    let vault = super::context::available_vault();
    let labels = slot_labels(vault.as_ref(), lb.lockbox_id());
    let profiles = vault
        .as_ref()
        .map(super::vault::OwnerProfiles::load)
        .unwrap_or_default();
    let profile = if owner.signed {
        profiles.resolve(&owner_fingerprint)
    } else {
        "(unsigned)"
    };
    let display_owner = match format {
        OutputFormat::Table if verbose && owner.signed => {
            format!("{profile} ({owner_fingerprint})")
        }
        OutputFormat::Table => profile.to_owned(),
        _ => owner_fingerprint,
    };
    let created = metadata
        .as_ref()
        .and_then(|metadata| metadata.created().ok())
        .map(format_system_time_utc)
        .unwrap_or_else(|| "-".to_string());
    let updated = metadata
        .as_ref()
        .and_then(|metadata| metadata.modified().ok())
        .map(format_system_time_utc)
        .unwrap_or_else(|| "-".to_string());
    let mut rows = Vec::new();
    for slot in lb.list_key_slots() {
        let name = labels
            .get(&slot.id)
            .cloned()
            .unwrap_or_else(|| "-".to_string());
        let mut row = vec![
            slot.id.to_string(),
            name,
            format!("{:?}", slot.protection),
            slot.algorithm.to_string(),
            display_owner.clone(),
            owner_signed.clone(),
            created.clone(),
            updated.clone(),
        ];
        if format == OutputFormat::Json {
            row.push(profile.to_owned());
        }
        rows.push(row);
    }
    let mut headers = vec![
        "slot",
        "name",
        "protection",
        "algorithm",
        "owner",
        "owner_signed",
        "created",
        "updated",
    ];
    if format == OutputFormat::Json {
        headers.push("owner_profile");
    }
    print_records(&headers, rows, format)?;
    Ok(())
}

fn revoke_access(options: &ArgMatches, args: &[String], access: &Access) -> CliResult<()> {
    let lockbox_path = require_arg(args, 0, "lockbox")?;
    let targets = args.get(1..).unwrap_or_default();
    if targets.is_empty() {
        return Err(cli_error("missing slot id or local access name"));
    }
    let mut lb = open_existing(lockbox_path, access)?;
    let mut revoked_slot_ids = BTreeSet::new();
    for target in targets {
        revoked_slot_ids.insert(resolve_access_revoke_target(&lb, target)?);
    }
    let retained = retained_access_after_revoke(&lb, &revoked_slot_ids, options)?;
    let old_labels = access_slot_labels_by_slot(lb.lockbox_id());
    let new_labels = lb.replace_content_key_with_access(&retained.contacts, &retained.passwords)?;
    mirror_key_directory(&lb, lockbox_path)?;
    // The rekeyed archive is still exclusively open. Evict by its known ID
    // rather than reopening the path and leaving the obsolete cached key behind.
    let _ = local_vault().store().forget_content_key(lb.lockbox_id());
    let vault = default_vault()?;
    for slot_id in old_labels.keys() {
        vault.forget_access_slot_label(lb.lockbox_id(), *slot_id)?;
    }
    for (name, slot_id) in new_labels {
        vault.remember_access_slot_label(lb.lockbox_id(), slot_id, name)?;
    }
    println!(
        "Revoked {} access {}.",
        revoked_slot_ids.len(),
        if revoked_slot_ids.len() == 1 {
            "entry"
        } else {
            "entries"
        }
    );
    report_access(lb.list_key_slots().into_iter().map(|slot| slot.protection));
    println!("Earlier copies retain their previous access.");
    Ok(())
}

struct RefreshAccessRequest {
    scope: RefreshScope,
    dry_run: bool,
    yes: bool,
}

enum RefreshScope {
    All {
        profile: Option<String>,
    },
    One {
        lockbox_path: String,
        profile: String,
    },
}

fn refresh_access_request(request: RefreshAccessRequest, access: &Access) -> CliResult<()> {
    match request.scope {
        RefreshScope::All { profile } => {
            let vault = default_vault()?;
            let profiles = match profile.as_deref() {
                Some(profile) => vec![profile.to_string()],
                None => vault.list_private_keys()?,
            };
            if profiles.is_empty() {
                return Err(cli_error("no vault profiles found to refresh"));
            }
            let known = vault.list_known_lockboxes()?;
            let mut missing = Vec::new();
            let mut inaccessible = Vec::new();
            let mut targets = Vec::new();
            for lockbox in &known {
                match fs::metadata(&lockbox.path) {
                    Ok(metadata) if metadata.is_dir() => {
                        inaccessible.push((
                            lockbox.path.clone(),
                            "lockbox path is a directory".to_string(),
                        ));
                        continue;
                    }
                    Ok(_) => {}
                    Err(err) if err.kind() == io::ErrorKind::NotFound => {
                        missing.push(lockbox.path.clone());
                        continue;
                    }
                    Err(err) => {
                        inaccessible.push((lockbox.path.clone(), err.to_string()));
                        continue;
                    }
                }
                match refresh_targets_for_lockbox(&lockbox.path, &profiles, access) {
                    Ok(found) => targets.extend(found),
                    Err(err) => inaccessible.push((lockbox.path.clone(), err.to_string())),
                }
            }
            print_refresh_plan(
                profile.as_deref(),
                Some(known.len()),
                &targets,
                &missing,
                &inaccessible,
                request.dry_run,
                request.yes,
            );
            apply_refresh_plan(&targets, access, request.dry_run, request.yes)
        }
        RefreshScope::One {
            lockbox_path,
            profile,
        } => {
            let profiles = vec![profile.clone()];
            let targets = refresh_targets_for_lockbox(&lockbox_path, &profiles, access)?;
            print_refresh_plan(
                Some(&profile),
                None,
                &targets,
                &[],
                &[],
                request.dry_run,
                request.yes,
            );
            apply_refresh_plan(&targets, access, request.dry_run, request.yes)
        }
    }
}

#[derive(Debug, Clone)]
struct RefreshTarget {
    lockbox_path: String,
    profile: String,
    slot_count: usize,
}

fn refresh_targets_for_lockbox(
    lockbox_path: &str,
    profiles: &[String],
    access: &Access,
) -> CliResult<Vec<RefreshTarget>> {
    let lb = open_existing(lockbox_path, access)?;
    let mut targets = Vec::new();
    for profile in profiles {
        let slot_count = matching_contact_slot_ids(&lb, profile).len();
        if slot_count > 0 {
            targets.push(RefreshTarget {
                lockbox_path: lockbox_path.to_string(),
                profile: profile.clone(),
                slot_count,
            });
        }
    }
    Ok(targets)
}

fn matching_contact_slot_ids(lockbox: &Lockbox, profile: &str) -> Vec<u64> {
    let labels = access_slot_labels_by_slot(lockbox.lockbox_id());
    lockbox
        .list_key_slots()
        .into_iter()
        .filter(|slot| {
            slot.protection == LockboxKeySlotProtection::Contact
                && labels.get(&slot.id).is_some_and(|name| {
                    !name.starts_with("contact:") && access_entry_name(name) == profile
                })
        })
        .map(|slot| slot.id)
        .collect()
}

fn access_slot_labels_by_slot(lockbox_id: revault_lockbox_api::LockboxId) -> BTreeMap<u64, String> {
    slot_labels(default_vault().ok().as_ref(), lockbox_id)
}

fn slot_labels(
    vault: Option<&VaultDirectory>,
    lockbox_id: revault_lockbox_api::LockboxId,
) -> BTreeMap<u64, String> {
    vault
        .and_then(|vault| vault.list_access_slot_labels(lockbox_id).ok())
        .map(|labels| {
            labels
                .into_iter()
                .map(|label| (label.slot_id, label.name))
                .collect()
        })
        .unwrap_or_default()
}

fn resolve_access_revoke_target(lockbox: &Lockbox, target: &str) -> CliResult<u64> {
    if let Ok(slot_id) = target.parse::<u64>() {
        if !lockbox
            .list_key_slots()
            .iter()
            .any(|slot| slot.id == slot_id)
        {
            return Err(cli_error(format!("access slot {slot_id} does not exist")));
        }
        return Ok(slot_id);
    }
    let vault = default_vault()?;
    let mut labels = vault.find_access_slot_labels(lockbox.lockbox_id(), target)?;
    if labels.is_empty() && !target.contains(':') {
        labels.extend(
            vault.find_access_slot_labels(lockbox.lockbox_id(), &format!("profile:{target}"))?,
        );
        labels.extend(
            vault.find_access_slot_labels(lockbox.lockbox_id(), &format!("contact:{target}"))?,
        );
    }
    match labels.as_slice() {
        [label] => Ok(label.slot_id),
        [] => Err(cli_error(format!(
            "no local access label named {target}; use `lockbox access list` and revoke by slot id"
        ))),
        _ => Err(cli_error(format!(
            "multiple local access labels named {target}; revoke by slot id"
        ))),
    }
}

struct RetainedAccess {
    contacts: Vec<(String, ContactPublicKey)>,
    passwords: Vec<(String, revault_vault_api::SecretString)>,
}

fn retained_access_after_revoke(
    lockbox: &Lockbox,
    revoked_slot_ids: &BTreeSet<u64>,
    options: &ArgMatches,
) -> CliResult<RetainedAccess> {
    let slots = lockbox.list_key_slots();
    if revoked_slot_ids.len() >= slots.len() {
        return Err(cli_error(
            "cannot revoke the last access entry; grant another profile or contact first",
        ));
    }
    let labels = access_slot_labels_by_slot(lockbox.lockbox_id());
    let mut retained = Vec::new();
    let mut passwords = Vec::new();
    let vault = default_vault()?;
    for slot in slots {
        if revoked_slot_ids.contains(&slot.id) {
            continue;
        }
        if slot.protection != LockboxKeySlotProtection::Contact {
            if let Some(name) = labels.get(&slot.id) {
                if let Some(password) =
                    resolve_profile_password(name, &vault, Some((options, "access revoke")))?
                {
                    if !lockbox.password_opens_slot(slot.id, &password)? {
                        return Err(cli_error(format!("stored password no longer opens retained slot {}; restore its original profile password before revoking", slot.id)));
                    }
                    passwords.push((name.clone(), password));
                    continue;
                }
            }
            return Err(cli_error(format!(
                "cannot true-revoke while retaining non-contact access slot {}; rekey requires a vault-resolvable contact or profile",
                slot.id
            )));
        }
        let Some(name) = labels.get(&slot.id) else {
            // Older CLI creates did not label the initial owner slot. Verify
            // possession of its private key before reconstructing that access.
            if let Some(contact) = resolve_unlabelled_profile_slot(lockbox, slot.id, &vault)? {
                retained.push(contact);
                continue;
            }
            return Err(cli_error(format!(
                "cannot true-revoke because retained access slot {} has no local vault label; use `lockbox access list` and restore the contact label before revoking",
                slot.id
            )));
        };
        // Reuse the retained-access vault instead of reopening its locked archive.
        let contact = load_contact_from_vault(name, &vault)?;
        retained.push((name.clone(), contact.public_key));
    }
    if retained.is_empty() && passwords.is_empty() {
        return Err(cli_error(
            "cannot true-revoke without at least one retained contact or profile",
        ));
    }
    Ok(RetainedAccess {
        contacts: retained,
        passwords,
    })
}

fn resolve_unlabelled_profile_slot(
    lockbox: &Lockbox,
    slot: u64,
    vault: &VaultDirectory,
) -> CliResult<Option<(String, ContactPublicKey)>> {
    for name in vault.list_private_keys()? {
        for generation in vault.list_profile_generations(&name)?.generations {
            let key = vault.load_private_key_generation(&name, generation.index)?;
            if lockbox.contact_opens_slot(slot, &key)? {
                return Ok(Some((format!("profile:{name}"), key.public_key())));
            }
        }
    }
    Ok(None)
}

fn access_entry_name(label: &str) -> String {
    label
        .strip_prefix("profile:")
        .or_else(|| label.strip_prefix("contact:"))
        .unwrap_or(label)
        .to_string()
}

fn print_refresh_plan(
    profile: Option<&str>,
    known_count: Option<usize>,
    targets: &[RefreshTarget],
    missing: &[String],
    inaccessible: &[(String, String)],
    dry_run: bool,
    yes: bool,
) {
    println!("Refresh plan:");
    match profile {
        Some(profile) => println!("  profile: {profile}"),
        None => println!("  profile: all"),
    }
    if let Some(known_count) = known_count {
        println!("  known lockboxes: {known_count}");
    }
    println!("  matching lockbox/profile pairs: {}", targets.len());
    println!(
        "  matching access entries: {}",
        targets
            .iter()
            .map(|target| target.slot_count)
            .sum::<usize>()
    );
    println!("  dry run: {}", if dry_run { "yes" } else { "no" });
    println!("  apply without prompt: {}", if yes { "yes" } else { "no" });
    println!("  missing: {}", missing.len());
    println!("  inaccessible: {}", inaccessible.len());
    if !targets.is_empty() {
        println!();
        println!("Refresh targets:");
        for target in targets {
            println!(
                "  {} {} ({} access entries)",
                target.lockbox_path, target.profile, target.slot_count
            );
        }
    }
    if !missing.is_empty() {
        println!();
        println!("Missing known lockboxes:");
        for path in missing {
            println!("  {path}");
        }
    }
    if !inaccessible.is_empty() {
        println!();
        println!("Inaccessible known lockboxes:");
        for (path, reason) in inaccessible {
            println!("  {path}: {reason}");
        }
    }
}

fn apply_refresh_plan(
    targets: &[RefreshTarget],
    access: &Access,
    dry_run: bool,
    yes: bool,
) -> CliResult<()> {
    if dry_run {
        println!();
        println!("No access entries were changed.");
        return Ok(());
    }
    if targets.is_empty() {
        println!();
        println!("No matching access entries found.");
        return Ok(());
    }
    if !yes && !confirm_access_refresh(targets.len())? {
        println!();
        println!("No access entries were changed.");
        return Ok(());
    }
    let public_keys = load_refresh_public_keys(targets)?;
    let mut updated = 0usize;
    for target in targets {
        let public_key = public_keys.get(&target.profile).ok_or_else(|| {
            cli_error(format!(
                "vault profile {} was not loaded for refresh",
                target.profile
            ))
        })?;
        if refresh_lockbox_profile(&target.lockbox_path, &target.profile, public_key, access)? {
            updated += 1;
        }
    }
    println!();
    println!("Refreshed access for {updated} lockbox/profile pairs.");
    Ok(())
}

fn load_refresh_public_keys(
    targets: &[RefreshTarget],
) -> CliResult<BTreeMap<String, ContactPublicKey>> {
    let vault = default_vault()?;
    let mut public_keys = BTreeMap::new();
    for target in targets {
        if public_keys.contains_key(&target.profile) {
            continue;
        }
        public_keys.insert(
            target.profile.clone(),
            vault.load_private_key(&target.profile)?.public_key(),
        );
    }
    Ok(public_keys)
}

fn refresh_lockbox_profile(
    lockbox_path: &str,
    profile: &str,
    public_key: &ContactPublicKey,
    access: &Access,
) -> CliResult<bool> {
    let mut lb = open_existing(lockbox_path, access)?;
    let old_slot_ids = matching_contact_slot_ids(&lb, profile);
    if old_slot_ids.is_empty() {
        return Ok(false);
    }
    let new_slot_id = lb.add_contact_named(profile.to_string(), public_key)?;
    default_vault()?.remember_access_slot_label(lb.lockbox_id(), new_slot_id, profile)?;
    for slot_id in old_slot_ids {
        if slot_id != new_slot_id {
            lb.delete_key(slot_id)?;
            let _ = default_vault().and_then(|vault| {
                vault.forget_access_slot_label(lb.lockbox_id(), slot_id)?;
                Ok(())
            });
        }
    }
    lb.commit()?;
    mirror_key_directory(&lb, lockbox_path)?;
    Ok(true)
}

fn confirm_access_refresh(target_count: usize) -> CliResult<bool> {
    eprintln!("Refresh access for {target_count} lockbox/profile pairs?");
    eprint!("Type 'yes' to apply: ");
    io::stderr().flush()?;
    let mut answer = String::new();
    io::stdin().read_line(&mut answer)?;
    Ok(answer.trim() == "yes")
}

fn write_private_key(path: &str, bytes: &SecretVec) -> CliResult<()> {
    let mut file = create_private_key_file(path)?;
    bytes.with_bytes(|bytes| file.write_all(bytes))??;
    Ok(())
}

pub(super) fn create_path(path: &str) -> CliResult<PathBuf> {
    let mut path = PathBuf::from(path);
    if path.extension().is_none() && !super::command_lockbox_is_reference() {
        path.set_extension("lbox");
    }
    Ok(path)
}

fn ensure_new_lockbox_path(path: &Path) -> CliResult<()> {
    match fs::symlink_metadata(path) {
        Ok(_) => {
            return Err(super::aliases::existing_creation_target(
                &path.to_string_lossy(),
            ))
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
    }
    Ok(())
}

struct OpenOptions {
    lockbox_path: String,
    password_slot_budget: u32,
    ttl_seconds: Option<u64>,
    password_source: PasswordSource,
}

enum PasswordSource {
    Prompt,
    Variables(String),
    File(String),
    Stdin,
}

impl OpenOptions {
    fn from_matches(matches: &ArgMatches) -> CliResult<Self> {
        let mut ttl_seconds = matches
            .get_one::<String>("duration")
            .map(|value| parse_duration(value))
            .transpose()?;
        let mut password_source = PasswordSource::Prompt;
        if let Some(value) = matches.get_one::<String>("password-env") {
            ensure_prompt_password_source(&password_source)?;
            password_source = PasswordSource::Variables(value.clone());
        }
        if let Some(value) = matches.get_one::<String>("password-file") {
            ensure_prompt_password_source(&password_source)?;
            password_source = PasswordSource::File(value.clone());
        }
        if matches.get_flag("password-stdin") {
            ensure_prompt_password_source(&password_source)?;
            password_source = PasswordSource::Stdin;
        }
        let selected = optional_lockbox_value(matches, "lockbox")?;
        let lockbox_path = if Path::new(&selected).exists() || super::command_lockbox_is_reference()
        {
            selected
        } else {
            create_path(&selected)?.to_string_lossy().into_owned()
        };
        if ttl_seconds.is_none() {
            ttl_seconds = default_session_duration()?;
        }
        let password_slot_budget = matches
            .get_one::<String>("password-slot-budget")
            .map(|value| {
                value.parse::<u32>().map_err(|_| {
                    cli_error("--password-slot-budget must be an unsigned 32-bit attempt count")
                })
            })
            .transpose()?
            .unwrap_or(revault_lockbox_api::DEFAULT_PASSWORD_SLOT_BUDGET);
        Ok(Self {
            lockbox_path,
            ttl_seconds,
            password_source,
            password_slot_budget,
        })
    }

    fn read_password(&self) -> CliResult<revault_vault_api::SecretString> {
        match &self.password_source {
            PasswordSource::Prompt => read_password("Password: "),
            PasswordSource::Variables(name) => {
                let value = env::var(name)
                    .map_err(|_| Error::InvalidInput(format!("variable is not set: {name}")))?;
                revault_vault_api::SecretString::try_from_bytes(value.into_bytes())
                    .map_err(Into::into)
            }
            PasswordSource::File(path) => secret_from_bytes(
                fs::read(path)
                    .map_err(|err| Error::Io(format!("read password file {path}: {err}")))?,
            ),
            PasswordSource::Stdin => {
                let mut bytes = Vec::new();
                io::stdin().read_to_end(&mut bytes)?;
                secret_from_bytes(bytes)
            }
        }
    }
}

fn ensure_prompt_password_source(source: &PasswordSource) -> CliResult<()> {
    if matches!(source, PasswordSource::Prompt) {
        Ok(())
    } else {
        Err(
            Error::InvalidInput("choose only one password source for lockbox open".to_string())
                .into(),
        )
    }
}

fn secret_from_bytes(mut bytes: Vec<u8>) -> CliResult<revault_vault_api::SecretString> {
    while matches!(bytes.last(), Some(b'\n' | b'\r')) {
        bytes.pop();
    }
    revault_vault_api::SecretString::try_from_bytes(bytes).map_err(Into::into)
}

fn default_session_duration() -> CliResult<Option<u64>> {
    if let Ok(value) = env::var("LOCKBOX_OPEN_DURATION") {
        return Ok(Some(parse_duration(&value)?));
    }
    let Some(path) = session_config_path() else {
        return Ok(None);
    };
    let Ok(text) = fs::read_to_string(&path) else {
        return Ok(None);
    };
    for line in text.lines() {
        let line = line.split('#').next().unwrap_or("").trim();
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        if matches!(key.trim(), "open_duration" | "session_duration") {
            let value = value.trim().trim_matches('"').trim_matches('\'');
            return Ok(Some(parse_duration(value)?));
        }
    }
    Ok(None)
}

fn session_config_path() -> Option<PathBuf> {
    if let Ok(path) = env::var("LOCKBOX_CONFIG") {
        return Some(PathBuf::from(path));
    }
    #[cfg(target_os = "macos")]
    {
        return env::var_os("HOME")
            .map(PathBuf::from)
            .map(|home| home.join("Library/Application Support/reVault/config.yaml"));
    }
    #[cfg(target_os = "windows")]
    {
        return env::var_os("APPDATA")
            .map(PathBuf::from)
            .map(|path| path.join("reVault").join("config.yaml"));
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        if let Some(path) = env::var_os("XDG_CONFIG_HOME") {
            return Some(PathBuf::from(path).join("lockbox").join("config.yaml"));
        }
        return env::var_os("HOME")
            .map(PathBuf::from)
            .map(|home| home.join(".config/lockbox/config.yaml"));
    }
    #[allow(unreachable_code)]
    None
}

fn parse_duration(value: &str) -> CliResult<u64> {
    let value = value.trim();
    if value.is_empty() {
        return Err(Error::InvalidInput("duration cannot be empty".to_string()).into());
    }
    let split_at = value
        .find(|ch: char| !ch.is_ascii_digit())
        .unwrap_or(value.len());
    let (number, unit) = value.split_at(split_at);
    let amount = number
        .parse::<u64>()
        .map_err(|_| Error::InvalidInput(format!("invalid duration: {value}")))?;
    if amount == 0 {
        return Err(Error::InvalidInput("duration must be greater than zero".to_string()).into());
    }
    let multiplier = match unit {
        "" | "s" | "sec" | "secs" => 1,
        "m" | "min" | "mins" => 60,
        "h" | "hr" | "hrs" => 60 * 60,
        "d" | "day" | "days" => 24 * 60 * 60,
        _ => return Err(Error::InvalidInput(format!("invalid duration unit: {unit}")).into()),
    };
    amount
        .checked_mul(multiplier)
        .ok_or_else(|| Error::InvalidInput(format!("duration is too large: {value}")).into())
}

fn format_system_time_utc(time: SystemTime) -> String {
    let Ok(duration) = time.duration_since(UNIX_EPOCH) else {
        return "-".to_string();
    };
    let seconds = duration.as_secs() as i64;
    let days = seconds.div_euclid(86_400);
    let seconds_of_day = seconds.rem_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    let hour = seconds_of_day / 3_600;
    let minute = (seconds_of_day % 3_600) / 60;
    format!("{year:04}/{month:02}/{day:02} {hour:02}:{minute:02} UTC")
}

fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 }.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096).div_euclid(365);
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2).div_euclid(153);
    let day = doy - (153 * mp + 2).div_euclid(5) + 1;
    let month = mp + if mp < 10 { 3 } else { -9 };
    let year = y + if month <= 2 { 1 } else { 0 };
    (year, month, day)
}

#[cfg(unix)]
fn create_private_key_file(path: &str) -> CliResult<fs::File> {
    use std::os::unix::fs::OpenOptionsExt;

    let file = fs::OpenOptions::new()
        .create(true)
        .truncate(true)
        .write(true)
        .mode(0o600)
        .open(path)?;
    set_private_key_permissions(path)?;
    Ok(file)
}

#[cfg(not(unix))]
fn create_private_key_file(path: &str) -> CliResult<fs::File> {
    fs::File::create(path).map_err(Into::into)
}

#[cfg(unix)]
fn set_private_key_permissions(path: &str) -> CliResult<()> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
    Ok(())
}

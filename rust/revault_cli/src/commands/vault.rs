use super::context::{
    cli_error, default_vault, open_default_vault_with_password, open_existing,
    read_new_vault_password, read_replacement_vault_password, read_vault_password,
    remember_default_vault_password_with_warning, require_arg, Access, CliResult,
};
use super::form::{default_form_alias, parse_field_spec, print_form_definition_saved};
use super::output::{human_size, output_format_from_matches, print_records, OutputFormat};
use super::session::{default_matches, replace_default_after_move};
use clap::ArgMatches;
use revault_lockbox_api::vault_integration::VaultOpen;
use revault_lockbox_api::{
    ContactKeyPair, ContactPublicKey, Error, FileLockScope, Lockbox, OwnerSigningKeyPair,
    OwnerSigningPublicKey, ScopedFileLock, SecretVec,
};
use revault_publish_protocol::protocol::Status;
use revault_publish_protocol::{
    contact_fingerprint, normalize_contact_email, ClientError, ContactPublish, PublishClientPool,
    StickyPublishServer,
};
use revault_vault_api::{
    backup_default_vault, decode_fingerprint_crockford_96, decode_fingerprint_hex,
    default_vault_dir, default_vault_path, encode_hex, export_private_key, export_public_key,
    forget_platform_vault_password, format_fingerprint_crockford_96 as format_fingerprint_code,
    format_fingerprint_crockford_96_reading as format_fingerprint_reading,
    format_fingerprint_hex_pairs as format_hex_pairs, import_private_key, import_public_key,
    local_vault, public_key_fingerprint, restore_default_vault, set_auto_open_scope, AutoOpenScope,
    KeyFormat, ProfileGenerationStatus, VaultDirectory,
};
use sha2::{Digest, Sha256};
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

const PUBLISH_RECEIVE_VERIFICATION_ADVICE: &str = concat!(
    "public key received; verify it by asking the publisher for the fingerprint code. ",
    "You must initiate the communication over a channel you already trust. ",
    "If the publisher sends you the fingerprint before you ask, do not accept it."
);
const PUBLISH_FINGERPRINT_SECURITY_NOTE: &str = concat!(
    "use the 96-bit Crockford fingerprint code; short PINs are only ",
    "accidental-error checks and are too small to authenticate a public key ",
    "against substitution"
);
const FINGERPRINT_CHANNEL_PROMPT: &str = concat!(
    "How did you receive the fingerprint?\n",
    "  1) email\n",
    "  2) phone call from the key owner\n",
    "  3) phone call to the key owner\n",
    "  4) text/SMS message from the key owner\n",
    "  5) text/SMS message to the key owner\n",
    "  6) in person"
);

#[path = "contact_restoration.rs"]
mod restoration;

pub(crate) fn run_matches(matches: &ArgMatches, access: &Access) -> CliResult<()> {
    let (command, sub) = matches
        .subcommand()
        .ok_or_else(|| Error::InvalidInput("missing vault command".to_string()))?;
    match command {
        "create" if sub.get_flag("machine") => {
            let vault = super::machine::create(sub.get_flag("system"))?;
            ensure_default_private_key(&vault)?;
            vault.seed_default_form_definitions()?;
            set_auto_open_scope(AutoOpenScope::Lockboxes)?;
            println!(
                "Machine Vault created. Path: {}",
                default_vault_path()?.display()
            );
            Ok(())
        }
        "create" if super::machine::configured()? => Err(cli_error(
            "cannot overwrite a machine Vault. Provision a fresh service directory",
        )),
        "verify" if super::machine::configured()? => {
            drop(default_vault()?);
            println!("Machine Vault: {}", default_vault_path()?.display());
            Ok(())
        }
        "passphrase" | "restore" if super::machine::configured()? => Err(cli_error(
            "this Vault is machine-bound. Provision a replacement in a new Vault directory",
        )),
        "create" => create_vault(sub.get_flag("overwrite")),
        "verify" => {
            super::context::ensure_default_vault_initialized()?;
            let password = read_vault_password("Vault passphrase: ")?;
            open_default_vault_with_password(&password)?;
            remember_default_vault_password_with_warning(
                &password,
                "the vault opened successfully",
            );
            println!("Vault opened successfully.");
            Ok(())
        }
        "backup" => backup_options(required_value(sub, "output"), sub.get_flag("overwrite")),
        "restore" => restore_options(required_value(sub, "backup"), sub.get_flag("overwrite")),
        "passphrase" => change_passphrase(&[]),
        "forms" => vault_form_matches(sub),
        "fido2" => super::protected::devices::run(sub),
        "profiles" => vault_profile_matches(sub),
        "contacts" => vault_contact_matches(sub, access),
        "lockboxes" => vault_lockbox_matches(sub),
        _ => Err(Error::InvalidInput(format!("unknown vault command: {command}")).into()),
    }
}

fn required_value(matches: &ArgMatches, name: &str) -> String {
    matches
        .get_one::<String>(name)
        .unwrap_or_else(|| panic!("clap did not provide required argument {name}"))
        .clone()
}

fn optional_value<'a>(matches: &'a ArgMatches, name: &str) -> Option<&'a str> {
    matches.get_one::<String>(name).map(String::as_str)
}

fn string_values(matches: &ArgMatches, name: &str) -> Vec<String> {
    matches
        .get_many::<String>(name)
        .map(|values| values.cloned().collect())
        .unwrap_or_default()
}

fn vault_form_matches(matches: &ArgMatches) -> CliResult<()> {
    let (command, sub) = matches
        .subcommand()
        .ok_or_else(|| Error::InvalidInput("missing vault forms command".to_string()))?;
    match command {
        "description" => super::item_descriptions::vault_run(sub, false),
        "field-description" => super::item_descriptions::vault_run(sub, true),
        "define" => form_define_matches(sub),
        "list" | "ls" => form_definitions_with_format(output_format_from_matches(sub)?),
        _ => Err(Error::InvalidInput(format!("unknown vault forms command: {command}")).into()),
    }
}

fn vault_profile_matches(matches: &ArgMatches) -> CliResult<()> {
    let (command, sub) = matches
        .subcommand()
        .ok_or_else(|| Error::InvalidInput("missing vault profiles command".to_string()))?;
    if command == "create" {
        super::protected::validate_method(sub)?;
    }
    if command == "keys" {
        if let Some((action, options)) = sub.subcommand() {
            if super::protected::PROFILE_KEY_ACTIONS.contains(&action) {
                return profile_key_action(action, options, Some(&required_value(sub, "name")));
            }
        }
    }
    if super::protected::PROFILE_KEY_ACTIONS.contains(&command) {
        return profile_key_action(command, sub, optional_value(sub, "name"));
    }
    match command {
        "create" if super::protected::method(sub) != "vault" => {
            super::protected::manage(command, sub)
        }
        "fido2" | "keys" | "verify" | "protect" | "passphrase" => super::protected::manage(command, sub),
        "list" | "ls" => {
            let system = sub.get_flag("system");
            let root = default_vault_dir()?;
            if system {
                revault_vault_api::machine::system_directive(&root).map_err(|err| {
                    cli_error(format!("Cannot read the system machine Vault at {root:?}. Check the directory and service account permissions. {err}"))
                })?;
            }
            let format = output_format_from_matches(sub)?;
            if format == OutputFormat::Table {
                eprintln!("Vault directory: {root:?}");
                if cfg!(target_os = "linux") && !system && !super::machine::configured()? {
                    eprintln!("To list the system machine Vault instead, run `sudo lbx vault profiles ls --system`.");
                }
            }
            list_profiles_with_format(format)
        }
        "create" if super::protected::password_type(sub) => {
            let name = optional_value(sub, "name")
                .ok_or_else(|| cli_error("password profiles require an explicit name"))?;
            default_vault()?.create_password_profile(name)?;
            println!("Created password profile: {name}");
            Ok(())
        }
        "create" => keygen_options(optional_value(sub, "name"), sub.get_flag("overwrite")),
        "password" => {
            let name = required_value(sub, "name");
            let vault = super::context::profile_vault()?;
            let password = if vault.protected_profile_exists(&name)? {
                if vault.protected_unlock_info(&name)?.contact.is_some() {
                    return Err(cli_error("This Profile contains a key pair, not a generated password."));
                }
                super::protected::unlock(&vault, &name, sub, "Reveal Profile password", false)?
                    .password()?.ok_or_else(|| cli_error("Missing Profile password."))?
            } else {
                if sub.get_flag("profile-stdin") || sub.contains_id("fido-key") {
                    return Err(cli_error("This password Profile has no independent protection."));
                }
                vault.load_profile_password(&name)?
            };
            password.with_bytes(|bytes| -> CliResult<()> {
                if let Some(path) = optional_value(sub, "output") {
                    super::variables::write_output_file(path, bytes, sub.get_flag("overwrite"))?;
                } else {
                    io::stdout().lock().write_all(bytes)?;
                    println!();
                }
                Ok(())
            })?
        }
        "rename" => {
            let old = required_value(sub, "old");
            let new = required_value(sub, "new");
            let vault=default_vault()?;
            if vault.protected_profile_exists(&old)? {
                let profile=super::protected::unlock(&vault,&old,sub,&format!("Rename Profile to {new}"),false)?;
                vault.rename_unlocked_profile(profile,&new)?;
            } else {vault.rename_profile(&old,&new)?;}
            println!("Profile renamed: {old} -> {new}");
            Ok(())
        }
        "email" => profile_email_values(&string_values(sub, "args")),
        "backup" if super::machine::configured()?=>Err(cli_error("private Profile backups would bypass machine protection. Export the public key instead")),
        "backup" => profile_backup_options(ProfileBackupArgs::from_matches(sub)),
        "restore" => profile_restore_options(ProfileRestoreArgs::from_matches(sub)),
        "remove" | "rm" | "delete" => {
            remove_key_options(sub)
        }
        _ => Err(Error::InvalidInput(format!("unknown vault profiles command: {command}")).into()),
    }
}

fn vault_contact_matches(matches: &ArgMatches, access: &Access) -> CliResult<()> {
    let (command, sub) = matches.subcommand().ok_or_else(|| {
        Error::InvalidInput(
            "missing vault contacts command; use `lockbox vault contacts list`, `lockbox vault contacts import <name> <public-key>`, `lockbox vault contacts receive <publish-code>`, or `lockbox vault contacts remove <name>`"
                .to_string(),
        )
    })?;
    match command {
        "list" | "ls" => list_contacts_with_format(output_format_from_matches(sub)?),
        "pending" | "restore" | "dismiss" => restoration::run(command, sub, access),
        "exchange" | "accept" | "exchanges" | "verify" | "verify-author" | "cancel-exchange"
        | "forget-exchange" => super::exchange::run(command, sub),
        "import" => contact_import_options(ContactImportOptions::from_matches(sub)),
        "receive" => receive_publish_options(PublishCliOptions::from_receive_matches(sub)?),
        "remove" | "rm" | "delete" => remove_contact_name(&required_value(sub, "name")),
        _ => Err(Error::InvalidInput(format!("unknown vault contacts command: {command}")).into()),
    }
}

fn vault_lockbox_matches(matches: &ArgMatches) -> CliResult<()> {
    let (command, sub) = matches.subcommand().ok_or_else(|| {
        Error::InvalidInput(
            "missing vault lockboxes command; use `lockbox vault lockboxes list`, `lockbox vault lockboxes remember <lockbox>`, `lockbox vault lockboxes move <source> <destination>`, or `lockbox vault lockboxes forget <lockbox>`"
                .to_string(),
        )
    })?;
    match command {
        "list" | "ls" => list_known_lockboxes_with_format(
            output_format_from_matches(sub)?,
            sub.get_flag("with-description"),
            sub.get_flag("verbose"),
        ),
        "remember" => remember_known_lockbox_path(&lockbox_operand(
            sub,
            "lockbox",
            super::aliases::TargetPolicy::Existing,
        )?),
        "move" | "mv" | "rename" => move_known_lockbox(
            &lockbox_operand(sub, "source", super::aliases::TargetPolicy::Existing)?,
            &required_value(sub, "destination"),
        ),
        "forget" => {
            let target = match optional_value(sub, "lockbox") {
                Some(target) => target.to_owned(),
                None => {
                    let path = super::selected_lockbox(super::aliases::TargetPolicy::Remembered)?;
                    default_vault()?.forget_known_lockbox(&path)?;
                    println!("Forgot known lockbox: {path}");
                    return Ok(());
                }
            };
            forget_known_lockbox_path(&target)
        }
        "aliases" => lockbox_alias_matches(sub),
        _ => Err(Error::InvalidInput(format!("unknown vault lockboxes command: {command}")).into()),
    }
}

fn lockbox_operand(
    matches: &ArgMatches,
    name: &str,
    policy: super::aliases::TargetPolicy,
) -> CliResult<String> {
    match matches.get_one::<String>(name) {
        Some(value) => Ok(super::aliases::resolve_with_policy(value, policy)?.0),
        None => super::selected_lockbox(policy),
    }
}

fn lockbox_alias_matches(matches: &ArgMatches) -> CliResult<()> {
    let (command, sub) = matches
        .subcommand()
        .ok_or_else(|| cli_error("missing alias command"))?;
    match command {
        "set" => {
            let name = required_value(sub, "name");
            let name = revault_vault_api::normalize_lockbox_alias_name(&name)?;
            let path = lockbox_operand(sub, "lockbox", super::aliases::TargetPolicy::Existing)?;
            let inspection = Lockbox::inspect_file(&path)?;
            let vault = default_vault()?;
            vault.remember_known_lockbox(inspection.lockbox_id, &path)?;
            vault.set_lockbox_alias(&name, inspection.lockbox_id)?;
            println!("a@{name}\t{path}");
            Ok(())
        }
        "list" => {
            let vault = default_vault()?;
            let aliases = vault.list_lockbox_aliases()?;
            let mut locations = std::collections::HashMap::<_, Vec<String>>::new();
            for known in vault.list_known_lockboxes()? {
                locations
                    .entry(known.lockbox_id)
                    .or_default()
                    .push(known.path);
            }
            let rows = aliases
                .into_iter()
                .map(|alias| {
                    let (path, state) = match locations.get(&alias.lockbox_id) {
                        None => (String::new(), "unlocated"),
                        Some(paths) if paths.len() != 1 => (String::new(), "ambiguous"),
                        Some(paths) => match Lockbox::inspect_file(&paths[0]) {
                            Ok(inspection) if inspection.lockbox_id == alias.lockbox_id => {
                                (paths[0].clone(), "present")
                            }
                            Ok(_) => (paths[0].clone(), "identity_mismatch"),
                            Err(_) => match fs::metadata(&paths[0]) {
                                Err(error) if error.kind() == io::ErrorKind::NotFound => {
                                    (paths[0].clone(), "missing")
                                }
                                _ => (paths[0].clone(), "unavailable"),
                            },
                        },
                    };
                    vec![
                        alias.name,
                        alias.lockbox_id.to_string(),
                        path,
                        state.to_string(),
                    ]
                })
                .collect();
            print_records(
                &["alias", "lockbox_id", "path", "state"],
                rows,
                output_format_from_matches(sub)?,
            )
        }
        "remove" => {
            let name =
                revault_vault_api::normalize_lockbox_alias_prefix(&required_value(sub, "name"));
            default_vault()?.remove_lockbox_alias(&name)?;
            println!("Alias removed: {name}");
            Ok(())
        }
        _ => Err(cli_error("unknown lockbox alias command")),
    }
}

fn profile_key_action(action: &str, options: &ArgMatches, name: Option<&str>) -> CliResult<()> {
    let profile = name.unwrap_or(VaultDirectory::DEFAULT_KEY_NAME);
    let args = name.into_iter().map(str::to_owned).collect::<Vec<_>>();
    match action {
        "fingerprint" => profile_fingerprint(&args),
        "rotate" => rotate_key(&args),
        "history" => profile_history_with_format(profile, output_format_from_matches(options)?),
        "publish" => {
            publish_profile_options(PublishCliOptions::from_publish_matches(options, args)?)
        }
        "export" => {
            if options.get_flag("system") {
                revault_vault_api::machine::system_directive(&default_vault_dir()?)?;
            }
            export_public_options(
                ProfileExportArgs {
                    name: profile.to_owned(),
                    output_path: required_value(options, "output"),
                },
                KeyFormat::parse(optional_value(options, "format").unwrap_or("lockbox"))?,
            )
        }
        _ => Err(cli_error("Unknown Profile key command.")),
    }
}

fn fingerprint_input_matches(input: &str, computed_fingerprint: &[u8]) -> CliResult<bool> {
    match decode_fingerprint_crockford_96(input) {
        Ok(code) => Ok(computed_fingerprint.starts_with(&code)),
        Err(code_err) => match decode_fingerprint_hex(input) {
            Ok(fingerprint) => Ok(fingerprint == computed_fingerprint),
            Err(_) => Err(Error::InvalidInput(format!(
                "{code_err}; expected a 20-character 96-bit Crockford fingerprint code or the full hex fingerprint"
            ))
            .into()),
        },
    }
}

fn print_file_sha256(bytes: &[u8]) {
    println!("file_sha256={}", encode_hex(&Sha256::digest(bytes)));
}

fn print_fingerprint_lines(prefix: &str, fingerprint: &[u8]) {
    let code = format_fingerprint_code(fingerprint);
    println!("{prefix}={code}");
    println!("{prefix}_reading={}", format_fingerprint_reading(&code));
    println!("{prefix}_hex={}", format_hex_pairs(fingerprint));
}

fn change_passphrase(args: &[String]) -> CliResult<()> {
    if !args.is_empty() {
        return Err(
            Error::InvalidInput("Vault passphrase does not accept arguments".to_string()).into(),
        );
    }
    let path = default_vault_path()?;
    if !path.exists() {
        return Err(Error::VaultUnavailable(
            "local vault is not initialized; run `lockbox vault create` first".to_string(),
        )
        .into());
    }

    let old_password = read_vault_password("Current Vault passphrase: ")?;
    open_default_vault_with_password(&old_password)?;

    let backup_path = passphrase_change_backup_path()?;
    backup_default_vault(&backup_path, false)?;
    let new_password = read_replacement_vault_password()?;
    VaultDirectory::change_default_password(&old_password, &new_password)?;
    remember_default_vault_password_with_warning(
        &new_password,
        "the Vault passphrase changed successfully",
    );

    println!("Vault passphrase changed successfully.");
    println!("Backup:");
    println!("  {}", backup_path.display());
    Ok(())
}

fn form_define_matches(matches: &ArgMatches) -> CliResult<()> {
    let alias = optional_value(matches, "alias").map(str::to_string);
    let name = optional_value(matches, "name")
        .map(str::to_string)
        .or_else(|| alias.clone())
        .ok_or_else(|| {
            Error::InvalidInput("vault forms define requires an alias or --name".to_string())
        })?;
    let alias = alias.unwrap_or_else(|| default_form_alias(&name));
    let description = optional_value(matches, "description")
        .unwrap_or_default()
        .to_string();
    let type_id = optional_value(matches, "definition-id")
        .map(revault_lockbox_api::FormTypeId::new)
        .transpose()?;
    let fields = string_values(matches, "field")
        .iter()
        .map(|field| parse_field_spec(field))
        .collect::<CliResult<Vec<_>>>()?;
    form_define_options(alias, name, description, type_id, fields)
}

fn form_define_options(
    alias: String,
    name: String,
    description: String,
    type_id: Option<revault_lockbox_api::FormTypeId>,
    fields: Vec<revault_lockbox_api::FormFieldDefinition>,
) -> CliResult<()> {
    let vault = default_vault()?;
    // CLI field specifications omit guidance; preserve it for retained IDs.
    let mut fields = fields;
    let reference = type_id
        .as_ref()
        .map(ToString::to_string)
        .unwrap_or_else(|| alias.clone());
    match vault.resolve_form_definition(&reference) {
        Ok(previous) => {
            for field in &mut fields {
                field.description = previous
                    .fields
                    .iter()
                    .find(|old| old.id == field.id)
                    .and_then(|old| old.description.clone());
            }
        }
        Err(Error::NotFound(_)) => {}
        Err(error) => return Err(error.into()),
    }
    let definition = if let Some(type_id) = type_id {
        vault.define_form_with_type_id_and_description(
            type_id,
            &alias,
            &name,
            &description,
            fields,
        )?
    } else {
        vault.define_form_with_description(&alias, &name, &description, fields)?
    };
    print_form_definition_saved(&definition);
    Ok(())
}

fn form_definitions_with_format(format: OutputFormat) -> CliResult<()> {
    let rows = default_vault()?
        .list_form_definitions()?
        .into_iter()
        .map(|definition| {
            vec![
                definition.alias,
                definition.type_id.to_string(),
                definition.revision.to_string(),
                definition.name,
                super::item_descriptions::description_cell(&definition.description, format),
                definition.fields.len().to_string(),
            ]
        })
        .collect::<Vec<_>>();
    print_records(
        &[
            "alias",
            "definition_id",
            "revision",
            "name",
            "description",
            "fields",
        ],
        rows,
        format,
    )?;
    Ok(())
}

pub(super) fn create_vault(overwrite: bool) -> CliResult<()> {
    let path = default_vault_path()?;
    if path.try_exists()? {
        if !overwrite {
            return Err(cli_error(format!(
                "Local vault already exists at {}. Use `lockbox vault verify` to check access.",
                path.display()
            )));
        }
        println!("Local vault already exists.");
        println!("Path: {}", path.display());
        println!(
            "WARNING: replacing it will remove profiles, contacts and \
key-directory backups stored in this vault."
        );
        let password = read_new_vault_password()?;
        let vault = VaultDirectory::replace_default(&password)?;
        let generated = ensure_default_private_key(&vault)?;
        let default_forms = vault.seed_default_form_definitions()?;
        set_auto_open_scope(AutoOpenScope::Lockboxes)?;
        remember_default_vault_password_with_warning(
            &password,
            "the vault was replaced successfully",
        );
        println!("Vault replaced successfully.");
        if generated {
            println!(
                "Created default profile: {}",
                VaultDirectory::DEFAULT_KEY_NAME
            );
        }
        if default_forms > 0 {
            println!("Default forms: {default_forms}");
        }
        if generated {
            print_default_profile_backup(&vault)?;
        }
        return Ok(());
    } else {
        println!("Create the local reVault vault.");
        println!();
        println!("Stores:");
        println!("  - profiles and contacts");
        println!("  - key-directory backups for published lockboxes");
        println!();
    }
    let password = read_new_vault_password()?;
    let vault = VaultDirectory::create_file(&path, &password)?;
    let generated = ensure_default_private_key(&vault)?;
    let default_forms = vault.seed_default_form_definitions()?;
    set_auto_open_scope(AutoOpenScope::Lockboxes)?;
    remember_default_vault_password_with_warning(&password, "the vault was created successfully");
    println!("Vault created successfully.");
    println!();
    println!("Directory:");
    println!("  {}", vault.root().display());
    if generated {
        println!();
        println!("Profile: {}", VaultDirectory::DEFAULT_KEY_NAME);
    }
    if default_forms > 0 {
        println!("Default forms: {default_forms}");
    }
    if generated {
        print_default_profile_backup(&vault)?;
    }
    println!();
    println!("Passphrase reminder:");
    println!("  Store the Vault passphrase somewhere safe.");
    println!("  If it is lost, reVault cannot recover this Vault.");
    Ok(())
}

fn backup_options(output: String, overwrite: bool) -> CliResult<()> {
    let _manifest = backup_default_vault(&output, overwrite)?;
    println!("Backup completed successfully.");
    println!(
        "Vault path: {}",
        absolute_path(&default_vault_path()?)?.display()
    );
    println!(
        "Backup path: {}",
        absolute_path(&PathBuf::from(output))?.display()
    );
    Ok(())
}

fn absolute_path(path: &std::path::Path) -> CliResult<PathBuf> {
    if let Ok(path) = fs::canonicalize(path) {
        return Ok(path);
    }
    if path.is_absolute() {
        Ok(path.to_path_buf())
    } else {
        Ok(std::env::current_dir()?.join(path))
    }
}

fn passphrase_change_backup_path() -> CliResult<PathBuf> {
    Ok(default_vault_dir()?.join(format!(
        "local-vault-before-passphrase-change-{}.lockbox-backup",
        unix_ms_now()
    )))
}

fn restore_backup_path() -> CliResult<PathBuf> {
    Ok(default_vault_dir()?.join(format!(
        "local-vault-before-restore-{}.lockbox-backup",
        unix_ms_now()
    )))
}

fn profile_restore_backup_path(name: &str) -> CliResult<PathBuf> {
    let safe_name = name
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_') {
                ch
            } else {
                '_'
            }
        })
        .collect::<String>();
    Ok(default_vault_dir()?.join(format!(
        "local-vault-before-profile-restore-{safe_name}-{}.lockbox-backup",
        unix_ms_now()
    )))
}

fn restore_options(input: String, overwrite: bool) -> CliResult<()> {
    let existing_vault = default_vault_path()?;
    let backup_path = if overwrite && existing_vault.exists() {
        let backup_path = restore_backup_path()?;
        backup_default_vault(&backup_path, false)?;
        Some(backup_path)
    } else {
        None
    };
    let manifest = restore_default_vault(&input, overwrite)?;
    let _ = forget_platform_vault_password();
    if let Some(backup_path) = backup_path {
        println!("WARNING: replacing the local vault.");
        println!("Existing vault backed up before restore.");
        println!("Backup:");
        println!("  {}", backup_path.display());
    }
    println!("restored={input}");
    println!("vault_file={}", manifest.vault_file_name);
    println!("vault_size={}", manifest.vault_size);
    println!("vault_sha256={}", manifest.vault_sha256);
    println!("Vault restored successfully.");
    Ok(())
}

fn keygen_options(name: Option<&str>, overwrite: bool) -> CliResult<()> {
    let defaulted_name = name.is_none();
    let name = name.unwrap_or(VaultDirectory::DEFAULT_KEY_NAME);
    let vault = default_vault()?;
    if vault.profile_exists(name)? && !overwrite {
        return Err(Error::AlreadyExists(format!("vault profile {name}")).into());
    }

    let keypair = ContactKeyPair::generate()?;
    vault.store_private_key(name, &keypair)?;
    if defaulted_name {
        println!("Using default profile name: {name}");
    }
    println!("Created vault profile: {name}");
    println!("Export its public key with `lbx vault profiles {name} export <public-key-output>`.");
    Ok(())
}

fn contact_import_options(options: ContactImportOptions) -> CliResult<()> {
    let name = require_arg(&options.positionals, 0, "contact name")?;
    let public_path = require_arg(&options.positionals, 1, "public key path")?;
    let vault = default_vault()?;
    if vault.contact_exists(name)? && !options.overwrite {
        return Err(Error::AlreadyExists(format!("contact {name}")).into());
    }
    let bytes = fs::read(public_path)?;
    let contact = import_public_key(&bytes)?;
    print_file_sha256(&bytes);
    let expected_fingerprint = options
        .fingerprint
        .clone()
        .map(Ok)
        .unwrap_or_else(|| prompt_line("Public key fingerprint code from key owner: "))?;
    let fingerprint_channel = verify_fingerprint_channel(options.fingerprint_channel.as_deref())?;
    let computed_fingerprint = public_key_fingerprint(&contact);
    if !fingerprint_input_matches(&expected_fingerprint, &computed_fingerprint)? {
        return Err(Error::InvalidInput(format!(
            "public key fingerprint mismatch for {name}; expected {}, computed {}",
            expected_fingerprint.trim(),
            format_fingerprint_code(&computed_fingerprint)
        ))
        .into());
    }
    if options.overwrite {
        vault.replace_contact(name, &contact)?;
    } else {
        vault.store_contact(name, &contact)?;
    }
    println!("contact={name}");
    print_fingerprint_lines("public_key_fingerprint", &computed_fingerprint);
    println!("fingerprint_verified=yes");
    println!("fingerprint_channel={fingerprint_channel}");
    Ok(())
}

#[derive(Default)]
struct ContactImportOptions {
    overwrite: bool,
    fingerprint: Option<String>,
    fingerprint_channel: Option<String>,
    positionals: Vec<String>,
}

impl ContactImportOptions {
    fn from_matches(matches: &ArgMatches) -> Self {
        Self {
            overwrite: matches.get_flag("overwrite"),
            fingerprint: optional_value(matches, "fingerprint").map(str::to_string),
            fingerprint_channel: optional_value(matches, "fingerprint-channel").map(str::to_string),
            positionals: vec![
                required_value(matches, "name"),
                required_value(matches, "public-key"),
            ],
        }
    }
}

fn profile_public_keys(vault: &VaultDirectory, name: &str) -> CliResult<(Vec<u8>, Vec<u8>)> {
    if vault.protected_profile_exists(name)? {
        let info = vault.protected_profile_info(name)?;
        return Ok((info.contact.to_bytes(), info.signing));
    }
    Ok((
        vault.load_private_key(name)?.public_key().to_bytes(),
        vault.load_owner_signing_key(name)?.public_key().to_bytes(),
    ))
}

fn publish_profile_options(options: PublishCliOptions) -> CliResult<()> {
    let profile = options
        .positionals
        .first()
        .map(String::as_str)
        .unwrap_or(VaultDirectory::DEFAULT_KEY_NAME);
    let vault = default_vault()?;
    let (public_key, signing_public_key) = profile_public_keys(&vault, profile)?;
    let now = unix_ms_now();
    let ttl_seconds = options.ttl_seconds.unwrap_or(900);
    let expires_at = now.saturating_add(ttl_seconds as u64 * 1000);
    let nonce = publish_nonce(profile, &public_key, now);
    if options.email.is_some() {
        return Err(Error::InvalidInput(
            "set the profile email with `lbx vault profiles [NAME] email <email>` before publishing".to_string(),
        )
        .into());
    }
    let email = vault.profile_email(profile)?.ok_or_else(|| {
        cli_error(format!(
            "You may not publish a public key for a Profile that does not have an email address.\nThe profile `{profile}` has no email address.\nRun `lbx vault profiles {profile} email <email>`.\nThen run this command again."
        ))
    })?;
    let email = normalize_contact_email(&email)
        .map_err(|_| Error::InvalidInput("invalid profile email address".to_string()))?;
    let fingerprint = contact_fingerprint(&email, &public_key, &signing_public_key)
        .map_err(|_| Error::InvalidInput("invalid contact fingerprint fields".to_string()))?;
    let pool = publish_client_pool(&options)?;
    let result = pool
        .publish_contact(
            ttl_seconds,
            options.max_receives.unwrap_or(1),
            ContactPublish {
                profile,
                public_key: &public_key,
                signing_public_key: &signing_public_key,
                fingerprint: &fingerprint,
                publish_nonce: &nonce,
                created_at_unix_ms: now,
                expires_at_unix_ms: expires_at,
                verification_email: Some(&email),
            },
        )
        .map_err(clean_publish_error)?;
    if options.format == "text" {
        println!("Profile {profile} published for {email}.");
        println!("\nCheck your inbox and click the verification link before sharing.");
        println!(
            "Verification expires: {}",
            format_unix_ms_utc(result.expires_at_unix_ms)
        );
        println!(
            "\nShare this publish code with the recipient: {}",
            result.publish_code
        );
        println!("\nFingerprint: {}", format_fingerprint_code(&fingerprint));
        println!("Give the full fingerprint only when the recipient contacts you through a trusted channel, such as a known phone number. Do not send it alongside the publish code.");
        return Ok(());
    }
    if options.format == "json" {
        println!(
            "{}",
            serde_json::to_string_pretty(&serde_json::json!({
                "published": true,
                "profile": profile,
                "publish_code": result.publish_code,
                "email": email,
                "contact_fingerprint": format_fingerprint_code(&fingerprint),
                "contact_fingerprint_reading": format_fingerprint_reading(&format_fingerprint_code(&fingerprint)),
                "contact_fingerprint_hex": format_hex_pairs(&fingerprint),
                "fingerprint_purpose": "do not send this fingerprint; ask the receiver to call you to obtain it",
                "fingerprint_security": PUBLISH_FINGERPRINT_SECURITY_NOTE,
                "verification_advice": format!("check the inbox for {email} and click the verification link"),
                "verification_expires_at_utc": format_unix_ms_utc(result.expires_at_unix_ms),
                "verification_expires_at_unix_ms": result.expires_at_unix_ms,
            }))?
        );
        return Ok(());
    }
    println!("published=yes");
    println!("publish_code={}", result.publish_code);
    println!("email={email}");
    print_fingerprint_lines("contact_fingerprint", &fingerprint);
    println!(
        "fingerprint_purpose=do not send this fingerprint; ask the receiver to call you to obtain it"
    );
    println!("fingerprint_security={PUBLISH_FINGERPRINT_SECURITY_NOTE}");
    println!("verification_advice=check the inbox for {email} and click the verification link");
    println!(
        "verification_expires_at_utc={}",
        format_unix_ms_utc(result.expires_at_unix_ms)
    );
    println!(
        "verification_expires_at_unix_ms={}",
        result.expires_at_unix_ms
    );
    Ok(())
}

fn clean_publish_error(err: ClientError) -> Box<dyn std::error::Error> {
    match err {
        ClientError::Server {
            status: Status::RateLimited,
            ..
        } => cli_error("Too many verification emails. Try again later."),
        ClientError::Server {
            status: Status::StoreUnavailable,
            message,
        } if message == "could not send verification email" => {
            cli_error("Could not send verification email. Try again later.")
        }
        other => other.into(),
    }
}

fn receive_publish_options(options: PublishCliOptions) -> CliResult<()> {
    let publish_code = options
        .positionals
        .first()
        .cloned()
        .ok_or_else(|| Error::InvalidInput("missing publish code".to_string()))?;
    let expected_fingerprint = options
        .fingerprint
        .clone()
        .map(Ok)
        .unwrap_or_else(|| prompt_line("Fingerprint code from trusted second channel: "))?;
    let fingerprint_channel = verify_fingerprint_channel(options.fingerprint_channel.as_deref())?;
    let pool = publish_client_pool(&options)?;
    let received = pool.receive(&publish_code)?;
    let verification = received.email_verification.as_ref().ok_or_else(|| {
        Error::InvalidInput("publisher email has not been verified by the key server".to_string())
    })?;
    if !verification.verified {
        return Err(Error::InvalidInput(
            "publisher email has not been verified by the key server".to_string(),
        )
        .into());
    }
    let published_contact = revault_publish_protocol::decode_contact_publish(&received.payload)?;
    let computed_fingerprint = contact_fingerprint(
        &verification.email,
        &published_contact.public_key,
        &published_contact.signing_public_key,
    )
    .map_err(|_| Error::InvalidInput("invalid contact fingerprint fields".to_string()))?;
    if !fingerprint_input_matches(&expected_fingerprint, &computed_fingerprint)? {
        return Err(Error::InvalidInput(format!(
            "contact fingerprint mismatch for {}; expected {}, computed {}",
            verification.email,
            expected_fingerprint.trim(),
            format_fingerprint_code(&computed_fingerprint)
        ))
        .into());
    }
    let contact_name = options
        .positionals
        .get(1)
        .cloned()
        .unwrap_or_else(|| contact_name_from_email(&verification.email));
    let contact_public_key = ContactPublicKey::from_bytes(&published_contact.public_key)?;
    let signing_public = OwnerSigningPublicKey::from_bytes(&published_contact.signing_public_key)?;
    let vault = default_vault()?;
    if vault.contact_exists(&contact_name)? && !options.overwrite {
        return Err(Error::AlreadyExists(format!("contact {contact_name}")).into());
    }
    if options.overwrite {
        vault.replace_contact(&contact_name, &contact_public_key)?;
    } else {
        vault.store_contact(&contact_name, &contact_public_key)?;
    }
    vault.store_contact_signing_key(&contact_name, &signing_public)?;
    println!("contact={contact_name}");
    println!("profile={}", published_contact.profile);
    println!("publish_code={publish_code}");
    println!("email={}", verification.email);
    print_fingerprint_lines("contact_fingerprint", &computed_fingerprint);
    println!("fingerprint_verified=yes");
    println!("fingerprint_channel={fingerprint_channel}");
    println!("fingerprint_security={PUBLISH_FINGERPRINT_SECURITY_NOTE}");
    println!("email_verification_email={}", verification.email);
    println!("email_verification_status=verified");
    println!(
        "email_verified_at_utc={}",
        format_unix_ms_utc(verification.verified_at_unix_ms)
    );
    println!(
        "email_verification_attestation={}",
        encode_hex(&verification.attestation)
    );
    println!("verification_advice={PUBLISH_RECEIVE_VERIFICATION_ADVICE}");
    Ok(())
}

#[derive(Default)]
struct PublishCliOptions {
    format: String,
    server: Option<String>,
    topology_url: Option<String>,
    ttl_seconds: Option<u32>,
    max_receives: Option<u16>,
    email: Option<String>,
    fingerprint: Option<String>,
    fingerprint_channel: Option<String>,
    overwrite: bool,
    positionals: Vec<String>,
}

impl PublishCliOptions {
    fn from_publish_matches(matches: &ArgMatches, positionals: Vec<String>) -> CliResult<Self> {
        Ok(Self {
            format: required_value(matches, "format"),
            server: optional_value(matches, "server").map(str::to_string),
            topology_url: optional_value(matches, "topology-url").map(str::to_string),
            ttl_seconds: optional_value(matches, "ttl").map(str::parse).transpose()?,
            max_receives: optional_value(matches, "max-receives")
                .map(str::parse)
                .transpose()?,
            email: None,
            fingerprint: None,
            fingerprint_channel: None,
            overwrite: false,
            positionals,
        })
    }

    fn from_receive_matches(matches: &ArgMatches) -> CliResult<Self> {
        let mut positionals = vec![required_value(matches, "publish-code")];
        if let Some(contact_name) = optional_value(matches, "contact-name") {
            positionals.push(contact_name.to_string());
        }
        Ok(Self {
            format: String::new(),
            server: optional_value(matches, "server").map(str::to_string),
            topology_url: optional_value(matches, "topology-url").map(str::to_string),
            ttl_seconds: None,
            max_receives: None,
            email: None,
            fingerprint: optional_value(matches, "fingerprint").map(str::to_string),
            fingerprint_channel: optional_value(matches, "fingerprint-channel").map(str::to_string),
            overwrite: matches.get_flag("overwrite"),
            positionals,
        })
    }
}

fn publish_client_pool(options: &PublishCliOptions) -> CliResult<PublishClientPool> {
    if let Some(topology_url) = &options.topology_url {
        let pool = PublishClientPool::discover(&normalize_topology_url(topology_url))?;
        return with_persisted_publish_sticky(pool);
    }
    if let Some(server) = &options.server {
        return Ok(PublishClientPool::new([normalize_publish_url(server)])?);
    }
    let config = read_publish_config()?;
    if let Some(topology_url) = config.topology_url {
        let pool = PublishClientPool::discover(&normalize_topology_url(&topology_url))?;
        return with_persisted_publish_sticky(pool);
    }
    if let Some(server) = config.server {
        return Ok(PublishClientPool::new([normalize_publish_url(&server)])?);
    }
    let topology_urls = DEFAULT_PUBLISH_TOPOLOGY_URLS.map(normalize_topology_url);
    let pool = PublishClientPool::discover_from_urls(topology_urls)?;
    with_persisted_publish_sticky(pool)
}

const DEFAULT_PUBLISH_TOPOLOGY_URLS: [&str; 2] = [
    "https://revaultkeyshare0.onepub.dev/v1/topology",
    "https://keyshare1.revault.onepub.dev/v1/topology",
];

#[derive(Default)]
struct PublishConfig {
    server: Option<String>,
    topology_url: Option<String>,
}

fn read_publish_config() -> CliResult<PublishConfig> {
    let path = std::env::var("LOCKBOX_PUBLISH_CONFIG")
        .map(PathBuf::from)
        .unwrap_or(default_vault_dir()?.join("config.yaml"));
    let text = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(PublishConfig::default()),
        Err(err) => return Err(err.into()),
    };
    let mut in_publish = false;
    let mut config = PublishConfig::default();
    for raw_line in text.lines() {
        let line = raw_line
            .split_once('#')
            .map(|(value, _)| value)
            .unwrap_or(raw_line);
        if line.trim().is_empty() {
            continue;
        }
        if !line.starts_with(' ') && !line.starts_with('\t') {
            in_publish = line.trim() == "publish:";
            continue;
        }
        if !in_publish {
            continue;
        }
        let Some((key, value)) = line.trim().split_once(':') else {
            continue;
        };
        let value = value.trim().trim_matches('"').to_string();
        match key.trim() {
            "server" => config.server = Some(value),
            "topology_url" => config.topology_url = Some(value),
            _ => {}
        }
    }
    Ok(config)
}

fn with_persisted_publish_sticky(pool: PublishClientPool) -> CliResult<PublishClientPool> {
    if let Some(sticky) = read_persisted_publish_sticky()? {
        let _ = pool.set_sticky_server(sticky.server_id, sticky.expires_at_unix_ms);
    }
    if let Some(sticky) = pool.ensure_sticky_server()? {
        write_persisted_publish_sticky(sticky)?;
    }
    Ok(pool)
}

fn read_persisted_publish_sticky() -> CliResult<Option<StickyPublishServer>> {
    let path = publish_sticky_path()?;
    let text = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(err.into()),
    };
    let mut server_id = None;
    let mut expires_at_unix_ms = None;
    for raw_line in text.lines() {
        let line = raw_line
            .split_once('#')
            .map(|(value, _)| value)
            .unwrap_or(raw_line)
            .trim();
        if line.is_empty() {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        match key.trim() {
            "server_id" => server_id = value.trim().parse::<u8>().ok(),
            "expires_at_unix_ms" => expires_at_unix_ms = value.trim().parse::<u64>().ok(),
            _ => {}
        }
    }
    let Some(server_id) = server_id else {
        return Ok(None);
    };
    let Some(expires_at_unix_ms) = expires_at_unix_ms else {
        return Ok(None);
    };
    if expires_at_unix_ms <= unix_ms_now() {
        return Ok(None);
    }
    Ok(Some(StickyPublishServer {
        server_id,
        expires_at_unix_ms,
    }))
}

fn write_persisted_publish_sticky(sticky: StickyPublishServer) -> CliResult<()> {
    let path = publish_sticky_path()?;
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(
        path,
        format!(
            "server_id = {}\nexpires_at_unix_ms = {}\n",
            sticky.server_id, sticky.expires_at_unix_ms
        ),
    )?;
    Ok(())
}

fn publish_sticky_path() -> CliResult<PathBuf> {
    Ok(default_vault_dir()?.join(".publish-server-sticky"))
}

fn normalize_publish_url(value: &str) -> String {
    let value = value.trim();
    if value.starts_with("http://") || value.starts_with("https://") {
        value.to_string()
    } else {
        format!("http://{value}/v1/publish")
    }
}

fn normalize_topology_url(value: &str) -> String {
    let value = value.trim();
    if value.starts_with("http://") || value.starts_with("https://") {
        value.to_string()
    } else {
        format!("http://{value}/v1/topology")
    }
}

fn publish_nonce(profile: &str, public_key: &[u8], now: u64) -> Vec<u8> {
    let mut hasher = Sha256::new();
    hasher.update(profile.as_bytes());
    hasher.update(public_key);
    hasher.update(now.to_be_bytes());
    hasher.update(std::process::id().to_be_bytes());
    hasher.finalize()[..24].to_vec()
}

fn unix_ms_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

fn format_unix_ms_utc(unix_ms: u64) -> String {
    let seconds = (unix_ms / 1000) as i64;
    let days = seconds.div_euclid(86_400);
    let seconds_of_day = seconds.rem_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    let hour = seconds_of_day / 3_600;
    let minute = (seconds_of_day % 3_600) / 60;
    format!("{year:04}/{month:02}/{day:02} {hour:02}:{minute:02} UTC")
}

fn contact_name_from_email(email: &str) -> String {
    let mut name = String::with_capacity(email.len());
    let mut last_underscore = false;
    for ch in email.chars() {
        if ch.is_ascii_alphanumeric() || ch == '_' {
            name.push(ch.to_ascii_lowercase());
            last_underscore = false;
        } else {
            if !last_underscore && !name.is_empty() {
                name.push('_');
            }
            last_underscore = true;
        }
    }
    while name.ends_with('_') {
        name.pop();
    }
    name
}

fn prompt_line(prompt: &str) -> CliResult<String> {
    print!("{prompt}");
    io::stdout().flush()?;
    let mut value = String::new();
    io::stdin().read_line(&mut value)?;
    Ok(value.trim().to_string())
}

fn verify_fingerprint_channel(value: Option<&str>) -> CliResult<&'static str> {
    let selected = match value {
        Some(value) => value.to_string(),
        None => {
            println!("{FINGERPRINT_CHANNEL_PROMPT}");
            prompt_line("Fingerprint channel: ")?
        }
    };
    let normalized = selected
        .trim()
        .to_ascii_lowercase()
        .replace([' ', '_', '/'], "-");
    match normalized.as_str() {
        "1" | "email" | "e-mail" => Err(Error::InvalidInput(
            "fingerprint channel rejected: email cannot be used because publisher email is already verified by the key server".to_string(),
        )
        .into()),
        "2" | "phone-call-from-owner" | "call-from-owner" | "owner-called"
        | "phone-call-from-key-owner" => Err(Error::InvalidInput(
            "fingerprint channel rejected: the receiver must initiate the fingerprint check"
                .to_string(),
        )
        .into()),
        "3" | "phone-call-to-owner" | "call-to-owner" | "called-owner"
        | "phone-call-to-key-owner" => Ok("phone-call-to-owner"),
        "4" | "text-from-owner" | "sms-from-owner" | "text-message-from-owner"
        | "sms-message-from-owner" | "text-from-key-owner" | "sms-from-key-owner" => {
            Err(Error::InvalidInput(
                "fingerprint channel rejected: the receiver must initiate the fingerprint check"
                    .to_string(),
            )
            .into())
        }
        "5" | "text-to-owner" | "sms-to-owner" | "text-message-to-owner"
        | "sms-message-to-owner" | "text-to-key-owner" | "sms-to-key-owner" => {
            Ok("sms-to-owner")
        }
        "6" | "in-person" | "inperson" | "face-to-face" => Ok("in-person"),
        _ => Err(Error::InvalidInput(format!(
            "unknown fingerprint channel: {selected}; use phone-call-to-owner, sms-to-owner, or in-person"
        ))
        .into()),
    }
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

fn decode_hex(value: &str) -> CliResult<zeroize::Zeroizing<Vec<u8>>> {
    let value = value.trim();
    if !value.len().is_multiple_of(2) {
        return Err(Error::InvalidInput("hex value has odd length".to_string()).into());
    }
    let mut out = zeroize::Zeroizing::new(Vec::with_capacity(value.len() / 2));
    let bytes = value.as_bytes();
    let mut index = 0usize;
    while index < bytes.len() {
        let high = hex_digit(bytes[index])?;
        let low = hex_digit(bytes[index + 1])?;
        out.push((high << 4) | low);
        index += 2;
    }
    Ok(out)
}

fn hex_digit(byte: u8) -> CliResult<u8> {
    match byte {
        b'0'..=b'9' => Ok(byte - b'0'),
        b'a'..=b'f' => Ok(byte - b'a' + 10),
        b'A'..=b'F' => Ok(byte - b'A' + 10),
        _ => Err(Error::InvalidInput("hex value contains non-hex digits".to_string()).into()),
    }
}

mod profile_backup;
use profile_backup::profile_backup_options;

const MAX_PROFILE_BACKUP_BYTES: u64 = 8 * 1024 * 1024;

fn profile_restore_options(options: ProfileRestoreArgs) -> CliResult<()> {
    let vault = default_vault()?;
    // Allocate once from a bounded, held file size. Wrapping before reading
    // wipes partial reads, invalid UTF-8, and later parse failures as well.

    let mut source = fs::File::open(&options.input_path)?;
    let metadata = source.metadata()?;
    let length = metadata.len();
    if !metadata.is_file() || length > MAX_PROFILE_BACKUP_BYTES {
        return Err(cli_error(
            "profile backup must be a regular file no larger than 8 MiB",
        ));
    }
    let mut raw_bytes = zeroize::Zeroizing::new(Vec::with_capacity(length as usize + 1));
    std::io::Read::read_to_end(
        &mut std::io::Read::take(&mut source, length + 1),
        &mut raw_bytes,
    )?;
    if raw_bytes.len() as u64 != length {
        return Err(cli_error("profile backup changed size while being read"));
    }
    let raw = std::str::from_utf8(&raw_bytes)
        .map_err(|_| cli_error("profile backup is not valid UTF-8"))?;
    profile_backup::restore(&vault, raw, options)
}

struct ParsedProfileBackup {
    name: String,
    private_key_pem: zeroize::Zeroizing<String>,
    signing_private_hex: zeroize::Zeroizing<String>,
}

#[derive(serde::Serialize, serde::Deserialize)]
struct PasswordProfileBackup {
    password_profile_version: u32,
    name: String,
    password: zeroize::Zeroizing<String>,
}

fn parse_profile_backup(text: &str) -> CliResult<ParsedProfileBackup> {
    let name = text
        .lines()
        .map(str::trim)
        .find_map(|line| line.strip_prefix("Profile:").map(str::trim))
        .filter(|name| !name.is_empty())
        .ok_or_else(|| Error::InvalidInput("profile backup is missing Profile".to_string()))?
        .to_string();
    let private_key_pem = extract_labeled_block(
        text,
        "BEGIN LOCKBOX PRIVATE KEY",
        "END LOCKBOX PRIVATE KEY",
        "profile backup is missing profile private key",
    )?;
    let signing_private_hex = extract_owner_signing_hex(text)?;
    Ok(ParsedProfileBackup {
        name,
        private_key_pem,
        signing_private_hex,
    })
}

fn extract_labeled_block(
    text: &str,
    begin_label: &str,
    end_label: &str,
    missing_message: &str,
) -> CliResult<zeroize::Zeroizing<String>> {
    let lines = text.lines().collect::<Vec<_>>();
    let start = lines
        .iter()
        .position(|line| line.contains(begin_label))
        .ok_or_else(|| Error::InvalidInput(missing_message.to_string()))?;
    let end = lines[start..]
        .iter()
        .position(|line| line.contains(end_label))
        .map(|offset| start + offset)
        .ok_or_else(|| Error::InvalidInput(missing_message.to_string()))?;
    let capacity = lines[start..=end].iter().map(|line| line.len() + 1).sum();
    let mut block = zeroize::Zeroizing::new(String::with_capacity(capacity));
    for line in &lines[start..=end] {
        block.push_str(line);
        block.push('\n');
    }
    Ok(block)
}

fn extract_owner_signing_hex(text: &str) -> CliResult<zeroize::Zeroizing<String>> {
    let Some((_, rest)) = text.split_once("Owner signing private key record (hex):") else {
        return Err(Error::InvalidInput(
            "profile backup is missing owner signing private key".to_string(),
        )
        .into());
    };
    let mut hex = zeroize::Zeroizing::new(String::with_capacity(rest.len()));
    for line in rest
        .lines()
        .map(str::trim)
        .skip_while(|line| line.is_empty())
        .take_while(|line| !line.is_empty() && line.bytes().all(|byte| byte.is_ascii_hexdigit()))
    {
        hex.push_str(line);
    }
    if hex.is_empty() {
        return Err(Error::InvalidInput(
            "profile backup is missing owner signing private key".to_string(),
        )
        .into());
    }
    Ok(hex)
}

fn owner_signing_key_from_hex_text(text: &str) -> CliResult<OwnerSigningKeyPair> {
    let mut hex = zeroize::Zeroizing::new(String::with_capacity(text.len()));
    for line in text
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && line.bytes().all(|byte| byte.is_ascii_hexdigit()))
    {
        hex.push_str(line);
    }
    if hex.is_empty() {
        return Err(Error::InvalidInput(
            "owner signing private key file does not contain hex key material".to_string(),
        )
        .into());
    }
    let bytes = decode_hex(&hex)?;
    let record = SecretVec::try_from_slice(&bytes)?;
    Ok(OwnerSigningKeyPair::from_private_key_record(record)?)
}

fn remove_key_options(sub: &ArgMatches) -> CliResult<()> {
    let name = optional_value(sub, "name");
    let force = sub.get_flag("force");
    let name = name.unwrap_or(VaultDirectory::DEFAULT_KEY_NAME);
    if !force && !confirm_private_key_removal(name)? {
        println!("Vault profile not removed: {name}");
        return Ok(());
    }
    let vault = default_vault()?;
    if vault.protected_profile_exists(name)? {
        let profile = super::protected::unlock(
            &vault,
            name,
            sub,
            "Delete local Profile and all its unlock methods",
            false,
        )?;
        vault.delete_unlocked_profile(profile)?;
    } else {
        vault.delete_profile(name)?;
    }
    println!("Vault profile removed: {name}");
    Ok(())
}

fn rotate_key(args: &[String]) -> CliResult<()> {
    let name = args
        .first()
        .map(String::as_str)
        .unwrap_or(VaultDirectory::DEFAULT_KEY_NAME);
    let history = default_vault()?.rotate_private_key(name)?;
    println!("Rotated vault profile: {name}");
    println!("Active generation: {}", history.active_generation);
    println!(
        "Run `lockbox access refresh --all {name}` to update remembered lockboxes that use this profile."
    );
    Ok(())
}

fn remove_contact_name(name: &str) -> CliResult<()> {
    default_vault()?.delete_contact(name)?;
    Ok(())
}

fn list_profiles_with_format(format: OutputFormat) -> CliResult<()> {
    let vault = default_vault()?;
    let mut rows = Vec::new();
    for name in vault.list_profiles()? {
        let email = vault
            .profile_email(&name)?
            .unwrap_or_else(|| "-".to_string());
        let protected = vault
            .protected_profile_exists(&name)?
            .then(|| vault.protected_unlock_info(&name))
            .transpose()?;
        let kind = if vault.password_profile_exists(&name)?
            || protected
                .as_ref()
                .is_some_and(|info| info.contact.is_none())
        {
            "password"
        } else {
            "key-pair"
        };
        let protection = if let Some(info) = protected {
            let platform_count = info
                .providers
                .iter()
                .filter(|p| matches!(p, revault_vault_api::FidoProvider::WindowsPlatform))
                .count();
            let browser_count = info
                .providers
                .iter()
                .filter(|provider| provider.is_browser())
                .count();
            let method = match info.policy {
                Some(revault_vault_api::FidoPolicy::Pin) if browser_count + platform_count > 0 => {
                    "FIDO2 user verification"
                }
                None if info.desktop_pin => "Profile PIN",
                None => "passphrase",
                Some(revault_vault_api::FidoPolicy::Pin) => "FIDO2 PIN + touch",
                Some(revault_vault_api::FidoPolicy::Touch) => "FIDO2 touch",
            };
            format!(
                "{method}{}{}",
                if browser_count + platform_count > 0 {
                    let mut summary = format!(
                        ", {} security key(s)",
                        info.devices.len() - browser_count - platform_count
                    );
                    if browser_count > 0 {
                        summary.push_str(&format!(
                            ", {browser_count} browser passkey{} (may sync)",
                            if browser_count == 1 { "" } else { "s" }
                        ));
                    }
                    if platform_count > 0 {
                        summary
                            .push_str(&format!(", {platform_count} Windows platform passkey(s)"));
                    }
                    summary
                } else {
                    match info.devices.len() {
                        0 => String::new(),
                        1 => ", 1 key".into(),
                        n => format!(", {n} keys"),
                    }
                },
                if info.recovery { ", recovery" } else { "" }
            )
        } else {
            "Vault".into()
        };
        rows.push(vec![name, email, kind.to_owned(), protection]);
    }
    if rows.is_empty() && format == OutputFormat::Table {
        println!("No Profiles in this Vault.");
        return Ok(());
    }
    print_records(&["name", "email", "type", "protection"], rows, format)?;
    Ok(())
}

fn profile_email_values(args: &[String]) -> CliResult<()> {
    let (name, email) = match args {
        [email] => (VaultDirectory::DEFAULT_KEY_NAME, email.as_str()),
        [name, email, ..] => (name.as_str(), email.as_str()),
        [] => {
            return Err(Error::InvalidInput("missing profile email address".to_string()).into());
        }
    };
    let email = normalize_contact_email(email)
        .map_err(|_| Error::InvalidInput("invalid profile email address".to_string()))?;
    default_vault()?.store_profile_email(name, &email)?;
    println!("profile={name}");
    println!("email={email}");
    Ok(())
}

fn profile_history_with_format(name: &str, format: OutputFormat) -> CliResult<()> {
    let history = default_vault()?.list_profile_generations(name)?;
    let rows = history
        .generations
        .into_iter()
        .map(|generation| {
            vec![
                history.name.clone(),
                generation.index.to_string(),
                profile_generation_status(generation.status).to_string(),
                encode_hex(&generation.contact_fingerprint),
                generation.created_at_unix_ms.to_string(),
                generation
                    .retired_at_unix_ms
                    .map(|value| value.to_string())
                    .unwrap_or_else(|| "-".to_string()),
            ]
        })
        .collect::<Vec<_>>();
    print_records(
        &[
            "profile",
            "generation",
            "status",
            "fingerprint",
            "created_at_unix_ms",
            "retired_at_unix_ms",
        ],
        rows,
        format,
    )?;
    Ok(())
}

fn profile_fingerprint(args: &[String]) -> CliResult<()> {
    if args.len() > 1 {
        return Err(Error::InvalidInput(
            "vault profiles fingerprint accepts at most one profile name".to_string(),
        )
        .into());
    }
    let profile = args
        .first()
        .map(String::as_str)
        .unwrap_or(VaultDirectory::DEFAULT_KEY_NAME);
    let vault = default_vault()?;
    let (public_key, signing_public_key) = profile_public_keys(&vault, profile)?;
    let email = vault.profile_email(profile)?.ok_or_else(|| {
        cli_error(format!(
            "Cannot calculate the publish fingerprint for `{profile}` because it has no email address.\nRun `lbx vault profiles {profile} email <email>`.\nThen run this command again."
        ))
    })?;
    let email = normalize_contact_email(&email)
        .map_err(|_| Error::InvalidInput("invalid profile email address".to_string()))?;
    let fingerprint = contact_fingerprint(&email, &public_key, &signing_public_key)
        .map_err(|_| Error::InvalidInput("invalid contact fingerprint fields".to_string()))?;

    println!("profile={profile}");
    println!("email={email}");
    print_fingerprint_lines("contact_fingerprint", &fingerprint);
    println!(
        "fingerprint_purpose=do not send this fingerprint; ask the receiver to call you to obtain it"
    );
    println!("fingerprint_security={PUBLISH_FINGERPRINT_SECURITY_NOTE}");
    Ok(())
}

fn list_contacts_with_format(format: OutputFormat) -> CliResult<()> {
    let vault = default_vault()?;
    let mut rows = Vec::new();
    for contact in vault.list_contacts()? {
        rows.push(vec![contact.name]);
    }
    print_records(&["name"], rows, format)?;
    Ok(())
}

#[derive(Default)]
pub(super) struct OwnerProfiles(std::collections::HashMap<String, Option<String>>);

impl OwnerProfiles {
    pub(super) fn load(vault: &VaultDirectory) -> Self {
        Self::from_entries(vault.profile_signing_fingerprints().unwrap_or_default())
    }

    fn from_entries(entries: Vec<(String, String)>) -> Self {
        let mut profiles = Self::default();
        for (fingerprint, name) in entries {
            profiles
                .0
                .entry(fingerprint)
                .and_modify(|existing| {
                    if existing.as_ref() != Some(&name) {
                        *existing = None;
                    }
                })
                .or_insert(Some(name));
        }
        profiles
    }

    pub(super) fn resolve(&self, fingerprint: &str) -> &str {
        match self.0.get(fingerprint) {
            Some(Some(name)) => name,
            Some(None) => "(ambiguous)",
            None => "(unknown)",
        }
    }
}

fn list_known_lockboxes_with_format(
    format: OutputFormat,
    with_description: bool,
    verbose: bool,
) -> CliResult<()> {
    let vault = default_vault()?;
    let profiles = OwnerProfiles::load(&vault);
    // The Vault lists aliases by name, so keep the first alias for each identity.
    let mut first_alias = std::collections::HashMap::new();
    for alias in vault.list_lockbox_aliases()? {
        first_alias.entry(alias.lockbox_id).or_insert(alias.name);
    }
    let mut lockboxes = vault.list_known_lockboxes()?;
    // The stable sort preserves the Vault's path order for unaliased lockboxes.
    lockboxes.sort_by_cached_key(|lockbox| {
        let alias = first_alias.get(&lockbox.lockbox_id);
        (alias.is_none(), alias)
    });
    let rows = lockboxes
        .iter()
        .map(|lockbox| known_lockbox_list_row(lockbox, with_description, &vault, &profiles))
        .collect::<Vec<_>>();
    match format {
        OutputFormat::Table => {
            let mut rows = rows;
            for row in &mut rows {
                row.owner = row.owner_profile.clone();
                if verbose && row.owner_fingerprint != "-" {
                    row.owner.push_str(&format!(" ({})", row.owner_fingerprint));
                }
            }
            print_known_lockbox_table(&rows, with_description)
        }
        OutputFormat::Tsv | OutputFormat::Json => {
            let rows = rows
                .into_iter()
                .map(|row| {
                    let mut fields = vec![row.name, row.state, row.owner, row.size, row.lockbox_id];
                    if with_description {
                        fields.push(row.description);
                    }
                    fields.push(row.path);
                    if format == OutputFormat::Json {
                        fields.extend([row.owner_profile, row.owner_fingerprint]);
                    }
                    fields
                })
                .collect::<Vec<_>>();
            let mut headers = if with_description {
                vec![
                    "name",
                    "state",
                    "owner",
                    "size",
                    "lockbox_id",
                    "description",
                    "path",
                ]
            } else {
                vec!["name", "state", "owner", "size", "lockbox_id", "path"]
            };
            if format == OutputFormat::Json {
                headers.extend(["owner_profile", "owner_fingerprint"]);
            }
            print_records(&headers, rows, format)?;
        }
    }
    Ok(())
}

struct KnownLockboxListRow {
    name: String,
    state: String,
    owner: String,
    owner_profile: String,
    owner_fingerprint: String,
    size: String,
    lockbox_id: String,
    description: String,
    path: String,
}

fn known_lockbox_list_row(
    lockbox: &revault_vault_api::KnownLockbox,
    with_description: bool,
    vault: &VaultDirectory,
    profiles: &OwnerProfiles,
) -> KnownLockboxListRow {
    let path = Path::new(&lockbox.path);
    let mut owner = "-".to_string();
    let mut owner_profile = "(unavailable)".to_string();
    let mut owner_fingerprint = "-".to_string();
    let mut size = "-".to_string();
    let state = match fs::metadata(path) {
        Ok(metadata) => {
            size = human_size(metadata.len());
            if let Ok(inspection) = Lockbox::inspect_file(path) {
                if inspection.header_readable && inspection.lockbox_id == lockbox.lockbox_id {
                    if inspection.owner_signed {
                        owner = "signed".to_string();
                        owner_fingerprint = vault
                            .remembered_owner_fingerprint(inspection.lockbox_id)
                            .ok()
                            .flatten()
                            .unwrap_or_else(|| "-".into());
                        owner_profile = profiles.resolve(&owner_fingerprint).to_string();
                    } else {
                        owner = "unsigned".to_string();
                        owner_profile = "(unsigned)".to_string();
                    }
                }
            }
            "present"
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => "missing",
        Err(_) => "inaccessible",
    }
    .to_string();
    let description = if with_description && state == "present" {
        match open_existing(&lockbox.path, &Access::CacheOnly) {
            Ok(opened) => match opened.description() {
                Ok(Some(description)) => compact_description(&description),
                Ok(None) => "(none)".to_string(),
                Err(_) => "(unavailable)".to_string(),
            },
            Err(_) => "(unavailable)".to_string(),
        }
    } else if with_description {
        "(unavailable)".to_string()
    } else {
        String::new()
    };
    KnownLockboxListRow {
        name: path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or(lockbox.path.as_str())
            .to_string(),
        state,
        owner,
        owner_profile,
        owner_fingerprint,
        size,
        lockbox_id: lockbox.lockbox_id.to_string(),
        description,
        path: lockbox.path.clone(),
    }
}

fn print_known_lockbox_table(rows: &[KnownLockboxListRow], with_description: bool) {
    if rows.is_empty() {
        println!("empty");
        return;
    }
    let name_width = column_width("name", rows.iter().map(|row| row.name.as_str()));
    let state_width = column_width("state", rows.iter().map(|row| row.state.as_str()));
    let owner_width = column_width("owner", rows.iter().map(|row| row.owner.as_str()));
    let size_width = column_width("size", rows.iter().map(|row| row.size.as_str()));
    let id_width = column_width("lockbox_id", rows.iter().map(|row| row.lockbox_id.as_str()));
    let description_width = column_width(
        "description",
        rows.iter().map(|row| row.description.as_str()),
    );
    if with_description {
        println!(
            "{:<name_width$}  {:<state_width$}  {:<owner_width$}  {:>size_width$}  {:<id_width$}  {:<description_width$}  path",
            "name", "state", "owner", "size", "lockbox_id", "description"
        );
        for row in rows {
            println!(
                "{:<name_width$}  {:<state_width$}  {:<owner_width$}  {:>size_width$}  {:<id_width$}  {:<description_width$}  {}",
                row.name,
                row.state,
                row.owner,
                row.size,
                row.lockbox_id,
                row.description,
                row.path
            );
        }
        return;
    }
    println!(
        "{:<name_width$}  {:<state_width$}  {:<owner_width$}  {:>size_width$}  {:<id_width$}  path",
        "name", "state", "owner", "size", "lockbox_id"
    );
    for row in rows {
        println!(
            "{:<name_width$}  {:<state_width$}  {:<owner_width$}  {:>size_width$}  {:<id_width$}  {}",
            row.name, row.state, row.owner, row.size, row.lockbox_id, row.path
        );
    }
}

fn compact_description(description: &str) -> String {
    description
        .replace('\\', "\\\\")
        .replace('\r', "\\r")
        .replace('\n', "\\n")
        .replace('\t', "\\t")
}

fn column_width<'a>(header: &str, values: impl Iterator<Item = &'a str>) -> usize {
    values.fold(header.len(), |width, value| width.max(value.len()))
}

fn forget_known_lockbox_path(target: &str) -> CliResult<()> {
    let vault = default_vault()?;
    let known = vault.list_known_lockboxes()?;
    let mut selected = Vec::new();
    if let Some(name) = target
        .strip_prefix("a@")
        .or_else(|| target.strip_prefix('@'))
    {
        let alias = vault.resolve_lockbox_alias(name)?;
        selected.extend(known.iter().filter(|item| item.path == alias.path));
    } else if target.contains(['/', '\\']) || Path::new(target).is_absolute() {
        let path = normalized_remembered_path(Path::new(target))?;
        for item in &known {
            if normalized_remembered_path(Path::new(&item.path))? == path {
                selected.push(item);
            }
        }
    } else {
        let alias_id = vault
            .list_lockbox_aliases()?
            .into_iter()
            .find(|alias| alias.name == target)
            .map(|alias| alias.lockbox_id);
        for item in &known {
            let filename = Path::new(&item.path)
                .file_name()
                .and_then(|name| name.to_str());
            if item.lockbox_id.to_string() == target
                || Some(item.lockbox_id) == alias_id
                || filename == Some(target)
                || (!target.contains('.') && filename == Some(format!("{target}.lbox").as_str()))
            {
                selected.push(item);
            }
        }
    }
    selected.sort_by(|a, b| a.path.cmp(&b.path));
    selected.dedup_by(|a, b| a.path == b.path);
    let selected = match selected.as_slice() {
        [] => return Err(Error::NotFound(format!("remembered lockbox {target}")).into()),
        [selected] => *selected,
        _ => return Err(cli_error(format!(
            "ambiguous remembered lockbox {target}; use its full path or a unique lockbox ID. Matches:\n{}",
            selected.iter().map(|item| format!("  {}  {}", item.lockbox_id, item.path)).collect::<Vec<_>>().join("\n")
        ))),
    };
    vault.forget_known_lockbox(&selected.path)?;
    println!("Forgot known lockbox: {}", selected.path);
    Ok(())
}

fn normalized_remembered_path(path: &Path) -> CliResult<std::path::PathBuf> {
    if let Ok(canonical) = fs::canonicalize(path) {
        return Ok(canonical);
    }
    // Missing files are valid remembered records. Resolve lexical dot segments
    // without requiring the archive or its parent to still exist.
    let absolute = std::path::absolute(path)?;
    let mut normalized = std::path::PathBuf::new();
    for component in absolute.components() {
        match component {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                normalized.pop();
            }
            value => normalized.push(value.as_os_str()),
        }
    }
    Ok(normalized)
}

fn remember_known_lockbox_path(path: &str) -> CliResult<()> {
    let (path, _) = super::aliases::resolve(path)?;
    let path = fs::canonicalize(&path)
        .map_err(|err| cli_error(format!("could not resolve lockbox path {path}: {err}")))?;
    if !path.is_file() {
        return Err(cli_error(format!(
            "lockbox path is not a file: {}",
            path.display()
        )));
    }
    let lockbox_id = VaultOpen::known_lockbox_id(&path)?;
    default_vault()?.remember_known_lockbox(lockbox_id, &path)?;
    println!("Remembered lockbox: {}", path.display());
    Ok(())
}

fn move_known_lockbox(source: &str, destination: &str) -> CliResult<()> {
    let (source, _) = super::aliases::resolve(source)?;
    let (destination, _) = super::aliases::resolve(destination)?;
    let source = source.as_str();
    let destination = destination.as_str();
    let source_path = Path::new(source);
    let requested_destination = Path::new(destination);
    if !source_path.exists() {
        return Err(cli_error(format!("lockbox not found: {source}")));
    }
    if !source_path.is_file() {
        return Err(cli_error(format!("lockbox path is not a file: {source}")));
    }
    let destination_path = if requested_destination.is_dir() {
        let file_name = source_path
            .file_name()
            .ok_or_else(|| cli_error(format!("source lockbox has no file name: {source}")))?;
        requested_destination.join(file_name)
    } else {
        requested_destination.to_path_buf()
    };
    if destination_path.exists() {
        return Err(cli_error(format!(
            "destination already exists: {}; no files or vault records were changed",
            destination_path.display()
        )));
    }
    let parent = destination_path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    if !parent.is_dir() {
        return Err(cli_error(format!(
            "destination directory does not exist: {}; no files or vault records were changed",
            parent.display()
        )));
    }

    let lockbox_id = VaultOpen::read_lockbox_id(source_path)?;
    let was_default = default_matches(source)?;
    let vault = default_vault()?;
    local_vault().close_lockbox(source_path)?;
    let _lock = ScopedFileLock::acquire(source_path, FileLockScope::Lockbox)?;
    // Keep the destination locked until its vault and session records are updated.
    let _destination_lock = match fs::hard_link(source_path, &destination_path) {
        Ok(()) => {
            if let Err(err) = fs::remove_file(source_path) {
                let _ = fs::remove_file(&destination_path);
                return Err(err.into());
            }
            #[cfg(unix)]
            fs::File::open(parent)?.sync_all()?;
            None
        }
        Err(err) if err.kind() == io::ErrorKind::CrossesDevices => Some(copy_lockbox_for_move(
            source_path,
            &destination_path,
            parent,
        )?),
        Err(err) => {
            return Err(cli_error(format!(
                "could not move {source} to {}: {err}; no vault records were changed",
                destination_path.display()
            )));
        }
    };

    if let Err(err) = vault
        .forget_known_lockbox(source_path)
        .and_then(|()| vault.remember_known_lockbox(lockbox_id, &destination_path))
    {
        return Err(cli_error(format!(
            "lockbox moved to {}, but the vault path update failed: {err}. Run `lockbox vault lockboxes forget {}` and reopen the destination.",
            destination_path.display(),
            source_path.display()
        )));
    }
    if was_default {
        replace_default_after_move(&destination_path)?;
    }
    println!("Lockbox moved: {source} -> {}", destination_path.display());
    if was_default {
        println!("Session default updated: {}", destination_path.display());
    }
    Ok(())
}

fn copy_lockbox_for_move(
    source: &Path,
    destination: &Path,
    parent: &Path,
) -> CliResult<ScopedFileLock> {
    let prepare = || -> CliResult<ScopedFileLock> {
        let mut input = fs::File::open(source)?;
        let mut staged = tempfile::NamedTempFile::new_in(parent)?;
        io::copy(&mut input, staged.as_file_mut())?;
        staged
            .as_file()
            .set_permissions(input.metadata()?.permissions())?;
        staged.as_file().sync_all()?;
        let destination_lock = ScopedFileLock::lock_archive(staged.as_file().try_clone()?)?;
        staged
            .persist_noclobber(destination)
            .map_err(|err| err.error)?;
        Ok(destination_lock)
    };
    let destination_lock = prepare().map_err(|err| {
        cli_error(format!(
            "could not copy {} to {}: {err}; source retained and no vault records were changed",
            source.display(),
            destination.display()
        ))
    })?;

    // Make the destination durable before removing the only source copy.
    let finish = || -> io::Result<()> {
        #[cfg(unix)]
        fs::File::open(parent)?.sync_all()?;
        fs::remove_file(source)
    };
    if let Err(err) = finish() {
        let cleanup = match fs::remove_file(destination) {
            Ok(()) => "destination copy removed".to_string(),
            Err(cleanup) => format!("destination copy retained: {cleanup}"),
        };
        return Err(cli_error(format!(
            "could not finish moving {} to {}: {err}; source retained, {cleanup}; no vault records were changed",
            source.display(), destination.display()
        )));
    }
    Ok(destination_lock)
}

fn profile_generation_status(status: ProfileGenerationStatus) -> &'static str {
    match status {
        ProfileGenerationStatus::Active => "active",
        ProfileGenerationStatus::Retired => "retired",
        ProfileGenerationStatus::Compromised => "compromised",
    }
}

fn ensure_default_private_key(vault: &VaultDirectory) -> CliResult<bool> {
    if vault.private_key_exists(VaultDirectory::DEFAULT_KEY_NAME)? {
        return Ok(false);
    }
    vault.store_private_key(
        VaultDirectory::DEFAULT_KEY_NAME,
        &ContactKeyPair::generate()?,
    )?;
    Ok(true)
}

fn print_default_profile_backup(vault: &VaultDirectory) -> CliResult<()> {
    println!();
    write_profile_backup(&mut io::stdout(), vault, VaultDirectory::DEFAULT_KEY_NAME)
}

fn write_profile_backup(
    writer: &mut impl Write,
    vault: &VaultDirectory,
    profile: &str,
) -> CliResult<()> {
    let keypair = vault.load_private_key(profile)?;
    let public_key = keypair.public_key();
    let private_bytes = export_private_key(&keypair, KeyFormat::LockboxPem)?;
    let signing_key = vault.load_owner_signing_key(profile)?;
    let signing_private_record = signing_key.private_key_record()?;
    let fingerprint = public_key_fingerprint(&public_key);

    writeln!(
        writer,
        "Store the following private keys and your Vault passphrase somewhere safe."
    )?;
    writeln!(
        writer,
        "Anyone with the profile private key can open lockboxes granted to this profile."
    )?;
    writeln!(
        writer,
        "Anyone with the signing private key can sign lockbox changes as this profile."
    )?;
    writeln!(writer)?;
    writeln!(writer, "Profile backup:")?;
    writeln!(writer, "  Profile: {profile}")?;
    writeln!(
        writer,
        "  Public key fingerprint: {}",
        format_hex_pairs(&fingerprint)
    )?;
    writeln!(writer)?;
    writeln!(writer, "Profile private key:")?;
    private_bytes.with_bytes(|bytes| writer.write_all(bytes))??;
    private_bytes.with_bytes(|bytes| {
        if !bytes.ends_with(b"\n") {
            writeln!(writer)?;
        }
        Ok::<_, io::Error>(())
    })??;
    writeln!(writer)?;
    writeln!(writer, "Owner signing private key record (hex):")?;
    signing_private_record.with_bytes(|bytes| write_wrapped_hex(writer, bytes))??;
    Ok(())
}

fn write_wrapped_hex(writer: &mut impl Write, bytes: &[u8]) -> io::Result<()> {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    for chunk in bytes.chunks(32) {
        for byte in chunk {
            writer.write_all(&[HEX[(byte >> 4) as usize], HEX[(byte & 0x0f) as usize]])?;
        }
        writeln!(writer)?;
    }
    Ok(())
}

fn export_public_options(options: ProfileExportArgs, format: KeyFormat) -> CliResult<()> {
    let vault = default_vault()?;
    let public_key = if vault.protected_profile_exists(&options.name)? {
        vault.protected_profile_info(&options.name)?.contact
    } else {
        vault.load_private_key(&options.name)?.public_key()
    };
    let fingerprint = public_key_fingerprint(&public_key);
    let bytes = export_public_key(&public_key, format)?;
    fs::write(&options.output_path, &bytes)?;
    println!("profile={}", options.name);
    print_fingerprint_lines("public_key_fingerprint", &fingerprint);
    print_file_sha256(&bytes);
    Ok(())
}

fn confirm_private_key_removal(name: &str) -> CliResult<bool> {
    eprintln!("Remove vault profile '{name}'?");
    eprintln!(
        "Lockboxes that only this private key can open may become inaccessible from this vault."
    );
    eprint!("Type 'yes' to remove it: ");
    io::stderr().flush()?;
    let mut answer = String::new();
    io::stdin().read_line(&mut answer)?;
    Ok(answer.trim() == "yes")
}

struct ProfileBackupArgs {
    name: Option<String>,
    output_path: String,
    overwrite: bool,
}

struct ProfileRestoreArgs {
    name: Option<String>,
    input_path: String,
    mappings: Vec<String>,
    overwrite: bool,
}

struct ProfileExportArgs {
    name: String,
    output_path: String,
}

impl ProfileBackupArgs {
    fn from_matches(matches: &ArgMatches) -> Self {
        Self {
            name: matches.get_one::<String>("name").cloned(),
            output_path: required_value(matches, "output"),
            overwrite: matches.get_flag("overwrite"),
        }
    }
}

impl ProfileRestoreArgs {
    fn from_matches(matches: &ArgMatches) -> Self {
        Self {
            name: matches.get_one::<String>("name").cloned(),
            input_path: required_value(matches, "input"),
            mappings: string_values(matches, "map"),
            overwrite: matches.get_flag("overwrite"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        clean_publish_error, contact_name_from_email, decode_fingerprint_crockford_96,
        decode_fingerprint_hex, fingerprint_input_matches, format_fingerprint_code,
        format_fingerprint_reading, format_hex_pairs, format_unix_ms_utc,
        verify_fingerprint_channel, DEFAULT_PUBLISH_TOPOLOGY_URLS,
        PUBLISH_RECEIVE_VERIFICATION_ADVICE,
    };
    use revault_publish_protocol::protocol::Status;
    use revault_publish_protocol::ClientError;

    #[test]
    fn owner_profiles_require_one_distinct_name() {
        let profiles = super::OwnerProfiles::from_entries(vec![
            ("a".into(), "work".into()),
            ("a".into(), "work".into()),
            ("b".into(), "work".into()),
            ("b".into(), "copy".into()),
            ("b".into(), "copy".into()),
        ]);
        assert_eq!(profiles.resolve("a"), "work");
        assert_eq!(profiles.resolve("b"), "(ambiguous)");
        assert_eq!(profiles.resolve("c"), "(unknown)");
    }

    #[test]
    fn publish_defaults_to_redundant_topology_bootstrap() {
        assert_eq!(
            DEFAULT_PUBLISH_TOPOLOGY_URLS,
            [
                "https://revaultkeyshare0.onepub.dev/v1/topology",
                "https://keyshare1.revault.onepub.dev/v1/topology",
            ]
        );
    }

    #[test]
    fn publish_expiry_uses_human_readable_utc_time() {
        assert_eq!(format_unix_ms_utc(0), "1970/01/01 00:00 UTC");
        assert_eq!(
            format_unix_ms_utc(1_783_032_923_000),
            "2026/07/02 22:55 UTC"
        );
    }

    #[test]
    fn receive_publish_advice_requires_contact_initiated_trusted_channel() {
        assert!(PUBLISH_RECEIVE_VERIFICATION_ADVICE.contains("channel you already trust"));
        assert!(PUBLISH_RECEIVE_VERIFICATION_ADVICE.contains("You must initiate"));
        assert!(PUBLISH_RECEIVE_VERIFICATION_ADVICE.contains("do not accept it"));
    }

    #[test]
    fn contact_fingerprint_hex_uses_lowercase_pairs() {
        let bytes = [
            0x00, 0x01, 0x0a, 0x0b, 0x10, 0x11, 0x7f, 0x80, 0xab, 0xbc, 0xcd, 0xde, 0xef, 0xf0,
            0xfe, 0xff,
        ];
        let formatted = format_hex_pairs(&bytes);
        assert_eq!(formatted, "00 01 0a 0b 10 11 7f 80 ab bc cd de ef f0 fe ff");
        assert_eq!(decode_fingerprint_hex(&formatted).unwrap(), bytes);
        assert_eq!(
            decode_fingerprint_hex("00:01:0A:0B:10:11:7F:80:AB:BC:CD:DE:EF:F0:FE:FF").unwrap(),
            bytes
        );
        let short = decode_fingerprint_hex("123456").unwrap_err().to_string();
        assert!(short.contains("short PINs"));
        assert!(short.contains("authenticate a public key"));
    }

    #[test]
    fn fingerprint_code_uses_lowercase_crockford_and_accepts_uppercase() {
        let bytes = [
            0x00, 0x01, 0x0a, 0x0b, 0x10, 0x11, 0x7f, 0x80, 0xab, 0xbc, 0xcd, 0xde, 0xef, 0xf0,
            0xfe, 0xff,
        ];
        let code = format_fingerprint_code(&bytes);
        let groups = code.split('-').collect::<Vec<_>>();
        assert_eq!(groups.len(), 5);
        assert!(groups.iter().all(|group| group.len() == 4));
        assert_eq!(code, code.to_ascii_lowercase());
        for ambiguous in ['i', 'l', 'o', 'u'] {
            assert!(!code.contains(ambiguous));
        }

        let decoded = decode_fingerprint_crockford_96(&code).unwrap();
        assert_eq!(&decoded, &bytes[..12]);
        assert_eq!(
            decode_fingerprint_crockford_96(&code.to_ascii_uppercase()).unwrap(),
            decoded
        );
        assert!(fingerprint_input_matches(&code.to_ascii_uppercase(), &bytes).unwrap());
        assert!(fingerprint_input_matches(&format_hex_pairs(&bytes), &bytes).unwrap());
        let reading = format_fingerprint_reading(&code);
        assert_eq!(reading, reading.to_ascii_lowercase());
        assert!(reading.contains(" - "));
        assert!(reading.contains("zero"));
    }

    #[test]
    fn fingerprint_channel_requires_receiver_initiated_second_channel() {
        assert_eq!(
            verify_fingerprint_channel(Some("phone-call-to-owner")).unwrap(),
            "phone-call-to-owner"
        );
        assert_eq!(
            verify_fingerprint_channel(Some("5")).unwrap(),
            "sms-to-owner"
        );
        assert_eq!(
            verify_fingerprint_channel(Some("in person")).unwrap(),
            "in-person"
        );

        let email = verify_fingerprint_channel(Some("email"))
            .unwrap_err()
            .to_string();
        assert!(email.contains("email cannot be used"));

        let owner_initiated = verify_fingerprint_channel(Some("sms-from-owner"))
            .unwrap_err()
            .to_string();
        assert!(owner_initiated.contains("receiver must initiate"));
    }

    #[test]
    fn contact_name_defaults_from_email() {
        assert_eq!(
            contact_name_from_email("alice.publisher@example.test"),
            "alice_publisher_example_test"
        );
    }

    #[test]
    fn publish_rate_limit_error_is_short() {
        let err = clean_publish_error(ClientError::Server {
            status: Status::RateLimited,
            message: "rate limited".to_string(),
        });

        assert_eq!(
            err.to_string(),
            "Too many verification emails. Try again later."
        );
    }

    #[test]
    fn publish_smtp_error_is_short() {
        let err = clean_publish_error(ClientError::Server {
            status: Status::StoreUnavailable,
            message: "could not send verification email".to_string(),
        });

        assert_eq!(
            err.to_string(),
            "Could not send verification email. Try again later."
        );
    }
}

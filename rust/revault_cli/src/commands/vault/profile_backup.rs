use super::*;
use revault_vault_api::{ProfileGeneration, ProfileHistory, SecretString};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use zeroize::Zeroizing;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Bundle {
    profile_backup_version: u32,
    profiles: Vec<Profile>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Profile {
    name: String,
    id: String,
    credential: Credential,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
enum Credential {
    Password(Zeroizing<String>),
    Keys {
        email: Option<String>,
        generations: Vec<Generation>,
    },
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Generation {
    index: u16,
    status: StatusCode,
    created_at_unix_ms: u64,
    retired_at_unix_ms: Option<u64>,
    public_key_pem: String,
    private_key_pem: Zeroizing<String>,
    signing_public_hex: String,
    signing_private_hex: Zeroizing<String>,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum StatusCode {
    Active,
    Retired,
    Compromised,
}

// The Vault has no separate UUID for a profile. The first public key
// survives rotation and rename. Password profiles have a generated secret.
fn key_id(key: &ContactKeyPair) -> String {
    encode_hex(&Sha256::digest(key.public_key().to_bytes()))
}

fn password_id(password: &[u8]) -> String {
    let mut hash = Sha256::new();
    hash.update(b"revault-password-profile-v1");
    hash.update(password);
    encode_hex(&hash.finalize())
}

fn profile_id(vault: &VaultDirectory, name: &str) -> CliResult<String> {
    if vault.password_profile_exists(name)? {
        return Ok(vault.load_profile_password(name)?.with_bytes(password_id)?);
    }
    let history = vault.list_profile_generations(name)?;
    let first = history
        .generations
        .first()
        .ok_or_else(|| cli_error("empty profile history"))?;
    Ok(key_id(
        &vault.load_private_key_generation(name, first.index)?,
    ))
}

fn read_profile(vault: &VaultDirectory, name: String) -> CliResult<Profile> {
    let id = profile_id(vault, &name)?;
    let credential = if vault.password_profile_exists(&name)? {
        let password = vault.load_profile_password(&name)?;
        Credential::Password(Zeroizing::new(password.with_str(str::to_string)?))
    } else {
        let mut generations = Vec::new();
        for item in vault.list_profile_generations(&name)?.generations {
            let key = vault.load_private_key_generation(&name, item.index)?;
            let signing = vault.load_owner_signing_key_generation(&name, item.index)?;
            let private = export_private_key(&key, KeyFormat::LockboxPem)?;
            generations.push(Generation {
                index: item.index,
                status: match item.status {
                    ProfileGenerationStatus::Active => StatusCode::Active,
                    ProfileGenerationStatus::Retired => StatusCode::Retired,
                    ProfileGenerationStatus::Compromised => StatusCode::Compromised,
                },
                created_at_unix_ms: item.created_at_unix_ms,
                retired_at_unix_ms: item.retired_at_unix_ms,
                public_key_pem: String::from_utf8(export_public_key(
                    &key.public_key(),
                    KeyFormat::LockboxPem,
                )?)?,
                private_key_pem: private.with_bytes(|b| {
                    std::str::from_utf8(b).map(|s| Zeroizing::new(s.to_owned()))
                })??,
                signing_public_hex: encode_hex(&signing.public_key().to_bytes()),
                signing_private_hex: signing
                    .private_key_record()?
                    .with_bytes(|b| Zeroizing::new(encode_hex(b)))?,
            });
        }
        Credential::Keys {
            email: vault.profile_email(&name)?,
            generations,
        }
    };
    Ok(Profile {
        name,
        id,
        credential,
    })
}

pub(super) fn profile_backup_options(options: ProfileBackupArgs) -> CliResult<()> {
    let vault = default_vault()?;
    let names = match &options.name {
        Some(name) => vec![name.clone()],
        None => vault.list_profiles()?,
    };
    if names.is_empty() {
        return Err(cli_error("no profiles to back up"));
    }
    for name in &names {
        if vault.protected_profile_exists(name)? {
            return Err(cli_error(format!(
                "Profile {name} has independent protection. Back up the entire Vault and keep its unlock credentials separately."
            )));
        }
    }
    super::super::variables::write_output_file_with(
        &options.output_path,
        options.overwrite,
        |file| {
            // Stream one profile at a time and never publish a file restore would reject.
            file.write_all(br#"{"profile_backup_version":2,"profiles":["#)?;
            for (i, name) in names.into_iter().enumerate() {
                if i != 0 {
                    file.write_all(b",")?;
                }
                serde_json::to_writer(&mut *file, &read_profile(&vault, name)?)?;
                if file.metadata()?.len() + 2 > MAX_PROFILE_BACKUP_BYTES {
                    return Err(cli_error(
                        "profile backup exceeds 8 MiB. Back up profiles individually",
                    ));
                }
            }
            file.write_all(b"]}")?;
            Ok(())
        },
    )?;
    println!("Profile backup completed successfully.");
    if let Some(name) = options.name {
        println!("profile={name}");
        println!("WARNING: This unencrypted file contains private recovery material.");
    } else {
        println!(
            "WARNING: This unencrypted backup contains all keys and passwords for all profiles."
        );
    }
    println!(
        "Backup path: {}",
        absolute_path(Path::new(&options.output_path))?.display()
    );
    Ok(())
}

type Keys = Vec<(u16, ContactKeyPair, OwnerSigningKeyPair)>;

enum Prepared {
    Password(SecretString),
    Keys(ProfileHistory, Keys, Option<String>),
}

impl Profile {
    fn prepare(self, name: String) -> CliResult<Prepared> {
        match self.credential {
            Credential::Password(password) => {
                if password.is_empty() || password_id(password.as_bytes()) != self.id {
                    return Err(cli_error("invalid password profile backup"));
                }
                Ok(Prepared::Password(SecretString::try_from_bytes(
                    password.as_bytes().to_vec(),
                )?))
            }
            Credential::Keys { generations, email } => {
                let mut keys = Vec::new();
                let mut history = ProfileHistory {
                    name,
                    active_generation: 0,
                    generations: Vec::new(),
                };
                let mut previous = 0;
                for item in generations {
                    if item.index <= previous {
                        return Err(cli_error("invalid profile generation order"));
                    }
                    previous = item.index;
                    let key = import_private_key(SecretVec::try_from_slice(
                        item.private_key_pem.as_bytes(),
                    )?)?;
                    let signing = owner_signing_key_from_hex_text(&item.signing_private_hex)?;
                    if (keys.is_empty() && key_id(&key) != self.id)
                        || import_public_key(item.public_key_pem.as_bytes())? != key.public_key()
                        || encode_hex(&signing.public_key().to_bytes()) != item.signing_public_hex
                    {
                        return Err(cli_error("profile backup key mismatch"));
                    }
                    let status = match item.status {
                        StatusCode::Active => {
                            if history.active_generation != 0 {
                                return Err(cli_error("multiple active profile generations"));
                            }
                            history.active_generation = item.index;
                            ProfileGenerationStatus::Active
                        }
                        StatusCode::Retired => ProfileGenerationStatus::Retired,
                        StatusCode::Compromised => ProfileGenerationStatus::Compromised,
                    };
                    history.generations.push(ProfileGeneration {
                        index: item.index,
                        status,
                        contact_fingerprint: Sha256::digest(key.public_key().to_bytes())[..16]
                            .to_vec(),
                        created_at_unix_ms: item.created_at_unix_ms,
                        retired_at_unix_ms: item.retired_at_unix_ms,
                    });
                    keys.push((item.index, key, signing));
                }
                if history.active_generation == 0 {
                    return Err(cli_error("missing active profile generation"));
                }
                Ok(Prepared::Keys(history, keys, email))
            }
        }
    }
}

pub(super) fn restore(
    vault: &VaultDirectory,
    raw: &str,
    options: ProfileRestoreArgs,
) -> CliResult<()> {
    if !raw.trim_start().starts_with('{')
        || raw
            .trim_start()
            .starts_with("{\"password_profile_version\":")
    {
        if !options.mappings.is_empty() {
            return Err(cli_error("use --name with legacy single-profile backups"));
        }
        return restore_legacy(vault, raw.trim_start(), options);
    }
    if options.overwrite {
        return Err(cli_error(
            "rename the existing profile first or use --map OLD=NEW",
        ));
    }
    let bundle: Bundle =
        serde_json::from_str(raw).map_err(|_| cli_error("invalid profile backup"))?;
    if bundle.profile_backup_version != 2 || bundle.profiles.is_empty() {
        return Err(cli_error("unsupported or empty profile backup"));
    }
    if options.name.is_some() && bundle.profiles.len() != 1 {
        return Err(cli_error("use --map OLD=NEW for a multi-profile backup"));
    }
    let mut mappings = HashMap::new();
    for mapping in &options.mappings {
        let (old, new) = mapping
            .split_once('=')
            .ok_or_else(|| cli_error("expected --map OLD=NEW"))?;
        if mappings.insert(old, new).is_some() {
            return Err(cli_error(format!("duplicate mapping for {old}")));
        }
    }
    let mut existing = HashMap::new();
    for name in vault.list_profiles()? {
        existing
            .entry(profile_id(vault, &name)?)
            .or_insert_with(Vec::new)
            .push(name);
    }
    let mut sources = HashSet::new();
    let mut destinations = HashSet::new();
    let mut plan = Vec::new();
    for profile in bundle.profiles {
        revault_vault_api::validate_vault_record_name(&profile.name)?;
        if !sources.insert(profile.name.clone()) {
            return Err(cli_error("duplicate profile name in backup"));
        }
        if let Some(names) = existing.get(&profile.id) {
            for current in names.iter().filter(|n| **n != profile.name) {
                eprintln!(
                    "WARNING: profile {} in the backup is now named {current} in this Vault.",
                    profile.name
                );
            }
        }
        let name = mappings
            .remove(profile.name.as_str())
            .or(options.name.as_deref())
            .unwrap_or(&profile.name)
            .to_owned();
        revault_vault_api::validate_vault_record_name(&name)?;
        if !destinations.insert(name.clone()) || vault.profile_exists(&name)? {
            return Err(cli_error(format!("vault profile {name} already exists or is mapped twice. Rename it first or use --map {}=NEW", profile.name)));
        }
        plan.push((name.clone(), profile.prepare(name)?));
    }
    if !mappings.is_empty() {
        return Err(cli_error(
            "mapping refers to a profile absent from the backup",
        ));
    }
    for (name, prepared) in plan {
        match prepared {
            Prepared::Password(password) => {
                vault.store_password_profile(&name, &password, false)?
            }
            Prepared::Keys(history, keys, email) => {
                vault.restore_profile_generations(history, keys, email.as_deref(), false)?;
                println!("owner_signing_key=restored");
            }
        }
        println!("profile={name}");
    }
    Ok(())
}

fn restore_legacy(vault: &VaultDirectory, raw: &str, options: ProfileRestoreArgs) -> CliResult<()> {
    if raw.starts_with("{\"password_profile_version\":") {
        let backup = serde_json::from_str::<PasswordProfileBackup>(raw)?;
        if backup.password_profile_version != 1 {
            return Err(cli_error("unsupported password profile backup version"));
        }
        let name = options.name.as_deref().unwrap_or(&backup.name);
        let password =
            revault_vault_api::SecretString::try_from_bytes(backup.password.as_bytes().to_vec())?;
        if vault.profile_exists(name)? && options.overwrite {
            vault.backup(profile_restore_backup_path(name)?, false)?;
        }
        vault.store_password_profile(name, &password, options.overwrite)?;
        println!("Password profile restored: {name}");
        return Ok(());
    }
    let backup = parse_profile_backup(raw)?;
    let name = options.name.unwrap_or(backup.name);
    let keypair = import_private_key(SecretVec::try_from_slice(
        backup.private_key_pem.as_bytes(),
    )?)?;
    let signing_key = owner_signing_key_from_hex_text(&backup.signing_private_hex)?;
    let existed = vault.private_key_exists(&name)?;
    let backup_path = if existed && options.overwrite {
        let backup_path = profile_restore_backup_path(&name)?;
        vault.backup(&backup_path, false)?;
        Some(backup_path)
    } else {
        None
    };
    vault.restore_private_key(&name, &keypair, Some(&signing_key), options.overwrite)?;
    let public_key = keypair.public_key();
    let fingerprint = public_key_fingerprint(&public_key);
    if existed && options.overwrite {
        println!("WARNING: replacing vault profile: {name}");
        println!("Existing vault backed up before profile restore.");
        if let Some(backup_path) = backup_path {
            println!("Backup:");
            println!("  {}", backup_path.display());
        }
    }
    println!("profile={name}");
    println!("public_key_fingerprint={}", format_hex_pairs(&fingerprint));
    println!("owner_signing_key=restored");
    Ok(())
}

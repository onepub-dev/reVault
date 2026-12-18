//! Adjacent hardware-wrapped credential. The Vault contains no recovery slot.
use super::context::{cli_error, CliResult};
use revault_authenticator::machine::{MachineProtector, PROVIDER};
use revault_vault_api::{default_vault_path, SecretString, VaultDirectory};
use std::{fs, io::Write, path::PathBuf};

fn envelope() -> CliResult<PathBuf> {
    Ok(default_vault_path()?.with_extension("machine"))
}

pub(super) fn configured() -> CliResult<bool> {
    match fs::symlink_metadata(envelope()?) {
        Ok(meta) if meta.is_file() && meta.len() <= 65536 => Ok(true),
        Ok(_) => Err(cli_error("invalid machine credential file")),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e.into()),
    }
}

pub(super) fn password() -> CliResult<Option<SecretString>> {
    if !configured()? {
        return Ok(None);
    }
    Ok(Some(revault_vault_api::machine::password(
        &default_vault_path()?,
    )?))
}

pub(super) fn create(system: bool) -> CliResult<VaultDirectory> {
    let path = default_vault_path()?;
    let destination = envelope()?;
    if path.try_exists()? || configured()? {
        return Err(cli_error(
            "machine protection requires a new Vault directory",
        ));
    }
    let blob = if system {
        MachineProtector::provision_system()?
    } else {
        MachineProtector::provision()?
    };
    let secret = MachineProtector::unlock(&blob)?;
    let password = SecretString::try_from_slice(&*secret)?;
    let dir = destination
        .parent()
        .ok_or_else(|| cli_error("invalid Vault directory"))?;
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.recursive(true).create(dir)?;
    let mut pending = tempfile::NamedTempFile::new_in(dir)?;
    pending.write_all(&blob)?;
    pending.as_file().sync_all()?;
    // Reserve the envelope before creating the archive. Never replace an
    // existing binding, including when two initialisers race.
    pending.persist_noclobber(&destination)?;
    let vault = match VaultDirectory::create_file(&path, &password) {
        Ok(vault) => vault,
        Err(error) => {
            if !path.try_exists()? {
                fs::remove_file(&destination)?;
            }
            return Err(error.into());
        }
    };
    if system {
        eprintln!("System machine Vault created for host + TPM2. Keep an independent owner for every production Lockbox.");
    } else {
        eprintln!("Machine Vault bound to the current account through {PROVIDER}. No portable unlock password. Keep an independent owner for every production Lockbox.");
    }
    Ok(vault)
}

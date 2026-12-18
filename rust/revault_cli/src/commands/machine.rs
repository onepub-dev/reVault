//! Adjacent hardware-wrapped credential. The Vault contains no recovery slot.
use super::context::{cli_error, CliResult};
use revault_authenticator::machine::{MachineProtector, PROVIDER};
use revault_vault_api::{default_vault_path, SecretString, VaultDirectory};
use std::{fs, io::Write, path::PathBuf};

#[cfg(target_os = "linux")]
const SYSTEM_VAULT_DIR: &str = "/etc/revault/vault";

pub(super) fn select_system_vault(vault: &clap::ArgMatches) -> CliResult<()> {
    let mut leaf = vault;
    while let Some((_, sub)) = leaf.subcommand() {
        leaf = sub;
    }
    if leaf.try_get_one::<bool>("system").ok().flatten() != Some(&true) {
        return Ok(());
    }
    if !cfg!(target_os = "linux") {
        return Err(cli_error("system machine Vaults require Linux"));
    }
    if let Some(path) = std::env::var_os("LOCKBOX_VAULT_DIR") {
        if path.is_empty() || path.to_str().is_none() {
            return Err(cli_error("LOCKBOX_VAULT_DIR must be a nonempty UTF-8 path"));
        }
        return Ok(());
    }
    // Restart this same binary before opening any Vault or starting the session
    // agent. All Vault APIs and helpers then see one directory, without mutating
    // the running process environment or resolving the executable through PATH.
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::process::CommandExt;
        Err(std::process::Command::new("/proc/self/exe")
            .arg0(std::env::args_os().next().unwrap_or_default())
            .args(std::env::args_os().skip(1))
            .env("LOCKBOX_VAULT_DIR", SYSTEM_VAULT_DIR)
            .exec()
            .into())
    }
    #[cfg(not(target_os = "linux"))]
    unreachable!()
}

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
        #[cfg(all(test, target_os = "linux"))]
        let fixture = super::hardware_fixture::system_envelope();
        #[cfg(not(all(test, target_os = "linux")))]
        let fixture: Option<Vec<u8>> = None;
        match fixture {
            Some(blob) => blob,
            None => MachineProtector::provision_system()?,
        }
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
    #[cfg(target_os = "linux")]
    if system && dir == std::path::Path::new(SYSTEM_VAULT_DIR) {
        // The public export lives beside the private Vault. Leave existing permissions intact.
        use std::os::unix::fs::DirBuilderExt;
        fs::DirBuilder::new()
            .mode(0o755)
            .recursive(true)
            .create("/etc/revault")?;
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

//! Read-only machine Vault access for unattended applications.
use crate::{ReadOnlyVaultDirectory, SecretString};
use revault_authenticator::machine::MachineProtector;
use revault_lockbox_api::{Error, Result};
use std::{io::Read, path::Path};

fn envelope(path: &Path) -> Result<Vec<u8>> {
    let path = path.with_extension("machine");
    let io = |e: std::io::Error| {
        Error::VaultUnavailable(format!(
            "cannot read machine credential {}: {e}",
            path.display()
        ))
    };
    if !std::fs::symlink_metadata(&path).map_err(io)?.is_file() {
        return Err(Error::VaultUnavailable("invalid machine credential".into()));
    }
    let mut bytes = Vec::new();
    std::fs::File::open(&path)
        .map_err(io)?
        .take(65537)
        .read_to_end(&mut bytes)
        .map_err(io)?;
    Ok(bytes)
}

/// Identify the provider without unlocking a Vault.
pub fn provider(path: &Path) -> Result<&'static str> {
    let blob = envelope(path)?;
    if blob.starts_with(b"RVS1") {
        MachineProtector::system_directive(&blob)
            .map_err(|_| Error::VaultUnavailable("invalid system machine credential".into()))?;
        Ok("TPM 2.0 (systemd system credential)")
    } else if blob.starts_with(b"RVM1") {
        Ok(revault_authenticator::machine::PROVIDER)
    } else {
        Err(Error::VaultUnavailable("invalid machine credential".into()))
    }
}

/// Unlock only the hardware credential adjacent to this Vault.
pub fn password(path: &Path) -> Result<SecretString> {
    let raw = MachineProtector::unlock(&envelope(path)?)
        .map_err(|e| Error::VaultUnavailable(e.to_string()))?;
    Ok(SecretString::try_from_slice(&*raw)?)
}

/// Return the encrypted credential directive for a Linux system service.
pub fn system_directive(root: &Path) -> Result<String> {
    MachineProtector::system_directive(&envelope(
        &root.join(super::vault_directory::VAULT_FILE_NAME),
    )?)
    .map_err(|_| {
        Error::VaultUnavailable(
            "expected a system machine Vault created with lbx vault create --machine --system"
                .into(),
        )
    })
}

impl ReadOnlyVaultDirectory {
    /// Open a machine Vault without prompting, writing or selecting another provider.
    pub fn open_machine(root: impl AsRef<Path>) -> Result<Self> {
        let path = root.as_ref().join(super::vault_directory::VAULT_FILE_NAME);
        Self::open_file(&path, &password(&path)?)
    }
}

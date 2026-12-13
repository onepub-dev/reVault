//! Narrow integration surface used by `revault_vault_api`.
//!
//! Normal callers should use `Lockbox::open`. This module exists because
//! the vault crate needs to cache an opened content key and recover from
//! vault-stored key-directory backups.

use std::path::Path;

use crate::{ContactKeyPair, Lockbox, LockboxId, Result, SecretString};

pub use crate::lockbox::OpenedContentKey;

/// Open helpers needed by the separate vault crate.
pub struct VaultOpen;

impl VaultOpen {
    /// Share one credential-bound work budget across primary and backup attempts.
    pub fn path_with_password_budget(
        path: &Path,
        budget: &mut crate::PasswordWorkBudget<'_>,
    ) -> Result<OpenedContentKey> {
        Lockbox::open_path_with_password_budget(path, budget)
    }

    /// Reuse the primary attempt's budget when considering a recovery directory.
    pub fn key_directory_backup_with_password_budget(
        bytes: &[u8],
        budget: &mut crate::PasswordWorkBudget<'_>,
    ) -> Result<OpenedContentKey> {
        Lockbox::open_key_directory_backup_with_password_budget(bytes, budget)
    }

    /// Read the lockbox id from a lockbox file header for vault cache lookup.
    pub fn read_lockbox_id(path: &Path) -> Result<LockboxId> {
        Lockbox::read_lockbox_id(path)
    }

    /// Identify a current or historical file for the Vault's known-path list.
    /// This does not unlock the file or authorize use of cached credentials.
    pub fn known_lockbox_id(path: &Path) -> Result<LockboxId> {
        use crate::file_format::current_header::{
            probe_header, HEADER_LEN, LOCKBOX_FORMAT_VERSION,
        };
        use std::io::Read;

        let mut header = Vec::with_capacity(HEADER_LEN);
        std::fs::File::open(path)
            .and_then(|file| file.take(HEADER_LEN as u64).read_to_end(&mut header))
            .map_err(|error| crate::Error::Io(error.to_string()))?;
        let (version, id) = probe_header(&header)?;
        id.ok_or(crate::Error::UnsupportedFormatVersion {
            artifact: crate::ArtifactKind::Lockbox,
            found: u32::from(version),
            supported: u32::from(LOCKBOX_FORMAT_VERSION),
        })
    }

    /// Export key-directory backup bytes for vault-managed recovery.
    pub fn export_key_directory_backup<State>(lockbox: &Lockbox<State>) -> Result<Vec<u8>> {
        lockbox.export_key_directory_backup()
    }

    /// Open the embedded key directory with a password and return the content key.
    pub fn path_with_password(path: &Path, password: &SecretString) -> Result<OpenedContentKey> {
        Lockbox::open_path_with_password(path, password)
    }

    /// Open key-directory backup bytes with a password.
    pub fn key_directory_backup_with_password(
        bytes: &[u8],
        password: &SecretString,
    ) -> Result<OpenedContentKey> {
        Lockbox::open_key_directory_backup_with_password(bytes, password)
    }

    /// Open the embedded key directory with a contact keypair and return the content key.
    pub fn path_with_contact(path: &Path, contact: &ContactKeyPair) -> Result<OpenedContentKey> {
        Lockbox::open_path_with_contact(path, contact)
    }

    /// Open key-directory backup bytes with a contact keypair.
    pub fn key_directory_backup_with_contact(
        bytes: &[u8],
        contact: &ContactKeyPair,
    ) -> Result<OpenedContentKey> {
        Lockbox::open_key_directory_backup_with_contact(bytes, contact)
    }
}

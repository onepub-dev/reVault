use super::key_directory_candidates::KeyDirectoryCandidates;
use super::Lockbox;
#[cfg(any(feature = "vault-integration", feature = "migration"))]
use crate::key_directory::encode_key_directory;
#[cfg(feature = "vault-integration")]
use crate::key_directory::read_key_directory_backup;
use crate::key_slot::{next_key_slot_id, random_content_key, random_salt, KeySlot, LockboxKeySlot};
use crate::key_wrap::{ContactKeyPair, ContactPublicKey};
use crate::lockbox_id::LockboxId;
use crate::secret_vec::{SecretString, SecretVec};
use crate::signing::OwnerSigningKeyPair;
use crate::storage::{Storage, StorageBackend};
use crate::{Error, LockboxOptions, ReadOnly, Result};
use crate::{
    TransactionRecoveryControl, TransactionRecoveryOutcome, TransactionRecoveryProgress,
    TransactionRecoveryStatus,
};
use std::path::Path;

/// Decrypted content key produced by opening a key slot.
#[derive(Debug, PartialEq, Eq)]
pub struct OpenedContentKey {
    /// Lockbox id associated with the opened key.
    pub lockbox_id: LockboxId,
    key: SecretVec,
    read_only: bool,
    // Wrapped access slots only; accepted against the authenticated latest root.
    directory_backup: Option<Vec<u8>>,
}

/// Key material used when creating a new lockbox file.
///
/// `Password` and `ContactPublicKey` generate a fresh random content key and
/// store only a wrapped copy of that key in the lockbox key directory.
/// `ContentKey` is for callers that already manage the high-entropy secret
/// used to derive page encryption keys.
#[allow(clippy::large_enum_variant)]
pub enum LockboxProtection<'a> {
    /// Protect the lockbox directly with a caller-provided content key.
    ///
    /// The bytes should be a high-entropy application secret. They are not a
    /// password and are not stored as a key slot.
    ContentKey(SecretVec),
    /// Generate a content key and protect it with a password key slot.
    Password(&'a SecretString),
    /// Generate a content key and protect it with a contact public key.
    ///
    /// This is the public half of a hybrid contact keypair.
    ContactPublicKey {
        /// Optional human-readable recipient label stored with the key slot.
        name: Option<String>,
        /// Recipient public key used to wrap the generated content key.
        contact: ContactPublicKey,
    },
}

/// Key material used to open an existing lockbox file.
///
/// `Password` and `ContactKeyPair` unwrap a stored content key from the
/// lockbox key directory. `ContentKey` is for callers that already hold the
/// content key and therefore do not need a key slot.
#[allow(clippy::large_enum_variant)]
pub enum LockboxOpen<'a> {
    /// Open an unencrypted archive without a password or content key.
    Unencrypted,
    /// Open directly with a caller-provided content key.
    ///
    /// This must be the same high-entropy secret used with
    /// `LockboxProtection::ContentKey`.
    ContentKey(SecretVec),
    /// Open with a password key slot.
    Password(&'a SecretString),
    /// Explicit larger/smaller KDF work admission for this password operation.
    /// This is not an archive validity constraint; zero admits no derivations.
    PasswordWithBudget {
        /// Credential used for all candidate directories in this attempt.
        password: &'a SecretString,
        /// Maximum KDF attempts for this credential, including recovery fallback.
        max_derivations: u32,
    },
    /// Open with a contact keypair.
    ///
    /// The keypair contains the private decapsulation material needed to unwrap
    /// a content key stored for its public key.
    ContactKeyPair(ContactKeyPair),
}

impl OpenedContentKey {
    /// Clone the decrypted content key into a new secure allocation.
    ///
    /// This lets vault integrations hand a copy to an external key cache
    /// without borrowing the original key under a secure read guard.
    #[cfg(any(test, feature = "vault-integration"))]
    pub fn try_clone_key(&self) -> Result<SecretVec> {
        self.key.try_clone().map_err(Into::into)
    }

    /// Borrow the decrypted content key for the duration of the callback.
    ///
    /// Returns `Error::SecurityLimitExceeded` if secure memory access fails.
    #[cfg(feature = "vault-integration")]
    pub fn with_key<R>(&self, f: impl FnOnce(&[u8]) -> R) -> Result<R> {
        Ok(self.key.with_bytes(f)?)
    }

    /// Open in-memory lockbox bytes with this opened content key.
    ///
    /// This is primarily useful for bytes-oriented callers such as WASM
    /// wrappers or vault integrations.
    #[cfg(feature = "vault-integration")]
    pub fn open_bytes(self, bytes: Vec<u8>) -> Result<Lockbox<ReadOnly>> {
        Ok(self.open_bytes_opened(bytes)?.into_state())
    }

    /// Open in-memory lockbox bytes for mutation with this content key.
    #[cfg(feature = "vault-integration")]
    pub fn open_bytes_for_write(
        self,
        bytes: Vec<u8>,
        signing_key: &OwnerSigningKeyPair,
    ) -> Result<Lockbox> {
        let mut lockbox = self.open_bytes_opened_mode(bytes, true)?;
        lockbox.complete_pending_transaction_cleanup()?;
        if lockbox.read_only {
            return Err(Error::InvalidOperation(
                "lockbox was opened read-only".to_string(),
            ));
        }
        lockbox.set_owner_signing_key(signing_key.try_clone()?);
        Ok(lockbox)
    }

    #[cfg(any(feature = "vault-integration", feature = "bindings", test))]
    fn open_bytes_opened(self, bytes: Vec<u8>) -> Result<Lockbox> {
        self.open_bytes_opened_mode(bytes, false)
    }

    #[cfg(any(feature = "vault-integration", feature = "bindings", test))]
    fn open_bytes_opened_mode(self, bytes: Vec<u8>, allow_recovery: bool) -> Result<Lockbox> {
        let mut lockbox = Lockbox::open_storage_with_secret_key_mode_and_backup(
            StorageBackend::memory(bytes),
            self.key,
            LockboxOptions::default(),
            allow_recovery,
            self.directory_backup.as_deref(),
        )?;
        if self.read_only {
            lockbox.mark_read_only();
        }
        Ok(lockbox)
    }

    /// Open a lockbox file with this opened content key.
    ///
    /// Returns `Error::Io` if the host file cannot be read, `Error::InvalidKey`
    /// if authentication fails, or corrupt/truncated errors if the lockbox
    /// structure cannot be parsed.
    #[cfg(feature = "vault-integration")]
    pub fn open_path(self, path: &Path) -> Result<Lockbox<ReadOnly>> {
        Ok(self.open_path_opened(path)?.into_state())
    }

    /// Open a lockbox file for mutation with this content key.
    #[cfg(feature = "vault-integration")]
    pub fn open_path_for_write<'a>(
        self,
        path: &Path,
        signing: impl Into<crate::Signing<'a>>,
    ) -> Result<Lockbox> {
        let signing = signing.into();
        let mut lockbox = self.open_path_opened_for_write(path)?;
        // Unsigned archives deliberately allow a recipient to mutate without
        // an owner signature, matching the ordinary content-key open route.
        // Never extend that permission to a signed archive or read-only storage.
        if matches!(signing, crate::Signing::None)
            && !lockbox.format_mode.signed()
            && !lockbox.storage.is_read_only()
        {
            lockbox.read_only = false;
        }
        if lockbox.read_only && !lockbox.storage.is_read_only() {
            if let crate::Signing::Owner(owner) = signing {
                if lockbox.format_mode.signed() && lockbox.owner_signing_key_matches(owner)? {
                    lockbox.read_only = false;
                }
            }
        }
        if lockbox.read_only {
            return Err(Error::InvalidOperation(
                "lockbox was opened read-only; its established owner is required for writes"
                    .to_string(),
            ));
        }
        lockbox.attach_signing_choice(signing)?;
        lockbox.validate_owner_signing_key()?;
        // Only an admitted writable open may perform transaction cleanup.
        lockbox.complete_pending_transaction_cleanup()?;
        Ok(lockbox)
    }

    #[cfg(feature = "vault-integration")]
    fn open_path_opened(self, path: &Path) -> Result<Lockbox> {
        let mut lockbox = Lockbox::open_path_with_secret_key_options(
            path,
            self.key,
            LockboxOptions::default(),
            self.directory_backup.as_deref(),
        )?;
        if self.read_only {
            lockbox.mark_read_only();
        }
        Ok(lockbox)
    }

    #[cfg(feature = "vault-integration")]
    fn open_path_opened_for_write(self, path: &Path) -> Result<Lockbox> {
        let mut lockbox = Lockbox::open_path_with_secret_key_options_for_write(
            path,
            self.key,
            LockboxOptions::default(),
            self.directory_backup.as_deref(),
        )?;
        if self.read_only {
            lockbox.mark_read_only();
        }
        Ok(lockbox)
    }
}

impl Lockbox {
    /// Create an archive with independent encryption, signing, and compression choices.
    ///
    /// Choices are persisted and cannot be changed by opening with different runtime options.
    /// Use `LockboxCreateOptions::new` to select credentials and signing explicitly.
    pub fn create_in_memory_with_options(options: crate::LockboxCreateOptions<'_>) -> Result<Self> {
        crate::native_crypto::check_cpu()?;
        let encryption = match &options.encryption {
            crate::Encryption::None => crate::EncryptionMode::None,
            crate::Encryption::Encrypted(_) => crate::EncryptionMode::ChaCha20Poly1305,
        };
        let signing = match options.signing {
            crate::Signing::None => crate::SigningMode::None,
            crate::Signing::Owner(_) => crate::SigningMode::Owner,
        };
        let mut lockbox = match options.encryption {
            crate::Encryption::None => Self::create_with_secret_key_and_options(
                SecretVec::try_from_slice(&[0; 32])?,
                LockboxId::new_random()?,
                options.runtime,
            ),
            crate::Encryption::Encrypted(protection) => {
                Self::create_in_memory_uncommitted(protection)?
            }
        };
        lockbox.page_manager = std::cell::RefCell::new(crate::page_cache::PageCache::new(
            options.runtime.cache_limit,
        ));
        lockbox.workload_profile = options.runtime.workload_profile;
        lockbox.worker_policy = options.runtime.worker_policy;
        lockbox.set_creation_format(crate::creation_options::FormatMode::new(
            crate::LockboxFormatOptions {
                encryption,
                signing,
                compression: options.compression,
                size_padding: options.size_padding,
            },
        ));
        if let crate::Signing::Owner(key) = options.signing {
            lockbox.set_owner_signing_key(key.try_clone()?);
        }
        lockbox.commit()?;
        Ok(lockbox)
    }

    /// Create a new file with explicit persistent choices; refuse an existing path.
    ///
    /// The returned writable handle holds the archive's exclusive lock until dropped.
    pub fn create_file_with_options(
        path: &Path,
        options: crate::LockboxCreateOptions<'_>,
    ) -> Result<Self> {
        let mut lockbox = Self::create_in_memory_with_options(options)?;
        lockbox.storage = StorageBackend::create_file(path, &lockbox.storage.read_all()?)?;
        Ok(lockbox)
    }

    /// Create a new in-memory lockbox using the supplied key material.
    ///
    /// This is the bytes-oriented counterpart to `Lockbox::create_file`.
    /// Defaults to encryption, owner signatures, and Zstd level 3. Use
    /// [`Lockbox::create_in_memory_with_options`] to choose each independently.
    /// Call `commit` after mutations, then `try_to_bytes` to serialize the
    /// lockbox.
    pub fn create_in_memory(
        protection: LockboxProtection<'_>,
        signing_key: &OwnerSigningKeyPair,
    ) -> Result<Self> {
        Self::create_in_memory_with_options(crate::LockboxCreateOptions::new(
            crate::Encryption::Encrypted(protection),
            crate::Signing::Owner(signing_key),
        ))
    }

    fn create_in_memory_uncommitted(protection: LockboxProtection<'_>) -> Result<Self> {
        crate::native_crypto::check_cpu()?;
        Ok(match protection {
            LockboxProtection::ContentKey(key) => Self::create_with_secret_key_and_options(
                key,
                LockboxId::new_random()?,
                LockboxOptions::default(),
            ),
            LockboxProtection::Password(password) => {
                let content_key = SecretVec::try_from_slice(&random_content_key()?)?;
                let mut lockbox = Self::create_with_secret_key_and_options(
                    content_key,
                    LockboxId::new_random()?,
                    LockboxOptions::default(),
                );
                lockbox.add_password(password)?;
                lockbox
            }
            LockboxProtection::ContactPublicKey { name, contact } => {
                let content_key = SecretVec::try_from_slice(&random_content_key()?)?;
                let mut lockbox = Self::create_with_secret_key_and_options(
                    content_key,
                    LockboxId::new_random()?,
                    LockboxOptions::default(),
                );
                match name {
                    Some(name) => {
                        lockbox.add_contact_named(name, &contact)?;
                    }
                    None => {
                        lockbox.add_contact(&contact)?;
                    }
                }
                lockbox
            }
        })
    }

    /// Create a new lockbox file using the supplied key material.
    /// Defaults to encryption, owner signatures, and Zstd level 3. Use
    /// [`Lockbox::create_file_with_options`] to choose each independently.
    ///
    /// Returns `Error::Io` if the host file cannot be created or written,
    /// `Error::SecurityLimitExceeded` if key material cannot be generated or
    /// wrapped, and storage/encoding errors from the initial commit.
    pub fn create_file(
        path: &Path,
        protection: LockboxProtection<'_>,
        signing_key: &OwnerSigningKeyPair,
    ) -> Result<Self> {
        Self::create_file_with_options(
            path,
            crate::LockboxCreateOptions::new(
                crate::Encryption::Encrypted(protection),
                crate::Signing::Owner(signing_key),
            ),
        )
    }

    #[doc(hidden)]
    #[deprecated(note = "use create_file; archive locking is always required")]
    pub fn create_file_assuming_locked(
        path: &Path,
        protection: LockboxProtection<'_>,
        signing_key: &OwnerSigningKeyPair,
    ) -> Result<Self> {
        Self::create_file(path, protection, signing_key)
    }

    /// Open an in-memory lockbox using the supplied open key material.
    pub fn open_bytes(bytes: Vec<u8>, open: LockboxOpen<'_>) -> Result<Lockbox<ReadOnly>> {
        Ok(Self::open_bytes_opened(bytes, open)?.into_state())
    }

    /// Open an in-memory lockbox for mutation and attach `signing_key` for commits.
    pub fn open_bytes_for_write<'a>(
        bytes: Vec<u8>,
        open: LockboxOpen<'_>,
        signing_key: impl Into<crate::Signing<'a>>,
    ) -> Result<Self> {
        let mut lockbox = Self::open_bytes_opened_mode(bytes, open, true)?;
        lockbox.complete_pending_transaction_cleanup()?;
        lockbox.read_only = false;
        lockbox.attach_signing_choice(signing_key.into())?;
        Ok(lockbox)
    }

    fn open_bytes_opened(bytes: Vec<u8>, open: LockboxOpen<'_>) -> Result<Self> {
        Self::open_bytes_opened_mode(bytes, open, false)
    }

    fn open_bytes_opened_mode(
        bytes: Vec<u8>,
        open: LockboxOpen<'_>,
        allow_recovery: bool,
    ) -> Result<Self> {
        let password_limit = match &open {
            LockboxOpen::PasswordWithBudget {
                max_derivations, ..
            } => *max_derivations,
            _ => crate::DEFAULT_PASSWORD_SLOT_BUDGET,
        };
        match open {
            LockboxOpen::Unencrypted => {
                Self::open_unencrypted_storage(StorageBackend::memory(bytes), allow_recovery)
            }
            LockboxOpen::ContentKey(key) => Self::open_storage_with_secret_key_mode(
                StorageBackend::memory(bytes),
                key,
                LockboxOptions::default(),
                allow_recovery,
            ),
            LockboxOpen::Password(password) | LockboxOpen::PasswordWithBudget { password, .. } => {
                let opened = Self::open_bytes_with_password_budget(
                    &bytes,
                    &mut crate::PasswordWorkBudget::new(password, password_limit),
                )?;
                let mut lockbox = Self::open_storage_with_secret_key_mode(
                    StorageBackend::memory(bytes),
                    opened.key,
                    LockboxOptions::default(),
                    allow_recovery,
                )?;
                if opened.read_only {
                    lockbox.mark_read_only();
                }
                Ok(lockbox)
            }
            LockboxOpen::ContactKeyPair(contact) => {
                let opened = Self::open_bytes_with_contact(&bytes, &contact)?;
                let mut lockbox = Self::open_storage_with_secret_key_mode(
                    StorageBackend::memory(bytes),
                    opened.key,
                    LockboxOptions::default(),
                    allow_recovery,
                )?;
                if opened.read_only {
                    lockbox.mark_read_only();
                }
                Ok(lockbox)
            }
        }
    }

    /// Open an existing lockbox file using the supplied open key material.
    ///
    /// Holds a shared archive lock until the returned handle is dropped.
    /// Writers wait for all readers to close. No writable file or sidecar is
    /// needed. An open racing with replacement retries against the current file.
    ///
    /// Password and contact opens use only key slots embedded in the
    /// lockbox file. This method does not read the local vault, cached content
    /// keys, or vault-stored key-directory backups. Use `revault_vault_api::Vault`
    /// when that behavior is required.
    ///
    /// Returns `Error::Io` if the host file cannot be read, `Error::InvalidKey`
    /// when the supplied open material cannot authenticate the content key, or
    /// corrupt/truncated errors if the lockbox structure cannot be parsed.
    pub fn open(path: &Path, open: LockboxOpen<'_>) -> Result<Lockbox<ReadOnly>> {
        Ok(Self::open_file_opened(path, open)?.into_state())
    }

    /// Open a lockbox file for mutation and attach `signing_key` for commits.
    ///
    /// Holds an exclusive archive lock until dropped. Close existing readers
    /// and writers before opening another writer, including in the same process.
    pub fn open_for_write<'a>(
        path: &Path,
        open: LockboxOpen<'_>,
        signing_key: impl Into<crate::Signing<'a>>,
    ) -> Result<Self> {
        let mut lockbox = Self::open_file_opened_for_write(path, open)?;
        lockbox.read_only = false;
        lockbox.attach_signing_choice(signing_key.into())?;
        Ok(lockbox)
    }

    /// Complete idempotent redaction cleanup for an interrupted published transaction.
    pub fn recover_transaction(
        path: &Path,
        open: LockboxOpen<'_>,
        mut progress: impl FnMut(TransactionRecoveryProgress),
    ) -> Result<bool> {
        Ok(
            match Self::recover_transaction_controlled(path, open, |update| {
                progress(update);
                TransactionRecoveryControl::Continue
            })? {
                TransactionRecoveryOutcome::NotRequired => false,
                TransactionRecoveryOutcome::Complete => true,
                TransactionRecoveryOutcome::Cancelled(_) => unreachable!("continue never cancels"),
            },
        )
    }

    /// Inspect authenticated recovery state without beginning cleanup.
    pub fn inspect_transaction_recovery(
        path: &Path,
        open: LockboxOpen<'_>,
    ) -> Result<Option<TransactionRecoveryStatus>> {
        let storage = StorageBackend::file(path)?;
        let lockbox = Self::open_locked_storage_mode(storage, open, true)?;
        Ok(lockbox.transaction_recovery_status())
    }

    /// Resume cleanup with cancellation at durable manifest-page checkpoints.
    pub fn recover_transaction_controlled(
        path: &Path,
        open: LockboxOpen<'_>,
        progress: impl FnMut(TransactionRecoveryProgress) -> TransactionRecoveryControl,
    ) -> Result<TransactionRecoveryOutcome> {
        let storage = StorageBackend::file_for_recovery(path)?;
        let mut lockbox = Self::open_locked_storage_mode(storage, open, true)?;
        if lockbox.transaction_recovery_status().is_none() {
            return Ok(TransactionRecoveryOutcome::NotRequired);
        }
        if !lockbox.cleanup_published_redactions_controlled(progress)? {
            return Ok(TransactionRecoveryOutcome::Cancelled(
                lockbox
                    .transaction_recovery_status()
                    .ok_or(Error::CorruptHeader)?,
            ));
        }
        lockbox.publish_transaction_header(lockbox.sequence)?;
        Ok(TransactionRecoveryOutcome::Complete)
    }

    /// Open a lockbox file for mutation after loading its owner signing key.
    ///
    /// This is for lockboxes that store their own owner signing key, such as
    /// the local vault. The callback receives a read-only borrow of the opened
    /// lockbox and must return the key that will sign future commits.
    pub fn open_with_signer(
        path: &Path,
        open: LockboxOpen<'_>,
        load_signing_key: impl FnOnce(&Lockbox<ReadOnly>) -> Result<OwnerSigningKeyPair>,
    ) -> Result<Self> {
        let mut lockbox = Self::open_file_opened_for_write(path, open)?;
        let read_view = lockbox.try_clone()?.into_state();
        let signing_key = load_signing_key(&read_view)?;
        lockbox.read_only = false;
        lockbox.set_owner_signing_key(signing_key);
        Ok(lockbox)
    }

    /// Compatibility alias for [`Lockbox::open_with_signer`].
    #[deprecated(note = "use open_with_signer")]
    pub fn open_for_write_with_signing_key(
        path: &Path,
        open: LockboxOpen<'_>,
        load_signing_key: impl FnOnce(&Lockbox<ReadOnly>) -> Result<OwnerSigningKeyPair>,
    ) -> Result<Self> {
        Self::open_with_signer(path, open, load_signing_key)
    }

    #[doc(hidden)]
    #[deprecated(note = "use open_with_signer; archive locking is always required")]
    pub fn open_for_write_with_signing_key_assuming_locked(
        path: &Path,
        open: LockboxOpen<'_>,
        load_signing_key: impl FnOnce(&Lockbox<ReadOnly>) -> Result<OwnerSigningKeyPair>,
    ) -> Result<Self> {
        Self::open_with_signer(path, open, load_signing_key)
    }

    /// Opens a native file for a foreign-language handle, retaining its archive lock.
    ///
    /// A signer selects exclusive write access; without one the returned runtime
    /// handle is permanently read-only. Close it and reopen with a signer to write.
    /// Tuning affects only this handle, never the on-disk format.
    #[cfg(feature = "bindings")]
    pub fn open_file_handle(
        path: &Path,
        open: LockboxOpen<'_>,
        signer: Option<&OwnerSigningKeyPair>,
        options: LockboxOptions,
    ) -> Result<Self> {
        Self::open_file_handle_with_access(path, open, signer, options, signer.is_some())
    }

    /// Opens a foreign-language handle with access independent of signing.
    /// Unsigned archives support exclusive writes without an owner signer.
    /// Read access always retains a shared, permanently read-only descriptor.
    #[cfg(feature = "bindings")]
    pub fn open_file_handle_with_access(
        path: &Path,
        open: LockboxOpen<'_>,
        signer: Option<&OwnerSigningKeyPair>,
        options: LockboxOptions,
        writable: bool,
    ) -> Result<Self> {
        let mut lockbox = match writable {
            true => Self::open_for_write(
                path,
                open,
                signer.map_or(crate::Signing::None, crate::Signing::Owner),
            )?,
            false => {
                let mut lockbox = Self::open_file_opened(path, open)?;
                lockbox.mark_read_only();
                lockbox
            }
        };
        lockbox.page_manager = std::cell::RefCell::new(crate::page_cache::PageCache::with_format(
            options.cache_limit,
            lockbox.format_mode,
        ));
        lockbox.workload_profile = options.workload_profile;
        lockbox.worker_policy = options.worker_policy;
        Ok(lockbox)
    }

    /// Creates a fully initialized native archive and retains its exclusive lock.
    ///
    /// With `overwrite`, locks the existing archive before atomic replacement.
    /// Existing readers must close first. Failure before publication preserves
    /// the existing archive. Without overwrite, publication refuses an existing path.
    #[cfg(feature = "bindings")]
    pub fn create_file_handle(
        path: &Path,
        protection: LockboxProtection<'_>,
        signer: &OwnerSigningKeyPair,
        options: LockboxOptions,
        overwrite: bool,
    ) -> Result<Self> {
        Self::create_file_handle_with_signing(
            path,
            protection,
            crate::Signing::Owner(signer),
            options,
            overwrite,
        )
    }

    /// Creates a file handle with an explicit signing choice.
    #[cfg(feature = "bindings")]
    pub fn create_file_handle_with_signing(
        path: &Path,
        protection: LockboxProtection<'_>,
        signing: crate::Signing<'_>,
        options: LockboxOptions,
        overwrite: bool,
    ) -> Result<Self> {
        let mut lockbox = Self::create_in_memory_with_options(crate::LockboxCreateOptions::new(
            crate::Encryption::Encrypted(protection),
            signing,
        ))?;
        lockbox.commit()?;
        lockbox.storage = StorageBackend::publish(path, &lockbox.bytes()?, overwrite)?;
        lockbox.page_manager = std::cell::RefCell::new(crate::page_cache::PageCache::with_format(
            options.cache_limit,
            lockbox.format_mode,
        ));
        lockbox.workload_profile = options.workload_profile;
        lockbox.worker_policy = options.worker_policy;
        Ok(lockbox)
    }

    /// Whether this handle owns a shared, read-only native archive descriptor.
    #[cfg(feature = "bindings")]
    pub fn is_file_read_only(&self) -> bool {
        self.storage.is_read_only()
    }

    fn open_file_opened(path: &Path, open: LockboxOpen<'_>) -> Result<Self> {
        Self::open_locked_storage_mode(StorageBackend::file(path)?, open, false)
    }

    pub(super) fn open_file_opened_for_write(path: &Path, open: LockboxOpen<'_>) -> Result<Self> {
        let storage = StorageBackend::file_for_write(path)?;
        let mut lockbox = Self::open_locked_storage_mode(storage, open, true)?;
        lockbox.complete_pending_transaction_cleanup()?;
        Ok(lockbox)
    }

    fn open_locked_storage_mode(
        storage: StorageBackend,
        open: LockboxOpen<'_>,
        allow_recovery: bool,
    ) -> Result<Self> {
        let password_limit = match &open {
            LockboxOpen::PasswordWithBudget {
                max_derivations, ..
            } => *max_derivations,
            _ => crate::DEFAULT_PASSWORD_SLOT_BUDGET,
        };
        match open {
            LockboxOpen::Unencrypted => Self::open_unencrypted_storage(storage, allow_recovery),
            LockboxOpen::ContentKey(key) => Self::open_storage_with_secret_key_mode(
                storage,
                key,
                LockboxOptions::default(),
                allow_recovery,
            ),
            LockboxOpen::Password(password) | LockboxOpen::PasswordWithBudget { password, .. } => {
                let opened = Self::open_password_candidates(
                    KeyDirectoryCandidates::from_storage(&storage)?,
                    &mut crate::PasswordWorkBudget::new(password, password_limit),
                )?;
                let mut lockbox = Self::open_storage_with_secret_key_mode(
                    storage,
                    opened.key,
                    LockboxOptions::default(),
                    allow_recovery,
                )?;
                if opened.read_only {
                    lockbox.mark_read_only();
                }
                Ok(lockbox)
            }
            LockboxOpen::ContactKeyPair(contact) => {
                let opened = Self::open_contact_candidates(
                    KeyDirectoryCandidates::from_storage(&storage)?,
                    &contact,
                )?;
                let mut lockbox = Self::open_storage_with_secret_key_mode(
                    storage,
                    opened.key,
                    LockboxOptions::default(),
                    allow_recovery,
                )?;
                if opened.read_only {
                    lockbox.mark_read_only();
                }
                Ok(lockbox)
            }
        }
    }

    fn open_unencrypted_storage(storage: StorageBackend, allow_recovery: bool) -> Result<Self> {
        let header = crate::file_format::current_header::read_header(
            &storage.read_at(0, crate::constants::HEADER_LEN)?,
        )?;
        if !header.format_mode.plaintext() {
            return Err(Error::InvalidInput(
                "this lockbox requires decryption credentials".into(),
            ));
        }
        Self::open_storage_with_secret_key_mode(
            storage,
            SecretVec::try_from_slice(&[0; 32])?,
            LockboxOptions::default(),
            allow_recovery,
        )
    }

    fn attach_signing_choice(&mut self, signing: crate::Signing<'_>) -> Result<()> {
        match signing {
            crate::Signing::None if self.format_mode.signed() => Err(Error::InvalidInput(
                "this lockbox requires its owner signing key".into(),
            )),
            crate::Signing::None => Ok(()),
            crate::Signing::Owner(key) => {
                self.set_owner_signing_key(key.try_clone()?);
                Ok(())
            }
        }
    }

    #[cfg(feature = "vault-integration")]
    pub(crate) fn read_lockbox_id(path: &Path) -> Result<LockboxId> {
        let storage = StorageBackend::file(path)?;
        let header = storage.read_at(0, crate::constants::HEADER_LEN)?;
        crate::file_format::current_header::read_lockbox_id(&header)
    }

    #[cfg(any(test, feature = "bindings"))]
    /// Creates an uncommitted in-memory lockbox protected by `password`.
    ///
    /// A random content key is generated and wrapped in a password key slot.
    /// Call [`Lockbox::commit`] before serializing the lockbox.
    pub fn create_with_password(password: &SecretString) -> Result<Self> {
        let mut lockbox =
            Self::create_in_memory_uncommitted(LockboxProtection::Password(password))?;
        lockbox.set_creation_format(crate::creation_options::FormatMode::new(
            crate::LockboxFormatOptions {
                signing: crate::SigningMode::None,
                ..lockbox.format_options()
            },
        ));
        Ok(lockbox)
    }

    #[cfg(any(test, feature = "bindings"))]
    pub(crate) fn open_bytes_with_password(
        bytes: &[u8],
        password: &SecretString,
    ) -> Result<OpenedContentKey> {
        Self::open_bytes_with_password_budget(
            bytes,
            &mut crate::PasswordWorkBudget::default_for(password),
        )
    }

    pub(crate) fn open_bytes_with_password_budget(
        bytes: &[u8],
        budget: &mut crate::PasswordWorkBudget<'_>,
    ) -> Result<OpenedContentKey> {
        Self::open_password_candidates(KeyDirectoryCandidates::from_bytes(bytes)?, budget)
    }

    fn open_password_candidates(
        candidates: KeyDirectoryCandidates,
        budget: &mut crate::PasswordWorkBudget<'_>,
    ) -> Result<OpenedContentKey> {
        for directory in candidates.into_ranked() {
            for slot in directory.slots {
                let Some(key) = budget.try_slot(&slot)? else {
                    continue;
                };
                return Ok(OpenedContentKey {
                    lockbox_id: directory.lockbox_id,
                    key: SecretVec::try_from_vec(key)?,
                    read_only: false,
                    directory_backup: None,
                });
            }
        }
        Err(Error::InvalidKey)
    }

    #[cfg(feature = "vault-integration")]
    pub(crate) fn open_path_with_password(
        path: &Path,
        password: &SecretString,
    ) -> Result<OpenedContentKey> {
        Self::open_path_with_password_budget(
            path,
            &mut crate::PasswordWorkBudget::default_for(password),
        )
    }

    #[cfg(feature = "vault-integration")]
    pub(crate) fn open_path_with_password_budget(
        path: &Path,
        budget: &mut crate::PasswordWorkBudget<'_>,
    ) -> Result<OpenedContentKey> {
        let storage = StorageBackend::file(path)?;
        Self::open_password_candidates(KeyDirectoryCandidates::from_storage(&storage)?, budget)
    }

    #[cfg(feature = "vault-integration")]
    pub(crate) fn open_key_directory_backup_with_password(
        bytes: &[u8],
        password: &SecretString,
    ) -> Result<OpenedContentKey> {
        Self::open_key_directory_backup_with_password_budget(
            bytes,
            &mut crate::PasswordWorkBudget::default_for(password),
        )
    }

    #[cfg(feature = "vault-integration")]
    pub(crate) fn open_key_directory_backup_with_password_budget(
        bytes: &[u8],
        budget: &mut crate::PasswordWorkBudget<'_>,
    ) -> Result<OpenedContentKey> {
        let directory = read_key_directory_backup(bytes)?;
        for slot in directory.slots {
            let Some(key) = budget.try_slot(&slot)? else {
                continue;
            };
            return Ok(OpenedContentKey {
                lockbox_id: directory.lockbox_id,
                key: SecretVec::try_from_vec(key)?,
                read_only: false,
                directory_backup: Some(bytes.to_vec()),
            });
        }
        Err(Error::InvalidKey)
    }

    #[cfg(any(test, feature = "bindings"))]
    /// Creates an uncommitted in-memory lockbox for a contact public key.
    ///
    /// A random content key is generated and wrapped to `contact`. The contact
    /// recipient receives read-only access unless an owner signing key is set.
    pub fn create_with_contact(contact: &ContactPublicKey) -> Result<Self> {
        crate::native_crypto::check_cpu()?;
        let content_key = random_content_key()?;
        let mut lockbox = Self::create(content_key);
        lockbox.add_contact(contact)?;
        Ok(lockbox)
    }

    #[cfg(any(test, feature = "bindings"))]
    /// Opens in-memory lockbox bytes for writing using a password key slot.
    ///
    /// Returns [`Error::InvalidKey`] when no password slot can be unwrapped.
    pub fn open_with_password(bytes: Vec<u8>, password: &SecretString) -> Result<Self> {
        let opened = Self::open_bytes_with_password(&bytes, password)?;
        opened.open_bytes_opened(bytes)
    }

    /// Opens bytes with explicit KDF admission for trusted archives with many slots.
    #[cfg(any(test, feature = "bindings"))]
    pub fn open_with_password_budget(
        bytes: Vec<u8>,
        password: &SecretString,
        max_derivations: u32,
    ) -> Result<Self> {
        let opened = Self::open_bytes_with_password_budget(
            &bytes,
            &mut crate::PasswordWorkBudget::new(password, max_derivations),
        )?;
        opened.open_bytes_opened(bytes)
    }

    #[cfg(any(test, feature = "bindings"))]
    /// Opens in-memory lockbox bytes using the matching contact private key.
    ///
    /// Contact recipients open read-only unless the caller subsequently
    /// supplies the owner signing key through the supported binding API.
    pub fn open_with_contact(bytes: Vec<u8>, contact: &ContactKeyPair) -> Result<Self> {
        let opened = Self::open_bytes_with_contact(&bytes, contact)?;
        opened.open_bytes_opened(bytes)
    }

    pub(crate) fn open_bytes_with_contact(
        bytes: &[u8],
        contact: &ContactKeyPair,
    ) -> Result<OpenedContentKey> {
        Self::open_contact_candidates(KeyDirectoryCandidates::from_bytes(bytes)?, contact)
    }

    fn open_contact_candidates(
        candidates: KeyDirectoryCandidates,
        contact: &ContactKeyPair,
    ) -> Result<OpenedContentKey> {
        for directory in candidates.into_ranked() {
            for slot in directory.slots {
                let Ok(key) = slot.try_contact(contact) else {
                    continue;
                };
                return Ok(OpenedContentKey {
                    lockbox_id: directory.lockbox_id,
                    key: SecretVec::try_from_vec(key)?,
                    read_only: true,
                    directory_backup: None,
                });
            }
        }
        Err(Error::InvalidKey)
    }

    /// Open a lockbox file with a contact private key.
    #[cfg(feature = "vault-integration")]
    pub(crate) fn open_path_with_contact(
        path: &Path,
        contact: &ContactKeyPair,
    ) -> Result<OpenedContentKey> {
        let storage = StorageBackend::file(path)?;
        Self::open_contact_candidates(KeyDirectoryCandidates::from_storage(&storage)?, contact)
    }

    /// Open a key-directory backup with a contact private key.
    #[cfg(feature = "vault-integration")]
    pub(crate) fn open_key_directory_backup_with_contact(
        bytes: &[u8],
        contact: &ContactKeyPair,
    ) -> Result<OpenedContentKey> {
        let directory = read_key_directory_backup(bytes)?;
        for slot in directory.slots {
            let Ok(key) = slot.try_contact(contact) else {
                continue;
            };
            return Ok(OpenedContentKey {
                lockbox_id: directory.lockbox_id,
                key: SecretVec::try_from_vec(key)?,
                read_only: true,
                directory_backup: Some(bytes.to_vec()),
            });
        }
        Err(Error::InvalidKey)
    }

    /// Add another password that can open this lockbox and return its key id.
    ///
    /// A password does not encrypt file content directly. The lockbox content
    /// key is random; each password wraps that same content key in an embedded
    /// key-directory entry. `Lockbox::open` with `LockboxOpen::Password`
    /// tries each embedded password entry until one unwraps the content key.
    ///
    /// Returns `Error::Io` if random salt generation fails,
    /// `Error::InvalidInput` if internal password-derivation parameters are
    /// invalid, `Error::InvalidKey` if authenticated key wrapping fails, or
    /// `Error::SecurityLimitExceeded` if secure memory access fails.
    pub fn add_password(&mut self, password: &SecretString) -> Result<u64> {
        self.require_clean_access_widening()?;
        let id = next_key_slot_id(&self.key_slots);
        let salt = random_salt()?;
        let slot = revault_secure_memory::read_access(|access| {
            access.with_bytes(&self.key, |content_key| {
                password.with_bytes_in(access, |password| {
                    KeySlot::password_bytes(id, password, salt, content_key)
                })
            })
        })???;
        self.key_slots.push(slot);
        self.mark_key_directory_dirty();
        self.access_widening_pending = self.sequence != 0;
        Ok(id)
    }

    /// Checks whether a password opens one particular slot for this content key.
    pub fn password_opens_slot(&self, id: u64, password: &SecretString) -> Result<bool> {
        let Some(slot) = self.key_slots.iter().find(|slot| slot.id() == id) else {
            return Ok(false);
        };
        let key = match slot.try_password(password) {
            Ok(key) => key,
            Err(Error::InvalidKey) => return Ok(false),
            Err(err) => return Err(err),
        };
        let key = zeroize::Zeroizing::new(key);
        self.key
            .with_bytes(|current| current == key.as_slice())
            .map_err(Into::into)
    }

    /// Checks whether a private contact key opens one particular slot.
    pub fn contact_opens_slot(&self, id: u64, contact: &ContactKeyPair) -> Result<bool> {
        let Some(slot) = self.key_slots.iter().find(|slot| slot.id() == id) else {
            return Ok(false);
        };
        let Ok(key) = slot.try_contact(contact) else {
            return Ok(false);
        };
        let key = zeroize::Zeroizing::new(key);
        self.key
            .with_bytes(|current| current == key.as_slice())
            .map_err(Into::into)
    }

    /// Add a contact public key to the lockbox and return its key id.
    ///
    /// Once a contact's public key has been added to a lockbox, the matching
    /// contact's private keypair can be used to open the lockbox. Add
    /// contacts with their public key, not their private keypair.
    ///
    /// To add a contact to the box, you must be able to open the box with
    /// your own key.
    ///
    /// Returns `Error::SecurityLimitExceeded` if secure key access or key
    /// wrapping fails.
    pub fn add_contact(&mut self, contact: &ContactPublicKey) -> Result<u64> {
        self.require_clean_access_widening()?;
        let id = next_key_slot_id(&self.key_slots);
        let slot = self
            .key
            .with_bytes(|content_key| KeySlot::hybrid_contact(id, contact, content_key))??;
        self.key_slots.push(slot);
        self.mark_key_directory_dirty();
        self.access_widening_pending = self.sequence != 0;
        Ok(id)
    }

    /// Add a contact public key selected by a local name and return its key id.
    ///
    /// The name is validated for caller-side label storage, but is not stored
    /// in the lockbox. Persisting names would leak who can open a shared
    /// lockbox.
    pub fn add_contact_named(
        &mut self,
        name: impl Into<String>,
        contact: &ContactPublicKey,
    ) -> Result<u64> {
        let name = name.into();
        crate::key_slot::validate_key_slot_name(&name)?;
        self.add_contact(contact)
    }

    fn remove_key_slot(&mut self, id: u64) -> Result<()> {
        let before = self.key_slots.len();
        self.key_slots.retain(|slot| slot.id() != id);
        if self.key_slots.len() == before {
            return Err(Error::NotFound(format!("key slot {id}")));
        }
        self.mark_key_directory_dirty();
        Ok(())
    }

    /// Delete a key from the lockbox and compact obsolete key directory pages.
    ///
    /// Returns `Error::NotFound` if `id` does not exist,
    /// `Error::SecurityLimitExceeded` when attempting to remove the last key,
    /// or storage/encoding errors if compaction fails.
    pub fn delete_key(&mut self, id: u64) -> Result<()> {
        self.require_clean_transaction()?;
        self.remove_key_slot_and_compact(id)
    }

    fn remove_key_slot_and_compact(&mut self, id: u64) -> Result<()> {
        let Some(index) = self.key_slots.iter().position(|slot| slot.id() == id) else {
            return Err(Error::NotFound(format!("key slot {id}")));
        };
        if self.key_slots.len() == 1 {
            return Err(Error::SecurityLimitExceeded(
                "refusing to remove the last key slot".to_string(),
            ));
        }
        let removed = self.key_slots.remove(index);
        self.mark_key_directory_dirty();
        let result = self.compact();
        if result.is_err() {
            self.key_slots.insert(index, removed);
            self.mark_key_directory_dirty();
        }
        result
    }

    /// Restores access slots exported with the same content key while creating
    /// a new native archive representation.
    #[cfg(feature = "migration")]
    #[doc(hidden)]
    pub fn import_migration_key_directory(&mut self, bytes: &[u8]) -> Result<()> {
        let decoded = crate::key_directory::read_key_directory_backup(bytes)?;
        if decoded.lockbox_id != self.lockbox_id {
            return Err(Error::CorruptHeader);
        }
        for slot in &decoded.slots {
            slot.validate_suite(self.format_mode.1)?;
        }
        self.key_slots = decoded.slots;
        self.key_directory.generation = decoded.generation;
        self.mark_key_directory_dirty();
        Ok(())
    }

    /// Restore the validated persistent mode in an uncommitted migration destination.
    /// Zero upgrades legacy encrypted, signed archives to explicit Zstd level 1.
    #[cfg(feature = "migration")]
    #[doc(hidden)]
    pub fn import_migration_format_mode(&mut self, bits: u16) -> Result<()> {
        if self.sequence != 0 {
            return Err(Error::InvalidOperation(
                "format choices can only be restored before the initial commit".into(),
            ));
        }
        let mode = crate::creation_options::FormatMode::parse(bits)?;
        let mode = if bits == 0 {
            crate::creation_options::FormatMode::new(mode.options())
        } else {
            mode
        };
        if mode.plaintext() {
            if !self.key_slots.is_empty() {
                return Err(Error::CorruptRecord);
            }
            self.key = SecretVec::try_from_slice(&[0; 32])?;
        }
        self.set_creation_format(mode);
        Ok(())
    }

    /// Replace one existing password with a new password and return the new key id.
    ///
    /// The old password is used only to find a matching embedded password entry.
    /// Other passwords and contact keys are left unchanged. Returns
    /// `Error::InvalidKey` if no embedded password entry matches `old_password`;
    /// returns storage or encoding errors if compaction fails after the
    /// replacement.
    pub fn replace_password(
        &mut self,
        old_password: &SecretString,
        new_password: &SecretString,
    ) -> Result<u64> {
        self.require_clean_transaction()?;
        let mut matching_id = None;
        for slot in &self.key_slots {
            match slot.try_password(old_password) {
                Ok(key) => {
                    let _key = zeroize::Zeroizing::new(key);
                    matching_id = Some(slot.id());
                    break;
                }
                Err(Error::InvalidKey) => {}
                Err(err) => return Err(err),
            }
        }
        let Some(old_id) = matching_id else {
            return Err(Error::InvalidKey);
        };
        let new_id = self.add_password(new_password)?;
        self.remove_key_slot(old_id)?;
        self.compact()?;
        Ok(new_id)
    }
}

#[cfg(feature = "migration")]
impl Lockbox<ReadOnly> {
    /// Rewrap legacy grants for export only. No source writes, slot renumbering
    /// or lost grants when one of several required credentials is unavailable.
    #[doc(hidden)]
    pub fn prepare_suite_migration(&mut self, credentials: &[&SecretString]) -> Result<()> {
        if !self.format_mode.1.needs_migration() {
            return Ok(());
        }
        let mut slots = self.key_slots.clone();
        let mut remaining = crate::DEFAULT_PASSWORD_SLOT_BUDGET;
        for slot in &mut slots {
            let KeySlot::Password { id, .. } = slot else {
                continue;
            };
            let id = *id;
            let mut replacement = None;
            for password in credentials {
                remaining = remaining.checked_sub(1).ok_or_else(|| {
                    Error::SecurityLimitExceeded(
                        "password derivation budget exhausted during suite migration".into(),
                    )
                })?;
                let clear = match slot.try_password(password) {
                    Ok(bytes) => zeroize::Zeroizing::new(bytes),
                    Err(Error::InvalidKey) => continue,
                    Err(error) => return Err(error),
                };
                if !self.key.with_bytes(|key| key == clear.as_slice())? {
                    return Err(Error::CorruptRecord);
                }
                let salt = random_salt()?;
                let updated = password
                    .with_bytes(|bytes| KeySlot::password_bytes(id, bytes, salt, &clear))??;
                let check = zeroize::Zeroizing::new(updated.try_password(password)?);
                if check.as_slice() != clear.as_slice() {
                    return Err(Error::InvalidKey);
                }
                replacement = Some(updated);
                break;
            }
            *slot = replacement.ok_or_else(|| Error::InvalidOperation(format!(
                "Cannot migrate password slot {id} without its credential. Supply the password or restore its profile. Source preserved."
            )))?;
        }
        self.key_slots = slots;
        Ok(())
    }
}

impl<State> Lockbox<State> {
    /// List the keys that can open this lockbox.
    pub fn list_key_slots(&self) -> Vec<LockboxKeySlot> {
        self.key_slots.iter().map(KeySlot::info).collect()
    }

    /// Digest of a single wrapped grant, stable across unrelated access edits.
    #[cfg(feature = "vault-integration")]
    pub fn wrapped_grant_digest(&self, id: u64) -> Result<Option<[u8; 32]>> {
        use sha2::{Digest, Sha256};
        self.key_slots
            .iter()
            .find(|slot| slot.id() == id)
            .map(|slot| {
                let bytes =
                    encode_key_directory(std::slice::from_ref(slot), self.lockbox_id, 0, 0)?;
                Ok(Sha256::digest(bytes).into())
            })
            .transpose()
    }

    /// Export a backup copy of the key directory without changing the archive.
    #[cfg(feature = "vault-integration")]
    pub(crate) fn export_key_directory_backup(&self) -> Result<Vec<u8>> {
        encode_key_directory(
            &self.key_slots,
            self.lockbox_id,
            self.key_directory.generation,
            0,
        )
    }

    /// Exports the content key and encoded access directory for a migration
    /// artifact. Both values must remain inside zeroizing/encrypted migration
    /// handling and must never be displayed.
    #[cfg(feature = "migration")]
    #[doc(hidden)]
    pub fn export_migration_key_material(&self) -> Result<(SecretVec, Vec<u8>)> {
        Ok((
            self.key.try_clone()?,
            encode_key_directory(
                &self.key_slots,
                self.lockbox_id,
                self.key_directory.generation,
                0,
            )?,
        ))
    }

    /// Canonical access-slot representation for source-to-destination verification.
    #[cfg(feature = "migration")]
    #[doc(hidden)]
    pub fn migration_access_identity(bytes: &[u8]) -> Result<Vec<u8>> {
        let directory = crate::key_directory::read_key_directory_backup(bytes)?;
        encode_key_directory(&directory.slots, directory.lockbox_id, 0, 0)
    }

    pub(crate) fn mark_key_directory_dirty(&mut self) {
        self.key_directory.generation = self.key_directory.generation.saturating_add(1);
        self.key_directory.dirty = true;
    }
}

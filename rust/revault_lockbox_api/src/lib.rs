#![deny(unsafe_op_in_unsafe_fn)]
#![deny(clippy::undocumented_unsafe_blocks)]
#![deny(missing_docs)]
//! Core encrypted lockbox storage engine.
//!
//! `revault_lockbox_api` owns the portable `.lbox` file format and the in-memory API
//! for storing files, symlinks, variable values, and key slots. Dot-prefixed
//! variable components may be used by applications for hidden metadata; they
//! remain ordinary encrypted variables at the API layer. It does not
//! know about a user's Vault or Session Agent; those are implemented in
//! `revault_vault_api`.
//!
//! Start with [`Lockbox::create_in_memory`] for an in-memory archive or
//! [`Lockbox::create_file`] for a file-backed archive. Add password or contact
//! key slots before sharing the resulting `.lbox` file. Secret variables and
//! secret form fields are exposed only through callback-scoped secure values.
//!
//! # Example
//!
//! ```
//! use revault_lockbox_api::{
//!     Lockbox, LockboxPath, LockboxProtection, OwnerSigningKeyPair, SecretString,
//! };
//!
//! let password = SecretString::try_from_slice(b"correct horse")?;
//! let signing_key = OwnerSigningKeyPair::generate()?;
//! let mut lockbox = Lockbox::create_in_memory(
//!     LockboxProtection::Password(&password),
//!     &signing_key,
//! )?;
//! lockbox.add_file(&LockboxPath::new("/notes.txt")?, b"encrypted", false)?;
//! lockbox.commit()?;
//! let encrypted_archive = lockbox.try_to_bytes()?;
//! assert!(!encrypted_archive.is_empty());
//! # Ok::<(), revault_lockbox_api::Error>(())
//! ```
//!
//! See the [reVault repository README](https://github.com/onepub-dev/reVault#readme)
//! for installation, security guidance, and end-to-end examples.

mod checked;
mod compression;
mod constants;
mod creation_options;
mod crypto_suite;
mod error;
#[cfg(feature = "external-source")]
pub mod external_source;
mod fast_hash;
mod file_format;
mod keys;
mod lockbox;
mod model;
mod native_crypto;
mod paths;
mod security;
mod storage;
mod toc;

/// Checks CPU support for the native cryptographic backend before using
/// infallible checksum or legacy raw-key constructors. Fallible archive and
/// key constructors perform this check themselves.
pub fn check_crypto_support() -> Result<()> {
    native_crypto::check_cpu()
}
#[cfg(feature = "vault-integration")]
pub mod vault_integration;

#[cfg(test)]
mod api_tests;
#[cfg(test)]
mod compression_regression_tests;
#[cfg(test)]
mod fixture_artifact_tests;

pub(crate) use file_format::{
    commit_auth, commit_root, key_directory, page, page_buffer, page_inspection, page_scanner,
    payload,
};
pub(crate) use keys::{crypto, key_derivation, key_slot, key_wrap, secret_vec, signing};
pub(crate) use model::{
    compression_frame_manifest, entry, extract_policy, file_chunk, form, list_options, lockbox_id,
    node_kind, page_object_packer, recovery_report, recovery_report_options, transaction_recovery,
    variable_name, variable_sensitivity,
};
pub(crate) use paths::{host_path, lockbox_glob, lockbox_path};
pub(crate) use storage::{cache_options, file_lock, free_index, free_slot, page_cache};
pub(crate) use toc::{
    form_btree, incremental_btree, page_tree, toc_btree, toc_codec, toc_entry, variable_btree,
};

pub use cache_options::{CacheLimit, CacheStats, LockboxOptions, WorkerPolicy, WorkloadProfile};
pub use creation_options::{
    Compression, Encryption, EncryptionMode, LockboxCreateOptions, LockboxFormatOptions, Signing,
    SigningMode, SizePadding, ZstdLevel,
};
pub use entry::{LockboxEntry, LockboxEntryKind};
pub use error::{ArtifactKind, Error, Result};
pub use extract_policy::ExtractPolicy;
#[cfg(feature = "migration")]
pub use file_format::current_header::probe_suite_migration;
pub use file_format::current_header::{probe_lockbox_format_version, LOCKBOX_FORMAT_VERSION};
#[doc(hidden)]
pub use file_lock::{lock_path_for, FileLockScope, ScopedFileLock};
pub use form::{
    FormDefinition, FormFieldDefinition, FormFieldKind, FormFieldValue, FormRecord, FormTypeId,
    FormValue,
};
pub use key_slot::{
    LockboxKeySlot, LockboxKeySlotAlgorithm, LockboxKeySlotProtection, MAX_KEY_SLOT_NAME_BYTES,
};
mod password_work;
pub use password_work::{PasswordWorkBudget, DEFAULT_PASSWORD_SLOT_BUDGET};

pub use key_wrap::{ContactKeyPair, ContactPublicKey, ContactWrappedKey};
pub use list_options::ListOptions;
#[cfg(feature = "test-support")]
#[doc(hidden)]
pub use lockbox::test_support::write_interrupted_transaction_fixture;
pub use lockbox::{
    ContentChunk, ContentStreamOptions, ContentStreamOrder, ImportStats, Lockbox,
    LockboxFileInspection, LockboxFileMut, LockboxFileReader, LockboxInspector, LockboxOpen,
    LockboxOwnerInspection, LockboxProtection, MirrorMissingFilePolicy, MirrorProject,
    OpenFileOptions, ReadOnly, RecoveryScanner, VariableValueRef, Writable, WritableLockboxState,
};
pub use lockbox_glob::LockboxGlob;
pub use lockbox_id::LockboxId;
pub use lockbox_path::LockboxPath;
pub use page_inspection::{PageInspection, PageObjectInspection};
pub use recovery_report::RecoveryReport;
pub use recovery_report_options::RecoveryReportOptions;
pub use secret_vec::{SecretString, SecretVec};
pub use signing::{OwnerSigningKeyPair, OwnerSigningPublicKey};
pub use transaction_recovery::{
    TransactionRecoveryControl, TransactionRecoveryOutcome, TransactionRecoveryPhase,
    TransactionRecoveryProgress, TransactionRecoveryStatus,
};
pub use variable_name::{VariableName, VariableNamePattern};
pub use variable_sensitivity::VariableSensitivity;

/// Maximum physical ranges scheduled by one crash-recoverable redaction transaction.
pub const MAX_TRANSACTION_REDACTION_RANGES: usize =
    file_format::redaction_manifest::MAX_REDACTION_RANGES;
/// Maximum object references retained by the in-memory redaction scheduler.
pub const MAX_TRANSACTION_REDACTION_OBJECT_IDS: usize =
    file_format::redaction_manifest::MAX_REDACTION_OBJECT_IDS;
/// Maximum encrypted manifest payload bytes for one transaction.
pub const MAX_TRANSACTION_REDACTION_MANIFEST_BYTES: usize =
    file_format::redaction_manifest::MAX_REDACTION_MANIFEST_PAYLOAD_BYTES;
/// Maximum total physical bytes redacted by one transaction.
pub const MAX_TRANSACTION_REDACTION_BYTES: u64 =
    file_format::redaction_manifest::MAX_REDACTION_TOTAL_BYTES;

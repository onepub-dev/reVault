use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::marker::PhantomData;
use std::path::Path;

use crate::archive_reader::commit_auth::{
    commit_auth_digest, commit_auth_message, decode_commit_auth, CommitAuth,
};
use crate::archive_reader::commit_root::decode_commit_root;
use crate::archive_reader::constants::HEADER_LEN;
use crate::archive_reader::fast_hash::FastBuildHasher;
use crate::archive_reader::file_chunk::PendingFileChunk;
use crate::archive_reader::file_format::redaction_manifest::{
    decode_page as decode_redaction_manifest_page, RedactionManifestPage,
};
use crate::archive_reader::file_format::{
    decode_toc_node, read_header, TocInternal, TocLeaf, TocNode, TocTreeNode,
};
use crate::archive_reader::free_index::{decode_free_index_internal, decode_free_index_leaf};
use crate::archive_reader::free_slot::{FreeSlot, FreeSpace};
use crate::archive_reader::incremental_btree::PersistedBTree;
use crate::archive_reader::key_directory::{
    best_key_directory, decode_key_directory_decoded_page, DecodedKeyDirectory,
};
use crate::archive_reader::key_slot::{KeySlot, LockboxKeySlot};
use crate::archive_reader::lockbox_id::LockboxId;
use crate::archive_reader::lockbox_path::LockboxPath;
use crate::archive_reader::page::{DecodedPage, PageObject, PageObjectKind};
use crate::archive_reader::page_cache::{PageCache, PageReadKey, PageSecurity, PageWritePolicy};
use crate::archive_reader::secret_vec::SecretVec;
use crate::archive_reader::signing::{
    commit_signature_keys_match, commit_signatures_match_keypair, verify_commit_signatures,
    OwnerSigningKeyPair,
};
use crate::archive_reader::storage::{Storage, StorageBackend};
use crate::archive_reader::toc_entry::TocEntry;
use crate::archive_reader::variable_btree::{VariableLeaf, VariableTreeNode, VariableValue};
use crate::archive_reader::{
    CacheStats, Error, LockboxOptions, RecoveryReport, Result, TransactionRecoveryPhase,
    TransactionRecoveryProgress, TransactionRecoveryStatus, VariableName, WorkerPolicy,
    WorkloadProfile,
};
use zeroize::{Zeroize, Zeroizing};

type CommitAuthChainResult = (
    u64,
    [u8; 32],
    CommitAuth,
    crate::archive_reader::commit_root::CommitRoot,
);

mod accounting;
#[cfg(test)]
pub(crate) mod block_frame_tests;
mod commit;
mod extraction;
mod file_handles;
mod file_import_pipeline;
mod files;
mod form_store;
mod forms;
mod item_descriptions;
mod key_directory_candidates;
mod key_management;
mod listing;
mod lockbox_rewrite;
mod metric_timer;
mod mirrors;
mod mutation;
#[cfg(any(test, feature = "native-block-layout"))]
mod native_file_reader;
mod preparation;
mod recovery;
pub(crate) mod secure_output;
#[cfg(test)]
mod signed_content;
#[cfg(test)]
mod size_padding_tests;
mod storage_lifecycle;
mod symlinks;
mod tail_reclamation;
#[cfg(feature = "test-support")]
pub(crate) mod test_support;
mod variables;

pub use file_handles::{LockboxFileMut, LockboxFileReader, OpenFileOptions};
pub use files::{ContentChunk, ContentStreamOptions, ContentStreamOrder};
use form_store::FormStore;
#[cfg(feature = "vault-integration")]
pub use key_management::OpenedContentKey;
pub use key_management::{LockboxOpen, LockboxProtection};
pub use mirrors::{MirrorMissingFilePolicy, MirrorProject};
pub use recovery::RecoveryScanner;
pub use variables::VariableValueRef;

/// Read-only diagnostics for an opened lockbox.
///
/// The inspector intentionally exposes no mutation methods. It is a separate
/// handle so page/cache details do not sit on the main high-level `Lockbox`
/// API.
pub struct LockboxInspector<'a, State = Writable> {
    lockbox: &'a Lockbox<State>,
}

/// Public metadata read from a lockbox file without decrypting its contents.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LockboxFileInspection {
    /// Persisted choices from the public header, if readable. Signatures are verified on open.
    pub format_options: Option<crate::archive_reader::LockboxFormatOptions>,
    /// Stable id embedded in this lockbox.
    pub lockbox_id: LockboxId,
    /// Whether the primary public header was readable and authenticated.
    pub header_readable: bool,
    /// Best key-directory generation found in the lockbox file.
    pub key_directory_generation: u64,
    /// Number of readable key-directory copies found for this lockbox.
    pub key_directory_copy_count: usize,
    /// Public key-slot metadata for access methods stored in the lockbox.
    pub key_slots: Vec<LockboxKeySlot>,
    /// Whether the public header points at signed owner commit metadata.
    pub owner_signed: bool,
}

/// Owner-signing metadata verified from an opened lockbox.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LockboxOwnerInspection {
    /// Whether the latest commit has verified owner signatures.
    pub signed: bool,
    /// Stable fingerprint for the owner signing public keys, if signed.
    pub fingerprint: Option<String>,
}

#[derive(Debug, Default)]
pub(crate) struct CompressionFrameCache {
    pub(crate) entries: BTreeMap<u64, CachedCompressionFrame>,
    pub(crate) used_bytes: usize,
}

pub(crate) use crate::archive_reader::page_cache::CachedCompressionFrame;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
/// Coarse import pipeline timing counters.
///
/// These counters are intended for benchmark diagnostics. They are cumulative
/// for the current `Lockbox` handle until `reset_import_stats` is called.
pub struct ImportStats {
    /// Host filesystem metadata/stat calls, in nanoseconds.
    pub host_stat_nanos: u128,
    /// Host filesystem reads, including streamed chunk reads, in nanoseconds.
    pub host_read_nanos: u128,
    /// Compression-frame payload assembly and compression, in nanoseconds.
    pub frame_prepare_nanos: u128,
    /// Page/object encoding and storage writes, in nanoseconds.
    pub page_write_nanos: u128,
}

/// Marker for lockbox handles that can read but cannot be committed.
#[derive(Debug)]
pub struct ReadOnly;

/// Marker for lockbox handles that can be mutated and committed.
#[derive(Debug)]
pub struct Writable;

#[doc(hidden)]
pub trait WritableLockboxState {}

impl WritableLockboxState for Writable {}

/// Open lockbox container with persisted encryption, signing, and compression choices.
///
/// A `Lockbox` owns the storage backend plus the decoded metadata
/// needed to make changes. Mutations are staged in memory until `commit()` is
/// called. If termination interrupts cleanup after publication, normal opens
/// return [`Error::RecoveryRequired`] until the explicit recovery API safely
/// completes the authenticated redaction manifest.
#[derive(Debug)]
pub struct Lockbox<State = Writable> {
    format_mode: crate::archive_reader::creation_options::FormatMode,
    storage: StorageBackend,
    key: SecretVec,
    staged: StagedLockboxState,
    lockbox_id: LockboxId,
    read_only: bool,
    owner_signing_key: Option<OwnerSigningKeyPair>,
    page_manager: RefCell<PageCache>,
    compression_frame_cache: RefCell<CompressionFrameCache>,
    import_stats: RefCell<ImportStats>,
    workload_profile: WorkloadProfile,
    worker_policy: WorkerPolicy,
    /// Physical length at the last sealed commit. Appended preparation pages
    /// can be discarded when a transaction is aborted before publication.
    transaction_start_len: u64,
    /// Original extent described by the committed free index after tail trimming.
    trim_origin_len: u64,
    /// The durable header reserves the base free index and the append stream.
    preparing: bool,
    /// Set on reopen; active same-handle transactions may still be retried.
    rollback_required: bool,
    state: PhantomData<State>,
}

/// Mutable lockbox state replaced atomically when a commit fails.
///
/// This type is public only because `Lockbox` uses internal deref-based field
/// access; its fields and behavior remain crate-private.
#[doc(hidden)]
#[derive(Debug, Clone)]
pub struct StagedLockboxState {
    control_reservations: std::collections::VecDeque<Option<u64>>,
    commit_chain: CommitChain,
    published_sequence: u64,
    header_slot: usize,
    header_generation: u64,
    cleanup_sequence: u64,
    cleanup_completed_ranges: u32,
    cleanup_completed_pages: u32,
    cleanup_completed_bytes: u64,
    toc_tree: PersistedBTree<TocTreeNode, TocLeaf, LockboxPath>,
    toc_root_commitment: crate::archive_reader::file_format::page_commitment::PageCommitment,
    variable_root_offset: u64,
    variable_root_commitment: crate::archive_reader::file_format::page_commitment::PageCommitment,
    form_root_commitment: crate::archive_reader::file_format::page_commitment::PageCommitment,
    free_index_offset: u64,
    free_index_commitment: crate::archive_reader::file_format::page_commitment::PageCommitment,
    post_cleanup_free_index_offset: u64,
    post_cleanup_free_index_commitment:
        crate::archive_reader::file_format::page_commitment::PageCommitment,
    redaction_manifest_offset: u64,
    redaction_manifest_commitment:
        crate::archive_reader::file_format::page_commitment::PageCommitment,
    redaction_range_count: u32,
    redaction_total_bytes: u64,
    key_directory: KeyDirectoryCopies,
    poisoned: Option<String>,
    key_slots: Vec<KeySlot>,
    toc_entries: BTreeMap<LockboxPath, TocEntry>,
    variables: RefCell<Option<BTreeMap<VariableName, VariableValue>>>,
    variable_root: Option<VariableTreeNode>,
    variable_leaves: Vec<VariableLeaf>,
    dirty_variables: bool,
    forms: FormStore,
    free_space: FreeSpace,
    record_ref_counts: std::collections::HashMap<u64, usize, FastBuildHasher>,
    pending_redactions: BTreeMap<u64, PendingRedaction>,
    pending_redaction_object_count: usize,
    redacted_free_slots: Vec<FreeSlot>,
    pending_small_files: BTreeMap<LockboxPath, PendingFileChunk>,
    pending_small_file_bytes: usize,
    pending_symlinks: BTreeMap<LockboxPath, LockboxPath>,
    mirror_mutation_root: Option<LockboxPath>,
    needs_packing: bool,
    access_widening_pending: bool,
}

/// Published commit-chain coordinates for the staged transaction.
#[doc(hidden)]
#[derive(Debug, Clone)]
pub struct CommitChain {
    sequence: u64,
    commit_root_offset: u64,
    commit_auth_offset: u64,
    commit_auth_digest: [u8; 32],
}

/// Coordinates of the redundant key-directory pages.
#[derive(Debug, Clone, Copy)]
struct KeyDirectoryCopies {
    physical_len: u64,
    primary_offset: u64,
    mirror_offset: u64,
    generation: u64,
    dirty: bool,
}

impl KeyDirectoryCopies {
    fn offsets(self) -> [u64; 2] {
        [self.primary_offset, self.mirror_offset]
    }

    fn clear(&mut self) {
        self.physical_len = 0;
        self.primary_offset = 0;
        self.mirror_offset = 0;
        self.dirty = false;
    }

    fn publish(&mut self, offsets: [u64; 2]) {
        self.primary_offset = offsets[0];
        self.mirror_offset = offsets[1];
        self.dirty = false;
    }
}

impl std::ops::Deref for StagedLockboxState {
    type Target = CommitChain;

    fn deref(&self) -> &Self::Target {
        &self.commit_chain
    }
}

impl std::ops::DerefMut for StagedLockboxState {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.commit_chain
    }
}

impl<State> std::ops::Deref for Lockbox<State> {
    type Target = StagedLockboxState;

    fn deref(&self) -> &Self::Target {
        &self.staged
    }
}

impl<State> std::ops::DerefMut for Lockbox<State> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.staged
    }
}

impl<State> Lockbox<State> {
    /// Return the archive's persisted encryption, signing, and compression choices.
    pub fn format_options(&self) -> crate::archive_reader::LockboxFormatOptions {
        self.format_mode.options()
    }

    /// Native format version. Legacy archives and raw migration constructors may use version 2.
    pub fn format_version(&self) -> u16 {
        crate::archive_reader::LOCKBOX_FORMAT_VERSION
    }

    /// Export the native mode word for the authenticated migration artifact.
    #[cfg(feature = "migration")]
    #[doc(hidden)]
    pub fn export_migration_format_mode(&self) -> u16 {
        self.format_mode.0
    }

    pub(crate) fn set_creation_format(
        &mut self,
        mode: crate::archive_reader::creation_options::FormatMode,
    ) {
        self.format_mode = mode;
        self.page_manager.borrow_mut().set_format(mode);
    }
    pub(crate) fn require_clean_transaction(&self) -> Result<()> {
        if let Some(reason) = &self.poisoned {
            return Err(Error::InvalidOperation(format!(
                "lockbox has an unresolved failed write: {reason}"
            )));
        }
        if let Some(status) = self.transaction_recovery_status() {
            return Err(Error::RecoveryRequired {
                transaction_sequence: status.transaction_sequence,
                range_count: status.range_count,
                completed_ranges: status.completed_ranges,
                page_count: status.page_count,
                completed_pages: status.completed_pages,
                total_bytes: status.total_bytes,
                completed_bytes: status.completed_bytes,
            });
        }
        Ok(())
    }

    #[cfg(test)]
    pub(crate) fn page_len_at(&self, offset: u64) -> Result<u64> {
        let header = self
            .storage
            .read_at(offset, crate::archive_reader::page::PAGE_HEADER_LEN)?;
        if header.get(0..8) != Some(crate::archive_reader::page::PAGE_MAGIC.as_slice()) {
            return Err(Error::CorruptRecord);
        }
        self.read_page(offset)?; // Authenticate the extent before using it for retirement.
        Ok(crate::archive_reader::page::physical_page_size_from_page_slice(&header)? as u64)
    }

    pub(crate) fn require_clean_access_widening(&self) -> Result<()> {
        if self.format_mode.plaintext() {
            return Err(Error::InvalidOperation(
                "unencrypted lockboxes do not have decryption access slots".into(),
            ));
        }
        self.require_clean_transaction()?;
        if self.sequence == 0 && self.commit_root_offset == 0 {
            return Ok(());
        }
        if self.key_directory.dirty
            || !self.toc_tree.dirty_keys.is_empty()
            || self.dirty_variables
            || self.forms.dirty
            || self.has_dirty_pages()
            || !self.pending_redactions.is_empty()
            || !self.redacted_free_slots.is_empty()
            || !self.pending_small_files.is_empty()
            || !self.pending_symlinks.is_empty()
            || self.needs_packing
        {
            return Err(Error::InvalidOperation(
                "adding a recipient requires a clean, sealed archive and a separate transaction"
                    .to_string(),
            ));
        }
        Ok(())
    }

    /// Report durable redaction cleanup required by the published transaction.
    pub fn transaction_recovery_status(&self) -> Option<TransactionRecoveryStatus> {
        if !self.preparing
            && self.trim_origin_len != 0
            && self.storage.len().unwrap_or(u64::MAX) > self.transaction_start_len
        {
            return Some(TransactionRecoveryStatus {
                transaction_sequence: self.published_sequence,
                cleanup_sequence: self.cleanup_sequence,
                phase: TransactionRecoveryPhase::Truncate,
                range_count: 1,
                completed_ranges: 0,
                page_count: 1,
                completed_pages: 0,
                total_bytes: self.trim_origin_len - self.transaction_start_len,
                completed_bytes: 0,
            });
        }
        if self.rollback_required {
            let slots = self.free_space.slots_by_offset();
            return Some(TransactionRecoveryStatus {
                transaction_sequence: self.published_sequence,
                cleanup_sequence: self.cleanup_sequence,
                phase: TransactionRecoveryPhase::Rollback,
                range_count: slots.len() as u32 + 1,
                completed_ranges: self.cleanup_completed_ranges,
                page_count: slots.len() as u32 + 1,
                completed_pages: self.cleanup_completed_ranges,
                total_bytes: slots
                    .iter()
                    .fold(0u64, |total, slot| total.saturating_add(slot.len))
                    .saturating_add(
                        self.storage
                            .len()
                            .ok()
                            .and_then(|len| len.checked_sub(self.transaction_start_len))
                            .unwrap_or(0),
                    ),
                completed_bytes: self.cleanup_completed_bytes,
            });
        }
        (self.cleanup_sequence < self.published_sequence && self.redaction_manifest_offset != 0)
            .then_some(TransactionRecoveryStatus {
                transaction_sequence: self.published_sequence,
                cleanup_sequence: self.cleanup_sequence,
                phase: TransactionRecoveryPhase::Cleanup,
                range_count: self.redaction_range_count,
                completed_ranges: self.cleanup_completed_ranges,
                page_count: self.redaction_range_count.div_ceil(
                    crate::archive_reader::file_format::redaction_manifest::RANGES_PER_PAGE as u32,
                ),
                completed_pages: self.cleanup_completed_pages,
                total_bytes: self.redaction_total_bytes,
                completed_bytes: self.cleanup_completed_bytes,
            })
    }

    fn read_redaction_manifest_page_at(
        &self,
        offset: u64,
        commitment: crate::archive_reader::file_format::page_commitment::PageCommitment,
    ) -> Result<RedactionManifestPage> {
        let decoded = self.with_authenticated_page(offset, commitment, |page| Ok(page.clone()))?;
        if decoded.sequence != self.sequence {
            return Err(Error::CorruptRecord);
        }
        let Some(object) = decoded
            .objects
            .iter()
            .find(|object| object.kind == PageObjectKind::RedactionManifest)
        else {
            return Err(Error::CorruptRecord);
        };
        let page = object.with_payload(decode_redaction_manifest_page)??;
        if page.transaction_sequence != self.sequence
            || page.total_range_count != self.redaction_range_count
        {
            return Err(Error::CorruptRecord);
        }
        Ok(page)
    }

    pub(crate) fn try_clone(&self) -> Result<Self> {
        Ok(Self {
            format_mode: self.format_mode,
            storage: self.storage.clone(),
            key: self.key.try_clone()?,
            staged: self.staged.clone(),
            lockbox_id: self.lockbox_id,
            read_only: self.read_only,
            owner_signing_key: self
                .owner_signing_key
                .as_ref()
                .map(OwnerSigningKeyPair::try_clone)
                .transpose()?,
            page_manager: RefCell::new(self.page_manager.borrow().clone()),
            compression_frame_cache: RefCell::new(CompressionFrameCache::default()),
            import_stats: RefCell::new(ImportStats::default()),
            workload_profile: self.workload_profile,
            worker_policy: self.worker_policy,
            transaction_start_len: self.transaction_start_len,
            trim_origin_len: self.trim_origin_len,
            preparing: self.preparing,
            rollback_required: self.rollback_required,
            state: PhantomData,
        })
    }

    pub(crate) fn into_state<T>(self) -> Lockbox<T> {
        let Lockbox {
            format_mode,
            storage,
            key,
            staged,
            lockbox_id,
            read_only,
            owner_signing_key,
            page_manager,
            compression_frame_cache,
            import_stats,
            workload_profile,
            worker_policy,
            transaction_start_len,
            trim_origin_len,
            preparing,
            rollback_required,
            state: _,
        } = self;
        Lockbox {
            format_mode,
            storage,
            key,
            staged,
            lockbox_id,
            read_only,
            owner_signing_key,
            page_manager,
            compression_frame_cache,
            import_stats,
            workload_profile,
            worker_policy,
            transaction_start_len,
            trim_origin_len,
            preparing,
            rollback_required,
            state: PhantomData,
        }
    }
}

impl Lockbox<Writable> {
    /// Consumes an opened lockbox and removes its write capability and signer.
    pub fn into_read_only(mut self) -> Lockbox<ReadOnly> {
        self.owner_signing_key = None;
        self.mark_read_only();
        self.into_state()
    }

    pub(crate) fn complete_pending_transaction_cleanup(&mut self) -> Result<bool> {
        let Some(status) = self.transaction_recovery_status() else {
            return Ok(self.trim_free_tail()? != 0);
        };
        if self.rollback_required {
            return self.rollback_preparation_controlled(|_| {
                crate::archive_reader::TransactionRecoveryControl::Continue
            });
        }
        // A write-capable open returns this same handle. Once cleanup is
        // durably published it must adopt the post-cleanup free index, just as
        // a subsequent fresh open would; otherwise erased ranges remain
        // unaccounted in RAM and unavailable for reuse until another reopen.
        let reclaimed = if status.phase == TransactionRecoveryPhase::Cleanup {
            Some(self.read_free_index_slots(
                self.post_cleanup_free_index_offset,
                self.post_cleanup_free_index_commitment,
                0,
            )?)
        } else {
            None
        };
        self.cleanup_published_redactions(|_| {})?;
        self.publish_transaction_header(self.sequence)?;
        if let Some(slots) = reclaimed {
            self.free_space.replace_slots(slots);
            self.free_index_offset = self.post_cleanup_free_index_offset;
            self.free_index_commitment = self.post_cleanup_free_index_commitment;
        }
        Ok(true)
    }

    pub(crate) fn cleanup_published_redactions(
        &mut self,
        mut progress: impl FnMut(TransactionRecoveryProgress),
    ) -> Result<()> {
        self.cleanup_published_redactions_controlled(|update| {
            progress(update);
            crate::archive_reader::TransactionRecoveryControl::Continue
        })?;
        Ok(())
    }

    pub(crate) fn cleanup_published_redactions_controlled(
        &mut self,
        mut progress: impl FnMut(
            TransactionRecoveryProgress,
        ) -> crate::archive_reader::TransactionRecoveryControl,
    ) -> Result<bool> {
        if self
            .transaction_recovery_status()
            .is_some_and(|s| s.phase == TransactionRecoveryPhase::Truncate)
        {
            return self.finish_tail_truncation(progress);
        }
        if self.rollback_required {
            return self.rollback_preparation_controlled(progress);
        }
        let Some(status) = self.transaction_recovery_status() else {
            return Ok(true);
        };
        if self.post_cleanup_free_index_offset == 0 {
            return Err(Error::CorruptRecord);
        }
        let post_cleanup_slots = self.read_free_index_slots(
            self.post_cleanup_free_index_offset,
            self.post_cleanup_free_index_commitment,
            0,
        )?;
        self.validate_cleanup_free_slots(&post_cleanup_slots)?;
        let mut post_cleanup_space = FreeSpace::default();
        post_cleanup_space.replace_slots(post_cleanup_slots);
        let storage_len = self.storage.len()?;
        // Losing one header slot during cleanup must not revive preparation
        // against base metadata that this published commit is about to erase.
        self.publish_transaction_header(self.cleanup_sequence)?;
        self.publish_transaction_header(self.cleanup_sequence)?;
        let zeroes = [0u8; 64 * 1024];
        let mut offset = self.redaction_manifest_offset;
        let mut commitment = self.redaction_manifest_commitment;
        let mut completed_ranges = 0u32;
        let mut completed_bytes = 0u64;
        let mut manifest_pages = 0usize;
        while offset != 0 {
            manifest_pages += 1;
            if manifest_pages
                > crate::archive_reader::file_format::redaction_manifest::MAX_REDACTION_PAGES
            {
                return Err(Error::CorruptRecord);
            }
            let page = self.read_redaction_manifest_page_at(offset, commitment)?;
            let skip_page = manifest_pages <= status.completed_pages as usize;
            for range in &page.ranges {
                if self.free_space.overlaps(*range) || !post_cleanup_space.contains(*range) {
                    return Err(Error::CorruptRecord);
                }
                let end = range
                    .offset
                    .checked_add(range.len)
                    .filter(|end| *end <= storage_len && range.offset >= HEADER_LEN as u64)
                    .ok_or(Error::CorruptRecord)?;
                // Invalidate before any erase, including resumed/skipped ranges:
                // reads and future allocations must not see retired page images.
                self.page_manager
                    .borrow_mut()
                    .invalidate_clean_range(range.offset, range.len)?;
                if !skip_page {
                    let mut cursor = range.offset;
                    while cursor < end {
                        let len = usize::try_from((end - cursor).min(zeroes.len() as u64))
                            .map_err(|_| Error::CorruptRecord)?;
                        self.storage.write_at(cursor, &zeroes[..len])?;
                        cursor += len as u64;
                    }
                }
                completed_ranges = completed_ranges
                    .checked_add(1)
                    .ok_or(Error::CorruptRecord)?;
                completed_bytes = completed_bytes
                    .checked_add(range.len)
                    .ok_or(Error::CorruptRecord)?;
                if completed_ranges > status.range_count || completed_bytes > status.total_bytes {
                    return Err(Error::CorruptRecord);
                }
                if completed_bytes
                    > crate::archive_reader::file_format::redaction_manifest::MAX_REDACTION_TOTAL_BYTES
                {
                    return Err(Error::CorruptRecord);
                }
            }
            offset = page.next_page_offset;
            commitment = page.next_page_commitment;
            if skip_page {
                if manifest_pages == status.completed_pages as usize
                    && (completed_ranges != status.completed_ranges
                        || completed_bytes != status.completed_bytes)
                {
                    return Err(Error::CorruptHeader);
                }
                continue;
            }
            self.storage.sync()?;
            self.cleanup_completed_ranges = completed_ranges;
            self.cleanup_completed_pages = manifest_pages as u32;
            self.cleanup_completed_bytes = completed_bytes;
            self.publish_transaction_header(self.cleanup_sequence)?;
            let control = progress(TransactionRecoveryProgress {
                phase: TransactionRecoveryPhase::Cleanup,
                completed_ranges,
                total_ranges: status.range_count,
                completed_pages: self.cleanup_completed_pages,
                total_pages: status.page_count,
                completed_bytes,
                total_bytes: status.total_bytes,
            });
            if control == crate::archive_reader::TransactionRecoveryControl::Cancel {
                return Ok(false);
            }
        }
        if completed_ranges != status.range_count
            || completed_bytes != status.total_bytes
            || manifest_pages != status.page_count as usize
        {
            return Err(Error::CorruptRecord);
        }
        Ok(true)
    }

    #[cfg(any(test, feature = "bindings", feature = "migration"))]
    /// Creates an uncommitted, in-memory lockbox from a raw content key.
    ///
    /// This low-level constructor is intended for language bindings and format
    /// migrations. Prefer [`Lockbox::create_in_memory`] in application code so
    /// the key is wrapped in an access slot before the lockbox is shared.
    pub fn create(key: impl AsRef<[u8]>) -> Self {
        Self::create_with_options(key, LockboxOptions::default())
    }

    #[cfg(any(test, feature = "bindings", feature = "migration"))]
    /// Creates an uncommitted in-memory lockbox with runtime tuning options.
    ///
    /// The raw content key is copied into secure memory. The returned lockbox
    /// has no key slot until one is explicitly added.
    pub fn create_with_options(key: impl AsRef<[u8]>, options: LockboxOptions) -> Self {
        Self::create_with_lockbox_id_and_options(
            key,
            LockboxId::new_random().expect("system random source failed"),
            options,
        )
    }

    #[cfg(any(test, feature = "bindings", feature = "migration"))]
    /// Creates an uncommitted in-memory lockbox with a caller-supplied id.
    ///
    /// This is primarily useful to preserve identity during a migration.
    pub fn create_with_lockbox_id(key: impl AsRef<[u8]>, lockbox_id: LockboxId) -> Self {
        Self::create_with_lockbox_id_and_options(key, lockbox_id, LockboxOptions::default())
    }

    #[cfg(any(test, feature = "bindings", feature = "migration"))]
    /// Creates an uncommitted in-memory lockbox with a supplied id and options.
    ///
    /// This is the most configurable raw-key constructor used by bindings and
    /// migrations. Call [`Lockbox::commit`] before serializing the result.
    pub fn create_with_lockbox_id_and_options(
        key: impl AsRef<[u8]>,
        lockbox_id: LockboxId,
        options: LockboxOptions,
    ) -> Self {
        let key = SecretVec::try_from_slice(key.as_ref())
            .expect("secure allocation failed while creating lockbox");
        let mut lockbox = Self::create_with_secret_key_and_options(key, lockbox_id, options);
        lockbox.set_creation_format(crate::archive_reader::creation_options::FormatMode::new(
            crate::archive_reader::LockboxFormatOptions {
                encryption: crate::archive_reader::EncryptionMode::ChaCha20Poly1305,
                signing: crate::archive_reader::SigningMode::Owner,
                compression: crate::archive_reader::Compression::default(),
                size_padding: crate::archive_reader::SizePadding::default(),
            },
        ));
        lockbox.set_owner_signing_key(
            OwnerSigningKeyPair::generate().expect("system random source failed"),
        );
        lockbox
    }

    pub(crate) fn create_with_secret_key_and_options(
        key: SecretVec,
        lockbox_id: LockboxId,
        options: LockboxOptions,
    ) -> Self {
        let bytes =
            crate::archive_reader::file_format::current_header::authenticated_initial_header(
                lockbox_id, &key,
            )
            .expect("secure key access failed while authenticating initial lockbox");
        Self {
            format_mode: Default::default(),
            storage: StorageBackend::memory(bytes),
            key,
            staged: StagedLockboxState {
                control_reservations: Default::default(),
                commit_chain: CommitChain {
                    sequence: 0,
                    commit_root_offset: 0,
                    commit_auth_offset: 0,
                    commit_auth_digest: [0; 32],
                },
                published_sequence: 0,
                header_slot: 0,
                header_generation: 1,
                cleanup_sequence: 0,
                cleanup_completed_ranges: 0,
                cleanup_completed_pages: 0,
                cleanup_completed_bytes: 0,
                toc_tree: PersistedBTree::default(),
                toc_root_commitment: Default::default(),
                variable_root_offset: 0,
                variable_root_commitment: Default::default(),
                form_root_commitment: Default::default(),
                free_index_offset: 0,
                free_index_commitment: Default::default(),
                post_cleanup_free_index_offset: 0,
                post_cleanup_free_index_commitment: Default::default(),
                redaction_manifest_offset: 0,
                redaction_manifest_commitment: Default::default(),
                redaction_range_count: 0,
                redaction_total_bytes: 0,
                key_directory: KeyDirectoryCopies {
                    physical_len: 0,
                    primary_offset: 0,
                    mirror_offset: 0,
                    generation: 0,
                    dirty: false,
                },
                poisoned: None,
                key_slots: Vec::new(),
                toc_entries: BTreeMap::new(),
                variables: RefCell::new(Some(BTreeMap::new())),
                variable_root: None,
                variable_leaves: Vec::new(),
                dirty_variables: false,
                forms: FormStore::loaded(),
                free_space: FreeSpace::default(),
                record_ref_counts: std::collections::HashMap::with_hasher(
                    FastBuildHasher::default(),
                ),
                pending_redactions: BTreeMap::new(),
                pending_redaction_object_count: 0,
                redacted_free_slots: Vec::new(),
                pending_small_files: BTreeMap::new(),
                pending_small_file_bytes: 0,
                pending_symlinks: BTreeMap::new(),
                mirror_mutation_root: None,
                needs_packing: false,
                access_widening_pending: false,
            },
            lockbox_id,
            read_only: false,
            owner_signing_key: None,
            page_manager: RefCell::new(PageCache::with_profile(
                options.cache_limit,
                Default::default(),
                options.workload_profile,
            )),
            compression_frame_cache: RefCell::new(CompressionFrameCache::default()),
            import_stats: RefCell::new(ImportStats::default()),
            workload_profile: options.workload_profile,
            worker_policy: options.worker_policy,
            transaction_start_len: HEADER_LEN as u64,
            trim_origin_len: 0,
            preparing: false,
            rollback_required: false,
            state: PhantomData,
        }
    }

    #[cfg(any(test, feature = "bindings"))]
    /// Opens in-memory lockbox bytes for writing with a raw content key.
    ///
    /// Integrity and format validation are performed before the lockbox is
    /// returned. Prefer password or contact-key opening in application code.
    pub fn open_bytes_with_key(bytes: Vec<u8>, key: impl AsRef<[u8]>) -> Result<Self> {
        Self::open_bytes_with_key_options(bytes, key, LockboxOptions::default())
    }

    #[cfg(any(test, feature = "bindings"))]
    /// Opens in-memory lockbox bytes with a raw key and runtime tuning options.
    ///
    /// The returned lockbox owns the archive bytes and a secure copy of the
    /// content key. It remains read-only until the established owner signing
    /// key is attached with [`Lockbox::set_owner_signing_key`].
    pub fn open_bytes_with_key_options(
        bytes: Vec<u8>,
        key: impl AsRef<[u8]>,
        options: LockboxOptions,
    ) -> Result<Self> {
        let mut lockbox = Self::open_storage(StorageBackend::memory(bytes), key, options)?;
        lockbox.mark_read_only();
        Ok(lockbox)
    }

    #[cfg(any(test, feature = "bindings"))]
    pub(crate) fn open_storage(
        storage: StorageBackend,
        key: impl AsRef<[u8]>,
        options: LockboxOptions,
    ) -> Result<Self> {
        let key = SecretVec::try_from_slice(key.as_ref())?;
        Self::open_storage_with_secret_key(storage, key, options)
    }

    pub(crate) fn open_storage_with_secret_key(
        storage: StorageBackend,
        key: SecretVec,
        options: LockboxOptions,
    ) -> Result<Self> {
        Self::open_storage_with_secret_key_mode(storage, key, options, false)
    }

    pub(crate) fn open_storage_with_secret_key_mode(
        storage: StorageBackend,
        key: SecretVec,
        options: LockboxOptions,
        allow_recovery: bool,
    ) -> Result<Self> {
        Self::open_storage_with_secret_key_mode_and_backup(
            storage,
            key,
            options,
            allow_recovery,
            None,
        )
    }

    pub(crate) fn open_storage_with_secret_key_mode_and_backup(
        storage: StorageBackend,
        key: SecretVec,
        options: LockboxOptions,
        allow_recovery: bool,
        backup: Option<&[u8]>,
    ) -> Result<Self> {
        let backup = backup
            .map(crate::archive_reader::key_directory::read_key_directory_backup)
            .transpose()?;
        let header = storage.read_at(0, HEADER_LEN)?;
        let parsed_header = read_header(&header)?;
        let format_mode = parsed_header.format_mode;
        let header_result = Ok::<_, Error>(parsed_header);
        let scanned_key_directory: Option<DecodedKeyDirectory> = backup;
        let (
            header_root_offset,
            header_auth_offset,
            sequence,
            header_slot,
            header_generation,
            cleanup_sequence,
            cleanup_completed_ranges,
            cleanup_completed_pages,
            cleanup_completed_bytes,
            header_metadata_auth_tag,
            header_key_directory_offset,
            header_key_directory_mirror_offset,
            lockbox_id,
        ) = match header_result {
            Ok(header) => (
                header.commit_root_offset,
                header.commit_auth_offset,
                header.sequence,
                header.slot_index,
                header.generation,
                header.cleanup_sequence,
                header.cleanup_completed_ranges,
                header.cleanup_completed_pages,
                header.cleanup_completed_bytes,
                header.metadata_auth_tag,
                header.key_directory_offset,
                header.key_directory_mirror_offset,
                header.lockbox_id,
            ),
            Err(error) => return Err(error),
        };
        if (header_root_offset == 0) != (header_auth_offset == 0)
            || (sequence == 0) != (header_root_offset == 0)
            || (sequence == 0
                && (header_key_directory_offset != 0 || header_key_directory_mirror_offset != 0))
        {
            return Err(Error::CorruptHeader);
        }
        // Untrusted sequence/preparation fields must never disable authentication.
        // This includes genuine empty archives before their first commit.
        {
            let publication = crate::archive_reader::file_format::header_v2::Publication {
                sealed_len: parsed_header.sealed_len,
                trim_origin_len: parsed_header.trim_origin_len,
                preparing: parsed_header.preparing,
                format_mode,
                generation: header_generation,
                commit_root_offset: header_root_offset,
                sequence,
                key_directory_offset: header_key_directory_offset,
                key_directory_mirror_offset: header_key_directory_mirror_offset,
                lockbox_id,
                commit_auth_offset: header_auth_offset,
                cleanup_sequence,
                cleanup_completed_ranges,
                cleanup_completed_pages,
                cleanup_completed_bytes,
                metadata_auth_tag: header_metadata_auth_tag,
            };
            let message =
                crate::archive_reader::file_format::header_v2::metadata_auth_message(publication);
            let expected = key.with_bytes(|key| {
                crate::archive_reader::crypto::metadata_auth_tag(key, &message)
            })?;
            if expected != header_metadata_auth_tag {
                return Err(Error::CorruptHeader);
            }
        }
        let transaction_start_len = parsed_header.sealed_len;
        if transaction_start_len < HEADER_LEN as u64 || transaction_start_len > storage.len()? {
            return Err(Error::CorruptHeader);
        }
        if (parsed_header.trim_origin_len != 0
            && parsed_header.trim_origin_len <= transaction_start_len)
            || (!parsed_header.preparing
                && storage.len()? != transaction_start_len
                && (parsed_header.trim_origin_len == 0
                    || storage.len()? > parsed_header.trim_origin_len))
        {
            return Err(Error::CorruptHeader);
        }
        let mut lockbox = Self {
            format_mode,
            storage,
            key,
            staged: StagedLockboxState {
                control_reservations: Default::default(),
                commit_chain: CommitChain {
                    sequence,
                    commit_root_offset: 0,
                    commit_auth_offset: 0,
                    commit_auth_digest: [0; 32],
                },
                published_sequence: sequence,
                header_slot,
                header_generation,
                cleanup_sequence,
                cleanup_completed_ranges,
                cleanup_completed_pages,
                cleanup_completed_bytes,
                toc_tree: PersistedBTree::default(),
                toc_root_commitment: Default::default(),
                variable_root_offset: 0,
                variable_root_commitment: Default::default(),
                form_root_commitment: Default::default(),
                free_index_offset: 0,
                free_index_commitment: Default::default(),
                post_cleanup_free_index_offset: 0,
                post_cleanup_free_index_commitment: Default::default(),
                redaction_manifest_offset: 0,
                redaction_manifest_commitment: Default::default(),
                redaction_range_count: 0,
                redaction_total_bytes: 0,
                key_directory: KeyDirectoryCopies {
                    physical_len: 0,
                    primary_offset: header_key_directory_offset,
                    mirror_offset: header_key_directory_mirror_offset,
                    generation: 0,
                    dirty: false,
                },
                poisoned: None,
                key_slots: Vec::new(),
                toc_entries: BTreeMap::new(),
                variables: RefCell::new(None),
                variable_root: None,
                variable_leaves: Vec::new(),
                dirty_variables: false,
                forms: FormStore::unloaded(),
                free_space: FreeSpace::default(),
                record_ref_counts: std::collections::HashMap::with_hasher(
                    FastBuildHasher::default(),
                ),
                pending_redactions: BTreeMap::new(),
                pending_redaction_object_count: 0,
                redacted_free_slots: Vec::new(),
                pending_small_files: BTreeMap::new(),
                pending_small_file_bytes: 0,
                pending_symlinks: BTreeMap::new(),
                mirror_mutation_root: None,
                needs_packing: false,
                access_widening_pending: false,
            },
            lockbox_id,
            read_only: false,
            owner_signing_key: None,
            page_manager: RefCell::new(PageCache::with_profile(
                options.cache_limit,
                format_mode,
                options.workload_profile,
            )),
            compression_frame_cache: RefCell::new(CompressionFrameCache::default()),
            import_stats: RefCell::new(ImportStats::default()),
            workload_profile: options.workload_profile,
            worker_policy: options.worker_policy,
            transaction_start_len,
            trim_origin_len: parsed_header.trim_origin_len,
            preparing: parsed_header.preparing,
            rollback_required: parsed_header.preparing,
            state: PhantomData,
        };

        let mut toc_root_offset = header_root_offset;
        let mut access_digest = None;
        if header_auth_offset > 0 {
            let Some((auth_offset, auth_digest, auth, commit_root)) =
                lockbox.find_valid_commit_from_auth_chain(header_auth_offset)?
            else {
                return Err(Error::CorruptRecord);
            };
            if auth_offset != header_auth_offset
                || auth.commit_root_offset != header_root_offset
                || commit_root.sequence != sequence
            {
                return Err(Error::CorruptRecord);
            }
            lockbox.commit_auth_offset = auth_offset;
            lockbox.commit_auth_digest = auth_digest;
            lockbox.commit_root_offset = auth.commit_root_offset;
            lockbox.sequence = commit_root.sequence;
            lockbox.key_directory.primary_offset = commit_root.key_directory_offset;
            lockbox.key_directory.mirror_offset = commit_root.key_directory_mirror_offset;
            lockbox.key_directory.generation = commit_root.key_directory_generation;
            access_digest = Some(commit_root.key_directory_digest);
            lockbox.free_index_offset = commit_root.free_index_root_offset;
            lockbox.free_index_commitment = commit_root.free_index_root_commitment;
            lockbox.post_cleanup_free_index_offset =
                commit_root.post_cleanup_free_index_root_offset;
            lockbox.post_cleanup_free_index_commitment =
                commit_root.post_cleanup_free_index_root_commitment;
            lockbox.redaction_manifest_offset = commit_root.redaction_manifest_offset;
            lockbox.redaction_manifest_commitment = commit_root.redaction_manifest_commitment;
            lockbox.redaction_range_count = commit_root
                .redaction_range_count
                .try_into()
                .map_err(|_| Error::CorruptRecord)?;
            lockbox.redaction_total_bytes = commit_root.redaction_total_bytes;
            lockbox.variable_root_offset = commit_root.variable_root_offset;
            lockbox.variable_root_commitment = commit_root.variable_root_commitment;
            lockbox.forms.tree.root_offset = commit_root.form_root_offset;
            lockbox.form_root_commitment = commit_root.form_root_commitment;
            toc_root_offset = commit_root.toc_root_offset;
            lockbox.toc_root_commitment = commit_root.toc_root_commitment;
        }
        let mut restored_backup = false;
        if let Some(directory) =
            lockbox.read_best_key_directory(scanned_key_directory.as_ref(), access_digest)?
        {
            // Backup acceptance is authenticated below, and opening never writes
            // repaired pages. A writable caller publishes them in its next commit.
            restored_backup = directory.offset == 0;
            lockbox.key_directory.generation = directory.generation;
            lockbox.key_directory.physical_len =
                crate::archive_reader::page::canonical_control_page_len(
                    crate::archive_reader::key_directory::encode_key_directory(
                        &directory.slots,
                        directory.lockbox_id,
                        directory.generation,
                        0,
                    )?
                    .len(),
                    PageObjectKind::KeyDirectory,
                    format_mode,
                )?;
            lockbox.key_slots = directory.slots;
        }
        if format_mode.plaintext() && !lockbox.key_slots.is_empty() {
            return Err(Error::CorruptRecord);
        }

        if toc_root_offset > 0 {
            let (toc_entries, root, leaves) = lockbox.decode_toc_btree(toc_root_offset)?;
            lockbox.toc_tree.root_offset = toc_root_offset;
            lockbox.toc_entries = toc_entries;
            lockbox.toc_tree.root = Some(root);
            lockbox.toc_tree.leaves = leaves;
            lockbox.rebuild_record_ref_counts();
            let total_cleanup_pages = lockbox.redaction_range_count.div_ceil(
                crate::archive_reader::file_format::redaction_manifest::RANGES_PER_PAGE as u32,
            );
            if !lockbox.preparing
                && (lockbox.cleanup_sequence > lockbox.sequence
                    || lockbox.cleanup_completed_ranges > lockbox.redaction_range_count
                    || lockbox.cleanup_completed_pages > total_cleanup_pages
                    || lockbox.cleanup_completed_bytes > lockbox.redaction_total_bytes
                    || (lockbox.cleanup_completed_pages == 0
                        && (lockbox.cleanup_completed_ranges != 0
                            || lockbox.cleanup_completed_bytes != 0)))
            {
                return Err(Error::CorruptHeader);
            }
            if lockbox.cleanup_sequence >= lockbox.sequence
                && lockbox.post_cleanup_free_index_offset != 0
            {
                lockbox.free_index_offset = lockbox.post_cleanup_free_index_offset;
                lockbox.free_index_commitment = lockbox.post_cleanup_free_index_commitment;
            }
            if lockbox.free_index_offset > 0 {
                let slots = lockbox.read_free_index_slots(
                    lockbox.free_index_offset,
                    lockbox.free_index_commitment,
                    0,
                )?;
                let slots = lockbox.clip_trimmed_free_slots(slots)?;
                let mut end = HEADER_LEN as u64;
                for slot in &slots {
                    if slot.len == 0 || slot.offset < end {
                        return Err(Error::CorruptRecord);
                    }
                    end = slot
                        .offset
                        .checked_add(slot.len)
                        .filter(|end| *end <= lockbox.transaction_start_len)
                        .ok_or(Error::CorruptRecord)?;
                }
                lockbox.free_space.replace_slots(slots);
            } else {
                lockbox.rebuild_free_slots_from_toc();
            }
            if lockbox.cleanup_sequence >= lockbox.sequence {
                lockbox.validate_base_reservations()?;
            }
            if !allow_recovery {
                if let Some(status) = lockbox.transaction_recovery_status() {
                    return Err(Error::RecoveryRequired {
                        transaction_sequence: status.transaction_sequence,
                        range_count: status.range_count,
                        completed_ranges: status.completed_ranges,
                        page_count: status.page_count,
                        completed_pages: status.completed_pages,
                        total_bytes: status.total_bytes,
                        completed_bytes: status.completed_bytes,
                    });
                }
            }
            if restored_backup && allow_recovery {
                lockbox.mark_key_directory_dirty();
            }
            Ok(lockbox)
        } else {
            if !allow_recovery && lockbox.rollback_required {
                lockbox.require_clean_transaction()?;
            }
            if restored_backup && allow_recovery {
                lockbox.mark_key_directory_dirty();
            }
            Ok(lockbox)
        }
    }
}

impl Lockbox {
    /// Inspect public lockbox metadata without decrypting stored contents.
    ///
    /// This reads the lockbox header and key directory only. It does not open
    /// file contents and does not require a password, contact private key, or
    /// cached content key.
    pub fn inspect_file(path: impl AsRef<Path>) -> Result<LockboxFileInspection> {
        let storage = StorageBackend::file(path.as_ref())?;
        let header = storage.read_at(0, HEADER_LEN)?;
        let header_result = read_header(&header);
        let directories = key_directory_candidates::KeyDirectoryCandidates::from_storage(&storage)
            .map(key_directory_candidates::KeyDirectoryCandidates::into_ranked)
            .unwrap_or_default();

        if let Ok(header) = header_result {
            let matching_directories = directories
                .into_iter()
                .filter(|directory| directory.lockbox_id == header.lockbox_id)
                .collect::<Vec<_>>();
            let best = matching_directories.first();
            return Ok(LockboxFileInspection {
                format_options: Some(header.format_mode.options()),
                lockbox_id: header.lockbox_id,
                header_readable: true,
                key_directory_generation: best.map(|directory| directory.generation).unwrap_or(0),
                key_directory_copy_count: matching_directories.len(),
                key_slots: best
                    .map(|directory| directory.slots.iter().map(KeySlot::info).collect())
                    .unwrap_or_default(),
                owner_signed: header.format_mode.signed() && header.commit_auth_offset != 0,
            });
        }

        let directories =
            key_directory_candidates::KeyDirectoryCandidates::from_storage(&storage)?.into_ranked();
        let Some(best) = directories.first() else {
            return Err(Error::CorruptHeader);
        };
        Ok(LockboxFileInspection {
            format_options: None,
            lockbox_id: best.lockbox_id,
            header_readable: false,
            key_directory_generation: best.generation,
            key_directory_copy_count: directories
                .iter()
                .filter(|directory| directory.lockbox_id == best.lockbox_id)
                .count(),
            key_slots: best.slots.iter().map(KeySlot::info).collect(),
            owner_signed: false,
        })
    }
}

impl<State> Lockbox<State> {
    /// Return the stable id embedded in this lockbox.
    pub fn lockbox_id(&self) -> LockboxId {
        self.lockbox_id
    }

    /// Return verified owner-signing metadata for this opened lockbox.
    pub fn owner_inspection(&self) -> Result<LockboxOwnerInspection> {
        if self.commit_auth_offset == 0 {
            return Ok(LockboxOwnerInspection {
                signed: false,
                fingerprint: None,
            });
        }
        let (auth, _) = self.read_and_verify_commit_auth_at(self.commit_auth_offset)?;
        if auth.signatures.is_empty() {
            return Ok(LockboxOwnerInspection {
                signed: false,
                fingerprint: None,
            });
        }
        Ok(LockboxOwnerInspection {
            signed: true,
            fingerprint: Some(owner_signature_fingerprint(&auth.signatures)?),
        })
    }

    /// Reports whether the verified commit signer matches this public key.
    ///
    /// # Errors
    /// Returns an error if the committed authentication record cannot be read
    /// or either hybrid signature fails verification.
    pub fn owner_signing_public_key_matches(
        &self,
        key: &crate::archive_reader::OwnerSigningPublicKey,
    ) -> Result<bool> {
        if self.commit_auth_offset == 0 {
            return Ok(false);
        }
        let (auth, _) = self.read_and_verify_commit_auth_at(self.commit_auth_offset)?;
        Ok(key.matches_signatures(&auth.signatures))
    }

    /// Reports whether `keypair` is the established signer of this lockbox.
    pub fn owner_signing_key_matches(&self, keypair: &OwnerSigningKeyPair) -> Result<bool> {
        if self.commit_auth_offset == 0 {
            return Ok(false);
        }
        let (auth, _) = self.read_and_verify_commit_auth_at(self.commit_auth_offset)?;
        Ok(commit_signatures_match_keypair(&auth.signatures, keypair))
    }

    pub(crate) fn mark_read_only(&mut self) {
        self.read_only = true;
    }

    /// Sets the owner signing key used to authenticate subsequent commits.
    ///
    /// The next commit records the public verification key and hybrid
    /// signatures. Opening that lockbox for later writes requires the same
    /// owner keypair.
    /// This does not enable signing on an archive created with [`crate::archive_reader::Signing::None`].
    pub fn set_owner_signing_key(&mut self, keypair: OwnerSigningKeyPair)
    where
        State: WritableLockboxState,
    {
        self.owner_signing_key = Some(keypair);
        self.read_only = self.storage.is_read_only();
    }

    /// Change the page/native-frame cache retention target.
    ///
    /// This is not a total-memory limit. Dirty pages and active shared owners
    /// remain valid; reducing the target does not flush or discard pending writes.
    /// Auto resolves using the current workload profile and platform defaults.
    /// Separate decoded-frame retention is reconciled with the selected policy.
    pub fn set_cache_limit(&mut self, limit: crate::archive_reader::CacheLimit) {
        {
            self.page_manager
                .borrow_mut()
                .set_cache_limit(limit, self.workload_profile);
        }
        self.trim_decoded_compression_frame_cache();
    }

    /// Set cache behavior tuned for the caller's expected access pattern.
    pub fn set_workload_profile(&mut self, profile: WorkloadProfile) {
        let previous = self.workload_profile;
        self.workload_profile = profile;
        self.page_manager.borrow_mut().set_workload_profile(profile);
        if !cfg!(target_arch = "wasm32")
            && matches!(
                self.page_manager.borrow().configured_limit(),
                crate::archive_reader::CacheLimit::Auto
            )
            && (matches!(previous, WorkloadProfile::ExtractMany)
                || matches!(profile, WorkloadProfile::ExtractMany))
        {
            self.trim_decoded_compression_frame_cache();
        }
    }

    /// Return the currently selected workload profile.
    pub fn workload_profile(&self) -> WorkloadProfile {
        self.workload_profile
    }

    /// Set the worker policy used for native page/frame preparation.
    pub fn set_worker_policy(&mut self, policy: WorkerPolicy) {
        self.worker_policy = policy;
    }

    /// Return the currently selected worker policy.
    pub fn worker_policy(&self) -> WorkerPolicy {
        self.worker_policy
    }

    pub(crate) fn worker_jobs(&self) -> usize {
        self.worker_policy.effective_jobs()
    }

    /// Reset import diagnostic counters.
    pub fn reset_import_stats(&self) {
        *self.import_stats.borrow_mut() = ImportStats::default();
    }

    /// Return cumulative import diagnostic counters for this handle.
    pub fn import_stats(&self) -> ImportStats {
        *self.import_stats.borrow()
    }

    pub(crate) fn add_host_stat_nanos(&self, nanos: u128) {
        self.import_stats.borrow_mut().host_stat_nanos += nanos;
    }

    pub(crate) fn add_host_read_nanos(&self, nanos: u128) {
        self.import_stats.borrow_mut().host_read_nanos += nanos;
    }

    pub(crate) fn add_frame_prepare_nanos(&self, nanos: u128) {
        self.import_stats.borrow_mut().frame_prepare_nanos += nanos;
    }

    pub(crate) fn add_page_write_nanos(&self, nanos: u128) {
        self.import_stats.borrow_mut().page_write_nanos += nanos;
    }

    pub(crate) fn should_discard_file_pages_after_flush(&self) -> bool {
        matches!(self.workload_profile, WorkloadProfile::BulkImport)
    }

    pub(crate) fn bytes(&self) -> Result<Vec<u8>> {
        self.storage.read_all()
    }

    fn read_best_key_directory(
        &self,
        backup: Option<&DecodedKeyDirectory>,
        expected_digest: Option<[u8; 32]>,
    ) -> Result<Option<DecodedKeyDirectory>> {
        let offsets = self.key_directory.offsets();
        let Some(expected) = expected_digest else {
            if offsets != [0, 0] {
                return Err(Error::CorruptRecord);
            }
            return Ok(None);
        };
        let mut accepted = Vec::new();
        for (copy_index, offset) in offsets.into_iter().enumerate() {
            if offset == 0 {
                continue;
            }
            let read = self.key.with_bytes(|key| {
                self.page_manager.borrow_mut().read_page_with_extent(
                    &self.storage,
                    offset,
                    self.lockbox_id,
                    PageSecurity::Normal,
                    PageReadKey::Normal(key),
                )
            })?;
            let Ok((page, extent)) = read else {
                continue;
            };
            let Ok(directory) =
                decode_key_directory_decoded_page(&page, offset, Some(self.lockbox_id))
            else {
                continue;
            };
            if directory.copy_index as usize != copy_index
                || directory.generation != self.key_directory.generation
            {
                continue;
            }
            if crate::archive_reader::key_directory::key_directory_digest(
                &directory.slots,
                directory.lockbox_id,
                directory.generation,
            )? != expected
            {
                continue;
            }
            let encoded = crate::archive_reader::key_directory::encode_key_directory(
                &directory.slots,
                directory.lockbox_id,
                directory.generation,
                directory.copy_index,
            )?;
            if extent
                != crate::archive_reader::page::canonical_control_page_len(
                    encoded.len(),
                    PageObjectKind::KeyDirectory,
                    self.format_mode,
                )?
            {
                continue;
            }
            accepted.push(directory);
        }
        if let Some(directory) = best_key_directory(accepted) {
            return Ok(Some(directory));
        }
        // The latest authenticated commit root, never the backup itself,
        // authorizes the access slots. Stale or unrelated backups cannot grant access.
        if let Some(directory) = backup {
            if directory.lockbox_id == self.lockbox_id
                && directory.generation == self.key_directory.generation
                && crate::archive_reader::key_directory::key_directory_digest(
                    &directory.slots,
                    directory.lockbox_id,
                    directory.generation,
                )? == expected
            {
                return Ok(Some(directory.clone()));
            }
        }
        if offsets == [0, 0]
            && crate::archive_reader::key_directory::key_directory_digest(
                &[],
                self.lockbox_id,
                self.key_directory.generation,
            )? == expected
        {
            return Ok(None);
        }
        Err(Error::CorruptRecord)
    }

    pub(crate) fn read_and_verify_commit_auth_at(
        &self,
        offset: u64,
    ) -> Result<(CommitAuth, [u8; 32])> {
        let payload = self.read_commit_auth_payload_at(offset)?;
        let digest = commit_auth_digest(&payload);
        let auth = decode_commit_auth(&payload)?;
        if auth.lockbox_id != self.lockbox_id {
            return Err(Error::CorruptRecord);
        }
        let message = commit_auth_message(&auth)?;
        if auth.flags != u64::from(self.format_mode.0) {
            return Err(Error::CorruptRecord);
        }
        if self.format_mode.signed() {
            verify_commit_signatures(&message, &auth.signatures)?;
        } else if !auth.signatures.is_empty() {
            return Err(Error::CorruptRecord);
        }
        Ok((auth, digest))
    }

    pub(crate) fn find_valid_commit_from_auth_chain(
        &self,
        mut offset: u64,
    ) -> Result<Option<CommitAuthChainResult>> {
        let mut expected_digest = None;
        let mut newer_signatures: Option<Vec<crate::archive_reader::commit_auth::CommitSignature>> =
            None;
        let mut candidate = None;
        while offset != 0 {
            let Ok((auth, digest)) = self.read_and_verify_commit_auth_at(offset) else {
                return Ok(None);
            };
            if let Some(expected) = expected_digest {
                if digest != expected {
                    return Ok(None);
                }
            }
            if let Some(signatures) = &newer_signatures {
                if self.format_mode.signed()
                    && !commit_signature_keys_match(&auth.signatures, signatures)
                {
                    return Ok(None);
                }
            }
            if candidate.is_none() {
                let root = self.read_verified_commit_root_from_auth(&auth)?;
                candidate = Some((offset, digest, auth.clone(), root));
            }
            if auth.previous_auth_offset == 0 {
                return Ok(candidate);
            }
            if auth.previous_auth_offset >= offset {
                return Err(Error::CorruptRecord);
            }
            expected_digest = Some(auth.previous_auth_digest);
            newer_signatures = Some(auth.signatures);
            offset = auth.previous_auth_offset;
        }
        Ok(candidate)
    }

    pub(crate) fn read_verified_commit_root_from_auth(
        &self,
        auth: &CommitAuth,
    ) -> Result<crate::archive_reader::commit_root::CommitRoot> {
        let payload = self.read_commit_root_payload_at(auth.commit_root_offset)?;
        if crate::archive_reader::crypto::strong_checksum(&payload) != auth.commit_root_digest {
            return Err(Error::CorruptRecord);
        }
        let root = decode_commit_root(&payload)?;
        if root.sequence != auth.sequence || root.flags != u64::from(self.format_mode.0) {
            return Err(Error::CorruptRecord);
        }
        Ok(root)
    }

    pub(crate) fn read_control_payload_at(
        &self,
        offset: u64,
        kind: PageObjectKind,
    ) -> Result<(Vec<u8>, u64)> {
        let (page, extent) = self.key.with_bytes(|key| {
            self.page_manager.borrow_mut().read_page_with_extent(
                &self.storage,
                offset,
                self.lockbox_id,
                PageSecurity::Normal,
                PageReadKey::Normal(key),
            )
        })??;
        crate::archive_reader::page::validate_control_model(&page, offset, kind)?;
        let object = &page.objects[0];
        let canonical = crate::archive_reader::page::canonical_control_page_len(
            object.payload_len(),
            kind,
            self.format_mode,
        )?;
        if extent != canonical {
            return Err(Error::CorruptRecord);
        }
        Ok((object.with_payload(|payload| payload.to_vec())?, canonical))
    }

    pub(crate) fn read_commit_root_payload_at(&self, offset: u64) -> Result<Vec<u8>> {
        self.read_control_payload_at(offset, PageObjectKind::CommitRoot)
            .map(|(payload, _)| payload)
    }

    pub(crate) fn read_commit_auth_payload_at(&self, offset: u64) -> Result<Vec<u8>> {
        self.read_control_payload_at(offset, PageObjectKind::CommitAuth)
            .map(|(payload, _)| payload)
    }

    pub(crate) fn require_owner_signing_key(&self) -> Result<&OwnerSigningKeyPair> {
        self.owner_signing_key.as_ref().ok_or_else(|| {
            Error::InvalidOperation(
                "owner signing key is required before committing this lockbox".to_string(),
            )
        })
    }

    pub(crate) fn validate_owner_signing_key(&self) -> Result<()> {
        if !self.format_mode.signed() {
            return Ok(());
        }
        if self.commit_auth_offset == 0 {
            return Ok(());
        }
        let signer = self.require_owner_signing_key()?;
        let (auth, _) = self.read_and_verify_commit_auth_at(self.commit_auth_offset)?;
        if commit_signatures_match_keypair(&auth.signatures, signer) {
            Ok(())
        } else {
            Err(Error::InvalidKeyMaterial(
                "owner signing key does not match the established lockbox owner".to_string(),
            ))
        }
    }

    #[cfg(test)]
    pub(crate) fn read_page(
        &self,
        offset: u64,
    ) -> Result<crate::archive_reader::page::DecodedPage> {
        self.with_page(offset, |page| Ok(page.clone()))
    }

    pub(crate) fn with_page<R>(
        &self,
        offset: u64,
        f: impl FnOnce(&crate::archive_reader::page::DecodedPage) -> Result<R>,
    ) -> Result<R> {
        let page = self.read_shared_page(offset)?;
        f(&page)
    }

    pub(crate) fn with_authenticated_page<R>(
        &self,
        offset: u64,
        expected: crate::archive_reader::file_format::page_commitment::PageCommitment,
        f: impl FnOnce(&crate::archive_reader::page::DecodedPage) -> Result<R>,
    ) -> Result<R> {
        let page = self.key.with_bytes(|key| {
            self.page_manager.borrow_mut().read_authenticated_page(
                &self.storage,
                offset,
                self.lockbox_id,
                PageSecurity::Normal,
                PageReadKey::Normal(key),
                expected,
            )
        })??;
        f(&page)
    }

    pub(crate) fn read_shared_page(
        &self,
        offset: u64,
    ) -> Result<std::sync::Arc<crate::archive_reader::page::DecodedPage>> {
        // A decoded cache hit needs no key access. Release the RefCell borrow
        // before the callback, which may itself read another page.
        let cached = self
            .page_manager
            .borrow_mut()
            .cached_page(offset, PageSecurity::Normal)?;
        if let Some(page) = cached {
            return Ok(page);
        }
        let page = self.key.with_bytes(|key| {
            self.page_manager.borrow_mut().read_page(
                &self.storage,
                offset,
                self.lockbox_id,
                PageSecurity::Normal,
                PageReadKey::Normal(key),
            )
        })??;
        Ok(page)
    }

    pub(crate) fn with_authenticated_secure_page<R>(
        &self,
        offset: u64,
        expected: crate::archive_reader::file_format::page_commitment::PageCommitment,
        f: impl FnOnce(&crate::archive_reader::page::DecodedPage) -> Result<R>,
    ) -> Result<R> {
        let mut content_key = self
            .key
            .with_bytes(crate::archive_reader::crypto::derive_page_content_key)?;
        let page = self.page_manager.borrow_mut().read_authenticated_page(
            &self.storage,
            offset,
            self.lockbox_id,
            PageSecurity::Secure,
            PageReadKey::Secure(&content_key),
            expected,
        );
        content_key.zeroize();
        let page = page?;
        f(&page)
    }

    pub(crate) fn with_authenticated_entry_object<R>(
        &self,
        entry: &TocEntry,
        f: impl FnOnce(&PageObject) -> Result<R>,
    ) -> Result<R> {
        let expected = crate::archive_reader::file_format::page_commitment::ObjectReference {
            physical_len: entry.record_len,
            object_id: entry.record_object_id,
            digest: entry.record_digest,
        };
        let page = self.key.with_bytes(|key| {
            self.page_manager
                .borrow_mut()
                .read_authenticated_object_page(
                    &self.storage,
                    entry.record_offset,
                    self.lockbox_id,
                    PageReadKey::Normal(key),
                    expected,
                )
        })??;
        let object = page
            .objects
            .iter()
            .find(|object| object.id == entry.record_object_id)
            .ok_or(Error::CorruptRecord)?;
        f(object)
    }

    pub(crate) fn with_page_object<R>(
        &self,
        offset: u64,
        object_id: u64,
        f: impl FnOnce(&PageObject) -> Result<R>,
    ) -> Result<R> {
        self.with_page(offset, |page| {
            let object = page
                .objects
                .iter()
                .find(|object| object.id == object_id)
                .ok_or(Error::CorruptRecord)?;
            f(object)
        })
    }

    pub(crate) fn allocate_page_offset(&mut self, page_size: u64) -> Result<u64> {
        if let Some(slot) = self.free_space.allocate(page_size) {
            Ok(slot.offset)
        } else {
            self.next_append_page_offset()
        }
    }

    pub(crate) fn next_append_page_offset(&self) -> Result<u64> {
        Ok(self.page_manager.borrow().virtual_len(self.storage.len()?))
    }

    pub(crate) fn write_decoded_page_at(
        &mut self,
        offset: u64,
        sequence: u64,
        objects: Vec<PageObject>,
    ) -> Result<()> {
        self.write_decoded_page_at_with_policy(
            offset,
            sequence,
            objects,
            PageWritePolicy::RetainAfterFlush,
        )
    }

    pub(crate) fn write_decoded_page_at_with_policy(
        &mut self,
        offset: u64,
        sequence: u64,
        objects: Vec<PageObject>,
        policy: PageWritePolicy,
    ) -> Result<()> {
        let page_size = crate::archive_reader::page::page_size_for_encoded_objects_with_format(
            &objects,
            self.format_mode,
        )?;
        self.page_manager
            .borrow_mut()
            .stage_decoded_page_with_policy(
                offset,
                page_size,
                DecodedPage {
                    page_id: offset,
                    sequence,
                    objects,
                },
                policy,
            )
    }

    pub(crate) fn write_insert_only_page_at(
        &mut self,
        offset: u64,
        sequence: u64,
        objects: Vec<PageObject>,
    ) -> Result<()> {
        self.write_decoded_page_at_with_policy(
            offset,
            sequence,
            objects,
            PageWritePolicy::DiscardAfterFlush,
        )
    }

    pub(crate) fn flush_dirty_pages(&mut self) -> Result<()> {
        if self.has_dirty_pages() {
            self.begin_preparation()?;
        }
        self.key.with_bytes(|key| {
            self.page_manager.borrow_mut().flush_dirty_pages(
                &mut self.storage,
                self.lockbox_id,
                key,
            )
        })?
    }

    pub(crate) fn flush_discardable_pages(&mut self) -> Result<()> {
        if self.has_dirty_pages() {
            self.begin_preparation()?;
        }
        self.key.with_bytes(|key| {
            self.page_manager.borrow_mut().flush_discardable_pages(
                &mut self.storage,
                self.lockbox_id,
                key,
            )
        })?
    }

    pub(crate) fn flush_file_pages_under_pressure(&mut self) -> Result<()> {
        if !self.page_manager.borrow().file_pages_exceed_cache_limit() {
            return Ok(());
        }
        // The same durable reservation used by streaming BulkImport protects
        // append space and reused free extents before any payload reaches disk.
        self.begin_preparation()?;
        self.key.with_bytes(|key| {
            self.page_manager.borrow_mut().flush_staged_file_pages(
                &mut self.storage,
                self.lockbox_id,
                key,
            )
        })?
    }

    pub(crate) fn has_dirty_pages(&self) -> bool {
        self.page_manager.borrow().has_dirty_pages()
    }

    /// Return a read-only diagnostics view for this lockbox.
    pub fn inspector(&self) -> LockboxInspector<'_, State> {
        LockboxInspector { lockbox: self }
    }

    pub(crate) fn mark_toc_dirty(&mut self, path: &LockboxPath) {
        self.toc_tree.dirty_keys.insert(path.clone());
    }

    pub(crate) fn mark_toc_dirty_paths<'a>(
        &mut self,
        paths: impl IntoIterator<Item = &'a LockboxPath>,
    ) {
        for path in paths {
            self.mark_toc_dirty(path);
        }
    }

    pub(crate) fn free_entry_slots(&mut self, entry: TocEntry) -> Result<()> {
        self.rewrite_shared_compression_frames_before_removal(&entry)?;
        for record in self.entry_record_refs(&entry)? {
            self.schedule_page_object_redaction(record.offset, record.len, record.object_id)?;
        }
        Ok(())
    }

    pub(crate) fn schedule_page_object_redaction(
        &mut self,
        offset: u64,
        len: u64,
        object_id: u64,
    ) -> Result<()> {
        let new_range = !self.pending_redactions.contains_key(&offset);
        let new_object = self
            .pending_redactions
            .get(&offset)
            .is_none_or(|redaction| !redaction.object_ids.contains(&object_id));
        if new_range
            && self.pending_redactions.len()
                >= crate::archive_reader::file_format::redaction_manifest::MAX_REDACTION_RANGES
        {
            return Err(Error::SecurityLimitExceeded(format!(
                "a transaction may schedule at most {} redaction ranges",
                crate::archive_reader::file_format::redaction_manifest::MAX_REDACTION_RANGES
            )));
        }
        if new_object
            && self.pending_redaction_object_count
                >= crate::archive_reader::file_format::redaction_manifest::MAX_REDACTION_OBJECT_IDS
        {
            return Err(Error::SecurityLimitExceeded(format!(
                "a transaction may schedule at most {} redacted objects",
                crate::archive_reader::file_format::redaction_manifest::MAX_REDACTION_OBJECT_IDS
            )));
        }
        let redaction = self
            .pending_redactions
            .entry(offset)
            .or_insert_with(|| PendingRedaction {
                len,
                object_ids: BTreeSet::new(),
            });
        redaction.len = len;
        if redaction.object_ids.insert(object_id) {
            self.pending_redaction_object_count += 1;
        }
        Ok(())
    }

    pub(crate) fn apply_pending_redactions(&mut self) -> Result<()> {
        let pending = std::mem::take(&mut self.pending_redactions);
        self.pending_redaction_object_count = 0;
        for (offset, redaction) in pending {
            let mut remaining = 0usize;
            for entry in self.toc_entries.values().filter(|entry| !entry.deleted) {
                for reference in self.entry_record_refs(entry)? {
                    if reference.offset != offset {
                        continue;
                    }
                    if reference.len != redaction.len
                        || redaction.object_ids.contains(&reference.object_id)
                    {
                        return Err(Error::CorruptRecord);
                    }
                    remaining = remaining.checked_add(1).ok_or(Error::CorruptRecord)?;
                }
            }
            if remaining == 0 {
                self.record_ref_counts.remove(&offset);
                self.zero_page_and_free(FreeSlot {
                    offset,
                    len: redaction.len,
                })?;
            } else {
                self.relocate_page_without_objects(
                    offset,
                    redaction.len,
                    &redaction.object_ids,
                    remaining,
                )?;
            }
        }
        Ok(())
    }

    pub(crate) fn add_entry_record_refs(&mut self, entry: &TocEntry) {
        if entry.deleted {
            return;
        }
        for (offset, _) in entry_record_slots(entry) {
            *self.record_ref_counts.entry(offset).or_insert(0) += 1;
        }
    }

    fn rebuild_record_ref_counts(&mut self) {
        self.record_ref_counts.clear();
        let entries = self
            .toc_entries
            .values()
            .filter(|entry| !entry.deleted)
            .cloned()
            .collect::<Vec<_>>();
        for entry in &entries {
            self.add_entry_record_refs(entry);
        }
    }

    fn rebuild_free_slots_from_toc(&mut self) {
        self.free_space.clear();
        let deleted_slots: Vec<_> = self
            .toc_entries
            .values()
            .filter(|entry| entry.deleted)
            .map(|entry| FreeSlot {
                offset: entry.record_offset,
                len: entry.record_len,
            })
            .collect();
        for slot in deleted_slots {
            self.add_free_slot(slot);
        }
    }

    fn add_free_slot(&mut self, slot: FreeSlot) {
        self.free_space.add(slot);
    }

    pub(crate) fn zero_page_and_free(&mut self, slot: FreeSlot) -> Result<()> {
        let _len = usize::try_from(slot.len).map_err(|_| {
            Error::SecurityLimitExceeded("page length exceeds addressable memory".to_string())
        })?;
        if slot.offset.saturating_add(slot.len) <= self.storage.len()? {
            self.redacted_free_slots.push(slot);
        }
        Ok(())
    }

    pub(crate) fn publish_redacted_free_slots(&mut self) {
        let slots = std::mem::take(&mut self.redacted_free_slots);
        for slot in slots {
            self.add_free_slot(slot);
        }
    }

    fn relocate_page_without_objects(
        &mut self,
        old_offset: u64,
        old_len: u64,
        removed_object_ids: &BTreeSet<u64>,
        remaining_refs: usize,
    ) -> Result<()> {
        let (decoded, extent) = self.key.with_bytes(|key| {
            self.page_manager.borrow_mut().read_page_with_extent(
                &self.storage,
                old_offset,
                self.lockbox_id,
                PageSecurity::Normal,
                PageReadKey::Normal(key),
            )
        })??;
        if extent != old_len {
            return Err(Error::CorruptRecord);
        }
        let mut kept_object_ids = BTreeSet::new();
        for entry in self.toc_entries.values().filter(|entry| !entry.deleted) {
            if entry.chunks.is_empty() && entry.record_offset == old_offset {
                if entry.node_kind != crate::archive_reader::node_kind::NodeKind::Symlink {
                    return Err(Error::CorruptRecord);
                }
                crate::archive_reader::file_format::page_commitment::ObjectReference {
                    physical_len: entry.record_len,
                    object_id: entry.record_object_id,
                    digest: entry.record_digest,
                }
                .verify(self.lockbox_id, self.format_mode, extent, &decoded)?;
                kept_object_ids.insert(entry.record_object_id);
            }
            for chunk in &entry.chunks {
                if chunk
                    .segments
                    .iter()
                    .any(|segment| segment.page_offset == old_offset)
                {
                    self.verify_frame_for_relocation(entry.len, chunk, old_offset, &decoded)?;
                    for segment in &chunk.segments {
                        if segment.page_offset == old_offset {
                            if segment.page_len != old_len {
                                return Err(Error::CorruptRecord);
                            }
                            kept_object_ids.insert(segment.object_id);
                        }
                    }
                }
            }
        }
        if kept_object_ids.is_empty() || !kept_object_ids.is_disjoint(removed_object_ids) {
            return Err(Error::CorruptRecord);
        }
        let kept_objects = decoded
            .objects
            .iter()
            .filter(|object| kept_object_ids.contains(&object.id))
            .cloned()
            .collect::<Vec<_>>();
        if kept_objects.len() != kept_object_ids.len() {
            return Err(Error::CorruptRecord);
        }

        self.sequence += 1;
        let new_len = crate::archive_reader::page::page_size_for_encoded_objects_with_format(
            &kept_objects,
            self.format_mode,
        )? as u64;
        let new_offset = self.allocate_page_offset(new_len)?;
        self.write_decoded_page_at(new_offset, self.sequence, kept_objects)?;
        self.repoint_live_entries(old_offset, new_offset, new_len, &kept_object_ids);
        self.record_ref_counts.remove(&old_offset);
        self.record_ref_counts.insert(new_offset, remaining_refs);
        self.zero_page_and_free(FreeSlot {
            offset: old_offset,
            len: old_len,
        })?;
        Ok(())
    }

    fn repoint_live_entries(
        &mut self,
        old_offset: u64,
        new_offset: u64,
        new_len: u64,
        kept_object_ids: &BTreeSet<u64>,
    ) {
        let mut dirty = Vec::new();
        for entry in self.toc_entries.values_mut() {
            if entry.deleted {
                continue;
            }
            let mut changed = false;
            if entry.chunks.is_empty() {
                if entry.record_offset == old_offset {
                    entry.record_offset = new_offset;
                    entry.record_len = new_len;
                    changed = true;
                }
            } else {
                for chunk in &mut entry.chunks {
                    for segment in &mut chunk.segments {
                        if segment.page_offset == old_offset
                            && kept_object_ids.contains(&segment.object_id)
                        {
                            segment.page_offset = new_offset;
                            segment.page_len = new_len;
                            changed = true;
                        }
                    }
                }
            }
            if changed {
                dirty.push(entry.path.clone());
            }
        }
        self.mark_toc_dirty_paths(dirty.iter());
    }

    fn entry_record_refs(&self, entry: &TocEntry) -> Result<Vec<RecordRef>> {
        if entry.record_len == 0 && entry.chunks.is_empty() {
            return Ok(Vec::new());
        }
        if entry.chunks.is_empty() {
            if entry.record_object_id != 0 {
                return Ok(vec![RecordRef {
                    offset: entry.record_offset,
                    len: entry.record_len,
                    object_id: entry.record_object_id,
                }]);
            }
            return Err(Error::CorruptRecord);
        }
        Ok(entry
            .chunks
            .iter()
            .flat_map(|chunk| {
                chunk.segments.iter().map(|segment| RecordRef {
                    offset: segment.page_offset,
                    len: segment.page_len,
                    object_id: segment.object_id,
                })
            })
            .collect())
    }

    fn decode_toc_btree(
        &self,
        root_offset: u64,
    ) -> Result<(BTreeMap<LockboxPath, TocEntry>, TocTreeNode, Vec<TocLeaf>)> {
        let mut toc_entries = BTreeMap::new();
        let root =
            self.decode_toc_node_into(root_offset, self.toc_root_commitment, &mut toc_entries, 0)?;
        let mut leaves = Vec::new();
        root.collect_leaves(&mut leaves);
        leaves.sort_by(|left, right| {
            let left_path = left
                .entries
                .first()
                .map(|entry| entry.path.as_str())
                .unwrap_or("");
            let right_path = right
                .entries
                .first()
                .map(|entry| entry.path.as_str())
                .unwrap_or("");
            left_path.cmp(right_path)
        });
        Ok((toc_entries, root, leaves))
    }

    fn decode_toc_node_into(
        &self,
        offset: u64,
        commitment: crate::archive_reader::file_format::page_commitment::PageCommitment,
        toc_entries: &mut BTreeMap<LockboxPath, TocEntry>,
        depth: usize,
    ) -> Result<TocTreeNode> {
        if depth > 8 {
            return Err(Error::CorruptRecord);
        }
        match decode_toc_node(&self.read_toc_node_payload(offset, commitment)?)? {
            TocNode::Leaf(entries) => {
                let leaf_entries = entries.clone();
                for entry in entries {
                    toc_entries.insert(entry.path.clone(), entry);
                }
                Ok(TocTreeNode::Leaf(TocLeaf {
                    offset,
                    commitment,
                    entries: leaf_entries,
                }))
            }
            TocNode::Internal(children) => {
                let mut nodes = Vec::with_capacity(children.len());
                for child in children {
                    nodes.push(self.decode_toc_node_into(
                        child.offset,
                        child.commitment,
                        toc_entries,
                        depth + 1,
                    )?);
                }
                Ok(TocTreeNode::Internal(TocInternal {
                    offset,
                    commitment,
                    children: nodes,
                }))
            }
        }
    }

    fn read_toc_node_payload(
        &self,
        offset: u64,
        commitment: crate::archive_reader::file_format::page_commitment::PageCommitment,
    ) -> Result<Vec<u8>> {
        self.with_authenticated_page(offset, commitment, |decoded| {
            let Some(toc_object) = decoded.objects.iter().find(|object| {
                matches!(
                    object.kind,
                    PageObjectKind::TocLeaf | PageObjectKind::TocInternal
                )
            }) else {
                return Err(Error::CorruptRecord);
            };
            toc_object.with_payload(|payload| payload.to_vec())
        })
    }

    #[cfg(test)]
    fn read_commit_root_at(
        &self,
        offset: u64,
    ) -> Result<crate::archive_reader::commit_root::CommitRoot> {
        decode_commit_root(&self.read_commit_root_payload_at(offset)?)
    }

    fn read_free_index_slots(
        &self,
        offset: u64,
        commitment: crate::archive_reader::file_format::page_commitment::PageCommitment,
        depth: usize,
    ) -> Result<Vec<FreeSlot>> {
        if depth > 8 {
            return Err(Error::CorruptRecord);
        }
        let decoded = self.with_authenticated_page(offset, commitment, |page| Ok(page.clone()))?;
        if let Some(leaf) = decoded
            .objects
            .iter()
            .find(|object| object.kind == PageObjectKind::FreeIndexLeaf)
        {
            return leaf.with_payload(decode_free_index_leaf)?;
        }
        let Some(internal) = decoded
            .objects
            .iter()
            .find(|object| object.kind == PageObjectKind::FreeIndexInternal)
        else {
            return Err(Error::CorruptHeader);
        };
        let mut slots = Vec::new();
        let children = internal.with_payload(decode_free_index_internal)??;
        for child in children {
            slots.extend(self.read_free_index_slots(child.offset, child.commitment, depth + 1)?);
            if slots.len()
                > crate::archive_reader::file_format::redaction_manifest::MAX_REDACTION_RANGES
            {
                return Err(Error::SecurityLimitExceeded(
                    "too many free-space reservations".into(),
                ));
            }
        }
        Ok(slots)
    }
}

impl<State> LockboxInspector<'_, State> {
    /// Return the current persisted storage length in bytes.
    ///
    /// Returns `Error::Io` if the backing storage cannot report its length.
    pub fn storage_len(&self) -> Result<u64> {
        self.lockbox.storage.len()
    }

    /// Return decoded-page cache usage and hit/miss counters.
    pub fn cache_stats(&self) -> CacheStats {
        self.lockbox.page_manager.borrow().stats()
    }

    /// Return page-level metadata useful for diagnostics and visualization.
    ///
    /// Returns storage or authentication errors if lockbox bytes cannot be
    /// materialized for inspection.
    pub fn inspect_pages(&self) -> Result<Vec<crate::archive_reader::PageInspection>> {
        let bytes = self.lockbox.bytes()?;
        let key = Zeroizing::new(self.lockbox.key.with_bytes(|key| key.to_vec())?);
        Ok(crate::archive_reader::page::inspect_pages(
            &bytes,
            self.lockbox.lockbox_id,
            key.as_slice(),
        ))
    }

    /// Scan the current persisted storage and return a recovery report.
    pub fn recovery_report(&self) -> RecoveryReport {
        match self.lockbox.bytes() {
            Ok(bytes) => match self.lockbox.key.with_bytes(|key| key.to_vec()) {
                Ok(key) => RecoveryScanner::scan_bytes(bytes, Zeroizing::new(key).as_slice()),
                Err(_) => corrupt_recovery_report(),
            },
            Err(_err) => corrupt_recovery_report(),
        }
    }
}

fn corrupt_recovery_report() -> RecoveryReport {
    RecoveryReport {
        intact_files: Vec::new(),
        intact_file_count: 0,
        partial_files: 0,
        partial_file_details: Vec::new(),
        corrupt_records: 1,
        toc_recovered: false,
        variables_recovered: false,
        variable_count: 0,
        forms_recovered: false,
        form_definition_count: 0,
        form_record_count: 0,
    }
}

pub(crate) fn owner_signature_fingerprint(
    signatures: &[crate::archive_reader::commit_auth::CommitSignature],
) -> Result<String> {
    let mut bytes = Vec::new();
    bytes.extend_from_slice(b"lockbox-owner-signing-key-v1");
    for signature in signatures {
        bytes.extend_from_slice(&signature.algorithm.to_le_bytes());
        let key_len = u32::try_from(signature.public_key.len()).map_err(|_| {
            Error::SecurityLimitExceeded("owner signing key is too large".to_string())
        })?;
        bytes.extend_from_slice(&key_len.to_le_bytes());
        bytes.extend_from_slice(&signature.public_key);
    }
    Ok(hex_lower(
        &crate::archive_reader::crypto::strong_checksum(&bytes)[..16],
    ))
}

fn hex_lower(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push(hex_digit(byte >> 4));
        out.push(hex_digit(byte & 0x0f));
    }
    out
}

fn hex_digit(value: u8) -> char {
    char::from(b"0123456789abcdef"[value as usize])
}

fn entry_record_slots(entry: &TocEntry) -> Vec<(u64, u64)> {
    if entry.record_len == 0 && entry.chunks.is_empty() {
        return Vec::new();
    }
    if entry.chunks.is_empty() {
        return vec![(entry.record_offset, entry.record_len)];
    }
    entry
        .chunks
        .iter()
        .flat_map(|chunk| {
            chunk
                .segments
                .iter()
                .map(|segment| (segment.page_offset, segment.page_len))
        })
        .collect()
}

#[derive(Debug, Clone, Copy)]
struct RecordRef {
    offset: u64,
    len: u64,
    object_id: u64,
}

#[derive(Debug, Clone)]
struct PendingRedaction {
    len: u64,
    object_ids: BTreeSet<u64>,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(path: impl AsRef<str>) -> crate::archive_reader::LockboxPath {
        crate::archive_reader::LockboxPath::new(path).unwrap()
    }

    fn add_file<State>(
        lb: &mut Lockbox<State>,
        path: &crate::archive_reader::LockboxPath,
        data: &[u8],
        replace: bool,
    ) -> crate::archive_reader::Result<()>
    where
        State: crate::archive_reader::WritableLockboxState,
    {
        lb.create_parent_dirs_for(path)?;
        Lockbox::add_file(lb, path, data, replace)
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn cache_limit_auto_transition_releases_excess_decoded_frames() {
        let mut archive = Lockbox::create("cache transition");
        archive.set_workload_profile(WorkloadProfile::ExtractMany);
        archive.set_cache_limit(crate::archive_reader::CacheLimit::Bytes(32 * 1024 * 1024));
        // Seed the separate decoded cache directly: native-frame writers use
        // the shared page cache, but this policy must also reconcile legacy
        // decoded frames already owned by the same live handle.
        {
            let mut cache = archive.compression_frame_cache.borrow_mut();
            for id in 0..9 {
                cache.entries.insert(
                    id,
                    CachedCompressionFrame {
                        native_reference: None,
                        compression: 0,
                        compression_frame_len: 1024 * 1024,
                        compressed_len: 1024 * 1024,
                        compression_frame_digest: [0; 32],
                        slices: Vec::new(),
                        data: vec![id as u8; 1024 * 1024],
                    },
                );
            }
            cache.used_bytes = 9 * 1024 * 1024;
        }
        archive.set_cache_limit(crate::archive_reader::CacheLimit::Auto);
        let cache = archive.compression_frame_cache.borrow();
        assert_eq!(cache.used_bytes, 8 * 1024 * 1024);
        assert_eq!(cache.entries.len(), 8);
        for (id, frame) in &cache.entries {
            assert!(frame.data.iter().all(|byte| *byte == *id as u8));
        }
    }

    #[test]
    fn path_is_not_visible_in_cleartext() {
        let mut lb = Lockbox::create("secret");
        add_file(&mut lb, &p("/private/tax.pdf"), b"1234", false).unwrap();
        lb.commit().unwrap();

        let bytes = lb.to_bytes();
        let text = String::from_utf8_lossy(&bytes);
        assert!(!text.contains("/private/tax.pdf"));
    }

    #[test]
    fn free_slots_are_coalesced() {
        let mut lb = Lockbox::create("secret");
        lb.add_free_slot(FreeSlot {
            offset: 200,
            len: 100,
        });
        lb.add_free_slot(FreeSlot {
            offset: 100,
            len: 100,
        });
        lb.add_free_slot(FreeSlot {
            offset: 400,
            len: 80,
        });

        let slots = lb.free_space.slots_by_offset();
        assert_eq!(slots.len(), 2);
        assert_eq!(slots[0].offset, 100);
        assert_eq!(slots[0].len, 200);
        assert_eq!(slots[1].offset, 400);
        assert_eq!(slots[1].len, 80);
    }
}

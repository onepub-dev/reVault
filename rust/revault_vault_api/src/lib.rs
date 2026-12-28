#![deny(unsafe_op_in_unsafe_fn)]
#![deny(clippy::undocumented_unsafe_blocks)]
#![deny(missing_docs)]

//! Native Vault and Session Agent support for reVault.
//!
//! This crate includes the **Session Agent**, a local service
//! that reduces password prompts by keeping lockbox content keys in a short-lived,
//! in-memory process cache.
//!
//! The Session Agent is started as a platform-specific local service
//! (Unix socket on Unix, named pipe on Windows), and is used automatically by
//! `lockbox` operations when a secret-dependent command needs a cached key.
//! Its cache uses secure frames for key-bearing traffic, supports TTL-based expiry,
//! supports explicit session management commands, and automatically clears cache
//! entries during suspend events.
//!
//! Key public entry points:
//! - `serve_agent` starts the Session Agent in-process.
//! - `get`, `put`, `forget`, `forget_all`, `list`, and `stop` operate the
//!   session cache.
//! - `begin_secret_activity` and `SecretActivityGuard` support suspend-protection
//!   and optional process termination behavior.
//! - `local_vault` manages the on-disk vault and metadata outside the agent cache.
//!
//! For the runtime behavior, command integration, and security settings, see the
//! project documentation in `docs/lockbox_session_agent.md`.
//!
//! # Example
//!
//! ```no_run
//! use revault_vault_api::{SecretString, VaultDirectory};
//!
//! let password = SecretString::try_from_slice(b"correct horse")?;
//! let root = std::env::temp_dir().join("my-revault-profile");
//! let vault = VaultDirectory::open_or_create(root, &password)?;
//! println!("vault structure version: {}", vault.structure_version()?);
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
//!
//! See the [reVault repository README](https://github.com/onepub-dev/reVault#readme)
//! for the project overview, installation instructions, and complete examples.

/// Secure string type re-exported from `revault_lockbox_api`.
pub use revault_lockbox_api::{SecretString, SecretVec};
#[cfg(feature = "exchange-http")]
mod contact_exchange;
#[cfg(feature = "revault_authenticator")]
pub mod machine;
#[cfg(feature = "exchange-http")]
pub use contact_exchange::{
    contact_exchange, ComparisonChannel, ContactExchangeCommand, ContactExchangeStatus,
};

mod active_secret;
mod agent_client;
mod agent_config;
mod agent_log;
mod agent_protocol;
mod content_key_store;
mod hex;
mod key_format;
mod local_secret_activity;
mod noop_store;
mod platform_secret_store;
mod sleep_watcher;
mod vault;
mod vault_directory;

#[cfg(unix)]
mod unix;

#[cfg(windows)]
mod windows;

pub use agent_client::{
    begin_secret_activity, forget, forget_all, forget_owner_signing_key, forget_vault_unlock_key,
    get, get_owner_signing_key, get_vault_unlock_key, is_running, list, put, put_owner_signing_key,
    put_vault_unlock_key, serve_agent, start, stop, suspend_cache_clearing_active,
    verify_agent_transport_security, AgentClient, SecretActivityGuard,
};
pub use agent_config::agent_configuration_path;
pub use agent_log::{agent_log_destination, agent_log_path};
pub use agent_protocol::CachedLockbox;
pub use agent_protocol::SecretActivityKind;
pub(crate) use agent_protocol::{
    agent_is_compatible, encode_control_err_response, encode_control_ok_response,
    encode_err_response, encode_forget_all, encode_forget_identifier, encode_get_identifier,
    encode_info, encode_info_response, encode_key_response, encode_list, encode_list_response,
    encode_miss_response, encode_ok_response, encode_put_identifier,
    encode_register_secret_activity, encode_registered_response, encode_stop,
    encode_unregister_secret_activity, frame_header_len, frame_message_type, frame_payload_len,
    is_control_message_type, max_message_bytes, parse_control_request, parse_control_response,
    parse_request, parse_response, AgentRequest, AgentResponse, ControlRequest, ControlResponse,
    DEFAULT_TTL_SECONDS,
};
pub use content_key_store::ContentKeyStore;
pub use hex::{decode_hex, encode_hex};
pub use key_format::{
    decode_fingerprint_crockford_96, decode_fingerprint_hex, export_private_key, export_public_key,
    format_fingerprint_crockford_96, format_fingerprint_crockford_96_reading,
    format_fingerprint_hex_pairs, import_private_key, import_private_key_file, import_public_key,
    public_key_fingerprint, KeyFormat, FINGERPRINT_CODE_96_LEN, PUBLIC_KEY_FINGERPRINT_LEN,
};
pub use noop_store::NoopStore;
pub use platform_secret_store::{
    auto_open_scope, disable_platform_secret_store, enable_platform_secret_store,
    forget_platform_vault_password, get_platform_vault_password, get_platform_vault_password_for,
    platform_secret_store_disabled, platform_secret_store_status, put_platform_vault_password,
    set_auto_open_scope, AutoOpenScope, PlatformSecretStoreStatus,
};
pub use sleep_watcher::{agent_sleep_support, AgentSleepSupport};
pub use vault::{local_vault, LocalVault, Vault};
pub use vault_directory::{
    backup_default_vault, default_vault_dir, default_vault_path, derive_lockbox_alias_name,
    normalize_lockbox_alias_name, normalize_lockbox_alias_prefix, restore_default_vault,
    validate_vault_record_name, AccessSlotLabel, ContactRestoration, DeviceDirectory,
    FidoCredential, FidoPolicy, FidoProvider, KnownLockbox, LockboxAlias, MigrationProfileRecord,
    MigrationVault, ProfileEnrollment, ProfileGeneration, ProfileGenerationStatus, ProfileHistory,
    ProtectedProfile, ProtectedProfileInfo, ReadOnlyVaultDirectory, RestorationContact,
    RestorationReceipt, StoredContact, VaultBackupManifest, VaultDirectory,
    CURRENT_VAULT_STRUCTURE_VERSION,
};

// The CLI selects both paths once, before starting any worker threads. Library
// callers that don't opt in retain the existing platform defaults.
static SELECTION: std::sync::OnceLock<(std::path::PathBuf, std::path::PathBuf)> =
    std::sync::OnceLock::new();

/// Select a Vault and its isolated Session Agent directory for this process.
/// Must be called once, before opening Vaults or connecting to an agent.
pub fn select_vault_session(
    vault: std::path::PathBuf,
    agent: std::path::PathBuf,
) -> std::io::Result<()> {
    SELECTION
        .set((vault, agent))
        .map_err(|_| std::io::Error::other("Vault session already selected"))
}

#[cfg(any(unix, windows))]
fn agent_command(exe: std::path::PathBuf) -> std::process::Command {
    let mut command = std::process::Command::new(exe);
    if let Some((vault, agent)) = SELECTION.get() {
        command
            .env("LOCKBOX_VAULT_DIR", vault)
            .env("LOCKBOX_SESSION_AGENT_DIR", agent);
    }
    command
}

/// Validate ownership and restrict access before writing terminal defaults.
pub fn prepare_session_directory() -> std::io::Result<()> {
    #[cfg(unix)]
    {
        unix::prepare_socket_dir()
    }
    #[cfg(not(unix))]
    {
        std::fs::create_dir_all(session_agent_dir())
    }
}

/// Returns the platform-specific directory used for Session Agent state.
///
/// `LOCKBOX_SESSION_AGENT_DIR` overrides the platform default.
pub fn session_agent_dir() -> std::path::PathBuf {
    #[cfg(unix)]
    {
        unix::session_agent_dir()
    }
    #[cfg(windows)]
    {
        windows::session_agent_dir()
    }
    #[cfg(not(any(unix, windows)))]
    {
        std::env::var("LOCKBOX_SESSION_AGENT_DIR")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|_| std::env::temp_dir().join("lockbox"))
    }
}

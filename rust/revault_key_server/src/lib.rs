#![deny(missing_docs)]

//! Storage and HTTP services for the reVault publish key server.

const LOGO: &[u8] = include_bytes!("../assets/revault.png");

mod acme_native;
mod protection;
pub use protection::StorageKey;

/// Persistent, bounded reciprocal invitation storage.
pub mod exchange_store;
/// Operating-system service installation helpers.
pub mod install;
/// Represents server.
pub mod server;
/// Represents server log.
pub mod server_log;
/// Verification mail transport and operator diagnostics.
pub mod smtp;
/// Represents store.
pub mod store;
/// Native HTTPS and automatic Let's Encrypt certificate management.
pub mod tls;

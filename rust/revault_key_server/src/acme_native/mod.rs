//! Native rind port of rustls-acme 0.15.4. See PROVENANCE and upstream licenses.
#![allow(dead_code, unused_imports, missing_docs)]
mod acceptor;
pub mod acme;
pub mod axum;
mod cache;
pub mod caches;
mod config;
mod helpers;
mod https_helper;
mod incoming;
mod jose;
mod resolver;
mod state;
pub mod tokio;
pub mod tower;

pub use futures_rustls;
pub use futures_rustls::rustls;

pub use acceptor::*;
pub use cache::*;
pub use config::*;
pub use helpers::*;
pub use incoming::*;
pub use resolver::*;
pub use state::*;

pub(crate) fn any_ecdsa_type(
    der: &futures_rustls::pki_types::PrivateKeyDer,
) -> Result<std::sync::Arc<dyn rustls::sign::SigningKey>, rustls::Error> {
    revault_lockbox_api::check_crypto_support()
        .map_err(|err| rustls::Error::General(err.to_string()))?;
    // Preserve the upstream ring backend's P-256/P-384-only cache contract.
    let key = rind_rustls::sign::any_ecdsa_type(der)?;
    if key
        .choose_scheme(&[
            rustls::SignatureScheme::ECDSA_NISTP256_SHA256,
            rustls::SignatureScheme::ECDSA_NISTP384_SHA384,
        ])
        .is_none()
    {
        return Err(rustls::Error::General(
            "unsupported ACME signing curve".into(),
        ));
    }
    Ok(key)
}
pub(crate) fn crypto_provider() -> rustls::crypto::CryptoProvider {
    revault_lockbox_api::check_crypto_support().expect("CPU must support rind cryptography");
    rind_rustls::default_provider()
}

#![deny(missing_docs)]

//! Client and wire primitives for publishing encrypted reVault payloads.

/// TLS policy shared by the reVault API server, publishers and exchange clients.
/// Only TLS 1.3 suites are selectable, even when another dependency enables
/// TLS 1.2 in rustls. ACME issuance and external mail services use separate configs.
#[cfg(feature = "http")]
pub fn transport_provider() -> rustls::crypto::CryptoProvider {
    use rind_rustls::{cipher_suite, kx_group};
    let mut provider = rind_rustls::default_provider();
    provider.kx_groups = vec![kx_group::X25519MLKEM768];
    provider.cipher_suites = vec![
        cipher_suite::TLS13_AES_256_GCM_SHA384,
        cipher_suite::TLS13_CHACHA20_POLY1305_SHA256,
    ];
    provider
}

/// Publish-client transports and retry behavior.
#[cfg(feature = "http")]
pub mod client;
/// Reciprocal, invitation-scoped contact exchange.
pub mod exchange;
/// Represents payload.
pub mod payload;
/// Represents protocol.
pub mod protocol;
/// Represents replication.
#[cfg(feature = "http")]
pub mod replication;
/// Represents status.
#[cfg(feature = "http")]
pub mod status;
/// Represents topology.
#[cfg(feature = "http")]
pub mod topology;

#[cfg(feature = "http")]
pub use client::{
    ClientError, ContactPublish, HttpTransport, PublishClient, PublishClientPool, PublishResult,
    ReceivedPublish, StickyPublishServer, Transport,
};
pub use payload::{
    contact_fingerprint, decode_contact_publish, encode_contact_publish, encode_key_replacement,
    encode_signed_key_replacement, encode_unsigned_key_replacement, normalize_contact_email,
    validate_payload, DecodedContactPublish, KeyReplacement, PayloadError, PayloadType,
    SignedKeyReplacement, UnsignedKeyReplacement, CONTACT_FINGERPRINT_LEN,
};
pub use protocol::{EmailVerification, PublishResponse, ReceiveResponse};
#[cfg(feature = "http")]
pub use replication::{
    decode_replication_request, encode_replication_request, sign_replication_event,
    ReplicationEvent, ReplicationEventKind, ReplicationRequest,
};
#[cfg(feature = "http")]
pub use status::{decode_status, encode_status, KeyServerStatus};
#[cfg(feature = "http")]
pub use topology::{
    build_ring_routes, decode_topology, decode_topology_registration, encode_topology,
    encode_topology_registration, parse_publish_locator, publish_code_locator,
    publish_code_owner_id, publish_code_server_id_char, read_topology_cache, write_topology_cache,
    ClusterTopology, ServerStatus, TopologyRegistration, TopologyRoute, TopologyServer,
};

//! Native external security keys. One fresh signed assertion per unlock.
//! CTAP modules adapted from ctap-fido2 0.2.0 (MIT, see LICENSE-ctap).
#[allow(dead_code)]
#[path = "ctap/cbor.rs"]
mod cbor;
#[allow(dead_code)]
#[path = "ctap/cose.rs"]
mod cose;
#[path = "ctap/error.rs"]
mod error;
pub use error::{Error, Result};
#[cfg(any(target_os = "linux", target_os = "macos"))]
#[allow(dead_code)]
#[path = "ctap/cmd/mod.rs"]
mod cmd;
#[cfg(any(target_os = "linux", target_os = "macos"))]
mod device;
#[cfg(any(target_os = "linux", target_os = "macos"))]
#[allow(dead_code)]
#[path = "ctap/hid.rs"]
mod hid;
#[cfg(any(target_os = "linux", target_os = "macos"))]
#[allow(dead_code)]
#[path = "ctap/pin.rs"]
mod pin;
#[cfg(any(target_os = "linux", target_os = "macos"))]
#[path = "usb.rs"]
mod platform;
#[cfg(windows)]
#[path = "windows.rs"]
mod platform;

use base64::{engine::general_purpose::STANDARD, Engine};
use cose::CredentialPublicKey;
#[cfg(any(target_os = "linux", target_os = "macos"))]
use discovery::{describe, devices};
#[cfg(any(target_os = "linux", target_os = "macos", windows))]
mod discovery;
#[cfg(any(target_os = "linux", target_os = "macos", windows))]
pub use discovery::connected_devices;
use sha2::{Digest, Sha256};
use zeroize::Zeroizing;

const RP: &str = "revault.local";
pub type Output = Zeroizing<[u8; 32]>;
pub struct Credential {
    pub id: String,
    pub public_key: String,
}
#[derive(Clone, Copy)]
pub enum Verification<'a> {
    Touch,
    Verified(Option<&'a str>),
}
pub use platform::capabilities;
pub mod browser;
pub mod desktop;
pub mod machine;
pub mod platform_passkey;

fn check_auth_data(data: &[u8], verified: bool) -> Result<()> {
    if data.len() < 37
        || data[..32] != Sha256::digest(RP).as_slice()[..]
        || data[32] & 5 != if verified { 5 } else { 1 }
    {
        return Err(Error::Parse(
            "FIDO2 relying party, presence or verification mismatch",
        ));
    }
    Ok(())
}

pub fn enrol(policy: Verification<'_>, salt: &[u8; 32]) -> Result<(Credential, Output)> {
    enrol_excluding(policy, salt, &[])
}

/// Exclude all credentials already registered for this Profile.
pub fn enrol_excluding(
    policy: Verification<'_>,
    salt: &[u8; 32],
    existing: &[Credential],
) -> Result<(Credential, Output)> {
    let ids = existing
        .iter()
        .map(|c| decode(&c.id))
        .collect::<Result<Vec<_>>>()?;
    let (id, key, output) = platform::enrol(policy, salt, &ids)?;
    Ok((
        Credential {
            id: STANDARD.encode(id),
            public_key: STANDARD.encode(key.as_cose_bytes()),
        },
        output,
    ))
}

/// Create a separate presence-only credential on the same open USB key
/// after verifying its registered PIN-protected Vault identity.
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub fn enrol_touch(
    verification: Verification<'_>,
    identity: &Credential,
    salt: &[u8; 32],
) -> Result<(Credential, Output)> {
    if matches!(verification, Verification::Touch) {
        return Err(Error::Parse("device identity requires PIN verification"));
    }
    let allowed = (
        decode(&identity.id)?,
        CredentialPublicKey::from_cose_bytes(decode(&identity.public_key)?)?,
    );
    let (id, key, output) = platform::enrol_touch(verification, allowed, salt)?;
    Ok((
        Credential {
            id: STANDARD.encode(id),
            public_key: STANDARD.encode(key.as_cose_bytes()),
        },
        output,
    ))
}

fn decode(text: &str) -> Result<Vec<u8>> {
    if text.is_empty() || text.len() > 2048 {
        return Err(Error::Parse("invalid FIDO2 credential length"));
    }
    STANDARD
        .decode(text)
        .map_err(|_| Error::Parse("invalid FIDO2 credential"))
}

type Allowed = (Vec<u8>, CredentialPublicKey);

fn selected_index(ids: &[&[u8]], returned: Option<&[u8]>) -> Result<usize> {
    match returned {
        None if ids.len() == 1 => Ok(0),
        Some(id) => ids
            .iter()
            .position(|i| *i == id)
            .ok_or(Error::Parse("unexpected FIDO2 credential")),
        _ => Err(Error::Parse("missing FIDO2 credential ID")),
    }
}

pub fn unlock(
    policy: Verification<'_>,
    salt: &[u8; 32],
    credential: &Credential,
) -> Result<Output> {
    unlock_any(policy, salt, std::slice::from_ref(credential))
}

/// Only the enrolled public key matching the returned ID may verify the assertion.
pub fn unlock_any(
    policy: Verification<'_>,
    salt: &[u8; 32],
    credentials: &[Credential],
) -> Result<Output> {
    platform::assert_key(policy, salt, &decode_allowed(credentials)?)
}

fn decode_allowed(credentials: &[Credential]) -> Result<Vec<Allowed>> {
    if credentials.is_empty() {
        return Err(Error::Parse("no eligible FIDO2 key"));
    }
    let mut allowed: Vec<Allowed> = Vec::new();
    for c in credentials {
        let id = decode(&c.id)?;
        if allowed.iter().any(|(other, _)| other == &id) {
            return Err(Error::Parse("duplicate FIDO2 credential"));
        }
        allowed.push((
            id,
            CredentialPublicKey::from_cose_bytes(decode(&c.public_key)?)?,
        ));
    }
    Ok(allowed)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn selects_only_an_enrolled_credential() {
        let ids: &[&[u8]] = &[b"first", b"second", b"third"];
        assert_eq!(selected_index(ids, Some(b"third")).unwrap(), 2);
        assert!(selected_index(ids, None).is_err());
        assert!(selected_index(ids, Some(b"unknown")).is_err());
        assert_eq!(selected_index(&ids[..1], None).unwrap(), 0);
        assert!(selected_index(&[], None).is_err());
    }
    #[test]
    fn reject_replayed_or_modified_assertions() {
        use ciborium::Value;
        use p256::ecdsa::{signature::Signer, Signature, SigningKey};
        let signer = SigningKey::from_bytes(&[7; 32].into()).unwrap();
        let public = signer.verifying_key().to_sec1_point(false);
        let bytes = public.as_bytes();
        let cose = Value::Map(vec![
            (1.into(), 2.into()),
            (3.into(), (-7).into()),
            ((-1).into(), 1.into()),
            ((-2).into(), Value::Bytes(bytes[1..33].to_vec())),
            ((-3).into(), Value::Bytes(bytes[33..].to_vec())),
        ]);
        let key = CredentialPublicKey::from_cose_bytes(cbor::encode(&cose).unwrap()).unwrap();
        let mut signed = vec![0; 37];
        signed[..32].copy_from_slice(&Sha256::digest(RP));
        signed[32] = 5;
        signed.extend_from_slice(&[42; 32]);
        let signature: Signature = signer.sign(&signed);
        let der = signature.to_der();
        key.verify(&signed, der.as_bytes()).unwrap();
        signed[37] ^= 1;
        assert!(key.verify(&signed, der.as_bytes()).is_err());
        signed[37] ^= 1;
        signed[32] = 1;
        assert!(key.verify(&signed, der.as_bytes()).is_err());
    }

    #[test]
    fn require_correct_rp_presence_and_verification_class() {
        let mut data = [0; 37];
        data[..32].copy_from_slice(&Sha256::digest(RP));
        for flags in 0..=7 {
            data[32] = flags;
            for verified in [false, true] {
                assert_eq!(
                    check_auth_data(&data, verified).is_ok(),
                    flags & 5 == if verified { 5 } else { 1 }
                );
            }
        }
        data[0] ^= 1;
        assert!(check_auth_data(&data, true).is_err());
        assert!(check_auth_data(&[], false).is_err());
    }
}

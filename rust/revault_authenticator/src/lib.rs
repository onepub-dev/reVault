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
pub mod desktop;
pub mod machine;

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
    let (id, key) = platform::register(policy)?;
    let credential = Credential {
        id: STANDARD.encode(id),
        public_key: STANDARD.encode(key.as_cose_bytes()),
    };
    // Prove possession and extension support before persisting anything.
    let output = unlock(policy, salt, &credential)?;
    Ok((credential, output))
}

pub fn unlock(
    policy: Verification<'_>,
    salt: &[u8; 32],
    credential: &Credential,
) -> Result<Output> {
    let decode = |text: &str| {
        if text.is_empty() || text.len() > 2048 {
            return Err(Error::Parse("invalid FIDO2 credential length"));
        }
        STANDARD
            .decode(text)
            .map_err(|_| Error::Parse("invalid FIDO2 credential"))
    };
    let id = decode(&credential.id)?;
    let key = CredentialPublicKey::from_cose_bytes(decode(&credential.public_key)?)?;
    platform::assert_key(policy, salt, &id, &key)
}

#[cfg(test)]
mod tests {
    use super::*;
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

//! A user-scoped, hardware-wrapped random Vault credential. A provider
//! failure never retries with software encryption or a portable password.
use super::{Error, Result};
use zeroize::Zeroizing;
#[cfg(target_os = "linux")]
#[path = "machine/linux.rs"]
mod platform;
#[cfg(target_os = "macos")]
#[path = "machine/macos.rs"]
mod platform;
#[cfg(windows)]
#[path = "machine/windows.rs"]
mod platform;

pub struct MachineProtector;
const MAGIC: &[u8] = b"RVM1";
const INVALID: Error = Error::Parse("invalid or inaccessible machine credential");
pub const PROVIDER: &str = platform::NAME;
impl MachineProtector {
    /// Return only the opaque credential. Use the normal unlock path to
    /// verify persisted key lookup before creating the Vault.
    pub fn provision() -> Result<Vec<u8>> {
        let id = rand::random::<u128>();
        let key = Zeroizing::new(rand::random::<[u8; 32]>());
        let mut blob = MAGIC.to_vec();
        blob.extend(id.to_be_bytes());
        blob.extend_from_slice(&platform::seal(&format!("revault-{id:032x}"), &key[..])?);
        if *Self::unlock(&blob)? != *key {
            return Err(INVALID);
        }
        Ok(blob)
    }
    pub fn unlock(blob: &[u8]) -> Result<Zeroizing<[u8; 32]>> {
        if !(21..=65536).contains(&blob.len()) || !blob.starts_with(MAGIC) {
            return Err(INVALID);
        }
        let id = u128::from_be_bytes(blob[4..20].try_into().map_err(|_| INVALID)?);
        let value = platform::unseal(&format!("revault-{id:032x}"), &blob[20..])?;
        if value.len() != 32 {
            return Err(INVALID);
        }
        let mut key = Zeroizing::new([0; 32]);
        key.copy_from_slice(&value);
        Ok(key)
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn reject_invalid_envelope_before_provider() {
        for input in [b"RVM1".as_slice(), &[0; 32], &[0; 65537]] {
            assert!(super::MachineProtector::unlock(input).is_err());
        }
    }
}

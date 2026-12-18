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
    /// Provision a separate Linux system-scoped credential. Never downgrade a user Vault.
    pub fn provision_system() -> Result<Vec<u8>> {
        #[cfg(not(target_os = "linux"))]
        return Err(Error::Parse("system machine Vaults require Linux"));
        #[cfg(target_os = "linux")]
        {
            let id = rand::random::<u128>();
            let name = format!("revault-{id:032x}");
            let key = Zeroizing::new(rand::random::<[u8; 32]>());
            let mut blob = b"RVS1".to_vec();
            blob.extend(id.to_be_bytes());
            blob.extend_from_slice(&platform::run(&name, &key[..], true, true)?);
            if *Self::unlock(&blob)? != *key {
                return Err(INVALID);
            }
            Ok(blob)
        }
    }

    /// Build a systemd unit directive from opaque ciphertext only.
    pub fn system_directive(blob: &[u8]) -> Result<String> {
        use base64::{engine::general_purpose::STANDARD, Engine};
        let name = system_name(blob)?;
        let data: String = std::str::from_utf8(&blob[20..])
            .map_err(|_| INVALID)?
            .chars()
            .filter(|c| !c.is_ascii_whitespace())
            .collect();
        if data.is_empty() || STANDARD.decode(&data).is_err() {
            return Err(INVALID);
        }
        Ok(format!("SetCredentialEncrypted={name}:{data}"))
    }

    pub fn unlock(blob: &[u8]) -> Result<Zeroizing<[u8; 32]>> {
        #[cfg(target_os = "linux")]
        if blob.starts_with(b"RVS1") {
            let name = system_name(blob)?;
            let raw = if let Some(dir) = std::env::var_os("CREDENTIALS_DIRECTORY") {
                Zeroizing::new(
                    std::fs::read(std::path::Path::new(&dir).join(name)).map_err(|_| {
                        Error::Parse("missing systemd machine credential; refresh the service unit")
                    })?,
                )
            } else {
                platform::run(&name, &blob[20..], false, true)?
            };
            let mut key = Zeroizing::new([0; 32]);
            if raw.len() != 32 {
                return Err(INVALID);
            }
            key.copy_from_slice(&raw);
            return Ok(key);
        }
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

fn system_name(blob: &[u8]) -> Result<String> {
    if !(21..=65536).contains(&blob.len()) || !blob.starts_with(b"RVS1") {
        return Err(INVALID);
    }
    let id = u128::from_be_bytes(blob[4..20].try_into().map_err(|_| INVALID)?);
    Ok(format!("revault-{id:032x}"))
}

#[cfg(test)]
mod tests {
    #[test]
    fn validate_system_credential_before_unit_insertion() {
        let mut blob = b"RVS1".to_vec();
        blob.extend([0; 16]);
        blob.extend(b"YWJj\n");
        assert_eq!(
            super::MachineProtector::system_directive(&blob).unwrap(),
            "SetCredentialEncrypted=revault-00000000000000000000000000000000:YWJj"
        );
        blob.extend(b"ExecStart=/bin/false");
        assert!(super::MachineProtector::system_directive(&blob).is_err());
        assert!(super::MachineProtector::system_directive(b"RVM1").is_err());
    }

    #[test]
    fn reject_invalid_envelope_before_provider() {
        for input in [b"RVM1".as_slice(), &[0; 32], &[0; 65537]] {
            assert!(super::MachineProtector::unlock(input).is_err());
        }
    }
}

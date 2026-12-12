use crate::key_derivation::PasswordKdf;
use crate::key_wrap::{ContactKeyPair, ContactPublicKey, ContactWrappedKey};
use crate::secret_vec::SecretString;
use crate::{Error, Result};
use std::fmt;

/// Maximum UTF-8 byte length for a user-facing key slot name.
pub const MAX_KEY_SLOT_NAME_BYTES: usize = 255;

/// User-facing protection type represented by a key slot.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LockboxKeySlotProtection {
    /// Password-derived wrapping key.
    Password,
    /// Public-key contact wrapping key.
    Contact,
}

/// Algorithm used by a key slot to wrap the lockbox content key.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LockboxKeySlotAlgorithm {
    /// Argon2id password derivation plus ChaCha20-Poly1305 key wrapping.
    Argon2idChaCha20Poly1305,
    /// X25519 plus ML-KEM-1024 contact wrapping, then ChaCha20-Poly1305.
    X25519MlKem1024ChaCha20Poly1305,
}

impl LockboxKeySlotAlgorithm {
    /// Stable display name for this key slot algorithm.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Argon2idChaCha20Poly1305 => "argon2id+chacha20-poly1305",
            Self::X25519MlKem1024ChaCha20Poly1305 => "x25519+ml-kem-1024+chacha20-poly1305",
        }
    }
}

impl fmt::Display for LockboxKeySlotAlgorithm {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Public metadata for one key slot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LockboxKeySlot {
    /// Stable slot id used for deletion.
    pub id: u64,
    /// User-facing protection type for this slot.
    pub protection: LockboxKeySlotProtection,
    /// Algorithm used to wrap the lockbox content key.
    ///
    /// Multiple algorithms may exist for one protection type. For example, a
    /// future release can add another contact algorithm while still reporting
    /// `LockboxKeySlotProtection::Contact`.
    pub algorithm: LockboxKeySlotAlgorithm,
}

#[derive(Debug, Clone)]
pub(crate) enum KeySlot {
    Password {
        id: u64,
        kdf: PasswordKdf,
        salt: Vec<u8>,
        encrypted_key: Vec<u8>,
    },
    HybridContact {
        id: u64,
        wrapped: Box<ContactWrappedKey>,
    },
}

impl KeySlot {
    pub(crate) fn validate_suite(&self, suite: crate::crypto_suite::Suite) -> Result<()> {
        if let Self::Password { kdf, .. } = self {
            let required = match suite {
                crate::crypto_suite::Suite::Original => PasswordKdf::Legacy,
                crate::crypto_suite::Suite::Bound => PasswordKdf::CURRENT,
            };
            if *kdf != required {
                return Err(Error::InvalidOperation("Password derivation profile conflicts with the archive suite. Refusing downgrade.".into()));
            }
        }
        Ok(())
    }

    pub(crate) fn id(&self) -> u64 {
        match self {
            KeySlot::Password { id, .. } | KeySlot::HybridContact { id, .. } => *id,
        }
    }

    pub(crate) fn info(&self) -> LockboxKeySlot {
        match self {
            KeySlot::Password { id, .. } => LockboxKeySlot {
                id: *id,
                protection: LockboxKeySlotProtection::Password,
                algorithm: LockboxKeySlotAlgorithm::Argon2idChaCha20Poly1305,
            },
            KeySlot::HybridContact { id, .. } => LockboxKeySlot {
                id: *id,
                protection: LockboxKeySlotProtection::Contact,
                algorithm: LockboxKeySlotAlgorithm::X25519MlKem1024ChaCha20Poly1305,
            },
        }
    }

    pub(crate) fn password_bytes(
        id: u64,
        password: &[u8],
        salt: Vec<u8>,
        content_key: &[u8],
    ) -> Result<Self> {
        let kdf = PasswordKdf::CURRENT;
        let wrapping_key = zeroize::Zeroizing::new(kdf.derive(password, &salt)?);
        let encrypted_key =
            crate::native_crypto::seal(&wrapping_key, &[0; 12], kdf.aad(), content_key)?;
        Ok(Self::Password {
            id,
            kdf,
            salt,
            encrypted_key,
        })
    }

    pub(crate) fn hybrid_contact(
        id: u64,
        contact: &ContactPublicKey,
        content_key: &[u8],
    ) -> Result<Self> {
        Ok(Self::HybridContact {
            id,
            wrapped: Box::new(contact.encrypt(content_key)?),
        })
    }

    pub(crate) fn try_password(&self, password: &SecretString) -> Result<Vec<u8>> {
        match self {
            KeySlot::Password {
                kdf,
                salt,
                encrypted_key,
                ..
            } => {
                // Reject malformed wrapping inputs before the expensive KDF.
                // Content-key APIs permit variable key lengths; the AEAD tag is fixed.
                if salt.len() != 16 || encrypted_key.len() < 16 {
                    return Err(Error::InvalidKey);
                }
                let wrapping_key =
                    zeroize::Zeroizing::new(password.with_bytes(|bytes| kdf.derive(bytes, salt))??);
                crate::native_crypto::open(&wrapping_key, &[0; 12], kdf.aad(), encrypted_key)
            }
            _ => Err(Error::InvalidKey),
        }
    }

    pub(crate) fn try_contact(&self, contact: &ContactKeyPair) -> Result<Vec<u8>> {
        match self {
            KeySlot::HybridContact { wrapped, .. } => contact.decrypt(wrapped),
            _ => Err(Error::InvalidKey),
        }
    }
}

pub(crate) fn validate_key_slot_name(name: &str) -> Result<()> {
    if name.is_empty() {
        return Err(Error::InvalidInput(
            "access name must not be empty".to_string(),
        ));
    }
    if name.len() > MAX_KEY_SLOT_NAME_BYTES {
        return Err(Error::InvalidInput(format!(
            "access name exceeds {MAX_KEY_SLOT_NAME_BYTES} bytes"
        )));
    }
    let valid_chars = name
        .bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'));
    if !valid_chars {
        return Err(Error::InvalidInput(
            "access name must contain only ASCII letters, digits, '-' or '_'".to_string(),
        ));
    }
    Ok(())
}

pub(crate) fn next_key_slot_id(slots: &[KeySlot]) -> u64 {
    slots.iter().map(KeySlot::id).max().unwrap_or(0) + 1
}

pub(crate) fn random_content_key() -> Result<[u8; 32]> {
    let mut key = [0u8; 32];
    getrandom::fill(&mut key).map_err(|err| Error::Io(err.to_string()))?;
    Ok(key)
}

pub(crate) fn random_salt() -> Result<Vec<u8>> {
    let mut salt = vec![0u8; 16];
    getrandom::fill(&mut salt).map_err(|err| Error::Io(err.to_string()))?;
    Ok(salt)
}

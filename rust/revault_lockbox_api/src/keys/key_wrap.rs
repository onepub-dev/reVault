use ml_kem::kem::{Decapsulate, Encapsulate, Kem, KeyExport};
use ml_kem::MlKem768;
use zeroize::Zeroizing;

use crate::{secret_vec::SecretVec, Error, Result};

const PUBLIC_MAGIC: &[u8; 8] = b"LBX1HPUB";
const PRIVATE_MAGIC: &[u8; 8] = b"LBX1HPRV";
const HYBRID_KEY_VERSION: u16 = 1;
const HYBRID_ALGORITHM_X25519_MLKEM768: u16 = 1;
const X25519_KEY_LEN: usize = 32;

/// Hybrid X25519 + ML-KEM-768 contact keypair.
///
/// The private material is stored as a versioned Lockbox binary record in
/// `SecretVec`. The public contact key is cached separately for wrapping new
/// content keys.
pub struct ContactKeyPair {
    private_key_bytes: SecretVec,
    x25519_public_key: [u8; X25519_KEY_LEN],
    mlkem_encapsulation_key: ml_kem::EncapsulationKey768,
}

/// Public hybrid X25519 + ML-KEM-768 contact key.
///
/// This key can be shared with a lockbox creator. It can wrap a lockbox content
/// key for the holder of the matching `ContactKeyPair`, but it cannot open a
/// lockbox by itself.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ContactPublicKey {
    x25519_public_key: [u8; X25519_KEY_LEN],
    mlkem_encapsulation_key: ml_kem::EncapsulationKey768,
}

/// Content key wrapped to a hybrid X25519 + ML-KEM-768 contact.
#[derive(Debug, Clone)]
pub struct ContactWrappedKey {
    x25519_ephemeral_public_key: [u8; X25519_KEY_LEN],
    mlkem_ciphertext: ml_kem::Ciphertext<MlKem768>,
    encrypted_key: Vec<u8>,
}

impl ContactKeyPair {
    /// Generate a fresh hybrid X25519 + ML-KEM-768 keypair.
    ///
    /// Returns `Error::SecurityLimitExceeded` if the private record cannot be
    /// stored in secure memory.
    pub fn generate() -> Result<Self> {
        let mut x25519_secret_bytes = Zeroizing::new([0_u8; X25519_KEY_LEN]);
        getrandom::fill(&mut *x25519_secret_bytes).map_err(|err| Error::Io(err.to_string()))?;
        let x25519_secret_key = x25519_key(&x25519_secret_bytes)?;
        let x25519_public_key = x25519_secret_key
            .public_key()
            .as_ref()
            .try_into()
            .expect("32-byte public key");

        let (mlkem_decapsulation_key, mlkem_encapsulation_key) = MlKem768::generate_keypair();
        let mlkem_seed = Zeroizing::new(mlkem_decapsulation_key.to_bytes());
        let x25519_bytes = x25519_secret_bytes;
        let private_key_bytes = encode_private_key(&x25519_bytes, mlkem_seed.as_ref())?;

        Ok(Self {
            private_key_bytes,
            x25519_public_key,
            mlkem_encapsulation_key,
        })
    }

    /// Encrypt a content key to this keypair's public contact key.
    ///
    /// Returns `Error::InvalidKey` if authenticated wrapping fails.
    pub fn encrypt(&self, content_key: &[u8]) -> Result<ContactWrappedKey> {
        self.public_key().encrypt(content_key)
    }

    /// Decrypt a content key previously encrypted for this keypair.
    ///
    /// Returns `Error::InvalidKey` if authenticated decrypt fails,
    /// `Error::InvalidKeyMaterial` if the stored private key cannot be decoded,
    /// or `Error::SecurityLimitExceeded` if secure memory access fails.
    pub fn decrypt(&self, wrapped: &ContactWrappedKey) -> Result<Vec<u8>> {
        self.private_key_bytes.with_bytes(|bytes| {
            let decoded = decode_private_key(bytes)?;
            let x25519_secret_key = x25519_key(&decoded.x25519_secret_key)?;
            let x25519_secret = x25519_secret_key
                .agree(&wrapped.x25519_ephemeral_public_key)
                .map_err(|_| Error::InvalidKey)?;

            let seed = ml_kem::Seed::try_from(decoded.mlkem_seed.as_slice()).map_err(|_| {
                Error::InvalidKeyMaterial("ML-KEM private seed has the wrong length".to_string())
            })?;
            let mlkem_decapsulation_key = ml_kem::DecapsulationKey768::from_seed(seed);
            let mlkem_secret =
                Zeroizing::new(mlkem_decapsulation_key.decapsulate(&wrapped.mlkem_ciphertext));

            let wrapping_key = Zeroizing::new(derive_wrapping_key(
                x25519_secret.as_ref(),
                mlkem_secret.as_ref(),
            )?);
            crate::native_crypto::open(&wrapping_key, &[0; 12], &[], &wrapped.encrypted_key)
        })?
    }

    /// Return the public contact key for this keypair.
    pub fn public_key(&self) -> ContactPublicKey {
        ContactPublicKey {
            x25519_public_key: self.x25519_public_key,
            mlkem_encapsulation_key: self.mlkem_encapsulation_key.clone(),
        }
    }

    /// Construct a keypair by taking ownership of a private key record buffer.
    ///
    /// Returns `Error::InvalidKeyMaterial` if the bytes do not encode a
    /// supported Lockbox hybrid contact private key, or
    /// `Error::SecurityLimitExceeded` if secure memory access fails.
    pub fn from_private_key_record(private_key_bytes: SecretVec) -> Result<Self> {
        let (x25519_public_key, mlkem_encapsulation_key) =
            private_key_bytes.with_bytes(|bytes| {
                let decoded = decode_private_key(bytes)?;
                let x25519_secret_key = x25519_key(&decoded.x25519_secret_key)?;
                let x25519_public_key = x25519_secret_key
                    .public_key()
                    .as_ref()
                    .try_into()
                    .expect("32-byte public key");
                let seed = ml_kem::Seed::try_from(decoded.mlkem_seed.as_slice()).map_err(|_| {
                    Error::InvalidKeyMaterial(
                        "ML-KEM private seed has the wrong length".to_string(),
                    )
                })?;
                let mlkem_decapsulation_key = ml_kem::DecapsulationKey768::from_seed(seed);
                Ok::<_, Error>((
                    x25519_public_key,
                    mlkem_decapsulation_key.encapsulation_key().clone(),
                ))
            })??;
        Ok(Self {
            private_key_bytes,
            x25519_public_key,
            mlkem_encapsulation_key,
        })
    }

    /// Clone the private key record into a new `SecretVec`.
    ///
    /// Returns `Error::SecurityLimitExceeded` if secure memory allocation
    /// fails.
    pub fn private_key_record(&self) -> Result<SecretVec> {
        self.private_key_bytes.try_clone().map_err(Into::into)
    }
}

impl ContactPublicKey {
    /// Decode a public contact key from its versioned Lockbox byte
    /// representation.
    ///
    /// Returns `Error::InvalidKeyMaterial` if the bytes do not encode a
    /// supported hybrid contact public key.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self> {
        crate::native_crypto::check_cpu()?;
        decode_public_key(bytes)
    }

    /// Encode this public contact key as versioned Lockbox bytes.
    pub fn to_bytes(&self) -> Vec<u8> {
        encode_public_key(self)
    }

    /// Wrap a content key for this contact.
    ///
    /// Returns `Error::InvalidKey` if authenticated wrapping fails.
    pub fn encrypt(&self, content_key: &[u8]) -> Result<ContactWrappedKey> {
        let mut ephemeral_secret_bytes = Zeroizing::new([0_u8; X25519_KEY_LEN]);
        getrandom::fill(&mut *ephemeral_secret_bytes).map_err(|err| Error::Io(err.to_string()))?;
        let ephemeral_secret = x25519_key(&ephemeral_secret_bytes)?;
        let x25519_ephemeral_public_key = ephemeral_secret
            .public_key()
            .as_ref()
            .try_into()
            .expect("32-byte public key");
        let x25519_secret = ephemeral_secret
            .agree(&self.x25519_public_key)
            .map_err(|_| Error::InvalidKey)?;

        let (mlkem_ciphertext, mlkem_secret) = self.mlkem_encapsulation_key.encapsulate();
        let mlkem_secret = Zeroizing::new(mlkem_secret);

        let wrapping_key = Zeroizing::new(derive_wrapping_key(
            x25519_secret.as_ref(),
            mlkem_secret.as_ref(),
        )?);
        let encrypted_key = crate::native_crypto::seal(&wrapping_key, &[0; 12], &[], content_key)?;
        Ok(ContactWrappedKey {
            x25519_ephemeral_public_key,
            mlkem_ciphertext,
            encrypted_key,
        })
    }
}

impl ContactWrappedKey {
    /// Reconstruct a wrapped key from serialized hybrid ciphertext components.
    ///
    /// Returns `Error::InvalidKeyMaterial` if the component bytes are invalid.
    pub fn from_parts(
        x25519_ephemeral_public_key: Vec<u8>,
        mlkem_ciphertext: Vec<u8>,
        encrypted_key: Vec<u8>,
    ) -> Result<Self> {
        if x25519_ephemeral_public_key.len() != X25519_KEY_LEN {
            return Err(Error::InvalidKeyMaterial(
                "X25519 public key bytes have the wrong length".to_string(),
            ));
        }
        let mut x25519_public = [0_u8; X25519_KEY_LEN];
        x25519_public.copy_from_slice(&x25519_ephemeral_public_key);
        let mlkem_ciphertext = ml_kem::Ciphertext::<MlKem768>::try_from(
            mlkem_ciphertext.as_slice(),
        )
        .map_err(|_| {
            Error::InvalidKeyMaterial("ML-KEM ciphertext bytes have the wrong length".to_string())
        })?;
        Ok(Self {
            x25519_ephemeral_public_key: x25519_public,
            mlkem_ciphertext,
            encrypted_key,
        })
    }

    /// Return the ephemeral X25519 public key bytes.
    pub fn x25519_ephemeral_public_key(&self) -> &[u8; X25519_KEY_LEN] {
        &self.x25519_ephemeral_public_key
    }

    /// Return the ML-KEM ciphertext bytes.
    pub fn ciphertext_bytes(&self) -> &[u8] {
        self.mlkem_ciphertext.as_ref()
    }

    /// Return the encrypted content-key bytes.
    pub fn encrypted_key(&self) -> &[u8] {
        &self.encrypted_key
    }
}

struct DecodedPrivateKey {
    x25519_secret_key: Zeroizing<[u8; X25519_KEY_LEN]>,
    mlkem_seed: Zeroizing<Vec<u8>>,
}

fn encode_public_key(key: &ContactPublicKey) -> Vec<u8> {
    let mlkem_public = key.mlkem_encapsulation_key.to_bytes();
    let mut out = Vec::with_capacity(16 + X25519_KEY_LEN + 4 + mlkem_public.len());
    out.extend_from_slice(PUBLIC_MAGIC);
    put_u16(&mut out, HYBRID_KEY_VERSION);
    put_u16(&mut out, HYBRID_ALGORITHM_X25519_MLKEM768);
    out.extend_from_slice(&key.x25519_public_key);
    put_bytes(&mut out, mlkem_public.as_ref());
    out
}

fn decode_public_key(bytes: &[u8]) -> Result<ContactPublicKey> {
    let mut reader = Reader::new(bytes);
    reader.magic(PUBLIC_MAGIC)?;
    reader.version()?;
    reader.algorithm()?;
    let x25519_public = reader.x25519_key()?;
    let mlkem_public = reader.bytes()?;
    reader.done()?;
    let key = ml_kem::kem::Key::<ml_kem::EncapsulationKey768>::try_from(mlkem_public.as_slice())
        .map_err(|_| {
            Error::InvalidKeyMaterial("ML-KEM public key bytes have the wrong length".to_string())
        })?;
    let mlkem_encapsulation_key = ml_kem::EncapsulationKey768::new(&key).map_err(|_| {
        Error::InvalidKeyMaterial("ML-KEM public key bytes are invalid".to_string())
    })?;
    Ok(ContactPublicKey {
        x25519_public_key: x25519_public,
        mlkem_encapsulation_key,
    })
}

fn encode_private_key(
    x25519_secret: &[u8; X25519_KEY_LEN],
    mlkem_seed: &[u8],
) -> Result<SecretVec> {
    let mut out = SecretVec::new();
    out.try_extend_from_slice(PRIVATE_MAGIC)?;
    out.try_extend_from_slice(&HYBRID_KEY_VERSION.to_le_bytes())?;
    out.try_extend_from_slice(&HYBRID_ALGORITHM_X25519_MLKEM768.to_le_bytes())?;
    out.try_extend_from_slice(x25519_secret)?;
    out.try_extend_from_slice(&(mlkem_seed.len() as u32).to_le_bytes())?;
    out.try_extend_from_slice(mlkem_seed)?;
    Ok(out)
}

fn decode_private_key(bytes: &[u8]) -> Result<DecodedPrivateKey> {
    let mut reader = Reader::new(bytes);
    reader.magic(PRIVATE_MAGIC)?;
    reader.version()?;
    reader.algorithm()?;
    let x25519_secret_key = Zeroizing::new(reader.x25519_key()?);
    let mlkem_seed = Zeroizing::new(reader.bytes()?);
    reader.done()?;
    Ok(DecodedPrivateKey {
        x25519_secret_key,
        mlkem_seed,
    })
}

fn derive_wrapping_key(x25519_secret: &[u8], mlkem_secret: &[u8]) -> Result<[u8; 32]> {
    let mut input = Zeroizing::new(Vec::with_capacity(
        4 + x25519_secret.len() + 4 + mlkem_secret.len(),
    ));
    put_bytes(&mut input, x25519_secret);
    put_bytes(&mut input, mlkem_secret);
    crate::native_crypto::check_cpu()?;
    let hkdf = rind::hkdf::Salt::new(&rind::hkdf::HKDF_SHA256, b"lockbox-v1-hybrid-contact-wrap")
        .extract(&input);
    let mut out = Zeroizing::new([0_u8; 32]);
    hkdf.expand(&[b"x25519-mlkem768-chacha20poly1305"], 32)
        .fill(&mut *out)
        .map_err(|_| {
            Error::InvalidKeyMaterial("hybrid wrapping key derivation failed".to_string())
        })?;
    Ok(*out)
}

fn put_u16(out: &mut Vec<u8>, value: u16) {
    out.extend_from_slice(&value.to_le_bytes());
}

fn put_bytes(out: &mut Vec<u8>, bytes: &[u8]) {
    out.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
    out.extend_from_slice(bytes);
}

struct Reader<'a> {
    bytes: &'a [u8],
    offset: usize,
}

impl<'a> Reader<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, offset: 0 }
    }

    fn magic(&mut self, expected: &[u8]) -> Result<()> {
        if self.bytes.get(self.offset..self.offset + expected.len()) != Some(expected) {
            return Err(Error::InvalidKeyMaterial(
                "contact key has invalid magic".to_string(),
            ));
        }
        self.offset += expected.len();
        Ok(())
    }

    fn version(&mut self) -> Result<()> {
        let version = self.u16()?;
        if version != HYBRID_KEY_VERSION {
            return Err(Error::InvalidKeyMaterial(format!(
                "contact key version {version} is not supported"
            )));
        }
        Ok(())
    }

    fn algorithm(&mut self) -> Result<()> {
        let algorithm = self.u16()?;
        if algorithm != HYBRID_ALGORITHM_X25519_MLKEM768 {
            return Err(Error::InvalidKeyMaterial(format!(
                "contact key algorithm {algorithm} is not supported"
            )));
        }
        Ok(())
    }

    fn u16(&mut self) -> Result<u16> {
        if self.offset + 2 > self.bytes.len() {
            return Err(Error::InvalidKeyMaterial(
                "contact key is truncated".to_string(),
            ));
        }
        let value = u16::from_le_bytes([self.bytes[self.offset], self.bytes[self.offset + 1]]);
        self.offset += 2;
        Ok(value)
    }

    fn x25519_key(&mut self) -> Result<[u8; X25519_KEY_LEN]> {
        if self.offset + X25519_KEY_LEN > self.bytes.len() {
            return Err(Error::InvalidKeyMaterial(
                "contact key is missing X25519 material".to_string(),
            ));
        }
        let mut out = [0_u8; X25519_KEY_LEN];
        out.copy_from_slice(&self.bytes[self.offset..self.offset + X25519_KEY_LEN]);
        self.offset += X25519_KEY_LEN;
        Ok(out)
    }

    fn bytes(&mut self) -> Result<Vec<u8>> {
        if self.offset + 4 > self.bytes.len() {
            return Err(Error::InvalidKeyMaterial(
                "contact key is truncated".to_string(),
            ));
        }
        let len = u32::from_le_bytes([
            self.bytes[self.offset],
            self.bytes[self.offset + 1],
            self.bytes[self.offset + 2],
            self.bytes[self.offset + 3],
        ]) as usize;
        self.offset += 4;
        if self.offset + len > self.bytes.len() {
            return Err(Error::InvalidKeyMaterial(
                "contact key field is truncated".to_string(),
            ));
        }
        let out = self.bytes[self.offset..self.offset + len].to_vec();
        self.offset += len;
        Ok(out)
    }

    fn done(&self) -> Result<()> {
        if self.offset != self.bytes.len() {
            return Err(Error::InvalidKeyMaterial(
                "contact key contains trailing bytes".to_string(),
            ));
        }
        Ok(())
    }
}
fn x25519_key(bytes: &[u8; 32]) -> Result<rind::agreement::PrivateKey> {
    crate::native_crypto::check_cpu()?;
    rind::agreement::PrivateKey::from_scalar(&rind::agreement::X25519, bytes)
        .map_err(|_| Error::InvalidKeyMaterial("invalid X25519 private key".to_string()))
}

#[cfg(test)]
mod native_backend_tests {
    #[test]
    fn native_hkdf_preserves_hybrid_domain_and_length_prefixes() {
        let x25519 = [0x35; 32];
        let mlkem = [0xb2; 32];
        let mut input = Vec::new();
        input.extend_from_slice(&32_u32.to_le_bytes());
        input.extend_from_slice(&x25519);
        input.extend_from_slice(&32_u32.to_le_bytes());
        input.extend_from_slice(&mlkem);
        let mut expected = [0; 32];
        hkdf::Hkdf::<sha2::Sha256>::new(Some(b"lockbox-v1-hybrid-contact-wrap"), &input)
            .expand(b"x25519-mlkem768-chacha20poly1305", &mut expected)
            .unwrap();
        assert_eq!(
            super::derive_wrapping_key(&x25519, &mlkem).unwrap(),
            expected
        );
    }
}

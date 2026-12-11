use ml_kem::kem::{Decapsulate, Encapsulate, Kem, KeyExport};
use ml_kem::MlKem1024;
use sha2::{Digest, Sha512_256};
use zeroize::Zeroizing;

use crate::{secret_vec::SecretVec, Error, Result};

const PUBLIC_MAGIC: &[u8; 8] = b"LBX1HPUB";
const PRIVATE_MAGIC: &[u8; 8] = b"LBX1HPRV";
const HYBRID_KEY_VERSION: u16 = 1;
const HYBRID_ALGORITHM_X25519_MLKEM1024: u16 = 2;
const X25519_KEY_LEN: usize = 32;

/// Hybrid X25519 + ML-KEM-1024 contact keypair.
///
/// The private material is stored as a versioned Lockbox binary record in
/// `SecretVec`. The public contact key is cached separately for wrapping new
/// content keys.
pub struct ContactKeyPair {
    private_key_bytes: SecretVec,
    x25519_public_key: [u8; X25519_KEY_LEN],
    mlkem_encapsulation_key: ml_kem::EncapsulationKey1024,
}

/// Public hybrid X25519 + ML-KEM-1024 contact key.
///
/// This key can be shared with a lockbox creator. It can wrap a lockbox content
/// key for the holder of the matching `ContactKeyPair`, but it cannot open a
/// lockbox by itself.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ContactPublicKey {
    x25519_public_key: [u8; X25519_KEY_LEN],
    mlkem_encapsulation_key: ml_kem::EncapsulationKey1024,
}

/// Content key wrapped to a hybrid X25519 + ML-KEM-1024 contact.
#[derive(Debug, Clone)]
pub struct ContactWrappedKey {
    x25519_ephemeral_public_key: [u8; X25519_KEY_LEN],
    mlkem_ciphertext: ml_kem::Ciphertext<MlKem1024>,
    encrypted_key: Vec<u8>,
}

impl ContactKeyPair {
    /// Generate a fresh hybrid X25519 + ML-KEM-1024 keypair.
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

        let (mlkem_decapsulation_key, mlkem_encapsulation_key) = MlKem1024::generate_keypair();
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
            let mlkem_decapsulation_key = ml_kem::DecapsulationKey1024::from_seed(seed);
            let mlkem_secret =
                Zeroizing::new(mlkem_decapsulation_key.decapsulate(&wrapped.mlkem_ciphertext));

            let wrapping_key = Zeroizing::new(derive_wrapping_key(
                x25519_secret.as_ref(),
                &mlkem_secret,
                &wrapped.x25519_ephemeral_public_key,
                &wrapped.mlkem_ciphertext,
                &self.x25519_public_key,
                &self.mlkem_encapsulation_key,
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
                let mlkem_decapsulation_key = ml_kem::DecapsulationKey1024::from_seed(seed);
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
            &mlkem_secret,
            &x25519_ephemeral_public_key,
            &mlkem_ciphertext,
            &self.x25519_public_key,
            &self.mlkem_encapsulation_key,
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
        let mlkem_ciphertext = ml_kem::Ciphertext::<MlKem1024>::try_from(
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
    put_u16(&mut out, HYBRID_ALGORITHM_X25519_MLKEM1024);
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
    let key = ml_kem::kem::Key::<ml_kem::EncapsulationKey1024>::try_from(mlkem_public.as_slice())
        .map_err(|_| {
        Error::InvalidKeyMaterial("ML-KEM public key bytes have the wrong length".to_string())
    })?;
    let mlkem_encapsulation_key = ml_kem::EncapsulationKey1024::new(&key).map_err(|_| {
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
    out.try_extend_from_slice(&HYBRID_ALGORITHM_X25519_MLKEM1024.to_le_bytes())?;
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

// SP 800-227 section 4.6.2, equation (15). Each field has a fixed length
// for this suite. Both parties hash the ciphertexts and recipient keys in
// the same order, binding the wrapping key to this encapsulation.
fn derive_wrapping_key(
    x25519_secret: &[u8],
    mlkem_secret: &ml_kem::SharedKey,
    ephemeral: &[u8; 32],
    ciphertext: &ml_kem::Ciphertext<MlKem1024>,
    recipient_x25519: &[u8; 32],
    recipient_mlkem: &ml_kem::EncapsulationKey1024,
) -> Result<[u8; 32]> {
    // rind rejects non-contributory inputs in PrivateKey::agree.
    if x25519_secret.len() != X25519_KEY_LEN {
        return Err(Error::InvalidKey);
    }
    let mut digest = Sha512_256::new();
    digest.update(x25519_secret);
    digest.update(mlkem_secret);
    digest.update(ephemeral);
    digest.update(ciphertext);
    digest.update(recipient_x25519);
    digest.update(recipient_mlkem.to_bytes());
    digest.update(b"revault-v6/x25519+ml-kem-1024/sha512-256/chacha20-poly1305");
    Ok(digest.finalize().into())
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
        if algorithm != HYBRID_ALGORITHM_X25519_MLKEM1024 {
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
mod tests {
    use super::*;
    use x25519_dalek::{PublicKey as X25519PublicKey, StaticSecret as X25519SecretKey};

    fn hex32(input: &str) -> [u8; 32] {
        assert_eq!(input.len(), 64);
        std::array::from_fn(|i| u8::from_str_radix(&input[2 * i..2 * i + 2], 16).unwrap())
    }

    #[test]
    fn format_six_combiner_known_answer() {
        // RFC 7748 section 6.1 Alice/Bob inputs. Fixed zero-valued ML inputs
        // isolate the combiner. The digest was independently computed with OpenSSL.
        let alice = X25519SecretKey::from(hex32(
            "77076d0a7318a57d3c16c17251b26645df4c2f87ebc0992ab177fba51db92c2a",
        ));
        let ephemeral = X25519PublicKey::from(&alice);
        let bob = X25519PublicKey::from(hex32(
            "de9edb7d7b7dc1b4d35b61c2ece435373f8343c85b78674dadfc7e146f882b4f",
        ));
        let recipient = ml_kem::EncapsulationKey1024::new(&Default::default()).unwrap();
        let key = derive_wrapping_key(
            alice.diffie_hellman(&bob).as_bytes(),
            &Default::default(),
            ephemeral.as_bytes(),
            &Default::default(),
            bob.as_bytes(),
            &recipient,
        )
        .unwrap();
        assert_eq!(
            key,
            hex32("86e1b366a527ba3a6dcdae312cafa019ccd1e58a9d2c1638357c6325d7fbe14a")
        );
    }

    #[test]
    fn wrapping_rejects_noncontributory_x25519_keys() {
        let pair = ContactKeyPair::generate().unwrap();
        let mut public = pair.public_key();
        public.x25519_public_key = [0; 32];
        assert!(matches!(public.encrypt(&[42; 32]), Err(Error::InvalidKey)));
        let mut wrapped = pair.encrypt(&[42; 32]).unwrap();
        wrapped.x25519_ephemeral_public_key = [0; 32];
        assert!(matches!(pair.decrypt(&wrapped), Err(Error::InvalidKey)));
    }
}

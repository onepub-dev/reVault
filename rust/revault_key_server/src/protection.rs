use chacha20poly1305::{
    aead::{Aead, AeadInOut, Payload},
    KeyInit, XChaCha20Poly1305, XNonce,
};
use std::{fmt, io, path::Path, sync::Arc};

/// Optional per-server authenticated storage encryption. Debug never exposes key bytes.
#[derive(Clone, Default)]
pub struct StorageKey(Option<Arc<XChaCha20Poly1305>>);

impl fmt::Debug for StorageKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StorageKey")
            .field("enabled", &self.enabled())
            .finish()
    }
}

pub(crate) fn invalid() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "encrypted server state authentication failed",
    )
}

impl StorageKey {
    /// Construct from an independent random 256-bit database key.
    pub fn new(bytes: &[u8; 32]) -> Self {
        Self(Some(Arc::new(XChaCha20Poly1305::new(bytes.into()))))
    }

    /// Whether persistent records are encrypted.
    pub fn enabled(&self) -> bool {
        self.0.is_some()
    }
    pub(crate) fn overhead(&self) -> usize {
        if self.enabled() {
            40
        } else {
            0
        }
    }

    pub(crate) fn seal(&self, context: &[u8], data: &[u8]) -> io::Result<Vec<u8>> {
        let Some(cipher) = &self.0 else {
            return Ok(data.to_vec());
        };
        let mut nonce = [0u8; 24];
        getrandom::fill(&mut nonce)
            .map_err(|_| io::Error::other("storage nonce generation failed"))?;
        let mut bytes = Vec::with_capacity(data.len() + 40);
        bytes.extend_from_slice(&nonce);
        bytes.extend_from_slice(data);
        let tag = cipher
            .encrypt_inout_detached(&XNonce::from(nonce), context, (&mut bytes[24..]).into())
            .map_err(|_| invalid())?;
        bytes.extend_from_slice(&tag);
        Ok(bytes)
    }

    pub(crate) fn open(&self, context: &[u8], data: &[u8]) -> io::Result<Vec<u8>> {
        let Some(cipher) = &self.0 else {
            return Ok(data.to_vec());
        };
        if data.len() < 40 {
            return Err(invalid());
        }
        cipher
            .decrypt(
                &XNonce::try_from(&data[..24]).map_err(|_| invalid())?,
                Payload {
                    msg: &data[24..],
                    aad: context,
                },
            )
            .map_err(|_| invalid())
    }

    pub(crate) fn read(&self, path: &Path) -> io::Result<Vec<u8>> {
        let raw = std::fs::read(path)?;
        self.open(
            path.file_name().ok_or_else(invalid)?.as_encoded_bytes(),
            &raw,
        )
    }

    pub(crate) fn encode(&self, path: &Path, data: &[u8]) -> io::Result<Vec<u8>> {
        self.seal(
            path.file_name().ok_or_else(invalid)?.as_encoded_bytes(),
            data,
        )
    }
}

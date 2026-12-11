use crate::{Error, Result};
use rind::aead;
use sha2::Digest;

#[cfg(test)]
mod tests;

// Archive digests may buffer content keys or plaintext. Unlike rind's digest
// Context, this implementation wipes its state on drop. Keep the fixed output
// type independent of the backend while retaining that lifecycle guarantee.
pub(crate) struct Sha256(sha2::Sha256);

impl Sha256 {
    pub(crate) fn new() -> Self {
        Self(sha2::Sha256::new())
    }

    pub(crate) fn update(&mut self, bytes: impl AsRef<[u8]>) {
        self.0.update(bytes.as_ref());
    }

    pub(crate) fn finalize(self) -> [u8; 32] {
        self.0.finalize().into()
    }

    pub(crate) fn digest(bytes: impl AsRef<[u8]>) -> [u8; 32] {
        let mut state = Self::new();
        state.update(bytes);
        state.finalize()
    }
}

pub(crate) fn check_cpu() -> Result<()> {
    // rind 0.5 dispatches internally. Preserve the previous backend's
    // AArch64 NEON admission requirement before doing any crypto work.
    #[cfg(target_arch = "aarch64")]
    if !std::arch::is_aarch64_feature_detected!("neon") {
        return Err(Error::SecurityLimitExceeded(
            "rind requires NEON on AArch64".into(),
        ));
    }
    Ok(())
}

pub(crate) fn cipher(key: &[u8; 32]) -> Result<aead::Key> {
    check_cpu()?;
    aead::Key::new(&aead::CHACHA20_POLY1305, key).map_err(|_| Error::InvalidKey)
}

pub(crate) fn nonce(bytes: &[u8]) -> Result<aead::Nonce> {
    Ok(aead::Nonce::assume_unique_for_key(
        bytes.try_into().map_err(|_| Error::CorruptRecord)?,
    ))
}

pub(crate) fn seal(
    key: &[u8; 32],
    nonce_bytes: &[u8; 12],
    aad: &[u8],
    input: &[u8],
) -> Result<Vec<u8>> {
    let cipher = cipher(key)?;
    // Reserve the tag up front so extending the buffer cannot leave a
    // plaintext allocation behind during reallocation.
    let capacity = input.len().checked_add(16).ok_or(Error::InvalidKey)?;
    let mut output = zeroize::Zeroizing::new(Vec::with_capacity(capacity));
    output.extend_from_slice(input);
    cipher
        .seal_in_place_append_tag(nonce(nonce_bytes)?, aad, &mut *output)
        .map_err(|_| Error::InvalidKey)?;
    Ok(std::mem::take(&mut *output))
}

pub(crate) fn open(
    key: &[u8; 32],
    nonce_bytes: &[u8],
    aad: &[u8],
    input: &[u8],
) -> Result<Vec<u8>> {
    let cipher = cipher(key)?;
    let mut output = zeroize::Zeroizing::new(input.to_vec());
    let len = cipher
        .open_in_place(nonce(nonce_bytes)?, aad, &mut output)
        .map_err(|_| Error::InvalidKey)?
        .len();
    output.truncate(len);
    Ok(std::mem::take(&mut *output))
}

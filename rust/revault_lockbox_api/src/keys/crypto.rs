use crate::native_crypto::Sha256;
use crate::native_crypto::{cipher, nonce};
use crate::secret_vec::SecureVec;
use crate::{Error, Result};
use getrandom::fill as getrandom;
use sha2::{Digest, Sha512_256};
use zeroize::Zeroizing;

pub(crate) fn seal_with_random_nonce(
    payload: &[u8],
    key: &[u8],
    aad: &[u8],
) -> Result<([u8; 12], Vec<u8>)> {
    crate::native_crypto::check_cpu()?;
    let content_key = Zeroizing::new(derive_content_key(key));
    let mut nonce_bytes = [0u8; 12];
    getrandom(&mut nonce_bytes).map_err(|err| Error::Io(err.to_string()))?;
    let ciphertext = crate::native_crypto::seal(&content_key, &nonce_bytes, aad, payload)
        .map_err(|_| Error::SecurityLimitExceeded("encryption failed".to_string()))?;
    Ok((nonce_bytes, ciphertext))
}

pub(crate) fn seal_in_place_with_random_nonce(
    payload: &mut [u8],
    key: &[u8],
    aad: &[u8],
) -> Result<([u8; 12], [u8; 16])> {
    crate::native_crypto::check_cpu()?;
    let content_key = Zeroizing::new(derive_content_key(key));
    let cipher = cipher(&content_key)?;
    let mut nonce_bytes = [0u8; 12];
    getrandom(&mut nonce_bytes).map_err(|err| Error::Io(err.to_string()))?;
    let tag = cipher
        .seal_in_place_separate_tag(nonce(&nonce_bytes)?, aad, payload)
        .map_err(|_| Error::SecurityLimitExceeded("encryption failed".to_string()))?;
    Ok((nonce_bytes, tag.as_ref().try_into().expect("16-byte tag")))
}

pub(crate) fn open_with_nonce(
    payload: &[u8],
    key: &[u8],
    nonce_bytes: &[u8],
    aad: &[u8],
) -> Result<Vec<u8>> {
    nonce(nonce_bytes)?;
    crate::native_crypto::check_cpu()?;
    crate::native_crypto::open(
        &Zeroizing::new(derive_content_key(key)),
        nonce_bytes,
        aad,
        payload,
    )
}

/// Authenticate/decrypt an already guarded owned page body without allocating
/// a second body. The caller must retain its wiping owner on every exit.
pub(crate) fn open_in_place_with_nonce(
    payload: &mut [u8],
    key: &[u8],
    nonce_bytes: &[u8],
    aad: &[u8],
) -> Result<usize> {
    let nonce = nonce(nonce_bytes)?;
    payload.len().checked_sub(16).ok_or(Error::InvalidKey)?;
    crate::native_crypto::check_cpu()?;
    let content_key = Zeroizing::new(derive_content_key(key));
    cipher(&content_key)?
        .open_in_place(nonce, aad, payload)
        .map(|message| message.len())
        .map_err(|_| Error::InvalidKey)
}

pub(crate) fn open_with_content_key_secure(
    payload: &mut SecureVec,
    content_key: &[u8; 32],
    nonce_bytes: &[u8],
    aad: &[u8],
) -> Result<()> {
    let nonce = nonce(nonce_bytes)?;
    if payload.len() < 16 {
        return Err(Error::CorruptRecord);
    }
    let cipher = cipher(content_key)?;
    payload.with_mut_bytes(|bytes| {
        cipher
            .open_in_place(nonce, aad, bytes)
            .map(|_| ())
            .map_err(|_| Error::InvalidKey)
    })??;
    payload.truncate(payload.len() - 16)?;
    Ok(())
}

pub(crate) fn seal_with_content_key_secure(
    payload: &mut SecureVec,
    content_key: &[u8; 32],
    aad: &[u8],
) -> Result<[u8; 12]> {
    let mut nonce_bytes = [0u8; 12];
    getrandom(&mut nonce_bytes).map_err(|err| Error::Io(err.to_string()))?;
    let cipher = cipher(content_key)?;
    let tag = payload.with_mut_bytes(|bytes| {
        cipher
            .seal_in_place_separate_tag(nonce(&nonce_bytes)?, aad, bytes)
            .map_err(|_| Error::SecurityLimitExceeded("encryption failed".to_string()))
    })??;
    payload.try_extend_from_slice(tag.as_ref())?;
    Ok(nonce_bytes)
}

pub(crate) fn derive_page_content_key(key: &[u8]) -> [u8; 32] {
    derive_content_key(key)
}

pub(crate) fn strong_checksum(data: &[u8]) -> [u8; 32] {
    let mut hasher = strong_checksum_hasher(data.len() as u64);
    hasher.update(data);
    hasher.finalize()
}

/// Incremental checksum with domain and total-length binding.
pub(crate) fn strong_checksum_hasher(length: u64) -> Sha256 {
    let mut hasher = Sha256::new();
    hasher.update(b"lockbox-v1-public-checksum/sha256");
    hasher.update(length.to_le_bytes());
    hasher
}

pub(crate) fn metadata_auth_tag(key: &[u8], message: &[u8]) -> [u8; 24] {
    let key = rind::hmac::Key::new(&rind::hmac::HMAC_SHA512, key);
    let mut mac = rind::hmac::Context::with_key(&key);
    mac.update(b"revault-v6-header-metadata-auth/hmac-sha512");
    mac.update(&(message.len() as u64).to_le_bytes());
    mac.update(message);
    let digest = mac.sign();
    let mut tag = [0u8; 24];
    tag.copy_from_slice(&digest.as_ref()[..24]);
    tag
}

fn derive_content_key(key: &[u8]) -> [u8; 32] {
    let mut hasher = Sha512_256::new();
    hasher.update(b"revault-v6-content-key/chacha20poly1305");
    hasher.update((key.len() as u64).to_le_bytes());
    hasher.update(key);
    hasher.finalize().into()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn owned_in_place_open_matches_allocating_authentication_and_errors() {
        let key = b"in-place test key";
        let aad = b"authenticated test header";
        let plaintext = vec![0x6a; 4097];
        let (nonce, ciphertext) = seal_with_random_nonce(&plaintext, key, aad).unwrap();
        let mut cases = vec![(
            ciphertext.clone(),
            key.to_vec(),
            nonce.to_vec(),
            aad.to_vec(),
        )];
        for index in [0, ciphertext.len() - 1] {
            let mut changed = ciphertext.clone();
            changed[index] ^= 1;
            cases.push((changed, key.to_vec(), nonce.to_vec(), aad.to_vec()));
        }
        cases.push((
            ciphertext.clone(),
            b"wrong key".to_vec(),
            nonce.to_vec(),
            aad.to_vec(),
        ));
        cases.push((
            ciphertext.clone(),
            key.to_vec(),
            nonce.to_vec(),
            b"wrong header".to_vec(),
        ));
        let mut wrong_nonce = nonce;
        wrong_nonce[0] ^= 1;
        cases.push((
            ciphertext.clone(),
            key.to_vec(),
            wrong_nonce.to_vec(),
            aad.to_vec(),
        ));
        for len in [0, 1, 15] {
            cases.push((
                ciphertext[..len].to_vec(),
                key.to_vec(),
                nonce.to_vec(),
                aad.to_vec(),
            ));
        }
        for len in [0, 11, 13] {
            cases.push((ciphertext.clone(), key.to_vec(), vec![0; len], aad.to_vec()));
        }
        for (index, (input, key, nonce, aad)) in cases.into_iter().enumerate() {
            let expected = open_with_nonce(&input, &key, &nonce, &aad);
            let mut guarded = crate::page_buffer::SensitiveBytes::new(input, true);
            let pointer = guarded.as_ptr();
            let capacity = guarded.capacity();
            let actual = open_in_place_with_nonce(&mut guarded, &key, &nonce, &aad);
            assert_eq!(guarded.as_ptr(), pointer);
            assert_eq!(guarded.capacity(), capacity);
            match (expected, actual) {
                (Ok(expected), Ok(len)) => {
                    assert_eq!(index, 0);
                    assert_eq!(&guarded[..len], expected);
                    assert_eq!(expected, plaintext);
                }
                (Err(expected), Err(actual)) => assert_eq!(
                    std::mem::discriminant(&expected),
                    std::mem::discriminant(&actual)
                ),
                _ => panic!("allocating and in-place authentication differ"),
            }
        }
    }

    #[test]
    fn seal_with_random_nonce_uses_unique_nonce() {
        let key = b"secret";
        let aad = b"test-aad";
        let (first_nonce, first) = seal_with_random_nonce(b"payload", key, aad).unwrap();
        let (second_nonce, second) = seal_with_random_nonce(b"payload", key, aad).unwrap();

        assert_ne!(first, second);
        assert_ne!(first_nonce, second_nonce);
        assert_eq!(
            open_with_nonce(&first, key, &first_nonce, aad).unwrap(),
            b"payload"
        );
        assert_eq!(
            open_with_nonce(&second, key, &second_nonce, aad).unwrap(),
            b"payload"
        );
    }
}

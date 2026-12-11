use super::*;
use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{ChaCha20Poly1305, Key, Nonce};

#[test]
fn secret_owners_require_zeroization_on_drop() {
    fn wipes<T: zeroize::ZeroizeOnDrop>() {}
    wipes::<rind::aead::Key>();
    wipes::<rind::agreement::PrivateKey>();
    wipes::<rind::agreement::SharedSecret>();
    wipes::<rind::ed25519::KeyPair>();
    wipes::<rind::hmac::Key>();
    wipes::<rind::hmac::Context>();
    wipes::<sha2::Sha256>();
    wipes::<sha2::Sha512_256>();
}

#[test]
fn native_aead_matches_rustcrypto_bytes_and_rejects_tampering() {
    let key = [0x39; 32];
    let nonce_bytes = [0x82; 12];
    let aad = b"persisted page header";
    let old = ChaCha20Poly1305::new(&Key::from(key));
    for length in [0, 1, 15, 16, 17, 63, 64, 65, 4097] {
        let plain: Vec<u8> = (0..length).map(|i| (i % 251) as u8).collect();
        let expected = old
            .encrypt(&Nonce::from(nonce_bytes), Payload { msg: &plain, aad })
            .unwrap();
        let actual = seal(&key, &nonce_bytes, aad, &plain).unwrap();
        assert_eq!(actual, expected);
        assert_eq!(open(&key, &nonce_bytes, aad, &expected).unwrap(), plain);
        assert_eq!(
            old.decrypt(&Nonce::from(nonce_bytes), Payload { msg: &actual, aad })
                .unwrap(),
            plain
        );
        let mut detached = plain.clone();
        let tag = cipher(&key)
            .unwrap()
            .seal_in_place_separate_tag(nonce(&nonce_bytes).unwrap(), aad, &mut detached)
            .unwrap();
        detached.extend_from_slice(tag.as_ref());
        assert_eq!(detached, expected);
        for index in [0, actual.len() - 1] {
            let mut changed = actual.clone();
            changed[index] ^= 1;
            assert!(matches!(
                open(&key, &nonce_bytes, aad, &changed),
                Err(Error::InvalidKey)
            ));
        }
        assert!(matches!(
            open(&[0x38; 32], &nonce_bytes, aad, &actual),
            Err(Error::InvalidKey)
        ));
        assert!(matches!(
            open(&key, &[0x83; 12], aad, &actual),
            Err(Error::InvalidKey)
        ));
        assert!(matches!(
            open(&key, &nonce_bytes, b"changed header", &actual),
            Err(Error::InvalidKey)
        ));
    }
    for length in 0..16 {
        assert!(matches!(
            open(&key, &nonce_bytes, aad, &vec![0; length]),
            Err(Error::InvalidKey)
        ));
    }
}

#[test]
fn domain_separated_hashes_and_mac_preserve_bytes() {
    use hmac::{Hmac, Mac};
    for data in [&b""[..], &b"content"[..], &[0x7a; 129][..]] {
        let mut expected = rind::digest::Context::new(&rind::digest::SHA256);
        expected.update(b"lockbox-v1-public-checksum/sha256");
        expected.update(&(data.len() as u64).to_le_bytes());
        expected.update(data);
        assert_eq!(
            crate::crypto::strong_checksum(data).as_slice(),
            expected.finish().as_ref()
        );
        use sha2::Digest;
        let mut expected = sha2::Sha512_256::new();
        expected.update(b"revault-v6-content-key/chacha20poly1305");
        expected.update((data.len() as u64).to_le_bytes());
        expected.update(data);
        assert_eq!(
            crate::crypto::derive_page_content_key(data).as_slice(),
            expected.finalize().as_slice()
        );
        let mut expected = Hmac::<sha2::Sha512>::new_from_slice(data).unwrap();
        expected.update(b"revault-v6-header-metadata-auth/hmac-sha512");
        expected.update(&(data.len() as u64).to_le_bytes());
        expected.update(data);
        assert_eq!(
            crate::crypto::metadata_auth_tag(data, data).as_slice(),
            &expected.finalize().into_bytes()[..24]
        );
    }
}

#[test]
fn native_ed25519_seed_signatures_and_x25519_scalars_preserve_bytes() {
    use ed25519_dalek::Signer;
    check_cpu().unwrap();
    for seed in [[0; 32], [0x42; 32], [0xff; 32]] {
        let old = ed25519_dalek::SigningKey::from_bytes(&seed);
        let native = rind::ed25519::KeyPair::from_seed(&seed).unwrap();
        assert_eq!(native.public_key().as_ref(), old.verifying_key().as_bytes());
        let message = b"lockbox owner commit";
        let signature = old.sign(message);
        assert_eq!(native.sign(message).as_ref(), signature.to_bytes());
        rind::ed25519::PublicKey::new(old.verifying_key().as_bytes())
            .unwrap()
            .verify(message, &signature.to_bytes())
            .unwrap();

        let old = x25519_dalek::StaticSecret::from(seed);
        let native =
            rind::agreement::PrivateKey::from_scalar(&rind::agreement::X25519, &seed).unwrap();
        assert_eq!(
            native.public_key().as_ref(),
            x25519_dalek::PublicKey::from(&old).as_bytes()
        );
        let peer = x25519_dalek::PublicKey::from(&x25519_dalek::StaticSecret::from([0x95; 32]));
        assert_eq!(
            native.agree(peer.as_bytes()).unwrap().as_ref(),
            old.diffie_hellman(&peer).as_bytes()
        );
    }
}

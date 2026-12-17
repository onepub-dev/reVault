use super::*;
use security_framework::{
    access_control::{ProtectionMode, SecAccessControl},
    item::{ItemClass, ItemSearchOptions, KeyClass, Location, Reference, SearchResult},
    key::{Algorithm, GenerateKeyOptions, KeyType, SecKey, Token},
};
pub(super) const NAME: &str = "Secure Enclave (user Keychain)";
const ALGORITHM: Algorithm = Algorithm::ECIESEncryptionCofactorX963SHA256AESGCM;
pub(super) fn seal(name: &str, data: &[u8]) -> Result<Zeroizing<Vec<u8>>> {
    let mut options = GenerateKeyOptions::default();
    // kSecAccessControlPrivateKeyUsage, with no interactive presence flag.
    let access = SecAccessControl::create_with_protection(
        Some(ProtectionMode::AccessibleAfterFirstUnlockThisDeviceOnly),
        1 << 30,
    )
    .map_err(|_| INVALID)?;
    options
        .set_key_type(KeyType::ec_sec_prime_random())
        .set_size_in_bits(256)
        .set_label(name)
        .set_token(Token::SecureEnclave)
        .set_location(Location::DataProtectionKeychain)
        .set_access_control(access);
    let private = SecKey::new(&options).map_err(|_| {
        Error::Parse("Secure Enclave or signed application Keychain access unavailable")
    })?;
    Ok(Zeroizing::new(
        private
            .public_key()
            .ok_or(INVALID)?
            .encrypt_data(ALGORITHM, data)
            .map_err(|_| INVALID)?,
    ))
}
pub(super) fn unseal(name: &str, data: &[u8]) -> Result<Zeroizing<Vec<u8>>> {
    let results = ItemSearchOptions::new()
        .ignore_legacy_keychains()
        .class(ItemClass::key())
        .key_class(KeyClass::private())
        .label(name)
        .load_refs(true)
        .search()
        .map_err(|_| INVALID)?;
    let [SearchResult::Ref(Reference::Key(key))] = results.as_slice() else {
        return Err(INVALID);
    };
    Ok(Zeroizing::new(
        key.decrypt_data(ALGORITHM, data).map_err(|_| INVALID)?,
    ))
}

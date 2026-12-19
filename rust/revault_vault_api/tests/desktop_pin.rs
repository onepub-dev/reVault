//! Opt-in check for the real OS credential store, run on disposable CI hosts.
#![cfg(any(target_os = "macos", windows))]

use revault_vault_api::{encode_hex, ProfileEnrollment, SecretString, VaultDirectory};

struct TemporaryEntry(keyring::Entry);

impl Drop for TemporaryEntry {
    fn drop(&mut self) {
        let _ = self.0.delete_credential();
    }
}

#[test]
#[ignore = "writes a disposable entry to the current desktop credential store"]
fn desktop_pin_native_store() {
    let root = tempfile::tempdir().unwrap();
    let password = SecretString::try_from_slice(b"disposable native store test Vault").unwrap();
    let recovery = SecretString::try_from_slice(b"disposable native store recovery").unwrap();
    let vault = VaultDirectory::open_or_create(root.path(), &password).unwrap();
    let factors = ProfileEnrollment::desktop_pin("012345", recovery.try_clone().unwrap()).unwrap();
    // Only the OS API can simulate losing the keyring independently of the Vault.
    let id = format!("profile-pin-{}", encode_hex(factors.challenge()));
    let entry = TemporaryEntry(keyring::Entry::new("dev.onepub.lockbox.vault", &id).unwrap());
    vault.create_protected_profile("test", factors).unwrap();
    assert!(vault.unlock_desktop_pin("test", "654321").is_err());
    drop(vault);
    let vault = VaultDirectory::open_or_create(root.path(), &password).unwrap();
    vault.unlock_desktop_pin("test", "012345").unwrap().lock();
    entry.0.delete_credential().unwrap();
    assert!(vault.unlock_desktop_pin("test", "012345").is_err());
    vault
        .unlock_protected_profile("test", &recovery)
        .unwrap()
        .lock();
}

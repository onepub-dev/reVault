use revault_lockbox_api::{OwnerSigningKeyPair, Signing, VariableName};
use revault_vault_api::{ProfileEnrollment, SecretString, VaultDirectory};

#[test]
fn protected_password_profile_supports_public_lockbox_api() {
    let root = tempfile::tempdir().unwrap();
    let vault_password =
        SecretString::try_from_slice(b"independent test vault passphrase").unwrap();
    let profile_passphrase =
        SecretString::try_from_slice(b"independent profile passphrase").unwrap();
    let vault = VaultDirectory::open_or_create(root.path(), &vault_password).unwrap();
    vault
        .create_protected_password_profile(
            "deployment",
            ProfileEnrollment::new(profile_passphrase.try_clone().unwrap()).unwrap(),
        )
        .unwrap();
    let profile = vault
        .unlock_protected_profile("deployment", &profile_passphrase)
        .unwrap();
    assert!(profile.is_password().unwrap());
    let signer = OwnerSigningKeyPair::generate().unwrap();
    let path = root.path().join("deployment.lbox");
    let name = VariableName::new("STATUS").unwrap();

    let mut created = profile.create_password_lockbox(&path, &signer).unwrap();
    created.set_variable(&name, "created").unwrap();
    created.commit().unwrap();
    drop(created);

    assert_eq!(
        profile.open(&path).unwrap().get_variable(&name).unwrap(),
        Some("created".to_owned())
    );
    assert!(profile.open_for_write(&path).is_err());
    let mut opened = profile
        .open_password_for_write(&path, Signing::Owner(&signer))
        .unwrap();
    opened.set_variable(&name, "updated").unwrap();
    opened.commit().unwrap();
    drop(opened);
    assert_eq!(
        profile.open(&path).unwrap().get_variable(&name).unwrap(),
        Some("updated".to_owned())
    );
}

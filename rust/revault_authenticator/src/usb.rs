use super::*;
use cmd::{
    get_assertion::HmacSecretRequest, make_credential::CredProtect, Authenticator,
    MakeCredentialOptions,
};

fn open() -> Result<Authenticator> {
    let mut auth = Authenticator::open(&device::single()?)?;
    let info = auth.info()?;
    if !info.hmac_secret() || !info.supports_pin_protocol_v1() {
        return Err(Error::Parse(
            "key needs hmac-secret and CTAP PIN protocol 1",
        ));
    }
    Ok(auth)
}

pub fn capabilities() -> Result<bool> {
    Ok(open()?.info()?.client_pin_set())
}

fn pin(policy: Verification<'_>) -> Result<Option<&str>> {
    match policy {
        Verification::Touch => Ok(None),
        Verification::Verified(Some(value)) if !value.is_empty() => Ok(Some(value)),
        _ => Err(Error::Parse("FIDO2 PIN required")),
    }
}

pub(super) fn register(policy: Verification<'_>) -> Result<(Vec<u8>, CredentialPublicKey)> {
    let pin = pin(policy)?;
    let credential = open()?.make_credential(
        RP,
        &rand::random(),
        &MakeCredentialOptions {
            pin,
            cred_protect: pin.map(|_| CredProtect::Required),
            ..Default::default()
        },
    )?;
    check_auth_data(&credential.attestation.auth_data, pin.is_some())?;
    if pin.is_some() && credential.extensions.cred_protect != Some(3) {
        return Err(Error::Parse(
            "key did not enforce required user verification",
        ));
    }
    Ok((credential.id, credential.public_key))
}

pub(super) fn assert_key(
    policy: Verification<'_>,
    salt: &[u8; 32],
    id: &[u8],
    key: &CredentialPublicKey,
) -> Result<Output> {
    // WebAuthn PRF domain separation. Windows applies this internally.
    let salt = Sha256::new()
        .chain_update(b"WebAuthn PRF\0")
        .chain_update(salt)
        .finalize()
        .into();
    let result = open()?.get_hmac_secret(&HmacSecretRequest {
        rp_id: RP,
        client_data_hash: &rand::random(),
        cred_id: id,
        salt: &salt,
        salt2: None,
        pin: pin(policy)?,
        public_key: Some(key),
        request_cred_blob: false,
    })?;
    Ok(Zeroizing::new(result.secret.0))
}

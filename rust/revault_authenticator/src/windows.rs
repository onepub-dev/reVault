//! Windows mediates access to external keys and owns PIN collection.
use super::*;
use std::ptr::{from_mut, null_mut};
use windows_sys::{
    core::w,
    Win32::{Networking::WindowsWebServices::*, UI::WindowsAndMessaging::GetForegroundWindow},
};

pub fn capabilities() -> Result<bool> {
    // SAFETY: no input or output pointers.
    if unsafe { WebAuthNGetApiVersionNumber() } < 6 {
        return Err(Error::Parse(
            "Windows WebAuthn API 6 or newer is required for PRF",
        ));
    }
    Ok(true)
}

fn client(policy: Verification<'_>, operation: &str) -> Result<Vec<u8>> {
    if !matches!(policy, Verification::Verified(None)) {
        return Err(Error::Parse(
            "Windows requires system user verification. Touch-only is unavailable",
        ));
    }
    capabilities()?;
    let challenge =
        base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(rand::random::<[u8; 32]>());
    Ok(format!(
        r#"{{"type":"webauthn.{operation}","challenge":"{challenge}","origin":"https://{RP}"}}"#
    )
    .into_bytes())
}
fn client_data(json: &mut [u8]) -> WEBAUTHN_CLIENT_DATA {
    WEBAUTHN_CLIENT_DATA {
        dwVersion: 1,
        cbClientDataJSON: json.len() as u32,
        pbClientDataJSON: json.as_mut_ptr(),
        pwszHashAlgId: w!("SHA-256"),
    }
}

// SAFETY: callers must supply a WebAuthn-owned output buffer before freeing the result.
unsafe fn bytes(ptr: *mut u8, len: u32) -> Result<Vec<u8>> {
    if ptr.is_null() || len == 0 || len > 65536 {
        return Err(Error::Parse("invalid WebAuthn response length"));
    }
    Ok(unsafe { std::slice::from_raw_parts(ptr, len as usize) }.to_vec())
}

fn descriptors<'a>(ids: impl Iterator<Item = &'a [u8]>) -> Vec<WEBAUTHN_CREDENTIAL> {
    ids.map(|id| WEBAUTHN_CREDENTIAL {
        dwVersion: 1,
        cbId: id.len() as u32,
        pbId: id.as_ptr().cast_mut(),
        pwszCredentialType: w!("public-key"),
    })
    .collect()
}
pub(super) fn enrol(
    policy: Verification<'_>,
    salt: &[u8; 32],
    existing: &[Vec<u8>],
) -> Result<(Vec<u8>, CredentialPublicKey, Output)> {
    let pair = register(policy, existing)?;
    let output = assert_key(policy, salt, std::slice::from_ref(&pair))?;
    Ok((pair.0, pair.1, output))
}
fn register(
    policy: Verification<'_>,
    existing: &[Vec<u8>],
) -> Result<(Vec<u8>, CredentialPublicKey)> {
    let mut json = client(policy, "create")?;
    let mut user_id = rand::random::<[u8; 32]>();
    let rp = WEBAUTHN_RP_ENTITY_INFORMATION {
        dwVersion: 1,
        pwszId: w!("revault.local"),
        pwszName: w!("reVault"),
        ..Default::default()
    };
    let user = WEBAUTHN_USER_ENTITY_INFORMATION {
        dwVersion: 1,
        cbId: 32,
        pbId: user_id.as_mut_ptr(),
        pwszName: w!("Profile"),
        pwszDisplayName: w!("reVault Profile"),
        ..Default::default()
    };
    let mut alg = WEBAUTHN_COSE_CREDENTIAL_PARAMETER {
        dwVersion: 1,
        pwszCredentialType: w!("public-key"),
        lAlg: -7,
    };
    let params = WEBAUTHN_COSE_CREDENTIAL_PARAMETERS {
        cCredentialParameters: 1,
        pCredentialParameters: &mut alg,
    };
    let mut protect = WEBAUTHN_CRED_PROTECT_EXTENSION_IN {
        dwCredProtect: 3,
        bRequireCredProtect: 1,
    };
    let mut ext = WEBAUTHN_EXTENSION {
        pwszExtensionIdentifier: w!("credProtect"),
        cbExtension: size_of_val(&protect) as u32,
        pvExtension: from_mut(&mut protect).cast(),
    };
    let mut excluded = descriptors(existing.iter().map(Vec::as_slice));
    let opts = WEBAUTHN_AUTHENTICATOR_MAKE_CREDENTIAL_OPTIONS {
        CredentialList: if excluded.is_empty() {
            Default::default()
        } else {
            WEBAUTHN_CREDENTIALS {
                cCredentials: excluded.len() as u32,
                pCredentials: excluded.as_mut_ptr(),
            }
        },
        dwVersion: 6,
        dwTimeoutMilliseconds: 60000,
        bEnablePrf: 1,
        dwAuthenticatorAttachment: WEBAUTHN_AUTHENTICATOR_ATTACHMENT_CROSS_PLATFORM,
        dwUserVerificationRequirement: WEBAUTHN_USER_VERIFICATION_REQUIREMENT_REQUIRED,
        Extensions: WEBAUTHN_EXTENSIONS {
            cExtensions: 1,
            pExtensions: &mut ext,
        },
        ..Default::default()
    };
    let mut result = null_mut();
    // SAFETY: input buffers live through the synchronous call. Copy data before freeing.
    let data = unsafe {
        if WebAuthNAuthenticatorMakeCredential(
            GetForegroundWindow(),
            &rp,
            &user,
            &params,
            &client_data(&mut json),
            &opts,
            &mut result,
        ) < 0
            || result.is_null()
        {
            return Err(Error::Parse(
                "Windows security key registration failed or was cancelled",
            ));
        }
        let data = bytes((*result).pbAuthenticatorData, (*result).cbAuthenticatorData);
        WebAuthNFreeCredentialAttestation(result);
        data?
    };
    check_auth_data(&data, true)?;
    if data.len() < 55 || data[32] & 0x40 == 0 {
        return Err(Error::Parse("missing attested credential"));
    }
    let end = 55 + u16::from_be_bytes([data[53], data[54]]) as usize;
    let id = data
        .get(55..end)
        .ok_or(Error::Parse("invalid credential ID"))?;
    Ok((id.to_vec(), cose::parse_authdata_pubkey(&data, end)?.0))
}

pub(super) fn assert_key(
    policy: Verification<'_>,
    salt: &[u8; 32],
    allowed: &[Allowed],
) -> Result<Output> {
    let mut json = client(policy, "get")?;
    let ids: Vec<_> = allowed.iter().map(|(id, _)| id.as_slice()).collect();
    let mut creds = descriptors(ids.iter().copied());
    let mut input = WEBAUTHN_HMAC_SECRET_SALT {
        cbFirst: 32,
        pbFirst: salt.as_ptr().cast_mut(),
        ..Default::default()
    };
    let mut salts = WEBAUTHN_HMAC_SECRET_SALT_VALUES {
        pGlobalHmacSalt: &mut input,
        ..Default::default()
    };
    let opts = WEBAUTHN_AUTHENTICATOR_GET_ASSERTION_OPTIONS {
        dwVersion: 6,
        dwTimeoutMilliseconds: 60000,
        CredentialList: WEBAUTHN_CREDENTIALS {
            cCredentials: creds.len() as u32,
            pCredentials: creds.as_mut_ptr(),
        },
        dwAuthenticatorAttachment: WEBAUTHN_AUTHENTICATOR_ATTACHMENT_CROSS_PLATFORM,
        dwUserVerificationRequirement: WEBAUTHN_USER_VERIFICATION_REQUIREMENT_REQUIRED,
        pHmacSecretSaltValues: &mut salts,
        ..Default::default()
    };
    let mut result = null_mut();
    // SAFETY: all inputs remain valid until the OS returns. The closure borrows
    // only versioned output fields and completes before the matching free.
    unsafe {
        if WebAuthNAuthenticatorGetAssertion(
            GetForegroundWindow(),
            w!("revault.local"),
            &client_data(&mut json),
            &opts,
            &mut result,
        ) < 0
            || result.is_null()
        {
            return Err(Error::Parse(
                "Windows security key verification failed or was cancelled",
            ));
        }
        let output = (|| {
            if (*result).dwVersion < 3 {
                return Err(Error::Parse("unexpected WebAuthn credential"));
            }
            let id = bytes((*result).Credential.pbId, (*result).Credential.cbId)?;
            let key = &allowed[selected_index(&ids, Some(&id))?].1;
            let mut signed = bytes((*result).pbAuthenticatorData, (*result).cbAuthenticatorData)?;
            check_auth_data(&signed, true)?;
            signed.extend_from_slice(&Sha256::digest(&json));
            key.verify(
                &signed,
                &bytes((*result).pbSignature, (*result).cbSignature)?,
            )?;
            let secret = (*result)
                .pHmacSecret
                .as_ref()
                .filter(|s| s.cbFirst == 32 && !s.pbFirst.is_null())
                .ok_or(Error::Parse("missing WebAuthn PRF output"))?;
            let mut output = Zeroizing::new([0; 32]);
            output.copy_from_slice(std::slice::from_raw_parts(secret.pbFirst, 32));
            Ok(output)
        })();
        WebAuthNFreeAssertion(result);
        output
    }
}

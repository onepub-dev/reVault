use super::*;
use windows_sys::Win32::Security::Cryptography::*;
pub(super) const NAME: &str = "TPM (Microsoft Platform Crypto Provider)";
struct Handle(usize);
impl Drop for Handle {
    fn drop(&mut self) {
        // SAFETY: only nonzero provider/key handles returned by CNG are freed.
        if self.0 != 0 {
            unsafe {
                NCryptFreeObject(self.0);
            }
        }
    }
}
fn check(status: i32) -> Result<()> {
    if status == 0 {
        Ok(())
    } else {
        Err(Error::Parse("Windows TPM user key unavailable"))
    }
}
fn crypt(name: &str, data: &[u8], create: bool) -> Result<Zeroizing<Vec<u8>>> {
    let name: Vec<u16> = name.encode_utf16().chain([0]).collect();
    let mut provider = Handle(0);
    let mut key = Handle(0);
    let padding = BCRYPT_OAEP_PADDING_INFO {
        pszAlgId: BCRYPT_SHA256_ALGORITHM,
        ..Default::default()
    };
    let mut output = Zeroizing::new(vec![0; 512]);
    let mut size = 0;
    // SAFETY: live buffers and handles for synchronous CNG calls. Omitting
    // NCRYPT_MACHINE_KEY_FLAG scopes the persistent key to the current user.
    unsafe {
        check(NCryptOpenStorageProvider(
            &mut provider.0,
            MS_PLATFORM_CRYPTO_PROVIDER,
            0,
        ))?;
        if create {
            check(NCryptCreatePersistedKey(
                provider.0,
                &mut key.0,
                BCRYPT_RSA_ALGORITHM,
                name.as_ptr(),
                0,
                0,
            ))?;
            check(NCryptSetProperty(
                key.0,
                NCRYPT_LENGTH_PROPERTY,
                2048u32.to_le_bytes().as_ptr(),
                4,
                0,
            ))?;
            check(NCryptFinalizeKey(key.0, NCRYPT_SILENT_FLAG))?;
        } else {
            check(NCryptOpenKey(
                provider.0,
                &mut key.0,
                name.as_ptr(),
                0,
                NCRYPT_SILENT_FLAG,
            ))?;
        }
        let operation = if create { NCryptEncrypt } else { NCryptDecrypt };
        check(operation(
            key.0,
            data.as_ptr(),
            data.len() as u32,
            std::ptr::from_ref(&padding).cast(),
            output.as_mut_ptr(),
            output.len() as u32,
            &mut size,
            NCRYPT_PAD_OAEP_FLAG | NCRYPT_SILENT_FLAG,
        ))?;
    }
    output.truncate(size as usize);
    Ok(output)
}
pub(super) fn seal(name: &str, data: &[u8]) -> Result<Zeroizing<Vec<u8>>> {
    crypt(name, data, true)
}
pub(super) fn unseal(name: &str, data: &[u8]) -> Result<Zeroizing<Vec<u8>>> {
    crypt(name, data, false)
}

//! Native file operations shared by the language facades.
use super::*;

/// Opens, creates, or atomically replaces a native lockbox and retains its lock.
///
/// `mode` is UTF-8 `open`, `read`, `write`, `create`, or `replace`. `credential` is `password`,
/// `content-key`, `contact`, `vault`, or `unencrypted`. `secret` contains UTF-8
/// password bytes or a raw content key, and is empty for contact and unencrypted
/// credentials. Unencrypted access opens existing plaintext files read-only;
/// it accepts no signer, contact, or secret. `contact` is a public key
/// for creation, a private keypair for contact opening, or an open VaultDirectory
/// for vault credential resolution. Otherwise it must be null. Vault resolution
/// is process-local, uses remembered passwords/profile keys, and never uses the agent.
/// A null signer on open selects shared read-only access; a supplied signer
/// selects exclusive write access. Explicit `read` and `write` select access
/// independently of the signer; signed archives still require a signer to write.
/// Password creation without a signer is unsigned. Other creation generates one.
/// Runtime tuning has the same contract as `lockbox_open_with_options`.
/// Close with `lockbox_free`; mutations persist through `lockbox_commit`.
///
/// # Safety
/// Pointer/length inputs must be readable for this call. Non-null opaque keys
/// must be live handles of the documented type. The returned handle is owned.
#[no_mangle]
pub unsafe extern "C" fn lockbox_file(
    path: *const c_char,
    path_len: usize,
    mode: *const c_char,
    mode_len: usize,
    credential: *const c_char,
    credential_len: usize,
    secret: *const u8,
    secret_len: usize,
    contact: *const c_void,
    signer: *const c_void,
    cache_mode: *const c_char,
    cache_len: usize,
    cache_bytes: u64,
    workload: *const c_char,
    workload_len: usize,
    worker: *const c_char,
    worker_len: usize,
    jobs: usize,
) -> *mut c_void {
    let result = (|| -> LockboxResult<Lockbox> {
        let invalid = || {
            revault_lockbox_api::Error::InvalidOperation("invalid file operation arguments".into())
        };
        let path = unsafe { input_str(path, path_len) }.ok_or_else(invalid)?;
        let mode = unsafe { input_str(mode, mode_len) }.ok_or_else(invalid)?;
        let credential = unsafe { input_str(credential, credential_len) }.ok_or_else(invalid)?;
        let secret = unsafe { input(secret, secret_len) }.ok_or_else(invalid)?;
        if path.is_empty()
            || path.contains('\0')
            || !matches!(mode, "open" | "read" | "write" | "create" | "replace")
        {
            return Err(invalid());
        }
        if credential == "protected-profile" {
            let profile = unsafe {
                contact
                    .cast::<revault_vault_api::ProtectedProfile>()
                    .as_ref()
            }
            .ok_or_else(invalid)?;
            if !secret.is_empty() || mode == "replace" {
                return Err(invalid());
            }
            let options = lockbox_options(
                cache_mode,
                cache_len,
                cache_bytes,
                workload,
                workload_len,
                worker,
                worker_len,
                jobs,
            )
            .map_err(revault_lockbox_api::Error::InvalidOperation)?;
            let signer = unsafe { signer.cast::<OwnerSigningKeyPair>().as_ref() };
            return match (mode, profile.is_password()?, signer) {
                ("read" | "open", _, None) => {
                    profile.open_profile_reader(std::path::Path::new(path), options)
                }
                ("create", false, None) => profile.create(path),
                ("write", false, None) => profile.open_for_write(path),
                ("create", true, Some(owner)) => profile.create_password_lockbox(path, owner),
                ("write", true, Some(owner)) => profile
                    .open_password_for_write(path, revault_lockbox_api::Signing::Owner(owner)),
                _ => Err(invalid()),
            };
        }
        if matches!(credential, "contact" | "vault") == contact.is_null()
            || (matches!(credential, "contact" | "vault") && !secret.is_empty())
            || (credential == "vault" && !matches!(mode, "open" | "read" | "write"))
            || (credential == "unencrypted"
                && (!matches!(mode, "open" | "read")
                    || !secret.is_empty()
                    || !signer.is_null()
                    || !contact.is_null()))
        {
            return Err(invalid());
        }
        let options = lockbox_options(
            cache_mode,
            cache_len,
            cache_bytes,
            workload,
            workload_len,
            worker,
            worker_len,
            jobs,
        )
        .map_err(revault_lockbox_api::Error::InvalidOperation)?;
        let signer = if signer.is_null() {
            None
        } else {
            Some(unsafe { &*signer.cast::<OwnerSigningKeyPair>() })
        };
        let password = if credential == "password" {
            Some(SecretString::try_from_slice(secret)?)
        } else {
            None
        };
        let path = std::path::Path::new(path);
        let writable = mode == "write" || (mode == "open" && signer.is_some());
        if matches!(mode, "open" | "read" | "write") {
            if credential == "vault" {
                return open_from_vault(
                    path,
                    unsafe { &*contact.cast::<VaultDirectoryHandle>() },
                    signer,
                    options,
                    writable,
                );
            }
            let open = match credential {
                "unencrypted" => LockboxOpen::Unencrypted,
                "password" => LockboxOpen::Password(password.as_ref().unwrap()),
                "content-key" => {
                    LockboxOpen::ContentKey(revault_lockbox_api::SecretVec::try_from_slice(secret)?)
                }
                "contact" => LockboxOpen::ContactKeyPair(ContactKeyPair::from_private_key_record(
                    unsafe { &*contact.cast::<ContactKeyPair>() }.private_key_record()?,
                )?),
                _ => return Err(invalid()),
            };
            Lockbox::open_file_handle_with_access(path, open, signer, options, writable)
        } else {
            let protection = match credential {
                "password" => LockboxProtection::Password(password.as_ref().unwrap()),
                "content-key" => LockboxProtection::ContentKey(
                    revault_lockbox_api::SecretVec::try_from_slice(secret)?,
                ),
                "contact" => LockboxProtection::ContactPublicKey {
                    name: None,
                    contact: unsafe { &*contact.cast::<ContactPublicKey>() }.clone(),
                },
                _ => return Err(invalid()),
            };
            let generated;
            let signing = match signer {
                Some(signer) => revault_lockbox_api::Signing::Owner(signer),
                None if credential == "password" => revault_lockbox_api::Signing::None,
                None => {
                    generated = OwnerSigningKeyPair::generate()?;
                    revault_lockbox_api::Signing::Owner(&generated)
                }
            };
            Lockbox::create_file_handle_with_signing(
                path,
                protection,
                signing,
                options,
                mode == "replace",
            )
        }
    })();
    match result {
        Ok(lockbox) => {
            clear_error();
            Box::into_raw(Box::new(lockbox)).cast()
        }
        Err(error) => {
            set_error(error);
            ptr::null_mut()
        }
    }
}

// Credential selection stays in Rust; only authentication misses try another key.
// Lock, I/O, corruption and recovery errors must reach the caller unchanged.
fn open_from_vault(
    path: &std::path::Path,
    vault: &VaultDirectoryHandle,
    signer: Option<&OwnerSigningKeyPair>,
    options: revault_lockbox_api::LockboxOptions,
    writable: bool,
) -> LockboxResult<Lockbox> {
    let id = Lockbox::inspect_file(path)?.lockbox_id;
    let verify_identity = |result: LockboxResult<Lockbox>| {
        result.and_then(|lockbox| {
            if lockbox.lockbox_id() != id {
                return Err(revault_lockbox_api::Error::LockUnavailable(
                    "archive changed during vault credential resolution; retry the open".into(),
                ));
            }
            Ok(lockbox)
        })
    };
    if let Some(password) = vault.remembered_lockbox_password(id)? {
        match verify_identity(Lockbox::open_file_handle_with_access(
            path,
            LockboxOpen::Password(&password),
            signer,
            options,
            writable,
        )) {
            Err(revault_lockbox_api::Error::InvalidKey) => {}
            result => return result,
        }
    }
    for profile in vault.list_private_keys()? {
        let contact = vault.load_private_key(&profile)?;
        match verify_identity(Lockbox::open_file_handle_with_access(
            path,
            LockboxOpen::ContactKeyPair(contact),
            signer,
            options,
            writable,
        )) {
            Err(revault_lockbox_api::Error::InvalidKey) => {}
            result => return result,
        }
    }
    Err(revault_lockbox_api::Error::InvalidKey)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{ffi::CStr, path::Path, process::Command};

    struct Handle(*mut c_void);
    impl Drop for Handle {
        fn drop(&mut self) {
            unsafe { lockbox_free(self.0) };
        }
    }
    fn diagnostic() -> String {
        unsafe { CStr::from_ptr(buffer_last_error()) }
            .to_string_lossy()
            .into_owned()
    }
    fn file(path: &Path, mode: &str, signer: *const c_void) -> *mut c_void {
        credential_file(
            path,
            mode,
            signer,
            "content-key",
            b"KKKKKKKKKKKKKKKKKKKKKKKKKKKKKKKK",
        )
    }
    fn credential_file(
        path: &Path,
        mode: &str,
        signer: *const c_void,
        credential: &str,
        secret: &[u8],
    ) -> *mut c_void {
        let path = path.to_str().unwrap();
        unsafe {
            lockbox_file(
                path.as_ptr().cast(),
                path.len(),
                mode.as_ptr().cast(),
                mode.len(),
                credential.as_ptr().cast(),
                credential.len(),
                secret.as_ptr(),
                secret.len(),
                ptr::null(),
                signer,
                b"disabled".as_ptr().cast(),
                8,
                0,
                b"read-mostly".as_ptr().cast(),
                11,
                b"single".as_ptr().cast(),
                6,
                0,
            )
        }
    }
    fn scoped_credential_file(
        path: &Path,
        mode: &str,
        credential: &str,
        handle: *const c_void,
        signer: *const c_void,
    ) -> *mut c_void {
        let path = path.to_str().unwrap();
        unsafe {
            lockbox_file(
                path.as_ptr().cast(),
                path.len(),
                mode.as_ptr().cast(),
                mode.len(),
                credential.as_ptr().cast(),
                credential.len(),
                ptr::null(),
                0,
                handle,
                signer,
                b"disabled".as_ptr().cast(),
                8,
                0,
                b"read-mostly".as_ptr().cast(),
                11,
                b"single".as_ptr().cast(),
                6,
                0,
            )
        }
    }

    #[test]
    fn independent_profile_abi_refuses_ordinary_access_and_closes_handle_separately() {
        struct VaultHandle(*mut c_void);
        impl Drop for VaultHandle {
            fn drop(&mut self) {
                unsafe { vault_directory_free(self.0) };
            }
        }
        struct ProfileHandle(*mut c_void);
        impl Drop for ProfileHandle {
            fn drop(&mut self) {
                unsafe { vault_profile_free(self.0) };
            }
        }
        struct SignerHandle(*mut c_void);
        impl Drop for SignerHandle {
            fn drop(&mut self) {
                unsafe { key_signing_free(self.0) };
            }
        }
        let root = tempfile::tempdir().unwrap();
        let vault_root = root.path().join("vault");
        let vault_path = vault_root.to_str().unwrap();
        let outer = b"synthetic outer vault passphrase";
        let factor = b"independent synthetic profile credential";
        let open_vault = || {
            let raw = unsafe {
                vault_directory_open(
                    vault_path.as_ptr().cast(),
                    vault_path.len(),
                    outer.as_ptr(),
                    outer.len(),
                )
            };
            assert!(!raw.is_null(), "{}", diagnostic());
            VaultHandle(raw)
        };
        let signer = SignerHandle(key_signing_generate());
        assert!(!signer.0.is_null());
        for (name, operation, owner) in [("keypair", 1, ptr::null_mut()), ("password", 2, signer.0)]
        {
            let archive = root.path().join(format!("{name}.lbox"));
            let vault = open_vault();
            let unlock = |vault: &VaultHandle, credential: &[u8], operation| unsafe {
                vault_profile_unlock(
                    vault.0,
                    name.as_ptr().cast(),
                    name.len(),
                    credential.as_ptr(),
                    credential.len(),
                    operation,
                )
            };
            let profile = ProfileHandle(unlock(&vault, factor, operation));
            assert!(!profile.0.is_null(), "{}", diagnostic());
            // Label selection must never reinterpret the supplied value as a passphrase.
            assert!(unlock(&vault, factor, 6).is_null());
            assert!(unlock(&vault, b"", 6).is_null());
            assert!(unlock(&vault, b"missing", 5).is_null());
            if operation == 2 {
                // A password profile alone is not an owner's signing identity.
                let missing_owner = root.path().join("no-owner.lbox");
                assert!(scoped_credential_file(
                    &missing_owner,
                    "create",
                    "protected-profile",
                    profile.0,
                    ptr::null()
                )
                .is_null());
                assert!(!missing_owner.exists());
            }
            let create =
                scoped_credential_file(&archive, "create", "protected-profile", profile.0, owner);
            assert!(!create.is_null(), "{}", diagnostic());
            let writer = Handle(create);
            let content = b"scoped synthetic bytes";
            assert!(unsafe {
                lockbox_add_file(
                    writer.0,
                    b"/hello".as_ptr().cast(),
                    6,
                    content.as_ptr(),
                    content.len(),
                    false,
                )
            });
            assert!(unsafe { lockbox_commit(writer.0) });
            drop(writer);
            let before = std::fs::read(&archive).unwrap();
            let ordinary_read = |vault: &VaultHandle| {
                scoped_credential_file(&archive, "read", "vault", vault.0, ptr::null())
            };
            assert!(ordinary_read(&vault).is_null());
            assert!(scoped_credential_file(
                &archive,
                "replace",
                "protected-profile",
                profile.0,
                ptr::null()
            )
            .is_null());
            if operation == 2 {
                assert!(scoped_credential_file(
                    &archive,
                    "write",
                    "protected-profile",
                    profile.0,
                    ptr::null()
                )
                .is_null());
            } else {
                assert!(scoped_credential_file(
                    &archive,
                    "write",
                    "protected-profile",
                    profile.0,
                    signer.0
                )
                .is_null());
            }
            for mode in ["replace", "read"] {
                // Replacing a file through the Profile ABI is unsupported;
                // a read with an explicit owner signer is also not authorised.
                assert!(scoped_credential_file(
                    &archive,
                    mode,
                    "protected-profile",
                    profile.0,
                    signer.0
                )
                .is_null());
            }
            assert!(unsafe {
                vault_directory_load_private_key(vault.0, name.as_ptr().cast(), name.len())
                    .is_null()
            });
            assert!(unsafe {
                vault_directory_load_owner_signing_key(vault.0, name.as_ptr().cast(), name.len())
                    .is_null()
            });
            let reader = Handle(scoped_credential_file(
                &archive,
                "read",
                "protected-profile",
                profile.0,
                ptr::null(),
            ));
            assert!(!reader.0.is_null(), "{}", diagnostic());
            contents(&reader, content);
            assert!(!unsafe {
                lockbox_add_file(
                    reader.0,
                    b"/new".as_ptr().cast(),
                    4,
                    b"x".as_ptr(),
                    1,
                    false,
                )
            });
            assert!(!unsafe { lockbox_commit(reader.0) });
            // Freeing the Profile does not revoke already-returned reader
            // handles. The host must close both; never dereference freed FFI handles.
            drop(profile);
            contents(&reader, content);
            drop(reader);
            assert_eq!(std::fs::read(&archive).unwrap(), before);
            assert!(ordinary_read(&vault).is_null());
            drop(vault);
            // The read-only Vault path must not expose independent secrets,
            // even though it holds the outer Vault passphrase.
            let readonly = unsafe {
                vault_read_only_open(
                    vault_path.as_ptr().cast(),
                    vault_path.len(),
                    outer.as_ptr(),
                    outer.len(),
                )
            };
            assert!(!readonly.is_null(), "{}", diagnostic());
            assert!(unsafe {
                vault_read_only_load_private_key(readonly, name.as_ptr().cast(), name.len())
                    .is_null()
            });
            assert!(unsafe {
                vault_read_only_load_owner_signing_key(readonly, name.as_ptr().cast(), name.len())
                    .is_null()
            });
            assert!(unsafe {
                vault_read_only_load_profile_password(readonly, name.as_ptr().cast(), name.len())
                    .is_null()
            });
            unsafe { vault_read_only_free(readonly) };
            let vault = open_vault();
            assert!(unlock(&vault, outer, 0).is_null());
            assert!(unlock(&vault, b"", 0).is_null());
            assert!(ordinary_read(&vault).is_null());
            let profile = ProfileHandle(unlock(&vault, factor, 0));
            assert!(!profile.0.is_null(), "{}", diagnostic());
            let writer = Handle(scoped_credential_file(
                &archive,
                "write",
                "protected-profile",
                profile.0,
                owner,
            ));
            assert!(!writer.0.is_null(), "{}", diagnostic());
            contents(&writer, content);
            assert!(unsafe {
                lockbox_add_file(
                    writer.0,
                    b"/new".as_ptr().cast(),
                    4,
                    b"y".as_ptr(),
                    1,
                    false,
                )
            });
            assert!(unsafe { lockbox_commit(writer.0) });
            drop(writer);
            drop(profile);
            assert!(ordinary_read(&vault).is_null());
            drop(vault);
            let vault = open_vault();
            let profile = ProfileHandle(unlock(&vault, factor, 0));
            let reader = Handle(scoped_credential_file(
                &archive,
                "read",
                "protected-profile",
                profile.0,
                ptr::null(),
            ));
            assert!(!reader.0.is_null(), "{}", diagnostic());
            contents(&reader, content);
            let new_file = unsafe { lockbox_get_file(reader.0, b"/new".as_ptr().cast(), 4) };
            assert!(!new_file.ptr.is_null(), "{}", diagnostic());
            assert_eq!(
                unsafe { std::slice::from_raw_parts(new_file.ptr, new_file.len) },
                b"y"
            );
            unsafe { buffer_free(new_file) };
        }
    }

    fn opened(path: &Path, mode: &str, signer: *const c_void) -> Handle {
        let handle = file(path, mode, signer);
        assert!(!handle.is_null(), "{}", diagnostic());
        Handle(handle)
    }
    fn contents(handle: &Handle, expected: &[u8]) {
        let result = unsafe { lockbox_get_file(handle.0, b"/hello".as_ptr().cast(), 6) };
        assert!(!result.ptr.is_null(), "{}", diagnostic());
        let bytes = unsafe { std::slice::from_raw_parts(result.ptr, result.len) };
        assert_eq!(bytes, expected);
        unsafe { buffer_free(result) };
    }
    fn probe(path: &Path, mode: &str, blocked: bool) {
        let output = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "file_api::tests::file_lock_probe", "--nocapture"])
            .env("REVAULT_FILE_PROBE_PATH", path)
            .env("REVAULT_FILE_PROBE_MODE", mode)
            .env(
                "REVAULT_FILE_PROBE_BLOCKED",
                if blocked { "yes" } else { "no" },
            )
            .env("LOCKBOX_LOCK_TIMEOUT_MS", "30")
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }

    #[test]
    fn unencrypted_file_open_is_read_only_and_preserves_bytes() {
        use revault_lockbox_api::{Encryption, LockboxCreateOptions, LockboxPath, Signing};
        let root = std::env::temp_dir().join(format!(
            "revault-ffi-plaintext-{}",
            revault_lockbox_api::LockboxId::new_random().unwrap()
        ));
        std::fs::create_dir(&root).unwrap();
        let path = root.join("docs.lbox");
        {
            // The public Rust API creates the fixture; the file ABI only opens it.
            let mut writer = Lockbox::create_file_with_options(
                &path,
                LockboxCreateOptions::new(Encryption::None, Signing::None),
            )
            .unwrap();
            writer
                .add_file(
                    &LockboxPath::new("/hello").unwrap(),
                    b"plaintext bytes",
                    false,
                )
                .unwrap();
            writer.commit().unwrap();
        }
        let before = std::fs::read(&path).unwrap();
        let name = path.to_str().unwrap();
        let open = |mode: &str, secret: &[u8], signer: *const c_void| unsafe {
            lockbox_file(
                name.as_ptr().cast(),
                name.len(),
                mode.as_ptr().cast(),
                mode.len(),
                b"unencrypted".as_ptr().cast(),
                11,
                if secret.is_empty() {
                    ptr::null()
                } else {
                    secret.as_ptr()
                },
                secret.len(),
                ptr::null(),
                signer,
                b"disabled".as_ptr().cast(),
                8,
                0,
                b"read-mostly".as_ptr().cast(),
                11,
                b"single".as_ptr().cast(),
                6,
                0,
            )
        };
        assert!(open("replace", &[], ptr::null()).is_null());
        assert!(open("write", &[], ptr::null()).is_null());
        assert!(open("read", b"unexpected credential", ptr::null()).is_null());
        let signing = key_signing_generate();
        assert!(open("read", &[], signing).is_null());
        unsafe { key_signing_free(signing) };
        let raw = open("read", &[], ptr::null());
        assert!(!raw.is_null(), "{}", diagnostic());
        let reader = Handle(raw);
        contents(&reader, b"plaintext bytes");
        let bytes = unsafe { lockbox_read_range(reader.0, b"/hello".as_ptr().cast(), 6, 2, 5) };
        assert!(!bytes.ptr.is_null(), "{}", diagnostic());
        assert_eq!(
            unsafe { std::slice::from_raw_parts(bytes.ptr, bytes.len) },
            b"ainte"
        );
        unsafe { buffer_free(bytes) };
        assert!(!unsafe {
            lockbox_add_file(
                reader.0,
                b"/new".as_ptr().cast(),
                4,
                b"x".as_ptr(),
                1,
                false,
            )
        });
        assert!(!unsafe { lockbox_commit(reader.0) });
        drop(reader);
        assert_eq!(before, std::fs::read(&path).unwrap());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn future_lockbox_format_path_is_refused_without_modification() {
        let root = std::env::temp_dir().join(format!(
            "revault-future-format-{}",
            revault_lockbox_api::LockboxId::new_random().unwrap()
        ));
        std::fs::create_dir(&root).unwrap();
        let path = root.join("future.lbox");
        // A synthetic discriminator is necessary: no public future writer exists.
        let mut archive = vec![0; 384];
        archive[..10].copy_from_slice(b"LBX7HDR\0\x07\0");
        std::fs::write(&path, &archive).unwrap();
        for mode in ["read", "write"] {
            assert!(file(&path, mode, ptr::null()).is_null());
            let error = diagnostic();
            assert!(
                error.contains("unsupported lockbox format version 7"),
                "{error}"
            );
            assert!(
                error.contains(&format!(
                    "supports version {}",
                    revault_lockbox_api::LOCKBOX_FORMAT_VERSION
                )),
                "{error}"
            );
            assert!(error.contains("Install a newer reVault release"), "{error}");
            assert_eq!(std::fs::read(&path).unwrap(), archive);
        }
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn password_file_defaults_and_explicit_access_survive_reopen() {
        let root = std::env::temp_dir().join(format!(
            "revault-ffi-password-access-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let signer = key_signing_generate();
        for signed in [false, true] {
            let path = root.join(if signed {
                "signed.lbox"
            } else {
                "unsigned.lbox"
            });
            let key = if signed { signer } else { ptr::null_mut() };
            let open = |mode, signing| {
                let raw = credential_file(&path, mode, signing, "password", b"test password");
                assert!(!raw.is_null(), "{}", diagnostic());
                Handle(raw)
            };
            let writer = open("replace", key);
            assert_eq!(
                unsafe { &*writer.0.cast::<Lockbox>() }
                    .format_options()
                    .signing,
                if signed {
                    revault_lockbox_api::SigningMode::Owner
                } else {
                    revault_lockbox_api::SigningMode::None
                }
            );
            let payload = b"password archive bytes";
            assert!(unsafe {
                lockbox_add_file(
                    writer.0,
                    b"/hello".as_ptr().cast(),
                    6,
                    payload.as_ptr(),
                    payload.len(),
                    false,
                )
            });
            let variable = b"PURPOSE";
            assert!(unsafe {
                lockbox_set_variable(
                    writer.0,
                    variable.as_ptr().cast(),
                    variable.len(),
                    b"value".as_ptr().cast(),
                    5,
                )
            });
            let set = br#"{"target":"variable","reference":"PURPOSE","operation":"set","text":"First\nSecond"}"#;
            let result =
                unsafe { lockbox_item_description(writer.0, set.as_ptr().cast(), set.len()) };
            assert!(!result.ptr.is_null(), "{}", diagnostic());
            unsafe { buffer_free(result) };
            assert!(unsafe { lockbox_commit(writer.0) });
            drop(writer);
            for mode in ["read", "open"] {
                let reader = open(
                    mode,
                    if mode == "read" {
                        signer
                    } else {
                        ptr::null_mut()
                    },
                );
                contents(&reader, payload);
                let get = br#"{"target":"variable","reference":"PURPOSE","operation":"get"}"#;
                let result =
                    unsafe { lockbox_item_description(reader.0, get.as_ptr().cast(), get.len()) };
                assert!(!result.ptr.is_null(), "{}", diagnostic());
                let bytes = unsafe { std::slice::from_raw_parts(result.ptr, result.len) };
                let description =
                    flatbuffers::root::<bindings_transport::OptionalString>(bytes).unwrap();
                assert!(description.present());
                assert_eq!(description.value(), Some("First\nSecond"));
                unsafe { buffer_free(result) };
                let refused =
                    unsafe { lockbox_item_description(reader.0, set.as_ptr().cast(), set.len()) };
                assert!(refused.ptr.is_null());
                assert!(!unsafe { lockbox_commit(reader.0) });
                assert!(unsafe { &*reader.0.cast::<Lockbox>() }.is_file_read_only());
            }
            if signed {
                assert!(
                    credential_file(&path, "write", ptr::null(), "password", b"test password")
                        .is_null()
                );
            }
            let writer = open("write", key);
            assert!(!unsafe { &*writer.0.cast::<Lockbox>() }.is_file_read_only());
            contents(&writer, payload);
            assert!(unsafe { lockbox_commit(writer.0) });
            drop(writer);
            contents(&open("read", ptr::null_mut()), payload);
            std::fs::remove_file(path).unwrap();
        }
        unsafe { key_signing_free(signer) };
        std::fs::remove_dir(root).unwrap();
    }

    #[test]
    fn file_lock_probe() {
        let Some(path) = std::env::var_os("REVAULT_FILE_PROBE_PATH") else {
            return;
        };
        let mode = std::env::var("REVAULT_FILE_PROBE_MODE").unwrap();
        let signer = key_signing_generate();
        let handle = file(
            Path::new(&path),
            if mode == "replace" { "replace" } else { "open" },
            if mode == "read" { ptr::null() } else { signer },
        );
        if std::env::var("REVAULT_FILE_PROBE_BLOCKED").unwrap() == "yes" {
            assert!(handle.is_null());
            assert!(diagnostic().contains("lock"), "{}", diagnostic());
        } else {
            assert!(!handle.is_null(), "{}", diagnostic());
        }
        unsafe {
            lockbox_free(handle);
            key_signing_free(signer);
        }
    }

    #[test]
    fn native_file_handles_preserve_locks_persistence_and_replacement() {
        let root = std::env::temp_dir().join(format!("revault-ffi-files-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let path = root.join("archive.lbox");
        let signer = key_signing_generate();
        assert!(!signer.is_null());
        assert!(file(&path, "invalid", signer).is_null());
        assert!(!path.exists());
        let writer = opened(&path, "create", signer);
        let payload = b"exact file bytes\0\xff";
        assert!(unsafe {
            lockbox_add_file(
                writer.0,
                b"/hello".as_ptr().cast(),
                6,
                payload.as_ptr(),
                payload.len(),
                false,
            )
        });
        assert!(unsafe { lockbox_commit(writer.0) });
        probe(&path, "read", true);
        drop(writer);
        let reader = opened(&path, "open", ptr::null());
        let second = opened(&path, "open", ptr::null());
        contents(&reader, payload);
        assert!(!unsafe { lockbox_set_owner_signing_key(reader.0, signer) });
        assert!(!unsafe {
            lockbox_add_file(
                reader.0,
                b"/bad".as_ptr().cast(),
                4,
                payload.as_ptr(),
                payload.len(),
                false,
            )
        });
        assert!(!unsafe { lockbox_commit(reader.0) });
        assert!(unsafe {
            lockbox_set_workload_profile(reader.0, b"interactive".as_ptr().cast(), 11)
        });
        probe(&path, "read", false);
        probe(&path, "write", true);
        probe(&path, "replace", true);
        drop(reader);
        probe(&path, "write", true);
        drop(second);
        let writer = opened(&path, "open", signer);
        assert!(unsafe {
            lockbox_add_file(
                writer.0,
                b"/hello".as_ptr().cast(),
                6,
                b"updated".as_ptr(),
                7,
                true,
            )
        });
        assert!(unsafe { lockbox_commit(writer.0) });
        drop(writer);
        let reader = opened(&path, "open", ptr::null());
        contents(&reader, b"updated");
        drop(reader);
        assert!(file(&path, "create", signer).is_null());
        let replacement = opened(&path, "replace", signer);
        assert!(!unsafe { lockbox_exists(replacement.0, b"/hello".as_ptr().cast(), 6) });
        probe(&path, "read", true);
        drop(replacement);
        probe(&path, "read", false);
        assert_eq!(std::fs::read_dir(&root).unwrap().count(), 1);
        unsafe { key_signing_free(signer) };
        std::fs::remove_dir_all(root).unwrap();
    }
}

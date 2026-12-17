# reVault authenticator

This crate implements external security key enrolment and verification for
protected Profiles. Linux and macOS use USB HID. Windows uses system WebAuthn
with PRF. The CLI calls `desktop::approve` before invoking the authenticator.
Library callers must supply their own authorisation policy.

The `capabilities` example checks the USB authenticator on Linux and macOS
without creating a credential. On Windows it checks the OS API level only.

The separate `machine::MachineProtector` API wraps a random Vault credential using Linux systemd user credentials with host and TPM keys, Windows Platform Crypto Provider or macOS Secure Enclave. Provision and unlock as the actual service account. Test provider availability after reboot and maintain an independent Lockbox recipient for recovery.

## Source and licence

The files in `src/ctap` are adapted from
[ctap-fido2 0.2.0](https://crates.io/crates/ctap-fido2/0.2.0), copyright
Amaan Qureshi, under the [MIT licence](LICENSE-ctap). This copy replaces
hidapi with async-hid, limits the command surface, checks signed presence,
verification and relying party data, and clears decrypted extension output.
The remaining reVault code uses the repository licence.

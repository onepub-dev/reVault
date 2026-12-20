# revault_vault_api

Public Rust API for creating and managing reVault local vaults.

The Vault API stores Profiles, Contacts, signing keys, Lockbox access-directory
backups, and content-key integrations. It also provides platform credential
store integration and the local Session Agent.

Use it above `revault_lockbox_api` when an application needs local profile and
key lifecycle management, rather than only direct access to a `.lbox` archive.

See the [reVault repository README](https://github.com/onepub-dev/reVault#readme)
for the complete project overview.

## Protected Profiles

`VaultDirectory` exposes the protected Profile operations used by the native
CLI: create a key-pair or generated-password Profile, protect an existing
Profile, unlock it with an independent passphrase, recovery code, desktop PIN,
or FIDO2 secret, replace its factors, manage FIDO2 keys, rename it,
delete it, or return it to Vault-only protection. `ProtectedProfile` holds one
explicit unlock for up to five minutes and does not place keys in the Session
Agent. Use `create` and `open_for_write` for a key-pair Profile. For a password
Profile, use `create_password_lockbox` and `open_password_for_write` with the
Lockbox owner's signing key. Those methods keep the password inside the handle;
`password` is available when an application explicitly needs to reveal it.

For migration, use `ReadOnlyVaultDirectory::recipient_profiles` with the
Lockbox ID and current slot IDs to find local candidates. The labels are hints.
Authenticate the source with `ProtectedProfile::open`. When rebuilding a signed
archive, `revault_migration::import_archive_with_profile` reads the owner
fingerprint from the authenticated artifact and calls
`ProtectedProfile::sign_migration_destination`. Only a matching active or
retained signing key can sign the copy. A password Profile needs a separate
owner key for this step.

The host application must perform the FIDO2 ceremony and verify the assertion
before passing its secret to `unlock_fido_profile` or the device-management
methods. The Vault API does not show the CLI's desktop approval dialog on an
application's behalf. A program running as the same OS user can call the API
directly, so the dialog is an accidental-use guard, not an access boundary.

## Lockbox aliases

`VaultDirectory` exposes `set_lockbox_alias`, `list_lockbox_aliases`,
`resolve_lockbox_alias` and `remove_lockbox_alias`. Read-only Vaults can list
and resolve aliases. Each alias maps a case-sensitive ASCII name to a stable
`LockboxId`; resolution obtains the current path from the known-Lockbox records.
The caller must verify that identity against the opened target.

Aliases are optional files at `/lockbox_aliases/<name>.lbla`. Each contains
`LBLA`, a little-endian `u16` record version of 1, and the 16-byte Lockbox ID.
The existing known-Lockbox codec and Vault structure version remain unchanged.
Whole-Vault backup and restore preserve the collection. Alias records do not
contain credentials or change the Lockbox archive format.

## License

See the repository license for licensing terms.

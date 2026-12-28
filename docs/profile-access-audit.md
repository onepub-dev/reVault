# Effective Profile access and approval boundaries

Scope: #383. Source and executable test inventory for the protected Profile
preview. This is an access-model audit, not a claim that every physical
authenticator, OS or application has been qualified. Independent Profile
protection protects that identity, not every route to a Lockbox's plaintext.
The host process, its OS account, and the authenticator or desktop provider
must be trusted during an approved operation.

## Credential and API matrix

| Operation | CLI (`lbx`) | Native Rust | Native language bindings / C ABI |
| --- | --- | --- | --- |
| List local identity names, public keys, fingerprints | An ordinary unlocked Vault may list/export public metadata for protected Profiles. No independent factor for public-only operations. | `list_profiles`, `protected_profile_info`, public contact loads and read-only Vault APIs expose public metadata. | Ordinary Vault public metadata supported; no equivalent to every protected enrolment/metadata method. The existing read-only ABI profile-name list calls the ordinary private-key-name list, not protected-Profile discovery. |
| Read a sole protected recipient's archive | Independent factor per command, including implicit selection. `--profile NAME` is explicit. `open` must not establish a reusable protected session. | `unlock_protected_profile`, `unlock_fido_profile` or desktop PIN unlock returns a process-local `ProtectedProfile`; `open` yields a shared reader. | `vault_profile_unlock` and `lockbox_file` credential `protected-profile` return an independent process-local reader. Ordinary Vault credential selection only tries remembered passwords and ordinary private keys. |
| Read a shared archive using another legitimate recipient, password or raw content key | Other valid access can read without unlocking the protected identity. Selecting the protected identity still needs its independent factor even if a content key is cached. | Same underlying Lockbox rules. Caller can already have a password, private key or content key. | Same underlying rules. A separate valid credential or previously issued handle is an independent route. |
| Signed writes / creation | Selected protected signing owner must unlock per command. Ordinary recipient access alone does not grant the owner's signing authority. Password Profile writes require applicable signing authority. | Key-pair handle creates or opens for write with the owner signer; password Profile methods take an explicit owner or signing policy where supported. | Key-pair handle supports create, read, write; password handle supports create/write with separate owner signer and read without one. Protected-profile replace is deliberately rejected. Mutation on a protected read-only handle is rejected. |
| Private credential export/reveal | Ordinary private-key exports cannot retrieve a protected owner's private keys. A protected generated password can explicitly be revealed only after its independent factor; the recipient can then retain it. | Ordinary private-key and owner signing loaders refuse protected identities; `ProtectedProfile` does not export raw signing or opening keys. `password()` is available for a live generated-password Profile. | Ordinary private-key/signing-key/password loaders do not unlock protected records. The scoped Profile interface does not export private credential material. |
| Grant/revoke/share/rename/change protection/delete/recovery | Supported native management commands require the current applicable owner/factor; public metadata export is distinct. Granting access creates another independent credential route. Revocation cannot invalidate older copies. | Protected record administration uses a live matching handle or validated factor. Old backups retain old independent routes; a new identity and archive is needed to eliminate historical access from the new copy. | Existing native Lockbox operations retain their ordinary signer and access checks. Scoped passphrase creation/protection, unlock and close are exposed; protected factor replacement, device enrolment/removal/selection, downgrade, rename/delete and recovery management are native-only. See `bindings/api/rust-only-exclusions.tsv`. |
| Lock, expiry and session restart | Independent Profile used for one command. Successful independent access neither publishes its private keys nor populates the ordinary content-key cache. `session close-all` and `session stop` clear the ordinary cache, not prior external copies. | A protected handle admits new operations for five minutes. `lock(self)` consumes it. An already issued Lockbox reader or writer has its own lifetime; expiry does not recall it. | Native protected Profile wrapper/ABI uses the same native deadline and releases the handle with `vault_profile_free`; callers must close derived Lockbox handles separately. Never dereference a freed native handle. |

Source owners: `rust/revault_cli/src/commands/protected.rs`,
`protected/fido.rs`, `context.rs`, `keys.rs`;
`rust/revault_vault_api/src/vault_directory/protected_profiles.rs`,
`password_profiles.rs`, `vault_directory.rs`;
`rust/revault_bindings/src/profile_api.rs`, `file_api.rs`, `lib.rs`.
The native language facades delegate to this C ABI. Their individual wrapper
and packaged artifact conformance remains part of release testing, not implied
by these shared ABI checks. In particular, the ABI's existing
`vault_read_only_list_profile_names` calls `list_private_key_names` and omits
both protected key-pair and protected generated-password Profiles (as well as
ordinary generated-password Profiles). The mapping is explicitly recorded in
`bindings/api/rust-to-abi.tsv` and the mixed-discovery exclusion in
`bindings/api/rust-only-exclusions.tsv`; changing it is a separate
cross-language contract decision, not part of this qualification. A native
caller can obtain a known name through `lbx vault profiles list` and use
`Vault.unlock_profile(name, credential)` (or its language equivalent);
the independent factor is still mandatory. Do not infer that an omitted
Profile is unprotected, absent, or eligible for ordinary automatic access.

The native C ABI additionally accepts `ProfileOperation::DesktopApproval`
(operation 5, empty credential) on Linux/macOS/Windows. It requests access to
the Profile for up to five minutes, without a particular archive or output
destination. WebAssembly/browser bindings do not implement the native
independent-Profile desktop flow. The native Rust API takes independently
obtained authenticator material; the embedding host must enforce fresh
challenge/verification and trusted consent. An application with a GUI must
integrate native operations and manage handle lifetime itself. No separate GUI
application's protected-flow acceptance is established by the shared ABI.

## Desktop consent and audit visibility

* The CLI hardware/PIN approval displays local process ancestry (executables
  and PIDs), Profile, operation and, where applicable, Lockbox path and its
  inspected ID. The CLI checks the existing archive ID again when opening it.
  A parent process can be a shell/broker; this does not authenticate the human
  or agent. A native application approval names the Profile and a general
  five-minute application access request, not an archive or a transaction.
* The browser passkey preview (#405) separately displays the Profile,
  operation, inspected Lockbox path/ID where applicable, and OS process
  ancestry at the paired local random subdomain of `revault.localhost`. An 80-bit
  one-time native pairing code gates all Profile metadata and request
  authority before the paired page. It requires fresh signed
  UP and UV, exact origin/challenge/RP/credential verification, WebAuthn PRF
  and a local one-time request token. Enrollment also requires matching the
  browser's public confirmation code at the initiating private terminal.
  Browser/provider, extensions and local account trust remain necessary;
  browser passkeys may synchronise. No new remote audit service is added.
  See [browser qualification](browser-passkey-qualification.md).
* FIDO2 assertions use a fresh challenge and verified response; they approve
  obtaining access to software-held keys, not individual archive transactions.
  A stable authenticator extension response may be captured by a compromised
  host. Destination arguments shown by the CLI are advisory descriptions,
  not a transaction commitment or a secure external destination display.
* The ordinary CLI desktop policy is independent: `lbx session access silent`
  (default, no new history), `notify` (nonblocking notice + local history),
  `approve` (ask even with a warm ordinary session; fail without desktop),
  and `history` (JSON lines). The policy file `desktop-access` and history
  `desktop-access.jsonl` live under that Vault directory. The default is
  `$XDG_DATA_HOME/lockbox/vault` on Linux (or
  `~/.local/share/lockbox/vault`), `~/Library/Application Support/reVault/vault`
  on macOS and `%LOCALAPPDATA%/reVault/vault` on Windows, subject to the
  explicit `LOCKBOX_VAULT_DIR` override. New history files on Unix are
  created with mode 0600 and opened without following a final symlink;
  protect the containing directory and existing file permissions.
  The history is advisory CLI Lockbox-command metadata; it is not a complete record of
  Profile administration, Rust/binding calls, external programs, or every
  agent-cache operation. Parent argv/environment and secret values are not
  intentionally logged, but filenames, item names, Profile labels and process
  paths are metadata that may be sensitive.
* CLI history records `requested` and a terminal `completed`, `failed` or
  `denied` outcome for ordinary completed processes. `denied` is the
  ordinary desktop confirmation refusing access; an independent-factor or
  other operation error records `failed`, not detailed credential material.
  A request that exits before normal dispatch is also failed. Crash/suspend/kill, truncated
  records, storage failures, and a same-account process tampering with the
  files can defeat audit completeness. No claim of tamper-proof or
  mandatory system-wide audit. PID plus timestamp is advisory correlation,
  not a globally unique or cryptographically authenticated request ID.
* Headless (no graphical desktop) must fail in approve mode and protected
  hardware/PIN requests. Existing native prompt logic distinguishes denial,
  missing desktop, and timeout; Linux approval timeout is 120 seconds.
  This does not prove physical USB cancellation timing or native OS dialog
  behavior. A request window closing does not establish a device operation
  stopped. Actual screen lock, suspend, concurrent physical requests,
  unplug/reconnect, and real retry behavior require disposable host and
  hardware qualification in the separate runbook.

## Qualification and limits

Automated evidence owned by the CLI fixture
`rust/revault_cli/tests/password_profiles.rs` includes public export with no
factor, wrong/missing credentials, denied private operations and downgrade,
separate recipient read and forced signed-write refusal (established owner
mismatch), unchanged archive bytes,
migration to a fresh signing owner with an independent content-key route,
warm/no-session access, and desktop-policy audit-label/secret-value checks.
Native Rust tests exercise expiry and factor replacement. The Python public facade test covers independent credentials, a closed Profile, a retained reader and authenticated write/reopen through the actual wrapper; it runs alongside the native file facade in binding CI.
`rust/revault_bindings/src/file_api.rs` exercises the shared native ABI for
key-pair and generated-password Profiles: ordinary credential refusal before
and after approved access, read-only mutation refusal, independent reader
lifetime, wrong-factor denial, and persisted exact bytes with a fresh handle.

Use [the Profile qualification runbook](profile-qualification.md) for
real hardware and standalone OS account tests. Automated/simulated tests do
not establish that the actual hardware, an actual screen-lock/suspend event,
or an embedding application's graphical workflow behaves safely. The
ordinary Session Agent is a same-user cache, not a strong isolation boundary
against hostile code running as that account. Keep production signing keys
and recovery material away from arbitrary same-account automation. An
isolated broker evaluation belongs to #379 and #197; this work does not
implement transaction-scoped approvals or privileged isolation.

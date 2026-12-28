# Protect a Profile once across Lockboxes

Native CLI design for [#371](https://github.com/onepub-dev/reVault/issues/371)
and [#375](https://github.com/onepub-dev/reVault/issues/375).

## Decision

Put the independent unlock on a key-pair Profile. Leave development on
Standard Profiles with Auto Open. Create a fresh protected production Profile
and use its public key as the sole recipient and its signing key as owner.
Use separate Profiles when two groups of Lockboxes need different approvals.
There is no second policy flag on a Lockbox.

This protects the private identity. A recipient can still read using their
own key. A password slot, remembered credential, key directory backup or
previously released content key may independently grant read access. Reading
does not confer the owner's signing authority. Inspect access before relying
on isolation. A local user cannot establish how another recipient stores a key.

## Trust and lifetime

Assume the attacker can copy and decrypt the outer Vault, use Auto Open,
start another CLI and query the ordinary Session Agent. Trust the application,
OS, terminal and hardware provider during approval. A compromised process,
keylogger, modified executable or administrator can capture inputs or results.
A writable Vault also permits rollback or substitution of public contacts.
Check public fingerprints independently before sharing.

Use one explicit command or application operation. Never publish protected
keys or resulting content keys to the agent. Ignore cached keys when a
protected Profile is selected. Closing the operation drops its credentials.
A background caller needs fresh approval. No automatic refresh, inherited
authorisation or timeout extension.
Existing handles and previously released plaintext cannot be recalled.

## Storage and recovery

Store a versioned record in the encrypted Vault, outside ordinary credential
variables. Use a nested in-memory Lockbox for authenticated encryption and
Argon2id password slots. A key derivation function turns the independent
passphrase into a wrapping key. Bind the Profile name and public identity
inside the encrypted record. Keep a public contact available for sharing.
Preserve the entire Vault in backups. A restore still requires the independent
factor. A future migration must preserve these opaque records and their reader.

Use an independent passphrase or a FIDO2 authenticator with
[hmac-secret](https://docs.yubico.com/yesdk/users-manual/application-fido2/hmac-secret.html).
The initial prototype used a YubiKey OTP slot. It was never released.
The FIDO2 design does not depend on YubiKey Manager or any OTP application.

Use a non-discoverable ES256 credential per device and a random salt per
enrolment. Keep the public credential ID, verification key, salt and policy
in the Vault. Bind this metadata to the encrypted record. A fresh random
challenge and signed assertion establish presence on every hardware unlock.
Verify the signature, challenge, relying party and extension. The default
also requires the signed user verification flag and credProtect level 3.
Touch-only is an explicit opt-in. It cannot prove who touched the key.
The revault_authenticator crate uses USB CTAP2 on macOS and Linux and
[Windows WebAuthn](https://github.com/microsoft/webauthn/blob/master/webauthn.h)
API 6 or later. Persist the credential ID and COSE key in Base64. USB applies
the [WebAuthn PRF salt transformation](https://www.w3.org/TR/webauthn-3/#prf-extension)
once. Windows applies it internally. Require external verified credentials on
Windows. Reject touch-only there because the verification class affects the
extension output.

The CLI requires one desktop decision before each hardware request. It shows
the OS parent PID and executable, Profile, command and selected Lockbox path.
Check the existing Lockbox ID again on open. Deny when the desktop or parent
information is unavailable. The presence of a terminal proves nothing about
who controls it. Linux loads GTK 3 at runtime, macOS uses Core Foundation and
Windows uses a confirmation dialog followed by system WebAuthn.

This is a guard against unintended CLI use. A shell may be the parent.
Neither the UI nor the process name authenticates an AI tool. A hostile
same-user program can bypass the CLI, spoof UI or retain plaintext. Keep
untrusted agents isolated and avoid sharing offline recovery material.

The extension output is stable for the credential, salt and verification
state. A compromised client could retain it. The authenticator authorises
access to software-held keys, without signing individual archive transactions
or displaying the intended destination. Do not advertise transaction approval.

Each credential wraps the same inner content key in its own slot. One-key
setup generates a separate 256-bit offline recovery code. Two-key setup can
use only the devices. Adding a named key authenticates an existing credential first.
Bind the names and encrypted slot IDs to the signed inner record. Preserve
the recovery slot and require a different key to authorise removal. Keep
at least two unlock routes. Use credential exclusion during enrolment and
verify the returned assertion with the matching enrolled public key.
Distinct credential IDs cannot prove the devices are physically different.
After replacing a lost key, retest access and make a fresh Vault backup.
Old backups still accept the old factors. No reset can recover a Profile
after all independent unlock routes are lost.

## Browser WebAuthn PRF provider (#405, preview)

The native USB/Windows path and its `revault.local` relying party remain
unchanged. The optional browser provider uses ES256, WebAuthn PRF and
mandatory signed user verification at the separate `revault.localhost`
RP. It uses a loopback-only ephemeral port and fresh random subdomain,
with the exact full origin checked, challenge and matching credential.
A one-time 80-bit pairing code displayed in a trusted private terminal
or native dialog gates all Profile/credential metadata and callback
authority, rather than allowing whoever first fetches the page to pair. Provider
metadata is authenticated in a versioned RPP2 Profile record, so older
RPP1-only software fails closed instead of dropping the provider metadata.
Native-only records retain RPP1. Browser-only Profiles require offline
recovery, irrespective of the number of potentially synced passkeys.

A browser passkey is not proof of separate physical hardware or individual
transaction approval. The PRF extension result is made available by the
trusted local browser; it is not independently signed as a client extension
output. reVault verifies the fresh signed assertion before accepting it,
then the encrypted Profile verifies the actual derived secret on unlock.
See [browser passkey security and qualification](../browser-passkey-qualification.md)
for request-channel details, trust limitations and manual checks.

## Transition and qualification

Allow changing protection on non-container key pairs, preserving generation history. Recommend a fresh owner when historical exposure matters. The default signing key can
also sign the Vault container. History, migration records and old backups
can retain other copies. Generate new keys, recreate sensitive Lockboxes
with fresh content keys and the new owner, verify extracted bytes and owner,
then retire old access. Rewrapping alone cannot undo historical disclosure.

Exercise fresh and warm processes, copied and restored Vaults, denied
non-interactive prompts, wrong factors, cancellation, spare and lost devices,
credential replacement, public export, independent recipients and ordinary
Profile regression. Test real hardware separately from simulated responses.

## Scope

The [CLI guide](../../manual/protect-and-share/the-vault/protected-profiles.md)
owns usage and recovery instructions. A native Rust Profile handle admits
new operations for five minutes. Explicit lock consumes the handle.
The CLI uses one handle per command. Close previously issued Lockbox handles
separately. FIDO2 verification is the host application's responsibility when
using the Rust API directly. Native language bindings expose process-local protected Profile handles and
desktop approval through the shared C ABI; embedding applications still manage
their own operation and Lockbox lifetimes. The WebAssembly/browser flow is not
equivalent. See the [effective access audit](../profile-access-audit.md) for
supported operations and limits.
Preserve the outer Vault ID and opaque records on migration. Physical device
checks and compatibility qualification are required before release.

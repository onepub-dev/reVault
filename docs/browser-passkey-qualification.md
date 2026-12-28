# Browser passkey security and qualification (issue #405)

This is a preview for review, not a claim that a released CLI supports a
particular physical device, passkey manager or operating-system browser. The
0.7.4 release-candidate commit and artifacts are unchanged. Do not use real
production Profiles while qualifying this feature.

## Local protocol and boundaries

The native FIDO2 provider remains the default and keeps its existing
`revault.local` RP, credential IDs and verification behaviour. A separate
browser enrolment uses the fixed product-specific RP ID `revault.localhost`,
not the shared `localhost` RP. The native listener binds only IPv4 loopback
(`127.0.0.1`) on port zero; the OS assigns a fresh ephemeral port each request.
The launched URL is
`http://session-<random-128-bit-hex>.revault.localhost:<assigned port>`.
The WebAuthn RP stays `revault.localhost`, while each ceremony has a fresh
random subdomain **and** port, avoiding reuse of stale browser origin
storage or service-worker scopes. This origin is public, not a secret or
authority. The server checks its exact Host and full origin, does not bind
a LAN or public interface, modify DNS, trust wildcard hosts, or serve
external JavaScript.

The [W3C Secure Contexts specification](https://www.w3.org/TR/secure-contexts/)
permits trustworthy localhost names when the client ensures loopback
resolution. The [WebAuthn Level 3 specification](https://www.w3.org/TR/webauthn-3/)
defines RP, origin, challenge, signed flags, and the PRF client extension.
Disposable real Chrome and a software-only DevTools virtual authenticator
have accepted this scoped localhost RP as a secure context and returned a
stable 32-byte PRF across distinct random subdomains and ephemeral ports. This is not evidence
about actual hardware, biometrics, a cloud-synced provider or every browser.

The caller selects the Profile/operation and checks Lockbox identity when
applicable. The human must first pair the generic browser page with the
native CLI instance by entering a **one-time pairing code** shown only in
a private interactive terminal or trusted native desktop dialog. The
dialog displays the exact random local URL and remains available while
the local listener serves the browser. The initial generic page contains
no Profile, operation, target, process ancestry, credential ID, PRF salt,
challenge or callback token. A correct pairing code is required before
any of that metadata is returned. The paired page then displays OS process
metadata, Profile, operation and target; missing or unsafe display data
prevents approval. The page has no external assets or storage API. Native
dialog denial or timeout rejects the request, even if the browser worker
has obtained a verified assertion; the native output is erased/discarded.
A private terminal is required to enrol. The human also types a **second,
public matching confirmation code** generated after the verified assertion
and displayed on the paired page into the initiating terminal; it is not
the secret pairing code, a PIN, recovery code, or PRF. Incorrect,
missing or expired confirmation prevents committing the enrolment. The
terminal confirmation has a 120-second caller deadline; timeout releases
the PRF and returns without committing. Ctrl+C also cancels. The browser
listener is already closed. A browser credential might have been created in the provider before
a failed enrolment; if so it is not enrolled in the Vault, and the user may
remove the orphan manually from their provider.

The ceremony:

1. The native app generates a 16-character pairing code from an unambiguous
   base32 alphabet (80 uniform random bits). It is displayed only in the
   trusted private TTY or native modal, with exact URL, never in a URL,
   argv, redirected stdout/stderr, log or file. No clipboard is populated
   automatically. Pairing permits at most four guesses in 90 seconds after
   the browser opens; for an attacker without the code, the maximum random
   guess success probability per request is 4/2^80. The exact-host,
   same-origin pairing POST consumes the code once, before generating a
   fresh random challenge and 256-bit request token and returning the
   private configuration. Reuse and pre-pairing registration/assertion
   requests are rejected. The Profile's existing 32-byte salt is used unchanged
   as the WebAuthn PRF input. A browser enrolment demands a discoverable
   ES256 credential, user verification and PRF enabled; registration
   attestation is requested as **none**, not proof of hardware provenance.
2. Native validation of registration: exact client-data type, challenge,
   origin including port, no cross-origin/top-origin, RP ID SHA-256, UP
   and UV, attested credential ID matching raw ID, valid COSE ES256 key,
   bounded CBOR without trailing bytes and PRF enabled. A separate fresh
   signed assertion is required before enrollment can complete. Existing
   matching-provider IDs are excluded.
3. The registration POST consumes its token; the server issues a fresh
   challenge and separate single-use token for the assertion with only
   the newly registered credential. On unlock, only enrolled eligible
   browser credentials are accepted. A fresh signed assertion, exact
   origin, challenge, RP hash, UP and UV, expected credential ID, valid
   authenticator-data shape and ES256 signature must all verify. Canonical
   32-byte PRF output is required.
4. Browser PRF is a client-extension result, not itself independently
   signed by the assertion. The **local trusted browser** supplies it
   alongside the verified assertion. The native Profile's existing
   encrypted slot checks the resulting actual credential on unlock.
   Sign counters are not used as clone detection; synchronised passkeys may
   have zero/non-monotonic counters. No device attestation claim is made.
5. HTTP host must match the exact scoped hostname and assigned port;
   request origin and browser fetch metadata must be same-origin for
   pairing and authenticated POST. No CORS, no cross-site form route,
   no DNS-rebinding Host acceptance. Repeat anonymous top-level loads
   receive identical generic UI; first GET cannot claim the session.
   Requests are capped at 8 KiB headers/24 KiB body (256 bytes for pairing);
   duplicate sensitive headers and transfer encodings are refused, pairing
   code/token comparisons use constant-time equality. Unauthorised requests
   do not advance the ceremony. The pairing window expires after 90 seconds
   and the paired ceremony after a further 180 seconds, closes on valid
   success/cancel/rejection, and caps connection attempts. Before submitting
   the final assertion, the page disables Cancel and displays that browser
   submission is irreversible; a lost response after submission is reported
   as ambiguous. The user must check the initiating terminal, not assume
   cancellation. Content Security
   Policy, no-store, no-referrer and frame denial limit accidental exposure.
6. The native process holds the verified PRF only in a fixed zeroizing
   buffer, then transfers it into reVault's existing protected secret
   storage path. Received token and HTTP body buffers are zeroized;
   browser mutable PRF bytes are cleared on use. No PRF, token, credential
   material or recovery secret is placed in a URL, application log, external
   service or temporary file. Browser JavaScript strings, memory of the
   browser/provider, OS swap and host inspection cannot be guaranteed erased.
   The provider stores its passkey by design; browser history may retain
   the local URL and device metadata.

### What the loopback boundary does **not** prove

A local RP name is not reserved to a single executable. Any process on
the same host with loopback TCP access, including a different unprivileged
OS account, may scan ports and attempt to spoof local HTTP headers.
Before pairing, that process can retrieve only the generic UI, not Profile,
operation, target, ancestry, credential IDs, PRF salt, challenge or request
authority. It cannot guess the 80-bit one-time pairing code within four
attempts except with negligible probability, but can intentionally consume
attempts or delay/deny service. A fresh random subdomain mitigates stale
origin state; it does not prove a local executable's identity. A different
account which can observe native private terminal/display or sniff loopback
traffic, a privileged process, compromised same-user program, another
malicious local server, browser extensions, a compromised browser or the
chosen passkey provider remain outside the protection boundary. Exact
origin signature and one-use token defeat remote-web CSRF and wrong-origin
challenge replay, not a compromised trusted local environment. Use a private OS account/container/desktop and trustworthy terminal or
native dialog. Check the exact native URL before typing the pairing code;
do not share it with other pages or copy it into logs. The human must
confirm the local page and terminal during enrollment and deny unexpected
prompts. Do not
forward the port, run with insecure proxy/localhost overrides, use an
untrusted browser, or expose production signing Profiles to untrusted code.
If a browser refuses the scoped secure context or PRF, fail closed and
use a physical security key or offline recovery; do not fall back to a broad
RP. The browser and provider may ask the user to synchronise a credential
or use a phone; no reVault cloud account, phone or network service is
required, and the user chooses the provider.

This approves software-held Profile access for one CLI operation.
It does not cryptographically bind an archive transaction or its output
destination to the authenticator. The already-approved caller can retain
plaintext. Provider/display metadata and process ancestry are advisory,
not proof of the initiating human.

## Vault compatibility and recovery

Legacy RPP1 Profile headers omit provider metadata and continue to decode as
`security-key`. Records with any passkey enrolment use RPP2, where authenticated
provider/RP entries align exactly with names, credential IDs and wrapping
slots. Old RPP1 readers refuse RPP2 instead of dropping unknown metadata;
a full Vault may still be copied, but browser-containing Profiles require
a compatible client. Removing the final passkey restores the
security-key-only representation. Changing names does not change a credential's
provider or salt, or rename the provider's own passkey. Removing a Vault slot
does not delete the provider's passkey; users can remove an orphan separately.
Removal requires another enrolled credential and preserves
the other slots. Existing backups retain their original unlock routes.

Browser enrolments always require verified presence and user verification
(the existing verified FIDO policy), never touch-only. Each credential is
an alternative wrapping slot; it is **not** a second factor required in
addition to another enrolled device. A browser-only Profile must retain
offline recovery: two browser credentials might be backed up/synchronised
by one provider and are not evidence of independent physical possession.
A mixed Profile may keep security key and browser routes; when both are eligible
the CLI requires an explicit authoriser label before attempting either
provider. Cancellation or rejection never selects another provider.
The browser credential itself is not a platform keyring/Auto Open route.

## Automated and human qualification

Required CI runs deterministic native verifier and loopback tests on the
platform test jobs (Linux, Windows, macOS). Linux CI also runs the selected Chrome
virtual-authenticator Vault and CLI/private-PTY integration tests using a fresh temporary browser profile,
disabled sync/extensions, a local DevTools connection, and software-only
credentials. No real passkey or provider account is enrolled. Tests include
bad challenge/origin/RP/ID/signature/flags, missing/invalid PRF, malformed
headers, wrong host/origin/token, replay, cancellation and timeout.
Vault/CLI synthetic tests cover provider metadata, old security key records,
label selection, mixed fallback refusal, recovery, portable backup,
rename/removal, and inaccessible ordinary/Auto Open paths. These are
automated evidence, not real browser/provider approval. The opt-in
`browser_old_reader` integration test was separately exercised against the
exact sealed Linux 0.7.4 release-candidate executable (workflow 52118971322),
verifying legacy RPP1 Profile listing and RPP2 rejection without modifying
the Vault or signed archive. The previous reader is not downloaded by
normal CI; supply its independently verified executable via
`REVAULT_OLD_CLI` for this immutable-artifact regression.

Before a release advertising browser passkeys, use a **disposable** OS
account/Vault and the exact checksummed candidate executable on Linux,
macOS and Windows. Test the intended actual browser/passkey provider,
including a provider without PRF (refusal), and document whether it is
local/device-bound or synced according to the provider; do not infer it
from a credential ID or attestation-none registration. For each supported
provider/platform:

- Test both key-pair and generated-password Profiles; create with browser
  provider and one label, match the confirmation; cancel, wrong confirmation,
  denied verification and browser closure must not change the Vault.
- Verify correct local pairing, invalid/expired code (four guesses limit),
  repeated anonymous page loads without metadata, scoped random subdomain,
  and native dialog denial even after verified browser result. Test that
  the actual native modal code/URL can be read while the generic browser
  opens and that a noninteractive caller without trusted display is denied.
- Verify successful fresh UV and correct PRF reopens a signed archive or
  generated secret after CLI exit, session stop, screen lock/suspend and
  reboot; wrong credential and stale request fail closed. Test the intended
  browser's scoped localhost origin with a fresh random subdomain and port each time.
- Add an external spare to a browser Profile and browser credential to a security key
  verified protection; explicit authoriser, refusal on mixed omission,
  no fallback, label rename/profile rename and removal with another factor.
  Verify security-key-only legacy Profiles still work.
- Copy/restore onto a separate disposable OS account/computer: ordinary
  Vault access and Auto Open do not unlock protected Profiles; verify the
  intended provider and offline recovery without relying on sync. Respect
  a provider's own recovery/sync semantics. Test lost-browser recovery,
  fresh replacement and saved backups, and confirm older incompatible
  clients fail closed for browser records.
- Observe actual browser UV prompts, cancel button, concurrent requests,
  timeout, no external connection from reVault's loopback service, and
  no PRF/recovery/token in log/temp files. Exercise process/target display
  and reject unexpected requests. No real production data or security keys.

Retain redacted evidence tied to the candidate checksum. A software virtual
authenticator cannot replace this human-operated provider qualification or
the existing physical-device release gate.

## Browser choice and platform passkeys

Use disposable credentials and a fresh Vault on each candidate OS. Record the
artifact digest, OS, browser, credential provider and outcomes. Never record
pairing codes, credential IDs, PRF bytes, recovery codes or PINs.

1. On Linux, macOS and Windows choose an installed non-default browser.
   Verify after restarting the CLI and after renaming the label. Remove the
   launcher from the test environment and check reselection and manual URL
   opening. Cancel the chooser and test a browser without PRF. Confirm that
   the Vault has not changed.
2. Run `lbx vault profiles work fido2 browser laptop default`. Verify the same
   credential through another browser with shared access. A different account
   or credential must fail. Check denial with no terminal or usable desktop.
3. On Windows check availability with Windows Hello disabled and enabled.
   Use `--provider platform` with a test Profile that already has a verified
   external key. Cancel registration and each assertion separately. Test
   unsupported PRF and verify that no new Profile slot is saved.
4. For a successful registration require internal transport, PRF enabled,
   two fresh UV assertions and matching secrets. Restart, verify the platform
   label, read a disposable encrypted item with that label, then with the
   external key. Reject unselected mixed providers, test recovery and verify
   that the platform label never appears as a second physical key.
   Record unsupported combinations explicitly. A successful availability
   check alone is insufficient for qualification.

The Windows backend uses the [Win32 WebAuthn API](https://github.com/microsoft/webauthn/blob/master/webauthn.h)
with the existing native RP `revault.local` and platform attachment.
The browser RP remains `revault.localhost`. Direct macOS AuthenticationServices
requires a signed app with an [associated domain](https://developer.apple.com/documentation/authenticationservices/connecting-to-a-service-with-passkeys)
and a matching web credentials association. This CLI has neither that identity
nor a qualified Linux OS passkey backend. Keep both unavailable until qualified.

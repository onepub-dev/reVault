# Qualify protected Profile isolation (#380)

Do not perform these checks against a production Vault, existing OS login
or real signing Lockbox. The automation uses disposable credentials and
synthetic content. Nothing here implies physical FIDO2 or real desktop
screen-lock/suspend qualification.

## Automated matrix

* `restored_vault_does_not_unlock_independent_profiles`: literal encrypted
  container copy into a second private Vault directory (no platform password
  store), separate backup/restore, ordinary positive-control access, a
  passphrase-protected sole signing owner and an independently protected
  generated-password Profile. The outer Vault credential is known to the
  copied/restored process. Explicit and implicit independent reads/writes,
  wrong factors and cancelled/EOF credential pipes fail. Destructive attempts
  use explicit `--force` on disposable payloads so a confirmation cancellation
  cannot masquerade as a security refusal. Denied operations
  leave archive bytes unchanged; successful independent reads verify payload
  bytes. Warm ordinary access, close-all and agent restart never confer
  independent Profile access. The ordinary session listing must not contain a
  protected cache entry. A legitimate separate recipient may still read, but
  a fresh protected identity and new archive must exclude the old route.
* `isolated_secret_service_auto_open`: same restored-Vault isolation test with
  a private session bus, temporary home and real Linux Secret Service. Enable
  Auto Open through the CLI, remove the explicit outer Vault password, stop
  the agent and use the ordinary control through the platform store. Repeat
  close-all/restart and denied independent access checks with the platform
  store enabled. This qualifies the native Linux service in a private
  environment under the test UID, not isolation between OS accounts.
* `independent_devices_recovery_and_replacement`: simulated native
  authenticator responses, forced handle-deadline expiry without modifying
  the real clock, refusal of new read/write/create/password access, explicit
  Profile lock consuming the handle, and independent lifetime of a reader
  obtained before expiry. A host must close its separately issued Lockboxes.
  No physical authenticator is involved.

Run from `rust/`:

```sh
cargo test --locked -p revault_cli --test password_profiles restored_vault_does_not_unlock_independent_profiles -- --exact
cargo test --locked -p revault_cli --test password_profiles isolated_secret_service_auto_open -- --ignored --exact
cargo test --locked -p revault_vault_api@0.0.79 --lib independent_devices_recovery_and_replacement
```

The real Secret Service test requires Linux, dbus-daemon and
gnome-keyring-daemon. The CLI CI invokes it on Linux. The synthetic
copy/restore check is also run by the macOS and Windows desktop jobs; that
does not qualify their actual Auto Open credential stores.

## Additional manual release qualification

Use the exact candidate executable and a **new disposable OS account**, with its
own graphical session, credential store, empty working directory, private
Vault path and private agent namespace. On a second machine or separate
account restore the disposable Vault backup. Record candidate checksum and
OS/provider with results. Never use the developer or operator's existing
credential store. Do not record passwords or payload plaintext in evidence.

1. Create an ordinary control archive and a separate protected key-pair
   Profile (`lbx vault profiles demo create --protect passphrase`). Create
   a second protected generated-password Profile
   (`lbx vault profiles demo-password create --type password --protect passphrase`).
   Add a synthetic payload to each via the CLI. Verify all original reads
   and write commits through separate invocations.
2. After restoring the test Vault, run `lbx vault verify`, then enable
   `lbx session auto-open vault` and
   `lbx session auto-open lockboxes`. Remove the explicitly supplied outer
   Vault password from the environment/input. Stop the disposable agent.
   Verify that the platform credential store opens the ordinary control
   and returns the original bytes without interactive credentials.
3. With each protected Lockbox cold and then after warming the ordinary
   control, attempt both `cat` and a destructive `remove` operation without
   a Profile factor, explicitly selecting its Profile and with implicit
   selection. Use `remove --force` only on the disposable payload for the
   denied write case so confirmation cancellation is not mistaken for a
   signing or credential denial. Try a wrong synthetic factor and
   intentionally cancel credential input. Confirm a bounded failure, no secret output, and
   unchanged archive SHA-256. Use the right factor and compare the payload
   after each refusal. Check that the protected archive is never listed as an
   open cached session, even after an approved command.
4. Repeat the warm/cold checks after `lbx session close-all`, then after
   `lbx session stop`. Ordinary access should still work via Auto Open;
   independent access should still refuse. Repeat with the ordinary
   control's separate legitimate recipient; reading through that route must
   not unlock a protected identity or permit unauthorised signing.
5. Close every derived application Lockbox handle separately from the
   protected Profile. On the disposable account/host only, exercise the
   actual physical key, native credential store, desktop cancellation,
   session lock and suspend cases in the
   [hardware/recovery runbook](profile-qualification.md). Do not declare
   those scenarios qualified from this automated matrix.

The documented trust boundary remains the process and OS account. An
ordinary cache or Auto Open operation is not an isolated broker, and closing
a Profile cannot revoke data already returned to another process or copied
into an old archive.

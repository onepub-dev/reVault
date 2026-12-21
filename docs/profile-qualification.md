# Profile qualification and recovery runbook

Scope: issues #380, #381, #382 and #383. Use disposable accounts and
synthetic payloads. Record the candidate commit, OS build, provider, key
model, firmware, transport, verification policy and user-visible outcome.
Do not record PINs, recovery codes, raw credentials, private backups, process
environments or unfiltered terminal transcripts.

## Physical device matrix

| Host | Provider to exercise | Actual device outcome |
| --- | --- | --- |
| Linux | USB CTAP2, hmac-secret, PIN protocol 1, desktop dialog | No USB HID node available here. Physical flow untested. |
| macOS | USB CTAP2, hmac-secret, desktop approval | No macOS host exercised. |
| Windows | WebAuthn PRF with user verification | No Windows host exercised. Touch-only mode unsupported. |

No physical vendor or firmware has been qualified in this run. The reported
Linux 0x31 means the key rejected the PIN. The cause remains unknown. A
progress window does not prove that verification succeeded.

1. On each host, use a portable test Vault and a disposable key. Repeat with
   a second vendor if available. Use an empty working directory. Run
   `lbx vault create` and `lbx vault profiles devices ls`. Check permissions
   and support before registration. Never experiment with production PINs.
2. Run `lbx vault profiles demo create --protect device --label primary`.
   Save the offline code separately. Check the approval identifies the
   intended Profile. Enter the PIN only into the trusted local prompt.
   Touch only when prompted by the device. Record whether progress text
   distinguishes pending verification from touch. Stop on any PIN rejection.
3. Run `lbx vault profiles demo devices add spare --authorise-with primary`.
   Verify primary and spare separately with
   `lbx vault profiles demo devices verify LABEL`. Disconnect the other key
   for each check. Repeat with both connected and an explicitly named key.
4. Use a synthetic file named `proof`. Create a signed archive with
   `lbx proof.lbox create --profile demo`, add it with
   `lbx proof.lbox add proof --profile demo` and compare the bytes returned by
   `lbx proof.lbox cat proof --profile demo --authorise-with spare` against
   the original. Verify each invocation requires its own approval.
5. In separate runs, deny the desktop prompt, leave it unanswered past
   expiry, remove the desktop session, unplug before touch, disconnect the
   requested key while leaving another attached, and present an unsupported
   key. Test both reading and adding a new enrolment. Require a bounded
   failure, no second PIN submission, no secret output and unchanged
   `lbx vault profiles demo devices list`. Reconnect the original key and
   compare the bytes again in a new command. A progress window closing is
   not evidence that the underlying USB operation was cancelled.
6. Never generate blocking errors on hardware. Use the simulated CTAP
   statuses in `revault_authenticator/src/ctap/error.rs`. Native USB selection
   chooses one authenticator before assertion. A status mapping test cannot
   prove vendor retry behaviour or Windows provider behaviour.
7. Present two requests in parallel and cancel one. Require no crossover.
   Repeat across screen lock, suspend and agent restart. Record any pending
   request that survives, plus the effective session protection policy.
   Validate audit history with synthetic markers and check for leaked values.
   These real-desktop scenarios remain unqualified.

## Lose both devices and recover

Use the single-key enrolment followed by spare addition above. Enrolling
two keys together without a recovery code is a distinct control. That
configuration needs at least one working device. A machine-bound Vault
does not have a portable unlock password. Provision an independent recovery
recipient before loss.

1. Verify the saved code with `lbx vault profiles demo verify --recover`.
   Export the public key with `lbx vault profiles demo keys export before.pub`.
   Record its public fingerprint and the expected file bytes. Make a full
   encrypted backup with `lbx vault backup portable.backup`. Store the Vault
   passphrase, backup and independent code separately.
2. On a clean test account on a different machine, with neither original key,
   copy only the backup, signed archive and public control data. Run
   `lbx vault restore portable.backup` then `lbx vault verify`. Ordinary
   and explicitly selected reads must fail without approval. Try a wrong
   offline code once. Verify no replacement or downgrade occurred.
3. Run `lbx vault profiles demo protect device --recover` with the valid
   offline code. Enrol a different key, save its new recovery material and
   verify it independently. Compare the new public export to the original.
   Reopen and compare the original bytes. Add a second file using the
   replacement key, stop the test agent and read both in fresh commands.
4. Verify the superseded code fails on this Vault. In a separate disposable
   account restore the original backup again and confirm the old code still
   works there. Protect historical backups accordingly. Make a fresh backup.

## Automated evidence and boundaries

From `rust/`, run these independently. The CLI fixtures isolate the Vault
and Session Agent and use disposable passphrases. The ordinary fixture
disables the platform store. The opt-in Linux case starts a private session
bus and GNOME Keyring in a temporary home under the test user's UID.
The native test supplies synthetic authenticator responses, verifies backup
contents through the restore reader and uses a separate private directory.
It does not emulate a clean OS install, browser, device or desktop.

```sh
cargo test -p revault_authenticator --lib
cargo test -p revault_vault_api@0.0.79 --lib offline_recovery_from_portable_backup
cargo test -p revault_vault_api@0.0.79 --lib independent_devices_recovery_and_replacement
cargo test -p revault_cli --test password_profiles restored_vault_does_not_unlock_independent_profiles
cargo test -p revault_cli --test password_profiles isolated_secret_service_auto_open -- --ignored
cargo test -p revault_cli --test password_profiles protected_profile_is_command_scoped
cargo test -p revault_cli --test password_profiles desktop_policy_covers_warm_reads
```

These checks passed on Linux during development. The Auto Open run used
the real Secret Service. After restore, explicit verification and setup,
the test removed the Vault password and restarted the agent. The ordinary
control returned the expected bytes. Both protected types still required
their independent passphrases. This run did not exercise OS account isolation.

For additional qualification use a separate, disposable OS account with its own
credential store, never a shared developer account. Repeat the isolation
test with `lbx session auto-open lockboxes`, remove explicit password inputs
and check ordinary access cold, after opening a control, after close-all,
and after stopping the agent. Both protected types must refuse implicit
and explicit unattended reads and writes. Supply the right factor and
compare bytes after each denial. Check a legitimate second recipient can
read only through its own route. Lock the application Profile handle, expire
a second handle, and close derived readers separately. Other platform stores remain untested.

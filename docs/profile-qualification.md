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
   `lbx vault create` and `lbx vault profiles fido2 ls`. Check permissions
   and support before registration. Never experiment with production PINs.
2. Register each disposable key with `lbx vault fido2 add primary` and `lbx vault fido2 add spare`. Run `lbx vault profiles demo create --protect fido2 --label primary`.
   Save the offline code separately. Check the approval identifies the
   intended Profile. Enter the PIN only into the trusted local prompt.
   Touch only when prompted by the device. Record whether progress text
   distinguishes pending verification from touch. Stop on any PIN rejection.
3. Run `lbx vault profiles demo fido2 add spare --authorise-with primary`.
   Verify primary and spare separately with
   `lbx vault profiles demo fido2 verify LABEL`. Disconnect the other key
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
   `lbx vault profiles demo fido2 list`. Reconnect the original key and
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
3. Run `lbx vault profiles demo protect fido2 --recover` with the valid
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

## Candidate-bound human release gate

Routine CI still runs the automated tests above. The release gate adds
physical security-key qualification only when needed. The first candidate
requires all three host-provider results. Later releases may reuse retained
verified qualification from an ancestor only when the source comparison
contains documentation, tests and version-only package metadata changes;
new code, registry dependencies, build or release workflow changes, truncated
comparisons, expired evidence or unknown paths require a fresh qualification.
This is deliberately more conservative than trying to infer hardware impact.
A new qualification requires a CLI or all-scope candidate, because a
bindings-only candidate does not contain a CLI distribution. Ordinary
bindings-only publication is possible using qualifying ancestor evidence
when that comparison passes.

The required platforms are **Linux USB CTAP2**, **macOS USB CTAP2** and
**Windows WebAuthn** using PIN and touch. The report records the exact
architecture actually tested, device models, firmware, and OS build; it does
not claim other hardware/OS architectures passed. A second vendor is useful,
but one is not presently required. A missing or skipped platform fails the
release gate. Windows touch-only is unsupported, not silently passed.
Testing with USB keys does not imply support for NFC or every transport.

### One-time maintainer setup

After the new trusted workflow is reviewed and merged to main, the repository
owner must create **hardware-qualification** under Settings → Environments.
Add Brett Sutton (GitHub login `bsutton`, stable account ID 900408) as a
required reviewer. Restrict deployment branches to `release-candidates/*`;
disable administrator bypass. The sole owner may submit and review their own
**actual tested result**, so do not enable prevent self-review for this
environment unless another explicitly authorized reviewer/policy is adopted.
The CI verifier independently checks approval history, reviewer account ID,
and exact report hash, so an environment accidentally created with no
reviewers, a deployment bypass, a bot, a rerun, or an approval without the
matching comment will not qualify. GitHub plan/repository limitations can
affect required reviewers: if unsupported, stop; do not publish through a
different path. A separate reviewed policy could use a maintainer-only
authenticated manual dispatch with a digest-bound statement, but must
explicitly record the reduced separation of duties and replace the current
approval rule. There is no automatic fallback.

Never authorize a delegated AI, bot, or CI token to cast this approval, and
never approve from metadata alone. The owner reviews completed local test
outcomes. The trusted human's authenticated account and attestation are the
authorization boundary; no public software can prove that the operator
really performed a physical touch or distinguish a person from arbitrary
programs exercising that person's already-authorized GitHub credentials.
Keep the reviewer credentials under human control. The gate never performs
an actual review itself.

### Fetch and exercise the exact candidate

Prepare once with `revault-tool release prepare all` (or `cli`), passing all
ordinary automated CI checks. Obtain its prepare run ID. The helper requires
an installed reviewed `revault-tool`, GitHub CLI with read access to candidate artifacts, a graphical
desktop, and disposable physical devices with known existing FIDO2 PINs.
Use a **disposable OS account** and private workspace, not your everyday
developer account nor your production signing keys. Do not reset a hardware
key, change its PIN/PUK, try unknown PINs repeatedly, or use a device with
important credentials. Use at least three disposable devices for primary,
spare and replacement, separately connected when required. The helper does
not need administrator rights and does not collect secrets.

On each supported platform, from reviewed source:

```sh
revault-tool release hardware fetch 12345678 ./qualification-12345678
```

Use the
same candidate ID on each host. The helper verifies the successful run's
main ancestry, unchanged immutable branch, candidate seal, complete
artifact inventory, the actual downloaded ZIP hash, and its extracted
archive and CLI SHA-256. It refuses to overwrite prior directories and does
not run any executable or access any device at fetch time.

For each command from the physical device matrix above, prefix the command
with the wrapper instead of using the installed CLI. It re-verifies the
binary against the sealed distribution, strips inherited Lockbox credentials
and simulation overrides, creates independent Vault/agent directories for each
stage, and disables platform password storage to avoid persisting a test
credential. It requires interactive operator confirmation each time, runs
the CLI in the stage directory, and bounds each command to five minutes. A
timeout is a failed test; do not retry blindly. The real operating system, desktop and
authenticator remain in use. The wrapper does not turn off sleep protections. The disabled platform
password store prevents this hardware exercise from being confused with native
Auto Open qualification. Separately follow
the [profile isolation qualification tracked in #380](https://github.com/onepub-dev/reVault/issues/380) in a
real disposable OS account/credential store; the earlier private Linux
Secret Service simulation under the same UID is not equivalent.
Never capture an unrestricted transcript or redirect prompts containing
recovery material.

Create the stage directory before writing a synthetic proof file. For example
write a small known value:

```sh
mkdir -p qualification-12345678/device
printf 'revault qualification proof\n' > qualification-12345678/device/proof
revault-tool release hardware run qualification-12345678 device -- vault create
revault-tool release hardware run qualification-12345678 device -- vault profiles fido2 ls
revault-tool release hardware run qualification-12345678 device -- vault fido2 add primary
revault-tool release hardware run qualification-12345678 device -- vault fido2 add spare
revault-tool release hardware run qualification-12345678 device -- vault profiles demo create --protect fido2 --label primary
revault-tool release hardware run qualification-12345678 device -- vault profiles demo fido2 add spare --authorise-with primary
revault-tool release hardware run qualification-12345678 device -- vault profiles demo fido2 verify primary
revault-tool release hardware run qualification-12345678 device -- vault profiles demo fido2 verify spare
revault-tool release hardware run qualification-12345678 device -- proof.lbox create --profile demo
revault-tool release hardware run qualification-12345678 device -- proof.lbox add proof --profile demo
revault-tool release hardware run qualification-12345678 device -- proof.lbox access list
revault-tool release hardware run qualification-12345678 device -- proof.lbox extract proof readback --profile demo --authorise-with spare
```

For Windows PowerShell, create the same exact LF-terminated synthetic proof
instead of the Bash mkdir/printf commands:

```powershell
New-Item -ItemType Directory qualification-12345678/device
[IO.File]::WriteAllBytes("$PWD/qualification-12345678/device/proof",[Text.Encoding]::ASCII.GetBytes("revault qualification proof`n"))
```

For the later second proof use the following. Do not use CRLF line endings:

```powershell
[IO.File]::WriteAllBytes("$PWD/qualification-12345678/recovery/second-proof",[Text.Encoding]::ASCII.GetBytes("post-recovery signed proof`n"))
```

Verify the primary/spare independently by disconnecting the other, and
exercise both connected with explicit selection. Carry out every failure
scenario above with separate disposable operations (including enrolment,
reads and writes). Compare the pre/post Vault enrolment list and file bytes,
deny/expire actual desktop and device requests, unplug and reconnect,
test no desktop or unavailable/unsupported provider, run concurrent
requests and cancel one, lock/suspend and restart the isolated agent.
Don't deliberately reject actual hardware PINs; observe the no-retry
boundary with denied/removed/wrong-selected devices, and rely on the
automated rejected/blocked-status tests for those errors. A failure or
unsupported required scenario prevents this platform qualifying. Never
change the actual device configuration to manufacture a passing result.

Before transfer, perform the recovery preparation commands:

```sh
revault-tool release hardware run qualification-12345678 device -- vault profiles demo verify --recover
revault-tool release hardware run qualification-12345678 device -- vault profiles demo keys export before.pub
revault-tool release hardware run qualification-12345678 device -- vault backup portable.backup
revault-tool release hardware record qualification-12345678 device device-result.json
```

The last command checks synthetic byte equality and the existence of the
public export, archive, and backup. It asks the operator to affirm each
physical test explicitly; it never treats command success alone as proof
of physical behavior. Use a private non-secret result file outside the
Vault. No device serial number, PIN or recovery code belongs in it.

### Recovery on a clean host

Use a different clean disposable OS account/host of that platform, with
neither original device present. Fetch the same candidate there. Copy only
the encrypted test `portable.backup`, `proof.lbox`, `proof`, and public
`before.pub` into its new `qualification-12345678/recovery` directory.
Do not copy the original Vault directory, keyring or session agent state.
Supply the disposable Vault passphrase and the independent offline recovery
code separately through the trusted prompts. The original devices stay
disconnected throughout. Follow the recovery steps above; for example:

```sh
revault-tool release hardware run qualification-12345678 recovery -- vault restore portable.backup
revault-tool release hardware run qualification-12345678 recovery -- vault verify
# Require implicit and explicit read refusal WITHOUT the original devices/approval.
revault-tool release hardware run qualification-12345678 recovery -- proof.lbox extract proof forbidden
revault-tool release hardware run qualification-12345678 recovery -- proof.lbox extract proof forbidden --profile demo
# Require a wrong offline code to be refused and the Vault unchanged.
revault-tool release hardware run qualification-12345678 recovery -- vault profiles demo verify --recover
# Use the valid code to enroll a DIFFERENT disposable key; save the new code privately.
revault-tool release hardware run qualification-12345678 recovery -- vault fido2 add replacement
revault-tool release hardware run qualification-12345678 recovery -- vault profiles demo protect fido2 --recover --label replacement
revault-tool release hardware run qualification-12345678 recovery -- vault profiles demo fido2 verify replacement
revault-tool release hardware run qualification-12345678 recovery -- vault profiles demo keys export after.pub
revault-tool release hardware run qualification-12345678 recovery -- proof.lbox extract proof readback --profile demo --authorise-with replacement
```

Write a new synthetic file `second-proof` in the recovery stage. Add it
using the replacement key, stop the isolated Session Agent, and read both
files in fresh commands. Verify old offline code FAILS, then new code
succeeds. Check the independently restored ORIGINAL backup under a new
`historical-control` stage: copy the encrypted original backup there,
restore it, and verify the superseded code still works for the original
state. Never mistake this expected historical access for access to the
newly recovered Vault. Keep backup and recovery codes separate throughout,
and discard only the disposable test data after qualification. Do not send
private backup files to CI.

```sh
printf 'post-recovery signed proof\n' > qualification-12345678/recovery/second-proof
revault-tool release hardware run qualification-12345678 recovery -- proof.lbox add second-proof --profile demo --authorise-with replacement
revault-tool release hardware run qualification-12345678 recovery -- session stop
revault-tool release hardware run qualification-12345678 recovery -- proof.lbox extract proof readback --overwrite --profile demo --authorise-with replacement
revault-tool release hardware run qualification-12345678 recovery -- proof.lbox extract second-proof second-readback --profile demo --authorise-with replacement
revault-tool release hardware run qualification-12345678 recovery -- vault profiles demo verify --recover
# After verifying old and new codes separately, prepare historical-control as above:
revault-tool release hardware run qualification-12345678 historical-control -- vault restore portable.backup
revault-tool release hardware run qualification-12345678 historical-control -- vault profiles demo verify --recover
revault-tool release hardware record qualification-12345678 recovery recovery-result.json
```

The recovery recorder checks both synthetic payloads, equality of exported
public identity, and the historical control Vault. It requires human
affirmation of the failed attempts, replacement, and clean-account provenance.
Record a failure honestly if the test cannot be performed; do not produce
passing evidence. The reports are small attestations, not a cryptographic
proof of a physical touch. Copy the two non-secret stage reports together
on the matching platform and combine them:

```sh
revault-tool release hardware combine qualification-12345678 device-result.json recovery-result.json hardware-report.json
```

The command prints the report SHA-256, a copyable `gh workflow run` command
on the exact candidate ref, and the required approval comment. It does **not**
submit or approve anything. Run that command personally using your GitHub
account. Inspect the validation job summary and downloaded report. When
the **hardware-qualification** environment requests review, confirm the
actual results and enter `QUALIFY <printed-report-sha256>` as the approval
comment. If the outcome was not actually observed, reject instead. A missing
comment, wrong hash, wrong reviewer, bypassed environment or rerun does
not qualify. On failure dispatch a fresh report after resolving it, not a
rerun. Repeat for every required platform using evidence for that same
candidate. Only then use normal `revault-tool release publish --candidate
12345678`; promotion independently verifies the reports and approval
history before tags, registry credentials or release assets. The retained
CLI/archive bytes are promoted, never rebuilt.

Do not use prior pre-gate candidate branches or old release tags to bypass
qualification. Prepare a new candidate from the reviewed main containing
the gate. Keep reports and candidate artifacts until publication finishes.
When retained qualification expires, new actual tests are required. No
physical results were obtained by implementing these tools: #381 and #382
remain open until real host/device evidence is collected.

# Profile approval, effective access and local agents

Review for #383 and #379, supplementing [decision 006](006-protected-profiles.md).
Scope is the native source tree. This review does not certify third-party GUIs
or imply that every language facade exposes every native operation.

## Which credentials work?

| Operation | CLI | Rust | Native bindings and desktop UI |
| --- | --- | --- | --- |
| Read | A matching recipient, password, raw key or warm session can read. Selecting a protected Profile requires its own factor. | An authorised Profile can open a reader. An already issued reader has its own lifetime. | The native bridge exposes scoped handles. An application can retain returned plaintext. The approval dialog is not a file viewer. |
| Sign and write | Owner-signed mutations need signing authority as well as content access. An independent password recipient alone cannot supply the owner's signature. | A key-pair Profile can supply its signer. Password writes require separate signing authority or an unsigned archive. | Check each facade's file API. A desktop unlock alone establishes no write or destination policy. |
| Share and revoke | Grant adds another route. Revoke rewrites with a fresh content key and evicts the old local cache entry. Copies made earlier keep their grants. | The writer manages grants and key replacement. The host must manage other caches and handles. | No universal desktop approval boundary. Verify the wrapper's operation and close issued handles. |
| Export | Public key export is possible while locked. Ordinary private-key loading excludes protected Profiles. A separately authorised password disclosure yields a reusable credential. | An unlocked Profile can expose its generated password. Public metadata remains available. | The unlock ABI returns a handle, not a private key export. No such guarantee about plaintext after use. |
| Protect, downgrade and replace | Conversion from Vault-only protection clears sessions. Removing or changing independent protection needs current approval or supported recovery. Replacing factors does not rotate the identity. | Creation, conversion, replacement and recovery are Vault operations. FIDO response verification belongs to the host. | The unlock ABI supports passphrase creation/conversion, credential unlock and desktop approval. It has no dedicated downgrade, key enrolment or recovery-management opcode. |
| Recover | Portable backup plus Vault password restores the outer Vault. Independent protection survives. | Old snapshots retain old factors. A restored identity may still open newer archives shared to it. | No automatic reset by the dialog. Treat backup management as a separate operation. |

Sources: [CLI selection](../../rust/revault_cli/src/commands/mod.rs),
[access changes](../../rust/revault_cli/src/commands/keys.rs),
[Profile API](../../rust/revault_vault_api/src/vault_directory/protected_profiles.rs),
[ABI dispatch](../../rust/revault_bindings/src/profile_api.rs) and
[operation inventory](../../bindings/api/rust-to-abi.tsv).

Before trusting a restriction, inspect active slots with `lbx NAME access list`.
Consider other holders of each private key or password, remembered passwords,
the platform store, explicit environment and file inputs, raw content keys,
agents, live handles and earlier copies. Slot counts cannot enumerate these
holders. Auto Open can supply an outer credential or another valid route.
The protected route does not cache its content key. Profile protection does
not retroactively withdraw access already given.

For migration, stop writers, inventory files, metadata, form definitions,
variables and recipients, then create a fresh key-pair Profile. Record its
public fingerprint independently. Create a new archive with that Profile,
transfer data in a trusted environment and verify the new owner and signed
updates after reopening. Compare extracted bytes and metadata before retiring
the old archive. Deliberately try the old identity against the new file and
retain the old file as a positive control. Do not add old recipients by
default. A byte copy of the encrypted file preserves its old access.

## Approval boundary

[Request display and history](../../rust/revault_cli/src/commands/activity.rs)
record selected operands, operation, target, Profile and process ancestry.
Paths, names and process names can themselves be sensitive. History is
user-writable advisory data. It is neither an immutable audit log nor a
trusted identification of a human. Avoid storing secrets in names.

The ordinary desktop policy can be silent, notify or approve. A protected
desktop prompt can supply the approval instead. An unanswered desktop request
expires after two minutes. A denial ends that request. A fresh command must
request approval again. The native application handle admits new operations
for up to five minutes. Free or lock it explicitly and close derived handles
separately. Session Agent restart clears that process's memory but cannot
recall a reader, a backup or an output. Auto Open may repopulate a session.

Each authenticator request uses a fresh challenge. FIDO user verification
and presence do not sign the displayed command, destination, file contents,
redirection or consumer. The shell can redirect stdout outside the CLI.
Two concurrent callers can present similar requests. No reviewed contract
serialises them, guarantees revocation on screen lock, or cancels every
in-flight device operation at suspend. Session sleep policies are separate.
Treat unattended, ambiguous or overlapping prompts as grounds to deny.
Live lock, suspend, race, cancellation and destination substitution tests
remain open. See [qualification](../profile-qualification.md).

The native USB implementation uses CTAP2 hmac-secret, while Windows uses
WebAuthn PRF with verification. These yield a credential-specific secret for
opening the protected record. PIV would require a separate smart-card key
management, provider, policy and recovery implementation. No PIV fallback
is assumed. Touch-only USB verification establishes presence, not PIN entry.

## Decision on software Profile PINs

Retain the existing CLI spelling and cross-platform desktop support. Describe
it as a local confirmation step for accidental access and CLI-only automation.
The five-attempt rule belongs to the normal client and platform store. It is
not a tamper-resistant guarantee against code controlling that account.
Do not change stored credentials or require migration for this wording.

| Threat | Software PIN | PIN-verified FIDO2 | Separate agent account / broker |
| --- | --- | --- | --- |
| Mistaken command | Extra confirmation | Key interaction | Default deny policy |
| CLI-only automation | Stops silent protected use | Requires device approval | Can allow specific actions |
| Unrestricted same-user program | Cannot trust client or local retry state | Hardware retains its secret, but a compromised client can misrepresent a request or retain output | Isolation requires separate OS privileges and trusted UI |
| Compromised broker or administrator | Outside guarantee | Device may still require presence, host outputs remain exposed | No host integrity guarantee |

Prefer running automation under a restricted account with deliberately
limited recipients. Consider a dedicated broker only for deployments that
need per-operation human approval while the requesting account is untrusted.
Do not ship a general-purpose broker as part of this change.

### Proposed broker contract and acceptance criteria

A separate service account owns keys, policy, approved executable versions,
retry state, backups and an authenticated channel to an independently trusted
approval device or session. The requesting UID may submit requests but cannot
administer the service or its UI. A socket peer UID identifies an account
only. Never display a caller-supplied description as the approval itself.

1. `prepare(profile, archive_id, revision, operation, input_digest, destination, ttl)`
   resolves immutable inputs and an allowlisted destination inside the service.
   Return a random request ID. Permit narrow operations such as delivering
   one named field to a preconfigured service. No raw key or arbitrary
   decrypt, export, shell or caller-selected executable endpoint.
2. Display the exact resolved tuple on the trusted channel. Bind a single
   approval to its nonce, policy version and expiry. Revalidate before use.
   A changed file, recipient, destination or policy must fail closed.
3. `execute(id)` atomically consumes one approval. Two concurrent attempts
   yield at most one delivery. `cancel(id)`, timeout, lock, suspend, restart
   and service failure invalidate pending requests. Never silently retry an
   uncertain delivery or fall back to local credentials.
4. Return a receipt by default. A permitted plaintext response is copyable
   forever by its recipient. Even a trusted destination can log its input.
   Audit IDs and outcomes without values. Test output redirection, denial,
   replay, parallel calls, stale revisions and service outage with synthetic data.
5. Enrol a fresh service identity, verify public fingerprints, test recovery
   and rotate old grants. Restore policy and protected retry state through
   administrator-controlled recovery. Reject rollback and discard outstanding
   approvals after restore. Never import live user agent caches.

These are proposed invariants, not properties of the existing CLI.

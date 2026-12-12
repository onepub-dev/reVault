# Archive security and recovery contract

Date: 2026-09-26. Scope: requirements for the v4 design evaluation, with observed
implementation limits explicitly identified. This is not a security certification
or a claim that experimental native blocks meet the contract. Product authority
is [Project goals](../manual/project-goals.md); delivery status is in the
[v4 plan](archive_v4_plan.md). Protocol changes require the decision process below.

## Assets, actors and boundaries

Protect file bytes and names, directory/symlink metadata, variables, form schema
and values, access records, owner signing keys and Vault credentials. An archive
recipient holding its content key is not automatically an authorized writer in
signed modes. In unsigned password archives, password holders are authorized
writers; no individual authorship or protection against those writers is promised.
Owner authorization in signed modes must remain meaningful even against a recipient
who can recompute symmetric authentication tags. Password guessing resistance,
key wrapping and hybrid signatures retain their existing cryptographic policy;
layout experiments may not replace them to improve a benchmark.

Assume an attacker can read/copy archives, truncate or replace storage, edit
arbitrary bytes, provide hostile lengths/offsets/compressed streams and replay
an older authentic copy. A storage provider or network peer is untrusted. An
ordinary storage failure can stop any write, sync, truncate or rename. Injected
I/O errors and actual process death are separate test conditions.

The local OS, cryptographic implementation and authorized process are trusted
while handling plaintext. The archive cannot protect plaintext already exported
by an authorized recipient or a compromised process. An attacker who possesses
the owner's signing key can authorize new content. No standalone archive can
prove it is the latest copy without external freshness state.

## Protection modes

The October 11 security implementation makes unsigned creation the default for
new password archives in native APIs, the CLI and bindings. Qualification is tracked
in the [security prerequisite](archive_v4_plan.md#security-prerequisite-and-performance-pause--2026-10-11).
Explicit signed creation and existing signed archives retain their requirements.
New mixed password/contact archives remain signed. Adding or removing access on
an existing archive preserves its signing mode; password addition must never
silently strip signing. Creation APIs choose one initial protection; adding another
credential preserves that choice. Contact-created archives therefore stay signed
when password access is added. This is not whole-format release qualification.

| Mode | Confidentiality | Integrity / authorization required |
| --- | --- | --- |
| Encrypted, signed | Content and private metadata protected under the archive keys | Symmetric authentication plus owner-authorized committed membership; a read-only key holder must not forge owner-authorized data |
| Encrypted, unsigned | Content and private metadata protected | Symmetric authenticity against parties without the key; no distinct owner-write guarantee against key holders |
| Plaintext, signed | None for public payload | Owner-authorized content and metadata, independent of who can rewrite storage |
| Plaintext, unsigned | None | Structural checks and accidental-corruption detection only; checksums do not establish provenance |

Signing and encryption are independent dimensions. Tests must cover all four,
with both codecs and padding policies. The table is the required interpretation,
not evidence that each experimental path implements it. Public format selectors,
archive identity, public access information, total size and access patterns may
leak information; padding reduces selected size leakage, not all traffic analysis.
Inventory exact public fields in the selected wire specification before release.

## Committed membership and ordinary reads

A reader must bind an object to the authenticated archive identity, selected
commit generation, logical identity/path, kind, permissions, length, ordering,
codec and physical descriptor. It must reject cross-archive substitution,
reordered/duplicated extents, stale replacements, deleted entries and unpublished
preparation. A self-consistent frame checksum is not a membership proof.

The [accepted selective-read decision](selective_authenticated_reads.md) changes
experimental v4 detection timing: ordinary reads authenticate the selected root,
required index pages and requested chunks, including signed plaintext. Unrelated
damage is detected on access or full audit. Owner-authorized membership remains
mandatory; full audits and destructive operations retain their wider checks.
Released format-3 behavior is unchanged. Recovery must preserve authorization.

The revised native `CommitAuth` V3 authenticates the selected root and its graph
commitments. References bind physical extents and canonical page contents,
including archive/mode, page identity and sequence, and ordered object identities,
kinds, lengths and payloads. TOC, variable, form, free-space and redaction trees
verify references before returning or using their contents. Cache hits and fresh
reads verify the exact decoded page being used. Symlinks carry object commitments;
file frames retain their authenticated TOC descriptors and frame digests.

Control records use canonical raw framing with validated physical extents. Access
metadata is authenticated after credential bootstrap. Bootstrap considers the two
selected-header directory offsets, caps each directory at 1 MiB, uses fixed Argon2
parameters and rejects malformed wrapping shapes before derivation. Total slot
derivation attempts have no separate work budget; parsing bounds alone do not
qualify the complete resource gate. Empty state is also
authenticated. Signed plaintext no longer requires hashing all content on open:
owner signatures authorize the graph, and requested content verifies against it.
Cleanup uses authenticated extents and verifies retained packed objects before
relocation. These changes do not provide freshness against whole-archive rollback.

Earlier experimental native v4 commitments require the isolated, pinned
[migration exporter](../tools/experimental-v4-exporter/README.md). The current
reader does not downgrade to their weaker interpretation. Migration authenticates
the imported state going forward; it cannot prove that historical source bytes
were never tampered with. Released format-3 readers remain isolated and unchanged.

## Extraction permissions

CLI extraction, including mirror extraction, must restore stored file and
directory permissions by default on platforms that support them. Users can
explicitly select `--no-restore-permissions` to use host-created permissions;
the existing `--restore-permissions` flag remains accepted for compatibility.
Restoration uses the archive's stored metadata, not the current source host's
permissions. It must retain the existing path, overwrite and integrity checks.
This CLI policy does not change library `ExtractPolicy` defaults or import
semantics. See the [CLI permission options](cli_how_to.md#permissions).

## Transaction recovery and physical reclamation

Transaction recovery selects a complete old or new committed generation after
interruption. It is distinct from salvage of damaged data. The maintained
[transaction protocol](../manual/develop-with-revault/transactions.md) controls
publication, preparation reservations, durable cleanup and tail trimming.

Every physical range must be live, retained control/history, zero and reusable,
or durably tracked work. Track the complete padded allocation, not just logical
payload length. Shared allocations require preserving/re-encoding neighbours
before retirement. No-change updates must not repeatedly allocate preparation
or history. Recovery itself must be interruptible and resumable.

Completed deletion/abort must remove retired or abandoned recoverable payload
from the current archive before that space is declared reusable. It does not
promise erasure of copies, backups, snapshots or device-level remnants. Sharing
must not expose prior abandoned/deleted bytes through the current archive.

## Damage recovery

Recovery reports distinguish an intact authorized object, a partially recovered
object with authenticated ranges, and an object whose authority cannot be proved.
Never promote the latter to a successful authorized recovery. Do not infer a
commit from the largest sequence in scanned, unauthenticated metadata.

Native recovery uses the selected authenticated root and reachable TOC as current
membership authority, including an empty TOC. Missing membership does not promote
scanned historical records into current content. Bounded header repair must still
verify the original authentication tag. Loss of the selected membership proof can
therefore prevent native current-state salvage; candidate detached-proof recovery
is a separate capability and does not establish native region-loss qualification.

An intact object should survive unrelated payload damage when its publication
and membership proofs survive. If the selected proof of commitment is destroyed,
report that limit. Falling back to a previous valid generation must be explicit:
it can resurrect a subsequently deleted record, so cannot silently represent the
current committed state. Copying the entire file from an old signed snapshot has
the same rollback limitation even if every signature verifies.

Current native recovery opens a reconstructed archive snapshot before authorizing
an entry. Whole-content verification or missing tail control records can therefore
prevent recovery of intact neighbours. The two reproduced native failures remain
blockers. [Decision 001](decisions/001-v4-signing-and-recovery.md) evaluates how to
separate membership proof from verification of unrelated contents.

## Resource and secret-handling boundaries

Check overflow, bounds, overlap, identity, count and decoded-size limits before
allocation. Cap parser work, decompression, queues, cached plaintext and parallel
workers; run hostile-input cases on native and WASM. A claimed file size is not
permission to allocate that many bytes. Verify authentication before releasing
bytes to callers, including partial/range APIs.

Do not put production credentials in benchmarks, fixture logs, command arguments
or unencrypted migration intermediates. Minimize secret lifetime and preserve
existing secure-memory policies. Desktop credential services are optional;
explicit-credential workflows must not require a desktop session. Suspend cache
clearing and unattended credential behavior are platform capabilities requiring
separate tests, not archive-format properties.

## Decisions and evidence required before release

1. Review owner authorization in all modes, especially malicious content-key holders.
2. Select an independent recovery proof with explicit proof-loss and freshness limits.
3. Validate the accepted selective-read contract, including unchanged mutation, erasure and sharing boundaries.
4. Review encodings, domain separation, nonces, proof substitution and resource bounds.
5. Execute corruption, malicious mutation, rollback, crash and cross-version vectors.

Implementation owner for this draft: Codex. Product/security reviewer: unassigned.
No cryptographic protocol change is activated by this document. The related
[evaluation contract](archive_v4_evaluation.md) records the evidence still needed.

## Key server transport

Publishing, exchange and replication use a shared TLS provider. It allows
TLS 1.3 with X25519MLKEM768 and either AES-256-GCM or ChaCha20-Poly1305.
The native listener requires the same policy. Plaintext key API traffic is
limited to loopback. ACME and SMTP retain separate policies. Conventional
certificate signatures still authenticate the server, so hybrid key exchange
alone does not provide post-quantum authentication. Deployments behind a
reverse proxy must qualify the external TLS endpoint separately.

## Format 6 cryptographic boundary

The format-6 reader identifies an archive by `LBX6HDR\0` and a little-endian
version of 6. These fields are part of the authenticated header message.
The high seven bits of the 16-bit little-endian mode field at offset 10
select an immutable cryptographic suite. Suite 1 is the original development
encoding. Suite 2 is the default for new archives. It binds the same mode and
suite word into the commit root and signed commit flags. Readers check both
header copies, reject conflicting or unknown suites, and verify the expected
flags against the authenticated graph. Suite 1 retains its original mode-only
commit flags for migration. A future suite needs an explicit implementation,
interoperability tests and a compatible release line.

Commit authentication records use version 3 with length-prefixed keys and
signatures. The encoding permits 16 KiB per public key and 64 KiB per signature.
The verifier still requires precisely the two supported algorithms. Larger
signature capacity does not authorize any additional algorithm.

Contact records use suite 2. Key-directory version 2 uses slot kind 3 for
contact access. The sender generates an ephemeral X25519 key and performs a
fresh ML-KEM-1024 encapsulation. Both participants reject an all-zero X25519
shared secret. The 32-byte wrapping key is SHA-512/256 over the fixed-width
concatenation of the following fields, in order.

| Field | Bytes |
| --- | ---: |
| X25519 shared secret | 32 |
| ML-KEM-1024 shared secret | 32 |
| Sender's ephemeral X25519 public key | 32 |
| ML-KEM-1024 ciphertext | 1568 |
| Recipient's X25519 public key | 32 |
| Recipient's ML-KEM-1024 encapsulation key | 1568 |
| ASCII suite label | `revault-v6/x25519+ml-kem-1024/sha512-256/chacha20-poly1305` |

The combiner follows equation (15) of NIST SP 800-227. A contact wrapping key
encrypts one content key using ChaCha20-Poly1305 with an all-zero 96-bit nonce.
Fresh encapsulation on every wrap is essential to that nonce policy. The
payload cipher uses a 256-bit key, random 96-bit nonces and 128-bit tags.
For `q` random nonces under one key the collision probability grows
approximately as `q(q-1)/2^97`. Migration with a fresh content key starts a
new nonce space. [NIST SP 800-227](https://doi.org/10.6028/NIST.SP.800-227)

Signed commits bind their key identifiers and require both Ed25519 (identifier
1) and ML-DSA-87 (identifier 3) to verify. The 87 parameter set adds 640 bytes
per public key and 1,318 bytes per signature compared with ML-DSA-65. Contact
ciphertexts grow by 480 bytes compared with ML-KEM-768. Format 6 retains the
classical algorithms supported by the released Rust implementations. X448 and
Ed448 would require new implementations and interoperability qualification.
SLH-DSA offers an independent hash-based design with larger signatures. NIST
selected HQC for future standardization. These alternatives are outside the
format-6 suite. [FIPS 203](https://doi.org/10.6028/NIST.FIPS.203),
[FIPS 204](https://doi.org/10.6028/NIST.FIPS.204),
[FIPS 205](https://doi.org/10.6028/NIST.FIPS.205),
[NIST HQC selection](https://csrc.nist.gov/news/2025/hqc-announced-as-a-4th-round-selection)

Suite 2 password slots use kind 4. A single profile byte follows the 64-bit
slot ID before the length-prefixed salt and ciphertext. Profile 1 selects
Argon2id v1.3 with 128 MiB, three iterations, one lane, a fresh 128-bit salt
and a 256-bit result. The wrapping AEAD binds the domain
`revault-v6/password-slot/` followed by bytes 4 and 1. Readers reject unknown
profiles before requesting memory. Suite 1 retains kind 1 with 64 MiB and
empty associated data. Upgrading a slot requires its original credential.
The caller wipes the working arena on exit. Password entropy
still limits resistance to offline guessing. The header MAC uses HMAC-SHA-512
truncated to 192 bits. Public checksums serve corruption detection and remain
usable by the discriminator when identifying a historical archive.

A recipient who copied ciphertext before migration can continue attacking
that copy under its original algorithms and credentials. A new signature
attests to the migrated state only to the extent that the historical state
and the change of signing authority were validated.

The 4 December 2026 workspace audit uses RustSec database revision
`5cbfe494`. The candidate lockfile selects `curve25519-dalek 5.1.0` for
the format-6 CLI and API. The isolated format-1 exporter still depends on
`curve25519-dalek 4.1.3` through its historical Ed25519 and X25519 libraries.
RustSec flags that version. Its affected AVX-512 implementation requires a
nightly compiler. Build historical exporters with the repository's pinned
stable Rust toolchain. The audit also reports maintenance warnings for
`chrono`, `zbus_names`, `zvariant` and `zvariant_derive`.
[RustSec advisory RUSTSEC-2026-0620](https://rustsec.org/advisories/RUSTSEC-2026-0620.html)

CodeQL flagged thirteen constant values in the bundled format-5 reader.
Two are zero-filled header fields in pages that store cleartext and a
checksum. The encrypted page path obtains a fresh nonce.
The protected-buffer sealing routine initializes its nonce buffer to zero
and fills it from the OS random source before calling the cipher. The three
Argon2 findings use synthetic inputs in a compatibility test. The seven
shared-layout findings are benchmark and test fixtures. The historical
source retains those values for reproducibility.

The PR alert gate reported 13 findings on revision `6daf5e0f`. In
`archive_reader/file_format/page.rs`, lines 772 and 921 write the unused
nonce field for cleartext pages. In `archive_reader/keys/crypto.rs`, line
118 initializes the buffer that `getrandom` fills before sealing. A random
source error returns before encryption. The remaining locations are in
`#[cfg(test)]` code or its fixtures. They cover the Argon2 compatibility
inputs in `keys/key_derivation.rs` and the index and block nonce domains
in `benches/shared_layout.rs`. The exporter includes that layout through
its storage test module. None of these locations supplies a constant nonce
or key to production encryption. [CodeQL alert gate](https://github.com/onepub-dev/reVault/runs/145064833211)

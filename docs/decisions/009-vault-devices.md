# Vault devices and migration of legacy FIDO2 enrolments

## Register once per Vault

Use one device name for each physical key. Connect each key in turn and run
its registration command. Registering a key grants no Profile access.

```sh
lbx vault devices add everyday
lbx vault devices add backup
lbx vault devices list
```

New hardware Profiles and added enrolments select registered names. A
Profile without an explicit label selects the registered name `primary`.
For a new Profile with a recovery code, save the code before proceeding.

```sh
lbx vault profiles signing create --protect device --label everyday
lbx vault profiles signing devices add backup
lbx vault devices status
lbx vault devices verify backup
```

Verify with only the backup key connected. Status reports stored associations.
Verification actually opens and locks each associated Profile. Missing
coverage returns a nonzero exit status. An authentication failure stops
the operation to avoid further PIN attempts.

## Browser passkeys

Use `--provider browser` with Profile creation or device addition. A browser
passkey belongs to the Profile and may sync between devices. Status lists
these labels separately. They do not count as verified physical backups.
Migration retains the browser provider and credential without prompting
for a physical key for that slot. When the remaining devices use different
providers, select one explicitly, for example
`lbx vault devices remove lost --confirm --authorise-with backup`.
The selected credential must be available on every affected Profile.

## Upgrade an existing Vault

Vault structure 4 introduces the device directory. Use the ordinary
migration workflow before opening a structure 3 Vault with this release.
Make a backup first. Choose one of the following commands.

```sh
lbx doctor migrate vault --output ./upgraded-vault
lbx doctor migrate vault --replace
lbx doctor migrate all --replace
```

The first command writes a separate copy. The second replaces the Vault
after validation and retains the previous directory. The third also processes
known Lockboxes. No standalone executable or device-linking command is needed.

For each hardware slot, connect its original key and supply a Vault-wide
device name. Reuse the same name across Profiles for the same key. A new
name registers a device. Approve the original enrolment and the destination.
Selecting another registered key transfers access to it. Migration preserves
Profile keys, other slots and offline recovery. No device prompt is needed
when the Vault contains no hardware Profiles.

A blank name cancels. If a key is unavailable, the original Vault is preserved.
Use a compatible previous release to recover or replace unavailable factors
before retrying. Interrupted hardware conversion restarts from the encrypted
export. Verify each device after migration and make a fresh Vault backup.

Use `lbx vault devices rename everyday office` to change the global name.
Local labels remain usable. Where a new name identifies two enrolments in
one Profile, rename the global entry to resolve the ambiguity.

## Lost key

Run `lbx vault devices remove office` to preview all affected Profiles.
Review unlinked legacy slots separately. Their physical devices are unknown.
Use Profile-level removal for a known lost legacy label. If the only key
is gone, replace protection using the saved recovery code where available.

Each affected Profile must retain two unlock routes, including a hardware
key. Enrol a replacement first if necessary. Repeat with
`lbx vault devices remove office --confirm` and authorise each removal
with another enrolled key. All linked slot edits and directory removal
share one outer Vault commit. Verify the survivors and back up the Vault.

Earlier copies keep the old access. A lost key together with a compromised
backup may require replacing the Profile keys and updating Lockbox access.

## Platform and storage decisions

Windows WebAuthn and native USB both support PIN-verified registration,
migration, verification, enrolment and removal. Use Windows WebAuthn API 6
or newer with PRF support. The host checks a fresh signed assertion against
the exact registered credential. Each independently created Profile supplies
a random 32-byte salt for its PRF output. Separate passwords wrap independent
Profile records. A single device credential is now shared across PIN Profiles
in the same Vault, so its loss or compromise affects all those enrolments.
Keep an independently registered backup.

Linux and macOS can also enrol a separate touch-only credential on first use.
The host verifies the PIN identity and creates the touch credential on the
same open USB handle. Windows requires verified use in this implementation.
Use PIN-protected Profiles for portability. Windows cannot open existing
touch-only Profiles. Change protection on a supported USB host first.

The required structure 4 record `/vault/fido-devices-v1.json` contains
device names and public credentials. The authenticated Profile header
remains authoritative for access. The directory matches both credential ID
and verification key. Reusing a label cannot inherit an association.
Structure 3 readers must refuse structure 4. Restoring a structure 3 backup
requires running the migration again. Lockbox format 6 is unchanged.

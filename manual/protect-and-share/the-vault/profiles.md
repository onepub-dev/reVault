---
description: Use Profiles to separate Lockbox ownership and access.
---

# Profiles

A Profile is a named credential stored encrypted in your Vault. It can contain a key pair or a generated password. Initialising a Vault creates the `default` key-pair Profile, which is all many people need.

Key-pair Profiles let you share public keys while keeping private keys in your Vault. Password Profiles let the Vault manage a password that you can provision to a server without giving the server a Vault or access to platform secure storage.

Additional Profiles are useful when you want distinct keys for work, personal material, devices, clients or key-rotation policies. Choose the Profile when creating a Lockbox:

```bash
lbx personal.lbox create --for personal
```

Both key-pair and password Profiles can require a separate unlock after the Vault opens. On Linux, macOS and Windows, choose a passphrase, a physical security key or a software Profile PIN. See [Protected Profiles](protected-profiles.md) for setup and recovery.

A Profile PIN helps you catch accidental commands. For a local AI assistant that can run shell commands, [use a separate restricted OS account](protected-profiles.md#local-ai-assistants). Creating another Profile leaves the assistant's OS permissions unchanged.

## Create and inspect Profiles

```bash
lbx vault profiles personal create
lbx vault profiles list
lbx vault profiles personal keys history
lbx vault profiles personal email alice@example.com
lbx vault profiles personal keys fingerprint
```

Associate an email address before calculating a publish fingerprint or publishing through the key-sharing service.

## Rename a Profile

All Profiles share one namespace. Rename any Profile with `lbx vault profiles personal rename admin`. A protected Profile also requires its current unlock method. Run `lbx vault profiles list` to see the protection method.

```bash
lbx vault profiles personal rename work
```

Renaming preserves the Profile's password or keys, retired key generations,
email address and local access labels. Existing Lockboxes keep the same access;
no keys are rotated. The new name must be unused. Renaming an existing Profile
to its current name makes no change; a missing source is an error.

Signed exchange transcripts retain their original names. Exchange retries
recognise the renamed Profile by its keys. Commands and scripts that explicitly
name the old Profile must use the new name. Renaming `default` does not create a
replacement default Profile.

An old unqualified access label shared by a Profile and Contact is ambiguous;
rename refuses it rather than retargeting the Contact's access. Resolve the
label through explicit access revoke/grant operations before renaming.

## Back up a Profile

Omit the Profile name to back up all ordinary Profiles. Include a name after the destination path to back up only that Profile. The command refuses independently protected Profiles; back up their entire Vault and keep recovery credentials separately. For sharing, `profiles export` writes only a public key.

```bash
lbx vault profiles backup --to ./profiles.json
lbx vault profiles backup --to ./personal.profile-backup personal
```

{% hint style="danger" %}
A Profile backup contains private keys or the Profile's password in plaintext. Anyone who obtains it may be able to open Lockboxes accessible to that Profile. Store it as carefully as the data itself. Whole-Vault backups also preserve password Profiles and remain encrypted.

Profile exports are streamed into a private temporary file and replace the
destination only after writing succeeds. Restore accepts regular Profile backup
files up to 8 MiB; it rejects a changing file size or invalid UTF-8 before parsing.
Owned plaintext restore buffers are wiped on success and failure. These memory
protections do not encrypt the backup file itself.
{% endhint %}

Restore a backup with:

```bash
lbx vault profiles restore ./personal.profile-backup
```

Choose an unused name with `--map personal=recovered`. Repeat `--map` for each name clash. To free an existing name, run `lbx vault profiles rename personal previous` first.

Restore accepts older single-Profile recovery files. You can use `--name recovered` for a single Profile.

## Give a server password access

Create a password Profile on your own machine, then grant it access alongside your existing identity:

```bash
lbx vault profiles production-server create --type password
lbx shared.lbox access grant production-server
lbx shared.lbox access list
```

The Vault generates and stores a random 256-bit password, represented as 64 hexadecimal characters. Creating the Profile does not display the password or grant access. The grant command adds a password slot that protects the existing Lockbox content key; your existing identity retains access. Repeating the same grant leaves the existing entry unchanged.

Use `profile:production-server` to disambiguate a Profile from a Contact with the same name. Profile names are kept locally in the Vault; they are not written into the Lockbox's key directory.

To create a new Lockbox for a password Profile:

```bash
lbx server.lbox create --for production-server
```

### Retrieve the password

Retrieve the same password whenever you need it:

```bash
lbx vault profiles production-server password
```

The command unlocks your Vault normally and prints the password. Profile listings show its type and keep the secret hidden. To write the exact password bytes to a file:

```bash
lbx vault profiles production-server password --output ./server-credential
```

On Unix, the file has owner-only permissions. Existing files are refused unless you pass `--overwrite`.

Provision the password through your server's secret-delivery mechanism. The Vault remains your authoritative copy; the server needs the password at runtime.

### Open on the server

With the updated Lockbox and provisioned credential file on the server:

```bash
lbx shared.lbox open --password-file /run/secrets/lockbox-password
lbx shared.lbox list
lbx shared.lbox extract --to ./restored
lbx shared.lbox close
```

You can also use `open --password-stdin` or `open --password-env VARIABLE_NAME`. Explicit password opening caches access in the Session Agent without creating or unlocking a local Vault. It supports reading and extraction without platform secure storage. A password Profile does not supply an owner signing key; writing still requires the appropriate signing material.
Password opening admits at most **32 KDF attempts per password credential** by
default, shared across primary, mirrored and backup candidates. This bounds work
on an untrusted access directory without changing which archives are valid.
For an independently trusted archive that needs more attempts, explicitly use
`open --password-slot-budget ATTEMPTS`; the same option applies to stored
password Profiles. Each locally configured Profile password receives its own
allowance, so this is not a global cap across all Profiles. A zero allowance
refuses password derivation. Larger allowances deliberately permit more CPU and
memory work. Explicit budget APIs are also available in the Rust and language
bindings; their existing open methods retain the default allowance.

If the server loses its password, retrieve it again from your Vault. If the Profile is lost, restore its backup. If both are lost, another identity that can manage the Lockbox can grant a replacement password; the original password cannot be recovered from the Lockbox itself.

### Replace or revoke the credential

Create a replacement Profile, grant it access and verify the server can read with its new credential before revoking the old entry:

```bash
lbx vault profiles production-server-next create --type password
lbx shared.lbox access grant production-server-next
# Provision and verify the replacement password on the server.
lbx shared.lbox access revoke production-server
```

Revocation rewrites the Lockbox with a fresh content key. Retained password entries must have their original passwords available through locally labelled Profiles; otherwise the operation refuses to proceed. Previously retained copies remain readable with their old credentials.

Removing a Profile from your Vault does not revoke the corresponding Lockbox access. Revoke access first, then remove the Profile when it is no longer needed. Replacing a stored password through Profile restore also leaves existing Lockbox slots unchanged.

## Rotate or remove a Profile

For key-pair Profiles, `lbx vault profiles personal keys rotate` creates a new key generation while retaining the history needed to work with earlier Lockboxes. Use `lbx access refresh` on Lockboxes whose access entry needs the newer generation. Password Profiles use the replacement workflow above; key history, fingerprints, public export, publishing and key rotation apply to key-pair Profiles.

Removing a Profile can remove your ability to open its Lockboxes. Check its use and make a secure backup first:

```bash
lbx vault profiles personal remove
```

Publishing a Profile shares only its public key. Read [Sharing](sharing.md) before exchanging keys or granting access.

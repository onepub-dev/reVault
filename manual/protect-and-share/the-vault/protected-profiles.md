---
description: Keep production keys locked when Auto Open unlocks your Vault.
---

# Protected Profiles

{% hint style="info" %}
This page describes an unreleased native CLI feature. Check for `--fido2` in `lbx vault profiles create --help` before following these examples.
{% endhint %}

Use a protected Profile to keep production signing keys locked while Auto Open handles everyday work. You can use one Profile across several Lockboxes. Each CLI command needs its own approval.

## Choose an unlock method

| Method | What you supply after the Vault opens | When to choose it |
| --- | --- | --- |
| `--fido2` | Device verification and touch | Production signing, especially if you leave the key plugged in |
| `--fido2 --touch-only` | A touch on the key | Frequent local use where you want to prevent unattended access |
| `--passphrase` | A separate Profile passphrase | You do not have a compatible hardware key |

Neither hardware mode needs a Profile passphrase. The device can still require a PIN during enrolment. Touch alone confirms that someone is present. Anyone with access to your unlocked computer and the key could approve a request. Only touch the key when you have just requested an operation.

A password Profile created with `--password` stores a generated password in the Vault. A protected Profile created with `--passphrase` uses an independent secret to encrypt its own private keys.

## Check your security key

FIDO2 is a standard supported by several manufacturers. YubiKey is one family of keys. reVault requires the [hmac-secret extension](https://docs.yubico.com/yesdk/users-manual/application-fido2/hmac-secret.html) and ES256. PIN mode also requires a configured PIN and the `credProtect` extension. You do not need to configure a YubiKey OTP slot.

The CLI talks to the key directly or through the operating system. You do not need YubiKey Manager or the libfido2 command-line tools.

| Platform | What you need |
| --- | --- |
| Linux | A graphical session with GTK 3, permission to use the USB HID device and a compatible USB key |
| macOS | A logged-in desktop session and a compatible USB key |
| Windows | A desktop session and [Windows WebAuthn](https://github.com/microsoft/webauthn/blob/master/webauthn.h) API version 6 or later. Windows handles verification and requires it even if you normally use touch alone. |

On Linux and macOS the key must support CTAP PIN protocol 1. Use the default verified mode if you need Windows access. Windows refuses a touch-only Profile. Before relying on a second computer, test the key there with `verify`.

## Create a Profile and register a backup key

Start with an [initialised Vault](README.md). Give the first key a name that helps you identify it later. The default name is `primary`.

```bash
lbx vault profiles production create --fido2 --key-name everyday
```

Follow the prompts to register and test the key. Save the recovery code offline and re-enter it when prompted. Keep it separate from your Vault backup. Anyone with the unlocked Vault and this code can replace all the enrolled keys.

Register another physical key for each backup you want. Each addition requires approval with an enrolled key, followed by registration and verification of the new key. Keep at least one key in a separate location.

```bash
lbx vault profiles production keys add backup
lbx vault profiles production keys add office
lbx vault profiles production keys list
lbx vault profiles production verify --fido-key backup
lbx vault backup ./production.rvlt
```

Key names are unique within a Profile. Use up to 64 letters (A–Z or a–z), digits, hyphens or underscores. All keys share the Profile's PIN or touch-only policy. The Vault supports up to 32 unlock routes including the optional recovery code. A device can impose a smaller credential list limit.

### Choose a key

Any enrolled key can unlock the Profile. Use `--fido-key NAME` to restrict a command to one credential, for example when testing a backup or if the device cannot process the whole list. `verify` unlocks and immediately locks the Profile without opening a Lockbox. Use `verify --recover` to test the recovery code.

* On Linux and macOS, select a USB device by number during registration. When several keys are connected at unlock, touch the intended key to select it, then touch it again when prompted. For keys without [CTAP 2.1 device selection](https://fidoalliance.org/specs/fido-v2.1-ps-20210615/fido-client-to-authenticator-protocol-v2.1-ps-20210615.html#authenticatorSelection), choose by number in a terminal, or connect only the intended key for background use. Enter the PIN for that device. The CLI never tries your PIN on every connected key.
* On Windows, use the Windows security prompt to choose an external security key. The CLI checks the returned credential against the requested set.

`keys list` displays the enrolled names. On Linux and macOS it also lists USB devices separately. A connected device's advertised name cannot prove which credentials it holds. Use `verify --fido-key NAME` to confirm a physical key.

Existing registrations keep the names `primary` and `spare`. The shortcuts `add-spare` and `--spare` mean `keys add spare` and `--fido-key spare`. To start with two devices and no offline recovery code, use `lbx vault profiles signing create --fido2 --with-spare`.

### Remove a lost key

Authorise removal with a different enrolled key. Keep at least two unlock routes, including at least one hardware key. If necessary, add a replacement first.

```bash
lbx vault profiles production keys remove office --fido-key everyday
lbx vault profiles production keys list
lbx vault profiles production verify --fido-key backup
```

Removal deletes that key's unlock slot from the current Vault. It leaves the other keys, recovery code and Lockbox recipients unchanged. Make a new Vault backup. Earlier backups still accept the removed key.

## Use the Profile

Start with a file named `manifest.txt`. The first command creates a Lockbox with the production Profile as sole recipient and signing owner. The last command tests that the backup key can read the stored file.

```bash
lbx release.lbox create --profile production
lbx release.lbox add manifest.txt
lbx release.lbox access list
lbx release.lbox cat manifest.txt --fido-key backup
```

When the CLI can read the Vault and recognises a single protected recipient, it selects that Profile automatically. If several local Profiles match and one is protected, choose with `--profile NAME`. Use the same names for every protection method. In a grant, use `profile:production` or `contact:production` to resolve a name collision.

Omit `--fido-key` to use any enrolled key. reVault remembers the PIN or touch policy. It keeps the protected keys and resulting content key out of the [Session Agent](../../sessions-and-automation/session-management/revault-session-agent.md).

Each additional recipient or password slot provides another route to the content. An owner can grant access with `lbx shared.lbox access grant production`. This leaves the original owner and other recipients in place. Export the public contact with `lbx vault profiles production export production.pub`.

To move sensitive data out of an ordinary Profile's control, create a new Lockbox with the protected owner, copy the data, verify the contents and review the access list. Older copies remain readable with their original credentials.

## Change a passphrase or switch methods

You can also protect an existing key-pair Profile. For example, run `lbx vault profiles personal protect --fido2` and then `lbx vault profiles personal rename admin`. Renaming requires the current unlock method. The default Profile and any key that signs the Vault must stay available to the Vault. Use a separate owner for production.

To remove independent protection, run `lbx vault profiles admin protect --vault` and authorise with the current credential. Anyone who can open the Vault can then use this Profile. The change preserves the key pair and retained generations. Older Vault copies, exported keys and secrets already read by a process remain usable under their original conditions.

A password Profile created with `--password` has no key pair to rewrap. For that case, create a new protected identity and transfer access. If it needs to own and sign the Lockbox, follow the new-owner procedure above.

These commands create a separate passphrase-protected Profile, change its passphrase, then switch it to FIDO2. Choose a unique passphrase of at least 15 characters and keep it outside the Vault.

```bash
lbx vault profiles personal create --passphrase
lbx vault profiles personal passphrase
lbx vault profiles personal protect --fido2
```

`passphrase` changes the Profile passphrase. `protect` replaces all unlock methods, including all named keys and the recovery code. Both require the current credential and preserve the opening and signing keys. Existing recipients need no update. Removing a protected Profile requires its current credential, even when you use `--force` to skip the confirmation. To switch from hardware to a passphrase, use `protect --passphrase`.

[Key rotation](key-rotation.md) creates a new key generation for an ordinary key-pair Profile. The current preview does not support in-place rotation of protected Profiles. If private keys may have been copied, create a fresh identity and new Lockboxes. Changing the unlock method cannot invalidate copies.

## Recover after losing a key

1. On a replacement machine, [restore the full Vault](backup-and-restore.md) and unlock it with the Vault passphrase. A public contact export contains no private keys.
2. With a surviving key, run `lbx vault profiles production verify`. Add and test a replacement, then remove the lost key as described above.
3. If only the recovery code remains, run `lbx vault profiles production protect --recover --fido2`. Follow the prompts to replace all credentials and save the new recovery code offline.
4. Test each new route, compare a known file with the original and make a new Vault backup. Earlier backups still accept the old credentials.

{% hint style="danger" %}
If you lose every independent unlock method, the Vault passphrase alone cannot recover the protected keys.
{% endhint %}

## Approve a background request

An AI assistant can run a command such as `lbx release.lbox cat manifest.txt` without a terminal if it can already open the Vault. Before using the FIDO2 key, reVault asks for permission on your desktop.

1. Check the process ancestry, PIDs, Profile, operation and Lockbox path. For an existing Lockbox, check the ID too. You may see a shell or helper as the parent.
2. Deny unexpected requests. Approval covers the command, which can affect multiple items. The dialog shows selected arguments such as the file passed to `cat`. It omits secret values and parent command lines. Deny requests you cannot identify. An unanswered prompt expires after 60 seconds.
3. On Linux and macOS, enter the device PIN in the dialog for verified mode. On Windows, follow the system prompt. Approve once and touch the key when it flashes.

The next command asks again. If the desktop prompt cannot open, the CLI refuses the hardware request, even with a terminal. A headless server can use a separate automation Profile. Keep the offline recovery code away from automation.

{% hint style="warning" %}
An approved caller can save or forward any plaintext it receives. A process running under your own account can also use other software to contact the key. Use a separate OS account or an isolated environment for untrusted tools. Review other recipients and password slots too.
{% endhint %}

## Automation

Hardware enrolment also needs a terminal for the recovery code or key swap. Passphrase operations refuse piped input unless you select `--profile-stdin`. Unlock the Vault separately first. Use a dedicated pipe with one line for the current credential and two matching lines for each new passphrase, in prompt order. A job with access to the pipe can use the Profile.

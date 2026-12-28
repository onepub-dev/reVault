---
description: Keep production keys locked when Auto Open unlocks your Vault.
---

# Protected Profiles

{% hint style="info" %}
This page describes an unreleased native CLI feature. Check for `--protect` in `lbx vault profiles work create --help` before following these examples.
{% endhint %}

Use a protected Profile to keep private keys or a generated password locked while Auto Open handles everyday work. You can use one Profile across several Lockboxes. Each CLI command that needs the protected secret requires fresh approval. If you use a local AI assistant, [choose how to limit its access](#local-ai-assistants).

## Check who can still read a Lockbox

Run `lbx release.lbox access list` and review every recipient and password slot. Each is an independent way in. Also check remembered passwords, environment credentials, open sessions and older backups. The slot count cannot tell you who copied a password or already has an open reader.

Run the operation directly, for example `lbx release.lbox list --profile production`. The protected Profile cannot establish a reusable session with `open`. A different recipient may still be able to do so. A native application can use its unlocked Profile handle for up to five minutes. Closing that handle does not close readers it already opened.

Changing a Profile's protection keeps its identity. If an old key may have been copied, create a fresh owner Profile and a new Lockbox. Check the owner's fingerprint, transfer the intended content, compare bytes after reopening and test that the previous identity cannot read the new archive. Keep earlier copies secure because their original recipients can still read them.

## Choose the Profile type

A key-pair Profile (the default) has public and private keys. A password Profile stores a generated 256-bit password. Both can use the Vault alone, an extra passphrase, a desktop PIN or a security device, including the browser passkey preview. Choose the type with `--type` and the unlock method with `--protect`.

```bash
lbx vault fido2 add primary
lbx vault profiles signing create --type key-pair --protect fido2
lbx vault profiles deployment create --type password --protect passphrase
lbx vault profiles deployment verify
lbx production.lbox create --profile deployment
lbx vault profiles deployment password --output deployment.secret
```

The passphrase unlocks the generated password. Changing the passphrase leaves the generated password unchanged. The `password` command writes the generated password to the terminal unless you specify `--output`. A program that receives it can keep and reuse it. For local operations, use `--profile deployment` to avoid printing the password.

Back up the entire Vault for independently protected Profiles. The per-Profile plaintext backup command refuses these Profiles. A password Profile has no public key to export or publish.

## Choose an unlock method

| Method | What you supply after the Vault opens | When to choose it |
| --- | --- | --- |
| `--protect vault` (default) | Nothing extra | Everyday use with Vault access alone |
| `--protect pin` | A 6 to 12 digit Profile PIN in a desktop dialog | Catch accidental commands or review requests from a tool restricted to `lbx` |
| `--protect fido2` | Native security-key verification and touch | Production signing, especially if you leave the key plugged in |
| `--protect fido2 --provider browser` | Browser passkey with user verification and PRF support | Local browser-based approval; use independent recovery, not a substitute for a physical spare |
| `--protect fido2 --touch-only` | A touch on the key | Frequent local use where you want to prevent unattended access |
| `--protect passphrase` | A separate Profile passphrase | You do not have a compatible hardware key |

Neither hardware mode needs a Profile passphrase. The device can still require a PIN during enrolment. Touch alone confirms that someone is present. Anyone with access to your unlocked computer and the key could approve a request. Only touch the key when you have just requested an operation.

## Choose protection for a task

**Review a command on your laptop.** Create a Profile with `lbx vault profiles work create --protect pin`. Use it when you want a desktop prompt before a trusted tool reads a work Lockbox. A tool with full access to your account needs [separate OS permissions](#local-ai-assistants).

**Read a release file once.** If the production Profile is a FIDO2 recipient, run `lbx release.lbox cat manifest.txt --profile production` and approve that read. Skip `open`. The next command needs a new approval. If you need to work without a device, choose a separate passphrase when provisioning the Profile.

**Start a service after reboot.** Keep the FIDO2 owner on your workstation. Grant the service a separate recipient in a machine Vault. Use `--protect vault` (the default) for that recipient so the service can start without a person. The service can read the entire Lockbox independently of the owner. Put only its own secrets there. See [Handyman on Linux](../../sessions-and-automation/ci-cd.md#handyman-on-linux).

## Ask for a Profile PIN

A **Profile PIN** is a number you choose in reVault. It works on Linux, macOS and Windows without a hardware key. Choose a separate PIN for reVault and keep your computer sign-in PIN private. A **security key PIN** belongs to a physical device. You can use a compatible device with `--protect fido2` on Linux, macOS and Windows.

If you use the same Profile on multiple operating systems without a hardware key, choose `--protect passphrase`.

Keep your existing Profile PIN if you want a pause to review commands before they run. No change to your Profile or Lockboxes is needed. If a tool can run arbitrary code under your account, [give it a restricted account](#local-ai-assistants).

Run setup in a private terminal while signed in to your desktop. Each enrolment depends on a random secret stored in your local account.

| Platform | What you need |
| --- | --- |
| Linux | GTK 3 and an unlocked Secret Service keyring |
| macOS | A graphical session with access to Keychain |
| Windows | An interactive desktop with access to Credential Manager |

```bash
lbx vault profiles work create --protect pin
lbx vault profiles work verify
```

For an existing Profile, run `lbx vault profiles work protect pin` instead of creating it. Choose and confirm a new PIN for this Profile in the desktop window. Save the recovery code offline, separate from your Vault backup. Linux displays the code in a dialog. On macOS and Windows, the code appears in your private terminal. Type `yes` there after saving it. Check it with `lbx vault profiles work verify --recover`.

Check the operation, requesting processes and Lockbox before entering your PIN. Deny unexpected requests. A background command needs the same desktop approval. The CLI refuses PIN entry through standard input and cancels the request after two minutes. Once approved, the requesting program can keep any data the command returns.

The desktop keyring stores a random secret and a retry count. It never stores your PIN. reVault needs both the secret and the PIN to unlock the Profile. Five consecutive failed attempts through the normal CLI lock PIN access. A successful PIN unlock resets the count. Checking the recovery code alone leaves the PIN locked.

{% hint style="warning" %}
A program with full access to your desktop account can read or change the keyring item. If it can also open the Vault, it can try PINs offline or reset the retry count and continue guessing through the CLI. The five-attempt limit does not stop that program. Give untrusted tools a separate OS account or isolated environment. Use a hardware device or a long independent passphrase when you need stronger Profile protection.
{% endhint %}

### Recover a Profile after losing PIN access

A Vault backup does not include the keyring secret. If you forget the PIN, lose the keyring or restore on another computer, open the Vault and use the offline recovery code. Choose **one** of these commands.

```bash
# Set a new PIN on this desktop and save the new recovery code
lbx vault profiles work protect pin --recover

# Switch to a passphrase on Linux, macOS or Windows
lbx vault profiles work protect passphrase --recover
```

The change preserves the Profile’s keys or generated password and replaces the old unlock method and recovery code. Passphrase protection has no recovery code. Verify the new method with `lbx vault profiles work verify` and make a fresh Vault backup.

## Check your security key

FIDO2 is a standard supported by several manufacturers. YubiKey is one family of keys. reVault requires the [hmac-secret extension](https://docs.yubico.com/yesdk/users-manual/application-fido2/hmac-secret.html) and ES256. PIN mode also requires a configured PIN and the `credProtect` extension. You do not need to configure a YubiKey OTP slot.

The CLI talks to the key directly or through the operating system. You do not need YubiKey Manager or the libfido2 command-line tools.

| Platform | What you need |
| --- | --- |
| Linux | A graphical session with GTK 3, permission to use the USB HID device and a compatible USB key |
| macOS | A logged-in desktop session and a compatible USB key |
| Windows | A desktop session and [Windows WebAuthn](https://github.com/microsoft/webauthn/blob/master/webauthn.h) API version 6 or later. Windows handles verification and requires it even if you normally use touch alone. |

On Linux and macOS the key must support CTAP PIN protocol 1. Use the default PIN and touch mode if you need Windows access. Windows refuses a touch-only Profile. Before relying on a second computer, test the key there with `verify`.

## Choosing a FIDO2 provider

Use `--provider security-key` for an external security key. This is the default. Existing security keys from released versions need no changes. Use `browser` to approve in a browser or `platform` to request a supported OS authenticator directly. reVault never switches providers automatically.

### Windows platform passkeys (preview)

On Windows, check the provider choices in `lbx vault profiles work fido2 add --help`. Windows must report a user-verifying platform authenticator. This check alone cannot establish PRF support. Test with a disposable Profile and a separately verified security key named `everyday`.

```bash
lbx vault profiles work fido2 add local --provider platform --authorise-with everyday
lbx vault profiles work fido2 verify local
lbx vault profiles work fido2 verify everyday
```

Approve the registration and both verification requests. reVault requires matching PRF output from two fresh assertions. If Windows declines, a prompt is cancelled or the secret cannot be verified, the Profile stays unchanged. Windows might retain an unused credential. Physical qualification is pending.

Direct platform enrolment is unavailable in the standalone macOS and Linux CLI. You can separately enrol a compatible browser passkey. A platform or browser passkey does not prove that you have another physical key. Keep offline recovery for a passkey-only Profile.

## Browser passkeys (preview)

{% hint style="warning" %}
Browser passkeys are a separate, unreleased provider. Check for `--provider browser` in your CLI help. Real browser/provider and operating-system qualification remains pending. Use an external security key for production signing until you have validated your chosen provider and recovery route.
{% endhint %}

Use a browser that supports WebAuthn ES256, user verification and the **PRF** extension. Ordinary passkey sign-in support alone is insufficient. reVault opens a local page at `http://session-<random>.revault.localhost:<temporary-port>` (the passkey RP remains `revault.localhost`); it does not send your PRF or Vault contents to a web service. The browser or passkey manager you choose may synchronise credentials using its own account, or offer a phone as an optional authenticator. Neither a phone nor a cloud account is required by reVault itself. Do not approve a passkey prompt you did not initiate.

In a private terminal:

```bash
lbx vault profiles work create --protect fido2 --provider browser --label laptop
lbx vault profiles work fido2 verify laptop
lbx vault profiles work verify --recover
```

At enrolment, press Enter for the system default, choose a listed browser, or enter `manual` to open the displayed URL yourself on this computer. Enter `q` to cancel. reVault remembers the choice in your local user account for this credential, even if you rename the label. Another computer starts with its own default.

To choose again, run the first command below. To reset the preference, use the second. Verify access after a change.

```bash
lbx vault profiles work fido2 browser laptop
lbx vault profiles work fido2 browser laptop default
lbx vault profiles work fido2 verify laptop
```

Changing browsers leaves the Vault untouched. The new browser must access the same passkey and supply its PRF output. If a saved browser is unavailable, choose another browser or use manual opening. If PRF fails, repeat the browser selection command. When credentials have different browser choices, use `--authorise-with LABEL`.

reVault displays the exact local browser URL and a one-time **16-character pairing code** in the original private terminal or native desktop dialog. Type that code into the generic page within 90 seconds. This prevents another local OS account from claiming the request or seeing Profile details just by finding its loopback port. The page has no access details until you pair it. Check that the address matches the native URL, and do not send the pairing code anywhere else. If a native dialog remains open, confirm it too; cancellation there denies the request. Then read the Profile, operation, target and requesting-process details on the paired page. Select **Approve**, register the passkey, then verify it with the browser. Its own biometric/PIN/user-verification UI appears; do not enter your passkey PIN, recovery code or Vault password into the page or terminal confirmation prompt. Type the second, short public **enrolment confirmation code** displayed in the browser into the original private reVault terminal. This is different from the secret pairing code, and confirms the browser ceremony you just initiated. Save the separate recovery code when reVault prompts; a new browser-only Profile must have offline recovery. No Profile changes are saved if you cancel before final submission, refuse, or enter the wrong confirmation code. The final approval submission cannot be revoked in the browser; if the browser loses the response, check your original reVault terminal rather than assuming cancellation. The local listener times out; if you close the tab without cancelling, the request expires. The terminal confirmation expires after two minutes; Ctrl+C also cancels.

To add a browser passkey to an existing PIN-verified security key Profile:

```bash
lbx vault profiles production fido2 add laptop --provider browser --authorise-with everyday
lbx vault profiles production fido2 list
lbx vault profiles production fido2 verify laptop
lbx release.lbox cat manifest.txt --profile production --authorise-with laptop
lbx vault profiles production fido2 rename laptop travel --authorise-with everyday
lbx vault profiles production fido2 remove travel --authorise-with everyday
```

The label selects an existing provider rather than changing the underlying credential. Renaming a label does not rename the passkey in your browser/provider. Removing an enrolment removes the local Vault slot, not the provider’s stored passkey. A cancelled enrolment might have already created an unused passkey in the provider; remove it there if needed. Mixed-provider Profiles require an explicit authoriser when more than one provider is eligible; there is no automatic fallback from a rejected browser assertion to a hardware key. Browser credentials require user verification, so `--touch-only` cannot enroll one. A browser-only Profile cannot use a second potentially synced passkey instead of offline recovery. To replace lost browser access via the recovery code, run `lbx vault profiles work protect fido2 --provider browser --recover --label replacement`, then verify it and make a fresh full Vault backup.

Browser passkeys and locally approved physical keys are separate credential types. A browser passkey might move between devices or be copied by its provider; enrolment does not establish a device-bound hardware key, the separation of two physical devices, or a protected signing transaction. Old Vault backups retain the credentials they had when made. New Vault records containing a browser credential require a CLI that understands browser provider metadata; older builds refuse them rather than silently treating browser credentials as security keys. Keep your recovery code separate from the Vault backup and retain a compatible CLI.

Only approve in your own trusted browser and user session. The local browser, extensions, passkey provider, OS and other processes with sufficient local privileges are in the trust boundary. Another unprivileged local account can find the generic page or cause denial of service, but cannot obtain Profile metadata or callback authority without the pairing code. Use a private OS account/container and a trusted terminal or desktop; a hostile local process that can read your terminal or observe loopback traffic is outside this protection boundary. An approval allows a process to obtain software-held keys for that command; it does not guarantee what the process subsequently does with plaintext. For more detail, see the browser-passkey security design and qualification notes in the repository.

## Create a Profile and register a backup key

To see which FIDO security keys the system can detect, run this optional command. You can use it before you initialise a Vault.

```bash
lbx vault profiles fido2 ls
```

Start with an [initialised Vault](README.md). Register each physical key once per Vault, using a name you choose. Registration alone grants no Profile access. Connect the key you call `everyday` for this example. If you omit `--label`, reVault looks for a registered key named `primary`.

```bash
lbx vault fido2 add everyday
lbx vault profiles production create --protect fido2 --label everyday
```

Follow the prompts to register and test the key. When prompted for the FIDO2 PIN, enter the existing PIN for the physical security key. Wait for the key to flash before touching it. If you see `CTAP 0x31`, the key rejected PIN verification. Check that you selected the intended key and know its FIDO2 PIN before trying again. Repeated failures can block the PIN.

Keep the recovery code offline, separate from your Vault backup. The recovery code alone cannot open the Vault. Anyone who has the code and can open the Vault, including through a saved Vault password, can replace all the enrolled keys.

On Linux, the recovery dialog offers **Save to file** and **Copy with Profile name**. The clipboard includes the Profile name and the code on one line. At the recovery prompt, paste the entire line or just the code. Saving creates a new private plaintext file. Choose a protected location and check your copy before selecting **I’ve saved the code**. Clipboard history can retain copies. On macOS and Windows, confirm in the private terminal. Cancelling leaves the Profile unchanged.

Selecting the button confirms that you saved the code. reVault cannot check where you stored it. To check the saved copy independently, run `lbx vault profiles production verify --recover` with your Profile name.

Use `fido2` to manage the security keys and passkeys that unlock a Profile. Use `keys` to manage its cryptographic keys, including exporting the public key. Register another physical key for each backup you want. After registering the backup, approve its addition to the Profile with an enrolled key and verify the backup. Keep at least one key in a separate location.

```bash
lbx vault fido2 add backup
lbx vault fido2 add office
lbx vault profiles production fido2 add backup
lbx vault profiles production fido2 add office
lbx vault profiles production fido2 list
lbx vault profiles production fido2 verify backup
lbx vault fido2 status
lbx vault fido2 verify backup
lbx vault backup ./production.rvlt
```

A label identifies an enrolment within a Profile. It defaults to `primary` and must be unique in that Profile. Use up to 64 letters (A–Z or a–z), digits, hyphens or underscores. All keys share the Profile's PIN or touch-only policy. The Vault supports up to 32 unlock routes including the optional recovery code. A device can impose a smaller credential list limit.

### Choose a key

When adding a device, put the new label after `add`. Use `--authorise-with` to choose which enrolled device must approve the change. If you omit it, any eligible enrolled device of the same provider can approve. If multiple providers are eligible, select a label explicitly.

```bash
lbx vault profiles production fido2 add backup --authorise-with everyday
```

First use the device labelled `everyday` and enter its PIN if prompted. When reVault asks you to register `backup`, switch to the new device and use its own PIN.

Any enrolled key can unlock the Profile. Use `--authorise-with NAME` to restrict a command to one credential, for example when testing a backup or if the device cannot process the whole list. `verify` unlocks and immediately locks the Profile without opening a Lockbox. Use `fido2 verify LABEL` to test one enrolment. Use `verify --recover` to check a saved recovery code. Neither check replaces a device or changes the recovery code.

* On Linux and macOS, select a USB device by number during registration. When several keys are connected at unlock, touch the intended key to select it, then touch it again when prompted. For keys without [CTAP 2.1 device selection](https://fidoalliance.org/specs/fido-v2.1-ps-20210615/fido-client-to-authenticator-protocol-v2.1-ps-20210615.html#authenticatorSelection), choose by number in a terminal, or connect only the intended key for background use. Enter the PIN for that device. The CLI never tries your PIN on every connected key.
* On Windows, use the Windows security prompt to choose an external security key. The CLI checks the returned credential against the requested set.

Use `lbx vault profiles list` to find the Profile name. Put it before `fido2`, as in `lbx vault profiles production fido2 ls`. This shows the Profile’s enrolment labels and recovery status alongside connected devices. A key stays enrolled when you unplug it, and two keys can have the same model name. Use `lbx vault profiles production fido2 verify backup` to check which physical key holds the enrolment.

### Set up two devices without a recovery code

Give each device a different label by passing `--label` twice. Choose one of these commands depending on whether the Profile already exists.

```bash
# Create a new Profile
lbx vault profiles signing create --protect fido2 --label everyday --label backup

# Replace all unlock methods on an existing Profile
lbx vault profiles production protect fido2 --label everyday --label backup
```

Connect each device when prompted. Verify both enrolments and keep the devices in separate locations. Losing both devices leaves no offline recovery route. To keep a recovery code, enrol one device during setup and add the other later with `fido2 add backup`.

### Remove a lost key

Run `lbx vault fido2 remove office` to preview every affected Profile. Repeat with `--confirm` to remove the key across the Vault. To remove access from just one Profile, use the following commands.

Authorise removal with a different enrolled key. Keep at least two unlock routes, including at least one enrolled FIDO2 credential. Browser-only enrolments require offline recovery; two browser passkeys may be synchronised. If necessary, add a replacement first.

```bash
lbx vault profiles production fido2 remove office --authorise-with everyday
lbx vault profiles production fido2 list
lbx vault profiles production fido2 verify backup
```

Removal deletes that key's unlock slot from the current Vault. It leaves the other keys, recovery code and Lockbox recipients unchanged. Make a new Vault backup. Earlier backups still accept the removed key.

## Use the Profile

Start with a file named `manifest.txt`. The first command creates a Lockbox with the production Profile as sole recipient and signing owner. The last command tests that the backup key can read the stored file.

```bash
lbx release.lbox create --profile production
lbx release.lbox add manifest.txt
lbx release.lbox access list
lbx release.lbox cat manifest.txt --authorise-with backup
```

Use `--profile production` at creation to choose the signing owner. When the CLI can read the Vault and recognises one protected recipient, it selects that Profile automatically. If several local Profiles match and one is protected, signed writes prefer the unique recipient whose signing key matches the owner previously verified by the Vault. The Lockbox checks the signer again on write.

Use `--profile NAME` to test a particular recipient, to resolve an ambiguous read or when the Vault has no matching owner record. This can happen with a Lockbox created on another computer. Selecting another recipient does not transfer ownership. In a grant, use `profile:production` or `contact:production` to resolve a name collision.

Omit `--authorise-with` to use any eligible key when they all use the same provider. Select an enrolled label explicitly when multiple providers are eligible. reVault remembers the verification policy. It keeps the protected keys and resulting content key out of the [Session Agent](../../sessions-and-automation/session-management/revault-session-agent.md).

Each additional recipient or password slot provides another route to the content. An owner can grant access with `lbx shared.lbox access grant production`. This leaves the original owner and other recipients in place. Use `lbx vault profiles production keys export production.pub` to share only the public key. Keep private backups separate.

To move sensitive data out of an ordinary Profile's control, create a new Lockbox with the protected owner, copy the data, verify the contents and review the access list. Older copies remain readable with their original credentials.

## Change a passphrase or switch methods

You can also protect an existing key-pair Profile. For example, run `lbx vault profiles personal protect fido2` and then `lbx vault profiles personal rename admin`. Renaming requires the current unlock method. The default Profile and any key that signs the Vault must stay available to the Vault. Use a separate owner for production.

To remove independent protection, run `lbx vault profiles admin protect vault` and authorise with the current credential. Anyone who can open the Vault can then use this Profile. The change preserves the key pair and retained generations. Older Vault copies, exported keys and secrets already read by a process remain usable under their original conditions.

To protect an existing password Profile, run `lbx vault profiles deployment protect passphrase` or `lbx vault profiles deployment protect fido2`. You can also use `lbx vault profiles deployment protect pin`. This keeps the same generated password. Anyone who already has a copy can still use it. To return to Vault-only protection, run `lbx vault profiles deployment protect vault`.

These commands create a separate passphrase-protected Profile, change its passphrase, then switch it to FIDO2. Choose a unique passphrase of at least 15 characters and keep it outside the Vault.

```bash
lbx vault profiles personal create --protect passphrase
lbx vault profiles personal passphrase
lbx vault profiles personal protect fido2
```

`passphrase` changes the Profile passphrase. `protect` replaces all unlock methods, including all named keys and the recovery code. Both require the current credential and preserve the keys or generated password. Existing recipients need no update. Removing a protected Profile requires its current credential, even when you use `--force` to skip the confirmation. To switch from hardware to a passphrase, use `protect passphrase`.

[Key rotation](key-rotation.md) creates a new key generation for an ordinary key-pair Profile. The current preview does not support in-place rotation of protected Profiles. If private keys may have been copied, create a fresh identity and new Lockboxes. Changing the unlock method cannot invalidate copies.

## Recover after losing a key

1. On a replacement machine, [restore the full Vault](backup-and-restore.md) and unlock it with the Vault passphrase. A public contact export contains no private keys.
2. With a surviving key, run `lbx vault profiles production verify`. Add and test a replacement, then remove the lost key as described above.
3. If only the recovery code remains, run `lbx vault profiles production protect fido2 --recover`. Follow the prompts to replace all credentials and save the new recovery code offline.
4. Test each new route, compare a known file with the original and make a new Vault backup. Earlier backups still accept the old credentials.

{% hint style="danger" %}
If you lose every independent unlock method, the Vault passphrase alone cannot recover the protected keys.
{% endhint %}

## Local AI assistants

Choose protection based on what the assistant can do. If it can run shell commands or write and execute scripts, treat it as software with your account's permissions. Instructions to use only `lbx` do not restrict those permissions.

| What you want to prevent | Recommended approach |
| --- | --- |
| An accidental command, or silent use by a tool restricted to `lbx` | Use a Profile PIN. Check the request before entering it. The five-attempt limit applies to the normal CLI. |
| Unattended use of a production signing key | Use PIN-verified FIDO2 with `--protect fido2`. Keep the hardware key and recovery code under your control. |
| An assistant running arbitrary code with access to your personal Vault | Run it under a separate, restricted OS account. Give it only the data it needs. |

For example, if the assistant needs a build manifest, give its account a copy of the manifest. If it needs ongoing access, create a separate Lockbox containing only the files it needs and grant access to a Profile in its own Vault. A recipient of your production Lockbox could read other items in it too.

Keep your personal Vault, desktop keyring, Session Agent, backups and recovery codes out of reach of the assistant's account. Check that the account cannot switch back to yours. A separate Profile in the same unlocked Vault provides no OS isolation.

If a task needs your approval but the assistant must never receive the secret, run the sensitive step yourself in your trusted account and return only the result. For example, give the assistant a signed artefact. reVault does not currently provide a separate service that approves and performs individual operations on the assistant's behalf.

## Approve a background request

An AI assistant can run a command such as `lbx release.lbox cat manifest.txt` without a terminal if it can already open the Vault. Before using the FIDO2 key, reVault asks for permission on your desktop. If you approve this example and touch the key, the assistant can read and retain the contents of `manifest.txt`. A terminal can also be started by software, so its presence does not identify who requested access.

1. Check the process ancestry, PIDs, Profile, operation and Lockbox path. For an existing Lockbox, check the ID too. You may see a shell or helper as the parent.
2. Deny unexpected requests. Approval covers the command, which can affect multiple items. The dialog shows selected arguments such as the file passed to `cat`. It omits secret values and parent command lines. Deny requests you cannot identify. An unanswered prompt expires after two minutes. On Linux, a countdown appears for the final 30 seconds.
3. On Linux and macOS, enter the device PIN in the dialog for PIN and touch. On Windows, follow the system prompt. Approve once and touch the key when it flashes.

The next command asks again. If the desktop prompt cannot open, the CLI refuses the hardware request, even with a terminal. A headless server can use a separate automation Profile. Keep the offline recovery code away from automation.

{% hint style="warning" %}
With PIN-verified FIDO2, the key checks the PIN and requires your touch. It cannot check which process will receive the output or where a shell redirects it. Process names and IDs help you recognise a request but cannot prove you initiated it. Deny unexpected or overlapping requests. An approved caller can save or forward any plaintext it receives.
{% endhint %}

## Automation

Hardware enrolment still requires a private terminal for setup and key selection. Passphrase operations refuse piped input unless you select `--profile-stdin`. Unlock the Vault separately first. Use a dedicated pipe with one line for the current credential and two matching lines for each new passphrase, in prompt order. A job with access to the pipe can use the Profile.

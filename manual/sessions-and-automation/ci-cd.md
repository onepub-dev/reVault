# CI/CD with reVault

Keep each service's private key on the machine that runs it. Give the service its own Vault and only the Lockboxes it needs. A build job that simply copies an encrypted Lockbox into production needs no decryption key.

## Provision a production server

Use a public key file offline or the existing key sharing service. The machine and FIDO2 options require the unreleased native CLI. The example uses a Linux service account named `onepub` and a separate desktop administrator. The service and administrator have independent Vaults.

### 1. Create the service Profile on the server

Run these commands as the service account. For example, an administrator can use `sudo -u onepub -H -- lbx vault create --machine` for the first command. Use the same account, Vault directory and writable working directory for the remaining commands. Use a new Vault directory for machine protection.

```bash
lbx vault create --machine
lbx vault profiles runner create
lbx vault profiles runner keys export runner.pub
```

Transfer `runner.pub` to the administrator. Keep the `file_sha256` and `public_key_fingerprint` from the export available for an independent check, for example by calling the operator on a known number. Keep the server Vault on the server.

Machine protection applies to the entire Vault. The CLI creates a random credential and verifies hardware access before creating the Vault. It refuses setup if the provider is unavailable. There is no portable recovery password. For a password-based deployment, deliberately choose `lbx vault create` instead and supply the passphrase through your deployment platform.

| Platform | Check before deployment |
| --- | --- |
| Linux (user scope) | A TPM 2.0 and a systemd credentials service supporting user-scoped `systemd-creds` with `host+tpm2`. |
| Windows | A TPM and the Microsoft Platform Crypto Provider accessible to the service account with its user profile loaded. |
| macOS | A Secure Enclave and access to the data protection Keychain. Check signing, entitlements and availability after reboot before relying on unattended startup. |

For a Linux system service on Ubuntu 24.04, provision a dedicated Vault as root with `lbx vault create --machine --system`. The service needs its encrypted credential directive installed in the system unit. See the [key server example](../operate-a-key-sharing-service/key-sharing-service/configuration.md) for a complete setup. The system provider uses the host secret and TPM 2.0, with no automatic fallback between scopes.

For cloud deployments, check the actual instance and virtual TPM configuration. Test startup after reboot, including before interactive sign-in. Treat access to VM snapshots and the virtual TPM as sensitive. The provider binds access to the account and machine. Other programs running as that account may have the same access.

### 2. Verify the public key on the administrator's machine

Import the file and follow the fingerprint prompts. Compare `file_sha256` for the exact file and `public_key_fingerprint` for the key through a separate trusted channel. Stop if it differs. Receiving the file and its fingerprint in the same message provides no independent check.

```bash
lbx vault contacts import runner ./runner.pub
```

Alternatively, skip the file transfer and import. Run `lbx vault profiles runner email operator@example.com` and `lbx vault profiles runner keys publish` on the server. Complete email verification and give the administrator the publish code. On the desktop, run `lbx vault contacts receive <publish-code> runner`. Verify the fingerprint independently before granting access. If the server is unavailable, export the same public key and use the file route.

### 3. Protect the desktop copy and grant server access

{% hint style="info" %}
Check for `--protect` in `lbx vault profiles admin create --help`. The example uses a physical security key on the administrator’s desktop. See [Protected Profiles](../protect-and-share/the-vault/protected-profiles.md) for platform requirements.
{% endhint %}

For a new production Lockbox, create the owner's Profile on the administrator's desktop. Save the recovery code offline. Use a non-sensitive file named `probe.txt` to verify deployment.

```bash
lbx vault profiles admin create --protect device
lbx production.lbox create --profile admin
lbx production.lbox add probe.txt --profile admin
lbx production.lbox access grant contact:runner --profile admin
lbx production.lbox access list
```

Use `contact:runner` if a local Profile also has that name. Check that only the protected owner and the intended server have access. Adding a protected recipient to an older Lockbox leaves existing access routes intact. For an existing deployment, follow the [protected owner guidance](../protect-and-share/the-vault/protected-profiles.md#use-the-profile).

With a standard owner, the offline exchange works the same way. Grant access on the existing Lockbox with `lbx production.lbox access grant runner`. That route does not require FIDO.

### 4. Deploy the encrypted Lockbox

Copy only `production.lbox` through the deployment channel. Keep server login credentials, private keys and production deployment permissions away from untrusted development tools.

### 5. Remember and verify the Lockbox on the server

From the final deployment directory, run these commands under the service account.

```bash
lbx vault lockboxes remember ./production.lbox
lbx vault lockboxes list
lbx production.lbox open
lbx production.lbox cat probe.txt
```

Check the remembered path and compare the probe with the original. Remembering records the path and Lockbox ID in the local Vault. It neither grants access nor unlocks the file. Repeat the remember step if the deployed path or Lockbox ID changes.

## Run unattended

The machine Vault unlocks through its provider under the service account. Keep a separate [recovery route](../protect-and-share/the-vault/backup-and-restore.md#recover-a-machine-bound-service) for the administrator and back up the encrypted Lockboxes.

Retrieve only the values the service needs. Avoid command tracing and printing secrets in job logs. Secret variables are excluded from bulk export.

To replace a server, generate its replacement Profile on the new server, verify the new public key, grant access and test the deployment. Then revoke the retired identity and deploy the updated Lockbox. Rotate any secrets the retired machine may have disclosed.

## Handyman on Linux

Handyman's web server needs Gmail and booking credentials before anyone signs in. The administrator maintains `ihserver.lbox` on a workstation. At startup Handyman opens the Linux system machine Vault read-only, loads its `default` Profile and reads the deployed Lockbox directly. It needs neither a Session Agent nor an interactive `lbx open`.

### Reuse the existing system Vault

The Handyman deployment shares the key server's system Vault at `/etc/revault/vault`. Both services can use the same identity to read any Lockbox granted to it if they can reach the file. A read-only Vault protects against changes to the Vault. It does not restrict which Lockboxes that identity can read.

1. Back up the Handyman Lockbox and test independent administrator access. Keep its password slot if you use HTTPS recovery. Anyone with that password can also read the Lockbox.
2. On the host, export the existing public key. Leave the Vault and key server configuration in place. **Do not create or overwrite the existing Vault.**

```bash
sudo lbx vault profiles default keys export /etc/revault/handyman.pub --system
```

3. Transfer only the public export to the workstation. Check its fingerprint with the operator over an independent channel. If the verified Contact already exists, reuse its name and skip import. If it already has access, skip the grant too.

```bash
lbx vault contacts import handyman ./handyman.pub
lbx ihserver.lbox access grant contact:handyman
lbx ihserver.lbox access list
```

4. Confirm the administrator and service both have access. Store the Gmail username, app password and HMB token as secret variables named `/gmail_app_username`, `/gmail_app_password` and `/hmb_api_token`. Install the encrypted file as root with mode `0600`. The application YAML needs only the location and unlock settings for these credentials.

```yaml
lockbox_path: /opt/handyman/config/ihserver.lbox
lockbox_unlock_mode: machine
lockbox_machine_vault_dir: /etc/revault/vault
```

5. On an existing installation, run `sudo /opt/handyman/bin/ihlaunch --reload`. Look for `Credentials loaded` and check the site works without visiting `/unlock`. Repeat after a reboot before relying on unattended startup.

The root cron launcher uses `systemd-creds` to unseal the credential. If a systemd unit sets `CREDENTIALS_DIRECTORY`, the unit must supply the matching credential. If unlocking fails, Handyman stays locked and retries every ten seconds. Use HTTPS recovery while you repair access. After TPM loss, provision a replacement identity and grant it access from the workstation.

### Give a new deployment its own identity

{% hint style="info" %}
Named Vaults are a CLI preview. Check that `lbx vault create --help` accepts a name and `lbx --help` lists `--vault` before using these commands.
{% endhint %}

For a new installation on a shared host, create a dedicated system Vault. Its `default` Profile has different keys from the key server's `default` Profile.

```bash
sudo lbx vault create handyman --machine --system
sudo lbx --vault system:handyman vault profiles default keys export /etc/revault/handyman-service.pub
```

With the standard directory layout, set `lockbox_machine_vault_dir` to `/etc/revault/vaults/handyman`. Import the new public key as a distinct Contact, grant it access and repeat the restart checks. If moving an existing service, verify the new identity before revoking the shared grant and redeploying the updated Lockbox. Separate Vaults give you independent grants. Use OS permissions and service credentials to control which processes can open each Vault.

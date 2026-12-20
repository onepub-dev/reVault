---
description: "Back up a Vault and Profiles, then restore them on a replacement machine."
---

# Back up and restore

A useful recovery plan contains the encrypted Vault backup, the Vault passphrase, important Profile recovery files, and independent copies of the Lockboxes themselves. Do not keep every part only on the machine being protected.

## Back up the Vault

```bash
lbx vault backup ./vault-backup.lockbox-backup
```

The backup remains encrypted with the Vault passphrase. Store them separately. Test that the backup can be read before depending on it.

For a [protected Profile](protected-profiles.md), keep a full Vault backup and store its independent unlock or recovery credentials separately. Restoring the Vault leaves the Profile locked. The individual Profile backup commands below cover ordinary Profiles only.

A Profile PIN also depends on a secret in the local desktop keyring. The Vault backup does not contain that secret. Keep the offline recovery code so you can [set a new PIN or switch to a passphrase](protected-profiles.md#recover-a-profile-after-losing-pin-access) on a replacement computer.

Profile recovery files provide an additional route to the keys belonging to ordinary Profiles. The first command saves all ordinary Profiles, including passwords and current and retired key pairs. The second saves only the production Profile:

```bash
lbx vault profiles backup --to ./profiles.json
lbx vault profiles backup --to ./production.profile-backup production
```

{% hint style="danger" %}
Profile recovery files contain private key material. Treat them as plaintext master credentials and keep them offline or inside another appropriately protected system.
{% endhint %}

## Recover a machine-bound service

A machine Vault has no portable password. Keep `local-vault.machine` beside `local-vault.lbox` for the original service. A Vault archive alone cannot recreate the hardware key. Keep encrypted Lockbox backups, an independent administrator recipient, a backup of the administrator's Vault and a tested spare or recovery code stored separately.

If the machine is lost, [provision a new service](../../sessions-and-automation/ci-cd.md), grant the new public key access from the administrator's desktop and verify the probe. Revoke the old grant and redeploy. If the lost machine was the only recipient and you have no other unlock route, recreate or reissue the contents. Back up irreplaceable data independently before deployment.

## Restore a replacement machine

1. Install the same or a compatible reVault version.
2. Restore the complete Vault backup:

   ```bash
   lbx vault restore ./vault-backup.lockbox-backup
   ```

3. If a Vault backup is unavailable, initialise a new Vault and restore the required Profiles:

   ```bash
   lbx vault create
   lbx vault profiles rename default fresh-default
   lbx vault profiles restore ./profiles.json
   ```

4. Copy the Lockbox files to the machine.
5. Open each important Lockbox and extract a sample to a temporary location.
6. Reconfigure Auto Open only after confirming the new machine's security posture.
7. Create a new backup set and retire obsolete copies securely.

Initialising a Vault creates a new `default` Profile. Renaming it frees the name for the original Profile. To keep existing names, restore with `lbx vault profiles restore ./profiles.json --map default=original --map production=old-production`. Only map names present in the backup. Restore warns if it recognises the same credentials under another name.

## Practise recovery

A backup is an assertion until restored. Periodically test the process on an isolated account or machine, verify the extracted bytes, and record which Profile opens each critical Lockbox.

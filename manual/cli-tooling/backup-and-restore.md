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

The first command saves all ordinary Profiles, including passwords and current and retired key pairs. The second saves only the production Profile. Profile recovery files cannot back up independently protected Profiles; back up their entire Vault and keep the unlock credentials separately.

```bash
lbx vault profiles backup --to ./profiles.json
lbx vault profiles backup --to ./production.profile-backup production
```

{% hint style="danger" %}
Profile recovery files contain private key material. Treat them as plaintext master credentials and keep them offline or inside another appropriately protected system.
{% endhint %}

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

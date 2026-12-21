# The Vault

Your Vault stores Profiles, Contacts and Lockbox records. A passphrase or a machine credential unlocks the Vault. You can require a second step for individual [Protected Profiles](protected-profiles.md).

## Choose what to protect

| Scenario | Vault | Profile |
| --- | --- | --- |
| Everyday desktop work | Create a portable Vault with `lbx vault create`. Use Auto Open if you trust software running as you. | The ordinary `default` Profile opens with the Vault. |
| Production releases from the same desktop | Keep the existing Vault. | Create a separate signing Profile with `--protect device`. Each CLI command using its private key requires approval. |
| A job running as a dedicated OS user | Run `lbx vault create --machine` as that user on a supported host. | Give the job its own recipient Profile and grant it only the Lockboxes it needs. |
| A Linux system service starting before login | Use a system machine Vault with `--machine --system`. | Give the service an ordinary recipient and keep an independent owner on another machine. See [Handyman](../../sessions-and-automation/ci-cd.md#handyman-on-linux). |

Use a separate Vault when the credentials need different storage or unlock arrangements. Use separate Profiles when identities share a Vault but need different permissions or approval methods. Avoid synchronising a live Vault file between devices. Two copies can diverge and overwrite key information.

{% hint style="danger" %}
Keep the portable Vault passphrase and independent Profile recovery material safe. A machine Vault has no portable recovery passphrase. Before relying on it, test that a separate recipient can still read the Lockbox if the host fails.
{% endhint %}

## Create or verify the Vault

```bash
lbx vault create
```

Creation fails if a Vault already exists. Use `lbx setup --vault` for repeatable setup. To check that you can open your existing Vault, run

```bash
lbx vault verify
```

`lbx vault create --overwrite` replaces the existing Vault. Use it only when you intend to discard records stored solely in that Vault; reVault makes a backup before replacing it.

Accept the generated passphrase and save it in your password manager. It contains 26 random characters separated into groups for readability. If you supply a new Vault passphrase or Lockbox password, use at least 15 characters. The CLI rejects common and repetitive choices locally. Existing credentials still work for opening and migrating your data.

## Back up and restore

Create a checked, consistent backup with:

```bash
lbx vault backup ./vault-backup.rvlt
```

The backup remains encrypted with the Vault passphrase. The command adds integrity metadata and flushes the completed backup before reporting success.

Restore it with:

```bash
lbx vault restore ./vault-backup.rvlt
```

Do not rely on a backup you have never tested. Keep at least one copy away from the device that holds the working Vault.

## Change the passphrase

```bash
lbx Vault passphrase
```

Changing the passphrase does not change the keys belonging to your Profiles or Lockboxes. Update any separately recorded recovery information and review your Auto Open setting afterwards.

## Remembered Lockboxes

The Vault remembers Lockbox paths. Move a Lockbox and update its remembered location together:

```bash
lbx vault lockboxes move ./old.lbox ./archive/new.lbox
```

If you already moved it through a shell or file manager, use `lbx vault lockboxes remember ./archive/new.lbox` instead.

You can inspect or remove remembered paths with:

```bash
lbx vault lockboxes list
lbx vault lockboxes forget ./old-project.lbox
```

Forgetting a path does not delete the Lockbox.

## Lockbox aliases

See [Lockbox aliases and script helpers](lockbox-aliases.md) for the complete guide, including `lbxv`, `lbxx`, multiple environment values and completion setup.

Give a remembered Lockbox a short, case-sensitive name:

```bash
lbx vault lockboxes aliases set dev ./developer-secrets.lbox
lbx vault lockboxes aliases list
lbx a@dev variables list
lbx vault lockboxes aliases remove dev
```

Names contain up to 128 ASCII letters, digits, underscores or hyphens. Setting an existing alias replaces its mapping. Removing it leaves the Lockbox and its remembered path intact.

Aliases identify a Lockbox by its stable identity. Moving it with `vault lockboxes move` keeps the alias working. After moving it outside reVault, use `vault lockboxes remember ./new/path.lbox`. A missing target or a different Lockbox at the old path causes an error.

`a@dev` always means an alias, with no fallback to a file. Use `./a@dev` to address an actual host file with that name. Aliases are encrypted Vault records and are included in Vault backups; restoring onto another machine may require remembering the target's new path.

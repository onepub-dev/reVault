# revault_cli

reVault is a way to keep files and structured secrets in portable, encrypted
archives called **lockboxes**. A lockbox is a `.lbox` file: you can keep it with
your project, move it between machines, or share it with people you trust.

`revault_cli` is the everyday command-line application for working with those
lockboxes. It is the best place to start if you want to use reVault rather than
embed it in another program.

Before using the commands, these terms are useful:

- A **lockbox** is the encrypted archive that holds files, variables, and form
  records.
- A **vault** is your private local store for profiles, trusted contacts, and
  the keys that let you create and open lockboxes.
- An **profile** is your public/private key pair. You can use it to give
  trusted contacts access to a lockbox without sharing a password.

Installing this crate provides the `lockbox` and `lbx` commands. It is an
application package, not a Rust library: install it with `cargo install`,
rather than adding it as a dependency.

End users can install prebuilt Linux, macOS, and Windows releases without a
Rust toolchain. See the [CLI distribution guide](https://github.com/onepub-dev/reVault/blob/master/docs/cli_distribution.md)
for installers, supported targets, and package-manager plans.

The CLI creates and opens lockboxes, manages their files, variables and forms,
and manages the vault, profiles, contacts and recipient access that make
sharing possible. It also maintains a local open session so you do not need to
re-enter keys for every command.

It can also maintain named, one-way mirror projects between host directories
and exclusively managed lockbox subtrees.

```bash
cargo install revault_cli
lbx setup
```

Run setup in a private terminal and store the printed recovery material securely.
Setup offers Vault creation, shell completion and offline skill installation for Codex and Claude Code.
Use `lbx setup --status` to inspect your configuration or `lbx setup --vault` to create just the Vault if missing.
Run `lbx setup --skills` after upgrades to refresh unmodified skills.

To provision a server offline, initialise a separate Vault under its service
account. Use `lbx vault create --machine` for a
new hardware-bound service Vault. Keep an independent administrator recipient
for recovery. Create the service Profile on the server and export its public key.

```bash
lbx vault profiles runner create
lbx vault profiles runner export runner.pub
```

On the administration machine, verify the fingerprint independently, import
the public key and grant access. You can also use Profile publish and Contact
receive. For a desktop owner that needs a security key for each command, see
[protected Profiles](https://github.com/onepub-dev/reVault/blob/main/manual/protect-and-share/the-vault/protected-profiles.md).
See the [deployment guide](https://github.com/onepub-dev/reVault/blob/main/manual/sessions-and-automation/ci-cd.md).

Begin with the [reVault project overview](https://github.com/onepub-dev/reVault#readme),
then follow its CLI quick start and command guide.

## A complete first lockbox

This example creates a vault-backed lockbox for a small application. It imports
files, stores ordinary configuration and a secret as variables, and stores a
website login as a typed form record. Run `lbx setup --vault` before this
example; it creates your local vault and default profile.

```bash
# Create an encrypted lockbox for the default vault profile and record its
# purpose inside the encrypted archive.
lbx project-secrets.lbox create \
  --description 'Deployment credentials for Project Atlas'

# Add one host file at a chosen path inside the lockbox.
lbx project-secrets.lbox add ./README.md --to project/README.md

# Replace that stored file after the host copy changes.
lbx project-secrets.lbox add ./README.md --to project/README.md --overwrite

# Add every file below a directory. The final path is the destination inside
# the lockbox, not a path on the host machine.
lbx project-secrets.lbox add --recursive ./deploy --to project/deploy/

# Store a normal configuration value. Variables are encrypted metadata, not
# files, so they do not appear in ordinary file listings.
lbx project-secrets.lbox variables set APP_ENV production

# Store a secret without putting its value in shell history or the process list.
# This prompts without echoing the value.
lbx project-secrets.lbox variables set --secret API_TOKEN --interactive

# Define a reusable structured record type in this lockbox. A `secret` field is
# hidden and must be supplied interactively or via an explicit secret source.
lbx project-secrets.lbox forms define login \
  --name 'Website login' \
  --description 'Credentials for an external service' \
  --field username:text:required:Username \
  --field password:secret:required:Password \
  --field site:url:required:Website

# Add a login record. --set supplies the non-secret fields; --interactive
# securely prompts for the password field.
lbx project-secrets.lbox forms add /services/github \
  --type login \
  --name GitHub \
  --set username=octavia \
  --set site=https://github.com \
  --interactive

# Inspect the non-secret structure and values.
lbx project-secrets.lbox list /
lbx project-secrets.lbox description get
lbx project-secrets.lbox variables get APP_ENV
lbx project-secrets.lbox forms show /services/github

# Frequent commands also have familiar aliases: ls, rm, and mv.
lbx project-secrets.lbox ls /

# Close the local session when you no longer need it. The encrypted .lbox file
# remains; close only removes the temporary local open session.
lbx project-secrets.lbox close
```

Use secret variables for tokens, passwords, and private keys rather than files
or command-line values. `--interactive` is the safest convenient default;
`--stdin`, `--file`, and `--from-env` are available for automated workflows.
To see a secret form field, make that choice explicit with `--secret`, for
example `lbx project-secrets.lbox forms get --secret /services/github@password`.

Store a local Vault alias and use the small scripting helpers:

Creating a Lockbox also registers an alias derived from its filename; use
`create --alias NAME` to choose another name. On the format-4 development line,
aliases support NFC-normalized Unicode letters, numbers and attached combining
marks, plus `.`, `_` and `-`. New names must start with a letter, number or `_`
and fit within 128 UTF-8 bytes. Automatic names replace disallowed characters
with `_`; explicit names are validated. A collision preserves the existing
alias and leaves the newly created Lockbox available by its path. See the
[alias naming rules](../../manual/protect-and-share/the-vault/lockbox-aliases.md)
for details.

```bash
lbx vault lockboxes aliases set dev ./project-secrets.lbox
lbx a@dev open
TOKEN=$(lbxv a@dev API_TOKEN)
lbxx a@dev API_TOKEN -- your-command
lbxx a@dev GITHUB_TOKEN=/services/github@password -- your-command
```

`lbxv` writes the exact value without an added newline. `lbxx` puts selections
in the child environment and preserves its exit code. Both read normal or
secret values without prompting; open the Vault and Lockbox first. Without
`NAME=`, the environment name is the variable basename or form field name.
`forms get` and `forms set` now use one `/path@field` argument.
Simple names such as `dev` resolve a local Lockbox or Vault alias. If both exist
and identify different Lockboxes, use `a@dev` for the alias, or `./dev` or
`dev.lbox` for the local file. Paths and names with extensions select files.
Use `./a@dev` for a host file literally named `a@dev`; `a@dev` always
selects a Vault alias. A single `lbx setup --completion` registers completion
for `lockbox`, `lbx`, `lbxv` and `lbxx` together.

Update or remove the encrypted Lockbox description explicitly:

```bash
lbx project-secrets.lbox description set --file purpose.txt
lbx project-secrets.lbox description clear
```

`lbx doctor project-secrets.lbox` shows the description when it can open that
Lockbox. `lbx vault lockboxes list --with-description` attempts to open every
remembered Lockbox and reports `(unavailable)` for descriptions it cannot
decrypt.

## One-way directory mirrors

Create a named project, inspect its first update, then apply it:

```bash
lbx backup.lbox mirrors project create --from ./project --to /projects/project
lbx backup.lbox mirrors project status
lbx backup.lbox mirrors project update
```

Creation stores configuration but copies no files. The host is authoritative:
an update adds and replaces selected files and, by default, removes managed
files missing from the host. Set `--missing-files retain` when that project
should preserve archive-only files:

```bash
lbx backup.lbox mirrors project configure --missing-files retain
```

The archive TOC is the archive-side manifest. The encrypted project record
stores the canonical host path, lockbox destination, filesystem identity where
available, rules, and missing-file policy. Multiple projects may coexist, but
their destinations cannot overlap. Ordinary file commands cannot mutate a
managed subtree; use the corresponding `mirrors NAME add`, `extract`, `cat`,
`list`, `remove`, or `move` command.

Configure persistent source-relative rules explicitly:

```bash
lbx backup.lbox mirrors project rules add include 'src/**' README.md
lbx backup.lbox mirrors project rules add exclude target/** '*.tmp'
lbx backup.lbox mirrors project rules list
lbx backup.lbox mirrors project rules remove exclude '*.tmp'
```

The project is a normal encrypted variable under
`/.revault/mirrors/PROJECT`. Variable listings hide dot-prefixed variables
unless `variables list --all` is supplied, and exports always omit them. An
exact `variables get` can inspect one.

Deletion is guarded separately: an empty selected source needs `--allow-empty`,
and a plan deleting more than half the managed files needs
`--allow-large-delete`. These checks reduce accidental wrong-source deletion;
they cannot make a compromised source directory trustworthy.

## License

See the repository license for licensing terms.

## Import structured configuration

Preview `lbx app.lbox variables import config.yaml --prefix /app --dry-run`.
Remove `--dry-run` to commit all leaves as secret variables. JSON, YAML and
TOML share one path mapping. For example, `{"hosts":["local"]}` produces
`/app/hosts/_0`. JSON number text is preserved exactly; finite TOML floats keep
their source spelling. Quote out-of-range TOML numbers. An unencrypted
Lockbox requires explicit `--allow-unencrypted`: a secret classification
does not encrypt it. In the variable editor press **I** to import a paste,
and acknowledge the warning first if the archive is unencrypted.
The native Rust API uses `set_secret_variable` and a single `commit` for the
batch. Parsing and conflict policies belong to the CLI.

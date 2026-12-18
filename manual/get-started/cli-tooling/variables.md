# Variables

A Lockbox variable is a name/value pair. It is useful for configuration that needs to travel with a project without becoming another loose file.

```bash
lbx secrets.lbox variables set DB_HOST 127.0.0.1
lbx secrets.lbox variables set DB_PORT 5432
lbx secrets.lbox variables get DB_HOST
lbx secrets.lbox variables list
```

Variables may live under paths, which lets one Lockbox hold separate environments:

```bash
lbx secrets.lbox variables set /accounting/production/DB_PORT 5432
lbx secrets.lbox variables set /accounting/staging/DB_PORT 5433
```

## Add a variable in the same directory

Run `lbx secrets.lbox variables edit` and select `/accounting/production/DB_PORT`. Press **A** to add a variable or **S** to add a secret. The editor fills in `/accounting/production/`. Type `DB_HOST` and press **Enter**. To use another directory, edit the path or start with **/** to replace it.

A variable cannot also be a directory. If a name conflicts, correct the path in place or press **Esc** to cancel. Press **Ctrl+S** to stage the value, then **Ctrl+S** in the list to save all staged changes.

## Generate a secret

```bash
lbx secrets.lbox variables generate DATABASE_KEY --bits 256
```

This writes 32 random bytes as 64 hexadecimal characters inside the Lockbox. The command never prints the value and refuses to replace an existing variable. Generated variables are always secret, so `--secret` is optional. Choose 128, 192, 256 (default), 384 or 512 bits. Bulk export omits these variables.

See [running a key server with a machine Vault](../../operate-a-key-sharing-service/key-sharing-service/configuration.md) for an example that keeps the database key available when the server is replaced.

## Secret variables

Mark passwords, tokens and private credentials as secret:

```bash
lbx secrets.lbox variables set API_TOKEN --secret --interactive
lbx secrets.lbox variables get --secret API_TOKEN
```

Secret values cannot be supplied as a command-line value, because arguments may be exposed through process listings and shell history. Use one of these sources instead:

```bash
lbx secrets.lbox variables set API_TOKEN --secret --stdin
lbx secrets.lbox variables set API_TOKEN --secret --file ./token.txt
lbx secrets.lbox variables set API_TOKEN --secret --from-env API_TOKEN
```

Normal variables may use the same sources, or a positional value as shown in the first examples.

## Describe variables

Variables can have optional descriptions independently of whether their values
are normal or secret:

```bash
lbx secrets.lbox variables description set DB_HOST "Database hostname for this environment"
lbx secrets.lbox variables description set API_TOKEN --file ./token-help.txt
lbx secrets.lbox variables description get API_TOKEN
lbx secrets.lbox variables description clear API_TOKEN
```

Descriptions accept multiline UTF-8 text, up to one mebibyte. `set` accepts a
positional value, `--file`, `--stdin`, or `--interactive`. `get` writes the text
exactly without adding a newline. Setting an empty string differs from clearing
the description. The variable must already exist.

`variables list` shows a compact first-line preview. JSON output retains full
text; TSV escapes backslashes, tabs, carriage returns, and newlines. Descriptions
are encrypted but visible in ordinary listing output, including descriptions of
secret variables. Keep secret values in the variable itself.

Moving a variable moves its description; removing it removes the description.
Variable export excludes descriptions. Native descriptions require format 5
and the 0.6.x compatibility line. Migrate older Vaults and Lockboxes before
opening them with this version; 0.5.x clients cannot read format-5 files.

## Export normal variables

The export command intentionally exports only non-secret variables:

```bash
lbx secrets.lbox variables export --format posix
lbx secrets.lbox variables export --format json
```

Other supported formats are `powershell` and `cmd`. Review generated shell output before evaluating it, particularly when variable names or values came from someone else.

Use `variables move` and `variables remove` to reorganise or delete entries. Run `lbx secrets.lbox variables --help` for the complete command surface.

## Read values in scripts

See [Lockbox aliases and script helpers](../../protect-and-share/the-vault/lockbox-aliases.md) for alias management, installation and examples passing several values to one command.

The `lbxv` and `lbxx` helpers accept either a Lockbox file path or a Vault alias such as `a@dev`. Open the Vault and Lockbox with `lbx` first; the helpers do not prompt for credentials.

```bash
lbx vault lockboxes aliases set dev ./secrets.lbox
lbx a@dev open
TOKEN=$(lbxv a@dev ONEPUB_TOKEN)
lbxx a@dev ONEPUB_TOKEN -- dart pub get
lbxx a@dev ONEPUB_AUTH_TOKEN=ONEPUB_TOKEN -- dart pub get
lbxx a@dev /work/github@token -- your-command
lbxx a@dev GITHUB_TOKEN=/work/github@token -- your-command
```

`lbxv` writes one normal or secret value exactly, without adding a newline. It does not emit shell assignments. Bash command substitution removes trailing newlines; use `lbxx` when those bytes must be retained in an environment value. Never pass `lbxv` output to `eval`.

`lbxx` supports multiple selections before `--`. The default environment name is the variable basename or form field name. Use `NAME=selector` to override it. Names must use ASCII letters, digits and underscore and cannot start with a digit. Duplicate destinations are rejected, case-insensitively on Windows. Every selection must resolve before the child starts. The helper preserves the child's exit code (128 plus the signal number for a child terminated by a Unix signal).

Both helpers deliberately reveal secret values to their consumer. `lbxx` supplies them through the child's environment, without a temporary credentials file or secret command-line arguments. Environment values cannot contain NUL. Avoid shell tracing around secret command substitutions.

`@` is reserved in new internal entry and variable names for form selectors. Existing archives remain readable.

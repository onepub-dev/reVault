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

## Import configuration

```bash
lbx secrets.lbox variables import config.yaml --prefix /application --dry-run
lbx secrets.lbox var import config.yaml --prefix /application
lbx secrets.lbox variables import settings.conf --format toml --skip
```

The preview prints paths and conflicts. Treat path names as potentially sensitive. Every imported value is marked secret. Secret classification does not encrypt an archive: imports into an unencrypted Lockbox are refused unless you explicitly supply `--allow-unencrypted`. Dry-run warns without writing. Anyone with an unencrypted file can read the imported values. Existing names stop the import unless you choose `--skip` to retain them or `--overwrite` to replace them as secrets. Other entries remain intact. A variable cannot also be a directory. The CLI validates the whole input before committing once.

Choose JSON, YAML or TOML by extension (including `.yml`) or with `--format json|yaml|toml`. No interpolation or code execution occurs. Convert dotenv or INI explicitly first. Their quoting, expansion, duplicate and section rules differ across implementations.

For example, this JSON produces `/application/servers/_0/host` and `/application/servers/_0/ports/_0` with the prefix above.

```json
{"servers":[{"host":"localhost","ports":[443]}]}
```

Use ordinary variable components (ASCII letters, digits and underscores, starting with a letter or underscore). Names such as `_0` are reserved for zero-based array indexes. Strings preserve decoded Unicode and line breaks. JSON number text is preserved exactly, including large integers and decimal or exponent notation, without conversion to floating point. TOML integers are converted exactly to decimal within the supported signed 64-bit range; finite TOML floats retain their source spelling. Quote out-of-range TOML numbers and dates. Booleans use lowercase text. YAML retains scalar text after YAML decoding. Nulls, empty collections, duplicate keys, hidden paths, tags, anchors and aliases are rejected. Limits are 1 MiB of UTF-8, 32 levels and 1,024 variables.

In `variables edit`, press **I** in the list, then paste a single block in a terminal with bracketed paste. For an unencrypted Lockbox, explicitly acknowledge the warning before paste. Check the suggested format or choose **J**, **T** or **Y**. Use **P** to change the prefix. Review the paths and conflicts before staging. **Ctrl+S** in the list saves all staged edits. Quit and discard to cancel. Pasting into a single value still inserts literal text.

The editor masks the input. Clipboard managers, terminal recording and the originating application can retain it. reVault does not read or clear the clipboard automatically. Parsers can allocate temporary text outside protected memory.

The importer is a CLI feature. Native Rust callers can stage validated names and secret values with `Lockbox::set_secret_variable`, then call `commit` once or `abort` on error. There is no new archive format or language binding operation.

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

## Export normal variables

The export command intentionally exports only non-secret variables:

```bash
lbx secrets.lbox variables export --format posix
lbx secrets.lbox variables export --format json
```

Other supported formats are `powershell` and `cmd`. Review generated shell output before evaluating it, particularly when variable names or values came from someone else.

Use `variables move` and `variables remove` to reorganise or delete entries. Run `lbx secrets.lbox variables --help` for the complete command surface.

# Command-line completion

reVault can install dynamic completion for Bash, Zsh, Fish, PowerShell and Elvish. It supports `lockbox`, `lbx`, `lbxv` and `lbxx`.

One installation registers all four commands:

```bash
lbx setup --completion --shell bash
```

The same operation is available through any of the four command names. Re-running it refreshes all registrations. Completion suggests `a@alias`, variable names and `/form/path@field` selectors, including the source after `NAME=`. Suggestions contain names only, never stored values. The Vault and target Lockbox must already be available to the session; completion does not prompt to unlock them.

See [Lockbox aliases and script helpers](../../protect-and-share/the-vault/lockbox-aliases.md) for setup and examples combining multiple selections.

In most environments reVault detects the current shell:

```bash
lbx setup --completion
```

Specify it when detection is not possible:

```bash
lbx setup --completion --shell bash
lbx setup --completion --shell zsh
lbx setup --completion --shell fish
lbx setup --completion --shell powershell
lbx setup --completion --shell elvish
```

Restart the shell after installation. PowerShell uses a managed block in the current user's profile; uninstalling removes only that block.

Remove completion for all four commands with:

```bash
lbx setup --completion --remove
```

To manage the script yourself, generate a combined registration script for all four commands on standard output or into a file:

```bash
lbx setup --completion --generate --shell bash
lbx setup --completion --generate --shell bash --output ./lbx-completion.bash
```

`setup --completion --path FILE` also writes a combined script. Source that file from your shell configuration; use `setup --completion --remove --path FILE` to remove it. With standard installation paths, Bash, Zsh and Fish receive a separate autoload file for each command. Elvish users can add `use lbx` to their shell configuration; that module registers all four commands.

## Dynamic suggestions

As well as commands and options, completion can suggest:

* Profile and Contact names
* Device labels enrolled in the selected Profile
* Output formats and supported shell names
* reusable Form names;
* local `.lbox` files and paths remembered in the unlocked Vault, including for `lbx session default <Tab>`; and
* paths, variables and Forms inside an open Lockbox.

Press Tab after `lbx vault profiles ` to see available Profiles alongside commands. Type a Profile name first to keep it in place while choosing an action.

```bash
lbx vault profiles <Tab>
lbx vault profiles production <Tab>
lbx vault profiles production devices verify <Tab>
lbx secrets.lbox cat --profile <Tab>
```

Device completion reads saved labels, including labels for keys that are unplugged. It never asks you to touch a key. To check which keys are connected, run `lbx vault profiles devices ls`.

After opening `secrets.lbox`, try completing a stored path.

```bash
lbx secrets.lbox open
lbx secrets.lbox cat /doc<Tab>
```

Encrypted suggestions are offered only when reVault can open the relevant Vault or Lockbox. Static command and option completion remains available when it cannot.

Set a default Lockbox if you want shorter completion and commands:

```bash
lbx session default secrets.lbox
lbx cat /doc<Tab>
```

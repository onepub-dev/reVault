# revault_key_server command line switches

This is the command reference. Start with the [server introduction](README.md),
use [KEY_SERVER_CONFIG](KEY_SERVER_CONFIG.md) for production configuration, and
see [TROUBLESHOOTING](TROUBLESHOOTING.md) when a command or service check fails.

## Quick usage

Build and run with defaults:

```bash
cargo build -p revault_key_server --release
./target/release/revault_key_server run
```

Run as a system service:

```bash
./target/release/revault_key_server install
```

Useful one-off flags:

```bash
./target/release/revault_key_server run --bind 0.0.0.0:8089
./target/release/revault_key_server install --owner "$OWNER"
./target/release/revault_key_server uninstall --purge-data
./target/release/revault_key_server resync-peer --peer-url https://peer.example/v1/replicate
```

Config file bootstrap:

```bash
./target/release/revault_key_server run --config /etc/revault/key-server.lbox
```

## Command forms

- `revault_key_server`
  Equivalent to `revault_key_server run`.
- `revault_key_server run [options]`
- `revault_key_server install [--config PATH] [--profile NAME] [--owner FINGERPRINT]`
- `revault_key_server uninstall [--purge-data]`
- `revault_key_server doctor [--config PATH] [--profile NAME] [--owner FINGERPRINT]`
- `revault_key_server encrypt-state [--config PATH] [--profile NAME] [--owner FINGERPRINT] --from STOPPED_PLAINTEXT_DIRECTORY`
- `revault_key_server resync-peer --peer-url URL [options]`
- `revault_key_server bench-store --dev [options]`
- `revault_key_server bench-http --dev [options]`
- `revault_key_server bench-http-receive --dev [options]`
- `revault_key_server bench-http-flow --dev [options]`
- `revault_key_server help`
- `revault_key_server --help` / `-h`

See [protected storage](KEY_SERVER_CONFIG.md#protected-storage) before converting an existing installation.

## Global flags

- `--help`, `-h`
  Print help and exit immediately.
- `--verbose`, `-v`
  Include developer and benchmark commands in help output. This does not enable developer mode.

## Public `run` options

The service reads uppercase variables from a signed Lockbox.

- `--config PATH` defaults to `/etc/revault/key-server.lbox`
- `--profile NAME` defaults to `default`
- `--owner FINGERPRINT` checks the configuration signer
- `--bind ADDR`
- `--dev`
- `--peer-url URL` for `resync-peer`

Use `revault_key_server --help --verbose` to show developer and benchmark
commands. `--dev` is still required when running benchmarks or using
developer-only configuration overrides.

## Lockbox variables

See the [settings reference](KEY_SERVER_CONFIG.md#settings-reference) for variable names, default values and [topology paths](KEY_SERVER_CONFIG.md#member-and-route-paths).

## `install`, `uninstall`, `start`, `stop`, `doctor`

### `install`

Install from an existing signed Lockbox. See [configuration](KEY_SERVER_CONFIG.md) for provisioning with lbx, options and recovery.

### `uninstall [--purge-data]`

- `--purge-data`  
  Remove persisted data/cache/config paths on uninstall:
  - `/var/lib/revault-key-server`
  - `/var/cache/revault-key-server`

The independently managed Lockbox and Vault are retained.

### `start`, `stop`, and `doctor`

- `start` and `stop` control the system service. `doctor` prints a human-readable service, configuration, storage, topology, SMTP, and startup diagnostic report.
- When a relay and sender are configured, `doctor` connects, authenticates
  if credentials are set, and sends NOOP. A failed probe returns a nonzero
  exit status. Installation runs the same check after restarting the service.

## `resync-peer`

Stop the local key-server process before running this command against its state
directory. Exchange storage is exclusively locked for the lifetime of the
process to protect records and durable completion accounting. Restart the
service after resynchronization completes. Never remove the `.exchange-lock`
file to bypass an active lock.

- `--peer-url URL`  
  Required. Target peer `/v1/replicate` endpoint.
- Other options: pass `--config PATH` for server configuration. Direct
  config overrides require `--dev`.

## Notes

- Unrecognized options cause an error.
- Developer/test overrides cause an error unless `--dev` is present.
- The server rejects unknown variable paths and reports their names.

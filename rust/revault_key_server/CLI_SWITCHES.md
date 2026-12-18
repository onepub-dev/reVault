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

## Config file keys

Use uppercase versions of these settings as Lockbox variables. See [configuration](KEY_SERVER_CONFIG.md) for repeated fields. Lowercase keys and TOML arrays of tables apply to explicit legacy TOML files.

### Core server configuration

| Key | Type | Default | Description |
| --- | --- | --- | --- |
| `bind_addr` | string | `127.0.0.1:8089` | Bind address for the HTTP server. |
| `state_dir` | path | `/var/lib/revault-key-server` | Directory used for persisted publish store state. |
| `developer_mode` | bool | false | Enables developer mode and switches state dir to a temp directory. |
| `server_id` | integer | `0` | Routing server id. Must be 0..35 (0..9, a..z). |
| `cluster_id` | string | `"default"` | Public topology cluster id. |
| `public_url` | string | derived from `bind_addr` | External URL for this server's publish API. Clients and peers must be able to reach it. |

### Topology

| Key | Type | Default | Description |
| --- | --- | --- | --- |
| `topology_version` | integer | `1` | Public topology version. |
| `[[topology_server]]` | table array | none | Add topology entry. `status` is `active` (default), `standby`, `promoted`, or `disabled`. |
| `[[route]]` | table array | none | Add owner routing rule. `owner` and `primary` are required; `failover` defaults to an empty array. |
| `promoted_owner` | integer | none | Add promoted owner id. Can be repeated. |

### Replication

| Key | Type | Default | Description |
| --- | --- | --- | --- |
| `replication_token` | string | none | Shared replication token. |
| `replication_peer_url` | string | none | Allowed peer replication URLs. Can be repeated. |
| `origin_epoch` | integer | current epoch millis | Origin epoch for replication conflict resolution. |

### Benchmarking

| Option | Type | Default | Description |
| --- | --- | --- | --- |
| `--requests N` | integer | `50000` | Number of requests for benchmark commands. Requires `--dev`. |
| `--payload-bytes N` | integer | `512` | Payload size for benchmarking. Requires `--dev`. |
| `--concurrency N` | integer | `0` | Concurrency for benchmarking. Requires `--dev`. |
| `--preload-published-payloads N` | integer | `0` | Published payloads to preload before timing. Requires `--dev`. |

### Storage and limits

| Key | Type | Default | Description |
| --- | --- | --- | --- |
| `compact_min_bytes` | integer | `67108864` | Bytes in storage before background compaction runs. |
| `rate_limit_per_minute` | integer | `0` | Deprecated compatibility setting. Configure request limiting at the TLS proxy. |
| `rate_limit_burst` | integer | `0` | Deprecated compatibility setting. Configure request limiting at the TLS proxy. |
| `verification_ttl_seconds` | integer | `1800` | Email verification link lifetime. |
| `default_receive_ttl_seconds` | integer | `7200` | Default receive lifetime after email verification. |
| `max_receive_ttl_seconds` | integer | `7200` | Maximum requested receive lifetime after email verification. |
| `smtp_host` | string | none | SMTP server hostname. The installed template uses `smtp.gmail.com`. |
| `smtp_port` | integer | `587` | SMTP server port. Gmail STARTTLS uses `587`. |
| `smtp_username` | string | none | SMTP username. For Gmail, usually the Gmail address. |
| `smtp_password` | string | none | SMTP password or Gmail app password. |
| `smtp_from` | email | none | Sender address. Defaults to `smtp_username` when empty. |
| `smtp_tls` | string | `starttls` | `starttls`, `tls`, or `none`. |
| `smtp_timeout_seconds` | integer | `30` | SMTP transport timeout in seconds. Publication waits at most eight seconds including queue time. |
| `verification_email_subject` | string | `Verify your reVault publish` | Subject template. Supports `{email}`, `{publish_code}`, and `{verification_url}`. |
| `verification_email_template` | string | built-in text | Plain text body template. Supports `{email}`, `{publish_code}`, and `{verification_url}`. |
| `verification_email_rate_limit_per_hour` | integer | `5` | Per-email verification email rate limit per hour on the deterministic primary and backup servers. |
| `verification_email_ip_rate_limit_per_hour` | integer | `0` | Used only by direct `handle_with_peer` callers; the HTTP server delegates source-IP limiting to its TLS proxy. |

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
- `topology_server` and `route` are TOML arrays of tables in config files.
- `replication_peer_url` and `promoted_owner` can be provided multiple times.
- Top-level commands and help are provided by `clap`; configuration overrides
  are validated and applied by the server configuration parser.

Topology example:

```toml
[[topology_server]]
id = 0
url = "https://keyshare0.example.com/v1/publish"
status = "active"

[[topology_server]]
id = 1
url = "https://keyshare1.example.com/v1/publish"
status = "standby"

[[route]]
owner = 0
primary = 0
failover = [1]

[[route]]
owner = 1
primary = 1
failover = [0]
```

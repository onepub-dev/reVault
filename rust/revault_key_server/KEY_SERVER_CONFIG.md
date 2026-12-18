# Key Server Configuration

The installed service reads uppercase root variables from a signed Lockbox.
The defaults are `/etc/revault/key-server.lbox`, `/etc/revault/vault` and
Profile `default`. Supply `--config` and `--profile` to override the Lockbox
and recipient. Provide a verified `--owner` fingerprint during installation.
Production operation requires a separate commercial license.

## Scenario — run a key server with a TPM and an offline owner

An administrator manages the configuration from a workstation using a FIDO2 Profile. The Linux service opens the same Lockbox automatically after a restart. Each has its own access slot. Neither needs the other machine's private key.

Use a build of both tools that includes `variables generate` and `vault init --machine --system`. Check `lbx vault init --help` on the server before starting. The example assumes an existing workstation Vault and an Ubuntu 24.04 system service with TPM 2.0 or a vTPM. The key server terminates HTTPS directly on its own IPv6 address. Another web server can keep using ports 80 and 443 on a different address.

### Provision the server

On the server, use the absolute path to the trusted `lbx` executable. The following commands create a dedicated Vault, including the `default` Profile, and export only the public key. Use a fresh Vault directory.

```bash
sudo install -d -m 0755 /etc/revault
sudo env LOCKBOX_VAULT_DIR=/etc/revault/vault "$(command -v lbx)" vault init --machine --system
sudo env LOCKBOX_VAULT_DIR=/etc/revault/vault "$(command -v lbx)" vault profiles default keys export /etc/revault/server.pub
sudo sha256sum /etc/revault/server.pub
```

Transfer `server.pub` to the workstation through an authenticated channel. Compare its SHA-256 digest with the server console before granting access.

The explicit `--system` option uses systemd system credentials. The host secret and TPM seal the Vault unlock secret against PCR 7. The service receives that secret from systemd. Root and the running service can read decrypted data. A changed Secure Boot policy, lost host secret or replacement TPM may require recovery. Ordinary `--machine` continues to use the current account's provider.

### Prepare the Lockbox on the workstation

The following example migrates a single server that already uses native HTTPS on a dedicated IPv6 address. Replace the documentation address, hostname, ACME contact and mail sender. Keep the existing server ID, cluster ID, topology version, origin epoch and shard count. For a new deployment, test certificate issuance with `ACME_PRODUCTION=false` first.

If the owner Profile or configuration Lockbox already exists, reuse it. Generate the database key only when creating the first encrypted state.

```bash
lbx vault profiles keyserver-owner create --protect device
lbx key-server.lbox create --profile keyserver-owner
lbx key-server.lbox variables generate DATABASE_KEY --bits 256 --secret
```

Choose the signing owner once at creation. Later writes use the known owner. Each command still requires device approval. To make several changes with a single approval, run `lbx key-server.lbox variables edit` in a private terminal. Press **Ctrl+S** to stage a value, then **Ctrl+S** from the list to save the changes together. Opening a secret for editing reveals its value.

#### Network and storage

Use the address already assigned to the server. Keep the certificate cache in its existing directory. For plaintext migration, `STATE_DIR` points to a **new, absent destination**. The old TOML `state_dir` is the source passed to `encrypt-state --from`.

```bash
lbx key-server.lbox variables set BIND_ADDR '[2001:db8::2]:443'
lbx key-server.lbox variables set ACME_DOMAIN keyshare0.example.com
lbx key-server.lbox variables set ACME_EMAIL admin@example.com
lbx key-server.lbox variables set ACME_CACHE_DIR /var/lib/revault-key-server/acme
lbx key-server.lbox variables set ACME_PRODUCTION true
lbx key-server.lbox variables set ACME_HTTP_PORT 80
lbx key-server.lbox variables set STATE_DIR /var/lib/revault-key-server/encrypted
```

#### Identity and routing

```bash
lbx key-server.lbox variables set SERVER_ID 0
lbx key-server.lbox variables set CLUSTER_ID default
lbx key-server.lbox variables set PUBLIC_URL https://keyshare0.example.com/v1/publish
lbx key-server.lbox variables set TOPOLOGY_VERSION 1
lbx key-server.lbox variables set ORIGIN_EPOCH 1
lbx key-server.lbox variables set TOPOLOGY_SERVER_0 '0=https://keyshare0.example.com/v1/publish,active'
lbx key-server.lbox variables set ROUTE_0 '0=0'
```

Each TOML `[[topology_server]]` table becomes one variable. The value combines `id`, `url` and `status`. Each `[[route]]` combines `owner`, `primary` and any `failover` IDs. An empty failover list gives `0=0`. With standbys 1 and 2, use `0=0,1,2`. The suffix distinguishes entries. The IDs inside the value determine the actual route.

#### Publish and receive limits

These examples preserve explicit limits. Omitting a limit can change behaviour even if the server starts successfully.

```bash
lbx key-server.lbox variables set VERIFICATION_TTL_SECONDS 1800
lbx key-server.lbox variables set DEFAULT_RECEIVE_TTL_SECONDS 7200
lbx key-server.lbox variables set MAX_RECEIVE_TTL_SECONDS 7200
lbx key-server.lbox variables set MAX_PAYLOAD_BYTES 8192
lbx key-server.lbox variables set MAX_RECEIVES_PER_PUBLISH 8
lbx key-server.lbox variables set RATE_LIMIT_PER_MINUTE 120
lbx key-server.lbox variables set RATE_LIMIT_BURST 40
```

#### SMTP and verification email

Enter the relay username and password at the prompts. For a Gmail relay with an app password, enter that password at the second prompt. The multiline example uses actual line breaks. Pasting TOML’s literal `\n` into a Lockbox variable would put those characters in the message.

```bash
lbx key-server.lbox variables set SMTP_HOST smtp.gmail.com
lbx key-server.lbox variables set SMTP_PORT 587
lbx key-server.lbox variables set SMTP_USERNAME --secret --interactive
lbx key-server.lbox variables set SMTP_PASSWORD --secret --interactive
lbx key-server.lbox variables set SMTP_FROM support@example.com
lbx key-server.lbox variables set SMTP_TLS starttls
lbx key-server.lbox variables set SMTP_TIMEOUT_SECONDS 30
lbx key-server.lbox variables set VERIFICATION_EMAIL_SUBJECT 'Verify your reVault publish'
lbx key-server.lbox variables set VERIFICATION_EMAIL_TEMPLATE 'Verify {email} for this reVault publish:

{verification_url}

This link expires in 30 minutes.'
lbx key-server.lbox variables set VERIFICATION_EMAIL_RATE_LIMIT_PER_HOUR 5
lbx key-server.lbox variables set VERIFICATION_EMAIL_IP_RATE_LIMIT_PER_HOUR 30
```

#### Grant the machine access

```bash
lbx key-server.lbox access grant server ./server.pub
lbx key-server.lbox access list
```

Granting access to the server’s public key leaves the workstation owner as the only local Profile in this example. Record the signing fingerprint in the `owner` column through a trusted channel. The warning that another slot can open the Lockbox is expected for unattended access. Copy only the signed Lockbox to the server.

Use uppercase root variables for the scalar settings in the reference below. For example, `acme_domain` becomes `ACME_DOMAIN`. Use numbered variables for repeated settings, such as `TOPOLOGY_SERVER_1`, `ROUTE_1`, `REPLICATION_PEER_URL_1` and `PROMOTED_OWNER_1`. Each topology value is `ID=URL,STATUS` and each route is `OWNER=PRIMARY,FAILOVER,...`. Mark `SMTP_PASSWORD`, `TOPOLOGY_TOKEN`, `REPLICATION_TOKEN` and `DATABASE_KEY` secret. Keep unrelated variables in a different Lockbox.


Generate `DATABASE_KEY` once. It is independent of the Lockbox content key so revoking a machine can rotate access without breaking database recovery. Keep a backup of the signed Lockbox, the owner's Vault, the Vault unlock credentials and a tested spare FIDO2 device or Profile recovery method. Protect the backups separately. Losing all access to the key makes the encrypted state unrecoverable.


### Install or migrate on the server

Put the Lockbox in the default location and set `OWNER` to the fingerprint verified on the workstation.

```bash
sudo install -o root -m 0600 key-server.lbox /etc/revault/key-server.lbox
OWNER='replace-with-verified-owner-fingerprint'
```

**Only when migrating plaintext state**, first back up the original configuration, state and ACME cache. Preserve existing IDs, shard count, routes, relay settings and cache path. Choose a new, absent absolute `STATE_DIR` under the service's writable directory. Drain pending verification requests, then stop the service before copying data.

```bash
sudo systemctl stop revault_key_server
sudo "$(command -v revault_key_server)" encrypt-state --owner "$OWNER" --from /var/lib/revault-key-server
```

Wait for successful verification. The source remains intact. If migration fails, keep the original configuration and state together. Retire old plaintext files and snapshots securely after checking the new installation. Avoid rolling back after accepting traffic because this can restore consumed codes.

For both fresh and migrated installations, run the following.

```bash
revault_key_server install --owner "$OWNER"
sudo revault_key_server doctor
sudo journalctl -u revault_key_server -n 50 --no-pager
```

The installer uses `/etc/revault/key-server.lbox` and Profile `default` on first installation. Override either with `--config /etc/revault/other.lbox` or `--profile worker`. Export and grant the matching Profile first. The installed unit remembers the path, Profile and signing fingerprint. Supplying the fingerprint on first install checks the signer before pinning it. Without that option the installer trusts the first signed Lockbox it opens.

Check SMTP delivery, a publish and receive cycle, and unattended startup after a reboot. For later edits, change variables on the workstation and replace the server copy with owner `root:revault-publish` and mode `0640`. Run `sudo revault_key_server doctor` and restart the service. Reinstall after changing the machine credential.

### Recover on a replacement VM

1. Restore the encrypted state and matching Lockbox backup. Keep the old server offline.
2. Provision a fresh system Vault on the new VM and verify its exported public key. Save it as `replacement.pub` on the workstation.
3. Use the existing owner Profile to revoke the old machine while the owner is the sole remaining recipient. Grant the replacement access to that same Lockbox.

```bash
lbx key-server.lbox access revoke server
lbx key-server.lbox access grant replacement ./replacement.pub
lbx key-server.lbox access list
```

Copy the updated Lockbox to the replacement, install with the verified owner fingerprint and run `doctor`. Skip generation and plaintext migration. Verify that the database key matches the restored state before accepting traffic. Revocation cannot invalidate old copies. Treat suspected compromise as a separate incident requiring rotation of exposed credentials and database re-encryption.

## Protection and limits

XChaCha20-Poly1305 protects publish records, indexes, the server secret,
replication state and outbox, invitations, receipts and exchange accounting.
File names, sizes, timing, logs and the separate TLS cache remain outside
this protection. Individual record authentication cannot detect restoration
of an older valid snapshot or every deletion. A running server can read
its own data. Continue to verify fingerprints independently.

Encrypted shards rebuild their index from authenticated records at startup.
Entries beyond the per-shard share of `index_cache_entries` use encrypted
temporary bucket files. A shard that has overflowed defers compaction until
a restart with enough cache to hold its live entries. Monitor disk usage
and size the cache for the expected peak. Startup replay temporarily needs
memory for the live records' metadata before applying the cache limit.

## Example settings for conversion from legacy TOML

For installed services use the equivalent uppercase variables. Explicit `run --config FILE.toml` supports legacy plaintext operation.

```toml
bind_addr = "127.0.0.1:8089"
state_dir = "/var/lib/revault-key-server"

server_id = 0
cluster_id = "default"
public_url = "https://revaultkeyshare0.onepub.dev/v1/publish"

topology_version = 1

origin_epoch = 1

verification_ttl_seconds = 1800
default_receive_ttl_seconds = 7200
max_receive_ttl_seconds = 7200
max_payload_bytes = 8192
max_receives_per_publish = 8

rate_limit_per_minute = 0
rate_limit_burst = 0

smtp_host = "smtp.gmail.com"
smtp_port = 587
smtp_username = ""
smtp_password = ""
smtp_from = ""
smtp_tls = "starttls"
smtp_timeout_seconds = 30
verification_email_subject = "Verify your reVault publish"
verification_email_template = "Verify {email} for this reVault publish:\n\n{verification_url}\n\nThis link expires in 30 minutes."
verification_email_rate_limit_per_hour = 5
verification_email_ip_rate_limit_per_hour = 0

[[topology_server]]
id = 0
url = "https://revaultkeyshare0.onepub.dev/v1/publish"
status = "active"

[[route]]
owner = 0
primary = 0
failover = []
```

## File Format

The legacy config file uses TOML scalar `key = value` settings plus arrays of
tables for topology members and routes.

Comments are supported:

```toml
# Listen on loopback; expose it through the production TLS proxy.
bind_addr = "127.0.0.1:8089"
```

Quote string values in TOML.

```toml
cluster_id = "production"
```

Numeric and boolean values do not need quotes:

```toml
server_id = 0
developer_mode = false
```

Use TOML arrays for multiple replication peers or promoted owners.

```toml
replication_peer_url = [
  "https://keyshare1.example.com/v1/replicate",
  "https://keyshare2.example.com/v1/replicate"
]
promoted_owner = [1, 2]
```

Topology members and routes use TOML arrays of tables:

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
```

Unknown keys are rejected.

## Core Server Settings

| Key | Default | Description |
| --- | --- | --- |
| `bind_addr` | `127.0.0.1:8089` | Local address and port the HTTP server binds to. Set a specific unicast address for native HTTPS. |
| `state_dir` | `/var/lib/revault-key-server` | Directory used for persisted publish records, indexes, replication state, and server secret material. |
| `server_id` | `0` | Stable routing id for this server. Valid ids are `0..35`, written as `0..9`, `a..z`, or numeric values. |
| `cluster_id` | `default` | Public cluster identifier returned in topology documents. All cooperating servers should use the same cluster id. |
| `public_url` | derived from `bind_addr` | External URL for this server's publish API. Clients and peer servers use this URL for publish, receive, delete, and replication routing, so set it to the reachable HTTPS URL in production. |
| `developer_mode` | `false` | Developer/test mode. Do not enable in production. When enabled, the server uses a temporary state directory. |

## Native HTTPS

| Key | Default | Description |
| --- | --- | --- |
| `acme_domain` | empty | DNS hostname. Setting it enables native HTTPS. |
| `acme_email` | empty | Required contact for certificate issuance. |
| `acme_cache_dir` | `/var/lib/revault-key-server/acme` | Absolute directory for account keys and certificates. |
| `acme_production` | `false` | Use production certificates when true. |
| `acme_http_port` | `80` | HTTP-01 challenge listener on the bind IP. |

## Publish Limits

TTL settings use seconds in the config file:

- `verification_ttl_seconds` controls how long the email verification link is valid.
- `default_receive_ttl_seconds` controls the default receive window after email verification.
- `max_receive_ttl_seconds` caps a client-requested receive TTL after email verification.

| Key | Default | Description |
| --- | --- | --- |
| `verification_ttl_seconds` | `1800` | Email verification link lifetime. A pending publish cannot be received until the email is verified. |
| `default_receive_ttl_seconds` | `7200` | Default receive lifetime after email verification when the client does not request a TTL. |
| `max_receive_ttl_seconds` | `7200` | Maximum receive lifetime after email verification. Client-requested TTLs are capped to this value. |
| `max_payload_bytes` | `8192` | Maximum encoded publish payload size accepted by the server. |
| `max_receives_per_publish` | `8` | Maximum successful receives allowed for one published payload. A requested value above this is capped. |

## Rate Limits

The HTTP server applies these limits to the TCP socket peer for public endpoints.
Behind a TLS reverse proxy, all clients share the proxy's server-side bucket; also
configure per-client limits at the trusted proxy. The server does not trust
forwarded-IP headers from clients.

| Key | Default | Description |
| --- | --- | --- |
| `rate_limit_per_minute` | `0` | Token refill rate per minute for each socket peer; `0` disables this limit. |
| `rate_limit_burst` | `0` | Token capacity for each socket peer. With limiting enabled, `0` allows one request at a time. |

## Email Verification

The key server requires a publisher email address for every publish. It sends an
email verification link and keeps the publish pending until the link is used.
Receive attempts before verification fail with `EmailUnverified`, so the
receiver can tell the publisher what is blocking the receive.

| Key | Default | Description |
| --- | --- | --- |
| `smtp_host` | empty | SMTP server hostname. For Gmail use `smtp.gmail.com`. |
| `smtp_port` | `587` | SMTP port. Gmail STARTTLS uses `587`; implicit TLS commonly uses `465`. |
| `smtp_username` | empty | SMTP username. For Gmail, use the Gmail address or configured account username. |
| `smtp_password` | empty | SMTP password. For Gmail accounts with 2-step verification, use an app password. |
| `smtp_from` | empty | Sender email address. If empty, `smtp_username` is used. |
| `smtp_tls` | `starttls` | SMTP TLS mode: `starttls`, `tls`, or `none`. |
| `smtp_timeout_seconds` | `30` | SMTP send timeout used by the bounded background email worker. |
| `verification_email_subject` | `Verify your reVault publish` | Subject template. Placeholders: `{email}`, `{publish_code}`, `{verification_url}`. |
| `verification_email_template` | see default config | Plain text body template. Placeholders: `{email}`, `{publish_code}`, `{verification_url}`. Use `\n` for newlines. |
| `verification_email_rate_limit_per_hour` | `5` | Maximum verification emails per email address per hour across the cluster. Use `0` to disable this limit. |
| `verification_email_ip_rate_limit_per_hour` | `0` | Maximum verification emails per socket peer per hour. Behind a proxy, all clients share this limit. |

Example:

```toml
smtp_host = "smtp.gmail.com"
smtp_port = 587
smtp_username = "publisher@example.com"
smtp_password = "gmail-app-password"
smtp_from = "publisher@example.com"
smtp_tls = "starttls"
smtp_timeout_seconds = 30
verification_email_subject = "Verify your reVault publish"
verification_email_template = "Verify {email} for publish {publish_code}:\n\n{verification_url}\n\nThis link expires in 30 minutes."
verification_email_rate_limit_per_hour = 5
verification_email_ip_rate_limit_per_hour = 0
```

Run `sudo revault_key_server doctor` to connect to the relay, authenticate
when configured and issue SMTP NOOP without sending a message.
Publication waits for relay acceptance. The queue and send share a deadline
of eight seconds or `smtp_timeout_seconds`, whichever is shorter. This leaves
time for the client to receive a failure before its HTTP timeout. A rejected
or timed-out send invalidates the publication. A late email can therefore
contain an unusable link. Relay acceptance does not guarantee inbox delivery.

For clustered deployments, the topology deterministically assigns each
normalized publisher email address to one primary server plus one backup server.
Only those two servers may queue verification email for the address, and
topology-aware clients route the publish to the primary first. Direct publish
attempts to other servers are rejected as rate limited, which prevents an
attacker from multiplying the per-email limit by calling every public server.

Topology-aware clients fail over verification-email publishes only to that one
backup server, and only when the primary is unavailable. An explicit email
send failure stops the attempt to avoid duplicate messages. If both are unavailable,
the client reports that the verification email service is temporarily
unavailable and asks the publisher to try again shortly.

Verification email or source-IP rate-limit breaches create temporary local
blocks so repeated attempts are rejected before payload validation and before
SMTP queueing. Source-IP verification blocks are also replicated to configured
peers.

## Topology Settings

The key server exposes public routing metadata through its topology endpoint.
Clients use this to route publish, receive, and delete operations to the correct
server.

| Key | Default | Description |
| --- | --- | --- |
| `topology_version` | `1` | Public topology version. Increase when making manual topology changes. |
| `[[topology_server]]` | none | Adds a key-server member to the public topology. Its URL is the member's `/v1/publish` URL. |
| `[[route]]` | auto-generated | Adds an owner routing rule. |
| `topology_token` | none | Shared token used in the `X-Lockbox-Server-Token` or `Authorization: Bearer` header for topology heartbeat registration and unmetered peer topology/status/replication requests. Do not put this token in public topology URLs. |
| `topology_stale_after_ms` | `90000` | Ignore topology peers that have not checked in within this age. |
| `topology_heartbeat_interval_ms` | `30000` | Interval between topology heartbeat posts. |

### `topology_server`

Despite the historical setting name, this is not a topology-only server. It is
a key-server cluster member advertised by every member's `/v1/topology`
endpoint. Always configure its public `/v1/publish` URL; peers derive
`/v1/topology/register` and clients derive `/v1/topology` from the same origin.

Format:

```toml
[[topology_server]]
id = 0
url = "https://keyshare0.example.com/v1/publish"
status = "active"
```

Valid statuses:

```text
active
standby
promoted
disabled
```

If `status` is omitted, `active` is used.

Example:

```toml
[[topology_server]]
id = 0
url = "https://keyshare0.example.com/v1/publish"
status = "active"

[[topology_server]]
id = 1
url = "https://keyshare1.example.com/v1/publish"
status = "standby"
```

### `route`

Format:

```toml
[[route]]
owner = 0
primary = 0
failover = [1]
```

Example:

```toml
[[route]]
owner = 0
primary = 0
failover = [1]

[[route]]
owner = 1
primary = 1
failover = [0]
```

This means:

- published payloads owned by server id `0` are served by server `0`, with server `1` as
  failover
- published payloads owned by server id `1` are served by server `1`, with server `0` as
  failover

If no explicit routes are configured, the server builds ring routes from the
configured key-server members. Explicit routes are recommended in production
because they make authority and promotion intent reviewable.

## Replication Settings

Replication is used to copy publish state to peer servers. Replicated published payloads are
not served by a standby unless that standby is explicitly promoted for the owner
id.

| Key | Default | Description |
| --- | --- | --- |
| `replication_token` | none | Shared secret used to sign and verify peer replication messages. Required for replication and `resync-peer`. Peer replication HTTP requests should also include the `topology_token` header so they are treated as trusted inter-server traffic and bypass the public IP limiter. |
| `replication_peer_url` | none | Peer `/v1/replicate` endpoint. Use a TOML array for multiple values. |
| `origin_epoch` | current time in milliseconds | Local replication epoch used for conflict/idempotency tracking. The single-server migration example preserves an explicit epoch of `1`. |
| `promoted_owner` | none | Owner id this server is allowed to serve as a promoted standby. Use a TOML array for multiple values. |

Example two-server replication pair:

```toml
# server 0
server_id = 0
replication_token = "replace-with-a-long-random-secret"
replication_peer_url = "https://keyshare1.example.com/v1/replicate"

[[route]]
owner = 0
primary = 0
failover = [1]

[[route]]
owner = 1
primary = 1
failover = [0]
```

```toml
# server 1
server_id = 1
replication_token = "replace-with-a-long-random-secret"
replication_peer_url = "https://keyshare0.example.com/v1/replicate"

[[route]]
owner = 0
primary = 0
failover = [1]

[[route]]
owner = 1
primary = 1
failover = [0]
```

To promote server `1` to serve published payloads owned by server `0`:

```toml
server_id = 1
promoted_owner = 0
```

Only promote a standby when the original owner is no longer serving that owner
id.

## Storage Settings

| Key | Default | Description |
| --- | --- | --- |
| `shard_count` | `16` | Number of local store shards. Usually leave unchanged after deployment. |
| `index_cache_entries` | `65536` | Maximum cached index entries. |
| `compact_min_bytes` | `67108864` | Segment size threshold before background compaction is considered. |

## Reciprocal exchanges

| Key | Default | Description |
| --- | --- | --- |
| `exchange_owner_id` | `0` | Owner of exchange invitations. |
| `exchange_max_invitations` | `1000000` | Maximum invitation count, subject to the byte limit. |
| `exchange_max_bytes` | `1073741824` | Invitation storage budget in bytes. |
| `exchange_per_identity` | `100` | Invitation limit per identity. |

## Single Server Example

```toml
bind_addr = "127.0.0.1:8089"
state_dir = "/var/lib/revault-key-server"

server_id = 0
cluster_id = "production"
public_url = "https://keyshare.example.com/v1/publish"

topology_version = 1

verification_ttl_seconds = 1800
default_receive_ttl_seconds = 7200
max_receive_ttl_seconds = 7200
max_payload_bytes = 8192
max_receives_per_publish = 8

rate_limit_per_minute = 0
rate_limit_burst = 0

smtp_host = "smtp.gmail.com"
smtp_port = 587
smtp_username = "publisher@example.com"
smtp_password = "gmail-app-password"
smtp_from = "publisher@example.com"
smtp_tls = "starttls"
verification_email_subject = "Verify your reVault publish"
verification_email_template = "Verify {email} for this reVault publish:\n\n{verification_url}\n\nThis link expires in 30 minutes."
verification_email_rate_limit_per_hour = 5
verification_email_ip_rate_limit_per_hour = 0

[[topology_server]]
id = 0
url = "https://keyshare.example.com/v1/publish"
status = "active"

[[route]]
owner = 0
primary = 0
failover = []
```

## Two Server Example

Both nodes use the same `cluster_id`, member list, routes,
`topology_token`, and `replication_token`. Each node has its own `server_id`,
`public_url`, state directory, and peer replication URL. The examples use
placeholders; store long random tokens in the root-readable configuration and
never place them in public URLs.

Server 0:

```toml
bind_addr = "127.0.0.1:8089"
state_dir = "/var/lib/revault-key-server"

server_id = 0
cluster_id = "production"
public_url = "https://keyshare0.example.com/v1/publish"

topology_version = 1
topology_token = "replace-with-a-long-random-topology-secret"

replication_token = "replace-with-a-long-random-secret"
replication_peer_url = "https://keyshare1.example.com/v1/replicate"

verification_ttl_seconds = 1800
default_receive_ttl_seconds = 7200
max_receive_ttl_seconds = 7200
max_payload_bytes = 8192
max_receives_per_publish = 8

[[topology_server]]
id = 0
url = "https://keyshare0.example.com/v1/publish"
status = "active"

[[topology_server]]
id = 1
url = "https://keyshare1.example.com/v1/publish"
status = "active"

[[route]]
owner = 0
primary = 0
failover = [1]

[[route]]
owner = 1
primary = 1
failover = [0]
```

Server 1:

```toml
bind_addr = "127.0.0.1:8089"
state_dir = "/var/lib/revault-key-server"

server_id = 1
cluster_id = "production"
public_url = "https://keyshare1.example.com/v1/publish"

topology_version = 1
topology_token = "replace-with-a-long-random-topology-secret"

replication_token = "replace-with-a-long-random-secret"
replication_peer_url = "https://keyshare0.example.com/v1/replicate"

verification_ttl_seconds = 1800
default_receive_ttl_seconds = 7200
max_receive_ttl_seconds = 7200
max_payload_bytes = 8192
max_receives_per_publish = 8

[[topology_server]]
id = 0
url = "https://keyshare0.example.com/v1/publish"
status = "active"

[[topology_server]]
id = 1
url = "https://keyshare1.example.com/v1/publish"
status = "active"

[[route]]
owner = 0
primary = 0
failover = [1]

[[route]]
owner = 1
primary = 1
failover = [0]
```

## Operational Notes

- Keep `server_id` stable. A replacement machine serving the same owner id must
  use the same `server_id`.
- Set `public_url` in production. Do not rely on the bind address being
  publicly meaningful.
- Protect the config file if it contains `replication_token`.
- Do not enable `developer_mode` in production.
- Do not use DNS round-robin as the only failover mechanism. Clients use
  topology and the published payload-code routing id to find the correct owner server.
- The server stores durable state under `state_dir`; back it up according to
  your operational recovery requirements.

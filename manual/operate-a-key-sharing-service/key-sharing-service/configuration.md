---
description: Configure and operate a reVault key-sharing server.
---

# Key-server configuration

Each `revault_key_server` process provides publishing, receiving, topology and optional replication endpoints. There is no separate topology-server program.

Production operation requires a separate commercial licence.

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

The explicit `--system` option uses [systemd system credentials](https://manpages.ubuntu.com/manpages/noble/man1/systemd-creds.1.html). The host secret and TPM seal the Vault unlock secret against PCR 7. The service receives that secret from systemd. Root and the running service can read decrypted data. A changed Secure Boot policy, lost host secret or replacement TPM may require recovery. Ordinary `--machine` continues to use the current account's provider.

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

{% hint style="danger" %}
Generate `DATABASE_KEY` once. It is independent of the Lockbox content key so revoking a machine can rotate access without breaking database recovery. Keep a backup of the signed Lockbox, the owner's Vault, the Vault unlock credentials and a tested spare FIDO2 device or Profile recovery method. Protect the backups separately. Losing all access to the key makes the encrypted state unrecoverable.
{% endhint %}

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

XChaCha20-Poly1305 protects the stored publish and exchange data. File sizes, timestamps, logs and the separate TLS cache remain visible. Authentication cannot detect every deletion or rollback to an older valid backup. Keep the service's backup and restore process under separate access controls.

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

## Settings reference

Defaults below come from the running server’s configuration code. The example above explicitly sets request and email limits that would otherwise be disabled. Use uppercase root variables in a signed configuration Lockbox. Omit optional settings to use the defaults.

| TOML setting | Lockbox variable | Default | Purpose |
| --- | --- | --- | --- |
| Lockbox only | `DATABASE_KEY` | Required | Secret containing exactly 64 hexadecimal digits. Generate once and retain it with your recovery backups. |

### Server and storage

| TOML setting | Lockbox variable | Default | Purpose |
| --- | --- | --- | --- |
| `bind_addr` | `BIND_ADDR` | 127.0.0.1:8089 | Listener address and port. Enclose IPv6 addresses in brackets. |
| `state_dir` | `STATE_DIR` | /var/lib/revault-key-server | Persistent data directory. Use a separate destination for plaintext migration. |
| `server_id` | `SERVER_ID` | 0 | Stable member ID from 0 to 35. Lowercase a to z also represent 10 to 35. |
| `cluster_id` | `CLUSTER_ID` | default | Cluster identifier shared by cooperating servers. |
| `public_url` | `PUBLIC_URL` | Derived | Public HTTPS URL ending in /v1/publish. Set it explicitly for public use. |
| `developer_mode` | `DEVELOPER_MODE` | false | Exposes development verification links and can bypass mail delivery. Keep disabled in production. |
| `shard_count` | `SHARD_COUNT` | 16 | Storage shards. Preserve the existing count during migration. |
| `index_cache_entries` | `INDEX_CACHE_ENTRIES` | 65536 | Total index entry budget divided among shards. Overflow uses temporary bucket files. |
| `compact_min_bytes` | `COMPACT_MIN_BYTES` | 67108864 | Minimum segment size in bytes for compaction consideration. |

### Native TLS

| TOML setting | Lockbox variable | Default | Purpose |
| --- | --- | --- | --- |
| `acme_domain` | `ACME_DOMAIN` | Empty | DNS hostname without scheme or port. Setting it enables native HTTPS. |
| `acme_email` | `ACME_EMAIL` | Empty | ACME contact address, required for native HTTPS. |
| `acme_cache_dir` | `ACME_CACHE_DIR` | /var/lib/revault-key-server/acme | Absolute path to persistent ACME account and certificate files. |
| `acme_production` | `ACME_PRODUCTION` | false | Use true for production certificates and false for staging. |
| `acme_http_port` | `ACME_HTTP_PORT` | 80 | HTTP-01 listener on the bind IP. Must differ from the HTTPS port. |

### Publishing and rate limits

| TOML setting | Lockbox variable | Default | Purpose |
| --- | --- | --- | --- |
| `verification_ttl_seconds` | `VERIFICATION_TTL_SECONDS` | 1800 | Lifetime of a verification link in seconds. |
| `default_receive_ttl_seconds` | `DEFAULT_RECEIVE_TTL_SECONDS` | 7200 | Default time to retrieve a verified publish, in seconds. |
| `max_receive_ttl_seconds` | `MAX_RECEIVE_TTL_SECONDS` | 7200 | Longest permitted receive window in seconds. |
| `max_payload_bytes` | `MAX_PAYLOAD_BYTES` | 8192 | Maximum encoded public Profile payload in bytes. |
| `max_receives_per_publish` | `MAX_RECEIVES_PER_PUBLISH` | 8 | Successful retrievals allowed per publish. |
| `rate_limit_per_minute` | `RATE_LIMIT_PER_MINUTE` | 0 | Requests replenished per minute per socket peer. Zero disables this limiter. |
| `rate_limit_burst` | `RATE_LIMIT_BURST` | 0 | Request bucket capacity. With limiting enabled, zero gives a capacity of one. |

### Email delivery

| TOML setting | Lockbox variable | Default | Purpose |
| --- | --- | --- | --- |
| `smtp_host` | `SMTP_HOST` | Empty | Relay hostname. Verification needs a configured relay. |
| `smtp_port` | `SMTP_PORT` | 587 | Relay port. Common values are 587 for STARTTLS and 465 for implicit TLS. |
| `smtp_username` | `SMTP_USERNAME` | Empty | Relay login. Supply both login and password for authenticated SMTP. |
| `smtp_password` | `SMTP_PASSWORD` | Empty | Relay password or app password. Store as a secret. |
| `smtp_from` | `SMTP_FROM` | SMTP username | Sender address. If omitted, the username must be an email address. |
| `smtp_tls` | `SMTP_TLS` | starttls | Use starttls or tls (also accepted as ssl). The none mode disables TLS. |
| `smtp_timeout_seconds` | `SMTP_TIMEOUT_SECONDS` | 30 | Positive relay timeout in seconds. Publication waits at most eight seconds for acknowledgement. |
| `verification_email_subject` | `VERIFICATION_EMAIL_SUBJECT` | Verify your reVault publish | Subject template. |
| `verification_email_template` | `VERIFICATION_EMAIL_TEMPLATE` | Built-in message | Message body. The default text appears in the example above. Keep the expiry wording consistent with the verification lifetime. |
| `verification_email_rate_limit_per_hour` | `VERIFICATION_EMAIL_RATE_LIMIT_PER_HOUR` | 5 | Hourly verification email limit per address. Zero disables it. |
| `verification_email_ip_rate_limit_per_hour` | `VERIFICATION_EMAIL_IP_RATE_LIMIT_PER_HOUR` | 0 | Hourly verification email limit per socket peer. Zero disables it. |

### Topology and replication settings

| TOML setting | Lockbox variable | Default | Purpose |
| --- | --- | --- | --- |
| `topology_version` | `TOPOLOGY_VERSION` | 1 | Version advertised to clients. Increase when changing the topology manually. |
| `topology_server` | `TOPOLOGY_SERVER_0` | No explicit entries | One member per table. Use ID=URL,STATUS. Status defaults to active and can also be standby, promoted or disabled. |
| `route` | `ROUTE_0` | Automatic | One route per table. Use OWNER=PRIMARY followed by optional comma-separated failover IDs. |
| `topology_token` | `TOPOLOGY_TOKEN` | Empty | Shared secret for trusted topology and heartbeat requests. |
| `topology_stale_after_ms` | `TOPOLOGY_STALE_AFTER_MS` | 90000 | Age in milliseconds after which a peer is considered stale. |
| `topology_heartbeat_interval_ms` | `TOPOLOGY_HEARTBEAT_INTERVAL_MS` | 30000 | Heartbeat interval in milliseconds. Zero disables heartbeats. Positive values have a minimum of 1000. |
| `replication_token` | `REPLICATION_TOKEN` | Empty | Shared secret for replication and peer resynchronisation. |
| `replication_peer_url` | `REPLICATION_PEER_URL_0` | None | Peer HTTPS endpoint ending in /v1/replicate. Use a TOML array for multiple peers. |
| `origin_epoch` | `ORIGIN_EPOCH` | Startup time in milliseconds | Epoch for replication ordering. Preserve an explicitly configured epoch. |
| `promoted_owner` | `PROMOTED_OWNER_0` | None | Owner ID this standby may serve after promotion. Use a TOML array for several IDs. |

### Reciprocal exchange limits

| TOML setting | Lockbox variable | Default | Purpose |
| --- | --- | --- | --- |
| `exchange_owner_id` | `EXCHANGE_OWNER_ID` | 0 | Owner of reciprocal invitations. This is separate from the member ID. |
| `exchange_max_invitations` | `EXCHANGE_MAX_INVITATIONS` | 1000000 | Maximum invitation count, also constrained by the byte budget. |
| `exchange_max_bytes` | `EXCHANGE_MAX_BYTES` | 1073741824 | Invitation storage budget in bytes. |
| `exchange_per_identity` | `EXCHANGE_PER_IDENTITY` | 100 | Invitation limit per identity. |

### Repeated settings and table fields

For one entry, the loader also accepts `TOPOLOGY_SERVER`, `ROUTE`, `REPLICATION_PEER_URL` and `PROMOTED_OWNER` without a suffix. For multiple entries, give each variable a distinct numeric suffix such as `_0`, `_1` or `_2`. The server ID comes from the value.

| TOML field | Required or default | Where it goes in the Lockbox value |
| --- | --- | --- |
| `topology_server.id` | Required | Member ID before the equals sign in `TOPOLOGY_SERVER_0`. |
| `topology_server.url` | Required | Public publish URL after the equals sign. |
| `topology_server.status` | `active` | Optional status after the comma. |
| `route.owner` | Required | Owner ID before the equals sign in `ROUTE_0`. |
| `route.primary` | Required | First server ID after the equals sign. |
| `route.failover` | Empty array | Remaining server IDs in order, separated by commas. |

```toml
[[topology_server]]
id = 0
url = "https://keyshare0.example.com/v1/publish"
status = "active"

[[route]]
owner = 0
primary = 0
failover = []
```

The equivalent Lockbox variables are `TOPOLOGY_SERVER_0` with value `0=https://keyshare0.example.com/v1/publish,active` and `ROUTE_0` with value `0=0`.

The server rejects the retired names `default_ttl_seconds` and `max_ttl_seconds`. Use `default_receive_ttl_seconds` and `max_receive_ttl_seconds` instead.

### Legacy TOML example

The examples below show the legacy TOML spelling for operators converting an existing configuration. For an installed service, set the equivalent uppercase variables as shown above. Explicit `run --config FILE.toml` remains available for legacy foreground use without database encryption.

```toml
bind_addr = "127.0.0.1:8089"
state_dir = "/var/lib/revault-key-server"

server_id = 0
cluster_id = "default"
public_url = "https://keyshare0.example.com/v1/publish"
topology_version = 1
origin_epoch = 1

verification_ttl_seconds = 1800
default_receive_ttl_seconds = 7200
max_receive_ttl_seconds = 7200
max_payload_bytes = 8192
max_receives_per_publish = 8

rate_limit_per_minute = 120
rate_limit_burst = 40

smtp_host = "smtp.example.com"
smtp_port = 587
smtp_username = "publisher@example.com"
smtp_password = "replace-me"
smtp_from = "publisher@example.com"
smtp_tls = "starttls"
smtp_timeout_seconds = 30

verification_email_subject = "Verify your reVault publish"
verification_email_template = "Verify {email} for this reVault publish:\n\n{verification_url}\n\nThis link expires in 30 minutes."
verification_email_rate_limit_per_hour = 5
verification_email_ip_rate_limit_per_hour = 30

[[topology_server]]
id = 0
url = "https://keyshare0.example.com/v1/publish"
status = "active"

[[route]]
owner = 0
primary = 0
failover = []
```

The public member URL is always the `/v1/publish` endpoint. Peers and clients derive `/v1/topology`, `/v1/topology/register` and the other endpoints from the same origin.

## Native HTTPS and Let's Encrypt

Set these top-level keys before any `[[topology_server]]` or `[[route]]` tables:

```toml
bind_addr = "[2001:db8::2]:443"
acme_domain = "keyshare0.example.com"
acme_email = "operator@example.com"
acme_cache_dir = "/var/lib/revault-key-server/acme"
acme_production = false
acme_http_port = 80
```

Replace the documentation address with the server's allocated, persistent IPv6 address.
A nonempty `acme_domain` enables native HTTPS on `bind_addr`. With an empty
domain, bind plain HTTP to loopback only.

The reVault clients and native HTTPS listener require TLS 1.3 with
`X25519MLKEM768` hybrid key exchange and AES-256-GCM or ChaCha20-Poly1305.
Configure any TLS reverse proxy to support these settings before updating
clients. Use the final HTTPS URL directly. Clients reject redirects and
classical-only key exchange. Public certificate authentication still uses
conventional signatures. ACME and SMTP have separate transport settings.
The HTTPS bind must specify a single IP address, not a wildcard.

The server obtains and renews certificates with HTTP-01 validation. Port 80 on the
same IP serves only `/.well-known/acme-challenge/{token}`; key APIs remain HTTPS-only.
Permit inbound TCP ports 80 and 443 and outbound HTTPS to the ACME CA. Point DNS at
this address. If Cloudflare proxies the hostname, allow the HTTP validation path
through and ensure its edge certificate covers the full hostname. Use Full (strict)
with a production origin certificate.

Start with `acme_production = false` to validate issuance against Let's Encrypt
staging, then set it to `true` and restart for a publicly trusted certificate.
Staging certificates are not browser-trusted. The server keeps separate staging
and production subdirectories under `acme_cache_dir`, with mode 0700 on Unix.
Preserve that directory across upgrades: it contains private account and certificate
keys. Renewal retries occur in the running process, and renewed certificates are
used for new TLS connections without restarting.

The Linux systemd unit grants only `CAP_NET_BIND_SERVICE` for ports 80/443 and uses
a private umask. Existing installations need the updated unit (rerun `install`,
which preserves configuration), followed by a service restart. Keep a custom
cache directory inside a service-writable path, or explicitly adjust the unit's
`ReadWritePaths`.

## Verification mail checks

The subject and body support `{email}`, `{publish_code}` and `{verification_url}`. Clients connecting through the same proxy can share a socket peer’s limits.

Run `sudo revault_key_server doctor` to check the SMTP connection and any
configured login without sending email. A failed connection or login makes
the check fail. A missing host or sender skips the check and leaves email
verification unavailable.

Publication waits up to eight seconds, or the configured timeout if shorter,
for the relay to accept the verification email. Acceptance does not guarantee
inbox delivery. If the relay rejects the message, check the service journal,
correct the configuration and restart the service before publishing again.

## Topology and replication

Read [Topology and failover](topology-server.md) before configuring more than one member.

Replication uses `replication_token` and one or more `replication_peer_url` values pointing to `/v1/replicate`. `promoted_owner` authorises a standby to serve a failed owner's publishes. Use an array for multiple owners. Promotion is an explicit operator action.

```toml
topology_token = "replace-with-a-long-random-topology-secret"
replication_token = "replace-with-a-different-long-random-secret"
replication_peer_url = "https://keyshare1.example.com/v1/replicate"
promoted_owner = 0
```

Use `revault_key_server resync-peer --peer-url https://keyshare1.example.com/v1/replicate` after a peer has missed replication state.

## Storage settings

### Reciprocal exchanges

`POST /v2/exchange` exchanges both encryption and signing public keys within an
unguessable invitation. It provides no email search or public directory.

```toml
exchange_owner_id = 0
exchange_max_invitations = 1000000
exchange_max_bytes = 1073741824
exchange_per_identity = 100
```

Use the same `exchange_owner_id` throughout the deployment. Only that server,
or an explicitly promoted replacement, accepts public exchange requests. Read
the [fencing procedure](topology-server.md#replication-and-promotion) before
promotion; `revault_key_server fencing-help` prints the operational steps.

With configured replication peers, a successful exchange response requires
durable acceptance by every peer. A peer outage produces a retryable response;
the local operation may already have committed. Retrying is safe. Exchange
snapshots and receipts are included in `resync-peer`.

Admission reserves 128 KiB per invitation. The default 1 GiB budget therefore
admits at most 8192 invitations despite the larger count ceiling. Active
invitations are never evicted to admit new ones. Once both participants
acknowledge, public bundles are replaced by hashed retry receipts until signed
expiry, at most seven days. Cancelled invitations also retain retry receipts.

The endpoint applies the per-peer HTTP request limiter before signature checks.
Use HTTPS and appropriate reverse-proxy connection and concurrency limits.
Identity quotas cannot stop an attacker creating new identities. Do not log
request bodies or management capabilities; backups need their own retention
policy. The relay cannot mark a local contact verified.

### Encrypted indexes

The server rebuilds encrypted indexes at startup. A shard that spills entries to disk defers compaction until a restart with enough cache for its live entries. Allow additional memory during startup replay.

## Operate and diagnose

```bash
sudo revault_key_server doctor
sudo revault_key_server stop
sudo revault_key_server start
sudo journalctl -u revault_key_server -n 50 --no-pager
```

Run the exact installed version's `--help` before using developer or recovery options. Unknown configuration keys are rejected, and `doctor` reports invalid configuration, incomplete SMTP settings, legacy paths and service-account permission problems.

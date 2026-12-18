---
description: Configure and operate a reVault key-sharing server.
---

# Key-server configuration

Each `revault_key_server` process provides publishing, receiving, topology and optional replication endpoints. There is no separate topology-server program.

Production operation requires a separate commercial licence.

## Scenario — run a key server with a TPM and an offline owner

An administrator manages the configuration from a workstation using a FIDO2 Profile. The Linux service opens the same Lockbox automatically after a restart. Each has its own access slot. Neither needs the other machine's private key.

Use a build of both tools that includes `variables generate` and `vault init --machine --system`. Check `lbx vault init --help` on the server before starting. The example assumes an existing workstation Vault and an Ubuntu 24.04 system service with TPM 2.0 or a vTPM. The example binds to loopback behind an HTTPS reverse proxy. Adapt the hostname, mail settings and public URL before use.

### Provision the server

On the server, use the absolute path to the trusted `lbx` executable. The following commands create a dedicated Vault, including the `default` Profile, and export only the public key. Use a fresh Vault directory.

```bash
sudo install -d -m 0755 /etc/revault
sudo env LOCKBOX_VAULT_DIR=/etc/revault/vault "$(command -v lbx)" vault init --machine --system
sudo env LOCKBOX_VAULT_DIR=/etc/revault/vault "$(command -v lbx)" vault profiles default export /etc/revault/server.pub
sudo sha256sum /etc/revault/server.pub
```

Transfer `server.pub` to the workstation through an authenticated channel. Compare its SHA-256 digest with the server console before granting access.

The explicit `--system` option uses [systemd system credentials](https://manpages.ubuntu.com/manpages/noble/man1/systemd-creds.1.html). The host secret and TPM seal the Vault unlock secret against PCR 7. The service receives that secret from systemd. Root and the running service can read decrypted data. A changed Secure Boot policy, lost host secret or replacement TPM may require recovery. Ordinary `--machine` continues to use the current account's provider.

### Prepare the Lockbox on the workstation

```bash
lbx vault profiles keyserver-owner create --fido2
lbx key-server.lbox create --profile keyserver-owner
lbx key-server.lbox variables generate DATABASE_KEY --bits 256 --secret --profile keyserver-owner
lbx key-server.lbox variables set BIND_ADDR 127.0.0.1:8089 --profile keyserver-owner
lbx key-server.lbox variables set STATE_DIR /var/lib/revault-key-server/encrypted --profile keyserver-owner
lbx key-server.lbox variables set SERVER_ID 0 --profile keyserver-owner
lbx key-server.lbox variables set CLUSTER_ID production --profile keyserver-owner
lbx key-server.lbox variables set PUBLIC_URL https://keyshare0.example.com/v1/publish --profile keyserver-owner
lbx key-server.lbox variables set TOPOLOGY_SERVER_0 '0=https://keyshare0.example.com/v1/publish,active' --profile keyserver-owner
lbx key-server.lbox variables set ROUTE_0 '0=0' --profile keyserver-owner
lbx key-server.lbox variables set SMTP_HOST smtp.example.com --profile keyserver-owner
lbx key-server.lbox variables set SMTP_PORT 587 --profile keyserver-owner
lbx key-server.lbox variables set SMTP_TLS starttls --profile keyserver-owner
lbx key-server.lbox variables set SMTP_FROM publisher@example.com --profile keyserver-owner
lbx key-server.lbox variables set SMTP_USERNAME --secret --interactive --profile keyserver-owner
lbx key-server.lbox variables set SMTP_PASSWORD --secret --interactive --profile keyserver-owner
lbx key-server.lbox access grant server ./server.pub --profile keyserver-owner
lbx key-server.lbox access list --profile keyserver-owner
```

Enter the username and password at their prompts. Record the signing fingerprint in the `owner` column through a trusted channel. The warning that another slot can open the Lockbox is expected for unattended access. Copy only the signed Lockbox to the server.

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
lbx key-server.lbox access revoke server --profile keyserver-owner
lbx key-server.lbox access grant replacement ./replacement.pub --profile keyserver-owner
lbx key-server.lbox access list --profile keyserver-owner
```

Copy the updated Lockbox to the replacement, install with the verified owner fingerprint and run `doctor`. Skip generation and plaintext migration. Verify that the database key matches the restored state before accepting traffic. Revocation cannot invalidate old copies. Treat suspected compromise as a separate incident requiring rotation of exposed credentials and database re-encryption.

## Settings reference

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

## Core settings

| Key              | Runtime default               | Purpose                                                               |
| ---------------- | ----------------------------- | --------------------------------------------------------------------- |
| `bind_addr`      | `127.0.0.1:8089`              | Local listening address.                                              |
| `state_dir`      | `/var/lib/revault-key-server` | Persistent publish, index, replication and server-secret state.       |
| `server_id`      | `0`                           | Stable member/owner identifier from `0` to `35`.                      |
| `cluster_id`     | `default`                     | Cluster name; identical on cooperating members.                       |
| `public_url`     | derived locally               | Reachable HTTPS `/v1/publish` URL. Set this explicitly in production. |
| `developer_mode` | `false`                       | Enables temporary developer behaviour. Never enable it in production. |

Keep `server_id` stable when replacing a machine. Set `origin_epoch` to a stable deployment value; changing it affects replication conflict and idempotency tracking.

## Publish and email limits

| Key                           | Default | Purpose                                      |
| ----------------------------- | ------- | -------------------------------------------- |
| `verification_ttl_seconds`    | `1800`  | Lifetime of the email-verification link.     |
| `default_receive_ttl_seconds` | `7200`  | Default receive window after verification.   |
| `max_receive_ttl_seconds`     | `7200`  | Maximum client-requested receive window.     |
| `max_payload_bytes`           | `8192`  | Maximum encoded public Profile payload.      |
| `max_receives_per_publish`    | `8`     | Successful receives allowed per publish.     |
| `rate_limit_per_minute`       | `120`   | Per-IP public request rate; `0` disables it. |
| `rate_limit_burst`            | `40`    | Per-IP burst capacity.                       |

Email settings are `smtp_host`, `smtp_port`, `smtp_username`, `smtp_password`, `smtp_from`, `smtp_tls` and `smtp_timeout_seconds`. Valid TLS modes are `starttls`, `tls` and `none`; do not use `none` across an untrusted network.

Run `sudo revault_key_server doctor` to check the SMTP connection and any
configured login without sending email. A failed connection or login makes
the check fail. A missing host or sender skips the check and leaves email
verification unavailable.

Publication waits up to eight seconds, or the configured timeout if shorter,
for the relay to accept the verification email. Acceptance does not guarantee
inbox delivery. If the relay rejects the message, check the service journal,
correct the configuration and restart the service before publishing again.

The subject and body support `{email}`, `{publish_code}` and `{verification_url}`. Configure them with `verification_email_subject` and `verification_email_template`. The per-address and per-IP hourly controls are `verification_email_rate_limit_per_hour` and `verification_email_ip_rate_limit_per_hour`; `0` disables the corresponding limit.

## Topology and replication

The topology settings are:

* `topology_version`
* `topology_token`
* `topology_stale_after_ms` (default `90000`)
* `topology_heartbeat_interval_ms` (default `30000`)
* one or more `[[topology_server]]` tables
* optional `[[route]]` tables

Read [Topology and failover](topology-server.md) before configuring more than one member.

Replication uses `replication_token` and one or more `replication_peer_url` values pointing to `/v1/replicate`. `promoted_owner` authorises a standby to serve a failed owner's publishes. It may be repeated. Promotion is an explicit operator action.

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

| Key                   | Default    | Purpose                                         |
| --------------------- | ---------- | ----------------------------------------------- |
| `shard_count`         | `16`       | Number of local store shards.                   |
| `index_cache_entries` | `65536`    | Maximum cached index entries.                   |
| `compact_min_bytes`   | `67108864` | Segment threshold before background compaction. |

Choose these before production deployment and change them only with a tested migration plan.

## Operate and diagnose

```bash
sudo revault_key_server doctor
sudo revault_key_server stop
sudo revault_key_server start
sudo journalctl -u revault_key_server -n 50 --no-pager
```

Run the exact installed version's `--help` before using developer or recovery options. Unknown configuration keys are rejected, and `doctor` reports invalid configuration, incomplete SMTP settings, legacy paths and service-account permission problems.

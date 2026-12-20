# Key Server Configuration

The installed service reads variables from a signed Lockbox.
The defaults are `/etc/revault/key-server.lbox`, `/etc/revault/vault` and
Profile `default`. Supply `--config` and `--profile` to override the Lockbox
and recipient. Provide a verified `--owner` fingerprint during installation.
Production operation requires a separate commercial license.

## Scenario — run a key server with a TPM and an offline owner

An administrator manages the configuration from a workstation using a FIDO2 Profile. The Linux service opens the same Lockbox automatically after a restart. Each has its own access slot. Neither needs the other machine's private key.

Use a build of both tools that includes `variables generate` and `vault create --machine --system`. Check `lbx vault create --help` on the server before starting. The example assumes an existing workstation Vault and an Ubuntu 24.04 system service with TPM 2.0 or a vTPM. The key server terminates HTTPS directly on its own IPv6 address. Another web server can keep using ports 80 and 443 on a different address.

### Provision the server

Use a trusted, system-installed `lbx` on the server. Check that `lbx vault profiles default keys export --help` lists `--system`. Run the first command only when provisioning a fresh Vault. If the system Vault already exists, export its existing key.

```bash
sudo lbx vault create --machine --system
sudo lbx vault profiles default keys export /etc/revault/server.pub --system
```

Both commands use `/etc/revault/vault` unless `LOCKBOX_VAULT_DIR` overrides it. The key server expects the default directory. If `sudo` cannot find `lbx`, use the absolute path to a trusted copy.

Transfer only `server.pub` to the workstation through an authenticated channel. Keep the export output available on the server console. Import the file on the workstation.

```bash
lbx vault contacts import server ./server.pub
```

Compare `file_sha256` on both machines before continuing. Stop if the values differ. At the fingerprint prompt, supply the server’s `public_key_fingerprint` from a separately trusted channel. The SHA-256 covers the file bytes and the fingerprint identifies the key.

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

Use the address already assigned to the server. Keep the certificate cache in its existing directory. For plaintext migration, `STATE_DIR` points to a **new, absent destination**. Pass the existing plaintext state directory to `encrypt-state --from`.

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
```

With only one server, reVault uses `SERVER_ID` and `PUBLIC_URL` to create the member and route automatically. Include `/v1/publish` exactly once. See [Member and route paths](#member-and-route-paths) for a cluster.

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

Enter the relay username and password at the prompts. For a Gmail relay with an app password, enter that password at the second prompt. The multiline example uses actual line breaks. Typing `\n` literally would put those characters in the message.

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
lbx key-server.lbox access grant contact:server
lbx key-server.lbox access list
```

Granting access to the server’s public key leaves the workstation owner as the only local Profile in this example. Record the signing fingerprint in the `owner` column through a trusted channel. The warning that another slot can open the Lockbox is expected for unattended access. Copy only the signed Lockbox to the server.

Mark `SMTP_PASSWORD`, `TOPOLOGY_TOKEN`, `REPLICATION_TOKEN` and `DATABASE_KEY` secret. Keep unrelated variables in a different Lockbox.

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
lbx vault contacts import replacement ./replacement.pub
lbx key-server.lbox access revoke contact:server
lbx key-server.lbox access grant contact:replacement
lbx key-server.lbox access list
```

Copy the updated Lockbox to the replacement, install with the verified owner fingerprint and run `doctor`. Skip generation and plaintext migration. Verify that the database key matches the restored state before accepting traffic. Revocation cannot invalidate old copies. Treat suspected compromise as a separate incident requiring rotation of exposed credentials and database re-encryption.

## Settings reference

Defaults below come from the running server’s configuration code. The example above explicitly sets request and email limits that would otherwise be disabled. Use a signed configuration Lockbox. Unknown names prevent startup. The error lists the paths without their values. Omit optional settings to use the defaults.

| Lockbox variable | Default | Purpose |
| --- | --- | --- |
| `DATABASE_KEY` | Required | Secret containing exactly 64 hexadecimal digits. Generate once and retain it with your recovery backups. |

### Server and storage

| Lockbox variable | Default | Purpose |
| --- | --- | --- |
| `BIND_ADDR` | 127.0.0.1:8089 | Listener address and port. Enclose IPv6 addresses in brackets. |
| `STATE_DIR` | /var/lib/revault-key-server | Persistent data directory. Use a separate destination for plaintext migration. |
| `SERVER_ID` | 0 | Stable member ID from 0 to 35. Lowercase a to z also represent 10 to 35. |
| `CLUSTER_ID` | default | Cluster identifier shared by cooperating servers. |
| `PUBLIC_URL` | Derived | Public HTTPS URL ending in /v1/publish. Set it explicitly for public use. |
| `DEVELOPER_MODE` | false | Exposes development verification links and can bypass mail delivery. Keep disabled in production. |
| `SHARD_COUNT` | 16 | Storage shards. Preserve the existing count during migration. |
| `INDEX_CACHE_ENTRIES` | 65536 | Total index entry budget divided among shards. Overflow uses temporary bucket files. |
| `COMPACT_MIN_BYTES` | 67108864 | Minimum segment size in bytes for compaction consideration. |

### Native TLS

| Lockbox variable | Default | Purpose |
| --- | --- | --- |
| `ACME_DOMAIN` | Empty | DNS hostname without scheme or port. Setting it enables native HTTPS. |
| `ACME_EMAIL` | Empty | ACME contact address, required for native HTTPS. |
| `ACME_CACHE_DIR` | /var/lib/revault-key-server/acme | Absolute path to persistent ACME account and certificate files. |
| `ACME_PRODUCTION` | false | Use true for production certificates and false for staging. |
| `ACME_HTTP_PORT` | 80 | HTTP-01 listener on the bind IP. Must differ from the HTTPS port. |

### Publishing and rate limits

| Lockbox variable | Default | Purpose |
| --- | --- | --- |
| `VERIFICATION_TTL_SECONDS` | 1800 | Lifetime of a verification link in seconds. |
| `DEFAULT_RECEIVE_TTL_SECONDS` | 7200 | Default time to retrieve a verified publish, in seconds. |
| `MAX_RECEIVE_TTL_SECONDS` | 7200 | Longest permitted receive window in seconds. |
| `MAX_PAYLOAD_BYTES` | 8192 | Maximum encoded public Profile payload in bytes. |
| `MAX_RECEIVES_PER_PUBLISH` | 8 | Successful retrievals allowed per publish. |
| `RATE_LIMIT_PER_MINUTE` | 0 | Requests replenished per minute per socket peer. Zero disables this limiter. |
| `RATE_LIMIT_BURST` | 0 | Request bucket capacity. With limiting enabled, zero gives a capacity of one. |

### Email delivery

| Lockbox variable | Default | Purpose |
| --- | --- | --- |
| `SMTP_HOST` | Empty | Relay hostname. Verification needs a configured relay. |
| `SMTP_PORT` | 587 | Relay port. Common values are 587 for STARTTLS and 465 for implicit TLS. |
| `SMTP_USERNAME` | Empty | Relay login. Supply both login and password for authenticated SMTP. |
| `SMTP_PASSWORD` | Empty | Relay password or app password. Store as a secret. |
| `SMTP_FROM` | SMTP username | Sender address. If omitted, the username must be an email address. |
| `SMTP_TLS` | starttls | Use starttls or tls (also accepted as ssl). The none mode disables TLS. |
| `SMTP_TIMEOUT_SECONDS` | 30 | Positive relay timeout in seconds. Publication waits at most eight seconds for acknowledgement. |
| `VERIFICATION_EMAIL_SUBJECT` | Verify your reVault publish | Subject template. |
| `VERIFICATION_EMAIL_TEMPLATE` | Built-in message | Message body. The default text appears in the example above. Keep the expiry wording consistent with the verification lifetime. |
| `VERIFICATION_EMAIL_RATE_LIMIT_PER_HOUR` | 5 | Hourly verification email limit per address. Zero disables it. |
| `VERIFICATION_EMAIL_IP_RATE_LIMIT_PER_HOUR` | 0 | Hourly verification email limit per socket peer. Zero disables it. |

### Topology and replication settings

| Lockbox variable | Default | Purpose |
| --- | --- | --- |
| `TOPOLOGY_VERSION` | 1 | Version advertised to clients. Increase when changing the topology manually. |
| `/TOPOLOGY/SERVERS/_0/URL` | Local public URL for automatic membership | Required for each explicit member. Use its HTTPS publish URL. |
| `/TOPOLOGY/SERVERS/_0/STATUS` | active | Choose active, standby, promoted or disabled. |
| `/TOPOLOGY/ROUTES/_0/PRIMARY` | Automatic | Server ID that serves owner 0. Required for an explicit route. |
| `/TOPOLOGY/ROUTES/_0/FAILOVER/_0` | None on explicit routes | First fallback server ID for owner 0. |
| `TOPOLOGY_TOKEN` | Empty | Shared secret for trusted topology and heartbeat requests. |
| `TOPOLOGY_STALE_AFTER_MS` | 90000 | Age in milliseconds after which a peer is considered stale. |
| `TOPOLOGY_HEARTBEAT_INTERVAL_MS` | 30000 | Heartbeat interval in milliseconds. Zero disables heartbeats. Positive values have a minimum of 1000. |
| `REPLICATION_TOKEN` | Empty | Shared secret for replication and peer resynchronisation. |
| `REPLICATION_PEER_URL_0` | None | Peer HTTPS endpoint ending in /v1/replicate. |
| `ORIGIN_EPOCH` | Startup time in milliseconds | Epoch for replication ordering. Preserve an explicitly configured epoch. |
| `PROMOTED_OWNER_0` | None | Owner ID this standby may serve after promotion. |

### Reciprocal exchange limits

| Lockbox variable | Default | Purpose |
| --- | --- | --- |
| `EXCHANGE_OWNER_ID` | 0 | Owner of reciprocal invitations. This is separate from the member ID. |
| `EXCHANGE_MAX_INVITATIONS` | 1000000 | Maximum invitation count, also constrained by the byte budget. |
| `EXCHANGE_MAX_BYTES` | 1073741824 | Invitation storage budget in bytes. |
| `EXCHANGE_PER_IDENTITY` | 100 | Invitation limit per identity. |

### Member and route paths

For one server, set `SERVER_ID` and `PUBLIC_URL` and omit the paths below. For a cluster, list every member, including the local one. Without explicit routes the server builds a ring. If you specify routes, include each owner you intend to serve.

To route owner 0 to server 0 with no fallback, set only `/TOPOLOGY/ROUTES/_0/PRIMARY` to `0` and omit all `FAILOVER` paths. Do not create a variable for the directory itself.

This example gives owner 0 a primary server and one standby. The standby still requires explicit promotion after fencing the primary.

```bash
lbx key-server.lbox variables set /TOPOLOGY/SERVERS/_0/URL https://keyshare0.example.com/v1/publish
lbx key-server.lbox variables set /TOPOLOGY/SERVERS/_1/URL https://keyshare1.example.com/v1/publish
lbx key-server.lbox variables set /TOPOLOGY/SERVERS/_1/STATUS standby
lbx key-server.lbox variables set /TOPOLOGY/ROUTES/_0/PRIMARY 0
lbx key-server.lbox variables set /TOPOLOGY/ROUTES/_0/FAILOVER/_0 1
```

In `/TOPOLOGY/SERVERS/_1/URL`, `_1` identifies server 1. In `/TOPOLOGY/ROUTES/_0/FAILOVER/_0`, the first `_0` identifies the owner and the last `_0` sets the priority. The value `1` selects server 1. For another fallback, set `/TOPOLOGY/ROUTES/_0/FAILOVER/_1` to its server ID. Lower positions come first.

Every path component starts with a letter or underscore. Use decimal IDs and positions from 0 through 35 without leading zeros. Use uppercase field names. In `lbx key-server.lbox variables edit`, select the URL and press **A** to add `STATUS` in the same directory. Type **/** to start at the root.

Use separate variables for each replication peer or promoted owner. For example, use `REPLICATION_PEER_URL_0` and `REPLICATION_PEER_URL_1` for two peers. A single entry can also use `REPLICATION_PEER_URL` or `PROMOTED_OWNER`.

## Native HTTPS and Let's Encrypt

Replace the documentation address with the server's allocated, persistent IPv6 address.
A nonempty `ACME_DOMAIN` enables native HTTPS on `BIND_ADDR`. With an empty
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

Start with `ACME_PRODUCTION` set to `false` to validate issuance against Let's Encrypt
staging, then set it to `true` and restart for a publicly trusted certificate.
Staging certificates are not browser-trusted. The server keeps separate staging
and production subdirectories under `ACME_CACHE_DIR`, with mode 0700 on Unix.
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

Read [Topology and failover](REDUNDANCY.md) before configuring more than one member.

Set `TOPOLOGY_TOKEN` and `REPLICATION_TOKEN` as separate shared secrets on each member. Configure each peer’s replication endpoint.

```bash
lbx key-server.lbox variables set TOPOLOGY_TOKEN --secret --interactive
lbx key-server.lbox variables set REPLICATION_TOKEN --secret --interactive
lbx key-server.lbox variables set REPLICATION_PEER_URL_0 https://keyshare1.example.com/v1/replicate
```

Set `PROMOTED_OWNER_0` only after fencing the failed owner.

Use `revault_key_server resync-peer --peer-url https://keyshare1.example.com/v1/replicate` after a peer has missed replication state.

## Storage settings

### Reciprocal exchanges

`POST /v2/exchange` exchanges both encryption and signing public keys within an
unguessable invitation. It provides no email search or public directory.

Use the same `EXCHANGE_OWNER_ID` throughout the deployment. Only that server,
or an explicitly promoted replacement, accepts public exchange requests. Read
the [fencing procedure](REDUNDANCY.md) before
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

## Protection and limits

XChaCha20-Poly1305 protects publish records, indexes, the server secret,
replication state and outbox, invitations, receipts and exchange accounting.
File names, sizes, timing, logs and the separate TLS cache remain outside
this protection. Individual record authentication cannot detect restoration
of an older valid snapshot or every deletion. A running server can read
its own data. Continue to verify fingerprints independently.

Encrypted shards rebuild their index from authenticated records at startup.
Entries beyond the per-shard share of `INDEX_CACHE_ENTRIES` use encrypted
temporary bucket files. A shard that has overflowed defers compaction until
a restart with enough cache to hold its live entries. Monitor disk usage
and size the cache for the expected peak. Startup replay temporarily needs
memory for the live records' metadata before applying the cache limit.

## Operate and diagnose

```bash
sudo revault_key_server doctor
sudo revault_key_server stop
sudo revault_key_server start
sudo journalctl -u revault_key_server -n 50 --no-pager
```

Run the exact installed version's `--help` before using developer or recovery options. Unknown configuration keys are rejected, and `doctor` reports invalid configuration, incomplete SMTP settings, legacy paths and service-account permission problems.

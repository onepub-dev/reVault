# reVault format-5 migration exporter

This package supplies the historical archive and Vault export processes for
Lockbox container format 5 and Vault structure 3. The frozen readers come from
the source revision recorded in the published `revault-api 0.6.2` package.
[Source provenance](PROVENANCE.json)

Build the binaries from the Rust workspace and inspect their contracts with:

```sh
cargo build --locked -p revault_migrate_v5 --bins
target/debug/revault-migrate-archive-v5 capabilities
target/debug/revault-migrate-vault-v5 capabilities
```

The migration coordinator supplies passwords over the framed standard-input
protocol. Each helper writes a schema-4 encrypted artifact, reads its frames
back through the authenticated trailer, and publishes it to a new destination.
An existing destination causes the helper to fail. Archive export opens the
source read-only. Vault export uses a private copy of the encrypted container.

An artifact contains historical credentials. Keep its passphrase private.
Export is one stage of migration. Retain the original until a format-6 import
has rotated the keys, reopened the destination and verified content and access.

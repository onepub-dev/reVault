---
description: "Configure and operate a reVault key-sharing server."
---

# Key-server configuration

Each `revault_key_server` process provides publishing, receiving, topology and optional replication endpoints. There is no separate topology-server program.

Production operation requires a separate commercial licence.

## Install the service

Use the [machine Vault provisioning and recovery guide](../operate-a-key-sharing-service/key-sharing-service/configuration.md).
The service defaults to `/etc/revault/key-server.lbox`. Set uppercase variables with `lbx`.

See the [Lockbox settings reference](../operate-a-key-sharing-service/key-sharing-service/configuration.md#settings-reference) for every variable and default.

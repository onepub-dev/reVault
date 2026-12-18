---
description: "Understand key-server membership, routing, replication and failover."
---

# Topology and failover

A reVault key-server cluster has no separate master topology process. Every `revault_key_server` member can publish the current topology, accept authenticated heartbeats, and replicate publish state.

```mermaid
flowchart LR
    Client -->|GET /v1/topology| A[Key server 0]
    Client -->|publish or receive| A
    Client -. failover .-> B[Key server 1]
    A <-->|heartbeats| B
    A <-->|replication| B
```

See [Topology and failover](operate-a-key-sharing-service/key-sharing-service/topology-server.md) for membership, routing and promotion using Lockbox paths.

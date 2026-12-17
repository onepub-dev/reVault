# Provision a production service without transferring its Vault

Status: implemented in the unreleased CLI. See the [service workflow](../../manual/sessions-and-automation/ci-cd.md). Hardware acceptance remains platform-specific.

## Separate the owner and the service

Create the signing owner on the administrator's desktop with FIDO2. Keep its
recovery material and any spare key separate from the desktop. Generate the
service's opening identity on the destination. Give the administrator only
the service's public contact and the service only the encrypted Lockbox.
Review other slots, older copies and access to remote execution independently.

After deployment, run `lbx vault lockboxes remember ./production.lbox` under
the service identity. This records a local path and ID. Verify access with a
separate read of a known, non-sensitive probe. Never use a successful import
or a remembered path as proof of decryption.

## One verification step for two delivery methods

Use a fresh server-generated Profile in both workflows. No key server, network
lookup or email address is required for the file workflow. Do not attempt a
relay request on behalf of an offline user.

- **File.** Export the public key, transfer it and verify its fingerprint
  independently during contact import. Retain this path as a first-class
  option, including during a relay outage.
- **Relay.** Reuse Profile publish and Contact receive. Verify the public fingerprint independently. If the relay is unavailable, export the same key offline.

An imported Contact never grants access by itself. Require a separate owner
approval for the grant. A fingerprint verifies a public key, not the service
host's security configuration. Use attestation if proof of hardware binding
is required.

## Machine protection

Run provisioning as the service identity using its actual Vault directory.
For a Linux service with a static account, an administrator can launch the CLI
as that account. If the credential is bound to a service unit, provision
inside that unit's security context. A username argument supplied by a caller
is insufficient proof. Require the provider to enforce the identity and fail
closed when the requested protection is unavailable.

Use MachineProtector once per Vault. Keep the random credential wrapped beside the archive. Do not provide a portable password or a second machine switch on individual Profiles. Separate workloads through service accounts and Vaults. Keep an independently recoverable human recipient on the Lockbox.

For replacement, provision a fresh identity, verify its fingerprint, grant
access, deploy and verify the probe, revoke the old recipient and redeploy.
Retain a tested independent owner recovery route before retiring a machine.
Qualify reboot, account mismatch, copied Vault, TPM loss, VM snapshot and
service isolation behaviour for each provider.

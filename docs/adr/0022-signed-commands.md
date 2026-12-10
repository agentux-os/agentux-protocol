# ADR 0022: Command signs the commands it sends to nodes

- **Status:** Proposed
- **Date:** 2026-12-10
- **Issue:** [agentux-protocol#26](https://github.com/agentux-os/agentux-protocol/issues/26); with [agentux ADR 0031](https://github.com/agentux-os/agentux/pull/59) (node identity with mTLS)

## Context

Commands from Command to a node, such as `run.start`, `run.cancel`, `request.resolve` and `catalog.apply`, are JSON-RPC envelopes (`schemas/v1/envelope.schema.json`). They carry `organizationId`, `nodeId`, `messageId`, `occurredAt` and `commandId`, but nothing that proves Command wrote them.

They are protected only by the transport: TLS and the node's credential. Deployments often end TLS at a reverse proxy in front of Command. Whoever controls that proxy, or any hop after TLS ends, can inject or alter a command:
- start a run with any prompt and repository;
- approve a pending tool call;
- push a tool catalog.

The node cannot tell.

mTLS (ADR 0031) authenticates the **node** to Command over a connection that ends at Command. It does not prove to the node that a command came from Command and was not changed on the way, and it leaves nothing to check later: a stored command carries no proof.

## Decision

Add the optional capability `command.signatures.v1`. A node that offers it in `node.hello.capabilities` receives every command signed, and verifies each one before acting on it.

### The key

- **One Ed25519 key per Command instance**, for nothing but commands. Its public key is returned at enrollment with the instance id; ADR 0031 returns it together with the node's certificate. The node pins it next to the instance id.
- **Where the private key lives.** A Podman secret by default. With agentux ADR 0030 it can stay in OpenBao and be used through `transit`, so it never leaves OpenBao.
- **Rotation.** Command announces the next public key in a signed `node.keys` command ahead of time. Nodes accept both keys during an overlap, then only the new one.
- **Backup.** A restored Command keeps the same key, which is backed up with the secrets. A lost key means re-enrolling nodes, as with the CA key in 0031.

### What is signed

The signature covers the envelope as sent, except the signature itself:
- `method`;
- `params`, which already hold `organizationId`, `nodeId`, `messageId`, `commandId` and `occurredAt`;
- `params.expiresAt`, a new field, at most 5 minutes after `occurredAt`.

Binding `nodeId` and `organizationId` stops a command from being replayed to another node. `expiresAt` and the node's record of executed `commandId`s stop it from being replayed later. Nodes already deduplicate `commandId`; that record must now be kept at least until `expiresAt`.

### The format

- **Canonical bytes.** The signature is over the RFC 8785 (JCS) canonical JSON of `{"method", "params"}`, with `params.signature` removed. JCS makes signer and verifier agree on the bytes whatever the JSON library, the transport (WebSocket or HTTP) or the key order.
- **Where it goes.** `params.signature` is an object:
  - `alg`: `Ed25519`, later a composite name (below);
  - `keyId`: which of the instance's keys;
  - `value`: base64url.

  It is a detached signature in the envelope, not a JWS wrapper, so the envelope and its schemas stay as they are, plus one field.
- **Schemas.** `signature` and `expiresAt` are added to the envelope's `params`. `messages.schema.json` requires them on Command-to-node requests when the capability was negotiated. The AUXP crate gets `sign` and `verify` helpers with JCS, so Command and Core share one implementation.

### What a node does

- **Valid signature:** act as today.
- **Missing, invalid, unknown key, expired, wrong node or organization:** refuse with error `command_signature_invalid`. Do not act. Record it in the node's audit log, and report it to Command, which shows it in the Office. A burst of these is a signal that something between Command and the node is tampering.
- **Migration.** For a node that has the capability but a Command that does not sign yet (an older Command), the connection simply does not negotiate it, and commands are accepted as today. Once Command and node both have it, an unsigned command is refused. A node policy setting can require the capability, so the connection is refused if Command does not offer it.

### Post-quantum

Ed25519 now. A hybrid composite signature, Ed25519 together with ML-DSA-65 (FIPS 204), follows when a maintained Rust implementation is available:
- both signatures are carried and both must verify;
- `alg` names the composite;
- the new key is announced by rotation, so nothing needs re-enrolling.

A forged command would need a quantum computer at the time it is sent, so this follows the post-quantum key exchange already in place rather than precedes it.

### The other direction

Node events are not signed by this ADR. With ADR 0031, every node has a key of its own. Signing events with it (`event.signatures.v1`) would let Command prove later which node reported what. It is a separate decision, on the same format.

## Consequences

**Easier:**
- A compromised proxy, load balancer or network hop can read traffic it decrypts, but can no longer make a node act.
- Stored commands carry proof of origin for audits.
- The format and helpers are reused for node event signatures and for the composite post-quantum signature.

**Harder:**
- Command manages one more key: rotation, backup, and optionally OpenBao.
- Nodes keep executed `commandId`s until they expire.
- Every command costs one signature at Command and one verification at the node. Both are cheap with Ed25519; ML-DSA adds about 3.3 KB to each command.
- JCS must be implemented the same way on both sides: the shared AUXP helpers and fixtures in `fixtures/` cover it.

## Alternatives considered

- **Rely on mTLS alone.** It authenticates the connection, not the command, and does not survive a terminating proxy or storage.
- **JWS (compact or JSON serialization).** It is standard, but it changes the envelope's shape or duplicates its content. A detached JCS signature keeps the envelope readable and its schemas intact.
- **HMAC with a per-node shared key.** Every node would hold a key that can forge commands to itself, and Command would keep each node's key in usable form. Asymmetric signatures avoid both.
- **Sign over the exact bytes received, with no canonical form.** That works over one transport, but breaks when a message is re-encoded (stored, replayed, sent over the HTTP fallback).

## Open questions

- The composite signature's exact encoding, once the IETF composite ML-DSA work settles.
- Whether `run.start` should also carry a hash of the definition version it was started under, so a node can check what it runs against what was published.

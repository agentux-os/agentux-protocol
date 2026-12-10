# ADR 0022: Command signs the commands it sends to nodes

- **Status:** Proposed
- **Date:** 2026-12-10
- **Issue:** [agentux-protocol#26](https://github.com/agentux-os/agentux-protocol/issues/26); with [agentux ADR 0031](https://github.com/agentux-os/agentux/pull/59) (node identity with mTLS)

## Context

Commands from Command to a node, such as `run.start`, `run.cancel`, `request.resolve` and `catalog.apply`, are JSON-RPC envelopes (`schemas/v1/envelope.schema.json`). They carry `organizationId`, `nodeId`, `messageId`, `occurredAt` and `commandId` (required on every Command-to-node request in `messages.schema.json`), and the gateway also checks `commandInstanceId` against the instance it enrolled with. Nothing proves Command wrote them.

They are protected only by the transport: TLS and the node's credential. Deployments often end TLS at a reverse proxy in front of Command. Whoever controls that proxy, or any hop after TLS ends, can inject or alter a command:
- start a run with any prompt and repository;
- approve a pending tool call;
- push a tool catalog.

The node cannot tell.

mTLS (ADR 0031) authenticates the **node** to Command over a connection that ends at Command. It does not prove to the node that a command came from Command and was not changed on the way, and it leaves nothing to check later: a stored command carries no proof.

## Decision

Add the optional capability `command.signatures.v1`, negotiated like the other optional extensions: the node offers it in `node.hello.capabilities`, and it is active when Command returns it in `acceptedCapabilities`. Then every command is signed, and the node verifies each one before acting on it.

### The key

- **One Ed25519 key per Command instance**, for nothing but commands. Its public key is returned at enrollment with the instance id; ADR 0031 returns it together with the node's certificate. The node pins it next to the instance id.
- **Where the private key lives.** A Podman secret by default. With agentux ADR 0030 it can stay in OpenBao and be used through `transit`, so it never leaves OpenBao.
- **Rotation.** Command announces the next public key in a signed `node.keys` command ahead of time. Nodes accept both keys during an overlap, then only the new one.
- **Backup.** A restored Command keeps the same key, which is backed up with the secrets. A lost key means re-enrolling nodes, as with the CA key in 0031.

### What is signed

The signature covers the envelope's `method` and `params`, except the signature itself:
- `method`;
- `params`, which already hold `organizationId`, `nodeId`, `messageId`, `commandId`, `commandInstanceId` and `occurredAt`;
- `params.expiresAt`, a new field, at most 5 minutes after `occurredAt`.

`jsonrpc` is a constant. The JSON-RPC `id` only pairs a response with its request and is not covered: changing it can misroute an answer, not make a node act.

Binding `nodeId`, `organizationId` and `commandInstanceId` stops a command from being replayed to another node or from another Command. `expiresAt` and the node's record of executed `commandId`s stop it from being replayed later. When Command sends a command again (same `commandId`, after a reconnect), it signs it again with a fresh `occurredAt` and `expiresAt`. A node allows a small clock skew (for example 60 seconds) when it checks `expiresAt`.

**The node's record of `commandId`s must change.** Today the gateway keeps the answers to the last 1,000 `commandId`s in memory (`Answers` in agentux-core `crates/agentux-gateway/src/commands.rs`), so a resend gets the same answer. That record is lost when the gateway restarts and evicted by count, not by time. With signatures it must survive a restart and keep every `commandId` at least until its `expiresAt`; otherwise a captured command can be replayed after a restart while it is still valid. The signature is checked before that record is consulted.

### The format

- **Canonical bytes.** The signature is over the RFC 8785 (JCS) canonical JSON of `{"method", "params"}`, with `params.signature` removed. JCS makes signer and verifier agree on the bytes whatever the JSON library, the transport (WebSocket or HTTP) or the key order.
- **Numbers.** JCS requires I-JSON: numbers are IEEE 754 doubles, and integers should stay within ±(2^53 − 1). The schemas allow sequences up to 2^63 − 1 (`lastAcknowledgedSequence`, `throughSequence`, `requestedAfterSequence` in Command-to-node requests). A signed command must keep every integer within ±(2^53 − 1); Command refuses to sign one that does not, and the schemas lower those maximums for signed commands. Larger values would need to be strings, which is a schema change.
- **Where it goes.** `params.signature` is an object:
  - `alg`: `Ed25519`, later a composite name (below);
  - `keyId`: which of the instance's keys;
  - `value`: base64url.

  It is a detached signature in the envelope, not a JWS wrapper, so the envelope and its schemas stay as they are, plus two fields (`signature` and `expiresAt`).
- **Schemas.** `signature` and `expiresAt` are added, as optional fields, to the envelope's `params` and to `baseParams` in `messages.schema.json`. A schema validates one message and cannot know what was negotiated, so `messages.schema.json` also gets a `signedCommand` definition that requires both; implementations validate Command-to-node requests against it when the capability is active. The AUXP crate gets `sign` and `verify` helpers with JCS, so Command and Core share one implementation.

### What a node does

- **Valid signature:** act as today.
- **Missing, invalid, unknown key, expired, wrong node or organization:** refuse with error `command_signature_invalid`. Do not act. Record it in the node's audit log, and report it to Command, which shows it in the Office. A burst of these is a signal that something between Command and the node is tampering.
- **Migration.** For a node that has the capability but a Command that does not sign yet (an older Command), the connection simply does not negotiate it, and commands are accepted as today. Once Command and node both have it, an unsigned command is refused. A node policy setting can require the capability, so the connection is refused if Command does not accept it.
- **No downgrade.** The hello result that carries `acceptedCapabilities` is not signed, so a proxy could remove `command.signatures.v1` from it. A node that received a command-signing key at enrollment therefore requires the capability whatever the hello result says. Only nodes enrolled before Command had the key can fall back to unsigned commands, and the node policy setting above closes that too.
- **Held commands.** A command the node holds for a local decision is checked when it arrives. It is not checked again against `expiresAt` when the user approves it later.

### Post-quantum

Ed25519 now. A hybrid composite signature, ML-DSA-65 (FIPS 204) together with Ed25519, follows:
- it uses the construction of RFC 10073 (Composite ML-DSA, November 2026), `id-MLDSA65-Ed25519-SHA512`: both components sign the same message representative, the signature is the ML-DSA signature followed by the Ed25519 signature, and both must verify. RFC 10073 is written for X.509 but allows raw use of its keys and signatures;
- `alg` names the composite;
- the new key is announced by rotation, so nothing needs re-enrolling.

The parts exist: aws-lc-rs 1.19, which Command and Core already use, signs and verifies ML-DSA-65, and OpenBao `transit` offers `mldsa-65` keys. What remains is the composite construction around them, a small amount of code over these primitives, and test vectors.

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
- Every command costs one signature at Command and one verification at the node. Both are cheap with Ed25519. The composite adds 3,373 bytes per command (3,309 for ML-DSA-65 and 64 for Ed25519), about 4.5 KB once base64url-encoded.
- JCS must be implemented the same way on both sides: the shared AUXP helpers and fixtures in `fixtures/` cover it.

## Alternatives considered

- **Rely on mTLS alone.** It authenticates the connection, not the command, and does not survive a terminating proxy or storage.
- **JWS (compact or JSON serialization).** It is standard, but it changes the envelope's shape or duplicates its content. A detached JCS signature keeps the envelope readable and its schemas intact.
- **HMAC with a per-node shared key.** Every node would hold a key that can forge commands to itself, and Command would keep each node's key in usable form. Asymmetric signatures avoid both.
- **Sign over the exact bytes received, with no canonical form.** That works over one transport, but breaks when a message is re-encoded (stored, replayed, sent over the HTTP fallback).

## Open questions

- The composite signature's exact encoding, once the IETF composite ML-DSA work settles.
  - *Evidence:* the work has settled as RFC 10073 (Proposed Standard, November 2026). It defines `id-MLDSA65-Ed25519-SHA512`, the message representative (`"CompositeAlgorithmSignatures2025"`, the algorithm's label, an optional context of up to 255 bytes, and the SHA-512 of the message), and the signature as the plain concatenation of the two component signatures. It does not give strong unforgeability (SUF-CMA); that is acceptable here, because replays are stopped by `commandId` and `expiresAt`, not by the signature bytes.
  - *Recommendation:* use RFC 10073 unchanged, with a fixed AUXP context string (for example `auxp-command-v1`), `alg` set to the RFC's label `COMPSIG-MLDSA65-Ed25519-SHA512`, and the RFC's test vectors plus AUXP fixtures in `fixtures/`. What is left for the owners is when to switch, not the encoding.
- Whether `run.start` should also carry a hash of the definition version it was started under, so a node can check what it runs against what was published.

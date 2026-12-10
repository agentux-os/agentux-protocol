# ADR 0022: Command signs the commands it sends to nodes

- **Status:** Proposed
- **Date:** 2026-12-10
- **Issue:** [agentux-protocol#26](https://github.com/agentux-os/agentux-protocol/issues/26); with agentux ADR 0031, node identity with mTLS ([agentux#59](https://github.com/agentux-os/agentux/pull/59); link to `docs/adr/0031-node-identity-with-mtls.md` once merged)

## Context

Commands from Command to a node, such as `run.start`, `run.cancel`, `request.resolve` and `catalog.apply`, are JSON-RPC envelopes (`schemas/v1/envelope.schema.json`). They carry `organizationId`, `nodeId`, `messageId`, `occurredAt` and `commandId` (required on every Command-to-node request in `messages.schema.json`), and the gateway also checks `commandInstanceId` against the instance it enrolled with. Nothing proves Command wrote them.

They are protected only by the transport: TLS and the node's credential. Deployments often end TLS at a reverse proxy in front of Command. Whoever controls that proxy, or any hop after TLS ends, can inject or alter a command:
- start a run with any prompt and repository;
- approve a pending tool call;
- push a tool catalog.

The node cannot tell.

mTLS (ADR 0031) authenticates the **node** to Command over a connection that ends at Command. It does not prove to the node that a command came from Command and was not changed on the way, and it leaves nothing to check later: a stored command carries no proof.

A signature only helps if the node gets the right public key. If the key reached the node through the same proxy, the proxy could hand over its own key and sign whatever it likes. So this ADR also decides how the node learns the key without trusting that hop.

## Decision

Add the optional capability `command.signatures.v1`, negotiated like the other optional extensions: the node offers it in `node.hello.capabilities`, and it is active when Command returns it in `acceptedCapabilities`. Then every command is signed, and the node verifies each one before acting on it.

### The key

- **One Ed25519 key per Command instance**, for nothing but commands.
- **Who creates it.** The operator, once, with the same command that creates the node CA of ADR 0031. It creates the Podman secrets and writes an encrypted copy for the operator to keep with the other secrets. Command never creates it, so it is never only inside a container. The upgrade that introduces it runs that command before the new Quadlet, which names the secret, is installed: otherwise `profile-command` refuses the bundle for a missing secret.
- **Where the private key lives.** A Podman secret by default. With agentux ADR 0030 it can stay in OpenBao and be used through `transit`, so it never leaves OpenBao.
- **Backup.** A restored Command keeps the same key, because the operator restores the secret. The database backup (`pg_dump`) does not contain it.

### How the node learns the key: a trust anchor in the enrollment token

- **The trust material** is the set of node CA certificates (ADR 0031) and command-signing public keys that Command accepts at a given time; during a rotation overlap, both the old and the new ones.
- **The trust anchor** is the lowercase hex SHA-256 of the RFC 8785 canonical JSON of:
  ```json
  {"caCertificates": ["<DER, base64url>", ...], "commandKeys": [{"keyId": "...", "alg": "Ed25519", "publicKey": "<raw 32-byte key, base64url>"}, ...]}
  ```
  A key's `notAfter` (in `node.keys`) is not part of the anchor.
  `caCertificates` is sorted by the SHA-256 of each DER, `commandKeys` by `keyId`, and base64url is without padding, so the same material always gives the same anchor.
- **The token carries it.** Enrollment tokens get a second version, `auxe2_<instanceId>_<trust anchor, 64 hex>_<secret, 64 hex>`, about 156 characters.
- **Enrollment returns the material, the node checks it.** The `enrolled` answer gains `caCertificates` and `commandKeys`. The node computes their trust anchor and refuses the enrollment if it differs from the token's. A proxy that swaps the key or the CA at enrollment is caught before the node trusts anything.

### Where the operator gets a trustworthy anchor

The check is only as good as the anchor in the token. Today the operator gets tokens and provisioning files from Command's HTTP API (`POST /v1/enrollment-tokens`), through the same proxy this ADR distrusts. A proxy could rewrite the anchor in that answer and then answer the enrollment with its own material. So:
- **The source of truth is the host.** `agentux-command-keys init` (agentux ADR 0031) prints the anchor when it creates the keys, and `agentux-command-keys anchor` prints the current one, computed from the Podman secrets, not from Command's API.
- **Tokens issued on the host are trusted as they are.** `agentux-command-keys token` issues `auxe2_` tokens and provisioning files through Command's loopback listener (`127.0.0.1:8080`), which no proxy is in front of.
- **Tokens issued in the Office** carry the anchor Command computed, but the Office is reached through the proxy, so nothing it displays can be trusted: a proxy could show the true anchor and hand over a token with another. The operator checks the anchor **inside the token itself** against the host's, before handing the token out, in one of these ways:
  - mechanically, with `agentux-command-keys anchor --check <token>` on the host;
  - with a separate `trustAnchor` field in the provisioning file, filled from the host, which `aux provision` compares with the token's;
  - by eye, comparing at least the first 32 hex characters (128 bits). A shorter prefix is not enough: an attacker who can choose the material (any `keyId`, any key) can search for a second preimage of a 64-bit prefix with enough GPUs and time.
- `aux node trust <anchor>`, used to confirm a node below, takes the value printed on the host, never one read from the Office.

### Tokens issued before a rotation

A token can live up to 30 days. Command stores, with each token's hash, the version of the trust material it was issued under, and answers its enrollment with that version's material as long as Command still accepts it (during the rotation overlap). A token whose material was retired, or was revoked after a compromise, is refused like an expired token, and the operator issues a new one. The Office says which pending tokens a rotation will invalidate.
- **A proxy still sees the token itself** when the node redeems it. That lets it race the node to redeem it, which is today's risk. It can not make the node trust a foreign key. ADR 0031 asks for enrollment to reach Command's own TLS, which closes the race too.
- **Old tokens.** `auxe1_` tokens keep working for nodes that do not offer the capability. A node that receives the key in answer to an `auxe1_` token treats it as trust on first use (below).

### Nodes enrolled before the key existed

These nodes can only receive the key over their existing connection, which a proxy could alter. They have two ways:
- **Re-enroll** with an `auxe2_` token. This is the recommended path, and the only one with the full guarantee.
- **Trust on first use, then confirm.** The node accepts the trust material (the CA certificates and command-signing keys) from one authenticated `node.keys` command and starts verifying with it, but reports it as *unconfirmed*. This is the only way an enrolled node receives the material for the first time; ADR 0031's migration uses it too. The Office lists unconfirmed nodes. The operator confirms one by giving it the trust anchor out of band (`aux node trust <anchor>` or the provisioning file). Until then the node is protected against a proxy that appears later, but not against one that was there at that moment.

### Rotation and compromise

- **Planned rotation.** Command sends a `node.keys` command signed with the current key. It carries the whole trust material the node accepts from then on: CA certificates and command-signing keys. The node computes the new anchor from it; it does not take an anchor on trust. Nodes accept the old and the new key during an overlap of at least the resend window (below), then only the new one. New tokens carry the new anchor. A node CA rotation (ADR 0031) uses the same command.
- **A lost key** means re-enrolling the nodes, as with the CA key in ADR 0031.
- **A compromised key** can not be rotated by itself, because the attacker can sign a rotation too. The recovery is to create a new key and CA and re-enroll every node with `auxe2_` tokens carrying the new anchor. Until a node is re-enrolled, whoever holds the stolen key can sign commands and rotations for it; the Office lists the nodes not yet re-enrolled. An offline recovery key that can authorize a replacement is an open question.

### What is signed

The signature covers the envelope's `method` and `params`, except the signature itself:
- `method`;
- `params`, which already hold `organizationId`, `nodeId`, `messageId`, `commandId`, `commandInstanceId` and `occurredAt`;
- `params.expiresAt`, a new field, at most 5 minutes after `occurredAt`.

`jsonrpc` is a constant. The JSON-RPC `id` only pairs a response with its request and is not covered: changing it can misroute an answer, not make a node act.

Binding `nodeId`, `organizationId` and `commandInstanceId` stops a command from being replayed to another node or from another Command. `expiresAt` and the node's record of `commandId`s stop it from being replayed later.

### Resends and the node's record of `commandId`s

- **Resends today.** Command reuses a `commandId` when it dispatches a mission step's `run.start` again (`missions.rs`, a later attempt of the same step), and a step is given up after `STEP_TIMEOUT_HOURS` (24). The operator route `POST /v1/nodes/{id}/command` also accepts a `commandId` chosen by the caller, so a caller can repeat one. Commands sent over the WebSocket use the `commandId` as the JSON-RPC `id` too, so leaving `id` out of the signature changes nothing in practice.
- **A new rule for Command, for every signed command:** a resend of a `commandId` is signed again with a fresh `occurredAt` and `expiresAt`, and Command stops resending a `commandId` **24 hours** after it first sent it (the resend window); the mission step is then failed, as it is today at its timeout. The operator route follows the same rule: Command refuses a `commandId` it first sent to that node more than 24 hours ago.
- **The record.** For each `commandId`, the node keeps the answer it gave and the **latest** `expiresAt` it has seen. It keeps the entry for at least 24 hours plus 5 minutes after that `expiresAt`, so a legitimate resend inside the window always finds it and gets the same answer instead of running again. A captured copy, even a later resend, finds the entry while it is valid, and after that it has expired.
- **It must survive a restart.** Today the gateway keeps the answers to the last 1,000 `commandId`s in memory (`Answers` in agentux-core `crates/agentux-gateway/src/commands.rs`), evicted by count and lost on restart. Only `run.start` has a durable idempotency key (`operation_idempotency_key`). With signatures, the record is durable for every command.
- **Order.** The signature is checked before the record is consulted.
- **Clocks.** A node allows a small clock skew (for example 60 seconds) when it checks `expiresAt`. A node whose clock is off by more than the expiry refuses every command, so nodes must keep time (NTP; AgentUX OS is based on Fedora Kinoite, which runs chronyd). Command estimates each node's clock offset from the `occurredAt` of the node's messages against their arrival, with no protocol change, and the Office warns when it nears the limit.

### The format

- **Canonical bytes.** The signature is over the RFC 8785 (JCS) canonical JSON of `{"method", "params"}`, with `params.signature` removed. JCS makes signer and verifier agree on the bytes whatever the JSON library, the transport (WebSocket or HTTP) or the key order.
- **Numbers.** JCS requires I-JSON: numbers are IEEE 754 doubles, and integers should stay within ±(2^53 − 1). The schemas allow sequences up to 2^63 − 1 (`lastAcknowledgedSequence`, `throughSequence`, `requestedAfterSequence` in Command-to-node requests). A signed command must keep every integer within ±(2^53 − 1); Command refuses to sign one that does not, and the schemas lower those maximums for signed commands. Larger values would need to be strings, which is a schema change.
- **Where it goes.** `params.signature` is an object:
  - `alg`: `Ed25519`, later a composite name (below);
  - `keyId`: which of the instance's keys;
  - `value`: base64url.

  It is a detached signature in the envelope, not a JWS wrapper, so the envelope and its schemas stay as they are, plus two fields (`signature` and `expiresAt`).

### Schema and README changes this ADR makes

- `envelope.schema.json` and `baseParams` in `messages.schema.json`: optional `signature` and `expiresAt`.
- `messages.schema.json`: a `signedCommand` definition that requires both. A schema validates one message and cannot know what was negotiated, so implementations validate Command-to-node requests against it when the capability is active.
- `messages.schema.json`: the Command-to-node method `node.keys`, with `commandId`, `caCertificates` and `commandKeys` (each key `keyId`, `alg`, `publicKey`, `notAfter` optional), in the form of the trust anchor above. It is accepted only signed by a key the node already trusts, except the single trust-on-first-use case above.
- `enrollment.schema.json`: the `auxe2_` token pattern, and `caCertificates` and `commandKeys` in `enrolled`. ADR 0031 relies on these fields; they are defined here, in one place.
- The provisioning file (`crates/auxp/src/provision.rs`, `version` and `command` block): an optional `command.trustAnchor`.
- The AUXP crate: `sign`, `verify` and `trust_anchor` helpers with JCS, so Command and Core share one implementation, and fixtures in `fixtures/`. Its enrollment module (`TOKEN_PREFIX`, `token_instance`) and the provisioning validation, which accepts only `auxe1_` today, learn `auxe2_`, and the fixture test that pins the token pattern changes with them.
- README, capability section: `command.signatures.v1`, as for the other proposed capabilities.

### What a node does

- **Valid signature:** act as today.
- **Missing, invalid, unknown key, expired, wrong node or organization:** refuse with error `command_signature_invalid`. Do not act. Record it in the node's audit log, and report it to Command, which shows it in the Office. A burst of these is a signal that something between Command and the node is tampering.
- **Migration.** For a node that has the capability but a Command that does not sign yet (an older Command), the connection simply does not negotiate it, and commands are accepted as today. Once Command and node both have it, an unsigned command is refused. A node policy setting can require the capability, so the connection is refused if Command does not accept it.
- **No downgrade.** The hello result that carries `acceptedCapabilities` is not signed, so a proxy could remove `command.signatures.v1` from it. A node that holds a command-signing key therefore requires the capability whatever the hello result says.
- **Held commands.** A command the node holds for a local decision is checked when it arrives. It is not checked again against `expiresAt` when the user approves it later.

### Post-quantum

Ed25519 now. A hybrid composite signature, ML-DSA-65 (FIPS 204) together with Ed25519, follows:
- it uses the construction of RFC 10073 (Composite ML-DSA, November 2026), `id-MLDSA65-Ed25519-SHA512`: both components sign the same message representative, the signature is the ML-DSA signature followed by the Ed25519 signature, and both must verify. RFC 10073 is written for X.509 but allows raw use of its keys and signatures;
- `alg` names the composite;
- the composite key is a **new** key pair, ML-DSA and Ed25519 components both: RFC 10073 (section 3.1) forbids reusing a component key outside the composite, so the current Ed25519 key is not reused;
- it is announced by a planned rotation, and new tokens carry the new anchor, so nodes do not re-enroll.

The parts exist: aws-lc-rs 1.19, which Command and Core already use, signs and verifies ML-DSA-65. OpenBao `transit` offers `mldsa-65` keys, but it signs with an empty context, while RFC 10073 signs the ML-DSA component with the algorithm's label as context. Through `transit`, Command computes the ML-DSA message representative (mu) itself and asks for `hash_algorithm=mldsa-mu` with `prehashed=true`. What remains is the composite construction, a small amount of code over these primitives, and test vectors.

A forged command would need a quantum computer at the time it is sent, so this follows the post-quantum key exchange already in place rather than precedes it.

### The other direction

Node events are not signed by this ADR. With ADR 0031, every node has a key of its own. Signing events with it (`event.signatures.v1`) would let Command prove later which node reported what. It is a separate decision, on the same format.

## Consequences

**Easier:**
- A compromised proxy, load balancer or network hop can read traffic it decrypts, but can no longer forge or alter a command on its way to a node, nor hand a node a key of its own at enrollment.
- **What it does not cover.** A proxy that is also in front of the Office and the API sees operators' session cookies and service tokens. With them it can ask Command for commands that Command then signs (`/v1/nodes/{id}/command`, missions, approvals). Signatures protect the path to the node and stored commands, not operator sessions that cross the proxy. Those commands are audited under the operator's identity; protecting the sessions is the job of OIDC, short sessions and the Office's own TLS.
- Stored commands carry proof of origin for audits.
- The format and helpers are reused for node event signatures and for the composite post-quantum signature.

**Harder:**
- Command has one more key: the operator creates it, backs it up and rotates it, optionally through OpenBao.
- Tokens get longer (`auxe2_`, about 156 characters). The operator must take the anchor from the host, not from the Office, and nodes enrolled before the key existed must re-enroll or be confirmed for the full guarantee.
- A rotation invalidates pending tokens issued under retired material.
- A compromised signing key means re-enrolling every node.
- Nodes keep a durable record of `commandId`s for the resend window, and must keep time.
- Every command costs one signature at Command and one verification at the node. Both are cheap with Ed25519. The composite adds 3,373 bytes per command (3,309 for ML-DSA-65 and 64 for Ed25519), about 4.5 KB once base64url-encoded.
- JCS must be implemented the same way on both sides: the shared AUXP helpers and fixtures in `fixtures/` cover it.

## Alternatives considered

- **Rely on mTLS alone.** It authenticates the connection, not the command, and does not survive a terminating proxy or storage.
- **Deliver the key at enrollment without an anchor.** Simpler tokens, but a proxy at enrollment time owns the node for good.
- **Require enrollment to reach Command's own TLS, and nothing else.** It works where the operator controls the path, but the node can not check it; the anchor makes the guarantee checkable by the node. Both are recommended together.
- **JWS (compact or JSON serialization).** It is standard, but it changes the envelope's shape or duplicates its content. A detached JCS signature keeps the envelope readable and its schemas intact.
- **HMAC with a per-node shared key.** Every node would hold a key that can forge commands to itself, and Command would keep each node's key in usable form. Asymmetric signatures avoid both.
- **Sign over the exact bytes received, with no canonical form.** That works over one transport, but breaks when a message is re-encoded (stored, replayed, sent over the HTTP fallback).

## Open questions

- An offline recovery key, kept by the operator, that can authorize replacing a compromised signing key without re-enrolling every node. It adds a key ceremony; re-enrolling may be enough for the deployments we expect.
- Whether `run.start` should also carry a hash of the definition version it was started under, so a node can check what it runs against what was published.
- The composite signature's exact encoding. *Settled by evidence:* RFC 10073 (Proposed Standard, November 2026) defines `id-MLDSA65-Ed25519-SHA512`, the message representative (`"CompositeAlgorithmSignatures2025"`, the algorithm's label, an optional context of up to 255 bytes, and the SHA-512 of the message), and the signature as the concatenation of the two component signatures. It does not give strong unforgeability (SUF-CMA); that is acceptable here, because replays are stopped by `commandId` and `expiresAt`, not by the signature bytes. *Recommendation:* use RFC 10073 unchanged, with a fixed AUXP context string (for example `auxp-command-v1`), `alg` set to `COMPSIG-MLDSA65-Ed25519-SHA512`, and the RFC's test vectors plus AUXP fixtures.

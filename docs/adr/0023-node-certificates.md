# ADR 0023: Nodes get their certificates from Command over AUXP

- **Status:** Proposed
- **Date:** 2026-12-14
- **Issue:** agentux ADR 0031, node identity with mTLS (`docs/adr/0031-node-identity-with-mtls.md` in agentux-os/agentux), which leaves "the exact AUXP messages and schemas" to this repository; with [ADR 0022](0022-signed-commands.md), signed commands

## Context

agentux ADR 0031 has each node prove who it is with a TLS client certificate instead of its bearer credential (`auxn1_`). Command is the certificate authority for its nodes, with the node CA that [ADR 0022](0022-signed-commands.md) already puts in the enrollment answer and in `node.keys`. The ADR decides:
- the identity: a SAN URI, `agentux://<instance-id>/<organization>/<node-id>`;
- a 30-day lifetime;
- renewal over the node's authenticated connection when a third of the lifetime is left, with a new key each time;
- that Command records each node's current certificate and accepts only it, plus the previous one while a renewal completes.

It leaves the messages to this repository:
- how a node asks for its first certificate, at enrollment or, when it enrolled before, on its connection;
- how it renews it;
- what the answers carry and how a refusal reads.

## Decision

### A capability

`node.certificates.v1`. A node that can hold a key and present a certificate offers it in `node.hello`. Command accepts it only when it holds its node CA key. Where it is not negotiated, nothing below applies, and nodes authenticate with their bearer credential as before.

### The certificate request

A PKCS#10 certificate signing request (RFC 2986), DER, base64url without padding, in a field named `certificateRequest`:
- **The key.** ECDSA P-256 (a TPM's key, agentux ADR 0031) or Ed25519 (a file key).
- **Proof of possession.** Command checks the request's self-signature, which proves the node holds the key.
- **What Command takes from it.** Only the public key. It ignores the request's subject and extensions, and writes the certificate's identity itself, from the node it authenticated or enrolled.
- **Size.** At most 8192 characters.

### The certificate

- **Encoding.** DER, base64url without padding, in a field named `certificate`, with `certificateNotAfter` (RFC 3339) beside it.
- **Signer.** Command's node CA. The CA certificate is the one the node holds from the enrollment answer or `node.keys` (`caCertificates`).
- **Identity.** One SAN URI, `agentux://<instanceId>/<organizationId>/<nodeId>`, and nothing else is identity. `auxp::certificate::node_uri` builds it and `parse_node_uri` reads it back.
- **Lifetime.** 30 days (`LIFETIME`).
- **Extended key usage.** `clientAuth`.

### At enrollment

`POST /v1/enroll` (the `redemption`) takes an optional `certificateRequest`:
- A Command with its CA signs it and returns `certificate` and `certificateNotAfter` in `enrolled`, with the trust material of ADR 0022.
- A request that does not verify refuses the enrollment (400, `certificate_request_invalid`) without spending the token.
- A Command without a CA ignores the field, and the node keeps its bearer credential.

`nodeSecret` is still returned. Nodes need it until `nodeAuthentication: certificate` (agentux ADR 0031, migration) refuses it.

### `node.certificate.renew`

A node → Command request: a third kind of node request, beside `node.hello` and `node.heartbeat`.
- **How it is sent.** On `POST /v1/protocol/messages`, like `node.hello`, and only with the capability negotiated.
- **Params.** The base params and `certificateRequest`.
- **Result.** `{ certificate, certificateNotAfter }`.

When it is sent:
- **First certificate.** A node enrolled before it had a key sends it once, authenticated with its bearer credential, as soon as the capability is negotiated.
- **Renewal.** A node with a certificate sends it, authenticated with that certificate, once a third of the lifetime is left (`renewal_due`).

Before sending, the node writes the new key and the request durably. It keeps sending the **same request** until it has a certificate for it. Command answers a request equal to the node's pending one with the same certificate, so a retry after a lost answer does not issue a second one (agentux ADR 0031).

Command refuses with a JSON-RPC error (`-32602`) whose `message` and `data.reason` are:
- `certificate_request_invalid`: the request does not parse, does not verify, or uses another key type;
- `certificate_renewal_refused`: Command will not issue to this connection. For example:
  - a request other than the pending one, presented with the previous certificate (agentux ADR 0031 records it in the audit trail);
  - a node that is revoked or unapproved.

A refusal issues nothing. The node keeps its current certificate and tries again later.

### What does not change

- `node.hello` and `node.heartbeat` are unchanged.
- The commands connection (`/v1/protocol/connect`) is unchanged.
- How Command authenticates a connection, a certificate or a bearer credential, is the transport's concern (agentux ADR 0031), not a message's.

## Consequences

- A node gets and renews its certificate without a new endpoint: enrollment and the message endpoint it already uses.
- A node enrolled before Command had a CA moves to a certificate without re-enrolling.
- A node that renews must keep the key and the request durably until the answer arrives. Otherwise a lost answer leaves it with a certificate for a key it no longer has.
- Readers that do not know `certificateRequest`, `certificate` or `certificateNotAfter` ignore them, as for every field added in v1.

## Alternatives considered

- **A separate renewal endpoint** (`POST /v1/nodes/certificate`). It would need its own authentication, and the message endpoint already authenticates nodes and validates messages.
- **Renewal as a Command → node command.** Command would have to know when each node needs one. The node knows its certificate's expiry, holds the key, and must write it down before asking.
- **The node chooses its identity in the request's subject.** Command would have to compare it with the authenticated node anyway. Writing the identity itself leaves nothing to compare.
- **PEM instead of DER base64url.** Every other binary field of AUXP is base64url without padding (`caCertificates`, `signature.value`).

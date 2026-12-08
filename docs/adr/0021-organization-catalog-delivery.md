# ADR 0021: Organization tool catalogs and policies on nodes

- **Status:** Proposed
- **Date:** 2026-12-08
- **Issue:** [agentux-protocol#23](https://github.com/agentux-os/agentux-protocol/issues/23)

## Context

An organization wants every node it enrolls to offer the same tools and follow
the same rules:
- the MCP servers, skills and instructions of the Core tool catalog
  (agentux-core#68);
- defaults for the node policy that decides what Command may do on the node;
- defaults for the tool permissions agents work under.

Today each machine is configured by hand (agentux-command#57).

Core already reads a machine-level catalog layer, `/etc/agentux/tools.yaml`,
below the user's and the project's, and the node policy
`/etc/agentux/node-policy.yaml`. What is missing is a way for Command to
deliver an organization's version of these over the authenticated node
connection, learn what each node applied, and do so without the following:
- sending credentials;
- letting a remote organization loosen what the machine's own administrator
  restricted;
- letting an older message undo a newer one.

## Decision

Add optional capability `organization.catalog.v1` and the Command-to-node
command `catalog.apply`. The capability depends on no other extension. A node
offers it in `node.hello.capabilities`; Command sends `catalog.apply` only to a
node whose connection accepted it. The AUXP crate's negotiated validation
entry point rejects `catalog.apply` otherwise.

### The bundle

An organization's catalog and policies travel as one **bundle**: a JSON
document defined by `schemas/v1/organization-catalog.schema.json#/$defs/bundle`.

- **Fields:**
  - `schemaVersion: "v1"`;
  - the `organizationId` that owns it;
  - its `catalogVersion`, a positive integer that Command assigns when the
    organization publishes a version.
- **Optional sections:**
  - `tools`: `mcp`, `skills` and `instructions` entries in the Core catalog
    format;
  - `nodePolicy`: `commands`, a decision per AUXP command method;
  - `permissions`: a default access and one per ACP tool category, plus the
    same rules per role.

  A section the bundle omits means the organization sets nothing there. The
  node removes what an earlier bundle set in that section.
- **Restrictions in the bundle:**
  - Skills come only from a Git repository pinned to a full commit id and a
    tree digest. A bundle cannot name a path on the node.
  - `nodePolicy` cannot name `catalog.apply`. Whether a node takes the
    organization's bundles is decided only by the node's own policy, so an
    organization cannot lock itself out or in.
- **Secrets are references:** an environment variable or HTTP header of an
  MCP server is either a plain value or `{ "secret": "NAME" }`. The node
  resolves `NAME` locally, through its secret service or system credentials,
  when a session starts. Command never puts a credential value in a bundle,
  and a node never sends a resolved value back in any AUXP message.

### `catalog.apply`

- **Params:**
  - `commandId`;
  - `applyRevision`, a positive integer;
  - `catalogVersion`;
  - `sha256`, the lowercase hex SHA-256 of `content`;
  - `content`, the bundle as JSON text of at most 262 144 UTF-8 bytes.

  The digest is over the exact bytes Command sends, so both sides agree on it
  without a canonical JSON form. The node verifies the digest and parses and
  validates the bundle before it changes anything. The bundle's
  `organizationId` and `catalogVersion` must equal the connection's
  organization and the param.
- **Revisions:** `applyRevision` is Command's per-organization, per-node
  delivery counter.
  - A node applies a revision greater than the one it last applied.
  - It answers a repeat of its current revision with the same digest as
    `unchanged`.
  - It refuses a lower revision, or its current revision with another digest,
    as `catalog_stale`.
  - A rollback is a new, higher revision that carries an earlier
    `catalogVersion`. History never runs backwards on the wire.
- **Atomic, durable application:** the node writes the organization layer of
  its machine-level sources and records the applied revision, version and
  digest. A crash leaves either the previous bundle or the new one in force,
  never a mix. Entries a user or project added keep working as the Core
  catalog's layering defines. The bundle's entries marked `locked` cannot be
  replaced by them.
- **Default node policy:** `confirm`. A bundle can add tools that run code on
  the machine, so by default someone at the node accepts it, as with
  `preferences.set`. A node's policy can make it `allow` or `deny`. A held
  apply follows the existing `command.denied` /
  `awaiting_local_confirmation` and `command.completed` flow, and its
  `command.completed` result is the apply result.

### The stricter rule wins

- **Node policy:** the effective decision for a command method is the
  stricter of the node's own policy file and the bundle's `nodePolicy`.
  `deny` is stricter than `confirm`, which is stricter than `allow`.
- **Tool permissions:** the bundle's `permissions` are a floor. For each
  category, with and without a role, the effective access is the stricter of
  the organization's rule and the project's. `deny` is stricter than `ask`,
  which is stricter than `allow`.
- **Reporting overrides:** whenever the node's own rule overrides the
  organization's, the apply result lists it in `conflicts` with:
  - the section;
  - the method or category;
  - both decisions;
  - the effective one.

  Command shows the list; it is not an error.

### Result and failures

- **The result** carries:
  - `organizationId`;
  - `applyRevision`;
  - `catalogVersion`;
  - `sha256`;
  - `status` (`applied` or `unchanged`);
  - `conflicts`.
- **Failures** are a JSON-RPC error whose `error.data` holds `code`,
  `applyRevision` and `retryable`:

  | Code | Meaning | Retryable |
  |---|---|---|
  | `catalog_invalid` | The bundle fails the schema or a rule above | no |
  | `catalog_digest_mismatch` | `content` does not hash to `sha256` | no |
  | `catalog_stale` | The revision is not newer than the applied one | no |
  | `catalog_unavailable` | The node cannot apply it now, for example its daemon is down | yes |

  The previous bundle stays in force after any failure.

### What a node has applied

A node that offers the capability adds `appliedCatalog` to `node.hello`, with
`organizationId`, `applyRevision`, `catalogVersion` and `sha256`. It omits
`appliedCatalog` when it holds no bundle. Command learns each node's state at
every connection without a separate query, and sends a newer revision to a
node that is behind.

## Alternatives considered

1. **Push the bundle as files with `preferences.set`.** This reuses an
   existing command. But it would mix machine-wide tools and policy into user
   preferences, with no revision, digest, precedence or conflict report.
   Rejected.
2. **Let the node pull the bundle from Command over HTTPS.** This needs a
   second authenticated channel and credentials on the node for it. The
   command connection is already authenticated and scoped. Rejected.
3. **Make the organization's rules authoritative.** Simpler to reason about
   centrally, but a machine's administrator could no longer restrict what a
   remote organization lets agents do on that machine. Rejected in favor of
   the stricter rule.

## Consequences

- **Core** implements `catalog.apply` in the gateway, adds the organization
  layer to its machine-level catalog, node policy and permission resolution,
  and reports `appliedCatalog` in `node.hello`.
- **Command** versions, reviews and audits organization catalogs, assigns them
  to nodes, sends `catalog.apply` only to nodes that accepted the capability,
  and shows per node the revision that is applied, pending or failed, with its
  conflicts.
- **Older peers** keep their current behavior. Nodes without the capability
  are reported as such and receive nothing.

## Decision record

Proposed. It becomes binding once the Protocol owner accepts it.

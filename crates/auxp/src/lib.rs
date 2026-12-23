//! AUXP v1, the AgentUX Protocol between AgentUX Command and AgentUX nodes,
//! for Rust: the node gateway (agentux-core) and the Command server
//! (agentux-command) both build on it, so they cannot drift apart.
//!
//! The JSON Schemas and fixtures in this repository are the contract; this
//! crate is tested against them.
//!
//! - [`methods`]: every method, who sends it, and the params it requires.
//! - [`validate`]: checks a message against the contract.
//! - [`Params`]: the params Command reads from node messages.
//! - [`codes`]: JSON-RPC error codes, including a node's policy answers.
//! - [`policy`]: what a node does with each command by default.
//! - [`enrollment`]: enrollment tokens, node credentials, instance ids.
//! - [`provision`]: the provision file `aux provision` reads and Command
//!   hands out with tokens.
//! - [`signature`]: signed commands (ADR 0022): canonical JSON, signing,
//!   verification and the trust anchor.
//! - [`certificate`]: node certificates (ADR 0023): the capability, the
//!   identity URI and when to renew.
//! - [`schemas`]: the JSON Schemas themselves, for contract tests.

pub mod activity;
pub mod artifact;
pub mod catalog;
pub mod certificate;
pub mod codes;
pub mod enrollment;
pub mod intake;
pub mod methods;
pub mod node;
pub mod policy;
pub mod provision;
pub mod replay;
pub mod schemas;
pub mod signature;
pub mod snapshot;

mod message;

pub use message::{AgentIsolation, Params, validate, validate_with_capabilities};

/// The protocol version every message carries in `protocolVersion`.
pub const PROTOCOL_VERSION: &str = "v1";

/// The HTTP header with which Command names its instance on the command
/// connection; nodes compare it with the instance they enrolled with.
pub const INSTANCE_HEADER: &str = "x-agentux-command-instance";

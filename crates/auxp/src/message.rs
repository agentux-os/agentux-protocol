//! Checking AUXP messages, and the params Command reads from them.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::PROTOCOL_VERSION;
use crate::methods::{self, BASE_PARAMS, Kind};
use crate::node::{NodeAlertEvent, NodeState};

/// Params no message may carry: provider credentials stay on the node.
const CREDENTIAL_PARAMS: &[&str] = &["apiKey", "providerToken"];

/// Checks `message` against AUXP v1: the JSON-RPC envelope, a known method,
/// the identity every message carries, the params the method requires, no
/// provider credentials, and the shape of what Command relies on (a
/// positive event sequence, the hello's capabilities, the agent lists of
/// `harness.status` and `harness.limits_changed`).
pub fn validate(message: &Value) -> Result<(), String> {
    if message.get("jsonrpc").and_then(Value::as_str) != Some("2.0") {
        return Err("jsonrpc must be 2.0".into());
    }
    let method = message.get("method").and_then(Value::as_str).unwrap_or("");
    if method.is_empty() {
        return Err("method is required".into());
    }
    let Some(params) = message.get("params").and_then(Value::as_object) else {
        return Err("params must be an object".into());
    };
    let text = |name: &str| params.get(name).and_then(Value::as_str).unwrap_or("");
    for name in BASE_PARAMS {
        if text(name).is_empty() {
            return Err(format!("{name} is required"));
        }
    }
    if text("protocolVersion") != PROTOCOL_VERSION {
        return Err(format!(
            "unsupported protocol version {:?}",
            text("protocolVersion")
        ));
    }
    if let Err(e) = text("occurredAt").parse::<jiff::Timestamp>() {
        return Err(format!("occurredAt must be RFC3339: {e}"));
    }
    if let Some(isolation) = params.get("agentIsolation") {
        validate_agent_isolation(method, isolation)?;
    }
    if CREDENTIAL_PARAMS
        .iter()
        .any(|name| params.contains_key(*name))
    {
        return Err("provider credentials are not protocol payloads".into());
    }
    if params
        .get("activity")
        .is_some_and(contains_forbidden_activity_key)
    {
        return Err(
            "private reasoning, credentials and unrestricted tool input are not activity payloads"
                .into(),
        );
    }
    let Some(kind) = methods::kind(method) else {
        return Err(format!("unsupported AUXP method {method:?}"));
    };
    for name in methods::required_params(method).unwrap_or_default() {
        if params.get(*name).is_none_or(Value::is_null) {
            return Err(format!("{method} requires {name}"));
        }
    }
    // A signed command's two fields (ADR 0022). Whether a command must be
    // signed depends on what was negotiated: see
    // `validate_with_capabilities`.
    if let Some(signature) = params.get("signature") {
        if kind != Kind::Command {
            return Err("only commands to a node are signed".into());
        }
        let signature: crate::signature::Signature = serde_json::from_value(signature.clone())
            .map_err(|e| format!("invalid signature: {e}"))?;
        if signature.alg.is_empty() || signature.key_id.is_empty() || signature.value.is_empty() {
            return Err("signature needs alg, keyId and value".into());
        }
    }
    if let Some(expires_at) = params.get("expiresAt") {
        if kind != Kind::Command {
            return Err("only commands to a node expire".into());
        }
        expires_at
            .as_str()
            .unwrap_or_default()
            .parse::<jiff::Timestamp>()
            .map_err(|e| format!("expiresAt must be RFC3339: {e}"))?;
    }
    if method == "execution.activity" {
        let activity: crate::activity::Activity =
            serde_json::from_value(params["activity"].clone())
                .map_err(|e| format!("invalid execution activity: {e}"))?;
        activity.validate()?;
    }
    match method {
        "node.status_changed" => {
            let node: NodeState =
                serde_json::from_value(params.get("node").cloned().unwrap_or(Value::Null))
                    .map_err(|error| format!("invalid node status payload: {error}"))?;
            node.validate(text("nodeId"))?;
            validate_capacity(&node.capacity)?;
        }
        "node.alert" => {
            let alert: NodeAlertEvent =
                serde_json::from_value(params.get("alert").cloned().unwrap_or(Value::Null))
                    .map_err(|error| format!("invalid node alert payload: {error}"))?;
            alert.validate()?;
        }
        "node.certificate.renew" => {
            if params.contains_key("eventId") || params.contains_key("sequence") {
                return Err("node.certificate.renew must not carry eventId or sequence".into());
            }
            crate::certificate::check_request_shape(text("certificateRequest"))?;
        }
        "node.heartbeat" => {
            if params.contains_key("eventId") || params.contains_key("sequence") {
                return Err("node.heartbeat must not carry eventId or sequence".into());
            }
            if !matches!(text("status"), "ready" | "draining" | "error") {
                return Err("node.heartbeat status must be ready, draining, or error".into());
            }
            let Some(capacity) = params.get("capacity").filter(|c| c.is_object()) else {
                return Err("node.heartbeat capacity must be an object".into());
            };
            validate_capacity(capacity)?;
        }
        _ => {}
    }
    let non_empty_list = |name: &str| {
        params
            .get(name)
            .and_then(Value::as_array)
            .is_some_and(|a| !a.is_empty())
    };
    match method {
        "node.hello" => {
            if !non_empty_list("capabilities")
                || text("agentuxVersion").is_empty()
                || !non_empty_list("supportedProtocolVersions")
            {
                return Err("node.hello requires capabilities, agentuxVersion and supportedProtocolVersions".into());
            }
            let speaks_v1 =
                params["supportedProtocolVersions"]
                    .as_array()
                    .is_some_and(|versions| {
                        versions
                            .iter()
                            .any(|v| v.as_str() == Some(PROTOCOL_VERSION))
                    });
            if !speaks_v1 {
                return Err(format!(
                    "node.hello: the node does not support {PROTOCOL_VERSION}"
                ));
            }
            if let Some(node_kind) = params.get("nodeKind")
                && !matches!(
                    node_kind.as_str(),
                    Some("workstation" | "autonomous_container")
                )
            {
                return Err(
                    "node.hello nodeKind must be workstation or autonomous_container".into(),
                );
            }
            if let Some(auto_approve) = params.get("autoApprovePermissions")
                && !auto_approve.is_boolean()
            {
                return Err("node.hello autoApprovePermissions must be a boolean".into());
            }
            if let Some(applied) = params.get("appliedCatalog") {
                let applied: crate::catalog::Applied = serde_json::from_value(applied.clone())
                    .map_err(|error| format!("invalid appliedCatalog: {error}"))?;
                if applied.organization_id != text("organizationId")
                    || applied.apply_revision == 0
                    || applied.catalog_version == 0
                    || applied.sha256.len() != 64
                    || !applied
                        .sha256
                        .bytes()
                        .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
                {
                    return Err(
                        "appliedCatalog must name this organization, positive revisions and a lowercase SHA-256"
                            .into(),
                    );
                }
            }
        }
        "node.heartbeat" if text("status").is_empty() => {
            return Err("node.heartbeat requires status and capacity".into());
        }
        "node.resume" => {
            if params
                .get("lastAcknowledgedSequence")
                .and_then(Value::as_i64)
                .is_none_or(|s| s < 0)
            {
                return Err("lastAcknowledgedSequence must be a non-negative integer".into());
            }
        }
        "node.events.ack" => {
            if params
                .get("throughSequence")
                .and_then(Value::as_i64)
                .is_none_or(|s| s < 0)
            {
                return Err("throughSequence must be a non-negative integer".into());
            }
            match text("acknowledgementType") {
                "" | "events" if params.get("checkpointId").is_none() => {}
                "snapshot_checkpoint"
                    if !text("checkpointId").is_empty()
                        && text("checkpointId").chars().count() <= 128 => {}
                _ => return Err("node.events.ack checkpoint binding is invalid".into()),
            }
        }
        "node.snapshot" => {
            if params
                .get("requestedAfterSequence")
                .and_then(Value::as_i64)
                .is_none_or(|s| s < 0)
            {
                return Err("requestedAfterSequence must be a non-negative integer".into());
            }
            if params
                .get("pageSize")
                .and_then(Value::as_i64)
                .is_none_or(|s| !(1..=100).contains(&s))
            {
                return Err("pageSize must be between 1 and 100".into());
            }
            if text("checkpointId").is_empty() || text("checkpointId").chars().count() > 128 {
                return Err("checkpointId must be at most 128 characters".into());
            }
        }
        "node.keys" => {
            let trust = crate::signature::TrustMaterial {
                ca_certificates: serde_json::from_value(params["caCertificates"].clone())
                    .map_err(|e| format!("node.keys caCertificates: {e}"))?,
                command_keys: serde_json::from_value(params["commandKeys"].clone())
                    .map_err(|e| format!("node.keys commandKeys: {e}"))?,
            };
            trust.check().map_err(|e| format!("node.keys: {e}"))?;
        }
        "catalog.apply" => {
            let positive = |name: &str| {
                params
                    .get(name)
                    .and_then(Value::as_u64)
                    .is_some_and(|n| n >= 1)
            };
            if !positive("applyRevision") || !positive("catalogVersion") {
                return Err(
                    "catalog.apply applyRevision and catalogVersion must be positive integers"
                        .into(),
                );
            }
            let digest = text("sha256");
            if digest.len() != 64
                || !digest
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
            {
                return Err("catalog.apply sha256 must be lowercase hexadecimal".into());
            }
            let content = text("content");
            if content.is_empty() || content.len() > crate::catalog::MAX_CONTENT_BYTES {
                return Err("catalog.apply content must be 1..=262144 bytes of JSON text".into());
            }
            // The digest, the bundle and its organization and version: what
            // every node checks before it changes anything (ADR 0021).
            crate::catalog::validate_apply(
                &Value::Object(params.clone()),
                text("organizationId"),
                None,
            )
            .map_err(|failure| format!("catalog.apply: {}", failure.message))?;
        }
        "artifact.get" => {
            let offset = params.get("offset").and_then(Value::as_i64);
            let max_bytes = params.get("maxBytes").and_then(Value::as_i64);
            let digest = text("sha256");
            if text("artifactId").is_empty() || text("artifactId").chars().count() > 128 {
                return Err("artifact.get artifactId must contain 1..=128 characters".into());
            }
            if digest.len() != 64
                || !digest
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
            {
                return Err("artifact.get sha256 must be lowercase hexadecimal".into());
            }
            if offset.is_none_or(|n| !(0..=25 * 1024 * 1024).contains(&n)) {
                return Err("artifact.get offset must be between 0 and 25 MiB".into());
            }
            if max_bytes.is_none_or(|n| !(1..=256 * 1024).contains(&n)) {
                return Err("artifact.get maxBytes must be between 1 and 256 KiB".into());
            }
        }
        "harness.status" if params.get("harnesses").is_none_or(Value::is_null) => {
            return Err("harness.status requires harnesses".into());
        }
        "intake.draft" => {
            let parsed: crate::intake::DraftParams =
                serde_json::from_value(Value::Object(params.clone()))
                    .map_err(|e| format!("intake.draft: {e}"))?;
            crate::intake::validate_params(&parsed)?;
        }
        "harness.limits_changed" if params.get("limits").is_none_or(Value::is_null) => {
            return Err("harness.limits_changed requires limits".into());
        }
        _ => {}
    }
    if kind == Kind::Event
        && (text("eventId").is_empty()
            || params
                .get("sequence")
                .and_then(Value::as_i64)
                .is_none_or(|s| s < 1))
    {
        return Err(format!("{method} requires eventId and a positive sequence"));
    }
    Ok(())
}

/// Validate a message with the capabilities accepted for this connection.
/// Optional artifact lifecycle messages must pass this check at dispatch;
/// `validate` alone only checks their wire shape.
fn validate_capacity(capacity: &Value) -> Result<(), String> {
    if let Some(max) = capacity.get("maxActiveRuns")
        && max.as_u64().is_none_or(|n| n < 1)
    {
        return Err("capacity.maxActiveRuns must be an integer >= 1".into());
    }
    Ok(())
}

pub fn validate_with_capabilities(message: &Value, accepted: &[&str]) -> Result<(), String> {
    validate(message)?;
    let method = message.get("method").and_then(Value::as_str).unwrap_or("");
    let removes_artifact = method == "execution.activity"
        && message
            .pointer("/params/activity/type")
            .and_then(Value::as_str)
            == Some("artifact_removed");
    let signed = accepted.contains(&crate::signature::CAPABILITY);
    if method == "node.keys" && !signed {
        return Err(format!(
            "node.keys requires negotiated capability {}",
            crate::signature::CAPABILITY
        ));
    }
    if signed && methods::is_command(method) {
        let params = &message["params"];
        if params.get("signature").is_none() || params.get("expiresAt").is_none() {
            return Err(format!(
                "with {} negotiated, {method} must carry signature and expiresAt",
                crate::signature::CAPABILITY
            ));
        }
    }
    if method == crate::certificate::RENEW && !accepted.contains(&crate::certificate::CAPABILITY) {
        return Err(format!(
            "{method} requires negotiated capability {}",
            crate::certificate::CAPABILITY
        ));
    }
    if method == "catalog.apply" && !accepted.contains(&crate::catalog::CAPABILITY) {
        return Err(format!(
            "catalog.apply requires negotiated capability {}",
            crate::catalog::CAPABILITY
        ));
    }
    if method == crate::intake::METHOD && !accepted.contains(&crate::intake::CAPABILITY) {
        return Err(format!(
            "{method} requires negotiated capability {}",
            crate::intake::CAPABILITY
        ));
    }
    if method == "artifact.get" || removes_artifact {
        for capability in [
            "artifact.lifecycle.v1",
            "execution.activity.v1",
            "node.event_replay.v1",
            "node.snapshot_checkpoint.v1",
        ] {
            if !accepted.contains(&capability) {
                return Err(format!(
                    "{method} requires negotiated capability {capability}"
                ));
            }
        }
    }
    Ok(())
}

fn validate_agent_isolation(method: &str, value: &Value) -> Result<(), String> {
    if !matches!(method, "run.updated" | "run.completed" | "run.failed") {
        return Err(
            "agentIsolation is only valid on run.updated, run.completed and run.failed".into(),
        );
    }
    let Some(object) = value.as_object() else {
        return Err("agentIsolation must be an object".into());
    };
    if object
        .keys()
        .any(|key| !matches!(key.as_str(), "mode" | "network" | "source"))
    {
        return Err("agentIsolation contains an unknown field".into());
    }
    let mode = object.get("mode").and_then(Value::as_str).unwrap_or("");
    if !matches!(mode, "none" | "bubblewrap") {
        return Err("agentIsolation.mode must be none or bubblewrap".into());
    }
    let source = object.get("source").and_then(Value::as_str).unwrap_or("");
    if !matches!(source, "project" | "node-policy" | "command" | "default") {
        return Err("agentIsolation.source is invalid".into());
    }
    match (mode, object.get("network")) {
        ("bubblewrap", Some(Value::String(network)))
            if matches!(network.as_str(), "outbound" | "none") => {}
        ("bubblewrap", _) => {
            return Err("bubblewrap agentIsolation requires a valid network mode".into());
        }
        ("none", None) => {}
        ("none", Some(_)) => return Err("host agentIsolation must not include network".into()),
        _ => unreachable!("mode was validated above"),
    }
    Ok(())
}

fn contains_forbidden_activity_key(value: &Value) -> bool {
    match value {
        Value::Object(map) => map.iter().any(|(key, child)| {
            matches!(
                key.as_str(),
                "chainOfThought"
                    | "chain_of_thought"
                    | "privateChainOfThought"
                    | "reasoning"
                    | "privateReasoning"
                    | "apiKey"
                    | "providerToken"
                    | "credentials"
                    | "toolInput"
                    | "rawToolInput"
                    | "rawInput"
                    | "toolOutput"
            ) || contains_forbidden_activity_key(child)
        }),
        Value::Array(items) => items.iter().any(contains_forbidden_activity_key),
        _ => false,
    }
}

/// The params of a node's message, as Command reads them. Fields a message
/// does not carry are empty.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Params {
    pub protocol_version: String,
    pub organization_id: String,
    pub node_id: String,
    pub message_id: String,
    pub occurred_at: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub command_id: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub event_id: String,
    #[serde(skip_serializing_if = "is_zero")]
    pub sequence: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_acknowledged_sequence: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub through_sequence: Option<i64>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub checkpoint_id: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub acknowledgement_type: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub requested_after_sequence: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub page_size: Option<i64>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub page_token: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub run_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agent_isolation: Option<AgentIsolation>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub capabilities: Vec<String>,
    #[serde(rename = "agentuxVersion", skip_serializing_if = "String::is_empty")]
    pub agentux_version: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub supported_protocol_versions: Vec<String>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub node: Option<NodeState>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub capacity: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub alert: Option<NodeAlertEvent>,
    /// The node's agent CLIs (`harness.status`), as it sent them.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub harnesses: Option<Value>,
    /// The usage limits in force (`harness.limits_changed`), as sent.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub limits: Option<Value>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub request_id: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub state: String,
}

/// Effective agent-session isolation reported after a run opens a session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AgentIsolation {
    pub mode: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub network: Option<String>,
    pub source: String,
}

fn is_zero(n: &i64) -> bool {
    *n == 0
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn message(method: &str, extra: Value) -> Value {
        let mut params = json!({
            "protocolVersion": "v1", "organizationId": "org-1", "nodeId": "node-1",
            "messageId": "msg-1", "occurredAt": "2026-10-15T12:00:00Z",
        });
        params
            .as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        json!({"jsonrpc": "2.0", "method": method, "params": params})
    }

    #[test]
    fn artifact_lifecycle_requires_all_dependent_capabilities() {
        let request = message(
            "artifact.get",
            json!({"commandId":"c1","artifactId":"a1","sha256":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","offset":0,"maxBytes":1}),
        );
        assert!(validate(&request).is_ok());
        assert!(validate_with_capabilities(&request, &["artifact.lifecycle.v1"]).is_err());
        assert!(
            validate_with_capabilities(
                &request,
                &[
                    "artifact.lifecycle.v1",
                    "execution.activity.v1",
                    "node.event_replay.v1",
                    "node.snapshot_checkpoint.v1"
                ]
            )
            .is_ok()
        );
    }

    #[test]
    fn catalog_apply_is_bounded_and_needs_its_capability() {
        let content = r#"{"schemaVersion":"v1","organizationId":"org-1","catalogVersion":1}"#;
        let request = |extra: Value| {
            let mut params = json!({"commandId":"c1","applyRevision":1,"catalogVersion":1,
                "sha256": crate::catalog::digest(content), "content": content});
            params
                .as_object_mut()
                .unwrap()
                .extend(extra.as_object().unwrap().clone());
            message("catalog.apply", params)
        };
        assert!(validate(&request(json!({}))).is_ok());
        assert!(validate_with_capabilities(&request(json!({})), &[]).is_err());
        assert!(
            validate_with_capabilities(&request(json!({})), &["organization.catalog.v1"]).is_ok()
        );
        assert!(validate(&request(json!({"applyRevision": 0}))).is_err());
        assert!(validate(&request(json!({"sha256": "A".repeat(64)}))).is_err());
        assert!(validate(&request(json!({"content": "x".repeat(262_145)}))).is_err());
    }

    #[test]
    fn intake_draft_is_bounded_and_needs_its_capability() {
        let request = |extra: Value| {
            let mut params = json!({
                "commandId": "c1",
                "goal": "Fix login bug",
                "missions": [{"id": "fix-bug", "name": "Fix a reported bug"}],
            });
            params
                .as_object_mut()
                .unwrap()
                .extend(extra.as_object().unwrap().clone());
            message(crate::intake::METHOD, params)
        };
        assert!(validate(&request(json!({}))).is_ok());
        assert!(validate_with_capabilities(&request(json!({})), &[]).is_err());
        assert!(
            validate_with_capabilities(&request(json!({})), &[crate::intake::CAPABILITY]).is_ok()
        );
        assert!(validate(&request(json!({"goal": "  "}))).is_err());
        assert!(validate(&request(json!({"missions": []}))).is_err());
    }

    fn status_event(node_id: &str, status: &str) -> Value {
        message(
            "node.status_changed",
            json!({
                "eventId": "status-1",
                "sequence": 1,
                "node": {"nodeId": node_id, "status": status, "capacity": {"slots": 2}}
            }),
        )
    }

    fn alert_state(status: &str, first: &str, last: &str, summary: &str) -> Value {
        json!({
            "kind": "state",
            "alert": {
                "alertId": "alert-1",
                "producer": "harness-monitor",
                "code": "harness_unavailable",
                "conditionKey": "harness:claude",
                "summary": summary,
                "firstObservedAt": first,
                "lastObservedAt": last,
                "status": status
            }
        })
    }

    #[test]
    fn accepts_each_supported_node_operational_status() {
        for status in ["ready", "draining", "error"] {
            validate(&status_event("node-1", status)).unwrap();
        }
    }

    #[test]
    fn rejects_node_state_with_an_identity_different_from_the_envelope() {
        assert!(validate(&status_event("node-other", "ready")).is_err());
    }

    #[test]
    fn rejects_unsupported_node_operational_status() {
        assert!(validate(&status_event("node-1", "offline")).is_err());
    }

    #[test]
    fn rejects_status_events_without_object_capacity() {
        for node in [
            json!({"nodeId": "node-1", "status": "ready"}),
            json!({"nodeId": "node-1", "status": "ready", "capacity": []}),
        ] {
            assert!(
                validate(&message(
                    "node.status_changed",
                    json!({"eventId": "status-1", "sequence": 1, "node": node}),
                ))
                .is_err()
            );
        }
    }

    #[test]
    fn rejects_heartbeat_with_event_sequence_fields() {
        for extra in [
            json!({"status": "ready", "capacity": {}, "eventId": "evt-1"}),
            json!({"status": "ready", "capacity": {}, "sequence": 1}),
        ] {
            assert!(validate(&message("node.heartbeat", extra)).is_err());
        }
    }

    #[test]
    fn heartbeat_requires_an_operational_status_and_object_capacity() {
        for params in [
            json!({"status": "offline", "capacity": {}}),
            json!({"status": "ready", "capacity": []}),
        ] {
            assert!(validate(&message("node.heartbeat", params)).is_err());
        }
    }

    #[test]
    fn accepts_full_alert_state_and_explicit_removal_events() {
        for alert in [
            alert_state(
                "active",
                "2026-11-05T12:00:00Z",
                "2026-11-05T12:00:00Z",
                "Claude harness is unavailable.",
            ),
            alert_state(
                "resolved",
                "2026-11-05T12:00:00Z",
                "2026-11-05T12:04:00Z",
                "Claude harness is available again.",
            ),
            json!({"kind": "removed", "alertId": "alert-1"}),
        ] {
            validate(&message(
                "node.alert",
                json!({"eventId": "alert-event-1", "sequence": 2, "alert": alert}),
            ))
            .unwrap();
        }
    }

    #[test]
    fn rejects_invalid_alert_status_and_malformed_removal() {
        for alert in [
            alert_state(
                "open",
                "2026-11-05T12:00:00Z",
                "2026-11-05T12:00:00Z",
                "A safe summary",
            ),
            json!({"kind": "removed"}),
            json!({"kind": "removed", "alertId": "alert-1", "summary": "unexpected"}),
        ] {
            assert!(
                validate(&message(
                    "node.alert",
                    json!({"eventId": "alert-event-1", "sequence": 2, "alert": alert}),
                ))
                .is_err()
            );
        }
    }

    #[test]
    fn rejects_alert_events_without_a_typed_payload() {
        assert!(
            validate(&message(
                "node.alert",
                json!({"eventId": "alert-event-1", "sequence": 2}),
            ))
            .is_err()
        );
    }

    #[test]
    fn rejects_unknown_and_secret_bearing_alert_fields() {
        let mut alert = alert_state(
            "active",
            "2026-11-05T12:00:00Z",
            "2026-11-05T12:00:00Z",
            "A safe summary",
        );
        alert["alert"]["apiKey"] = json!("must-not-be-forwarded");
        assert!(
            validate(&message(
                "node.alert",
                json!({"eventId": "alert-event-1", "sequence": 2, "alert": alert}),
            ))
            .is_err()
        );
    }

    #[test]
    fn rejects_alerts_with_reversed_observation_timestamps() {
        let alert = alert_state(
            "active",
            "2026-11-05T12:04:00Z",
            "2026-11-05T12:00:00Z",
            "A safe summary",
        );
        assert!(
            validate(&message(
                "node.alert",
                json!({"eventId": "alert-event-1", "sequence": 2, "alert": alert}),
            ))
            .is_err()
        );
    }

    #[test]
    fn rejects_alert_summaries_over_2000_unicode_characters() {
        let alert = alert_state(
            "active",
            "2026-11-05T12:00:00Z",
            "2026-11-05T12:00:00Z",
            &"é".repeat(2001),
        );
        assert!(
            validate(&message(
                "node.alert",
                json!({"eventId": "alert-event-1", "sequence": 2, "alert": alert}),
            ))
            .is_err()
        );
    }

    #[test]
    fn rejects_empty_alert_summaries() {
        let alert = alert_state("active", "2026-11-05T12:00:00Z", "2026-11-05T12:00:00Z", "");
        assert!(
            validate(&message(
                "node.alert",
                json!({"eventId": "alert-event-1", "sequence": 2, "alert": alert}),
            ))
            .is_err()
        );
    }

    #[test]
    fn params_preserve_typed_node_and_alert_payloads() {
        let node = json!({"nodeId": "node-1", "status": "ready", "capacity": {"slots": 2}});
        let alert = alert_state(
            "active",
            "2026-11-05T12:00:00Z",
            "2026-11-05T12:00:00Z",
            "A safe summary",
        );
        for (method, field, payload) in [
            ("node.status_changed", "node", node),
            ("node.alert", "alert", alert),
        ] {
            let extra = if field == "node" {
                json!({"eventId": "event-1", "sequence": 1, "node": payload})
            } else {
                json!({"eventId": "event-1", "sequence": 1, "alert": payload})
            };
            let message = message(method, extra);
            let params: Params = serde_json::from_value(message["params"].clone()).unwrap();
            let round_trip = serde_json::to_value(params).unwrap();
            assert_eq!(round_trip[field], message["params"][field]);
        }
    }

    #[test]
    fn checks_node_messages() {
        let hello = json!({"capabilities": ["run.start"], "agentuxVersion": "0.5.0", "supportedProtocolVersions": ["v1"]});
        validate(&message("node.hello", hello)).unwrap();
        assert!(validate(&message("node.hello", json!({"capabilities": [], "agentuxVersion": "0.5.0", "supportedProtocolVersions": ["v1"]}))).is_err());
        assert!(
            validate(&message(
                "node.hello",
                json!({"capabilities": ["run.start"], "agentuxVersion": "9.0.0", "supportedProtocolVersions": ["v2"]})
            ))
            .is_err(),
            "a node without v1 is refused"
        );
        validate(&message(
            "node.heartbeat",
            json!({"status": "ready", "capacity": {}}),
        ))
        .unwrap();
        assert!(validate(&message("node.heartbeat", json!({"status": "ready"}))).is_err());
        validate(&message(
            "run.updated",
            json!({"eventId": "e", "sequence": 3}),
        ))
        .unwrap();
        let sandboxed = message(
            "run.updated",
            json!({"eventId": "e", "sequence": 3, "agentIsolation": {"mode": "bubblewrap", "network": "outbound", "source": "command"}}),
        );
        validate(&sandboxed).unwrap();
        let parsed: Params = serde_json::from_value(sandboxed["params"].clone()).unwrap();
        assert_eq!(parsed.agent_isolation.unwrap().mode, "bubblewrap");
        validate(&message(
            "run.failed",
            json!({"eventId": "e", "sequence": 4, "agentIsolation": {"mode": "none", "source": "default"}}),
        ))
        .unwrap();
        for invalid_isolation in [
            json!(null),
            json!({"mode": "bubblewrap", "source": "command"}),
            json!({"mode": "none", "network": "outbound", "source": "default"}),
            json!({"mode": "none", "source": "unknown"}),
        ] {
            assert!(
                validate(&message(
                    "run.updated",
                    json!({"eventId": "e", "sequence": 3, "agentIsolation": invalid_isolation}),
                ))
                .is_err()
            );
        }
        assert!(
            validate(&message(
                "run.start",
                json!({"agentIsolation": {"mode": "none", "source": "default"}}),
            ))
            .is_err()
        );
        assert!(
            validate(&message(
                "run.updated",
                json!({"eventId": "e", "sequence": 0})
            ))
            .is_err()
        );
        assert!(
            validate(&message(
                "harness.status",
                json!({"eventId": "e", "sequence": 1})
            ))
            .is_err()
        );
        validate(&message(
            "harness.status",
            json!({"eventId": "e", "sequence": 1, "harnesses": []}),
        ))
        .unwrap();
    }

    #[test]
    fn refuses_what_is_not_auxp() {
        assert!(validate(&message("node.secret", json!({}))).is_err());
        assert!(
            validate(&message(
                "harness.list",
                json!({"commandId": "c", "providerToken": "x"})
            ))
            .is_err()
        );
        assert!(
            validate(&message(
                "run.updated",
                json!({"eventId": "e", "sequence": 1, "occurredAt": "yesterday"})
            ))
            .is_err()
        );
        let mut old = message("node.heartbeat", json!({"status": "ready", "capacity": {}}));
        old["params"]["protocolVersion"] = json!("v0");
        assert!(validate(&old).is_err());
        assert!(
            validate(&json!({"jsonrpc": "1.0", "method": "node.hello", "params": {}})).is_err()
        );
    }

    #[test]
    fn params_read_what_command_needs() {
        let m = message(
            "harness.limits_changed",
            json!({"eventId": "e", "sequence": 2, "limits": [{"kind": "weekly"}]}),
        );
        let params: Params = serde_json::from_value(m["params"].clone()).unwrap();
        assert_eq!(params.node_id, "node-1");
        assert_eq!(params.sequence, 2);
        assert_eq!(params.limits, Some(json!([{"kind": "weekly"}])));
    }

    #[test]
    fn resume_and_ack_cursors_are_read_as_signed_protocol_sequences() {
        let resume = message(
            "node.resume",
            json!({"commandId":"resume-1","lastAcknowledgedSequence":12}),
        );
        validate(&resume).unwrap();
        let params: Params = serde_json::from_value(resume["params"].clone()).unwrap();
        assert_eq!(params.last_acknowledged_sequence, Some(12));
        let ack = message(
            "node.events.ack",
            json!({"commandId":"ack-1","throughSequence":12}),
        );
        validate(&ack).unwrap();
        let params: Params = serde_json::from_value(ack["params"].clone()).unwrap();
        assert_eq!(params.through_sequence, Some(12));
        let invalid = message(
            "node.resume",
            json!({"commandId":"resume-2","lastAcknowledgedSequence":-1}),
        );
        assert!(validate(&invalid).is_err());
    }

    #[test]
    fn validates_node_kind_auto_approve_and_max_active_runs() {
        let hello_ok = message(
            "node.hello",
            json!({
                "capabilities": ["run.start"],
                "agentuxVersion": "0.5.6",
                "supportedProtocolVersions": ["v1"],
                "nodeKind": "autonomous_container",
                "autoApprovePermissions": false,
            }),
        );
        validate(&hello_ok).unwrap();

        let hello_ws = message(
            "node.hello",
            json!({
                "capabilities": ["run.start"],
                "agentuxVersion": "0.5.6",
                "supportedProtocolVersions": ["v1"],
                "nodeKind": "workstation",
            }),
        );
        validate(&hello_ws).unwrap();

        let bad_kind = message(
            "node.hello",
            json!({
                "capabilities": ["run.start"],
                "agentuxVersion": "0.5.6",
                "supportedProtocolVersions": ["v1"],
                "nodeKind": "phone",
            }),
        );
        assert!(validate(&bad_kind).is_err());

        let bad_auto = message(
            "node.hello",
            json!({
                "capabilities": ["run.start"],
                "agentuxVersion": "0.5.6",
                "supportedProtocolVersions": ["v1"],
                "autoApprovePermissions": "yes",
            }),
        );
        assert!(validate(&bad_auto).is_err());

        let hb_ok = message(
            "node.heartbeat",
            json!({
                "status": "ready",
                "capacity": {"activeRuns": 1, "waitingForHuman": 0, "maxActiveRuns": 2}
            }),
        );
        validate(&hb_ok).unwrap();

        let hb_bad = message(
            "node.heartbeat",
            json!({
                "status": "ready",
                "capacity": {"activeRuns": 0, "maxActiveRuns": 0}
            }),
        );
        assert!(validate(&hb_bad).is_err());

        let sc_bad = message(
            "node.status_changed",
            json!({
                "eventId": "e1",
                "sequence": 1,
                "node": {"nodeId": "node-1", "status": "ready", "capacity": {"maxActiveRuns": -1}}
            }),
        );
        assert!(validate(&sc_bad).is_err());
    }
}

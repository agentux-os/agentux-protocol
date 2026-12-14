//! Signed commands (ADR 0022, capability [`CAPABILITY`]): Command signs
//! every command it sends to a node, and the node verifies it before acting.
//!
//! - The signature is detached, in `params.signature` (`alg`, `keyId`,
//!   `value`), over the RFC 8785 (JCS) canonical JSON of
//!   `{"method", "params"}` without `params.signature`: see
//!   [`signing_bytes`].
//! - A signed command carries `params.expiresAt`, at most
//!   [`MAX_VALIDITY`] after `occurredAt`.
//! - Nodes learn the keys at enrollment and check them against the trust
//!   anchor of their `auxe2_` token: see [`TrustMaterial::anchor`].
//!
//! [`canonical`] accepts only what AUXP commands carry: integers within
//! ±(2^53 − 1), strings, booleans, null, arrays and objects. A number with a
//! fraction or beyond that range is refused, so signer and verifier can not
//! disagree on its text.

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};

/// The optional capability that turns command signatures on.
pub const CAPABILITY: &str = "command.signatures.v1";
/// The only algorithm today; a composite ML-DSA-65 + Ed25519 follows.
pub const ED25519: &str = "Ed25519";
/// The reason a node gives when it refuses a command whose signature does
/// not verify.
pub const REASON_INVALID: &str = "command_signature_invalid";
/// The longest a signed command is valid after its `occurredAt`.
pub const MAX_VALIDITY: jiff::SignedDuration = jiff::SignedDuration::from_mins(5);
/// The clock skew a node allows when it checks a command's times.
pub const DEFAULT_SKEW: jiff::SignedDuration = jiff::SignedDuration::from_secs(60);
/// The largest integer a signed command may carry: I-JSON's safe range.
pub const MAX_SAFE_INTEGER: i64 = (1 << 53) - 1;

/// `params.signature`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Signature {
    pub alg: String,
    pub key_id: String,
    /// base64url, without padding.
    pub value: String,
}

/// A command-signing public key, as `enrolled` and `node.keys` carry it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CommandKey {
    pub key_id: String,
    pub alg: String,
    /// The raw 32-byte Ed25519 key, base64url without padding.
    pub public_key: String,
    /// After this time the key no longer verifies; RFC 3339. Not part of
    /// the trust anchor.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub not_after: Option<String>,
}

impl CommandKey {
    /// An Ed25519 key from its 32 raw bytes.
    pub fn ed25519(key_id: &str, public_key: &[u8]) -> Self {
        Self {
            key_id: key_id.into(),
            alg: ED25519.into(),
            public_key: URL_SAFE_NO_PAD.encode(public_key),
            not_after: None,
        }
    }

    pub fn check(&self) -> Result<(), String> {
        if self.key_id.is_empty() || self.key_id.len() > 128 {
            return Err("a key's keyId must be 1..=128 characters".into());
        }
        if self.alg != ED25519 {
            return Err(format!("unsupported key algorithm {}", self.alg));
        }
        let raw = decode(&self.public_key).map_err(|e| format!("publicKey: {e}"))?;
        if raw.len() != 32 {
            return Err("an Ed25519 publicKey is 32 bytes".into());
        }
        if let Some(not_after) = &self.not_after {
            not_after
                .parse::<jiff::Timestamp>()
                .map_err(|e| format!("notAfter must be RFC 3339: {e}"))?;
        }
        Ok(())
    }
}

/// What a node trusts from its Command: the node CA certificates (agentux
/// ADR 0031) and the command-signing keys, as `enrolled` and `node.keys`
/// carry them.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TrustMaterial {
    /// DER certificates, base64url without padding.
    #[serde(default)]
    pub ca_certificates: Vec<String>,
    #[serde(default)]
    pub command_keys: Vec<CommandKey>,
}

impl TrustMaterial {
    pub fn is_empty(&self) -> bool {
        self.ca_certificates.is_empty() && self.command_keys.is_empty()
    }

    pub fn check(&self) -> Result<(), String> {
        if self.command_keys.is_empty() {
            return Err("commandKeys must name at least one key".into());
        }
        for certificate in &self.ca_certificates {
            decode(certificate).map_err(|e| format!("caCertificates: {e}"))?;
        }
        let mut ids = std::collections::BTreeSet::new();
        for key in &self.command_keys {
            key.check()?;
            if !ids.insert(&key.key_id) {
                return Err(format!("keyId {} is listed twice", key.key_id));
            }
        }
        Ok(())
    }

    /// The trust anchor: the lowercase hex SHA-256 of the canonical JSON of
    /// `{"caCertificates": [...], "commandKeys": [{"keyId", "alg",
    /// "publicKey"}, ...]}`, certificates sorted by the SHA-256 of their DER
    /// and keys by `keyId`, so the same material always gives the same
    /// anchor. `notAfter` is left out.
    pub fn anchor(&self) -> Result<String, String> {
        self.check()?;
        let mut certificates = self
            .ca_certificates
            .iter()
            .map(|c| Ok((Sha256::digest(decode(c)?), c.clone())))
            .collect::<Result<Vec<_>, String>>()?;
        certificates.sort();
        let mut keys: Vec<&CommandKey> = self.command_keys.iter().collect();
        keys.sort_by(|a, b| a.key_id.cmp(&b.key_id));
        let value = serde_json::json!({
            "caCertificates": certificates.into_iter().map(|(_, c)| c).collect::<Vec<_>>(),
            "commandKeys": keys.iter().map(|k| serde_json::json!({
                "keyId": k.key_id, "alg": k.alg, "publicKey": k.public_key,
            })).collect::<Vec<_>>(),
        });
        Ok(hex(&Sha256::digest(canonical(&value)?)))
    }
}

/// Something that signs with one of the instance's keys: a key in memory,
/// or a remote one (OpenBao `transit`).
pub trait Signer {
    fn key_id(&self) -> &str;
    fn alg(&self) -> &str;
    fn sign(&self, bytes: &[u8]) -> Result<Vec<u8>, String>;
}

/// An Ed25519 key held in memory.
pub struct Ed25519Signer {
    key_id: String,
    pair: aws_lc_rs::signature::Ed25519KeyPair,
}

impl Ed25519Signer {
    /// From a PKCS#8 document (what `agentux-command-keys init` stores).
    pub fn from_pkcs8(key_id: &str, der: &[u8]) -> Result<Self, String> {
        let pair = aws_lc_rs::signature::Ed25519KeyPair::from_pkcs8(der)
            .map_err(|e| format!("not an Ed25519 PKCS#8 key: {e}"))?;
        Ok(Self {
            key_id: key_id.into(),
            pair,
        })
    }

    /// From a 32-byte seed: for fixtures and tests.
    pub fn from_seed(key_id: &str, seed: &[u8; 32]) -> Result<Self, String> {
        let pair = aws_lc_rs::signature::Ed25519KeyPair::from_seed_unchecked(seed)
            .map_err(|e| format!("not an Ed25519 seed: {e}"))?;
        Ok(Self {
            key_id: key_id.into(),
            pair,
        })
    }

    /// The public key, as nodes receive it.
    pub fn public_key(&self) -> CommandKey {
        use aws_lc_rs::signature::KeyPair as _;
        CommandKey::ed25519(&self.key_id, self.pair.public_key().as_ref())
    }
}

impl Signer for Ed25519Signer {
    fn key_id(&self) -> &str {
        &self.key_id
    }

    fn alg(&self) -> &str {
        ED25519
    }

    fn sign(&self, bytes: &[u8]) -> Result<Vec<u8>, String> {
        Ok(self.pair.sign(bytes).as_ref().to_vec())
    }
}

/// RFC 8785 canonical JSON, for the values AUXP commands carry (see the
/// module documentation for numbers).
pub fn canonical(value: &Value) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    write_canonical(value, &mut out)?;
    Ok(out)
}

fn write_canonical(value: &Value, out: &mut Vec<u8>) -> Result<(), String> {
    match value {
        Value::Null => out.extend_from_slice(b"null"),
        Value::Bool(b) => out.extend_from_slice(if *b { b"true" } else { b"false" }),
        Value::Number(n) => {
            let integer = n
                .as_i64()
                .filter(|i| i.unsigned_abs() <= MAX_SAFE_INTEGER as u64)
                .ok_or_else(|| {
                    format!("{n}: signed commands carry only integers within ±(2^53 − 1)")
                })?;
            out.extend_from_slice(integer.to_string().as_bytes());
        }
        Value::String(s) => write_string(s, out),
        Value::Array(items) => {
            out.push(b'[');
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push(b',');
                }
                write_canonical(item, out)?;
            }
            out.push(b']');
        }
        Value::Object(map) => {
            // Members sorted by their names' UTF-16 code units.
            let mut members: Vec<(&String, &Value)> = map.iter().collect();
            members.sort_by(|(a, _), (b, _)| a.encode_utf16().cmp(b.encode_utf16()));
            out.push(b'{');
            for (i, (name, item)) in members.into_iter().enumerate() {
                if i > 0 {
                    out.push(b',');
                }
                write_string(name, out);
                out.push(b':');
                write_canonical(item, out)?;
            }
            out.push(b'}');
        }
    }
    Ok(())
}

/// A JSON string as ECMAScript's `JSON.stringify` writes it (RFC 8785
/// section 3.2.2.2).
fn write_string(s: &str, out: &mut Vec<u8>) {
    out.push(b'"');
    for c in s.chars() {
        match c {
            '"' => out.extend_from_slice(b"\\\""),
            '\\' => out.extend_from_slice(b"\\\\"),
            '\u{8}' => out.extend_from_slice(b"\\b"),
            '\u{c}' => out.extend_from_slice(b"\\f"),
            '\n' => out.extend_from_slice(b"\\n"),
            '\r' => out.extend_from_slice(b"\\r"),
            '\t' => out.extend_from_slice(b"\\t"),
            c if (c as u32) < 0x20 => {
                out.extend_from_slice(format!("\\u{:04x}", c as u32).as_bytes());
            }
            c => {
                let mut buffer = [0; 4];
                out.extend_from_slice(c.encode_utf8(&mut buffer).as_bytes());
            }
        }
    }
    out.push(b'"');
}

/// The bytes a command's signature covers: the canonical JSON of
/// `{"method": method, "params": params}` without `params.signature`.
pub fn signing_bytes(method: &str, params: &Map<String, Value>) -> Result<Vec<u8>, String> {
    let mut params = params.clone();
    params.remove("signature");
    canonical(&serde_json::json!({ "method": method, "params": Value::Object(params) }))
}

/// Signs a command in place: sets `params.expiresAt` and
/// `params.signature`. The command must be a Command → node command with a
/// valid `occurredAt`, and `expires_at` at most [`MAX_VALIDITY`] after it.
pub fn sign_command(
    message: &mut Value,
    signer: &dyn Signer,
    expires_at: jiff::Timestamp,
) -> Result<(), String> {
    let method = message
        .get("method")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    if !crate::methods::is_command(&method) {
        return Err(format!("{method} is not a command to a node"));
    }
    let params = message
        .get_mut("params")
        .and_then(Value::as_object_mut)
        .ok_or("params must be an object")?;
    let occurred_at = timestamp(params, "occurredAt")?;
    if expires_at <= occurred_at || expires_at.duration_since(occurred_at) > MAX_VALIDITY {
        return Err("expiresAt must be after occurredAt and at most 5 minutes later".into());
    }
    params.insert("expiresAt".into(), Value::String(expires_at.to_string()));
    let bytes = signing_bytes(&method, params)?;
    let signature = Signature {
        alg: signer.alg().into(),
        key_id: signer.key_id().into(),
        value: URL_SAFE_NO_PAD.encode(signer.sign(&bytes)?),
    };
    params.insert(
        "signature".into(),
        serde_json::to_value(signature).map_err(|e| e.to_string())?,
    );
    Ok(())
}

/// Whom a node expects a command to be for.
pub struct Target<'a> {
    pub organization_id: &'a str,
    pub node_id: &'a str,
    /// The Command instance the node enrolled with, once pinned.
    pub command_instance_id: Option<&'a str>,
}

/// Why a command's signature was refused. Every case is answered with
/// [`REASON_INVALID`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refusal {
    Missing,
    Malformed(String),
    UnknownKey(String),
    KeyExpired(String),
    BadSignature,
    Expired,
    NotYetValid,
    WrongTarget(&'static str),
}

impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Missing => write!(f, "the command is not signed"),
            Self::Malformed(why) => write!(f, "the signed command is malformed: {why}"),
            Self::UnknownKey(id) => write!(f, "the command is signed with unknown key {id}"),
            Self::KeyExpired(id) => write!(f, "the command is signed with expired key {id}"),
            Self::BadSignature => write!(f, "the command's signature does not verify"),
            Self::Expired => write!(f, "the command has expired"),
            Self::NotYetValid => write!(f, "the command is dated in the future"),
            Self::WrongTarget(what) => write!(f, "the command is for another {what}"),
        }
    }
}

/// Verifies a signed command before a node acts on it: the target, the
/// signature with one of `keys`, and its times against `now`, allowing
/// `skew`. The node's record of `commandId`s is consulted after this.
pub fn verify_command(
    message: &Value,
    keys: &[CommandKey],
    target: &Target<'_>,
    now: jiff::Timestamp,
    skew: jiff::SignedDuration,
) -> Result<(), Refusal> {
    let method = message
        .get("method")
        .and_then(Value::as_str)
        .ok_or_else(|| Refusal::Malformed("method is required".into()))?;
    let params = message
        .get("params")
        .and_then(Value::as_object)
        .ok_or_else(|| Refusal::Malformed("params must be an object".into()))?;
    let text = |name: &str| params.get(name).and_then(Value::as_str);
    if text("organizationId") != Some(target.organization_id) {
        return Err(Refusal::WrongTarget("organization"));
    }
    if text("nodeId") != Some(target.node_id) {
        return Err(Refusal::WrongTarget("node"));
    }
    if let Some(instance) = target.command_instance_id
        && text("commandInstanceId") != Some(instance)
    {
        return Err(Refusal::WrongTarget("Command instance"));
    }
    let signature: Signature = match params.get("signature") {
        None => return Err(Refusal::Missing),
        Some(value) => serde_json::from_value(value.clone())
            .map_err(|e| Refusal::Malformed(format!("signature: {e}")))?,
    };
    let key = keys
        .iter()
        .find(|k| k.key_id == signature.key_id && k.alg == signature.alg)
        .ok_or_else(|| Refusal::UnknownKey(signature.key_id.clone()))?;
    if let Some(not_after) = &key.not_after {
        let not_after = not_after
            .parse::<jiff::Timestamp>()
            .map_err(|e| Refusal::Malformed(format!("notAfter: {e}")))?;
        if now > not_after + skew {
            return Err(Refusal::KeyExpired(key.key_id.clone()));
        }
    }
    let public_key = decode(&key.public_key).map_err(Refusal::Malformed)?;
    let value = decode(&signature.value).map_err(Refusal::Malformed)?;
    let bytes = signing_bytes(method, params).map_err(Refusal::Malformed)?;
    aws_lc_rs::signature::UnparsedPublicKey::new(&aws_lc_rs::signature::ED25519, &public_key)
        .verify(&bytes, &value)
        .map_err(|_| Refusal::BadSignature)?;
    let occurred_at = timestamp(params, "occurredAt").map_err(Refusal::Malformed)?;
    let expires_at = timestamp(params, "expiresAt").map_err(Refusal::Malformed)?;
    if expires_at <= occurred_at || expires_at.duration_since(occurred_at) > MAX_VALIDITY {
        return Err(Refusal::Malformed(
            "expiresAt must be after occurredAt and at most 5 minutes later".into(),
        ));
    }
    if occurred_at > now + skew {
        return Err(Refusal::NotYetValid);
    }
    if now > expires_at + skew {
        return Err(Refusal::Expired);
    }
    Ok(())
}

fn timestamp(params: &Map<String, Value>, name: &str) -> Result<jiff::Timestamp, String> {
    params
        .get(name)
        .and_then(Value::as_str)
        .ok_or_else(|| format!("{name} is required"))?
        .parse()
        .map_err(|e| format!("{name} must be RFC 3339: {e}"))
}

fn decode(text: &str) -> Result<Vec<u8>, String> {
    let bytes = URL_SAFE_NO_PAD
        .decode(text)
        .map_err(|e| format!("not base64url without padding: {e}"))?;
    // One spelling per value, so the anchor and signatures are unambiguous.
    if URL_SAFE_NO_PAD.encode(&bytes) != text {
        return Err("not canonical base64url".into());
    }
    Ok(bytes)
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const SEED: [u8; 32] = [7; 32];

    fn command() -> Value {
        json!({
            "jsonrpc": "2.0", "id": "c-1", "method": "run.cancel",
            "params": {
                "protocolVersion": "v1", "organizationId": "acme", "nodeId": "node-01",
                "messageId": "m-1", "occurredAt": "2026-12-10T12:00:00Z",
                "commandId": "c-1", "commandInstanceId": "cmd-0123456789abcdef", "runId": "r-1"
            }
        })
    }

    fn target() -> Target<'static> {
        Target {
            organization_id: "acme",
            node_id: "node-01",
            command_instance_id: Some("cmd-0123456789abcdef"),
        }
    }

    fn at(text: &str) -> jiff::Timestamp {
        text.parse().unwrap()
    }

    #[test]
    fn canonical_json_follows_rfc_8785_for_what_commands_carry() {
        let value = json!({"b": [1, true, null], "a": "é\n\u{1}\"", "\u{e000}": 0, "\u{1f600}": -9007199254740991i64});
        // UTF-16 order puts U+1F600 (a surrogate pair, 0xD83D...) before U+E000.
        assert_eq!(
            String::from_utf8(canonical(&value).unwrap()).unwrap(),
            "{\"a\":\"é\\n\\u0001\\\"\",\"b\":[1,true,null],\"\u{1f600}\":-9007199254740991,\"\u{e000}\":0}"
        );
        assert!(canonical(&json!(1.5)).is_err());
        assert!(canonical(&json!(9007199254740992i64)).is_err());
        assert!(canonical(&json!(u64::MAX)).is_err());
    }

    #[test]
    fn a_signed_command_verifies_and_any_change_breaks_it() {
        let signer = Ed25519Signer::from_seed("k1", &SEED).unwrap();
        let keys = [signer.public_key()];
        let mut message = command();
        sign_command(&mut message, &signer, at("2026-12-10T12:05:00Z")).unwrap();
        let now = at("2026-12-10T12:01:00Z");
        assert_eq!(
            verify_command(&message, &keys, &target(), now, DEFAULT_SKEW),
            Ok(())
        );
        // The JSON-RPC id is not covered; everything in params is.
        let mut renamed = message.clone();
        renamed["id"] = json!("other");
        assert!(verify_command(&renamed, &keys, &target(), now, DEFAULT_SKEW).is_ok());
        let mut altered = message.clone();
        altered["params"]["runId"] = json!("r-2");
        assert_eq!(
            verify_command(&altered, &keys, &target(), now, DEFAULT_SKEW),
            Err(Refusal::BadSignature)
        );
        let mut later = message.clone();
        later["params"]["expiresAt"] = json!("2026-12-10T12:04:00Z");
        assert_eq!(
            verify_command(&later, &keys, &target(), now, DEFAULT_SKEW),
            Err(Refusal::BadSignature)
        );
        let mut retargeted = message.clone();
        retargeted["method"] = json!("run.pause");
        assert_eq!(
            verify_command(&retargeted, &keys, &target(), now, DEFAULT_SKEW),
            Err(Refusal::BadSignature)
        );
    }

    #[test]
    fn commands_are_refused_unsigned_late_early_misdirected_or_with_unknown_keys() {
        let signer = Ed25519Signer::from_seed("k1", &SEED).unwrap();
        let keys = [signer.public_key()];
        let now = at("2026-12-10T12:01:00Z");
        assert_eq!(
            verify_command(&command(), &keys, &target(), now, DEFAULT_SKEW),
            Err(Refusal::Missing)
        );
        let mut message = command();
        sign_command(&mut message, &signer, at("2026-12-10T12:05:00Z")).unwrap();
        assert_eq!(
            verify_command(
                &message,
                &keys,
                &target(),
                at("2026-12-10T12:06:01Z"),
                DEFAULT_SKEW
            ),
            Err(Refusal::Expired)
        );
        assert!(
            verify_command(
                &message,
                &keys,
                &target(),
                at("2026-12-10T12:05:59Z"),
                DEFAULT_SKEW
            )
            .is_ok(),
            "within the skew"
        );
        assert_eq!(
            verify_command(
                &message,
                &keys,
                &target(),
                at("2026-12-10T11:58:59Z"),
                DEFAULT_SKEW
            ),
            Err(Refusal::NotYetValid)
        );
        let other = Target {
            node_id: "node-02",
            ..target()
        };
        assert_eq!(
            verify_command(&message, &keys, &other, now, DEFAULT_SKEW),
            Err(Refusal::WrongTarget("node"))
        );
        let stranger = Ed25519Signer::from_seed("k1", &[9; 32]).unwrap();
        assert_eq!(
            verify_command(
                &message,
                &[stranger.public_key()],
                &target(),
                now,
                DEFAULT_SKEW
            ),
            Err(Refusal::BadSignature)
        );
        let renamed = CommandKey {
            key_id: "k2".into(),
            ..signer.public_key()
        };
        assert_eq!(
            verify_command(&message, &[renamed], &target(), now, DEFAULT_SKEW),
            Err(Refusal::UnknownKey("k1".into()))
        );
        let retired = CommandKey {
            not_after: Some("2026-12-10T11:00:00Z".into()),
            ..signer.public_key()
        };
        assert_eq!(
            verify_command(&message, &[retired], &target(), now, DEFAULT_SKEW),
            Err(Refusal::KeyExpired("k1".into()))
        );
    }

    #[test]
    fn signing_refuses_events_long_validity_and_unsafe_numbers() {
        let signer = Ed25519Signer::from_seed("k1", &SEED).unwrap();
        let mut too_long = command();
        assert!(sign_command(&mut too_long, &signer, at("2026-12-10T12:05:01Z")).is_err());
        let mut event = command();
        event["method"] = json!("run.completed");
        assert!(sign_command(&mut event, &signer, at("2026-12-10T12:05:00Z")).is_err());
        let mut big = command();
        big["params"]["throughSequence"] = json!(9007199254740992i64);
        assert!(sign_command(&mut big, &signer, at("2026-12-10T12:05:00Z")).is_err());
    }

    #[test]
    fn the_trust_anchor_ignores_order_and_not_after() {
        let a = Ed25519Signer::from_seed("a", &[1; 32])
            .unwrap()
            .public_key();
        let b = Ed25519Signer::from_seed("b", &[2; 32])
            .unwrap()
            .public_key();
        let cert = |byte: u8| URL_SAFE_NO_PAD.encode([byte; 40]);
        let one = TrustMaterial {
            ca_certificates: vec![cert(1), cert(2)],
            command_keys: vec![a.clone(), b.clone()],
        };
        let two = TrustMaterial {
            ca_certificates: vec![cert(2), cert(1)],
            command_keys: vec![
                b.clone(),
                CommandKey {
                    not_after: Some("2027-01-01T00:00:00Z".into()),
                    ..a.clone()
                },
            ],
        };
        assert_eq!(one.anchor().unwrap(), two.anchor().unwrap());
        assert_eq!(one.anchor().unwrap().len(), 64);
        let swapped = TrustMaterial {
            command_keys: vec![a.clone()],
            ..one.clone()
        };
        assert_ne!(one.anchor().unwrap(), swapped.anchor().unwrap());
        let padded = TrustMaterial {
            ca_certificates: vec![format!("{}=", cert(1))],
            ..one.clone()
        };
        assert!(padded.anchor().is_err());
        let twice = TrustMaterial {
            command_keys: vec![a.clone(), a],
            ..one
        };
        assert!(twice.anchor().is_err());
    }
}

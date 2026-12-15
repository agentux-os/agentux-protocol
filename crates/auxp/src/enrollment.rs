//! How a node joins one Command server: the server's instance id, the
//! single-use enrollment tokens it issues, and the node credentials it
//! trades them for.
//!
//! An enrollment token names its server (`auxe1_<instanceId>_<secret>`), so
//! a node can check it reached that server before sending the token. A node
//! credential (`auxn1_<secret>`) is bound to one node, organization and
//! server.
//!
//! The second version of the token (`auxe2_<instanceId>_<anchor>_<secret>`,
//! ADR 0022) also carries the trust anchor of the server's node CA and
//! command-signing keys; the node checks the material the enrollment
//! returns against it ([`Enrolled::check_trust`]).

use serde::{Deserialize, Serialize};

use crate::signature::TrustMaterial;

/// Enrollment tokens start with this.
pub const TOKEN_PREFIX: &str = "auxe1_";
/// Enrollment tokens that carry a trust anchor start with this.
pub const TOKEN_V2_PREFIX: &str = "auxe2_";
/// The hex digits of a trust anchor (a SHA-256).
pub const ANCHOR_HEX_LEN: usize = 64;
/// Node credentials start with this.
pub const CREDENTIAL_PREFIX: &str = "auxn1_";
/// The hex digits of a token's or a credential's secret.
pub const SECRET_HEX_LEN: usize = 64;

/// `cmd-` and 16 lowercase hex digits.
pub fn valid_instance_id(id: &str) -> bool {
    id.strip_prefix("cmd-")
        .is_some_and(|hex| hex.len() == 16 && is_lower_hex(hex))
}

/// The instance id an enrollment token names, of either version; `None`
/// when it is not one.
pub fn token_instance(token: &str) -> Option<&str> {
    parse_token(token).map(|(instance, _)| instance)
}

/// The trust anchor an `auxe2_` token carries; `None` for an `auxe1_` token
/// or something that is not a token.
pub fn token_trust_anchor(token: &str) -> Option<&str> {
    parse_token(token).and_then(|(_, anchor)| anchor)
}

fn parse_token(token: &str) -> Option<(&str, Option<&str>)> {
    let token = token.trim();
    let secret_ok = |s: &str| s.len() == SECRET_HEX_LEN && is_lower_hex(s);
    if let Some(rest) = token.strip_prefix(TOKEN_PREFIX) {
        let (instance, secret) = rest.split_once('_')?;
        return (valid_instance_id(instance) && secret_ok(secret)).then_some((instance, None));
    }
    let rest = token.strip_prefix(TOKEN_V2_PREFIX)?;
    let (instance, rest) = rest.split_once('_')?;
    let (anchor, secret) = rest.split_once('_')?;
    (valid_instance_id(instance) && valid_anchor(anchor) && secret_ok(secret))
        .then_some((instance, Some(anchor)))
}

/// Whether `anchor` has the shape of a trust anchor: 64 lowercase hex
/// digits.
pub fn valid_anchor(anchor: &str) -> bool {
    anchor.len() == ANCHOR_HEX_LEN && is_lower_hex(anchor)
}

/// Whether `token` looks like a node credential (it is checked by Command).
pub fn is_credential(token: &str) -> bool {
    token.starts_with(CREDENTIAL_PREFIX)
}

/// An enrollment token for `instance` with `secret_hex` (from a random
/// source).
pub fn token(instance: &str, secret_hex: &str) -> String {
    format!("{TOKEN_PREFIX}{instance}_{secret_hex}")
}

/// An `auxe2_` enrollment token for `instance`, carrying `anchor`.
pub fn token_v2(instance: &str, anchor: &str, secret_hex: &str) -> String {
    format!("{TOKEN_V2_PREFIX}{instance}_{anchor}_{secret_hex}")
}

/// A node credential with `secret_hex`.
pub fn credential(secret_hex: &str) -> String {
    format!("{CREDENTIAL_PREFIX}{secret_hex}")
}

/// Whether `credential` has the shape of a node credential.
pub fn valid_credential(credential: &str) -> bool {
    credential
        .strip_prefix(CREDENTIAL_PREFIX)
        .is_some_and(|secret| secret.len() == SECRET_HEX_LEN && is_lower_hex(secret))
}

/// Whether `id` is a node id: lowercase letters, digits, `.`, `_`, `-`,
/// starting with a letter or digit, at most 63 long.
pub fn valid_node_id(id: &str) -> bool {
    let bytes = id.as_bytes();
    !bytes.is_empty()
        && bytes.len() <= 63
        && (bytes[0].is_ascii_lowercase() || bytes[0].is_ascii_digit())
        && bytes
            .iter()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"._-".contains(b))
}

/// `GET /v1/instance`: who a Command server is. Nodes compare it with the
/// instance their token names before sending the token.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Instance {
    pub product: String,
    pub instance_id: String,
    pub protocol_versions: Vec<String>,
}

impl Instance {
    pub fn new(instance_id: &str) -> Self {
        Self {
            product: PRODUCT.into(),
            instance_id: instance_id.into(),
            protocol_versions: vec![crate::PROTOCOL_VERSION.into()],
        }
    }

    pub fn check(&self) -> Result<(), String> {
        if self.product != PRODUCT {
            return Err(format!("not an AgentUX Command server: {}", self.product));
        }
        if !valid_instance_id(&self.instance_id) {
            return Err(format!("not an instance id: {}", self.instance_id));
        }
        if !self
            .protocol_versions
            .iter()
            .any(|v| v == crate::PROTOCOL_VERSION)
        {
            return Err("the server does not speak AUXP v1".into());
        }
        Ok(())
    }
}

/// The product name `GET /v1/instance` answers with.
pub const PRODUCT: &str = "agentux-command";

/// `POST /v1/enroll`: a node redeems a token. `nodeName` and `hostname` may
/// be null.
///
/// Enrollment messages ignore fields they do not know, like every AUXP v1
/// message: fields added later in v1 must not break older nodes or servers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct Redemption {
    pub token: String,
    #[serde(default)]
    pub node_name: Option<String>,
    #[serde(default)]
    pub hostname: Option<String>,
    /// The node's certificate signing request (ADR 0023), DER base64url.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub certificate_request: Option<String>,
}

impl Redemption {
    pub fn check(&self) -> Result<(), String> {
        token_instance(&self.token).ok_or("not an enrollment token")?;
        if let Some(request) = &self.certificate_request {
            crate::certificate::check_request_shape(request)?;
        }
        Ok(())
    }
}

/// The answer to a redemption: the node's identity and its credential, the
/// only time the credential is ever returned.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct Enrolled {
    pub instance_id: String,
    pub organization_id: String,
    pub node_id: String,
    pub node_secret: String,
    /// False while an operator still has to approve the node.
    pub approved: bool,
    /// The node CA certificates and command-signing keys (ADR 0022), when
    /// the server has them.
    #[serde(flatten, default, skip_serializing_if = "TrustMaterial::is_empty")]
    pub trust: TrustMaterial,
    /// The node certificate issued for the redemption's
    /// `certificateRequest` (ADR 0023), DER base64url.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub certificate: Option<String>,
    /// When `certificate` expires, RFC 3339.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub certificate_not_after: Option<String>,
}

impl Enrolled {
    pub fn check(&self) -> Result<(), String> {
        if !valid_instance_id(&self.instance_id) {
            return Err(format!("not an instance id: {}", self.instance_id));
        }
        if self.organization_id.is_empty() {
            return Err("organizationId is required".into());
        }
        if !valid_node_id(&self.node_id) {
            return Err(format!("not a node id: {}", self.node_id));
        }
        if !valid_credential(&self.node_secret) {
            return Err("nodeSecret is not a node credential".into());
        }
        match (&self.certificate, &self.certificate_not_after) {
            (None, None) => {}
            (Some(certificate), Some(not_after)) => {
                if certificate.is_empty()
                    || !certificate
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
                {
                    return Err("certificate must be base64url without padding".into());
                }
                not_after
                    .parse::<jiff::Timestamp>()
                    .map_err(|e| format!("certificateNotAfter must be RFC 3339: {e}"))?;
            }
            _ => return Err("certificate and certificateNotAfter go together".into()),
        }
        if !self.trust.is_empty() {
            self.trust.check()?;
        }
        Ok(())
    }

    /// Checks the trust material against the anchor of the token that was
    /// redeemed: an `auxe2_` token requires material whose anchor is the
    /// token's, so a proxy can not hand the node keys of its own. An
    /// `auxe1_` token carries no anchor: material it returns is trusted on
    /// first use.
    pub fn check_trust(&self, token: &str) -> Result<(), String> {
        let Some(expected) = token_trust_anchor(token) else {
            return Ok(());
        };
        if self.trust.is_empty() {
            return Err(
                "the token carries a trust anchor, but the enrollment returned no keys".into(),
            );
        }
        if self.trust.anchor()? != expected {
            return Err(
                "the keys the enrollment returned do not match the token's trust anchor".into(),
            );
        }
        Ok(())
    }
}

/// A refused redemption (401 or 409): a reason, and this server's instance
/// when the token belongs to another one. Never a credential.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Refused {
    pub error: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instance_id: Option<String>,
}

fn is_lower_hex(s: &str) -> bool {
    s.bytes()
        .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

#[cfg(test)]
mod tests {
    use super::*;

    const INSTANCE: &str = "cmd-0123456789abcdef";

    #[test]
    fn tokens_name_their_instance() {
        let t = token(INSTANCE, &"a".repeat(64));
        assert_eq!(token_instance(&t), Some(INSTANCE));
        assert_eq!(token_instance(&format!(" {t}\n")), Some(INSTANCE));
        assert_eq!(
            token_instance(&format!("{TOKEN_PREFIX}{INSTANCE}_short")),
            None
        );
        assert_eq!(
            token_instance(&format!("{TOKEN_PREFIX}cmd-XYZ_{}", "a".repeat(64))),
            None
        );
        assert_eq!(
            token_instance(&format!("{TOKEN_PREFIX}{INSTANCE}_{}", "G".repeat(64))),
            None
        );
        assert_eq!(token_instance(&credential(&"a".repeat(64))), None);
        assert_eq!(token_trust_anchor(&t), None);
    }

    #[test]
    fn version_2_tokens_carry_a_trust_anchor() {
        let anchor = "c".repeat(64);
        let t = token_v2(INSTANCE, &anchor, &"a".repeat(64));
        assert_eq!(t.len(), 156);
        assert_eq!(token_instance(&t), Some(INSTANCE));
        assert_eq!(token_trust_anchor(&t), Some(anchor.as_str()));
        assert_eq!(
            token_instance(&token_v2(INSTANCE, "short", &"a".repeat(64))),
            None
        );
        assert_eq!(
            token_instance(&format!("{TOKEN_V2_PREFIX}{INSTANCE}_{}", "a".repeat(64))),
            None
        );
    }

    #[test]
    fn the_node_checks_the_returned_keys_against_its_token() {
        let signer = crate::signature::Ed25519Signer::from_seed("k1", &[3; 32]).unwrap();
        let trust = TrustMaterial {
            ca_certificates: vec![],
            command_keys: vec![signer.public_key()],
        };
        let anchor = trust.anchor().unwrap();
        let enrolled = Enrolled {
            instance_id: INSTANCE.into(),
            organization_id: "acme".into(),
            node_id: "node-01".into(),
            node_secret: credential(&"b".repeat(64)),
            approved: true,
            trust: trust.clone(),
            ..Enrolled::default()
        };
        enrolled.check().unwrap();
        let v2 = token_v2(INSTANCE, &anchor, &"a".repeat(64));
        enrolled.check_trust(&v2).unwrap();
        let forged = token_v2(INSTANCE, &"d".repeat(64), &"a".repeat(64));
        assert!(enrolled.check_trust(&forged).is_err());
        let bare = Enrolled {
            trust: TrustMaterial::default(),
            ..enrolled.clone()
        };
        assert!(bare.check_trust(&v2).is_err());
        // An auxe1_ token: no anchor to check against.
        bare.check_trust(&token(INSTANCE, &"a".repeat(64))).unwrap();
        // The material travels flattened in `enrolled`.
        let json = serde_json::to_value(&enrolled).unwrap();
        assert!(json["commandKeys"].is_array());
        assert!(
            serde_json::to_value(&bare)
                .unwrap()
                .get("commandKeys")
                .is_none()
        );
        let back: Enrolled = serde_json::from_value(json).unwrap();
        assert_eq!(back, enrolled);
    }

    #[test]
    fn instance_ids_have_one_shape() {
        assert!(valid_instance_id(INSTANCE));
        assert!(!valid_instance_id("cmd-0123456789ABCDEF"));
        assert!(!valid_instance_id("cmd-0123"));
        assert!(!valid_instance_id("0123456789abcdef"));
    }
}

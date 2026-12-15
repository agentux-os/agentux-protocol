//! Node certificates (ADR 0023, agentux ADR 0031): the capability, the
//! identity a node certificate carries, its lifetime, and when a node
//! renews it. Issuing and parsing X.509 is left to the implementations.

use jiff::{SignedDuration, Timestamp};

/// The capability that negotiates certificates at enrollment and
/// `node.certificate.renew`.
pub const CAPABILITY: &str = "node.certificates.v1";

/// The node request that renews a certificate.
pub const RENEW: &str = "node.certificate.renew";

/// How long a node certificate is valid: 30 days.
pub const LIFETIME: SignedDuration = SignedDuration::from_hours(30 * 24);

/// The most characters a `certificateRequest` may have.
pub const MAX_REQUEST_LEN: usize = 8192;

/// The URI scheme of a node's identity.
pub const SCHEME: &str = "agentux";

/// A refusal: the request does not parse, does not verify, or uses another
/// key type.
pub const REASON_REQUEST_INVALID: &str = "certificate_request_invalid";

/// A refusal: Command will not issue a certificate to this connection.
pub const REASON_RENEWAL_REFUSED: &str = "certificate_renewal_refused";

/// A node's identity, as its certificate's only SAN URI:
/// `agentux://<instanceId>/<organizationId>/<nodeId>`. `None` when a part
/// is empty or holds a `/`, which would make it ambiguous.
pub fn node_uri(instance_id: &str, organization_id: &str, node_id: &str) -> Option<String> {
    let parts = [instance_id, organization_id, node_id];
    if parts.iter().any(|p| p.is_empty() || p.contains('/')) {
        return None;
    }
    Some(format!(
        "{SCHEME}://{instance_id}/{organization_id}/{node_id}"
    ))
}

/// A node's identity read back from [`node_uri`]'s form.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NodeIdentity {
    pub instance_id: String,
    pub organization_id: String,
    pub node_id: String,
}

/// The identity in `uri`, or `None` when it is not a node URI.
pub fn parse_node_uri(uri: &str) -> Option<NodeIdentity> {
    let rest = uri.strip_prefix(SCHEME)?.strip_prefix("://")?;
    let mut parts = rest.split('/');
    let (instance_id, organization_id, node_id) = (parts.next()?, parts.next()?, parts.next()?);
    if parts.next().is_some() {
        return None;
    }
    // Round-trips, so nothing empty or ambiguous passes.
    node_uri(instance_id, organization_id, node_id)?;
    Some(NodeIdentity {
        instance_id: instance_id.into(),
        organization_id: organization_id.into(),
        node_id: node_id.into(),
    })
}

/// Whether a node holding a certificate valid from `not_before` to
/// `not_after` should renew it at `now`: once a third of its lifetime is
/// left, or when it has expired.
pub fn renewal_due(not_before: Timestamp, not_after: Timestamp, now: Timestamp) -> bool {
    let lifetime = not_after.duration_since(not_before);
    now >= not_after - lifetime / 3
}

/// Whether `request` has the shape of a `certificateRequest`: base64url
/// without padding, not empty, at most [`MAX_REQUEST_LEN`] characters.
/// Command still parses and verifies it.
pub fn check_request_shape(request: &str) -> Result<(), String> {
    if request.is_empty() || request.len() > MAX_REQUEST_LEN {
        return Err(format!(
            "certificateRequest must have 1 to {MAX_REQUEST_LEN} characters"
        ));
    }
    if !request
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return Err("certificateRequest must be base64url without padding".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_node_uri_round_trips_and_refuses_ambiguity() {
        let uri = node_uri("cmd-0123456789abcdef", "acme", "build-01").unwrap();
        assert_eq!(uri, "agentux://cmd-0123456789abcdef/acme/build-01");
        assert_eq!(
            parse_node_uri(&uri),
            Some(NodeIdentity {
                instance_id: "cmd-0123456789abcdef".into(),
                organization_id: "acme".into(),
                node_id: "build-01".into(),
            })
        );
        assert_eq!(node_uri("cmd-1", "a/b", "n"), None);
        assert_eq!(node_uri("cmd-1", "", "n"), None);
        for bad in [
            "https://cmd-1/acme/n",
            "agentux://cmd-1/acme",
            "agentux://cmd-1/acme/n/extra",
            "agentux://cmd-1//n",
            "agentux:cmd-1/acme/n",
        ] {
            assert_eq!(parse_node_uri(bad), None, "{bad}");
        }
    }

    #[test]
    fn a_node_renews_once_a_third_of_the_lifetime_is_left() {
        let issued: Timestamp = "2026-12-01T00:00:00Z".parse().unwrap();
        let expires = issued + LIFETIME;
        let at = |days: i64| issued + SignedDuration::from_hours(days * 24);
        assert!(!renewal_due(issued, expires, at(0)));
        assert!(!renewal_due(issued, expires, at(19)));
        assert!(renewal_due(issued, expires, at(20)));
        assert!(renewal_due(issued, expires, at(31)), "expired");
    }

    #[test]
    fn a_request_must_be_unpadded_base64url() {
        assert!(check_request_shape("MIIBAjCBtQIBADA").is_ok());
        assert!(check_request_shape("").is_err());
        assert!(check_request_shape("MIIB+jCB==").is_err());
        assert!(check_request_shape(&"A".repeat(MAX_REQUEST_LEN + 1)).is_err());
    }
}

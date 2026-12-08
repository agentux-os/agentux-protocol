//! Organization tool catalogs and policies (`organization.catalog.v1`,
//! ADR 0021): the bundle an organization gives its nodes, the checks a node
//! makes on `catalog.apply` before it changes anything, and the rule that the
//! stricter of the organization's and the node's own decision wins.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

/// The capability that gates `catalog.apply`.
pub const CAPABILITY: &str = "organization.catalog.v1";
/// The most UTF-8 bytes of a bundle's JSON text.
pub const MAX_CONTENT_BYTES: usize = 256 * 1024;
/// The longest instruction text, in bytes (the Core catalog's limit).
pub const MAX_INSTRUCTION_BYTES: usize = 16 * 1024;
/// The MCP server name a node gives its own agent bus.
pub const RESERVED_NAME: &str = "agentux";

/// The lowercase hex SHA-256 of `content`'s bytes.
pub fn digest(content: &str) -> String {
    Sha256::digest(content.as_bytes())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// An environment variable or header: a plain value, or a secret the node
/// resolves locally.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum EnvValue {
    Plain(String),
    Secret { secret: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Mcp {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub args: Vec<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub env: BTreeMap<String, EnvValue>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub headers: BTreeMap<String, EnvValue>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub harnesses: Option<Vec<String>>,
    #[serde(default)]
    pub locked: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Skill {
    pub name: String,
    pub git: String,
    pub rev: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subdir: Option<String>,
    pub digest: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub harnesses: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fallback: Option<String>,
    #[serde(default)]
    pub locked: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Instruction {
    pub name: String,
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub harnesses: Option<Vec<String>>,
    #[serde(default)]
    pub locked: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Tools {
    #[serde(default)]
    pub mcp: Vec<Mcp>,
    #[serde(default)]
    pub skills: Vec<Skill>,
    #[serde(default)]
    pub instructions: Vec<Instruction>,
}

/// A node policy's answer to a command, ordered from loosest to strictest.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Decision {
    Allow,
    Confirm,
    Deny,
}

/// A tool permission, ordered from loosest to strictest.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Access {
    Allow,
    Ask,
    Deny,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct NodePolicy {
    pub commands: BTreeMap<String, Decision>,
}

/// ACP's tool call categories, as the Core permission rules name them.
pub const CATEGORIES: [&str; 9] = [
    "read", "edit", "delete", "move", "search", "execute", "fetch", "think", "other",
];

/// One level of permission rules: `default` and a rule per category.
pub type Rules = BTreeMap<String, Access>;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Permissions {
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub roles: BTreeMap<String, Rules>,
    #[serde(flatten)]
    pub rules: Rules,
}

/// What an organization gives its nodes. A section left out sets nothing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Bundle {
    pub schema_version: String,
    pub organization_id: String,
    pub catalog_version: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tools: Option<Tools>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node_policy: Option<NodePolicy>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub permissions: Option<Permissions>,
}

/// Why a node refuses a `catalog.apply`; it goes in `error.data`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FailureCode {
    CatalogInvalid,
    CatalogDigestMismatch,
    CatalogStale,
    CatalogUnavailable,
}

impl FailureCode {
    pub fn retryable(self) -> bool {
        self == Self::CatalogUnavailable
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Failure {
    pub code: FailureCode,
    pub message: String,
}

impl Failure {
    pub fn invalid(message: impl Into<String>) -> Self {
        Self {
            code: FailureCode::CatalogInvalid,
            message: message.into(),
        }
    }

    pub fn unavailable(message: impl Into<String>) -> Self {
        Self {
            code: FailureCode::CatalogUnavailable,
            message: message.into(),
        }
    }

    /// `error.data` for a refused apply of `apply_revision`.
    pub fn data(&self, apply_revision: u64) -> Value {
        serde_json::json!({
            "code": self.code,
            "applyRevision": apply_revision,
            "retryable": self.code.retryable(),
        })
    }
}

/// What a node has applied: its `node.hello` `appliedCatalog`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Applied {
    pub organization_id: String,
    pub apply_revision: u64,
    pub catalog_version: u64,
    pub sha256: String,
}

/// A rule of the node's own that overrode the organization's.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Conflict {
    pub section: String,
    pub key: String,
    pub organization: String,
    pub local: String,
    pub effective: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApplyStatus {
    Applied,
    Unchanged,
}

/// The result of an accepted `catalog.apply`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ApplyResult {
    pub organization_id: String,
    pub apply_revision: u64,
    pub catalog_version: u64,
    pub sha256: String,
    pub status: ApplyStatus,
    pub conflicts: Vec<Conflict>,
}

/// An apply that passed every check: the bundle and its identity.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Apply {
    pub applied: Applied,
    pub bundle: Bundle,
    /// The same revision and digest as the one in force: nothing to do.
    pub unchanged: bool,
}

fn name_ok(name: &str) -> bool {
    let bytes = name.as_bytes();
    !bytes.is_empty()
        && bytes.len() <= 64
        && (bytes[0].is_ascii_lowercase() || bytes[0].is_ascii_digit())
        && bytes.iter().all(|b| {
            b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'.' | b'_' | b'-')
        })
}

fn hex(text: &str, len: usize) -> bool {
    text.len() == len
        && text
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn values_ok(values: &BTreeMap<String, EnvValue>) -> bool {
    values.len() <= 64
        && values.iter().all(|(key, value)| {
            let mut chars = key.chars();
            chars
                .next()
                .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
                && key.len() <= 128
                && chars.all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
                && match value {
                    EnvValue::Plain(text) => text.len() <= 4096,
                    EnvValue::Secret { secret } => {
                        !secret.is_empty()
                            && secret.len() <= 128
                            && secret.bytes().all(|b| {
                                b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-')
                            })
                    }
                }
        })
}

fn harnesses_ok(harnesses: &Option<Vec<String>>) -> bool {
    harnesses.as_ref().is_none_or(|list| {
        list.len() <= 32
            && list.iter().all(|h| name_ok(h))
            && list.iter().collect::<BTreeSet<_>>().len() == list.len()
    })
}

fn rules_ok(rules: &Rules) -> bool {
    rules
        .keys()
        .all(|key| key == "default" || CATEGORIES.contains(&key.as_str()))
}

impl Bundle {
    /// Checks every rule of ADR 0021 the schema states, and the ones it
    /// cannot (unique names, the command list, no path-like subdirectories).
    pub fn validate(&self) -> Result<(), String> {
        if self.schema_version != "v1" {
            return Err("bundle schemaVersion must be v1".into());
        }
        if self.organization_id.is_empty() || self.organization_id.chars().count() > 128 {
            return Err("bundle organizationId must contain 1..=128 characters".into());
        }
        if self.catalog_version == 0 {
            return Err("bundle catalogVersion must be positive".into());
        }
        if let Some(tools) = &self.tools {
            validate_tools(tools)?;
        }
        if let Some(policy) = &self.node_policy {
            if policy.commands.contains_key("catalog.apply") {
                return Err("nodePolicy cannot name catalog.apply".into());
            }
            if let Some(unknown) = policy
                .commands
                .keys()
                .find(|method| !crate::methods::COMMANDS.contains(&method.as_str()))
            {
                return Err(format!("nodePolicy names unknown command {unknown}"));
            }
        }
        if let Some(permissions) = &self.permissions
            && (!rules_ok(&permissions.rules)
                || permissions.roles.len() > 64
                || permissions
                    .roles
                    .iter()
                    .any(|(role, rules)| !name_ok(role) || !rules_ok(rules)))
        {
            return Err("permissions name an unknown category or an invalid role".into());
        }
        Ok(())
    }
}

fn validate_tools(tools: &Tools) -> Result<(), String> {
    if tools.mcp.len() > 256 || tools.skills.len() > 64 || tools.instructions.len() > 64 {
        return Err("bundle tools exceed their entry limits".into());
    }
    let mut names = BTreeSet::new();
    for mcp in &tools.mcp {
        if !name_ok(&mcp.name) || mcp.name == RESERVED_NAME || !names.insert(&mcp.name) {
            return Err(format!(
                "MCP server name {:?} is invalid or repeated",
                mcp.name
            ));
        }
        let stdio = mcp
            .command
            .as_ref()
            .is_some_and(|c| !c.is_empty() && c.len() <= 1024)
            && mcp.url.is_none()
            && mcp.headers.is_empty();
        let http = mcp
            .url
            .as_ref()
            .is_some_and(|u| u.starts_with("https://") && u.len() <= 2048)
            && mcp.command.is_none()
            && mcp.args.is_empty()
            && mcp.env.is_empty();
        if !(stdio || http)
            || mcp.args.len() > 64
            || mcp.args.iter().any(|a| a.len() > 4096)
            || !values_ok(&mcp.env)
            || !values_ok(&mcp.headers)
            || !harnesses_ok(&mcp.harnesses)
        {
            return Err(format!(
                "MCP server {} must be a command or an https URL with bounded, named values",
                mcp.name
            ));
        }
    }
    let mut names = BTreeSet::new();
    for skill in &tools.skills {
        let subdir_ok = skill.subdir.as_ref().is_none_or(|subdir| {
            !subdir.is_empty()
                && subdir.len() <= 1024
                && !subdir.starts_with('/')
                && !subdir.split('/').any(|part| part == "..")
        });
        if !name_ok(&skill.name)
            || !names.insert(&skill.name)
            || !(skill.git.starts_with("https://") || skill.git.starts_with("ssh://"))
            || skill.git.len() > 2048
            || !(hex(&skill.rev, 40) || hex(&skill.rev, 64))
            || !skill
                .digest
                .strip_prefix("sha256:")
                .is_some_and(|d| hex(d, 64))
            || !subdir_ok
            || !harnesses_ok(&skill.harnesses)
            || skill
                .fallback
                .as_deref()
                .is_some_and(|f| f != "index" && f != "none")
        {
            return Err(format!(
                "skill {:?} must be a Git repository pinned to a commit and a digest",
                skill.name
            ));
        }
    }
    let mut names = BTreeSet::new();
    for instruction in &tools.instructions {
        if !name_ok(&instruction.name)
            || !names.insert(&instruction.name)
            || instruction.text.is_empty()
            || instruction.text.len() > MAX_INSTRUCTION_BYTES
            || !harnesses_ok(&instruction.harnesses)
        {
            return Err(format!("instruction {:?} is invalid", instruction.name));
        }
    }
    Ok(())
}

/// The checks a node makes on `catalog.apply` params before it changes
/// anything (ADR 0021): the digest of the exact content, the bundle, its
/// organization and version, and the revision against the one in force.
pub fn validate_apply(
    params: &Value,
    organization_id: &str,
    in_force: Option<&Applied>,
) -> Result<Apply, Failure> {
    let number = |key: &str| {
        params
            .get(key)
            .and_then(Value::as_u64)
            .filter(|n| *n >= 1)
            .ok_or_else(|| Failure::invalid(format!("{key} must be a positive integer")))
    };
    let apply_revision = number("applyRevision")?;
    let catalog_version = number("catalogVersion")?;
    let sha256 = params
        .get("sha256")
        .and_then(Value::as_str)
        .filter(|s| hex(s, 64))
        .ok_or_else(|| Failure::invalid("sha256 must be lowercase hexadecimal"))?;
    let content = params
        .get("content")
        .and_then(Value::as_str)
        .filter(|c| !c.is_empty() && c.len() <= MAX_CONTENT_BYTES)
        .ok_or_else(|| Failure::invalid("content must be at most 256 KiB of JSON text"))?;
    if digest(content) != sha256 {
        return Err(Failure {
            code: FailureCode::CatalogDigestMismatch,
            message: "content does not hash to sha256".into(),
        });
    }
    let bundle: Bundle = serde_json::from_str(content)
        .map_err(|error| Failure::invalid(format!("invalid bundle: {error}")))?;
    bundle.validate().map_err(Failure::invalid)?;
    if bundle.organization_id != organization_id
        || params.get("organizationId").and_then(Value::as_str) != Some(organization_id)
    {
        return Err(Failure::invalid(
            "the bundle belongs to another organization",
        ));
    }
    if bundle.catalog_version != catalog_version {
        return Err(Failure::invalid("catalogVersion does not match the bundle"));
    }
    let applied = Applied {
        organization_id: organization_id.into(),
        apply_revision,
        catalog_version,
        sha256: sha256.into(),
    };
    let unchanged = match in_force {
        Some(current) if current.organization_id == organization_id => {
            if apply_revision < current.apply_revision
                || (apply_revision == current.apply_revision && current.sha256 != sha256)
            {
                return Err(Failure {
                    code: FailureCode::CatalogStale,
                    message: format!(
                        "revision {apply_revision} is not newer than the applied {}",
                        current.apply_revision
                    ),
                });
            }
            apply_revision == current.apply_revision
        }
        _ => false,
    };
    Ok(Apply {
        applied,
        bundle,
        unchanged,
    })
}

/// The stricter of two node policy decisions.
pub fn stricter_decision(organization: Decision, local: Decision) -> Decision {
    organization.max(local)
}

/// The stricter of two tool permissions.
pub fn stricter_access(organization: Access, local: Access) -> Access {
    organization.max(local)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn bundle() -> Value {
        json!({
            "schemaVersion": "v1", "organizationId": "org-1", "catalogVersion": 3,
            "tools": {
                "mcp": [
                    {"name": "github", "command": "github-mcp-server", "args": ["stdio"],
                     "env": {"GITHUB_PERSONAL_ACCESS_TOKEN": {"secret": "GITHUB_TOKEN"}, "GITHUB_TOOLSETS": "repos"}},
                    {"name": "docs", "url": "https://docs.example.com/mcp",
                     "headers": {"Authorization": {"secret": "DOCS_TOKEN"}}, "harnesses": ["codex"], "locked": true}
                ],
                "skills": [{"name": "review", "git": "https://example.com/skills.git",
                    "rev": "0123456789abcdef0123456789abcdef01234567", "subdir": "review",
                    "digest": format!("sha256:{}", "a".repeat(64))}],
                "instructions": [{"name": "house-style", "text": "Write commits in English."}]
            },
            "nodePolicy": {"commands": {"run.start": "confirm", "limits.clear": "deny"}},
            "permissions": {"default": "ask", "read": "allow", "roles": {"reviewer": {"edit": "deny"}}}
        })
    }

    fn apply(bundle: &Value, revision: u64) -> Value {
        let content = bundle.to_string();
        json!({
            "organizationId": "org-1", "applyRevision": revision,
            "catalogVersion": bundle["catalogVersion"], "sha256": digest(&content), "content": content,
        })
    }

    #[test]
    fn a_valid_bundle_round_trips_and_applies_once() {
        let request = apply(&bundle(), 5);
        let accepted = validate_apply(&request, "org-1", None).unwrap();
        assert!(!accepted.unchanged);
        assert_eq!(accepted.applied.catalog_version, 3);
        let tools = accepted.bundle.tools.as_ref().unwrap();
        assert_eq!(
            tools.mcp[0].env["GITHUB_PERSONAL_ACCESS_TOKEN"],
            EnvValue::Secret {
                secret: "GITHUB_TOKEN".into()
            }
        );
        let permissions = accepted.bundle.permissions.as_ref().unwrap();
        assert_eq!(permissions.rules["default"], Access::Ask);
        assert_eq!(permissions.roles["reviewer"]["edit"], Access::Deny);
        let again = validate_apply(&request, "org-1", Some(&accepted.applied)).unwrap();
        assert!(again.unchanged, "the same revision and digest is a no-op");
    }

    #[test]
    fn older_or_conflicting_revisions_are_stale_and_rollback_is_a_newer_one() {
        let current = validate_apply(&apply(&bundle(), 5), "org-1", None)
            .unwrap()
            .applied;
        let code = |request: &Value| {
            validate_apply(request, "org-1", Some(&current))
                .unwrap_err()
                .code
        };
        assert_eq!(code(&apply(&bundle(), 4)), FailureCode::CatalogStale);
        let mut other = bundle();
        other["catalogVersion"] = json!(2);
        assert_eq!(code(&apply(&other, 5)), FailureCode::CatalogStale);
        let rollback = validate_apply(&apply(&other, 6), "org-1", Some(&current)).unwrap();
        assert_eq!(rollback.applied.catalog_version, 2);
        assert!(!rollback.unchanged);
    }

    #[test]
    fn the_digest_organization_and_version_must_match() {
        let mut tampered = apply(&bundle(), 1);
        tampered["content"] = json!(
            tampered["content"]
                .as_str()
                .unwrap()
                .replace("repos", "admin")
        );
        assert_eq!(
            validate_apply(&tampered, "org-1", None).unwrap_err().code,
            FailureCode::CatalogDigestMismatch
        );
        assert_eq!(
            validate_apply(&apply(&bundle(), 1), "org-2", None)
                .unwrap_err()
                .code,
            FailureCode::CatalogInvalid
        );
        let mut version = apply(&bundle(), 1);
        version["catalogVersion"] = json!(4);
        assert_eq!(
            validate_apply(&version, "org-1", None).unwrap_err().code,
            FailureCode::CatalogInvalid
        );
    }

    #[test]
    fn bundles_cannot_name_paths_reserved_names_or_their_own_apply() {
        let changes: [fn(&mut Value); 12] = [
            |b| b["nodePolicy"]["commands"]["catalog.apply"] = json!("deny"),
            |b| b["nodePolicy"]["commands"]["shell.exec"] = json!("allow"),
            |b| b["tools"]["mcp"][0]["name"] = json!("agentux"),
            |b| b["tools"]["mcp"][1]["name"] = json!("github"),
            |b| b["tools"]["mcp"][1]["url"] = json!("http://docs.example.com"),
            |b| b["tools"]["mcp"][0]["url"] = json!("https://both.example.com"),
            |b| b["tools"]["skills"][0]["path"] = json!("/etc"),
            |b| b["tools"]["skills"][0]["subdir"] = json!("../../etc"),
            |b| b["tools"]["skills"][0]["rev"] = json!("main"),
            |b| b["permissions"]["network"] = json!("allow"),
            |b| b["tools"]["mcp"][0]["env"]["X"] = json!({"secret": "a b"}),
            |b| b["unknown"] = json!(true),
        ];
        for (index, change) in changes.iter().enumerate() {
            let mut bundle = bundle();
            change(&mut bundle);
            assert_eq!(
                validate_apply(&apply(&bundle, 1), "org-1", None)
                    .unwrap_err()
                    .code,
                FailureCode::CatalogInvalid,
                "change {index}"
            );
        }
    }

    #[test]
    fn the_stricter_rule_wins_and_failures_say_whether_to_retry() {
        assert_eq!(
            stricter_decision(Decision::Allow, Decision::Deny),
            Decision::Deny
        );
        assert_eq!(
            stricter_decision(Decision::Confirm, Decision::Allow),
            Decision::Confirm
        );
        assert_eq!(stricter_access(Access::Ask, Access::Allow), Access::Ask);
        assert_eq!(stricter_access(Access::Deny, Access::Ask), Access::Deny);
        assert_eq!(
            Failure::unavailable("").data(7),
            json!({"code": "catalog_unavailable", "applyRevision": 7, "retryable": true})
        );
        assert!(!FailureCode::CatalogStale.retryable());
    }
}

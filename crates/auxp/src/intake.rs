//! Mission intake drafting (agentux ADR 0028, option 1): a designated node's
//! agent reads the operator's goal and drafts the same guided intake proposal
//! that the operator reviews and confirms in the Console.

use std::collections::HashSet;

use serde::{Deserialize, Serialize};

/// The capability that negotiates `intake.draft`.
pub const CAPABILITY: &str = "intake.draft.v1";

/// The Command-to-node request that drafts a mission intake proposal.
pub const METHOD: &str = "intake.draft";

pub const MAX_GOAL_CHARS: usize = 4_000;
pub const MAX_MISSIONS: usize = 100;
pub const MAX_REPOSITORIES: usize = 100;
pub const MAX_NODES: usize = 200;

pub const STATUS_DRAFTED: &str = "drafted";
pub const STATUS_NO_MISSION_FITS: &str = "no_mission_fits";

/// One startable mission from the organization's published definition.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DraftMission {
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub area: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub success_criteria: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub required_harnesses: Vec<String>,
}

/// Request parameters for `intake.draft`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DraftParams {
    pub goal: String,
    pub missions: Vec<DraftMission>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub repositories: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub nodes: Vec<String>,
}

/// Drafted intake form values suggested by a node's agent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DraftProposal {
    pub mission_id: String,
    pub prompt: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub repository: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node_id: Option<String>,
}

/// Result returned by `intake.draft`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DraftResult {
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub draft: Option<DraftProposal>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub harness: Option<String>,
}

/// Checks bounds and required fields of an `intake.draft` request.
pub fn validate_params(params: &DraftParams) -> Result<(), String> {
    let goal = params.goal.trim();
    if goal.is_empty() {
        return Err("intake.draft goal must not be empty".into());
    }
    if params.goal.chars().count() > MAX_GOAL_CHARS {
        return Err(format!(
            "intake.draft goal must be at most {MAX_GOAL_CHARS} characters"
        ));
    }
    if params.missions.is_empty() || params.missions.len() > MAX_MISSIONS {
        return Err(format!(
            "intake.draft missions must contain 1..={MAX_MISSIONS} items"
        ));
    }
    let mut seen = HashSet::new();
    for mission in &params.missions {
        let id = mission.id.trim();
        if id.is_empty() {
            return Err("intake.draft mission id must not be empty".into());
        }
        if mission.name.trim().is_empty() {
            return Err(format!(
                "intake.draft mission {id:?} name must not be empty"
            ));
        }
        if !seen.insert(id) {
            return Err(format!("intake.draft mission id {id:?} appears twice"));
        }
    }
    if params.repositories.len() > MAX_REPOSITORIES {
        return Err(format!(
            "intake.draft repositories must contain at most {MAX_REPOSITORIES} items"
        ));
    }
    if params.repositories.iter().any(|r| r.trim().is_empty()) {
        return Err("intake.draft repository entries must not be empty".into());
    }
    if params.nodes.len() > MAX_NODES {
        return Err(format!(
            "intake.draft nodes must contain at most {MAX_NODES} items"
        ));
    }
    if params.nodes.iter().any(|n| n.trim().is_empty()) {
        return Err("intake.draft node entries must not be empty".into());
    }
    Ok(())
}

/// Checks an `intake.draft` result against the missions the operator may start.
pub fn validate_result(result: &DraftResult, allowed_missions: &[&str]) -> Result<(), String> {
    match result.status.as_str() {
        STATUS_DRAFTED => {
            let draft = result
                .draft
                .as_ref()
                .ok_or("intake.draft result with status drafted requires draft")?;
            if draft.mission_id.trim().is_empty() {
                return Err("intake.draft draft.missionId must not be empty".into());
            }
            if !allowed_missions.contains(&draft.mission_id.as_str()) {
                return Err(format!(
                    "intake.draft draft.missionId {:?} is not an allowed mission",
                    draft.mission_id
                ));
            }
            if draft.prompt.trim().is_empty() {
                return Err("intake.draft draft.prompt must not be empty".into());
            }
            Ok(())
        }
        STATUS_NO_MISSION_FITS => {
            if result.draft.is_some() {
                return Err(
                    "intake.draft result with status no_mission_fits must omit draft".into(),
                );
            }
            if result
                .reason
                .as_deref()
                .is_none_or(|reason| reason.trim().is_empty())
            {
                return Err(
                    "intake.draft result with status no_mission_fits requires reason".into(),
                );
            }
            Ok(())
        }
        other => Err(format!("unknown intake.draft status {other:?}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_params() -> DraftParams {
        DraftParams {
            goal: "Fix the login error reported by customers".into(),
            missions: vec![DraftMission {
                id: "fix-bug".into(),
                name: "Fix a reported bug".into(),
                area: Some("Engineering".into()),
                success_criteria: vec!["tests_green".into()],
                required_harnesses: vec!["codex".into()],
            }],
            repositories: vec!["https://git.example.org/acme/app.git".into()],
            nodes: vec!["node-1".into()],
        }
    }

    #[test]
    fn validates_params_and_bounds() {
        assert!(validate_params(&sample_params()).is_ok());

        let mut blank = sample_params();
        blank.goal = "   ".into();
        assert!(validate_params(&blank).is_err());

        let mut too_long = sample_params();
        too_long.goal = "a".repeat(MAX_GOAL_CHARS + 1);
        assert!(validate_params(&too_long).is_err());

        let mut no_missions = sample_params();
        no_missions.missions.clear();
        assert!(validate_params(&no_missions).is_err());

        let mut dup = sample_params();
        dup.missions.push(dup.missions[0].clone());
        assert!(validate_params(&dup).is_err());

        let mut too_many_repos = sample_params();
        too_many_repos.repositories = (0..=MAX_REPOSITORIES).map(|i| format!("r{i}")).collect();
        assert!(validate_params(&too_many_repos).is_err());

        let mut too_many_nodes = sample_params();
        too_many_nodes.nodes = (0..=MAX_NODES).map(|i| format!("n{i}")).collect();
        assert!(validate_params(&too_many_nodes).is_err());
    }

    #[test]
    fn validates_drafted_and_no_mission_fits_results() {
        let drafted = DraftResult {
            status: STATUS_DRAFTED.into(),
            draft: Some(DraftProposal {
                mission_id: "fix-bug".into(),
                prompt: "Investigate and fix login error".into(),
                repository: "https://git.example.org/acme/app.git".into(),
                title: Some("Fix login".into()),
                node_id: Some("node-1".into()),
            }),
            reason: None,
            harness: Some("codex".into()),
        };
        assert!(validate_result(&drafted, &["fix-bug"]).is_ok());
        assert!(validate_result(&drafted, &["other"]).is_err());

        let no_fit = DraftResult {
            status: STATUS_NO_MISSION_FITS.into(),
            draft: None,
            reason: Some("No mission handles payroll exports".into()),
            harness: Some("codex".into()),
        };
        assert!(validate_result(&no_fit, &["fix-bug"]).is_ok());

        let bad_no_fit = DraftResult {
            reason: None,
            ..no_fit.clone()
        };
        assert!(validate_result(&bad_no_fit, &["fix-bug"]).is_err());

        let bad_both = DraftResult {
            draft: drafted.draft.clone(),
            ..no_fit
        };
        assert!(validate_result(&bad_both, &["fix-bug"]).is_err());
    }
}

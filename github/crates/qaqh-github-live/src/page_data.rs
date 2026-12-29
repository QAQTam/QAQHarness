use std::collections::BTreeMap;

use qaqh_github_types::{
    CheckSummary, MergeBoxSummary, RepoSlug, RunConclusion, RunStatus, parse_run_conclusion,
    parse_run_status,
};
use serde::Deserialize;

use crate::error::LiveError;
use crate::http::{GetOptions, WebHttpClient};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatusChecksSnapshot {
    pub alive_channels: BTreeMap<String, String>,
    pub checks: Vec<CheckSummary>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DiffstatSummary {
    pub additions: u64,
    pub deletions: u64,
    pub changed_files: u64,
}

pub async fn pull_status_checks(
    client: &WebHttpClient,
    slug: &RepoSlug,
    pr_number: u64,
) -> Result<StatusChecksSnapshot, LiveError> {
    if pr_number == 0 {
        return Err(LiveError::InvalidInput("pr_number must be > 0".into()));
    }
    #[derive(Deserialize)]
    struct CheckWire {
        #[serde(rename = "displayName")]
        display_name: String,
        state: String,
        #[serde(rename = "isRequired", default)]
        is_required: bool,
        #[serde(rename = "checkRunId")]
        check_run_id: Option<u64>,
        #[serde(rename = "targetUrl")]
        target_url: Option<String>,
        #[serde(rename = "durationInSeconds")]
        duration_in_seconds: Option<u64>,
        #[serde(rename = "additionalContext")]
        additional_context: Option<String>,
    }
    #[derive(Deserialize)]
    struct Envelope {
        #[serde(rename = "aliveChannels", default)]
        alive_channels: BTreeMap<String, Option<String>>,
        #[serde(rename = "statusChecks", default)]
        status_checks: Vec<CheckWire>,
    }

    let path = format!(
        "/{}/{}/pull/{pr_number}/page_data/status_checks",
        slug.owner(),
        slug.repo()
    );
    let env: Envelope = client.get_json(&path, GetOptions::default()).await?;

    let alive_channels = env
        .alive_channels
        .into_iter()
        .filter_map(|(k, v)| v.filter(|s| !s.is_empty()).map(|s| (k, s)))
        .collect();

    let checks = env
        .status_checks
        .into_iter()
        .map(|c| {
            let (status, conclusion) = split_page_data_state(&c.state);
            let run_id = c
                .target_url
                .as_deref()
                .and_then(extract_run_id_from_target_url);
            let target_url = c.target_url.map(|u| {
                if u.starts_with('/') {
                    format!("https://github.com{u}")
                } else {
                    u
                }
            });
            CheckSummary {
                display_name: c.display_name,
                state_label: c.state,
                status,
                conclusion,
                is_required: Some(c.is_required),
                check_run_id: c.check_run_id,
                run_id,
                target_url,
                duration_secs: c.duration_in_seconds,
                additional_context: c.additional_context,
            }
        })
        .collect();

    Ok(StatusChecksSnapshot {
        alive_channels,
        checks,
    })
}

pub async fn pull_merge_box(
    client: &WebHttpClient,
    slug: &RepoSlug,
    pr_number: u64,
    merge_method: &str,
) -> Result<MergeBoxSummary, LiveError> {
    if pr_number == 0 {
        return Err(LiveError::InvalidInput("pr_number must be > 0".into()));
    }
    let method = match merge_method.to_ascii_uppercase().as_str() {
        "MERGE" => "MERGE",
        "REBASE" => "REBASE",
        _ => "SQUASH",
    };
    #[derive(Deserialize)]
    struct PrWire {
        #[serde(rename = "headRefOid")]
        head_ref_oid: String,
        #[serde(rename = "headRefName")]
        head_ref_name: String,
        #[serde(rename = "baseRefName")]
        base_ref_name: String,
        #[serde(rename = "isDraft", default)]
        is_draft: bool,
        #[serde(rename = "isInMergeQueue", default)]
        is_in_merge_queue: bool,
        #[serde(rename = "mergeBoxAliveChannels", default)]
        merge_box_alive_channels: BTreeMap<String, Option<String>>,
    }
    #[derive(Deserialize)]
    struct Envelope {
        #[serde(rename = "pullRequest")]
        pull_request: PrWire,
    }

    let path = format!(
        "/{}/{}/pull/{pr_number}/page_data/merge_box?merge_method={method}&bypass_requirements=false",
        slug.owner(),
        slug.repo()
    );
    let env: Envelope = client.get_json(&path, GetOptions::default()).await?;
    let pr = env.pull_request;
    Ok(MergeBoxSummary {
        head_sha: pr.head_ref_oid,
        head_ref: pr.head_ref_name,
        base_ref: pr.base_ref_name,
        is_draft: pr.is_draft,
        is_in_merge_queue: pr.is_in_merge_queue,
        alive_channels: pr
            .merge_box_alive_channels
            .into_values()
            .flatten()
            .filter(|s| !s.is_empty())
            .collect(),
    })
}

pub async fn pull_diffstat(
    client: &WebHttpClient,
    slug: &RepoSlug,
    pr_number: u64,
) -> Result<DiffstatSummary, LiveError> {
    if pr_number == 0 {
        return Err(LiveError::InvalidInput("pr_number must be > 0".into()));
    }
    #[derive(Deserialize)]
    struct Wire {
        #[serde(default)]
        additions: u64,
        #[serde(default)]
        deletions: u64,
        #[serde(rename = "changedFiles", default)]
        changed_files: u64,
    }
    let path = format!(
        "/{}/{}/pull/{pr_number}/page_data/diffstat",
        slug.owner(),
        slug.repo()
    );
    let wire: Wire = client.get_json(&path, GetOptions::default()).await?;
    Ok(DiffstatSummary {
        additions: wire.additions,
        deletions: wire.deletions,
        changed_files: wire.changed_files,
    })
}

pub async fn pull_tab_counts(
    client: &WebHttpClient,
    slug: &RepoSlug,
    pr_number: u64,
) -> Result<BTreeMap<String, u64>, LiveError> {
    if pr_number == 0 {
        return Err(LiveError::InvalidInput("pr_number must be > 0".into()));
    }
    let path = format!(
        "/{}/{}/pull/{pr_number}/page_data/tab_counts",
        slug.owner(),
        slug.repo()
    );
    client.get_json(&path, GetOptions::default()).await
}

fn split_page_data_state(raw: &str) -> (RunStatus, Option<RunConclusion>) {
    let status = parse_run_status(raw);
    if status != RunStatus::Unknown {
        return (status, None);
    }
    let conclusion = parse_run_conclusion(raw);
    if conclusion != RunConclusion::Unknown {
        return (RunStatus::Completed, Some(conclusion));
    }
    (RunStatus::Unknown, None)
}

fn extract_run_id_from_target_url(target_url: &str) -> Option<u64> {
    let (_, after) = target_url.split_once("/actions/runs/")?;
    let digits: String = after.chars().take_while(|c| c.is_ascii_digit()).collect();
    digits.parse::<u64>().ok().filter(|n| *n > 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_page_data_states_and_extracts_run_ids() {
        assert_eq!(split_page_data_state("IN_PROGRESS"), (RunStatus::InProgress, None));
        assert_eq!(
            split_page_data_state("SUCCESS"),
            (RunStatus::Completed, Some(RunConclusion::Success))
        );
        assert_eq!(
            extract_run_id_from_target_url(
                "/oven-sh/bun/actions/runs/52324826200/job/161828498411?pr=51849"
            ),
            Some(52324826200)
        );
        assert_eq!(
            extract_run_id_from_target_url("https://buildkite.com/bun/bun/builds/152146"),
            None
        );
    }
}

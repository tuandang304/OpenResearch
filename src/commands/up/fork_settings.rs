//! Settings routes owned by the tuandang304 fork: research tools, harness
//! accounts, cross-harness review, sub-agent limits and compute routing, plus the compute
//! routes in `fork_compute`. `up.rs` mounts them all with one
//! `.merge(fork_settings::routes())`. See `docs/fork-maintenance.md`.

use super::*;
use crate::commands::discover::extra_sources;

pub(super) fn routes() -> Router<Server> {
    Router::new()
        .route(
            "/api/chat/sessions/{id}/run-commands",
            get(chat_run_commands),
        )
        .route(
            "/api/chat/sessions/{id}/permission-grants/take",
            post(take_permission_grant),
        )
        .route(
            "/api/projects/{id}/metrics",
            get(research_tools::project_metrics),
        )
        .route(
            "/api/runs/{id}/metrics",
            get(research_tools::run_metrics).post(research_tools::import_metrics),
        )
        .route(
            "/api/settings/compute/doctor/{backend}",
            post(research_tools::compute_doctor),
        )
        .route(
            "/api/settings/cross-harness",
            get(cross_harness_settings).post(set_cross_harness_settings),
        )
        .route(
            "/api/settings/delegation-policy",
            get(delegation_policy_settings).post(set_delegation_policy_settings),
        )
        .route(
            "/api/settings/compute-routing",
            get(compute_routing_settings).post(set_compute_routing_settings),
        )
        .route(
            "/api/harnesses/accounts",
            get(harness_accounts::list).post(harness_accounts::add),
        )
        .route(
            "/api/harnesses/accounts/update",
            post(harness_accounts::update),
        )
        .route(
            "/api/harnesses/accounts/remove",
            post(harness_accounts::remove),
        )
        .route(
            "/api/harnesses/accounts/login",
            get(harness_accounts::login),
        )
        .route(
            "/api/settings/fork-lit-sources",
            get(fork_lit_sources_settings).post(set_fork_lit_sources_settings),
        )
        .route(
            "/api/chat/sessions/{id}/handoff",
            post(handoff_chat_session),
        )
        .route(
            "/api/chat/sessions/{id}/permissions",
            get(chat_permissions).post(edit_chat_permission),
        )
        .merge(compute::commands::fork::routes())
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct HandoffChatReq {
    harness: String,
    model: Option<String>,
    service_tier: Option<String>,
    permission_mode: Option<String>,
    reasoning_level: Option<String>,
}

/// Continue `id` in a new chat on another harness. The original is left
/// untouched; the new chat gets a transcript snapshot as its first-turn
/// context and a worktree seeded from the original's current checkout.
async fn handoff_chat_session(
    State(state): State<Server>,
    Path(id): Path<String>,
    Json(req): Json<HandoffChatReq>,
) -> ApiResult {
    state.lifecycle.reject_if_moving()?;
    let parent = crate::OWNERS
        .chats
        .get_chat_session(&Store::open()?, &id)?
        .ok_or_else(|| not_found("chat session"))?;
    if parent.side_parent_session_id.is_some() {
        return Err(bad_request(
            "a side chat cannot be continued on another harness",
        ));
    }
    let harness = agents::Harness::stored(&req.harness);
    if harness == parent.harness {
        return Err(bad_request("the chat already runs on this harness"));
    }
    let _admission = state.lifecycle.admit_project(&parent.project_id)?;
    let catalog = state.harnesses.payload(&Default::default()).await;
    let session = chats::commands::build_chat_session(
        &catalog,
        chats::commands::CreateChatSessionReq {
            profile: None,
            project_id: parent.project_id.clone(),
            harness: Some(harness),
            model: req.model,
            service_tier: req.service_tier,
            permission_mode: req.permission_mode,
            plan_mode: false,
            reasoning_level: req.reasoning_level,
            disabled_lit_sources: None,
        },
    )?;
    let session = state.chat.open_handoff_chat(&parent, session).await?;
    Ok(Json(json!({ "session": session })))
}

async fn chat_permissions(State(state): State<Server>, Path(id): Path<String>) -> ApiResult {
    let view = state
        .chat
        .permissions(&id)
        .await
        .map_err(|error| bad_request(format!("{error:#}")))?;
    Ok(Json(serde_json::to_value(view).map_err(bad_request)?))
}

async fn edit_chat_permission(
    State(state): State<Server>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Json(edit): Json<chats::permissions::RuleEdit>,
) -> ApiResult {
    state.lifecycle.reject_if_stopping()?;
    if !headers.contains_key(header::ORIGIN) {
        return Err(ApiError(
            StatusCode::FORBIDDEN,
            "Permission rules change only from the OpenResearch window.".into(),
        ));
    }
    let applied = state
        .chat
        .edit_permission(&id, edit)
        .await
        .map_err(|error| bad_request(format!("{error:#}")))?;
    let view = state
        .chat
        .permissions(&id)
        .await
        .map_err(|error| bad_request(format!("{error:#}")))?;
    Ok(Json(json!({ "applied": applied, "permissions": view })))
}

/// arXiv and Semantic Scholar toggles, kept apart from upstream's four so the
/// upstream `/api/settings/lit-sources` request shape stays unchanged.
fn fork_lit_sources_json() -> Result<Value> {
    let disabled = system::settings::read()?.disabled_lit_sources;
    let enabled = |name: &str| !disabled.iter().any(|d| d == name);
    Ok(json!({
        "arxiv": enabled(extra_sources::ARXIV),
        "semanticscholar": enabled(extra_sources::SEMANTIC_SCHOLAR),
    }))
}

async fn fork_lit_sources_settings() -> ApiResult {
    tokio::task::spawn_blocking(|| Ok(Json(fork_lit_sources_json()?)))
        .await
        .map_err(|e| ApiError::from(anyhow!("lit-sources task failed: {e}")))?
}

#[derive(Deserialize)]
struct SetForkLitSourcesReq {
    arxiv: bool,
    semanticscholar: bool,
}

async fn set_fork_lit_sources_settings(Json(req): Json<SetForkLitSourcesReq>) -> ApiResult {
    tokio::task::spawn_blocking(move || {
        let fork = [
            (req.arxiv, extra_sources::ARXIV),
            (req.semanticscholar, extra_sources::SEMANTIC_SCHOLAR),
        ];
        let mut disabled: Vec<String> = system::settings::read()?
            .disabled_lit_sources
            .into_iter()
            .filter(|name| !fork.iter().any(|(_, source)| source == name))
            .collect();
        disabled.extend(
            fork.iter()
                .filter(|(enabled, _)| !enabled)
                .map(|(_, source)| source.to_string()),
        );
        system::settings::update(|settings| settings.disabled_lit_sources = disabled)
            .map_err(|e| ApiError::from(anyhow!("could not save literature sources: {e}")))?;
        Ok(Json(fork_lit_sources_json()?))
    })
    .await
    .map_err(|e| ApiError::from(anyhow!("lit-sources task failed: {e}")))?
}

fn cross_harness_settings_json() -> Value {
    json!({
        "enabled": crate::config::cross_harness_review(),
        "excluded": crate::config::cross_harness_excluded(),
    })
}

async fn cross_harness_settings() -> ApiResult {
    Ok(Json(cross_harness_settings_json()))
}

#[derive(Deserialize)]
struct SetCrossHarnessReq {
    enabled: Option<bool>,
    /// Replaces the whole list of harnesses turned off for review.
    excluded: Option<Vec<String>>,
}

/// Takes effect for each session at its next playbook rewrite.
async fn set_cross_harness_settings(Json(req): Json<SetCrossHarnessReq>) -> ApiResult {
    tokio::task::spawn_blocking(move || {
        let save = |error: system::error::Error| {
            ApiError::from(anyhow!("could not save the cross-harness setting: {error}"))
        };
        if let Some(excluded) = req.excluded {
            if let Some(unknown) = excluded
                .iter()
                .find(|id| agents::agent(&agents::Harness::stored(id)).is_none())
            {
                return Err(ApiError::from(anyhow!("Unknown harness {unknown}.")));
            }
            crate::config::set_cross_harness_excluded(excluded).map_err(save)?;
        }
        if let Some(enabled) = req.enabled {
            crate::config::set_cross_harness_review(enabled).map_err(save)?;
        }
        Ok(Json(cross_harness_settings_json()))
    })
    .await
    .map_err(|e| ApiError::from(anyhow!("cross-harness task failed: {e}")))?
}

async fn delegation_policy_settings() -> ApiResult {
    tokio::task::spawn_blocking(|| Ok(Json(json!(crate::config::delegation_policy()))))
        .await
        .map_err(|e| ApiError::from(anyhow!("sub-agent limits task failed: {e}")))?
}

/// Replaces the whole policy. The playbook and Claude Code's subagent model
/// follow at each session's next playbook rewrite or CLI restart.
async fn set_delegation_policy_settings(
    Json(policy): Json<agents::delegation_policy::DelegationPolicy>,
) -> ApiResult {
    tokio::task::spawn_blocking(move || {
        let policy = policy
            .normalized(|id| agents::agent(&agents::Harness::stored(id)).is_some())
            .map_err(|error| ApiError::from(anyhow!(error)))?;
        crate::config::set_delegation_policy(policy).map_err(|error| {
            ApiError::from(anyhow!("could not save the sub-agent limits: {error}"))
        })?;
        Ok(Json(json!(crate::config::delegation_policy())))
    })
    .await
    .map_err(|e| ApiError::from(anyhow!("sub-agent limits task failed: {e}")))?
}

fn compute_routing_settings_json() -> Value {
    json!({
        "enabled": crate::config::compute_routing(),
        "excluded": crate::config::compute_routing_excluded(),
    })
}

async fn compute_routing_settings() -> ApiResult {
    Ok(Json(compute_routing_settings_json()))
}

#[derive(Deserialize)]
struct SetComputeRoutingReq {
    enabled: Option<bool>,
    /// Replaces the whole list of backends kept out of routing.
    excluded: Option<Vec<String>>,
}

/// Takes effect for each session at its next playbook rewrite.
async fn set_compute_routing_settings(Json(req): Json<SetComputeRoutingReq>) -> ApiResult {
    tokio::task::spawn_blocking(move || {
        let save = |error: system::error::Error| {
            ApiError::from(anyhow!(
                "could not save the compute routing setting: {error}"
            ))
        };
        if let Some(excluded) = req.excluded {
            if let Some(unknown) = excluded
                .iter()
                .find(|id| !compute::BACKENDS.contains(&id.as_str()))
            {
                return Err(ApiError::from(anyhow!(
                    "Unknown compute backend {unknown}."
                )));
            }
            crate::config::set_compute_routing_excluded(excluded).map_err(save)?;
        }
        if let Some(enabled) = req.enabled {
            crate::config::set_compute_routing(enabled).map_err(save)?;
        }
        Ok(Json(compute_routing_settings_json()))
    })
    .await
    .map_err(|e| ApiError::from(anyhow!("compute routing task failed: {e}")))?
}

async fn chat_run_commands(Path(id): Path<String>) -> ApiResult {
    tokio::task::spawn_blocking(move || {
        let store = Store::open()?;
        Ok(Json(json!(
            crate::commands::launch_gate::project_run_commands(&store, &id)?
        )))
    })
    .await
    .map_err(|error| ApiError::from(anyhow!("run commands task failed: {error}")))?
}

#[derive(Deserialize)]
struct TakeGrantReq {
    tool: String,
    key: String,
}

async fn take_permission_grant(Path(id): Path<String>, Json(req): Json<TakeGrantReq>) -> ApiResult {
    tokio::task::spawn_blocking(move || {
        Ok(Json(json!(chats::permissions::take_stored_grant(
            &id, &req.tool, &req.key
        )?)))
    })
    .await
    .map_err(|error| ApiError::from(anyhow!("permission grant task failed: {error}")))?
}

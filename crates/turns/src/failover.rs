use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use serde_json::json;
use tokio::sync::mpsc;

use crate::ctx::{TurnCtx, TurnOverrides};
use crate::db::TurnsDb;
use crate::slot::TurnState;
use crate::steer::SteerReceiver;
use crate::{sink, Turns};
use agents::accounts;
use agents::contract::DeliveryState;
use agents::transcript::WirePart;
use agents::{CarriedPermission, Harness, TurnFailure, TurnResult};
use store::Store;

/// Where a turn that stopped on a usage limit continues.
pub enum FailoverStep {
    /// Another harness, with the permission settings carried over.
    Harness(String, String, CarriedPermission),
    /// Another account of the same harness, on `model` when the switch moves
    /// to another quota pool.
    Account {
        account: String,
        model: Option<String>,
        reason: String,
    },
}

/// How long a failover waits to learn whether the next harness is ready.
const FAILOVER_DETECT_TIMEOUT: Duration = Duration::from_secs(30);

pub async fn run_harness_turn(ctx: &mut TurnCtx) -> TurnResult {
    if let Some(Err(error)) = ctx
        .profile
        .as_deref()
        .map(|id| agents::profiles::home(id, &ctx.harness))
    {
        return Err(TurnFailure {
            kind: "profile_removed",
            message: error.to_string(),
            delivery: DeliveryState::NotSent,
        });
    }
    match sink::session_harness(ctx.host.owners.chats, &ctx.harness, &ctx.session_id) {
        Some(harness) => {
            // Last line of defence for paths that skip `send_message_showing`
            // (recovery, queued and stored turns): never pass a model to a
            // harness that cannot serve it.
            if let Some(model) = ctx.model.as_deref() {
                if let Err(mismatch) =
                    agents::check_model_for_harness(&ctx.harness.to_string(), model)
                {
                    return Err(TurnFailure {
                        kind: "model_harness_mismatch",
                        message: mismatch.to_string(),
                        delivery: DeliveryState::Rejected,
                    });
                }
            }
            sink::run_turn(harness.as_ref(), ctx).await
        }
        None => Err(TurnFailure {
            kind: "unknown_harness",
            message: agents::unknown_agent(&ctx.harness).to_string(),
            delivery: DeliveryState::Rejected,
        }),
    }
}

/// Run `ctx` on its harness, then keep it going on another account or
/// harness each time it stops on a usage limit and the user's failover
/// settings offer one.
pub async fn run_with_failover(ctx: &mut TurnCtx) -> TurnResult {
    // Captured before the harness runs: it may rewrite both.
    let base_text = ctx.text.clone();
    ctx.select_account();
    let mut result = run_harness_turn(ctx).await;
    ctx.record_account_attempt(&result);
    let mut tried = vec![ctx.harness.to_string()];
    let mut tried_accounts = Vec::new();
    while let Some(step) = ctx
        .host
        .clone()
        .failover_target(ctx, &result, &mut tried, &mut tried_accounts)
        .await
    {
        match step {
            FailoverStep::Harness(next, reason, permission) => {
                ctx.fail_over(&next, &reason, permission, &base_text);
                ctx.select_account();
                ctx.host.clone().refresh_steering(ctx);
            }
            FailoverStep::Account {
                account,
                model,
                reason,
            } => ctx.switch_account(&account, model, &reason, &base_text),
        }
        result = run_harness_turn(ctx).await;
        ctx.record_account_attempt(&result);
    }
    result
}

impl Turns {
    /// The harness to continue a turn on after it stopped on a usage limit,
    /// with the failure that caused the switch. `None` when the failure is not
    /// a limit, failover is off, the turn was interrupted, or no other
    /// harness is ready. Harnesses checked here are added to `tried`.
    async fn failover_target(
        self: Arc<Self>,
        ctx: &TurnCtx,
        result: &TurnResult,
        tried: &mut Vec<String>,
        tried_accounts: &mut Vec<(String, String)>,
    ) -> Option<FailoverStep> {
        let (kind, message) = match (&ctx.terminal_error, result) {
            (Some((kind, message)), _) => (kind.as_str(), message.as_str()),
            (None, Err(failure)) => (failure.kind, failure.message.as_str()),
            (None, Ok(_)) => return None,
        };
        if !agents::is_usage_limit_failure(kind, message) {
            return None;
        }
        let harness = ctx.harness.to_string();
        // Another account of the same harness keeps the chat where it is.
        if let Some(account) = ctx.account.clone() {
            accounts::record_limit(&harness, &account, ctx.model.as_deref(), message);
            let pool = accounts::pool_for(&harness, ctx.model.as_deref()).to_string();
            tried_accounts.push((pool.clone(), account.clone()));
            if !self.owns_turn(&ctx.session_id, &ctx.turn_id).await {
                return None;
            }
            let tried_here: Vec<String> = tried_accounts
                .iter()
                .filter(|(tried_pool, _)| *tried_pool == pool)
                .map(|(_, id)| id.clone())
                .collect();
            if let Some(next) = accounts::next_account(&harness, ctx.model.as_deref(), &tried_here)
            {
                return Some(FailoverStep::Account {
                    account: next,
                    model: None,
                    reason: message.to_string(),
                });
            }
        }
        let stored = match Store::open().and_then(|store| account::ui_state(&store)) {
            Ok(state) => state.harness_failover,
            Err(error) => {
                eprintln!(
                    "orx up: could not read the failover settings for chat {}: {error:#}",
                    ctx.session_id
                );
                return None;
            }
        };
        let policy = agents::HarnessFailover::from_value(&stored.0);
        // Then a model in another of the harness's quota pools (Antigravity's
        // Gemini models and its Claude/GPT models are metered apart).
        if policy.enabled && accounts::pools(&harness).len() > 1 {
            let info = tokio::time::timeout(
                FAILOVER_DETECT_TIMEOUT,
                agents::detect(&ctx.harness, agents::Depth::Full),
            )
            .await
            .ok()
            .flatten();
            if let Some(info) = info.filter(|info| info.agent_ready) {
                let current = ctx
                    .account
                    .clone()
                    .unwrap_or_else(|| accounts::DEFAULT.to_string());
                if let Some((model, account)) = accounts::other_pool_model(
                    &harness,
                    ctx.model.as_deref(),
                    &current,
                    &info.models,
                    info.recommended_model.as_deref(),
                ) {
                    return Some(FailoverStep::Account {
                        account,
                        model: Some(model),
                        reason: message.to_string(),
                    });
                }
            }
        }
        for id in policy.candidates(&harness, tried) {
            if !self.owns_turn(&ctx.session_id, &ctx.turn_id).await {
                return None;
            }
            tried.push(id.clone());
            // A harness that cannot run as narrowly as this chat is not a fallback.
            let Some(permission) =
                agents::carry_permission(&harness, ctx.permission_mode, ctx.plan_mode, &id)
            else {
                continue;
            };
            let ready = tokio::time::timeout(
                FAILOVER_DETECT_TIMEOUT,
                agents::detect(&Harness::stored(&id), agents::Depth::Full),
            )
            .await
            .ok()
            .flatten()
            .is_some_and(|info| info.agent_ready);
            if ready {
                return Some(FailoverStep::Harness(id, message.to_string(), permission));
            }
        }
        None
    }

    /// Point the session's steering at the harness a turn failed over to:
    /// open a channel if the new harness steers and the old one did not, close
    /// it (queueing what was sent) if the reverse, and match sends against the
    /// settings the turn now runs under.
    fn refresh_steering(self: Arc<Self>, ctx: &mut TurnCtx) {
        if !agents::spec(&ctx.harness).is_some_and(|spec| spec.caps.steering) {
            // Dropping the receiver runs every steer it never delivered as a queued message.
            drop(ctx.steering.take());
            return;
        }
        if let Some(receiver) = &ctx.steering {
            if let Some(route) = &receiver._route {
                if let Some(sink) = self.steering.lock().unwrap().get_mut(&ctx.session_id) {
                    if sink.tx.same_channel(&route.tx) {
                        sink.planning = ctx.planning();
                    }
                }
            }
            return;
        }
        let (tx, rx) = mpsc::unbounded_channel();
        let route = self.register_steering(&ctx.session_id, tx, ctx.planning());
        ctx.steering = Some(SteerReceiver {
            rx,
            host: self,
            session_id: ctx.session_id.clone(),
            _route: Some(route),
        });
    }

    async fn owns_turn(&self, session_id: &str, turn_id: &str) -> bool {
        if self.deleting_sessions.lock().unwrap().contains(session_id) {
            return false;
        }
        matches!(
            self.slots.lock().await.get(session_id),
            Some(TurnState::Active(active)) if active.turn_id == turn_id
        )
    }
}

impl TurnCtx {
    fn planning(&self) -> bool {
        self.plan_mode || self.permission_mode == Some(agents::PermissionMode::Plan)
    }

    /// Start another attempt of this turn after a usage limit: reset the
    /// attempt's delivery state, move the earlier attempt's parts out of the
    /// way, and record the switch as a `harnessFailover` part.
    fn begin_failover_attempt(&mut self, title: String, input: serde_json::Value) {
        self.terminal_error = None;
        self.delivery_state = DeliveryState::NotSent;
        self.retry_owner = None;
        self.retry_started_emitted = false;
        self.retry_exhausted = false;
        self.orx_retry_started = None;
        self.orx_retry_count = 0;

        // Harnesses number their parts from scratch (`text-1`, …); move the
        // earlier attempt's parts out of the way so the next one cannot
        // overwrite them.
        self.apply_target_events();
        let attempt = self
            .assistant
            .parts
            .iter()
            .filter(|part| part.tool.as_deref() == Some("harnessFailover"))
            .count();
        let prefix = format!("attempt{attempt}-");
        let mut renamed = HashMap::new();
        for part in &mut self.assistant.parts {
            if part.id.starts_with("attempt")
                || part.id.starts_with("harness-failover-")
                || part.id == "turn-retry"
            {
                continue;
            }
            let id = format!("{prefix}{}", part.id);
            renamed.insert(std::mem::replace(&mut part.id, id.clone()), id);
        }
        for ids in self.target_event_bindings.values_mut() {
            for id in ids.iter_mut() {
                if let Some(new) = renamed.get(id) {
                    *id = new.clone();
                }
            }
        }

        let mut part = WirePart::tool(
            format!("harness-failover-{attempt}"),
            "harnessFailover",
            "completed",
            None,
        );
        if let Some(state) = part.state.as_mut() {
            state.title = Some(title);
            state.input = Some(input);
        }
        self.clear_retry_status();
        self.upsert_part_raw(part);
        if let Err(error) = self.flush() {
            eprintln!(
                "orx up: could not save the failover note in chat {}: {error:#}",
                self.session_id
            );
        }
        self.usage_execution_id = uuid::Uuid::new_v4().to_string();
    }

    /// Run this turn on the account with the most quota left for its model,
    /// staying on the chat's last account while that one has room.
    pub fn select_account(&mut self) {
        let harness = self.harness.to_string();
        if !accounts::supports_accounts(&harness) {
            self.account = None;
            return;
        }
        let sticky = Store::open()
            .and_then(|store| store.chat_session_account(&self.session_id, &harness))
            .unwrap_or_else(|error| {
                eprintln!(
                    "orx up: could not read chat {}'s account: {error:#}",
                    self.session_id
                );
                None
            })
            .filter(|id| accounts::find(&harness, id).is_some());
        let chosen = accounts::choose(&harness, self.model.as_deref(), sticky.as_deref())
            .or_else(|| sticky.clone())
            .unwrap_or_else(|| accounts::DEFAULT.to_string());
        let previous = sticky.unwrap_or_else(|| accounts::DEFAULT.to_string());
        self.adopt_account(&chosen, &previous);
    }

    fn adopt_account(&mut self, account: &str, previous: &str) {
        if self.harness == Harness::Antigravity
            && account != previous
            && self.native_session_id.take().is_some()
        {
            // Each Antigravity account keeps its own conversations.
            match crate::native_recovery_context(self, "Google Antigravity") {
                Ok(Some(recovery)) => self.text = format!("{recovery}\n\n{}", self.text),
                Ok(None) => {}
                Err(error) => eprintln!(
                    "orx up: could not rebuild chat {}'s context for another account: {error:#}",
                    self.session_id
                ),
            }
        }
        self.account = Some(account.to_string());
        if let Err(error) = Store::open().and_then(|store| {
            store.set_chat_session_account(&self.session_id, &self.harness.to_string(), account)
        }) {
            eprintln!(
                "orx up: could not save chat {}'s account: {error:#}",
                self.session_id
            );
        }
    }

    /// Record the attempt that just ended against the account it ran on.
    pub fn record_account_attempt(&self, result: &TurnResult) {
        let Some(account) = &self.account else {
            return;
        };
        let failed = self.terminal_error.is_some() || result.is_err();
        accounts::record_turn(
            &self.harness.to_string(),
            account,
            self.model.as_deref(),
            &self.usage_execution_id,
            if failed { "failed" } else { "done" },
        );
    }

    fn emit_session(&self, store: &Store) {
        if let Ok(Some(session)) = self
            .host
            .owners
            .chats
            .get_chat_session(store, &self.session_id)
        {
            self.host.observer().session_view(Some(store), &session)(true);
        }
    }

    /// Continue this turn on another account of the same harness after the
    /// current one stopped on a usage limit, and on `model` when the account
    /// only has room in another of the harness's quota pools.
    fn switch_account(
        &mut self,
        account: &str,
        model: Option<String>,
        reason: &str,
        base_text: &str,
    ) {
        let harness_name = harness_name(&self.harness);
        let from = self
            .account
            .clone()
            .unwrap_or_else(|| accounts::DEFAULT.to_string());
        let label = |id: &str, model: Option<&str>| match model {
            Some(model) => format!("{harness_name} ({id}, {model})"),
            None => format!("{harness_name} ({id})"),
        };
        let switching_model = model.is_some();
        let from_name = label(
            &from,
            switching_model.then_some(self.model.as_deref()).flatten(),
        );
        let to_name = label(account, model.as_deref());
        let input = json!({
            "from": self.harness,
            "to": self.harness,
            "fromName": from_name,
            "toName": to_name,
            "fromAccount": from,
            "toAccount": account,
            "toModel": model,
            "reason": reason,
        });
        self.begin_failover_attempt(
            format!("Switched from {from_name} to {to_name} after a usage limit"),
            input,
        );
        let store = Store::open();
        if let Some(model) = model {
            self.model = Some(model.clone());
            self.reasoning_level = None;
            if let Err(error) = store
                .as_ref()
                .map_err(|error| system::error::anyhow!("{error:#}"))
                .and_then(|store| store.set_fork_session_model(&self.session_id, Some(&model)))
            {
                eprintln!(
                    "orx up: could not save chat {}'s model: {error:#}",
                    self.session_id
                );
            }
        }
        self.text = base_text.to_string();
        self.adopt_account(account, &from);
        if let Ok(store) = store.as_ref() {
            if let Err(error) = TurnsDb(store).begin_usage_execution(
                &self.usage_execution_id,
                &self.turn_id,
                &self.harness,
            ) {
                eprintln!(
                    "orx up: could not record usage for chat {}: {error:#}",
                    self.session_id
                );
            }
            self.emit_session(store);
        }
    }

    /// Continue this turn on `to` after the current harness stopped on a usage
    /// limit. The session moves to `to` with that harness's defaults, and the
    /// turn's prompt is reseeded with the transcript so far, since `to` has
    /// no native history of this chat.
    fn fail_over(
        &mut self,
        to: &str,
        reason: &str,
        permission: CarriedPermission,
        base_text: &str,
    ) {
        let to_harness = Harness::stored(to);
        let from = std::mem::replace(&mut self.harness, to_harness.clone()).to_string();
        let (from_name, to_name) = (
            harness_name(&Harness::stored(&from)),
            harness_name(&to_harness),
        );
        let options = agents::harness_options(&to_harness);
        let command_plan = options.as_ref().is_some_and(|options| {
            options.plan_activation == Some(agents::PlanActivation::Command)
        });
        let permission_id = permission.permission_id.clone();
        self.permission_mode = permission_id
            .as_deref()
            .zip(options.as_ref())
            .and_then(|(id, options)| options.permission_mode(id));
        self.plan_mode = permission.plan_mode;
        self.plan_reset_pending = false;
        self.native_session_id = None;
        self.model = None;
        self.reset_native_model = false;
        self.service_tier = None;
        self.reasoning_level = None;
        self.context_usage = None;
        let input = json!({
            "from": from,
            "to": to,
            "fromName": from_name,
            "toName": to_name,
            "reason": reason,
        });
        self.begin_failover_attempt(
            format!("Switched from {from_name} to {to_name} after a usage limit"),
            input,
        );

        // The snapshot already carries the chat's bootstrap context.
        let prior = self
            .host
            .observer()
            .transcript(crate::Transcript::Recovery {
                session_id: &self.session_id,
                current_turn_id: &self.turn_id,
            })
            .unwrap_or_else(|error| {
                eprintln!(
                    "orx up: could not snapshot chat {} for the failover: {error:#}",
                    self.session_id
                );
                String::new()
            });
        self.text = if prior.is_empty() {
            base_text.to_string()
        } else {
            format!(
                "<orx-harness-failover>\nThis chat was running on {from_name}, which stopped on a usage limit; you are continuing it. Use this ORX transcript snapshot as prior context; do not repeat completed tool actions.\n{prior}\n</orx-harness-failover>\n\n{base_text}"
            )
        };

        match Store::open() {
            Ok(store) => {
                let saved = store
                    .switch_chat_session_harness(
                        &self.session_id,
                        to,
                        permission_id.as_deref(),
                        self.plan_mode,
                    )
                    .and_then(|_| {
                        let settings = serde_json::to_value(&TurnOverrides {
                            permission_mode: permission_id,
                            plan_mode: command_plan.then_some(self.plan_mode),
                            ..TurnOverrides::default()
                        })?;
                        TurnsDb(&store).set_chat_turn_settings(&self.turn_id, &settings)
                    })
                    .and_then(|_| {
                        TurnsDb(&store).begin_usage_execution(
                            &self.usage_execution_id,
                            &self.turn_id,
                            &to_harness,
                        )
                    });
                if let Err(error) = saved {
                    eprintln!(
                        "orx up: could not save chat {}'s move to {to}: {error:#}",
                        self.session_id
                    );
                }
                self.host
                    .observer()
                    .carry_queue_over(&self.session_id, &from, to, &permission);
                self.emit_session(&store);
            }
            Err(error) => eprintln!(
                "orx up: could not open the store to move chat {} to {to}: {error:#}",
                self.session_id
            ),
        }
    }
}

fn harness_name(harness: &Harness) -> String {
    agents::spec(harness).map_or_else(|| harness.to_string(), |spec| spec.name.to_string())
}

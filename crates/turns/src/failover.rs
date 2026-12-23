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
use agents::contract::DeliveryState;
use agents::transcript::WirePart;
use agents::{CarriedPermission, Harness, TurnFailure, TurnResult};
use store::Store;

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

/// Run `ctx` on its harness, then keep it going on another harness each time
/// it stops on a usage limit and the user's failover settings offer one.
pub async fn run_with_failover(ctx: &mut TurnCtx) -> TurnResult {
    // Captured before the harness runs: it may rewrite both.
    let base_text = ctx.text.clone();
    let mut result = run_harness_turn(ctx).await;
    let mut tried = vec![ctx.harness.to_string()];
    while let Some((next, reason, permission)) = ctx
        .host
        .clone()
        .failover_target(ctx, &result, &mut tried)
        .await
    {
        ctx.fail_over(&next, &reason, permission, &base_text);
        ctx.host.clone().refresh_steering(ctx);
        result = run_harness_turn(ctx).await;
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
    ) -> Option<(String, String, CarriedPermission)> {
        let (kind, message) = match (&ctx.terminal_error, result) {
            (Some((kind, message)), _) => (kind.as_str(), message.as_str()),
            (None, Err(failure)) => (failure.kind, failure.message.as_str()),
            (None, Ok(_)) => return None,
        };
        if !agents::is_usage_limit_failure(kind, message) {
            return None;
        }
        let harness = ctx.harness.to_string();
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
                return Some((id, message.to_string(), permission));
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

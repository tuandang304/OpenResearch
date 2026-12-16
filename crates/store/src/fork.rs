use diesel::connection::SimpleConnection;
use diesel::prelude::*;
use diesel::sql_types::{Bool, Text};

use super::{schema, Store};
use system::error::Result;
use system::now_ms;

diesel::table! {
    chat_permission_grants (rowid) {
        rowid -> BigInt,
        session_id -> Text,
        tool_name -> Text,
        call_key -> Text,
        created_at_ms -> BigInt,
    }
}

/// The stored harness failover policy as JSON; `{}` when none was saved or it
/// does not parse.
#[derive(
    Debug, Clone, Default, PartialEq, serde::Serialize, serde::Deserialize, schemars::JsonSchema,
)]
#[serde(transparent)]
pub struct FailoverJson(pub serde_json::Value);

impl From<Option<String>> for FailoverJson {
    fn from(json: Option<String>) -> Self {
        Self(
            json.and_then(|json| serde_json::from_str(&json).ok())
                .unwrap_or_else(|| serde_json::json!({})),
        )
    }
}

impl Store {
    pub fn set_harness_failover(&self, failover: &impl serde::Serialize) -> Result<()> {
        diesel::update(schema::ui_state::table.find(1))
            .set(schema::ui_state::harness_failover_json.eq(serde_json::to_string(failover)?))
            .execute(&mut *self.conn())?;
        Ok(())
    }

    pub fn set_delegate_full_access(&self, allowed: bool) -> Result<()> {
        diesel::update(schema::ui_state::table.find(1))
            .set(schema::ui_state::delegate_full_access.eq(allowed))
            .execute(&mut *self.conn())?;
        Ok(())
    }

    pub fn add_permission_grant(
        &self,
        session_id: &str,
        tool: &str,
        key: &str,
        not_before_ms: i64,
    ) -> Result<()> {
        let mut conn = self.conn();
        diesel::delete(
            chat_permission_grants::table
                .filter(chat_permission_grants::created_at_ms.lt(not_before_ms)),
        )
        .execute(&mut *conn)?;
        diesel::insert_into(chat_permission_grants::table)
            .values((
                chat_permission_grants::session_id.eq(session_id),
                chat_permission_grants::tool_name.eq(tool),
                chat_permission_grants::call_key.eq(key),
                chat_permission_grants::created_at_ms.eq(now_ms()),
            ))
            .execute(&mut *conn)?;
        Ok(())
    }

    pub fn take_permission_grant(
        &self,
        session_id: &str,
        tool: &str,
        key: &str,
        not_before_ms: i64,
    ) -> Result<bool> {
        let mut conn = self.conn();
        let oldest = chat_permission_grants::table
            .filter(chat_permission_grants::session_id.eq(session_id))
            .filter(chat_permission_grants::tool_name.eq(tool))
            .filter(chat_permission_grants::call_key.eq(key))
            .filter(chat_permission_grants::created_at_ms.ge(not_before_ms))
            .order(chat_permission_grants::created_at_ms)
            .select(chat_permission_grants::rowid)
            .first::<i64>(&mut *conn)
            .optional()?;
        let Some(rowid) = oldest else {
            return Ok(false);
        };
        let taken =
            diesel::delete(chat_permission_grants::table.find(rowid)).execute(&mut *conn)?;
        Ok(taken == 1)
    }

    pub fn chat_turn_inputs_for_assistants(
        &self,
        session_id: &str,
        assistant_ids: &[String],
    ) -> Result<Vec<String>> {
        use schema::chat_turns;
        if assistant_ids.is_empty() {
            return Ok(Vec::new());
        }
        Ok(chat_turns::table
            .filter(chat_turns::session_id.eq(session_id))
            .filter(chat_turns::assistant_message_id.eq_any(assistant_ids))
            .select(chat_turns::prepared_input)
            .load(&mut *self.conn())?)
    }

    pub fn switch_chat_session_harness(
        &self,
        id: &str,
        harness: &str,
        permission_mode: Option<&str>,
        plan_mode: bool,
    ) -> Result<()> {
        use schema::chat_sessions;
        diesel::update(chat_sessions::table.find(id))
            .set((
                chat_sessions::harness.eq(harness),
                chat_sessions::native_session_id.eq(None::<String>),
                chat_sessions::model.eq(None::<String>),
                chat_sessions::service_tier.eq(None::<String>),
                chat_sessions::reasoning_level.eq(None::<String>),
                chat_sessions::permission_mode.eq(permission_mode),
                chat_sessions::plan_mode.eq(plan_mode),
                chat_sessions::plan_reset_pending.eq(false),
                chat_sessions::context_usage_json.eq(None::<serde_json::Value>),
                chat_sessions::updated_at.eq(now_ms()),
            ))
            .execute(&mut *self.conn())?;
        Ok(())
    }
}

const LEGACY_COPIES: &[(&str, &str)] = &[
    (
        "harness_account_usage",
        "INSERT INTO harness_account_usage
             (id, harness, account, pool, model, at_ms, tokens, outcome)
         SELECT id, harness, account, pool, model, at_ms, tokens, outcome
         FROM legacy.harness_account_usage",
    ),
    (
        "harness_account_limits",
        "INSERT INTO harness_account_limits SELECT harness, account, pool, until_ms, reason
         FROM legacy.harness_account_limits",
    ),
    (
        "harness_account_quota",
        "INSERT INTO harness_account_quota
         SELECT harness, account, pool, window, used_percent, resets_at_ms, read_at_ms
         FROM legacy.harness_account_quota",
    ),
    (
        "chat_session_accounts",
        "INSERT INTO chat_session_accounts SELECT a.session_id, a.harness, a.account
         FROM legacy.chat_session_accounts a JOIN chat_sessions s ON s.id = a.session_id",
    ),
    (
        "orx_run_metrics_v1",
        "INSERT INTO orx_run_metrics_v1 SELECT m.run_id, m.payload
         FROM legacy.orx_run_metrics_v1 m JOIN runs r ON r.id = m.run_id",
    ),
];

#[derive(QueryableByName)]
struct Found {
    #[diesel(sql_type = Bool)]
    found: bool,
}

fn legacy_has(conn: &mut SqliteConnection, kind: &str, table: &str, column: &str) -> Result<bool> {
    let query = match kind {
        "table" => {
            "SELECT EXISTS (SELECT 1 FROM legacy.sqlite_master WHERE type = 'table' AND name = ?)
             AS found"
        }
        _ => {
            "SELECT EXISTS (SELECT 1 FROM pragma_table_info('ui_state', 'legacy') WHERE name = ?)
             AS found"
        }
    };
    let name = if kind == "table" { table } else { column };
    Ok(diesel::sql_query(query)
        .bind::<Text, _>(name)
        .get_result::<Found>(conn)?
        .found)
}

pub fn import_legacy(conn: &mut SqliteConnection) -> Result<()> {
    for (table, copy) in LEGACY_COPIES {
        if legacy_has(conn, "table", table, "")? {
            conn.batch_execute(copy)?;
        }
    }
    if legacy_has(conn, "column", "ui_state", "harness_failover_json")? {
        conn.batch_execute(
            "UPDATE ui_state SET harness_failover_json =
                 (SELECT harness_failover_json FROM legacy.ui_state WHERE id = 1)
             WHERE id = 1",
        )?;
    }
    if legacy_has(conn, "column", "ui_state", "delegate_full_access")? {
        conn.batch_execute(
            "UPDATE ui_state SET delegate_full_access =
                 COALESCE((SELECT delegate_full_access FROM legacy.ui_state WHERE id = 1), 1)
             WHERE id = 1",
        )?;
    }
    Ok(())
}

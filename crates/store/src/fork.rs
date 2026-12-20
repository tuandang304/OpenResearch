use diesel::prelude::*;

use super::fork_schema as schema;
use super::Store;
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

    pub fn set_fork_session_model(&self, id: &str, model: Option<&str>) -> Result<()> {
        use schema::chat_sessions;
        diesel::update(chat_sessions::table.find(id))
            .set((
                chat_sessions::model.eq(model),
                chat_sessions::updated_at.eq(now_ms()),
            ))
            .execute(&mut *self.conn())?;
        Ok(())
    }

    pub fn switch_chat_session_harness(
        &self,
        id: &str,
        harness: &str,
        permission_mode: Option<&str>,
        plan_mode: bool,
    ) -> Result<()> {
        use schema::{chat_sessions, turn_sessions};
        let now = now_ms();
        let tx = self.begin_immediate()?;
        diesel::update(chat_sessions::table.find(id))
            .set((
                chat_sessions::harness.eq(harness),
                chat_sessions::model.eq(None::<String>),
                chat_sessions::service_tier.eq(None::<String>),
                chat_sessions::reasoning_level.eq(None::<String>),
                chat_sessions::permission_mode.eq(permission_mode),
                chat_sessions::plan_mode.eq(plan_mode),
                chat_sessions::updated_at.eq(now),
            ))
            .execute(&mut *self.conn())?;
        diesel::update(turn_sessions::table.find(id))
            .set((
                turn_sessions::native_session_id.eq(None::<String>),
                turn_sessions::native_fork_at.eq(None::<String>),
                turn_sessions::plan_reset_pending.eq(false),
                turn_sessions::context_usage_json.eq(None::<serde_json::Value>),
                turn_sessions::native_state.eq(None::<serde_json::Value>),
                turn_sessions::updated_at.eq(now),
            ))
            .execute(&mut *self.conn())?;
        tx.commit()?;
        Ok(())
    }
}

pub fn import_legacy(conn: &mut SqliteConnection) -> Result<()> {
    store_sql::fork_import::import_legacy(conn)
}

//! Per-account harness usage: what orx saw each account spend, the limits
//! providers reported, and which account each chat sticks to. The tables come
//! from the fork's migration, `migrations/9001_tuna_fork`.

use diesel::prelude::*;

use super::{schema, Store, TokenUsage};
use crate::error::Result;

diesel::table! {
    harness_account_usage (id) {
        id -> BigInt,
        harness -> Text,
        account -> Text,
        pool -> Text,
        model -> Nullable<Text>,
        at_ms -> BigInt,
        tokens -> BigInt,
        outcome -> Text,
    }
}

diesel::table! {
    harness_account_limits (harness, account, pool) {
        harness -> Text,
        account -> Text,
        pool -> Text,
        until_ms -> BigInt,
        reason -> Nullable<Text>,
    }
}

diesel::table! {
    harness_account_quota (harness, account, pool, window) {
        harness -> Text,
        account -> Text,
        pool -> Text,
        window -> Text,
        used_percent -> Double,
        resets_at_ms -> Nullable<BigInt>,
        read_at_ms -> BigInt,
    }
}

diesel::table! {
    chat_session_accounts (session_id) {
        session_id -> Text,
        harness -> Text,
        account -> Text,
    }
}

/// One usage window a provider reported for an account's quota pool.
#[derive(Debug, Clone, PartialEq)]
pub struct QuotaSnapshot {
    pub harness: String,
    pub account: String,
    pub pool: String,
    /// `5h`, `weekly`, … as the provider names the window.
    pub window: String,
    pub used_percent: f64,
    pub resets_at_ms: Option<i64>,
    pub read_at_ms: i64,
}

/// Usage orx recorded for one account and pool since a point in time.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct TrackedUsage {
    pub turns: u64,
    pub tokens: u64,
}

pub(crate) struct AccountUsage<'a> {
    pub harness: &'a str,
    pub account: &'a str,
    pub pool: &'a str,
    pub model: Option<&'a str>,
    pub at_ms: i64,
    pub tokens: u64,
    pub outcome: &'a str,
}

impl Store {
    pub(crate) fn record_account_usage(&self, usage: AccountUsage<'_>) -> Result<()> {
        use harness_account_usage as u;
        let mut conn = self.conn();
        diesel::insert_into(u::table)
            .values((
                u::harness.eq(usage.harness),
                u::account.eq(usage.account),
                u::pool.eq(usage.pool),
                u::model.eq(usage.model),
                u::at_ms.eq(usage.at_ms),
                u::tokens.eq(i64::try_from(usage.tokens).unwrap_or(i64::MAX)),
                u::outcome.eq(usage.outcome),
            ))
            .execute(&mut *conn)?;
        diesel::delete(u::table.filter(u::at_ms.lt(usage.at_ms - 45 * 24 * 3600 * 1000)))
            .execute(&mut *conn)?;
        Ok(())
    }

    pub(crate) fn account_usage_since(
        &self,
        harness: &str,
        account: &str,
        pool: &str,
        since_ms: i64,
    ) -> Result<TrackedUsage> {
        use harness_account_usage as u;
        let tokens: Vec<i64> = u::table
            .filter(u::harness.eq(harness))
            .filter(u::account.eq(account))
            .filter(u::pool.eq(pool))
            .filter(u::at_ms.ge(since_ms))
            .select(u::tokens)
            .load(&mut *self.conn())?;
        Ok(TrackedUsage {
            turns: tokens.len() as u64,
            tokens: tokens
                .iter()
                .map(|tokens| u64::try_from(*tokens).unwrap_or(0))
                .sum(),
        })
    }

    pub(crate) fn usage_execution_tokens(&self, execution_id: &str) -> Result<u64> {
        use schema::chat_usage_samples as s;
        let rows: Vec<serde_json::Value> = s::table
            .filter(s::execution_id.eq(execution_id))
            .select(s::usage_json)
            .load(&mut *self.conn())?;
        Ok(rows
            .into_iter()
            .filter_map(|usage| serde_json::from_value::<TokenUsage>(usage).ok())
            .fold(0u64, |total, usage| {
                total
                    .saturating_add(usage.input_tokens.unwrap_or(0))
                    .saturating_add(usage.output_tokens.unwrap_or(0))
            }))
    }

    pub(crate) fn set_account_limit(
        &self,
        harness: &str,
        account: &str,
        pool: &str,
        until_ms: i64,
        reason: Option<&str>,
    ) -> Result<()> {
        use harness_account_limits as l;
        diesel::insert_into(l::table)
            .values((
                l::harness.eq(harness),
                l::account.eq(account),
                l::pool.eq(pool),
                l::until_ms.eq(until_ms),
                l::reason.eq(reason),
            ))
            .on_conflict((l::harness, l::account, l::pool))
            .do_update()
            .set((l::until_ms.eq(until_ms), l::reason.eq(reason)))
            .execute(&mut *self.conn())?;
        Ok(())
    }

    pub(crate) fn clear_account_limits(&self, harness: &str, account: &str) -> Result<()> {
        use harness_account_limits as l;
        diesel::delete(
            l::table
                .filter(l::harness.eq(harness))
                .filter(l::account.eq(account)),
        )
        .execute(&mut *self.conn())?;
        Ok(())
    }

    pub(crate) fn account_limit(
        &self,
        harness: &str,
        account: &str,
        pool: &str,
    ) -> Result<Option<(i64, Option<String>)>> {
        use harness_account_limits as l;
        Ok(l::table
            .find((harness, account, pool))
            .select((l::until_ms, l::reason))
            .first(&mut *self.conn())
            .optional()?)
    }

    pub(crate) fn replace_quota_snapshots(
        &self,
        harness: &str,
        account: &str,
        snapshots: &[QuotaSnapshot],
    ) -> Result<()> {
        use harness_account_quota as q;
        let tx = self.begin_immediate()?;
        diesel::delete(
            q::table
                .filter(q::harness.eq(harness))
                .filter(q::account.eq(account)),
        )
        .execute(&mut *self.conn())?;
        for snapshot in snapshots {
            diesel::replace_into(q::table)
                .values((
                    q::harness.eq(harness),
                    q::account.eq(account),
                    q::pool.eq(&snapshot.pool),
                    q::window.eq(&snapshot.window),
                    q::used_percent.eq(snapshot.used_percent),
                    q::resets_at_ms.eq(snapshot.resets_at_ms),
                    q::read_at_ms.eq(snapshot.read_at_ms),
                ))
                .execute(&mut *self.conn())?;
        }
        tx.commit()
    }

    pub(crate) fn quota_snapshots(
        &self,
        harness: &str,
        account: &str,
    ) -> Result<Vec<QuotaSnapshot>> {
        use harness_account_quota as q;
        let rows: Vec<(String, String, f64, Option<i64>, i64)> = q::table
            .filter(q::harness.eq(harness))
            .filter(q::account.eq(account))
            .order((q::pool, q::window))
            .select((
                q::pool,
                q::window,
                q::used_percent,
                q::resets_at_ms,
                q::read_at_ms,
            ))
            .load(&mut *self.conn())?;
        Ok(rows
            .into_iter()
            .map(
                |(pool, window, used_percent, resets_at_ms, read_at_ms)| QuotaSnapshot {
                    harness: harness.to_string(),
                    account: account.to_string(),
                    pool,
                    window,
                    used_percent,
                    resets_at_ms,
                    read_at_ms,
                },
            )
            .collect())
    }

    pub(crate) fn forget_account(&self, harness: &str, account: &str) -> Result<()> {
        let mut conn = self.conn();
        diesel::delete(
            harness_account_usage::table
                .filter(harness_account_usage::harness.eq(harness))
                .filter(harness_account_usage::account.eq(account)),
        )
        .execute(&mut *conn)?;
        diesel::delete(
            harness_account_limits::table
                .filter(harness_account_limits::harness.eq(harness))
                .filter(harness_account_limits::account.eq(account)),
        )
        .execute(&mut *conn)?;
        diesel::delete(
            harness_account_quota::table
                .filter(harness_account_quota::harness.eq(harness))
                .filter(harness_account_quota::account.eq(account)),
        )
        .execute(&mut *conn)?;
        diesel::delete(
            chat_session_accounts::table
                .filter(chat_session_accounts::harness.eq(harness))
                .filter(chat_session_accounts::account.eq(account)),
        )
        .execute(&mut *conn)?;
        Ok(())
    }

    pub(crate) fn chat_session_account(
        &self,
        session_id: &str,
        harness: &str,
    ) -> Result<Option<String>> {
        use chat_session_accounts as a;
        Ok(a::table
            .find(session_id)
            .filter(a::harness.eq(harness))
            .select(a::account)
            .first(&mut *self.conn())
            .optional()?)
    }

    pub(crate) fn set_chat_session_account(
        &self,
        session_id: &str,
        harness: &str,
        account: &str,
    ) -> Result<()> {
        use chat_session_accounts as a;
        diesel::insert_into(a::table)
            .values((
                a::session_id.eq(session_id),
                a::harness.eq(harness),
                a::account.eq(account),
            ))
            .on_conflict(a::session_id)
            .do_update()
            .set((a::harness.eq(harness), a::account.eq(account)))
            .execute(&mut *self.conn())?;
        Ok(())
    }
}

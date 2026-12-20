use std::path::PathBuf;

use crate::native_store::NativeStore;
use system::error::{anyhow, Result};

/// The account every harness starts with: its own sign-in, in its own home.
pub const DEFAULT: &str = "default";

/// Harnesses that can hold more than one signed-in account.
pub const ACCOUNT_HARNESSES: &[&str] = &["claude-code", "codex", "antigravity"];

pub fn supports_accounts(harness: &str) -> bool {
    ACCOUNT_HARNESSES.contains(&harness)
}

pub fn root() -> PathBuf {
    system::paths::data_dir().join("agents").join("accounts")
}

pub fn valid_id(id: &str) -> bool {
    id != DEFAULT
        && (1..=32).contains(&id.len())
        && id
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
        && id
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_')
}

/// The folder an extra account's harness uses as its config home; `None` for
/// the default account, which keeps the harness's own.
pub fn account_home(harness: &str, id: &str) -> Option<PathBuf> {
    (id != DEFAULT && valid_id(id) && supports_accounts(harness))
        .then(|| root().join(harness).join(id))
}

/// [`account_home`] for launching a turn, which needs the account to still exist.
pub fn launch_home(harness: &str, id: &str) -> Result<Option<PathBuf>> {
    let Some(home) = account_home(harness, id) else {
        return Ok(None);
    };
    if !home.is_dir() {
        return Err(anyhow!(
            "The {harness} account `{id}` was removed. Pick another account in Settings → Harnesses."
        ));
    }
    Ok(Some(home))
}

/// The extra account a turn runs on, if any. Chats whose native session
/// lives in the user's own (legacy) store stay on the default account, whose
/// home that store is.
pub fn extra_account(account: Option<&str>, native_store: NativeStore) -> Option<&str> {
    account.filter(|id| *id != DEFAULT && native_store == NativeStore::Isolated)
}

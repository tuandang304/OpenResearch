use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::Value;
use system::error::{anyhow, Result};

use crate::process::find_agy;

/// A snap app: either its `/snap/bin` link, or that link already resolved to
/// the `snap` launcher itself.
pub(crate) fn is_snap_launch(bin: &Path) -> bool {
    bin.starts_with("/snap/") || bin.file_name().is_some_and(|name| name == "snap")
}

/// Whether a strictly confined snap with the `home` interface can read `path`:
/// only non-hidden folders under the user's home are visible to it.
fn snap_can_reach(path: &Path, home: &Path) -> bool {
    path.strip_prefix(home).is_ok_and(|rest| {
        rest.components()
            .next()
            .is_none_or(|first| !first.as_os_str().to_string_lossy().starts_with('.'))
    })
}

/// Why a snap-installed `agy` cannot work on OpenResearch's workspaces, if it
/// cannot. Every turn runs inside a session worktree under the data dir, and
/// the default `~/.local/share/openresearch` is hidden from strict snaps, so
/// `agy` starts but every file read or edit fails with "permission denied".
pub(crate) fn snap_confinement_problem(bin: &Path) -> Option<String> {
    if !cfg!(target_os = "linux") || !is_snap_launch(bin) {
        return None;
    }
    let home = system::paths::home_dir()?;
    let data_dir = system::paths::data_dir();
    let data_dir = system::paths::canonicalize(&data_dir).unwrap_or(data_dir);
    let home = system::paths::canonicalize(&home).unwrap_or(home);
    if snap_can_reach(&data_dir, &home) {
        return None;
    }
    Some(format!(
        "Antigravity is installed as a snap, and snap confinement blocks it from reading \
         OpenResearch workspaces in {}. Install the standalone CLI with `curl -fsSL \
         https://antigravity.google/cli/install.sh | bash` (you can then run `sudo snap remove \
         antigravity-cli`), or move the OpenResearch data folder to a non-hidden folder in your \
         home directory in Settings → Storage, then re-check this harness.",
        data_dir.display()
    ))
}

/// Files where `agy` (and the Gemini tooling it shares `~/.gemini` with) keeps
/// the signed-in Google account, most specific first.
fn agy_account_files() -> Vec<PathBuf> {
    let Some(home) = system::paths::home_dir() else {
        return Vec::new();
    };
    let gemini = home.join(".gemini");
    let cli = gemini.join("antigravity-cli");
    vec![
        cli.join("antigravity-oauth-token"),
        cli.join("antigravity-oauth-token.json"),
        cli.join("google_accounts.json"),
        gemini.join("google_accounts.json"),
        gemini.join("oauth_creds.json"),
    ]
}

/// The Google account `agy` signed in with. Read from its local files first;
/// failing that, its stored access token is asked who it belongs to.
pub(crate) async fn agy_account() -> Option<String> {
    let mut access_token = None;
    for path in agy_account_files() {
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        let text = text.trim();
        let value = serde_json::from_str::<Value>(text)
            .ok()
            .or_else(|| agents_shared::detect::jwt_payload(text));
        let Some(value) = value else { continue };
        if let Some(email) = find_email(&value) {
            return Some(email);
        }
        if access_token.is_none() {
            access_token = find_string(&value, &["access_token", "accessToken"]);
        }
    }
    let token = access_token?;
    let client = system::net::remote_client()
        .timeout(Duration::from_secs(5))
        .build()
        .ok()?;
    let response = client
        .get("https://openidconnect.googleapis.com/v1/userinfo")
        .bearer_auth(token)
        .send()
        .await
        .ok()?;
    if !response.status().is_success() {
        return None;
    }
    let body: Value = response.json().await.ok()?;
    body["email"].as_str().map(str::to_string)
}

/// An email address anywhere in a credential file: an `email`/`active`/
/// `account` field, or the `email` claim of an embedded ID token.
fn find_email(value: &Value) -> Option<String> {
    match value {
        Value::Object(map) => {
            for key in ["email", "active", "account", "user", "userEmail"] {
                if let Some(email) = map
                    .get(key)
                    .and_then(Value::as_str)
                    .filter(|v| looks_like_email(v))
                {
                    return Some(email.to_string());
                }
            }
            for key in ["id_token", "idToken"] {
                if let Some(email) = map
                    .get(key)
                    .and_then(Value::as_str)
                    .and_then(agents_shared::detect::jwt_payload)
                    .and_then(|claims| claims["email"].as_str().map(str::to_string))
                {
                    return Some(email);
                }
            }
            map.values().find_map(find_email)
        }
        Value::Array(items) => items.iter().find_map(find_email),
        _ => None,
    }
}

fn find_string(value: &Value, keys: &[&str]) -> Option<String> {
    match value {
        Value::Object(map) => keys
            .iter()
            .find_map(|key| {
                map.get(*key)
                    .and_then(Value::as_str)
                    .filter(|v| !v.is_empty())
            })
            .map(str::to_string)
            .or_else(|| map.values().find_map(|v| find_string(v, keys))),
        Value::Array(items) => items.iter().find_map(|v| find_string(v, keys)),
        _ => None,
    }
}

fn looks_like_email(text: &str) -> bool {
    let text = text.trim();
    text.len() < 255
        && !text.contains(char::is_whitespace)
        && text
            .split_once('@')
            .is_some_and(|(user, domain)| !user.is_empty() && domain.contains('.'))
}

pub(crate) fn find_agy_or_error() -> Result<PathBuf> {
    let bin = find_agy().ok_or_else(|| {
        anyhow!("agy not found on PATH — install Antigravity CLI and sign in first")
    })?;
    match snap_confinement_problem(&bin) {
        Some(problem) => Err(anyhow!("{problem}")),
        None => Ok(bin),
    }
}

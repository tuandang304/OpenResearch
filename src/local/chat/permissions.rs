use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

use super::{
    mark_prompt_resolved, message_json, ChatHost, OrxDisplay, OrxKind, OrxSource, PromptAnswer,
    TurnOverrides, WirePrompt, ORX_MESSAGE_PREFIX,
};
use crate::error::{anyhow, bail, Context, Result};
use crate::local::native_store::{self, NativeStore};
use crate::store::{Store, StoredChatSession};

const GRANT_TTL: Duration = Duration::from_secs(30 * 60);

const RULE_LIMIT: usize = 2_000;

static FILE_WRITE: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Scope {
    User,
    Project,
    Local,
}

impl Scope {
    const ALL: [Scope; 3] = [Scope::User, Scope::Project, Scope::Local];

    fn label(self) -> &'static str {
        match self {
            Scope::User => "user",
            Scope::Project => "project",
            Scope::Local => "local",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RuleList {
    Allow,
    Deny,
    Ask,
}

impl RuleList {
    fn key(self) -> &'static str {
        match self {
            RuleList::Allow => "allow",
            RuleList::Deny => "deny",
            RuleList::Ask => "ask",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Applied {
    Live,
    Restart,
    NextStart,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ScopeView {
    scope: Scope,
    path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    target: Option<String>,
    exists: bool,
    allow: Vec<String>,
    deny: Vec<String>,
    ask: Vec<String>,
    overridden: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PermissionsView {
    scopes: Vec<ScopeView>,
    running: bool,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RuleEdit {
    pub scope: Scope,
    pub list: RuleList,
    pub rule: String,
    pub add: bool,
}

struct Files {
    shown: PathBuf,
    write: PathBuf,
    relink: Option<Relink>,
}

#[derive(Clone)]
enum Relink {
    Isolated,
    Profile(String),
}

fn worktree(store: &Store, session: &StoredChatSession) -> Result<PathBuf> {
    let project = store
        .get_local_project(&session.project_id)?
        .ok_or_else(|| anyhow!("This chat's project is no longer in OpenResearch."))?;
    crate::local::git::existing_session_worktree_path(store, &project, &session.id)
}

fn files(store: &Store, session: &StoredChatSession, scope: Scope) -> Result<Files> {
    match scope {
        Scope::User => {
            let (home, relink) = match session.profile_id.as_deref() {
                Some(profile) => (
                    crate::local::agent_profiles::home(profile, "claude-code")?,
                    Relink::Profile(profile.to_string()),
                ),
                None => (
                    native_store::claude_home(NativeStore::Isolated),
                    Relink::Isolated,
                ),
            };
            let shown = home.join("settings.json");
            let legacy = native_store::claude_home(NativeStore::Legacy).join("settings.json");
            let mut marker = shown.clone().into_os_string();
            marker.push(".orx-managed-link");
            let linked = std::fs::symlink_metadata(&shown)
                .map(|metadata| metadata.file_type().is_symlink())
                .unwrap_or(false)
                || Path::new(&marker).is_file();
            let missing = matches!(
                std::fs::symlink_metadata(&shown),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound
            );
            if (linked || missing) && shown != legacy {
                Ok(Files {
                    shown,
                    write: write_target(&legacy)?,
                    relink: Some(relink),
                })
            } else {
                Ok(Files {
                    write: write_target(&shown)?,
                    shown,
                    relink: None,
                })
            }
        }
        Scope::Project | Scope::Local => {
            let dir = worktree(store, session)?;
            if !dir.is_dir() {
                bail!(
                    "This chat has no working copy yet, so it has no {} settings. Send a message first.",
                    scope.label()
                );
            }
            let name = if scope == Scope::Project {
                "settings.json"
            } else {
                "settings.local.json"
            };
            let shown = dir.join(".claude").join(name);
            Ok(Files {
                write: write_target(&shown)?,
                shown,
                relink: None,
            })
        }
    }
}

fn write_target(path: &Path) -> Result<PathBuf> {
    let mut current = path.to_path_buf();
    for _ in 0..40 {
        match std::fs::symlink_metadata(&current) {
            Ok(metadata) if metadata.file_type().is_symlink() => {
                let next = std::fs::read_link(&current).map_err(|error| {
                    anyhow!("Could not read the link {}: {error:#}", current.display())
                })?;
                current = match current.parent() {
                    Some(parent) if next.is_relative() => parent.join(next),
                    _ => next,
                };
            }
            Ok(_) => return Ok(current),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(current),
            Err(error) => return Err(anyhow!("Could not inspect {}: {error}", current.display())),
        }
    }
    bail!("{} links in a loop.", path.display())
}

fn read_settings(path: &Path) -> Result<Option<Value>> {
    let bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(anyhow!("Could not read {}: {error}", path.display())),
    };
    if bytes.iter().all(u8::is_ascii_whitespace) {
        return Ok(Some(json!({})));
    }
    let value: Value = serde_json::from_slice(&bytes).map_err(|error| {
        anyhow!(
            "{} is not valid JSON ({error}). Fix or remove it before changing rules here.",
            path.display()
        )
    })?;
    if !value.is_object() {
        bail!("{} must hold a JSON object.", path.display());
    }
    Ok(Some(value))
}

fn rules(settings: &Value, list: RuleList) -> Vec<String> {
    settings
        .pointer(&format!("/permissions/{}", list.key()))
        .and_then(Value::as_array)
        .map(|rules| {
            rules
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

fn validate_rule(rule: &str) -> Result<&str> {
    let rule = rule.trim();
    if rule.is_empty() {
        bail!("Write a rule, such as `Bash(orx exp run:*)`.");
    }
    if rule.len() > RULE_LIMIT || rule.contains(['\n', '\r']) {
        bail!("A rule is one line of at most {RULE_LIMIT} characters.");
    }
    let name_end = rule.find('(').unwrap_or(rule.len());
    let name = &rule[..name_end];
    let name_ok = !name.is_empty()
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-' || c == '*');
    if !name_ok || (name_end < rule.len() && !rule.ends_with(')')) {
        bail!("`{rule}` is not a rule. Use a tool name, optionally with a pattern: `Bash(orx exp run:*)`, `WebFetch(domain:example.com)` or `mcp__server__tool`.");
    }
    Ok(rule)
}

fn edit_settings_file(path: &Path, list: RuleList, rule: &str, add: bool) -> Result<bool> {
    let _guard = FILE_WRITE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let target = write_target(path)?;
    let mut settings = read_settings(&target)?.unwrap_or_else(|| json!({}));
    let object = settings
        .as_object_mut()
        .ok_or_else(|| anyhow!("{} must hold a JSON object.", target.display()))?;
    let permissions = object
        .entry("permissions")
        .or_insert_with(|| Value::Object(Map::new()))
        .as_object_mut()
        .ok_or_else(|| anyhow!("`permissions` in {} must be an object.", target.display()))?;
    let entries = permissions
        .entry(list.key())
        .or_insert_with(|| Value::Array(Vec::new()))
        .as_array_mut()
        .ok_or_else(|| {
            anyhow!(
                "`permissions.{}` in {} must be a list.",
                list.key(),
                target.display()
            )
        })?;
    let before = entries.len();
    if add {
        if entries.iter().any(|entry| entry.as_str() == Some(rule)) {
            return Ok(false);
        }
        entries.push(Value::String(rule.to_string()));
    } else {
        entries.retain(|entry| entry.as_str() != Some(rule));
        if entries.len() == before {
            return Ok(false);
        }
    }
    if let Some(parent) = target.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|error| anyhow!("Could not create {}: {error:#}", parent.display()))?;
    }
    let mut bytes = serde_json::to_vec_pretty(&settings)?;
    bytes.push(b'\n');
    crate::local::git::atomic_write_with_mode(&target, &bytes, None)
        .map_err(|error| anyhow!("Could not save {}: {error:#}", target.display()))?;
    Ok(true)
}

struct ParsedRule<'a> {
    tool: &'a str,
    spec: Option<&'a str>,
}

fn parse_rule(rule: &str) -> ParsedRule<'_> {
    match rule.find('(') {
        Some(open) if rule.ends_with(')') => ParsedRule {
            tool: &rule[..open],
            spec: Some(&rule[open + 1..rule.len() - 1])
                .filter(|spec| !spec.is_empty() && *spec != "*"),
        },
        _ => ParsedRule {
            tool: rule,
            spec: None,
        },
    }
}

fn tool_named(rule_tool: &str, tool: &str) -> bool {
    rule_tool == tool
        || (rule_tool.starts_with("mcp__")
            && tool
                .strip_prefix(rule_tool)
                .is_some_and(|rest| rest.starts_with("__") || rule_tool.ends_with("__*")))
}

fn wildcard(pattern: &str, text: &str) -> bool {
    let mut parts = pattern.split('*');
    let first = parts.next().unwrap_or_default();
    let Some(mut rest) = text.strip_prefix(first) else {
        return false;
    };
    let parts: Vec<&str> = parts.collect();
    for (index, part) in parts.iter().enumerate() {
        if index == parts.len() - 1 {
            return rest.ends_with(part);
        }
        match rest.find(part) {
            Some(at) => rest = &rest[at + part.len()..],
            None => return false,
        }
    }
    rest.is_empty()
}

fn command_matches(spec: &str, command: &str) -> bool {
    let command = command.trim();
    match spec.strip_suffix(":*") {
        Some(prefix) => {
            command == prefix
                || command
                    .strip_prefix(prefix)
                    .is_some_and(|rest| rest.starts_with(char::is_whitespace))
        }
        None if spec.contains('*') => wildcard(spec, command),
        None => command == spec,
    }
}

fn host_of(url: &str) -> Option<String> {
    reqwest::Url::parse(url)
        .ok()?
        .host_str()
        .map(str::to_ascii_lowercase)
}

fn rule_matches(rule: &str, tool: &str, input: &Value) -> bool {
    let parsed = parse_rule(rule);
    if !tool_named(parsed.tool, tool) {
        return false;
    }
    let Some(spec) = parsed.spec else {
        return true;
    };
    match tool {
        "Bash" | "PowerShell" => input
            .get("command")
            .and_then(Value::as_str)
            .is_some_and(|command| command_matches(spec, command)),
        "WebFetch" => match (
            spec.strip_prefix("domain:"),
            input.get("url").and_then(Value::as_str).and_then(host_of),
        ) {
            (Some(domain), Some(host)) => {
                let domain = domain.trim_start_matches("*.").to_ascii_lowercase();
                host == domain || host.ends_with(&format!(".{domain}"))
            }
            _ => false,
        },
        _ => false,
    }
}

fn covers(deny: &str, other: &str) -> bool {
    if deny == other {
        return true;
    }
    let (deny, other) = (parse_rule(deny), parse_rule(other));
    if !tool_named(deny.tool, other.tool) {
        return false;
    }
    match (deny.spec, other.spec) {
        (None, _) => true,
        (Some(_), None) => false,
        (Some(deny_spec), Some(other_spec)) if matches!(other.tool, "Bash" | "PowerShell") => {
            let command = other_spec.strip_suffix(":*").unwrap_or(other_spec);
            deny_spec.ends_with(":*")
                && !command.contains('*')
                && command_matches(deny_spec, command)
        }
        _ => false,
    }
}

const INTERPRETERS: &[&str] = &[
    "python",
    "python3",
    "node",
    "bash",
    "sh",
    "zsh",
    "uv",
    "uvx",
    "npx",
    "env",
    "sudo",
    "bun",
    "deno",
    "ruby",
    "perl",
    "eval",
    "exec",
    "xargs",
    "pwsh",
    "powershell",
];

fn command_rule(tool: &str, command: &str) -> String {
    let command = command.trim();
    let exact = format!("{tool}({command})");
    if command.contains(['|', ';', '&', '>', '<', '`', '$', '(', ')', '\n']) {
        return exact;
    }
    let words: Vec<&str> = command.split_whitespace().collect();
    let depth = if words.first() == Some(&"orx") { 3 } else { 2 };
    let prefix: Vec<&str> = words
        .iter()
        .take_while(|word| {
            word.chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_')
                && !word.starts_with('-')
                && word.chars().any(|c| c.is_ascii_lowercase())
                && !word.chars().any(|c| c.is_ascii_digit())
        })
        .take(depth)
        .copied()
        .collect();
    if prefix.is_empty() || INTERPRETERS.contains(&prefix[0]) {
        return exact;
    }
    format!("{tool}({}:*)", prefix.join(" "))
}

fn suggest_rule(tool: &str, input: &Value) -> String {
    match (tool, input.get("command").and_then(Value::as_str)) {
        ("Bash" | "PowerShell", Some(command)) => command_rule(tool, command),
        ("WebFetch", _) => match input.get("url").and_then(Value::as_str).and_then(host_of) {
            Some(host) => format!("WebFetch(domain:{host})"),
            None => tool.to_string(),
        },
        _ => tool.to_string(),
    }
}

fn canonical(value: &Value) -> Value {
    match value {
        Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            Value::Object(
                keys.into_iter()
                    .map(|key| (key.clone(), canonical(&map[key])))
                    .collect(),
            )
        }
        Value::Array(items) => Value::Array(items.iter().map(canonical).collect()),
        other => other.clone(),
    }
}

fn call_key(tool: &str, input: &Value) -> String {
    match (tool, input.get("command").and_then(Value::as_str)) {
        ("Bash" | "PowerShell", Some(command)) => command.trim().to_string(),
        _ => {
            let mut input = input.clone();
            if let Some(object) = input.as_object_mut() {
                object.remove("description");
            }
            canonical(&input).to_string()
        }
    }
}

pub(crate) fn take_stored_grant(session: &str, tool: &str, key: &str) -> Result<bool> {
    Store::open()?.take_permission_grant(session, tool, key, grant_cutoff())
}

fn grant_cutoff() -> i64 {
    crate::store::now_ms() - GRANT_TTL.as_millis() as i64
}

pub async fn take_grant(payload: &Value) -> bool {
    let Some(session) = super::launching_chat_session() else {
        return false;
    };
    let Some(tool) = payload.get("tool_name").and_then(Value::as_str) else {
        return false;
    };
    let input = payload.get("tool_input").cloned().unwrap_or(Value::Null);
    let key = call_key(tool, &input);
    let path = format!(
        "chat/sessions/{}/permission-grants/take",
        urlencoding::encode(&session)
    );
    let body = serde_json::json!({ "tool": tool, "key": key });
    match crate::plane::local_plane::api::<bool>(reqwest::Method::POST, &path, Some(&body)).await {
        Ok(taken) => taken,
        Err(error) => {
            eprintln!(
                "orx launch-gate: cannot read one-time approvals for chat {session}: {error:#}"
            );
            false
        }
    }
}

fn claude_session(store: &Store, session_id: &str) -> Result<StoredChatSession> {
    let session = store
        .get_chat_session(session_id)?
        .ok_or_else(|| anyhow!("This chat no longer exists."))?;
    if session.harness != "claude-code" {
        bail!("Permission rules are Claude Code settings; this chat runs another agent.");
    }
    Ok(session)
}

fn scope_view(store: &Store, session: &StoredChatSession, scope: Scope) -> ScopeView {
    let mut view = ScopeView {
        scope,
        path: String::new(),
        target: None,
        exists: false,
        allow: Vec::new(),
        deny: Vec::new(),
        ask: Vec::new(),
        overridden: Vec::new(),
        error: None,
    };
    let read = files(store, session, scope).and_then(|files| {
        view.path = files.shown.display().to_string();
        if files.write != files.shown {
            view.target = Some(files.write.display().to_string());
        }
        read_settings(&files.write)
    });
    match read {
        Ok(Some(settings)) => {
            view.exists = true;
            view.allow = rules(&settings, RuleList::Allow);
            view.deny = rules(&settings, RuleList::Deny);
            view.ask = rules(&settings, RuleList::Ask);
        }
        Ok(None) => {}
        Err(error) => view.error = Some(format!("{error:#}")),
    }
    view
}

fn mark_overridden(scopes: &mut [ScopeView]) {
    let deny: Vec<String> = scopes.iter().flat_map(|view| view.deny.clone()).collect();
    for view in scopes {
        view.overridden = view
            .allow
            .iter()
            .chain(&view.ask)
            .filter(|rule| deny.iter().any(|denied| covers(denied, rule)))
            .cloned()
            .collect();
    }
}

fn blocking_deny(
    store: &Store,
    session: &StoredChatSession,
    tool: &str,
    input: &Value,
) -> Option<(Scope, String)> {
    Scope::ALL.into_iter().find_map(|scope| {
        let view = scope_view(store, session, scope);
        view.deny
            .into_iter()
            .find(|rule| rule_matches(rule, tool, input))
            .map(|rule| (scope, rule))
    })
}

impl ChatHost {
    pub async fn permissions(&self, session_id: &str) -> Result<PermissionsView> {
        let id = session_id.to_string();
        let mut scopes = tokio::task::spawn_blocking(move || -> Result<Vec<ScopeView>> {
            let store = Store::open()?;
            let session = claude_session(&store, &id)?;
            Ok(Scope::ALL
                .into_iter()
                .map(|scope| scope_view(&store, &session, scope))
                .collect())
        })
        .await
        .context("Couldn't read the permission rules")??;
        mark_overridden(&mut scopes);
        Ok(PermissionsView {
            scopes,
            running: self.claude.live(session_id).await.is_some(),
        })
    }

    pub async fn edit_permission(&self, session_id: &str, edit: RuleEdit) -> Result<Applied> {
        let rule = validate_rule(&edit.rule)?.to_string();
        let id = session_id.to_string();
        let written = rule.clone();
        tokio::task::spawn_blocking(move || -> Result<bool> {
            let store = Store::open()?;
            let session = claude_session(&store, &id)?;
            save_rule(&store, &session, edit.scope, edit.list, &written, edit.add)
        })
        .await
        .context("Couldn't save the permission rule")??;
        Ok(self
            .live_state(session_id, edit.list, &rule, edit.add)
            .await)
    }

    async fn live_state(
        &self,
        session_id: &str,
        list: RuleList,
        rule: &str,
        present: bool,
    ) -> Applied {
        let Some(client) = self.claude.live(session_id).await else {
            return Applied::NextStart;
        };
        let deadline = tokio::time::Instant::now() + crate::config::paced(Duration::from_secs(3));
        let pointer = format!("/effective/permissions/{}", list.key());
        loop {
            match client
                .control_request(json!({ "subtype": "get_settings" }))
                .await
            {
                Ok(Ok(settings)) => {
                    let has = settings
                        .pointer(&pointer)
                        .and_then(Value::as_array)
                        .is_some_and(|rules| {
                            rules.iter().any(|entry| entry.as_str() == Some(rule))
                        });
                    if has == present {
                        return Applied::Live;
                    }
                }
                Ok(Err(error)) => {
                    eprintln!("orx up: Claude Code could not report its settings for chat {session_id}: {error}");
                    return Applied::Restart;
                }
                Err(error) => {
                    eprintln!("orx up: could not ask Claude Code for its settings in chat {session_id}: {error:#}");
                    return Applied::Restart;
                }
            }
            if tokio::time::Instant::now() >= deadline {
                return Applied::Restart;
            }
            tokio::time::sleep(crate::config::paced(Duration::from_millis(200))).await;
        }
    }

    pub(crate) fn note_denial(self: &Arc<Self>, session_id: &str, denial: Denial) {
        let host = self.clone();
        let session_id = session_id.to_string();
        tokio::spawn(async move {
            let prompt_id = format!("deny_{}", denial.tool_use_id);
            let shown =
                Store::open().and_then(|store| store.get_chat_message(&format!("msg_{prompt_id}")));
            match shown {
                Ok(Some(_)) => return,
                Ok(None) => {}
                Err(error) => {
                    eprintln!("orx up: could not check for an earlier denial card in chat {session_id}: {error:#}");
                    return;
                }
            }
            let by_rule = denial.reason_type.as_deref() == Some("rule");
            let prompt = WirePrompt {
                kind: "denial".into(),
                tool: Some(denial.tool.clone()),
                header: denial
                    .reason
                    .clone()
                    .filter(|reason| !reason.trim().is_empty()),
                rule: (!by_rule).then(|| suggest_rule(&denial.tool, &denial.input)),
                denied_by: denial.reason_type.clone(),
                tool_input: Some(denial.input),
                ..Default::default()
            };
            if let Err(error) = host.post_card(&session_id, &prompt_id, prompt).await {
                eprintln!("orx up: could not show the denial card in chat {session_id}: {error:#}");
            }
        });
    }

    pub(super) async fn answer_denial(
        self: &Arc<Self>,
        session: StoredChatSession,
        prompt: WirePrompt,
        mut req: PromptAnswer,
    ) -> Result<()> {
        if req.from.is_some() || !req.from_page {
            bail!("Only you can answer this card, from the OpenResearch window. Agents cannot grant permissions.");
        }
        let choice = match req.answers.first().map(String::as_str) {
            Some(choice @ ("once" | "always" | "deny")) => choice.to_string(),
            Some(other) => bail!("`{other}` is not one of this card's choices."),
            None if req.approve => "once".to_string(),
            None => "deny".to_string(),
        };
        req.answers = vec![choice.clone()];
        req.approve = choice != "deny";
        if choice == "deny" {
            self.finish_denial(&session.id, &req);
            return Ok(());
        }
        let tool = prompt
            .tool
            .clone()
            .ok_or_else(|| anyhow!("This card does not name the denied tool."))?;
        let input = prompt.tool_input.clone().unwrap_or(Value::Null);
        if prompt.denied_by.as_deref() == Some("rule") {
            bail!("A deny rule blocks this call, and deny rules win. Remove it with /permissions to allow the call.");
        }
        let rule = prompt.rule.clone();
        let saved = {
            let (session, tool, input, choice) =
                (session.clone(), tool.clone(), input.clone(), choice.clone());
            tokio::task::spawn_blocking(move || -> Result<Option<PathBuf>> {
                let store = Store::open()?;
                if let Some((scope, rule)) = blocking_deny(&store, &session, &tool, &input) {
                    bail!(
                        "The deny rule `{rule}` in your {} settings still blocks this call, and deny rules win. Remove it with /permissions first.",
                        scope.label()
                    );
                }
                let mut saved = None;
                if choice == "always" {
                    let rule = rule.ok_or_else(|| anyhow!("This card has no rule to save."))?;
                    save_rule(&store, &session, Scope::User, RuleList::Allow, &rule, true)?;
                    saved = Some(files(&store, &session, Scope::User)?.write);
                }
                store.add_permission_grant(
                    &session.id,
                    &tool,
                    &call_key(&tool, &input),
                    grant_cutoff(),
                )?;
                Ok(saved)
            })
            .await
            .context("Couldn't record the approval")??
        };
        let summary = summarize(&tool, &input);
        let (told, shown) = match (&saved, prompt.rule.as_deref()) {
            (Some(path), Some(rule)) => (
                format!(
                    "The user now always allows `{rule}` (saved in {}). Run the denied call again now, unchanged: {summary}",
                    path.display()
                ),
                format!("Always allowed `{rule}`"),
            ),
            _ => (
                format!("The user allowed this call once. Run it again now, unchanged: {summary}"),
                format!("Allowed once: {summary}"),
            ),
        };
        let display = OrxDisplay {
            text: shown,
            source: OrxSource {
                kind: OrxKind::Message,
                from: None,
                status: None,
                post_ids: Vec::new(),
            },
        };
        let text = format!("{ORX_MESSAGE_PREFIX}{told}");
        if self.is_busy(&session.id).await
            && crate::local::harness::supports_steering(&session.harness)
        {
            self.steer_message(
                &session.id,
                text,
                TurnOverrides::default(),
                Vec::new(),
                Vec::new(),
                None,
                Some(display),
            )
            .await?;
        } else {
            self.send_message(
                &session.id,
                text,
                TurnOverrides::default(),
                Vec::new(),
                Vec::new(),
                None,
                Some(display),
            )
            .await?;
        }
        self.finish_denial(&session.id, &req);
        Ok(())
    }

    fn finish_denial(&self, session_id: &str, req: &PromptAnswer) {
        match mark_prompt_resolved(&self.msg_write, session_id, &req.prompt_id, Some(req)) {
            Ok(Some(msg)) => self.emit("chat.message", message_json(&msg, session_id)),
            Ok(None) => {}
            Err(error) => eprintln!(
                "orx up: denial card {} could not be marked answered: {error:#}",
                req.prompt_id
            ),
        }
    }
}

fn save_rule(
    store: &Store,
    session: &StoredChatSession,
    scope: Scope,
    list: RuleList,
    rule: &str,
    add: bool,
) -> Result<bool> {
    let files = files(store, session, scope)?;
    let changed = edit_settings_file(&files.write, list, rule, add)?;
    match files.relink {
        Some(Relink::Isolated) => {
            native_store::prepare_claude(NativeStore::Isolated).map_err(|error| {
                anyhow!(
                    "Saved {}, but couldn't link it into the agent's settings at {}: {error:#}",
                    files.write.display(),
                    files.shown.display()
                )
            })?;
        }
        Some(Relink::Profile(profile)) => {
            crate::local::agent_profiles::prepare(&profile, "claude-code").map_err(|error| {
                anyhow!(
                    "Saved {}, but couldn't link it into the agent's settings at {}: {error:#}",
                    files.write.display(),
                    files.shown.display()
                )
            })?;
        }
        None => {}
    }
    Ok(changed)
}

fn summarize(tool: &str, input: &Value) -> String {
    match input.get("command").and_then(Value::as_str) {
        Some(command) => format!("`{}`", command.trim()),
        None => {
            let mut shown = input.to_string();
            if shown.len() > 300 {
                let cut = (0..=300)
                    .rev()
                    .find(|at| shown.is_char_boundary(*at))
                    .unwrap_or(0);
                shown.truncate(cut);
                shown.push('…');
            }
            format!("`{tool}` with `{shown}`")
        }
    }
}

pub(crate) struct Denial {
    pub tool_use_id: String,
    pub tool: String,
    pub input: Value,
    pub reason_type: Option<String>,
    pub reason: Option<String>,
}

//! Context blocks that ride every turn: the goal and the reply language.
//!
//! A harness that keeps native history (Claude Code `--resume`, Codex threads,
//! OpenCode sessions) keeps every copy of such a block for the rest of the
//! session, so a block repeated verbatim each turn grows the context by its
//! full size every turn and is re-read on every request after it.
//!
//! A block is therefore sent in full once, then as a one-line reference while
//! the native session still holds that exact text: any of the last
//! [`REFRESH_TURNS`] turns on the active branch, in the same native session,
//! delivered it. A new or lost native session, a compaction, a branch switch,
//! a harness failover, or an edited block all send it in full again, and so
//! does a long session every [`REFRESH_TURNS`] turns, in case the harness
//! summarized its own history.

use sha2::{Digest as _, Sha256};

use crate::store::{Store, StoredChatSession};

/// How many earlier turns a full copy may lie back before it is resent.
pub const REFRESH_TURNS: usize = 10;

/// What the native session already holds: the prepared inputs of its recent
/// turns on the active branch.
#[derive(Debug, Default)]
pub struct Delivered {
    inputs: Vec<String>,
}

impl Delivered {
    /// Nothing delivered yet: every block goes out in full.
    pub fn none() -> Self {
        Self::default()
    }

    pub fn from_inputs(inputs: Vec<String>) -> Self {
        Self { inputs }
    }

    /// The recent turns of `session`'s live native session on its active
    /// branch. Best-effort: on any store error nothing counts as delivered.
    pub fn load(store: &Store, session: &StoredChatSession) -> Self {
        let Some(native) = session.native_session_id.as_deref() else {
            return Self::none();
        };
        let Ok(messages) = store.list_chat_messages(&session.id) else {
            return Self::none();
        };
        let mut assistants = Vec::new();
        let mut current = session
            .active_leaf_id
            .as_deref()
            .and_then(|id| messages.iter().find(|m| m.id == id));
        while let Some(message) = current {
            if message.role == "assistant" {
                // An older native session (before a compaction, a failover or
                // a lost session) holds nothing the live one can see.
                if message.result_native_session_id.as_deref() != Some(native) {
                    break;
                }
                assistants.push(message.id.clone());
                if assistants.len() >= REFRESH_TURNS {
                    break;
                }
            }
            current = message
                .parent_id
                .as_deref()
                .and_then(|parent| messages.iter().find(|m| m.id == parent));
        }
        store
            .chat_turn_inputs_for_assistants(&session.id, &assistants)
            .map(Self::from_inputs)
            .unwrap_or_default()
    }

    /// `body` in full under a `[key #id]` header, or just that header with a
    /// pointer back when the native session already holds this exact text.
    pub fn once(&self, key: &str, body: &str) -> String {
        let header = format!("[{key} #{}]", digest(body));
        let full = format!("{header}\n{body}");
        if self.inputs.iter().any(|input| input.contains(&full)) {
            format!(
                "{header} Unchanged since it was last sent in this chat; it still applies in full."
            )
        } else {
            full
        }
    }
}

/// The language the user reads the dashboard in, when agents should reply in
/// it rather than in English. Only interface languages whose users asked for
/// it are listed; the rest keep the harness's own default.
pub fn reply_language() -> Option<&'static str> {
    language_for_locale(crate::telemetry::dashboard_locale().as_deref()?)
}

fn language_for_locale(locale: &str) -> Option<&'static str> {
    match locale {
        "vi" => Some("Vietnamese"),
        _ => None,
    }
}

/// The `<orx-language>` block asking for replies in `language`. Written in
/// English like the rest of the prompt: Vietnamese and other non-Latin-heavy
/// scripts take several times the tokens for the same instruction.
pub fn language_block(delivered: &Delivered, language: &str) -> String {
    let body = format!(
        "The user reads this workspace in {language}. Write every reply, question, plan, \
         and report meant for the user in {language}, with correct spelling and \
         diacritics, and keep it concise. Keep code, code comments, commands, file \
         paths, identifiers, metric names, commit messages, and quotations in their \
         original language."
    );
    format!(
        "<orx-language>\n{}\n</orx-language>",
        delivered.once("language", &body)
    )
}

/// A short, stable fingerprint of a block's text.
fn digest(text: &str) -> String {
    Sha256::digest(text.as_bytes())
        .iter()
        .take(5)
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

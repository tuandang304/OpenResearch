use std::time::Duration;

const TITLE_INPUT_CAP: usize = 2000;

const TITLE_MAX_CHARS: usize = 80;

const TITLE_TIMEOUT: Duration = Duration::from_secs(30);

pub(crate) fn title_request(prompt: &str) -> super::OneShot<'_> {
    super::OneShot {
        profile: None,
        system: "You generate short names.",
        prompt,
        quality: super::OneShotQuality::Cheap,
        model: None,
        timeout: TITLE_TIMEOUT,
    }
}

pub(crate) fn title_prompt(first_message: &str) -> String {
    title_prompt_in(first_message, crate::local::turn_context::reply_language())
}

/// [`title_prompt`] with the title written in `language` when one is set, so
/// the sidebar reads in the dashboard's language.
fn title_prompt_in(first_message: &str, language: Option<&str>) -> String {
    let input: String = first_message.chars().take(TITLE_INPUT_CAP).collect();
    let language = language.map_or(String::new(), |language| {
        format!(" Write the title in {language}.")
    });
    format!(
        "Name this chat like a commit scope plus subject, so its topic is \
         recognizable weeks later.\n\
         - 1-4 words, a Title Case noun phrase naming the thing being built, \
         fixed or investigated, like \"Sitemap\" or \"Login Crash\".\n\
         - No leading request verb (Generate, Add, Visualize) unless the topic \
         is itself a fix. Leave out how the work is done: models, agents, PRs, \
         branches, tests.\n\
         - When the work is confined to one package or folder, prefix its name \
         in backticks, like \"`@clo/lib` Meta Scraper\".{language}\n\
         Reply with the title text ONLY — no quotes, no trailing punctuation, \
         no explanation, nothing else.\n\n\
         User message:\n{input}"
    )
}

pub(crate) fn project_name_prompt(conversation: &str) -> String {
    let input: String = conversation.chars().take(TITLE_INPUT_CAP).collect();
    format!(
        "Name the research project this conversation is starting, so it is \
         recognizable among many projects weeks later.\n\
         - 1-4 words, a Title Case noun phrase naming the subject, like \
         \"Tokenizer Probes\" or \"Sparse Attention\".\n\
         - Name the topic, not the first request: no leading verb, and leave \
         out models, agents and tools.\n\
         Reply with the name ONLY — no quotes, no trailing punctuation, no \
         explanation, nothing else.\n\n\
         Conversation:\n{input}"
    )
}

pub(crate) fn sanitize_title(raw: &str) -> Option<String> {
    let line = raw.lines().map(str::trim).find(|l| !l.is_empty())?;
    let line = strip_wrapping_quotes(line.trim_end_matches('.').trim())
        .trim_end_matches('.')
        .trim();
    let title: String = line.split_whitespace().collect::<Vec<_>>().join(" ");
    if !title.chars().any(char::is_alphanumeric) {
        return None;
    }
    Some(
        title
            .chars()
            .take(TITLE_MAX_CHARS)
            .collect::<String>()
            .trim_end()
            .to_string(),
    )
}

fn strip_wrapping_quotes(s: &str) -> &str {
    for q in ['"', '\'', '`'] {
        if let Some(inner) = s.strip_prefix(q).and_then(|i| i.strip_suffix(q)) {
            if !inner.contains(q) {
                return inner.trim();
            }
        }
    }
    s
}

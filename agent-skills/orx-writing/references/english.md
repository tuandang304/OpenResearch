# Signs of AI writing in English

The full catalog behind the `orx-writing` rules, distilled from Wikipedia's
[Signs of AI writing](https://en.wikipedia.org/wiki/Wikipedia:Signs_of_AI_writing).
Wikipedia uses these signs to spot machine-written edits; here they are things
to avoid in your own prose. Each entry gives what the pattern is, the words to
watch, and the fix.

The page itself warns that the list describes observations, not rules, and that
no single sign proves anything. What matters is density: several signs in one
paragraph, or one sign repeated across a document.

## Content

**Undue emphasis on significance, legacy and trends.** An ordinary detail is
framed as representing something larger.
Watch: stands as, serves as, is a testament to, is a reminder of, a
pivotal/crucial/vital/key/significant role or moment, underscores/highlights
its importance, reflects broader, symbolizing its enduring/lasting, contributing
to the, setting the stage for, marking/shaping the, represents a shift, key
turning point, evolving landscape, focal point, indelible mark, deeply rooted,
forms part of the wider.
Fix: state what happened. Show significance with evidence or leave it out.

**Claims that a subject "shaped the conversation".** Placing a subject inside
unnamed "debates" or "discussions about X, Y and Z".
Watch: has shaped conversations/discussions/debate about.
Fix: name who discussed it and where, or drop it.

**Overattribution to coverage.** Proving importance by listing the kinds of
outlets or databases that mention the subject, or stating what records "list".
Watch: independent coverage, national media outlets, trade publications,
featured in, profiled in, records identify X as, is listed in, maintains an
active digital presence.
Fix: cite the source for the fact it supports; don't make the coverage the
subject.

**Superficial analysis through participle clauses.** A fact followed by a
comma and an "-ing" clause asserting meaning.
Watch: highlighting, underscoring, emphasizing, ensuring, reflecting,
symbolizing, contributing to, fostering, cultivating, encompassing, enhancing,
valuable insights, align with, resonate with.
Fix: delete the clause, or turn it into a separate claim with its own evidence.

**Vague connection.** "associated with", "connected to", "in connection with",
"in association with" where a precise relation is known.
Fix: say the relation (founded, employed, cited, trained on, depends on).

**Weasel attribution and overgeneralization.** Views from one source presented
as widely held, unnamed authorities, inflated source counts.
Watch: experts argue, observers have cited, industry reports, some critics
argue, several sources (with one cited), widely regarded.
Fix: name the source; say "one review" when there is one.

**Formulaic challenges and outlook.** "Despite its success, X faces several
challenges…" followed by a vaguely hopeful close or a "Future outlook" section.
Fix: list the actual limitations where they apply, with evidence. No upbeat
coda.

**"X and Y" headings,** especially "Awards and recognition", "Challenges and
legacy". Fix: a plain heading that names the content.

## Language and grammar

**AI vocabulary.** These words appear far more often in post-2022 text and
cluster together. One is coincidence; many in one passage is the strongest
single tell.
- Core list: Additionally (sentence-initial), align with, boasts (for "has"),
  bolstered, crucial, deep dive, delve, emphasizing, enduring, enhance,
  fostering, garner, highlight (verb), interplay, intricate/intricacies,
  landscape (abstract), meticulous/meticulously, pivotal, robust, showcase,
  tapestry (abstract), testament, underscore (verb), valuable, vibrant.
- Later models add: challenge, clearer, dependable, echoed, foster, leverage,
  matters, multifaceted, practical, prioritize, quietly, steady, universally.
- Promotional words from older models: rich, profound, exemplifies,
  commitment to, nestled, in the heart of, groundbreaking, renowned,
  featuring, diverse array, natural beauty.
- Also common: seamless, holistic, nuanced, realm, embark, journey (figurative),
  navigate (figurative), unlock, unleash, elevate, empower, game-changer,
  cutting-edge, ever-evolving, paramount, plethora, myriad.
Fix: the plain word ("has", "important", "uses", "shows"), or delete.

**Avoiding "is" and "are".** "serves as", "stands as", "functions as",
"marks", "boasts", "features", "offers", "maintains", "refers to",
"ventured into politics as a candidate", "began his career as".
Fix: "is", "has", "was a candidate", "was".

**Negative parallelism.** Correcting a misconception no one stated.
- Not just X, but also Y: "not only… but also", "it's not just…, it's…".
- Not X, but Y: "it's not…, it's…", "no…, no…, just…".
- Y rather than X: "rather than a replacement for…", common in recent models.
Fix: state Y.

**Rule of three.** Triads of adjectives or short phrases ("innovative,
scalable, and user-friendly") to make a thin claim look complete.
Fix: keep the items the evidence supports, whatever their number.

**Leads that treat a title as a thing.** "X refers to…", "The list of Y is a
curated compilation of…". Fix: start with the subject itself.

**Elegant variation.** Rotating synonyms for one referent. Fix: one name.

**Transition stacking.** Additionally, Furthermore, Moreover, Notably,
Consequently at the start of consecutive sentences. Each is fine alone; a run
of them is filler. Fix: let the sentences connect by content.

## Style and formatting

- Title Case Headings. Use sentence case.
- Bold scattered through prose, or stray asterisks. Bold a defined term or a
  warning only.
- Inline-header bullet lists (`**Speed:** it is fast`). Use a sentence or a
  table.
- Emoji opening headings or list items. Remove.
- Em dashes, often spaced ( — ). Older models overused them heavily; use a
  period, comma, colon or parentheses.
- Curly quotes in a context that uses straight ones (code, Markdown, wikitext,
  JSON). Match the surrounding convention.
- Markdown where the target is not Markdown (wikitext, LaTeX, plain-text
  email): `**bold**`, `#` headings, `---` dividers, triple backticks.
- Several top-level headings, or one repeating the document title.

## Communication meant for the user

**Chatbot correspondence left in the text.** "Certainly!", "Of course!",
"Great question!", "You're absolutely right!", "I hope this helps", "Let me
know if…", "Would you like me to…", "Is there anything else", "Here is a
more detailed breakdown", "In this section, we will discuss", "Final
important tip:", advice to verify before publishing.

**Hedging disclaimers.**
- Didactic: "It's important to note", "It's crucial to remember", "It is
  worth noting".
- Source availability: "While specific details are limited", "not widely
  documented", "based on available information", "in the provided sources",
  "maintains a low profile", followed by speculation about what is "likely".
- Recent models: "should be treated as X rather than Y", "does not by itself
  establish", "should be distinguished from".
Fix: one honest statement of what is known and how you know it.

**Section summaries.** "In summary", "In conclusion", "Overall", a
"Conclusion" heading that repeats the body.

**Knowledge-cutoff and refusal text.** "As of my last update", "As an AI
language model", "I cannot provide…, but I can…".

**Abrupt cut-offs.** Output that stops mid-sentence or mid-list.

## Placeholders and artifacts

- Unfilled templates: `[Your Name]`, `[Article Title]`, `(Add URL here)`,
  `<!-- Add if available -->`.
- Placeholder dates: `2025-XX-XX`, `{{CURRENTYEAR}}-xx-xx`.
- Placeholder URLs: `INSERT_SOURCE_URL`, `PASTE_URL_HERE`,
  `example.com/source1`.
- Tool residue: `contentReference[oaicite:1]`, `utm_source=chatgpt.com`,
  `utm_source=openai`, `utm_source=copilot.com`, `referrer=grok.com`,
  footnote back-arrows (↩), footnotes offering further help.

## Citations

- Links that 404 or point to sites that never existed.
- DOIs that don't resolve, or resolve to an unrelated paper; ISBNs that fail
  their checksum.
- Book citations with no page, or a page that doesn't support the claim.
- Real sources cited for claims they don't make.
- References defined and never used, or used and never defined.
Fix: open every source you cite and quote or paraphrase what it actually says.

## Edit messages, commit messages and PR descriptions

The same signs show up in short process text:
- Canned compliance: "ensured adherence to guidelines", "refined for clarity
  and flow", "enhanced readability", "improved neutrality".
- Procedural reassurance: "while preserving the original meaning",
  "retained all references", "avoided changing…".
- Overstated sourcing: "added verified, well-sourced content".
- "Addressed reviewer feedback" with no specifics.
Fix: say what changed and why, specifically, in the project's own convention.

## What human prose tends to have

- Plain "there is", "it has", "is", "was".
- Ordinary verbs: wrote, moved, used, tried, died (not authored, relocated,
  utilized, attempted, passed away).
- Definite statements: "was the first", "is the only", "one of the best",
  when the evidence supports them.
- Earned qualifiers: very, perhaps, probably, tends to.
- The occasional wordy phrase: "as a result of", "in order to", "the fact
  that".

## What is not a sign

Perfect grammar, formal or academic register, mixed registers, plain transition
words on their own, unsourced sentences and odd markup are weak or misleading
indicators. They don't need fixing for this reason alone.

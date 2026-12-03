---
name: orx-writing
description: "Write and revise prose that reads like a careful human wrote it, in English or Vietnamese: no puffery, stock AI vocabulary, rule-of-three padding, \"not X but Y\" framing, em dashes, chatbot preambles or hedging boilerplate. Use before drafting or editing a report, paper, summary, README, issue or long chat answer, and when the user asks to make text sound less like AI."
---

Readers distrust text that sounds machine-written, and they are usually right
to: the patterns below are what a model produces when it swaps a specific fact
for the statistically common phrase around it. "Inventor of the first
train-coupling device" turns into "a revolutionary titan of industry." The cure
is the specific fact, not a synonym for the cliché.

This module distills Wikipedia's
[Signs of AI writing](https://en.wikipedia.org/wiki/Wikipedia:Signs_of_AI_writing)
(WikiProject AI Cleanup) into rules for writing. Two references hold the full
catalog; read the one for the language you are writing in:

- `orx skill writing/english`: every sign with its words to watch, by model era.
- `orx skill writing/vietnamese`: the same signs as they show up in Vietnamese,
  plus the calques that make translated Vietnamese read as machine output.

Do not use this list to accuse a person of using AI. Humans write all of these
patterns, detectors and people both guess badly, and the user's own text is
theirs: revise it only when they ask.

## The rules

1. **State the fact, not its significance.** Cut "plays a pivotal role",
   "is a testament to", "underscores the importance of", "marks a turning
   point", "reflects broader trends". If the significance matters, show it with
   a number, a comparison or a citation.
2. **Use plain verbs and the copula.** "is", "has", "was", "used", "wrote".
   Not "serves as", "stands as", "boasts", "features", "functions as",
   "utilizes", "ventured into".
3. **Drop the stock vocabulary.** One of these is noise; several in a
   paragraph is the signature: delve, tapestry, testament, landscape (abstract),
   pivotal, crucial, vital, intricate, interplay, meticulous, robust, vibrant,
   showcase, underscore, highlight (verb), foster, garner, bolster, enhance,
   leverage, align with, resonate with, seamless, multifaceted, holistic,
   nuanced, notably, Additionally (opening a sentence).
4. **No trailing "-ing" significance clauses.** ", highlighting its…",
   ", ensuring…", ", reflecting…", ", contributing to…" after a fact is an
   unsupported claim stapled on. Delete it or make it its own sourced sentence.
5. **No negative parallelism.** "Not just X, but Y", "It's not X, it's Y",
   "Y rather than X" invent a misconception to correct. Say Y.
6. **No reflexive triads.** Three adjectives or three short phrases in a row
   ("fast, scalable, and reliable") pad a thin claim. Give the count the
   content has: one or two concrete items is usually right.
7. **No em dashes in prose.** Use a period, comma, colon or parentheses.
   Code, tables, ranges and quoted material keep their own punctuation.
8. **Name the source.** Not "experts argue", "observers note", "studies show",
   "widely regarded". Say who, and cite them. Do not attribute your own
   analysis to a source, and do not say "several sources" when you have one.
9. **Say relations exactly.** "was CEO of", "trained on", "cites", not
   "is associated with" or "is connected to".
10. **No chatbot framing.** Never open with "Certainly!", "Great question",
    "You're absolutely right", and never close with "I hope this helps",
    "Let me know if…", "Would you like me to…" or a recap that repeats the
    answer ("In summary", "Overall", "In conclusion"). End when the content ends.
11. **Hedge once, where it is true.** No "It's important to note that",
    "While specific details are limited", "based on available information",
    "should be treated as X rather than Y", "does not by itself establish".
    If a fact is unknown, say what you checked and that it is unknown; do not
    speculate about what it "likely" is.
12. **No formulaic closers.** No "Despite these challenges…" paragraph,
    "Future outlook" or "Awards and recognition" section unless the content
    demands it.
13. **Keep formatting quiet.** Sentence case headings. Bold only a term being
    defined or a warning, not phrases sprinkled through prose. No emoji in
    headings or list items. Prose for reasoning; lists for things that are
    actually parallel. No inline-header bullet lists (`**Speed:** …`) where a
    sentence would do.
14. **Leave no placeholders or artifacts.** No `[Your Name]`, `2025-XX-XX`,
    `INSERT_URL_HERE`, `example.com/source1`, `utm_source=chatgpt.com`,
    `contentReference[oaicite:…]` or footnote back-arrows (↩).
15. **Every citation must resolve.** Check that each URL, DOI and arXiv id
    exists and supports the sentence that cites it. A fabricated reference is
    worse than none. Give page numbers for books.
16. **Don't rotate synonyms.** Call a thing by one name. "The model… the
    network… the architecture… the system" for one object reads as evasion.

What good prose has instead: plain "is/has" sentences, ordinary verbs
("used", "tried", "died"), definite claims ("was the first", "is the only")
backed by evidence, honest qualifiers ("probably", "tends to") where they are
earned, and the occasional plain wordy phrase a person would actually say.

## Revising a draft

When you finish a draft, or the user asks you to de-AI a text:

1. Read it once for content. Every sentence should carry a fact, a number, a
   decision or a reason. Delete sentences that carry only significance or tone.
2. Search it for the words in rule 3 and the reference for its language, the
   em dash `—`, `not only`, `rather than`, `, highlighting`, `, ensuring`,
   `it's important to`, and a closing recap. Fix each hit by restating the
   fact, not by swapping in a synonym that keeps the same shape.
3. Check headings, bold, emoji and lists against rule 13.
4. Check every link and citation against rules 14 and 15.
5. Read it aloud in your head. If a sentence would sound odd said to a
   colleague, rewrite it the way you would say it.

Rewriting only the surface (synonyms for "delve", commas for em dashes) while
keeping the vague claim underneath fixes nothing. Fix the claim.

## Before and after

> The study serves as a testament to the pivotal role of data quality,
> highlighting the intricate interplay between noise and generalization — not
> just a technical detail, but a fundamental consideration.

> Removing the 8% of mislabeled examples raised test accuracy from 81.2% to
> 84.0% (3 seeds, ±0.4).

> Nghiên cứu này không chỉ đóng vai trò then chốt mà còn là minh chứng rõ nét
> cho tầm quan trọng của chất lượng dữ liệu, góp phần mở ra những hướng đi
> mới đầy hứa hẹn trong bối cảnh học máy không ngừng phát triển.

> Bỏ 8% mẫu gán nhãn sai làm độ chính xác trên tập kiểm tra tăng từ 81,2% lên
> 84,0% (3 seed, ±0,4).

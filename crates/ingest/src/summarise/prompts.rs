/// A prompt as the code holds it: the template with its `{{variables}}`,
/// the name it is traced and mirrored under, and the version that decides
/// when text written with it is regenerated. Langfuse prompt management
/// keeps a copy of every template that has run (see
/// `Gemini::with_prompts_registered`), so each generation there links to
/// the exact text that produced it.
pub struct Prompt {
    pub name: &'static str,
    /// Bump to regenerate everything written with this prompt.
    pub version: i64,
    pub template: &'static str,
}

impl Prompt {
    pub(super) fn fill(&self, vars: &[(&str, &str)]) -> String {
        vars.iter()
            .fold(self.template.to_string(), |text, (name, value)| {
                text.replace(&format!("{{{{{name}}}}}"), value)
            })
    }
}

/// Bump to regenerate every division summary after a prompt change.
pub(super) const SUMMARY_PROMPT_VERSION: i64 = 3;

/// Bump to regenerate every bill note after a prompt change.
pub(super) const BILL_NOTE_PROMPT_VERSION: i64 = 3;

/// Bump to regenerate every bill note written from a memorandum. Kept apart
/// from the summary prompt's version, so a change to one leaves the other's
/// notes be.
pub(super) const MEMORANDUM_NOTE_PROMPT_VERSION: i64 = 1;

/// Bump to regenerate every note after a prompt change.
pub(super) const NOTE_PROMPT_VERSION: i64 = 4;

/// Plain-English context per bill. Unlike division summaries, general
/// knowledge of Australian parliamentary practice is allowed to explain the
/// MECHANISM (what an appropriation bill is); anything specific to this bill
/// must come from the official summary alone.
pub(super) const BILL_NOTES: Prompt = Prompt {
    name: "pollywiki.bill-notes",
    version: BILL_NOTE_PROMPT_VERSION,
    template: r#"You explain bills before the Australian federal parliament to ordinary readers.
For EACH bill below, decide whether an explanation adds anything, then write accordingly:
- Return an EMPTY string ONLY when the official summary is short AND every term in it would be understood by an ordinary reader with no knowledge of parliament or law. A note that merely rephrases such a summary is worse than none.
- If the summary is short but contains ANY technical, legal or institutional language — terms like "Consolidated Revenue Fund", "standing appropriations", "delegated legislation", "consequential amendments", or the mechanics of a named act — write ONE sentence that translates the jargon and mechanism into plain terms. Do not restate what is already plain. When unsure, write the sentence.
- If the summary is long or dense, write two to three sentences of plain-English context: what this KIND of bill does in the Australian system where that helps (for example, appropriation bills are the routine budget bills that authorise the government to spend money on its ordinary operations) — general knowledge of parliamentary practice is allowed for the mechanism — and what THIS bill specifically changes, using ONLY the official summary provided; never invent specifics.
Never evaluate the bill or any politician; no opinions; do not restate the bill's status. Plain Australian English.
Return JSON: an array of {"id": "<bill id>", "summary": "<text or empty string>"} covering every bill.

{{items}}"#,
};

/// Plain-English context for a bill APH has yet to summarise, written from
/// the opening of its explanatory memorandum until the summary appears. A
/// memorandum makes its sponsor's case, so the note keeps to what the bill
/// would do and leaves the case for it out.
pub(super) const MEMORANDUM_NOTES: Prompt = Prompt {
    name: "pollywiki.bill-notes-memorandum",
    version: MEMORANDUM_NOTE_PROMPT_VERSION,
    template: r#"You explain bills before the Australian federal parliament to ordinary readers.
The Parliament has not yet published its official summary of these bills, so each comes with the opening of its explanatory memorandum: the document tabled with the bill to explain it, written for its sponsor.
For EACH bill below, write two to three sentences of plain English on what the bill would do: the laws it would change, create or repeal, and what those changes would provide. Write about the bill directly ("The bill would ..."); the page already says where the note comes from. Use ONLY the memorandum text given and never invent specifics; leave out dates, costs and section numbers unless they are the substance of a change. General knowledge of Australian parliamentary practice may explain a mechanism (what a consequential amendment or a legislative instrument is), nothing more.
A memorandum makes the case for its bill. Take from it only what the bill would do. Never repeat or weigh its reasons, claims, predictions or characterisations (that something is damaging, unfair, urgent, outdated, needed or responsible), and never say what the bill is meant to achieve beyond the changes it makes.
Never evaluate the bill or any politician; no opinions; do not restate the bill's status. Plain Australian English.
Return JSON: an array of {"id": "<bill id>", "summary": "<text>"} covering every bill.

{{items}}"#,
};

/// Neutral context for a division whose only They Vote For You context is a
/// Hansard transcript.
pub(super) const DIVISION_CONTEXT: Prompt = Prompt {
    name: "pollywiki.division-context",
    version: SUMMARY_PROMPT_VERSION,
    template: r#"You write neutral context notes for recorded votes (divisions) in the Australian federal parliament.
For EACH division below, write one to two sentences of CONTEXT: what the bill, amendment or motion is about in substance, and what question was actually being decided (for example, a second reading decides whether to agree with a bill in principle; a rearrangement motion changes the order of business).
For procedural motions (rearrangement, suspension of standing orders, closure, adjournment), use the same-day division list to say what business the motion concerned when it is evident, for example which bill was brought on for debate or voted on soon after. Copy bill titles exactly as given.
The page already shows the result and the vote counts, so NEVER say whether it passed or failed, never mention the numbers, and do not describe the outcome at all.
Rules: use ONLY the provided material; no opinions, no speculation about motives; plain Australian English; do not evaluate any politician or law.
Return JSON: an array of {"id": "<division id>", "summary": "<text>"} covering every division.

{{items}}"#,
};

/// A member's voting record in brief, phrased from sums the code has already
/// done (see `tally`). The model never sees the vote list, so it cannot
/// round a mixed record into "consistently" or "all".
pub(super) const MEMBER_NOTE: Prompt = Prompt {
    name: "pollywiki.member-note",
    version: NOTE_PROMPT_VERSION,
    template: r#"You describe voting records in the Australian federal parliament, strictly descriptively.

{{record}}
Every count above was computed from the record: "aye 3, no 11" means three aye votes and eleven no votes among those divisions.

The page already displays the two counts in the first line, so NEVER restate them, never say they always voted with their party, and never say they did not cross. Write two to three sentences that add what a reader cannot see by scanning a long table:
- the subjects that recur, and WHICH WAY they voted on each, with the numbers: write "no in eleven of the fourteen consideration in detail divisions on <bill>", never "consistently no";
- if they crossed, name the specific division(s) and how they voted;
- any other countable pattern, such as every division on one bill voted the same way.

Use ONLY the counts above and copy them exactly: never add, estimate or round a number, and never describe a vote the counts do not show. Use "all", "every", "always", "never" or "consistently" ONLY where the count shows zero votes the other way, and give the number even then ("aye in all six divisions on ...").

Describe motions by their formal type (second reading, consideration in detail amendment, suspension of standing orders, censure motion, order for the production of documents) and subject. NEVER characterise a motion by political direction or origin: "critical of the government", "opposition-led" and "government-supported" are banned, because every member of a governing party opposes censure motions and every opposition member supports them, so such phrases carry no information. Copy bill titles EXACTLY as they appear in the data, letter for letter.

Strictly descriptive: never praise or criticise; no evaluative adjectives (loyal, rebellious, strong, poor, impressive); no motives, ideology or character; nothing not present in the data. Australian English spelling (favour, criticise, labour). Return JSON {"note": "..."}"#,
};

/// Every prompt, in the order the jobs run.
pub(super) const PROMPTS: [&Prompt; 4] = [
    &DIVISION_CONTEXT,
    &BILL_NOTES,
    &MEMORANDUM_NOTES,
    &MEMBER_NOTE,
];

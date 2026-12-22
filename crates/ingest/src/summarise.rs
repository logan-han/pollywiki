use crate::http::{polite_fetch, FetchOpts};
use crate::sources::aph_memoranda::{memorandum_key, Memorandum};
use crate::sources::tvfy::key_for;
use crate::store::Store;
use crate::tally::{self, Tally, VoteRow};
use crate::telemetry::{CallStatus, Langfuse, ModelCall, Usage};
use anyhow::{anyhow, Result};
use indexmap::IndexMap;
use pollywiki_schema::{Bill, Division, House, NoteSource, Person};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::time::SystemTime;

const DEFAULT_MODEL: &str = "gemini-3.1-flash-lite";
const BATCH_SIZE: usize = 8;
const DEFAULT_BASE_URL: &str = "https://generativelanguage.googleapis.com/v1beta";

/// Failures in a row before a job gives up for the night. In a row, not in
/// total: an overloaded model answers 503 to every third call for a few
/// minutes and then recovers, and the night that happened five scattered
/// failures among eight successes stopped the person notes at the letter A.
const MAX_FAILURES_IN_A_ROW: usize = 5;

/// Free-tier headroom: nightly needs a handful; the backfill spans a few runs.
fn request_cap() -> u32 {
    std::env::var("GEMINI_REQUEST_CAP")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(80)
}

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
    fn fill(&self, vars: &[(&str, &str)]) -> String {
        vars.iter()
            .fold(self.template.to_string(), |text, (name, value)| {
                text.replace(&format!("{{{{{name}}}}}"), value)
            })
    }
}

/// Where the model lives and how hard this run may lean on it. A value rather
/// than a set of constants so the whole summarise flow can be pointed at a
/// local server under test.
#[derive(Clone)]
pub struct Gemini {
    pub base_url: String,
    pub api_key: String,
    pub model: String,
    /// Spacing between calls; the free tier counts requests per minute.
    pub min_interval_ms: u64,
    /// Calls per run, so a backfill spans several nights instead of tripping
    /// the daily quota in one.
    pub request_cap: u32,
    /// Langfuse tracing of every call, when its keys are set.
    pub telemetry: Option<Langfuse>,
    /// The Langfuse prompt-management version of each prompt's template, by
    /// prompt name, once registered; a generation links to it.
    pub prompt_versions: HashMap<&'static str, i64>,
}

/// What a parser made of the model's text, plus anything it had to leave
/// out, which the trace records as a warning.
pub struct Parsed<T> {
    pub value: T,
    pub warning: Option<String>,
}

impl<T> Parsed<T> {
    fn clean(value: T) -> Self {
        Parsed {
            value,
            warning: None,
        }
    }
}

/// A reply the API gave: the text, what it cost and why it stopped.
struct Reply {
    text: String,
    usage: Option<Usage>,
    /// Gemini's finishReason: STOP for a complete answer, otherwise why the
    /// text ends where it does (MAX_TOKENS, SAFETY, ...).
    finish_reason: Option<String>,
    /// The concrete model version that served the call, when reported.
    model_version: Option<String>,
}

impl Gemini {
    pub fn from_env() -> Result<Self> {
        Ok(Gemini {
            base_url: DEFAULT_BASE_URL.to_string(),
            api_key: std::env::var("GEMINI_API_KEY")
                .map_err(|_| anyhow!("GEMINI_API_KEY not set; skipping AI summaries"))?,
            model: std::env::var("GEMINI_MODEL").unwrap_or_else(|_| DEFAULT_MODEL.to_string()),
            min_interval_ms: 6500,
            request_cap: request_cap(),
            telemetry: Langfuse::from_env().inspect(|_| {
                println!("summarise: Langfuse tracing on");
            }),
            prompt_versions: HashMap::new(),
        })
    }

    /// Mirrors each prompt's template into Langfuse prompt management and
    /// remembers the version there whose text it is, so every generation
    /// links to the exact text that produced it. Code stays the source of
    /// truth: a template changed here becomes a new version there on the
    /// next run, and an edit made there is superseded the same way. Without
    /// tracing, or when Langfuse cannot be reached, calls simply go unlinked.
    pub async fn with_prompts_registered(&self) -> Gemini {
        let mut gemini = self.clone();
        let Some(telemetry) = &self.telemetry else {
            return gemini;
        };
        for prompt in PROMPTS {
            match telemetry
                .register_prompt(prompt.name, prompt.template)
                .await
            {
                Ok(version) => {
                    gemini.prompt_versions.insert(prompt.name, version);
                }
                Err(err) => eprintln!(
                    "telemetry: {} not registered in Langfuse prompt management: {err}",
                    prompt.name
                ),
            }
        }
        if !gemini.prompt_versions.is_empty() {
            let listed = PROMPTS
                .iter()
                .filter_map(|p| {
                    gemini
                        .prompt_versions
                        .get(p.name)
                        .map(|v| format!("{} {v}", p.name))
                })
                .collect::<Vec<_>>()
                .join(", ");
            println!("summarise: prompts registered in Langfuse ({listed})");
        }
        gemini
    }

    /// One call to the model, parsed and traced as a unit under the prompt's
    /// name. The parse runs inside the trace so that a reply the job could
    /// not use is an error on the generation in Langfuse, with the text that
    /// was unusable, and a reply that left items out is a warning there,
    /// rather than either being a success with a line in the workflow log.
    async fn generate<T>(
        &self,
        prompt: &Prompt,
        text: &str,
        metadata: &[(&str, String)],
        parse: impl FnOnce(&str) -> Result<Parsed<T>>,
    ) -> Result<T> {
        let parameters =
            serde_json::json!({ "responseMimeType": "application/json", "temperature": 0.2 });
        let started = SystemTime::now();
        let (reply, result) = match self.call(text, &parameters).await {
            Ok(reply) => {
                let result = parse(&reply.text);
                (Some(reply), result)
            }
            Err(err) => (None, Err(err)),
        };
        if let Some(telemetry) = &self.telemetry {
            let mut metadata: Vec<(&str, String)> = metadata.to_vec();
            if let Some(reason) = reply.as_ref().and_then(|r| r.finish_reason.clone()) {
                metadata.push(("finish_reason", reason));
            }
            if let Some(model_version) = reply.as_ref().and_then(|r| r.model_version.clone()) {
                metadata.push(("model_version", model_version));
            }
            let status = match (&reply, &result) {
                (
                    _,
                    Ok(Parsed {
                        warning: Some(warning),
                        ..
                    }),
                ) => CallStatus::Warning(warning.clone()),
                (_, Ok(_)) => CallStatus::Ok,
                (Some(_), Err(err)) => CallStatus::Error(format!("unusable reply: {err}")),
                (None, Err(err)) => CallStatus::Error(err.to_string()),
            };
            let version = format!("v{}", prompt.version);
            telemetry
                .record(&ModelCall {
                    name: prompt.name,
                    version: &version,
                    prompt_version: self.prompt_versions.get(prompt.name).copied(),
                    model: &self.model,
                    parameters: &parameters,
                    prompt: text,
                    output: reply.as_ref().map(|r| r.text.as_str()),
                    status,
                    usage: reply.as_ref().and_then(|r| r.usage),
                    started,
                    ended: SystemTime::now(),
                    metadata: &metadata,
                })
                .await;
        }
        result.map(|parsed| parsed.value)
    }

    /// politeFetch paces requests per host and retries 429/5xx with backoff,
    /// which keeps the run inside the free-tier per-minute limits.
    async fn call(&self, prompt: &str, parameters: &Value) -> Result<Reply> {
        let body = serde_json::json!({
            "contents": [{ "parts": [{ "text": prompt }] }],
            "generationConfig": parameters,
        });
        let mut opts = FetchOpts::min_interval(self.min_interval_ms)
            .with_header("x-goog-api-key", &self.api_key);
        opts.post_json = Some(serde_json::to_string(&body)?);
        // An overloaded model answers 503 for minutes at a time, and the
        // default two-second steps burn every attempt before it clears.
        // Twenty-second steps (20, 40, then 60 seconds) ride out most windows.
        opts.backoff_ms = Some(20_000);
        let res = polite_fetch(
            &format!(
                "{}/models/{}:generateContent",
                self.base_url.trim_end_matches('/'),
                self.model
            ),
            &opts,
        )
        .await?;
        let data: Value = res.json().await?;
        let text_at = |pointer: &str| {
            data.pointer(pointer)
                .and_then(Value::as_str)
                .map(str::to_string)
        };
        let finish_reason = text_at("/candidates/0/finishReason");
        let model_version = text_at("/modelVersion");
        let Some(text) = text_at("/candidates/0/content/parts/0/text").filter(|t| !t.is_empty())
        else {
            // Why there is no text is the useful part: a reply cut off at the
            // token limit and one blocked for safety call for different fixes.
            let why = finish_reason
                .clone()
                .or_else(|| text_at("/promptFeedback/blockReason"))
                .map(|reason| format!(" ({reason})"))
                .unwrap_or_default();
            return Err(anyhow!("gemini: empty response{why}"));
        };
        Ok(Reply {
            text,
            usage: Usage::from_gemini(&data),
            finish_reason,
            model_version,
        })
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AiSummary {
    pub text: String,
    pub model: String,
    pub generated_at: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub prompt_version: Option<i64>,
    /// What a bill's note was written from, where not its official summary.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<NoteSource>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AiPersonNote {
    pub text: String,
    pub model: String,
    pub generated_at: String,
    pub votes_considered: i64,
    /// Votes against the member's grouping when the note was written; one
    /// more is a reason to rewrite at once.
    #[serde(default)]
    pub crossed_considered: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub prompt_version: Option<i64>,
}

/// Bump to regenerate every division summary after a prompt change.
const SUMMARY_PROMPT_VERSION: i64 = 3;

/// Bump to regenerate every bill note after a prompt change.
const BILL_NOTE_PROMPT_VERSION: i64 = 3;

/// Bump to regenerate every bill note written from a memorandum. Kept apart
/// from the summary prompt's version, so a change to one leaves the other's
/// notes be.
const MEMORANDUM_NOTE_PROMPT_VERSION: i64 = 1;

/// Bump to regenerate every note after a prompt change.
const NOTE_PROMPT_VERSION: i64 = 4;

/// Plain-English context per bill. Unlike division summaries, general
/// knowledge of Australian parliamentary practice is allowed to explain the
/// MECHANISM (what an appropriation bill is); anything specific to this bill
/// must come from the official summary alone.
const BILL_NOTES: Prompt = Prompt {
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
const MEMORANDUM_NOTES: Prompt = Prompt {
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
const DIVISION_CONTEXT: Prompt = Prompt {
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
const MEMBER_NOTE: Prompt = Prompt {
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
const PROMPTS: [&Prompt; 4] = [
    &DIVISION_CONTEXT,
    &BILL_NOTES,
    &MEMORANDUM_NOTES,
    &MEMBER_NOTE,
];

/// TVFY's context field is a written summary for most bill votes but a raw
/// Hansard excerpt for procedural motions. A transcript quotes speakers, so a
/// paragraph consisting solely of a sitting member's name marks it.
pub fn is_transcript(summary: &str, member_names: &HashSet<String>) -> bool {
    summary
        .split('\n')
        .map(str::trim)
        .any(|line| member_names.contains(line))
}

/// Generates the machine-written layers: neutral context for divisions whose
/// only TVFY context is a transcript, and descriptive voting-pattern notes per
/// person. Grounded strictly on the record; stored under derived/ and always
/// rendered with a clear AI label.
pub async fn summarise(store: &Store, people: &[Person]) -> Result<()> {
    summarise_with(store, people, &Gemini::from_env()?).await
}

/// The flow itself, against a given model endpoint.
pub async fn summarise_with(store: &Store, people: &[Person], gemini: &Gemini) -> Result<()> {
    let gemini = gemini.with_prompts_registered().await;
    let names: HashSet<String> = people.iter().map(|p| p.name.clone()).collect();
    let (divisions, bills) = load_records(store).await?;
    let memoranda = load_memoranda(store, &bills).await?;

    division_summaries(store, &gemini, &divisions, &names, &bills).await?;
    let bill_list: Vec<&Bill> = bills.values().collect();
    bill_notes(store, &gemini, &bill_list, &memoranda).await?;
    person_notes(store, &gemini, people, &divisions).await?;
    Ok(())
}

/// Every division and bill in the store, the bills by id.
async fn load_records(store: &Store) -> Result<(Vec<Division>, IndexMap<String, Bill>)> {
    let keys = store.list("canonical/divisions/").await?;
    let divisions: Vec<Division> = store
        .get_json_many::<Division>(&keys)
        .await?
        .into_iter()
        .flatten()
        .collect();
    let keys = store.list("canonical/bills/").await?;
    let bills: IndexMap<String, Bill> = store
        .get_json_many::<Bill>(&keys)
        .await?
        .into_iter()
        .flatten()
        .map(|bill| (bill.id.clone(), bill))
        .collect();
    Ok((divisions, bills))
}

/// The opening of each memorandum read for a bill APH has yet to summarise,
/// by bill id.
async fn load_memoranda(
    store: &Store,
    bills: &IndexMap<String, Bill>,
) -> Result<IndexMap<String, String>> {
    let ids: Vec<&String> = bills
        .values()
        .filter(|b| !b.has_summary())
        .map(|b| &b.id)
        .collect();
    let keys: Vec<String> = ids.iter().map(|id| memorandum_key(id)).collect();
    Ok(ids
        .into_iter()
        .zip(store.get_json_many::<Memorandum>(&keys).await?)
        .filter_map(|(id, memorandum)| Some((id.clone(), memorandum?.outline)))
        .collect())
}

/// Everything the jobs write for, whether or not it is pending: each bill
/// with an official summary, each bill APH has yet to summarise whose
/// memorandum has been read, each division whose only context is a
/// transcript, and each member with enough votes for a note, with the input
/// its prompt is filled with.
struct Writable {
    bills: IndexMap<String, String>,
    memoranda: IndexMap<String, String>,
    divisions: IndexMap<String, String>,
    /// The record a note is written from, and the votes and crossings it
    /// counts, which decide when the nightly run next rewrites it.
    members: IndexMap<String, (String, i64, i64)>,
}

fn writable(
    people: &[Person],
    divisions: &[Division],
    bills: &IndexMap<String, Bill>,
    memoranda: &IndexMap<String, String>,
) -> Writable {
    let names: HashSet<String> = people.iter().map(|p| p.name.clone()).collect();
    let by_day = divisions_by_day(divisions);
    let votes = votes_by_slug(divisions);
    let (reps, senate) = chamber_totals(divisions);
    Writable {
        bills: bills
            .values()
            .filter(|b| b.has_summary())
            .map(|b| (b.id.clone(), bill_block(b)))
            .collect(),
        memoranda: bills
            .values()
            .filter(|b| !b.has_summary())
            .filter_map(|b| {
                let outline = memoranda.get(&b.id)?;
                Some((b.id.clone(), memorandum_block(b, outline)))
            })
            .collect(),
        divisions: divisions
            .iter()
            .filter(|d| {
                d.summary
                    .as_deref()
                    .is_some_and(|s| is_transcript(s, &names))
            })
            .map(|d| (d.id.clone(), division_block(d, bills, &by_day)))
            .collect(),
        members: people
            .iter()
            .filter_map(|person| {
                let votes = votes.get(person.slug.as_str())?;
                if votes.len() < MIN_VOTES_FOR_NOTE {
                    return None;
                }
                let chamber = match person.house {
                    House::Representatives => reps,
                    House::Senate => senate,
                };
                let crossed = votes.iter().filter(|v| v.crossed).count();
                Some((
                    person.slug.clone(),
                    (
                        member_record(person, votes, chamber),
                        votes.len() as i64,
                        crossed as i64,
                    ),
                ))
            })
            .collect(),
    }
}

/// One item as `export` writes it: what kind of text it needs, whose it is,
/// and the input its prompt is filled with.
#[derive(Debug, Serialize, Deserialize)]
pub struct ExportedItem {
    pub kind: String,
    pub id: String,
    pub input: String,
}

/// Writes every prompt input the jobs would send, pending or not, so the
/// text can be written outside the nightly run and brought back by `import`.
/// `templates.json` holds the instructions each kind is written to, with the
/// place its input goes; `items.jsonl` holds one item per line.
pub async fn export(store: &Store, people: &[Person], dir: &std::path::Path) -> Result<()> {
    let (divisions, bills) = load_records(store).await?;
    let memoranda = load_memoranda(store, &bills).await?;
    let writable = writable(people, &divisions, &bills, &memoranda);
    std::fs::create_dir_all(dir)?;
    let template = |prompt: &Prompt| {
        serde_json::json!({
            "prompt": prompt.name,
            "version": prompt.version,
            "template": prompt.template,
        })
    };
    let templates = serde_json::json!({
        "bill": template(&BILL_NOTES),
        "bill-memorandum": template(&MEMORANDUM_NOTES),
        "division": template(&DIVISION_CONTEXT),
        "member": template(&MEMBER_NOTE),
    });
    std::fs::write(
        dir.join("templates.json"),
        serde_json::to_string_pretty(&templates)?,
    )?;
    let mut lines = String::new();
    let items = writable
        .bills
        .iter()
        .map(|(id, input)| ("bill", id, input))
        .chain(
            writable
                .memoranda
                .iter()
                .map(|(id, input)| ("bill-memorandum", id, input)),
        )
        .chain(
            writable
                .divisions
                .iter()
                .map(|(id, input)| ("division", id, input)),
        )
        .chain(
            writable
                .members
                .iter()
                .map(|(slug, (record, _, _))| ("member", slug, record)),
        );
    for (kind, id, input) in items {
        lines.push_str(&serde_json::to_string(&ExportedItem {
            kind: kind.to_string(),
            id: id.clone(),
            input: input.clone(),
        })?);
        lines.push('\n');
    }
    std::fs::write(dir.join("items.jsonl"), lines)?;
    println!(
        "summarise: exported {} bills, {} from memoranda, {} divisions and {} members to {}",
        writable.bills.len(),
        writable.memoranda.len(),
        writable.divisions.len(),
        writable.members.len(),
        dir.display()
    );
    Ok(())
}

/// Text written for one exported item.
#[derive(Debug, Deserialize)]
struct ImportedText {
    kind: String,
    id: String,
    text: String,
}

/// Brings back text written outside the nightly run, one JSON line per item
/// ({"kind","id","text"}), checked as a model's reply would be: an item must
/// still be one its job writes for, a context or note must say something,
/// and a note may cite no number its record lacks. Accepted text is stored
/// under the model that wrote it and the current prompt versions, so the
/// nightly run leaves it be until the record moves on. Anything rejected is
/// listed and fails the command once the rest is stored.
pub async fn import(
    store: &Store,
    people: &[Person],
    file: &std::path::Path,
    model: &str,
) -> Result<()> {
    if model.trim().is_empty() {
        return Err(anyhow!(
            "an import needs the name of the model that wrote it"
        ));
    }
    let (divisions, bills) = load_records(store).await?;
    let memoranda = load_memoranda(store, &bills).await?;
    let writable = writable(people, &divisions, &bills, &memoranda);
    let raw = std::fs::read_to_string(file)?;
    let mut written = 0;
    let mut rejected: Vec<String> = Vec::new();
    for (n, line) in raw.lines().enumerate() {
        if line.trim().is_empty() {
            continue;
        }
        let item: ImportedText =
            serde_json::from_str(line).map_err(|err| anyhow!("line {}: {err}", n + 1))?;
        let text = item.text.trim().to_string();
        let summary = |version: i64| AiSummary {
            text: text.clone(),
            model: model.to_string(),
            generated_at: crate::now_iso(),
            prompt_version: Some(version),
            source: None,
        };
        match item.kind.as_str() {
            // An empty bill note is an answer: the summary is plain already.
            "bill" if writable.bills.contains_key(&item.id) => {
                store
                    .put_json(&bill_note_key(&item.id), &summary(BILL_NOTE_PROMPT_VERSION))
                    .await?;
            }
            // A bill is written from its memorandum only to say what it does.
            "bill-memorandum" if writable.memoranda.contains_key(&item.id) && !text.is_empty() => {
                store
                    .put_json(
                        &bill_note_key(&item.id),
                        &AiSummary {
                            source: Some(NoteSource::Memorandum),
                            ..summary(MEMORANDUM_NOTE_PROMPT_VERSION)
                        },
                    )
                    .await?;
            }
            "division" if writable.divisions.contains_key(&item.id) && !text.is_empty() => {
                store
                    .put_json(&ai_key(&item.id), &summary(SUMMARY_PROMPT_VERSION))
                    .await?;
            }
            "member" if !text.is_empty() => {
                let Some((record, votes, crossed)) = writable.members.get(&item.id) else {
                    rejected.push(format!("member {}: no note is written for them", item.id));
                    continue;
                };
                if let Some(n) = unrecorded_number(&text, record) {
                    rejected.push(format!(
                        "member {}: cites {n}, which is not in the record",
                        item.id
                    ));
                    continue;
                }
                store
                    .put_json(
                        &note_key(&item.id),
                        &AiPersonNote {
                            text: text.clone(),
                            model: model.to_string(),
                            generated_at: crate::now_iso(),
                            votes_considered: *votes,
                            crossed_considered: *crossed,
                            prompt_version: Some(NOTE_PROMPT_VERSION),
                        },
                    )
                    .await?;
            }
            kind => {
                rejected.push(format!(
                    "{kind} {}: not an item its job writes for, or empty",
                    item.id
                ));
                continue;
            }
        }
        written += 1;
    }
    println!("summarise: imported {written} texts written by {model}");
    if !rejected.is_empty() {
        for reason in &rejected {
            eprintln!("summarise: rejected {reason}");
        }
        return Err(anyhow!("{} imported texts rejected", rejected.len()));
    }
    Ok(())
}

/// The rows a batch prompt asked for, keyed by id and limited to the ids it
/// asked about. Ids the model left out (or, when an empty text is not an
/// answer, answered with nothing) are reported for the trace; those items
/// stay pending and are asked again next run.
fn parse_batch(
    text: &str,
    expected: &[&str],
    what: &str,
    empty_is_an_answer: bool,
) -> Result<Parsed<IndexMap<String, String>>> {
    let rows: Vec<Value> = serde_json::from_str(text)?;
    let valid: HashSet<&str> = expected.iter().copied().collect();
    let mut out = IndexMap::new();
    for row in rows {
        let (Some(id), Some(summary)) = (
            row.get("id").and_then(Value::as_str),
            row.get("summary").and_then(Value::as_str),
        ) else {
            continue;
        };
        let summary = summary.trim();
        if valid.contains(id) && (empty_is_an_answer || !summary.is_empty()) {
            out.insert(id.to_string(), summary.to_string());
        }
    }
    let missing: Vec<&str> = expected
        .iter()
        .copied()
        .filter(|id| !out.contains_key(*id))
        .collect();
    let warning = (!missing.is_empty()).then(|| {
        format!(
            "{} of {} {what} missing from the reply: {}",
            missing.len(),
            expected.len(),
            missing.join(",")
        )
    });
    Ok(Parsed {
        value: out,
        warning,
    })
}

pub fn bill_note_key(id: &str) -> String {
    format!("derived/ai-bill-notes/{id}.json")
}

/// One kind of bill note: the prompt it is written to, and what it is
/// written from where that is not the official summary.
struct BillNoteKind {
    prompt: &'static Prompt,
    source: Option<NoteSource>,
    /// Whether an empty reply is the model's judgement that the bill needs
    /// no note, rather than a reply that left it out.
    empty_is_an_answer: bool,
}

const FROM_SUMMARY: BillNoteKind = BillNoteKind {
    prompt: &BILL_NOTES,
    source: None,
    empty_is_an_answer: true,
};

const FROM_MEMORANDUM: BillNoteKind = BillNoteKind {
    prompt: &MEMORANDUM_NOTES,
    source: Some(NoteSource::Memorandum),
    empty_is_an_answer: false,
};

async fn bill_notes(
    store: &Store,
    gemini: &Gemini,
    bills: &[&Bill],
    memoranda: &IndexMap<String, String>,
) -> Result<()> {
    let mut from_summary: Vec<(&Bill, String)> = Vec::new();
    let mut from_memorandum: Vec<(&Bill, String)> = Vec::new();
    let mut unexplained = 0;
    let keys: Vec<String> = bills.iter().map(|b| bill_note_key(&b.id)).collect();
    let notes = store.get_json_many::<AiSummary>(&keys).await?;
    for (bill, existing) in bills.iter().zip(notes) {
        let current = |kind: &BillNoteKind| {
            existing.as_ref().is_some_and(|note| {
                note.source == kind.source && note.prompt_version == Some(kind.prompt.version)
            })
        };
        // A note written from the memorandum gives way to one written from
        // the summary as soon as APH publishes it.
        if bill.has_summary() {
            if !current(&FROM_SUMMARY) {
                from_summary.push((bill, bill_block(bill)));
            }
        } else if let Some(outline) = memoranda.get(&bill.id) {
            if !current(&FROM_MEMORANDUM) {
                from_memorandum.push((bill, memorandum_block(bill, outline)));
            }
        } else {
            // With neither a summary nor a memorandum, only a title is left,
            // which the model could but paraphrase: no note, and any note
            // the bill had is removed.
            unexplained += 1;
            if existing.is_some() {
                store.delete(&bill_note_key(&bill.id)).await?;
            }
        }
    }
    if unexplained > 0 {
        println!("summarise: {unexplained} bills have neither an official summary nor a memorandum read, so no note");
    }
    write_bill_notes(store, gemini, &FROM_SUMMARY, &from_summary).await?;
    write_bill_notes(store, gemini, &FROM_MEMORANDUM, &from_memorandum).await
}

/// Writes one kind of note for each pending bill, given with the input its
/// prompt is filled with, a batch to a request.
async fn write_bill_notes(
    store: &Store,
    gemini: &Gemini,
    kind: &BillNoteKind,
    pending: &[(&Bill, String)],
) -> Result<()> {
    let what = match kind.source {
        None => "bill notes",
        Some(NoteSource::Memorandum) => "bill notes from memoranda",
    };
    if pending.is_empty() {
        println!("summarise: no {what} pending");
        return Ok(());
    }

    let cap = gemini.request_cap;
    let mut requests = 0;
    let mut written = 0;
    let mut failed = 0;
    let mut in_a_row = 0;
    for (i, batch) in pending.chunks(BATCH_SIZE).enumerate() {
        requests += 1;
        if requests > cap {
            println!(
                "summarise: {what} cap {cap} reached, {} left for next run",
                pending.len() - i * BATCH_SIZE
            );
            break;
        }
        match generate_bill_batch(gemini, kind, batch).await {
            Ok(results) => {
                in_a_row = 0;
                for (bill, _) in batch {
                    let Some(text) = results.get(&bill.id) else {
                        continue;
                    };
                    // An empty text records the model's judgement that the official
                    // summary is already plain enough; the bill is not retried.
                    store
                        .put_json(
                            &bill_note_key(&bill.id),
                            &AiSummary {
                                text: text.clone(),
                                model: gemini.model.clone(),
                                generated_at: crate::now_iso(),
                                prompt_version: Some(kind.prompt.version),
                                source: kind.source,
                            },
                        )
                        .await?;
                    if !text.is_empty() {
                        written += 1;
                    }
                }
            }
            Err(err) => {
                failed += 1;
                in_a_row += 1;
                eprintln!(
                    "summarise: {what} batch at {} failed - {err}",
                    i * BATCH_SIZE
                );
                if in_a_row >= MAX_FAILURES_IN_A_ROW {
                    return Err(anyhow!(
                        "summarise: too many failed bill batches in a row, aborting"
                    ));
                }
            }
        }
    }
    println!(
        "summarise: wrote {written} {what} (model {}, {failed} failed batches)",
        gemini.model
    );
    Ok(())
}

/// One bill as a prompt gives it: its title and its official summary.
fn bill_block(b: &Bill) -> String {
    format!(
        "<bill id=\"{}\">\nTitle: {}\nOfficial summary: {}\n</bill>",
        b.id,
        b.title,
        b.summary.as_deref().unwrap_or_default()
    )
}

/// One bill APH has yet to summarise, as the memorandum prompt gives it: its
/// title, what kind of bill it is, and the opening of its memorandum.
fn memorandum_block(b: &Bill, outline: &str) -> String {
    format!(
        "<bill id=\"{}\">\nTitle: {}\nType: {}\nExplanatory memorandum (opening):\n{}\n</bill>",
        b.id,
        b.title,
        b.bill_type.as_deref().unwrap_or("not recorded"),
        outline
    )
}

async fn generate_bill_batch(
    gemini: &Gemini,
    kind: &BillNoteKind,
    batch: &[(&Bill, String)],
) -> Result<IndexMap<String, String>> {
    let items = batch
        .iter()
        .map(|(_, block)| block.as_str())
        .collect::<Vec<_>>()
        .join("\n\n");
    let ids: Vec<&str> = batch.iter().map(|(b, _)| b.id.as_str()).collect();
    gemini
        .generate(
            kind.prompt,
            &kind.prompt.fill(&[("items", &items)]),
            &[
                ("bills", ids.join(",")),
                ("prompt_version", kind.prompt.version.to_string()),
            ],
            |text| parse_batch(text, &ids, "bills", kind.empty_is_an_answer),
        )
        .await
}

async fn division_summaries(
    store: &Store,
    gemini: &Gemini,
    divisions: &[Division],
    names: &HashSet<String>,
    bills: &IndexMap<String, Bill>,
) -> Result<()> {
    let transcripts: Vec<&Division> = divisions
        .iter()
        .filter(|d| {
            d.summary
                .as_deref()
                .is_some_and(|summary| is_transcript(summary, names))
        })
        .collect();
    let keys: Vec<String> = transcripts.iter().map(|d| ai_key(&d.id)).collect();
    let existing = store.get_json_many::<AiSummary>(&keys).await?;
    let pending: Vec<&Division> = transcripts
        .into_iter()
        .zip(existing)
        .filter(|(_, existing)| {
            existing.as_ref().map(|e| e.prompt_version) != Some(Some(SUMMARY_PROMPT_VERSION))
        })
        .map(|(division, _)| division)
        .collect();
    if pending.is_empty() {
        println!("summarise: no divisions pending");
        return Ok(());
    }

    let by_day = divisions_by_day(divisions);

    let cap = gemini.request_cap;
    let mut requests = 0;
    let mut written = 0;
    let mut failed_batches = 0;
    let mut in_a_row = 0;
    for (i, batch) in pending.chunks(BATCH_SIZE).enumerate() {
        requests += 1;
        if requests > cap {
            println!(
                "summarise: request cap {cap} reached, {} left for next run",
                pending.len() - i * BATCH_SIZE
            );
            break;
        }
        // A failed batch is skipped, not fatal: its divisions stay pending and
        // are retried on the next run.
        match generate_batch(gemini, batch, bills, &by_day).await {
            Ok(results) => {
                in_a_row = 0;
                for division in batch {
                    let Some(text) = results.get(&division.id) else {
                        continue;
                    };
                    store
                        .put_json(
                            &ai_key(&division.id),
                            &AiSummary {
                                text: text.clone(),
                                model: gemini.model.clone(),
                                generated_at: crate::now_iso(),
                                prompt_version: Some(SUMMARY_PROMPT_VERSION),
                                source: None,
                            },
                        )
                        .await?;
                    written += 1;
                }
            }
            Err(err) => {
                failed_batches += 1;
                in_a_row += 1;
                eprintln!("summarise: batch at {} failed - {err}", i * BATCH_SIZE);
                if in_a_row >= MAX_FAILURES_IN_A_ROW {
                    return Err(anyhow!(
                        "summarise: too many failed batches in a row, aborting run"
                    ));
                }
            }
        }
    }
    println!(
        "summarise: wrote {written} of {} pending (model {}, {failed_batches} failed batches)",
        pending.len(),
        gemini.model
    );
    Ok(())
}

/// Same-day division titles give procedural motions their real context: a
/// rearrangement or gag motion is about whatever business surrounded it.
fn divisions_by_day(divisions: &[Division]) -> IndexMap<String, Vec<&Division>> {
    let mut by_day: IndexMap<String, Vec<&Division>> = IndexMap::new();
    for d in divisions {
        by_day
            .entry(format!("{}/{}", d.house, d.date))
            .or_default()
            .push(d);
    }
    for list in by_day.values_mut() {
        list.sort_by_key(|d| d.number);
    }
    by_day
}

pub fn ai_key(division_id: &str) -> String {
    format!("derived/ai-summaries/{}.json", key_for(division_id))
}

pub fn note_key(slug: &str) -> String {
    format!("derived/ai-person-notes/{slug}.json")
}

const MIN_VOTES_FOR_NOTE: usize = 10;

/// New divisions a member must have voted in before their note is rewritten.
/// Rewriting after every sitting day churned the text of every note for
/// three nights at a time; ten divisions is about a sitting week.
const REWRITE_AFTER_VOTES: i64 = 10;

/// Whether a stored note still describes the record: written with the
/// current prompt, with the same crossings (one more is news), and before
/// the record grew by `REWRITE_AFTER_VOTES` divisions or shrank at all.
fn note_is_current(existing: &AiPersonNote, votes: usize, crossed: usize) -> bool {
    let grown = votes as i64 - existing.votes_considered;
    existing.prompt_version == Some(NOTE_PROMPT_VERSION)
        && existing.crossed_considered == crossed as i64
        && (0..REWRITE_AFTER_VOTES).contains(&grown)
}

async fn person_notes(
    store: &Store,
    gemini: &Gemini,
    people: &[Person],
    divisions: &[Division],
) -> Result<()> {
    let votes_by_slug = votes_by_slug(divisions);
    let chamber_totals = chamber_totals(divisions);

    let cap = gemini.request_cap;
    let mut requests = 0;
    let mut written = 0;
    let mut failed = 0;
    let mut in_a_row = 0;
    let keys: Vec<String> = people.iter().map(|p| note_key(&p.slug)).collect();
    let notes = store.get_json_many::<AiPersonNote>(&keys).await?;
    for (person, existing) in people.iter().zip(notes) {
        let empty = Vec::new();
        let votes = votes_by_slug.get(person.slug.as_str()).unwrap_or(&empty);
        if votes.len() < MIN_VOTES_FOR_NOTE {
            continue;
        }
        let crossed = votes.iter().filter(|v| v.crossed).count();
        // A different model alone is not a reason to rewrite: it would churn
        // every note whenever a quota fallback model runs.
        if existing.is_some_and(|e| note_is_current(&e, votes.len(), crossed)) {
            continue;
        }
        if requests >= cap {
            println!("summarise: person-note cap {cap} reached, rest next run");
            break;
        }
        let chamber_divisions = match person.house {
            House::Representatives => chamber_totals.0,
            House::Senate => chamber_totals.1,
        };
        let note =
            generate_person_note(gemini, person, votes, chamber_divisions, &mut requests).await;
        match note {
            Ok(text) => {
                in_a_row = 0;
                store
                    .put_json(
                        &note_key(&person.slug),
                        &AiPersonNote {
                            text,
                            model: gemini.model.clone(),
                            generated_at: crate::now_iso(),
                            votes_considered: votes.len() as i64,
                            crossed_considered: crossed as i64,
                            prompt_version: Some(NOTE_PROMPT_VERSION),
                        },
                    )
                    .await?;
                written += 1;
            }
            Err(err) => {
                failed += 1;
                in_a_row += 1;
                eprintln!("summarise: note for {} failed - {err}", person.slug);
                if in_a_row >= MAX_FAILURES_IN_A_ROW {
                    return Err(anyhow!(
                        "summarise: too many failed person notes in a row, aborting"
                    ));
                }
            }
        }
    }
    println!(
        "summarise: wrote {written} person notes (model {}, {failed} failed)",
        gemini.model
    );
    Ok(())
}

/// Each member's votes, as rows the tally can sum.
fn votes_by_slug(divisions: &[Division]) -> IndexMap<&str, Vec<VoteRow<'_>>> {
    let mut out: IndexMap<&str, Vec<VoteRow>> = IndexMap::new();
    for division in divisions {
        for vote in &division.votes {
            out.entry(vote.person_slug.as_str())
                .or_default()
                .push(VoteRow {
                    division,
                    vote: vote.vote,
                    crossed: vote.against_group_majority == Some(true),
                });
        }
    }
    out
}

/// Divisions held in the House and in the Senate.
fn chamber_totals(divisions: &[Division]) -> (usize, usize) {
    (
        divisions
            .iter()
            .filter(|d| d.house == House::Representatives)
            .count(),
        divisions
            .iter()
            .filter(|d| d.house == House::Senate)
            .count(),
    )
}

/// The numbers in the note that the record it was written from does not
/// contain, smallest first. The model is told to copy counts exactly; a
/// figure it made up, or a vote count it worked out for itself, is the
/// failure this catches.
fn unrecorded_numbers(note: &str, record: &str) -> Vec<u64> {
    let recorded = tally::numbers_in(record);
    tally::numbers_in(note)
        .into_iter()
        .filter(|n| !recorded.contains(n))
        .collect()
}

/// The first of them, which is the one a refusal names.
fn unrecorded_number(note: &str, record: &str) -> Option<u64> {
    unrecorded_numbers(note, record).into_iter().next()
}

/// Times a note the number check refused is asked for again in one run.
const NOTE_CORRECTIONS: usize = 2;

/// What a refused note is sent back with, after the prompt it answered: the
/// text, the figures the data does not hold, and the rule they broke.
fn correction(note: &str, unrecorded: &[u64]) -> String {
    let figures = unrecorded
        .iter()
        .map(u64::to_string)
        .collect::<Vec<_>>()
        .join(", ");
    format!(
        "Your last answer could not be used. It was:\n{note}\n\n\
         It cites figures that are not counts in the data above ({figures}), so they were added \
         up, estimated or made up. Write the note again. Copy every figure exactly from a single \
         line of the data, never add the counts of different lines or stages together, and leave \
         out any pattern that cannot be stated that way. Return JSON {{\"note\": \"...\"}}"
    )
}

/// The note is phrased from sums the code has already done (see `tally`):
/// per bill and stage, per kind of motion, plus the divisions where the
/// member voted against their grouping. A note is only kept if every number
/// in it appears in those sums. One refused for a number is asked for again
/// with the refused text and the figures at fault: at a low temperature the
/// same prompt draws the same mistake every night, and it is being told what
/// was wrong that moves the model off it. `requests` counts each call made.
async fn generate_person_note(
    gemini: &Gemini,
    person: &Person,
    votes: &[VoteRow<'_>],
    chamber_divisions: usize,
    requests: &mut u32,
) -> Result<String> {
    let record = member_record(person, votes, chamber_divisions);
    let prompt = MEMBER_NOTE.fill(&[("record", &record)]);

    let mut asked = prompt.clone();
    let mut corrections = 0;
    loop {
        let mut metadata = vec![
            ("person", person.slug.clone()),
            ("prompt_version", NOTE_PROMPT_VERSION.to_string()),
        ];
        if corrections > 0 {
            metadata.push(("correction", corrections.to_string()));
        }
        // The refused text and its figures, when the number check is why.
        let mut refused: Option<(String, Vec<u64>)> = None;
        *requests += 1;
        let result = gemini
            .generate(&MEMBER_NOTE, &asked, &metadata, |text| {
                let parsed: Value = serde_json::from_str(text)?;
                let note = parsed
                    .get("note")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|n| !n.is_empty())
                    .ok_or_else(|| anyhow!("gemini: missing note field"))?;
                let unrecorded = unrecorded_numbers(note, &record);
                if let Some(n) = unrecorded.first().copied() {
                    refused = Some((note.to_string(), unrecorded));
                    return Err(anyhow!("note cites {n}, which is not in the record"));
                }
                Ok(Parsed::clean(note.to_string()))
            })
            .await;
        match refused {
            Some((note, unrecorded)) if corrections < NOTE_CORRECTIONS => {
                corrections += 1;
                asked = format!("{prompt}\n\n{}", correction(&note, &unrecorded));
            }
            _ => return result,
        }
    }
}

/// What a member note is written from: the two headline counts, then the
/// tally's sums per bill and stage and per kind of motion.
fn member_record(person: &Person, votes: &[VoteRow<'_>], chamber_divisions: usize) -> String {
    let crossed = votes.iter().filter(|v| v.crossed).count();
    format!(
        "Data for {name} ({group}), {house}:\n\
         - Voted in {voted} of {total} recorded divisions; {crossed} vote{plural} against their party grouping's majority.\n\
         \n\
         {tally}",
        name = person.name,
        group = person.group,
        house = match person.house {
            House::Senate => "Senate",
            House::Representatives => "House of Representatives",
        },
        voted = votes.len(),
        total = chamber_divisions,
        crossed = crossed,
        plural = if crossed == 1 { "" } else { "s" },
        tally = Tally::of(votes).render(),
    )
}

/// One division as a prompt gives it: the motion, the bills it concerned
/// with their official summaries, the rest of that day's divisions in the
/// chamber, and the start of the Hansard excerpt.
fn division_block(
    d: &Division,
    bills: &IndexMap<String, Bill>,
    by_day: &IndexMap<String, Vec<&Division>>,
) -> String {
    let related = d
        .bill_ids
        .iter()
        .filter_map(|id| bills.get(id))
        .map(|b| {
            format!(
                "- {}: {}",
                b.title,
                b.summary.as_deref().unwrap_or("no official summary")
            )
        })
        .collect::<Vec<_>>()
        .join("\n");
    let same_day = by_day
        .get(&format!("{}/{}", d.house, d.date))
        .map(|list| {
            list.iter()
                .filter(|s| s.id != d.id)
                .map(|s| format!("- (division {}) {}", s.number, s.name))
                .collect::<Vec<_>>()
                .join("\n")
        })
        .unwrap_or_default();
    format!(
        "<division id=\"{id}\">\nMotion: {name} (division {number} of the day)\nHouse: {house}, Date: {date}\n{related_block}{same_day_block}Official record excerpt:\n{excerpt}\n</division>",
        id = d.id,
        name = d.name,
        number = d.number,
        house = match d.house {
            House::Senate => "Senate",
            House::Representatives => "House of Representatives",
        },
        date = d.date,
        related_block = if related.is_empty() {
            String::new()
        } else {
            format!("Related bills (official summaries):\n{related}\n")
        },
        same_day_block = if same_day.is_empty() {
            String::new()
        } else {
            format!("Other divisions in this chamber the same day, in order:\n{same_day}\n")
        },
        excerpt = utf16_slice(d.summary.as_deref().unwrap_or(""), 2200),
    )
}

async fn generate_batch(
    gemini: &Gemini,
    batch: &[&Division],
    bills: &IndexMap<String, Bill>,
    by_day: &IndexMap<String, Vec<&Division>>,
) -> Result<IndexMap<String, String>> {
    let items = batch
        .iter()
        .map(|d| division_block(d, bills, by_day))
        .collect::<Vec<_>>()
        .join("\n\n");
    let ids: Vec<&str> = batch.iter().map(|d| d.id.as_str()).collect();
    gemini
        .generate(
            &DIVISION_CONTEXT,
            &DIVISION_CONTEXT.fill(&[("items", &items)]),
            &[
                ("divisions", ids.join(",")),
                ("prompt_version", SUMMARY_PROMPT_VERSION.to_string()),
            ],
            // An empty context is no context: the division stays pending.
            |text| parse_batch(text, &ids, "divisions", false),
        )
        .await
}

/// String.prototype.slice counts UTF-16 code units.
fn utf16_slice(input: &str, max_units: usize) -> String {
    let units: Vec<u16> = input.encode_utf16().take(max_units).collect();
    String::from_utf16_lossy(&units)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::{LocalStore, Store};
    use crate::test_http::{Response, TestServer};
    use std::collections::HashSet;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    fn scratch(name: &str) -> PathBuf {
        let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/summarise-tests")
            .join(name);
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("scratch dir");
        dir
    }

    fn new_store(name: &str) -> Store {
        Store::Local(LocalStore::new(scratch(name)))
    }

    /// Points the flow at a local server and keeps the pacing out of the way;
    /// the per-host spacing is what the real free tier needs, not the test.
    fn gemini(server: &TestServer) -> Gemini {
        Gemini {
            base_url: server.base.clone(),
            api_key: "test-key".to_string(),
            model: "test-model".to_string(),
            min_interval_ms: 1,
            request_cap: 80,
            telemetry: None,
            prompt_versions: HashMap::new(),
        }
    }

    /// The model's text, taken as it is.
    fn text(t: &str) -> Result<Parsed<String>> {
        Ok(Parsed::clean(t.to_string()))
    }

    const FIRST: Prompt = Prompt {
        name: "pollywiki.first",
        version: 1,
        template: "{{text}}",
    };
    const TEST: Prompt = Prompt {
        name: "pollywiki.test",
        version: 1,
        template: "{{text}}",
    };

    #[tokio::test]
    async fn each_call_is_traced_to_langfuse_and_a_failed_export_changes_nothing() {
        let server = TestServer::start(|req| {
            if req.path.contains(":generateContent") {
                return Response::json(
                    serde_json::json!({
                        "candidates": [{ "content": { "parts": [{ "text": "{\"note\":\"n\"}" }] } }],
                        "usageMetadata": { "promptTokenCount": 120, "candidatesTokenCount": 30 }
                    })
                    .to_string(),
                );
            }
            if req.path == "/langfuse/api/public/otel/v1/traces" {
                // The first export is refused, as an outage would be.
                if req.body.contains("pollywiki.first") {
                    return Response::status(400, "rejected");
                }
                return Response::json("{}");
            }
            Response::status(404, "unexpected path")
        });
        let mut traced = gemini(&server);
        traced.telemetry = Some(crate::telemetry::Langfuse::at(&format!(
            "{}/langfuse",
            server.base
        )));
        traced.prompt_versions.insert(MEMBER_NOTE.name, 6);

        let refused = traced
            .generate(&FIRST, "prompt one", &[], text)
            .await
            .expect("an export failure never fails the call");
        assert_eq!(refused, "{\"note\":\"n\"}");
        traced
            .generate(
                &MEMBER_NOTE,
                "prompt two",
                &[("person", "alex".to_string())],
                text,
            )
            .await
            .expect("call");

        let exports: Vec<_> = server
            .requests()
            .into_iter()
            .filter(|r| r.path.contains("/otel/"))
            .collect();
        assert_eq!(exports.len(), 2, "one span per call");
        let export = &exports[1];
        assert_eq!(export.method, "POST");
        assert!(export
            .header("authorization")
            .is_some_and(|a| a.starts_with("Basic ")));
        assert_eq!(export.header("x-langfuse-ingestion-version"), Some("4"));
        let body: Value = serde_json::from_str(&export.body).expect("OTLP JSON");
        let span = &body["resourceSpans"][0]["scopeSpans"][0]["spans"][0];
        assert_eq!(span["name"], "pollywiki.member-note");
        let attrs = span["attributes"].to_string();
        assert!(attrs.contains("prompt two"));
        assert!(
            attrs.contains(r#"{\"input\":120,\"output\":30}"#),
            "usage: {attrs}"
        );
        assert!(attrs.contains("langfuse.observation.metadata.person"));
        assert!(
            attrs.contains(r#""key":"langfuse.version","value":{"stringValue":"v4"}"#),
            "the prompt version is the span's version: {attrs}"
        );
        assert!(
            attrs.contains(
                r#""key":"langfuse.observation.prompt.version","value":{"intValue":"6"}"#
            ),
            "the generation links to the registered prompt: {attrs}"
        );

        // Without keys nothing is sent anywhere.
        let before = server.hits();
        gemini(&server)
            .generate(&MEMBER_NOTE, "prompt three", &[], text)
            .await
            .expect("call");
        assert_eq!(server.hits(), before + 1, "only the model call");
    }

    /// The envelope the real API returns: the model's JSON arrives as text
    /// inside a candidate part.
    fn candidate(text: &str) -> String {
        serde_json::json!({
            "candidates": [{ "content": { "parts": [{ "text": text }] } }]
        })
        .to_string()
    }

    fn division(id: &str, number: i64, name: &str, summary: Option<&str>) -> Division {
        let mut d: Division = serde_json::from_str(&format!(
            r#"{{"id":"{id}","house":"representatives","date":"2026-08-12","number":{number},
                 "name":"{name}","result":"passed","ayes":80,"noes":40}}"#
        ))
        .expect("division fixture");
        d.summary = summary.map(str::to_string);
        d
    }

    fn person(slug: &str, name: &str) -> Person {
        serde_json::from_str(&format!(
            r#"{{"slug":"{slug}","name":"{name}","house":"representatives",
                 "group":"Example","groupSlug":"example","ids":{{}},"links":{{}}}}"#
        ))
        .expect("person fixture")
    }

    fn bill(id: &str, title: &str, summary: Option<&str>) -> Bill {
        let mut b: Bill = serde_json::from_str(&format!(
            r#"{{"id":"{id}","title":"{title}","parliament":48,"chamber":"representatives",
                 "status":"Before the House"}}"#
        ))
        .expect("bill fixture");
        b.summary = summary.map(str::to_string);
        b
    }

    fn vote(slug: &str, crossed: bool) -> pollywiki_schema::VoteCast {
        serde_json::from_str(&format!(
            r#"{{"personSlug":"{slug}","vote":"aye","againstGroupMajority":{crossed}}}"#
        ))
        .expect("vote fixture")
    }

    #[test]
    fn derived_keys_are_stable_and_namespaced() {
        assert_eq!(
            ai_key("representatives/2026-08-12/7"),
            "derived/ai-summaries/representatives-2026-08-12-7.json"
        );
        assert_eq!(
            note_key("alex-paterson"),
            "derived/ai-person-notes/alex-paterson.json"
        );
        assert_eq!(bill_note_key("r7123"), "derived/ai-bill-notes/r7123.json");
    }

    #[test]
    fn utf16_slicing_never_panics_on_a_split_surrogate_pair() {
        assert_eq!(utf16_slice("hello", 4), "hell");
        assert_eq!(utf16_slice("hello", 99), "hello");
        assert_eq!(utf16_slice("", 4), "");
        // An emoji is two utf-16 units. Cutting between them must degrade
        // lossily rather than panic, which is why the cap is counted in units.
        let pair = "a\u{1f600}b";
        assert_eq!(utf16_slice(pair, 1), "a");
        assert_eq!(utf16_slice(pair, 3), "a\u{1f600}");
        assert_eq!(utf16_slice(pair, 2).chars().count(), 2);
    }

    #[test]
    fn the_request_cap_is_always_a_usable_number() {
        assert!(request_cap() > 0);
    }

    #[test]
    fn transcripts_are_marked_by_a_bare_member_name_line() {
        let names: HashSet<String> = ["Sue Lines".to_string()].into();
        assert!(is_transcript(
            "Sue Lines\n\nThe question is that...",
            &names
        ));
        assert!(is_transcript(
            "Context first.\n  Sue Lines  \nMore.",
            &names
        ));
        assert!(!is_transcript(
            "A written summary mentioning Sue Lines inline.",
            &names
        ));
    }
    #[tokio::test]
    async fn a_transcript_division_gets_a_summary_and_a_written_one_does_not() {
        let server = TestServer::start(|req| {
            // The prompt must carry the transcript and the same-day ledger.
            assert!(req.body.contains("Rearrangement"), "prompt lost the motion");
            Response::json(candidate(
                &serde_json::json!([
                    { "id": "representatives/2026-08-12/1", "summary": "Context for the motion." },
                    { "id": "not-in-this-batch", "summary": "ignored" }
                ])
                .to_string(),
            ))
        });
        let store = new_store("transcript");
        let names: HashSet<String> = ["Milton Dick".to_string()].into();
        let transcript = division(
            "representatives/2026-08-12/1",
            1,
            "Rearrangement",
            Some("Milton Dick\n\nThe question is that the motion be agreed to."),
        );
        let written = division(
            "representatives/2026-08-12/2",
            2,
            "Second reading",
            Some("A volunteer-written summary of the bill."),
        );
        let divisions = vec![transcript.clone(), written.clone()];

        division_summaries(
            &store,
            &gemini(&server),
            &divisions,
            &names,
            &IndexMap::new(),
        )
        .await
        .expect("division summaries");

        let stored: Option<AiSummary> = store.get_json(&ai_key(&transcript.id)).await.unwrap();
        let stored = stored.expect("transcript division summarised");
        assert_eq!(stored.text, "Context for the motion.");
        assert_eq!(stored.model, "test-model");
        assert_eq!(stored.prompt_version, Some(SUMMARY_PROMPT_VERSION));
        // A written summary is already context; it is never sent to the model.
        let skipped: Option<AiSummary> = store.get_json(&ai_key(&written.id)).await.unwrap();
        assert!(skipped.is_none(), "written summaries are left alone");
        assert_eq!(server.hits(), 1, "one batch, one call");
    }

    #[tokio::test]
    async fn a_summary_at_the_current_prompt_version_is_not_regenerated() {
        let server = TestServer::start(|_| Response::json(candidate("[]")));
        let store = new_store("uptodate");
        let names: HashSet<String> = ["Milton Dick".to_string()].into();
        let d = division(
            "representatives/2026-08-12/1",
            1,
            "Rearrangement",
            Some("Milton Dick\n\nQ."),
        );
        store
            .put_json(
                &ai_key(&d.id),
                &AiSummary {
                    text: "Already written.".to_string(),
                    model: "old-model".to_string(),
                    generated_at: "2026-08-01T00:00:00.000Z".to_string(),
                    prompt_version: Some(SUMMARY_PROMPT_VERSION),
                    source: None,
                },
            )
            .await
            .unwrap();

        division_summaries(
            &store,
            &gemini(&server),
            std::slice::from_ref(&d),
            &names,
            &IndexMap::new(),
        )
        .await
        .expect("no work");
        assert_eq!(server.hits(), 0, "nothing pending, nothing called");

        // A prompt bump is what forces the rewrite, so an older version does.
        store
            .put_json(
                &ai_key(&d.id),
                &AiSummary {
                    text: "Stale.".to_string(),
                    model: "old-model".to_string(),
                    generated_at: "2026-08-01T00:00:00.000Z".to_string(),
                    prompt_version: Some(SUMMARY_PROMPT_VERSION - 1),
                    source: None,
                },
            )
            .await
            .unwrap();
        division_summaries(&store, &gemini(&server), &[d], &names, &IndexMap::new())
            .await
            .expect("regen");
        assert_eq!(server.hits(), 1, "an older prompt version is regenerated");
    }

    #[tokio::test]
    async fn the_request_cap_stops_the_run_and_leaves_the_rest_pending() {
        let server = TestServer::start(|_| {
            Response::json(candidate(
                &serde_json::json!([{ "id": "x", "summary": "s" }]).to_string(),
            ))
        });
        let store = new_store("cap");
        let names: HashSet<String> = ["Milton Dick".to_string()].into();
        // Two batches' worth of pending transcript divisions, cap of one call.
        let divisions: Vec<Division> = (1..=BATCH_SIZE as i64 + 2)
            .map(|n| {
                division(
                    &format!("representatives/2026-08-12/{n}"),
                    n,
                    "Rearrangement",
                    Some("Milton Dick\n\nQ."),
                )
            })
            .collect();
        let mut capped = gemini(&server);
        capped.request_cap = 1;

        division_summaries(&store, &capped, &divisions, &names, &IndexMap::new())
            .await
            .expect("capped run");
        assert_eq!(server.hits(), 1, "the cap is a hard stop, not a target");
    }

    #[tokio::test]
    async fn a_failing_batch_is_skipped_until_five_of_them_abort_the_run() {
        let store = new_store("failures");
        let names: HashSet<String> = ["Milton Dick".to_string()].into();
        let divisions: Vec<Division> = (1..=BATCH_SIZE as i64 * 6)
            .map(|n| {
                division(
                    &format!("representatives/2026-08-12/{n}"),
                    n,
                    "Rearrangement",
                    Some("Milton Dick\n\nQ."),
                )
            })
            .collect();

        // Every call fails, so the fifth failure aborts rather than grinding on.
        // A 400 is what a rejected request actually returns, and unlike a 5xx it
        // is not retried, so the test does not sit through the backoffs.
        let server = TestServer::start(|_| Response::status(400, "bad request"));
        let err = division_summaries(
            &store,
            &gemini(&server),
            &divisions,
            &names,
            &IndexMap::new(),
        )
        .await
        .expect_err("five failures abort");
        assert!(err.to_string().contains("too many failed batches"));

        // A single bad batch among good ones is survivable: the division simply
        // stays pending for the next run.
        let calls = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&calls);
        let flaky = TestServer::start(move |_| match counter.fetch_add(1, Ordering::SeqCst) {
            0 => Response::status(400, "one bad batch"),
            _ => Response::json(candidate(
                &serde_json::json!([{ "id": "representatives/2026-08-12/9", "summary": "ok" }])
                    .to_string(),
            )),
        });
        let store = new_store("flaky");
        division_summaries(
            &store,
            &gemini(&flaky),
            &divisions,
            &names,
            &IndexMap::new(),
        )
        .await
        .expect("one bad batch is not fatal");
        let saved: Option<AiSummary> = store
            .get_json(&ai_key("representatives/2026-08-12/9"))
            .await
            .unwrap();
        assert!(saved.is_some(), "later batches still land");
    }

    #[tokio::test]
    async fn an_empty_bill_note_is_stored_so_the_bill_is_never_retried() {
        let server = TestServer::start(|_| {
            Response::json(candidate(
                &serde_json::json!([
                    { "id": "r1", "summary": "" },
                    { "id": "r2", "summary": "  Plain-English note.  " }
                ])
                .to_string(),
            ))
        });
        let store = new_store("billnotes");
        let plain = bill(
            "r1",
            "Short Plain Bill 2026",
            Some("Amends the start date."),
        );
        let dense = bill("r2", "Dense Bill 2026", Some("Standing appropriations."));

        bill_notes(
            &store,
            &gemini(&server),
            &[&plain, &dense],
            &IndexMap::new(),
        )
        .await
        .expect("bill notes");

        // The empty text is the model's judgement that no note is needed. It is
        // recorded, not discarded, or every run would ask again.
        let skipped: AiSummary = store
            .get_json(&bill_note_key("r1"))
            .await
            .unwrap()
            .expect("empty note recorded");
        assert_eq!(skipped.text, "");
        assert_eq!(skipped.prompt_version, Some(BILL_NOTE_PROMPT_VERSION));
        let written: AiSummary = store
            .get_json(&bill_note_key("r2"))
            .await
            .unwrap()
            .expect("note written");
        assert_eq!(written.text, "Plain-English note.", "text is trimmed");

        // Second pass: both are at the current version, so nothing is sent.
        bill_notes(
            &store,
            &gemini(&server),
            &[&plain, &dense],
            &IndexMap::new(),
        )
        .await
        .expect("second pass");
        assert_eq!(server.hits(), 1, "recorded notes are not regenerated");
    }

    #[tokio::test]
    async fn person_notes_need_ten_votes_and_regenerate_only_when_the_record_moves() {
        let server = TestServer::start(|req| {
            assert!(req.body.contains("Alex Paterson"), "prompt lost the member");
            Response::json(candidate(
                &serde_json::json!({ "note": "Voted aye on the appropriation bills." }).to_string(),
            ))
        });
        let store = new_store("notes");
        let member = person("alex-paterson", "Alex Paterson");
        let quiet = person("quiet-member", "Quiet Member");

        // Nine divisions is under the floor; the tenth crosses it.
        let mut divisions: Vec<Division> = (1..=9)
            .map(|n| {
                let mut d = division(
                    &format!("representatives/2026-08-12/{n}"),
                    n,
                    "Second reading",
                    None,
                );
                d.votes = vec![vote("alex-paterson", false), vote("quiet-member", false)];
                d
            })
            .collect();
        person_notes(
            &store,
            &gemini(&server),
            std::slice::from_ref(&member),
            &divisions,
        )
        .await
        .expect("under the floor");
        assert_eq!(server.hits(), 0, "nine votes is not enough to describe");

        let mut tenth = division("representatives/2026-08-12/10", 10, "Censure motion", None);
        tenth.votes = vec![vote("alex-paterson", true)];
        divisions.push(tenth);
        person_notes(
            &store,
            &gemini(&server),
            &[member.clone(), quiet.clone()],
            &divisions,
        )
        .await
        .expect("note written");
        let note: AiPersonNote = store
            .get_json(&note_key("alex-paterson"))
            .await
            .unwrap()
            .expect("note stored");
        assert_eq!(note.text, "Voted aye on the appropriation bills.");
        assert_eq!(note.votes_considered, 10);
        assert_eq!(note.prompt_version, Some(NOTE_PROMPT_VERSION));
        assert!(
            store
                .get_json::<AiPersonNote>(&note_key("quiet-member"))
                .await
                .unwrap()
                .is_none(),
            "nine votes still earns no note"
        );
        let after_first = server.hits();

        // Same vote count and prompt version: nothing to say that is new.
        person_notes(
            &store,
            &gemini(&server),
            std::slice::from_ref(&member),
            &divisions,
        )
        .await
        .expect("no churn");
        assert_eq!(
            server.hits(),
            after_first,
            "an unchanged record is left alone"
        );

        // One more vote is not yet worth rewriting the note for: rewriting
        // after every sitting day churned every note's text.
        let mut eleventh = division("representatives/2026-08-12/11", 11, "Third reading", None);
        eleventh.votes = vec![vote("alex-paterson", false)];
        divisions.push(eleventh);
        person_notes(
            &store,
            &gemini(&server),
            std::slice::from_ref(&member),
            &divisions,
        )
        .await
        .expect("one more vote");
        assert_eq!(server.hits(), after_first, "a note is kept for small moves");

        // Ten more since the note was written, and it is rewritten.
        for n in 12..=20 {
            let mut d = division(
                &format!("representatives/2026-08-12/{n}"),
                n,
                "Second reading",
                None,
            );
            d.votes = vec![vote("alex-paterson", false)];
            divisions.push(d);
        }
        person_notes(
            &store,
            &gemini(&server),
            std::slice::from_ref(&member),
            &divisions,
        )
        .await
        .expect("regen");
        assert_eq!(
            server.hits(),
            after_first + 1,
            "a record that grew by ten divisions is rewritten"
        );
        let note: AiPersonNote = store
            .get_json(&note_key("alex-paterson"))
            .await
            .unwrap()
            .expect("note stored");
        assert_eq!((note.votes_considered, note.crossed_considered), (20, 1));

        // A vote against the grouping is news: rewritten at once.
        let mut crossed = division("representatives/2026-08-12/21", 21, "Censure motion", None);
        crossed.votes = vec![vote("alex-paterson", true)];
        divisions.push(crossed);
        person_notes(&store, &gemini(&server), &[member], &divisions)
            .await
            .expect("regen on crossing");
        assert_eq!(
            server.hits(),
            after_first + 2,
            "one more crossing rewrites the note"
        );
    }

    #[tokio::test]
    async fn a_bill_with_neither_a_summary_nor_a_memorandum_gets_no_note_and_loses_an_old_one() {
        let server = TestServer::start(|req| {
            assert!(
                !req.body.contains("r3") && !req.body.contains("Untitled"),
                "a bill without a summary is never sent: {}",
                req.body
            );
            Response::json(candidate(
                &serde_json::json!([{ "id": "r2", "summary": "Note." }]).to_string(),
            ))
        });
        let store = new_store("nosummary");
        let dense = bill("r2", "Dense Bill 2026", Some("Standing appropriations."));
        let bare = bill("r3", "Untitled Summary Bill 2026", None);
        let blank = bill("r4", "Blank Summary Bill 2026", Some("   "));
        // A note written from the title alone, before the rule.
        store
            .put_json(
                &bill_note_key("r3"),
                &AiSummary {
                    text: "This bill proposes changes to untitled summaries.".to_string(),
                    model: "old-model".to_string(),
                    generated_at: "2026-10-01T00:00:00.000Z".to_string(),
                    prompt_version: Some(BILL_NOTE_PROMPT_VERSION),
                    source: None,
                },
            )
            .await
            .unwrap();

        bill_notes(
            &store,
            &gemini(&server),
            &[&dense, &bare, &blank],
            &IndexMap::new(),
        )
        .await
        .expect("bill notes");
        assert_eq!(server.hits(), 1);
        assert!(
            store
                .get_json::<AiSummary>(&bill_note_key("r3"))
                .await
                .unwrap()
                .is_none(),
            "the title-only note is removed"
        );
        assert!(store
            .get_json::<AiSummary>(&bill_note_key("r4"))
            .await
            .unwrap()
            .is_none());
        assert!(store
            .get_json::<AiSummary>(&bill_note_key("r2"))
            .await
            .unwrap()
            .is_some());
    }

    #[tokio::test]
    async fn a_bill_yet_to_be_summarised_is_explained_from_its_memorandum_until_it_is() {
        let server = TestServer::start(|req| {
            let answer = if req.body.contains("Explanatory memorandum (opening):") {
                assert!(
                    // The body is JSON, so its line breaks arrive escaped.
                    req.body.contains(
                        r"Type: Private senator's bill\nExplanatory memorandum (opening):\nThe Bill amends the Example Act."
                    ),
                    "the memorandum prompt carries the opening: {}",
                    req.body
                );
                serde_json::json!([
                    { "id": "r5", "summary": "The bill would change the Example Act." },
                    { "id": "r6", "summary": "" }
                ])
            } else {
                serde_json::json!([{ "id": "r5", "summary": "From the summary." }])
            };
            Response::json(candidate(&answer.to_string()))
        });
        let store = new_store("memoranda");
        let mut unsummarised = bill("r5", "Example Amendment Bill 2026", None);
        unsummarised.bill_type = Some("Private senator's bill".to_string());
        let unanswered = bill("r6", "Other Bill 2026", None);
        let memoranda = IndexMap::from([
            (
                "r5".to_string(),
                "The Bill amends the Example Act.".to_string(),
            ),
            ("r6".to_string(), "The Bill does a thing.".to_string()),
        ]);

        bill_notes(
            &store,
            &gemini(&server),
            &[&unsummarised, &unanswered],
            &memoranda,
        )
        .await
        .expect("bill notes");
        assert_eq!(server.hits(), 1);
        let note: AiSummary = store.get_json(&bill_note_key("r5")).await.unwrap().unwrap();
        assert_eq!(note.text, "The bill would change the Example Act.");
        assert_eq!(note.source, Some(NoteSource::Memorandum));
        assert_eq!(note.prompt_version, Some(MEMORANDUM_NOTE_PROMPT_VERSION));
        assert!(
            store
                .get_json::<AiSummary>(&bill_note_key("r6"))
                .await
                .unwrap()
                .is_none(),
            "a memorandum always has something to say, so an empty reply is asked again"
        );

        // A current note is left be.
        bill_notes(&store, &gemini(&server), &[&unsummarised], &memoranda)
            .await
            .expect("bill notes");
        assert_eq!(server.hits(), 1);

        // Once APH publishes its summary, the note is written from that.
        let summarised = bill(
            "r5",
            "Example Amendment Bill 2026",
            Some("Amends the Example Act."),
        );
        bill_notes(&store, &gemini(&server), &[&summarised], &memoranda)
            .await
            .expect("bill notes");
        assert_eq!(server.hits(), 2);
        let note: AiSummary = store.get_json(&bill_note_key("r5")).await.unwrap().unwrap();
        assert_eq!(note.text, "From the summary.");
        assert_eq!(note.source, None);
        assert_eq!(note.prompt_version, Some(BILL_NOTE_PROMPT_VERSION));
    }

    #[tokio::test]
    async fn prompts_are_mirrored_into_langfuse_and_generations_link_to_their_version() {
        let server = TestServer::start(|req| {
            if req.method == "POST" && req.path == "/api/public/v2/prompts" {
                let body: Value = serde_json::from_str(&req.body).expect("json");
                return Response::json(
                    serde_json::json!({ "name": body["name"], "version": 9 }).to_string(),
                );
            }
            if req.path.starts_with("/api/public/v2/prompts/") {
                // Checked first: the bill-notes name is a prefix of this one.
                return if req.path.contains(MEMORANDUM_NOTES.name) {
                    Response::status(404, "{}")
                } else if req.path.contains(BILL_NOTES.name) {
                    // Already mirrored, text unchanged.
                    Response::json(
                        serde_json::json!({ "version": 3, "prompt": BILL_NOTES.template })
                            .to_string(),
                    )
                } else if req.path.contains(DIVISION_CONTEXT.name) {
                    // Mirrored once, but the template has changed since.
                    Response::json(
                        serde_json::json!({ "version": 1, "prompt": "an older template" })
                            .to_string(),
                    )
                } else {
                    Response::status(404, "{}")
                };
            }
            if req.path.contains(":generateContent") {
                return Response::json(candidate("[]"));
            }
            Response::json("{}")
        });
        let mut traced = gemini(&server);
        traced.telemetry = Some(crate::telemetry::Langfuse::at(&server.base));

        let registered = traced.with_prompts_registered().await;
        assert_eq!(
            registered.prompt_versions,
            HashMap::from([
                (BILL_NOTES.name, 3),
                (DIVISION_CONTEXT.name, 9),
                (MEMORANDUM_NOTES.name, 9),
                (MEMBER_NOTE.name, 9),
            ])
        );
        let posted: Vec<_> = server
            .requests()
            .into_iter()
            .filter(|r| r.method == "POST" && r.path == "/api/public/v2/prompts")
            .collect();
        assert_eq!(posted.len(), 3, "only the changed and the new are written");
        assert!(posted[0].body.contains(DIVISION_CONTEXT.name));
        assert!(posted[1].body.contains(MEMORANDUM_NOTES.name));
        assert!(posted[2].body.contains(MEMBER_NOTE.name));

        // Without tracing nothing is registered, and the flow runs unlinked.
        assert!(gemini(&server)
            .with_prompts_registered()
            .await
            .prompt_versions
            .is_empty());

        let first = bill("r1", "First Bill 2026", Some("Dense."));
        generate_bill_batch(&registered, &FROM_SUMMARY, &[(&first, bill_block(&first))])
            .await
            .expect("call");
        let export = server
            .requests()
            .into_iter()
            .rev()
            .find(|r| r.path.contains("/otel/"))
            .expect("the call was traced");
        assert!(
            export.body.contains(
                r#""key":"langfuse.observation.prompt.version","value":{"intValue":"3"}"#
            ),
            "{}",
            export.body
        );
        assert!(export.body.contains(r#""key":"langfuse.observation.prompt.name","value":{"stringValue":"pollywiki.bill-notes"}"#));
    }

    #[tokio::test]
    async fn a_model_that_answers_with_nothing_usable_is_an_error() {
        let store = new_store("garbage");
        let member = person("alex-paterson", "Alex Paterson");
        let divisions: Vec<Division> = (1..=10)
            .map(|n| {
                let mut d = division(
                    &format!("representatives/2026-08-12/{n}"),
                    n,
                    "Second reading",
                    None,
                );
                d.votes = vec![vote("alex-paterson", false)];
                d
            })
            .collect();

        // An envelope with no candidate text at all.
        let empty = TestServer::start(|_| Response::json("{\"candidates\":[]}"));
        let g = gemini(&empty);
        assert!(
            g.generate(&TEST, "prompt", &[], text).await.is_err(),
            "no candidate is an error"
        );

        // A candidate with no text says why, which is the part worth having.
        let cut_off = TestServer::start(|_| {
            Response::json(
                serde_json::json!({
                    "candidates": [{ "finishReason": "MAX_TOKENS", "content": { "parts": [] } }]
                })
                .to_string(),
            )
        });
        let err = gemini(&cut_off)
            .generate(&TEST, "prompt", &[], text)
            .await
            .expect_err("no text is an error");
        assert_eq!(err.to_string(), "gemini: empty response (MAX_TOKENS)");

        // A candidate whose text is not the JSON the prompt asked for: the note
        // is skipped, and the person stays pending.
        let prose = TestServer::start(|_| Response::json(candidate("Sorry, I cannot help.")));
        person_notes(
            &store,
            &gemini(&prose),
            std::slice::from_ref(&member),
            &divisions,
        )
        .await
        .expect("unparseable answers are skipped, not fatal");
        assert!(
            store
                .get_json::<AiPersonNote>(&note_key("alex-paterson"))
                .await
                .unwrap()
                .is_none(),
            "nothing is stored from an unusable answer"
        );

        // JSON, but the note field is blank.
        let blank = TestServer::start(|_| {
            Response::json(candidate(&serde_json::json!({ "note": "   " }).to_string()))
        });
        person_notes(&store, &gemini(&blank), &[member], &divisions)
            .await
            .expect("blank note skipped");
        assert!(store
            .get_json::<AiPersonNote>(&note_key("alex-paterson"))
            .await
            .unwrap()
            .is_none());
    }

    #[tokio::test]
    async fn the_request_carries_the_key_the_model_and_the_prompt() {
        let server = TestServer::start(|_| Response::json(candidate("[]")));
        let g = gemini(&server);
        g.generate(&TEST, "the prompt text", &[], text)
            .await
            .expect("generate");

        let sent = server.requests();
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0].method, "POST");
        assert!(
            sent[0].path.contains("/models/test-model:generateContent"),
            "model belongs in the path: {}",
            sent[0].path
        );
        assert_eq!(sent[0].header("x-goog-api-key"), Some("test-key"));
        let body: Value = serde_json::from_str(&sent[0].body).expect("json body");
        assert_eq!(
            body.pointer("/contents/0/parts/0/text")
                .and_then(Value::as_str),
            Some("the prompt text")
        );
        assert_eq!(
            body.pointer("/generationConfig/responseMimeType")
                .and_then(Value::as_str),
            Some("application/json"),
            "the prompts all ask for JSON back"
        );
    }

    #[tokio::test]
    async fn the_whole_flow_reads_canonical_records_and_writes_all_three_layers() {
        let server = TestServer::start(|req| {
            let answer = if req.body.contains("voting records") {
                serde_json::json!({ "note": "Voted aye on the appropriation bills." }).to_string()
            } else if req.body.contains("explain bills") {
                serde_json::json!([{ "id": "r1", "summary": "What the bill does." }]).to_string()
            } else {
                serde_json::json!([{
                    "id": "representatives/2026-08-12/1",
                    "summary": "Context for the motion."
                }])
                .to_string()
            };
            Response::json(candidate(&answer))
        });
        let store = new_store("wholeflow");
        let member = person("alex-paterson", "Alex Paterson");

        let mut transcript = division(
            "representatives/2026-08-12/1",
            1,
            "Rearrangement",
            Some("Alex Paterson\n\nThe question is that the motion be agreed to."),
        );
        transcript.votes = vec![vote("alex-paterson", false)];
        store
            .put_json(
                "canonical/divisions/representatives-2026-08-12-1.json",
                &transcript,
            )
            .await
            .unwrap();
        for n in 2..=10 {
            let mut d = division(
                &format!("representatives/2026-08-12/{n}"),
                n,
                "Second reading",
                None,
            );
            d.votes = vec![vote("alex-paterson", false)];
            store
                .put_json(
                    &format!("canonical/divisions/representatives-2026-08-12-{n}.json"),
                    &d,
                )
                .await
                .unwrap();
        }
        store
            .put_json(
                "canonical/bills/r1.json",
                &bill(
                    "r1",
                    "Appropriation Bill 2026",
                    Some("Standing appropriations."),
                ),
            )
            .await
            .unwrap();

        summarise_with(&store, &[member], &gemini(&server))
            .await
            .expect("whole flow");

        assert!(
            store
                .get_json::<AiSummary>(&ai_key("representatives/2026-08-12/1"))
                .await
                .unwrap()
                .is_some(),
            "division summary written"
        );
        assert!(
            store
                .get_json::<AiSummary>(&bill_note_key("r1"))
                .await
                .unwrap()
                .is_some(),
            "bill note written"
        );
        assert!(
            store
                .get_json::<AiPersonNote>(&note_key("alex-paterson"))
                .await
                .unwrap()
                .is_some(),
            "person note written"
        );
    }

    /// Ten members with ten votes each, so every one of them needs a note.
    fn ten_members_with_votes() -> (Vec<Person>, Vec<Division>) {
        let members: Vec<Person> = (1..=10)
            .map(|n| person(&format!("member-{n}"), &format!("Member {n}")))
            .collect();
        let divisions: Vec<Division> = (1..=10)
            .map(|n| {
                let mut d = division(
                    &format!("representatives/2026-08-12/{n}"),
                    n,
                    "Bills — Example Bill 2026; Second Reading",
                    None,
                );
                d.votes = members.iter().map(|m| vote(&m.slug, false)).collect();
                d
            })
            .collect();
        (members, divisions)
    }

    #[tokio::test]
    async fn scattered_failures_are_survived_but_five_in_a_row_abort() {
        let (members, divisions) = ten_members_with_votes();

        // Every second call fails, as an overloaded model does: five failures
        // in all, never two in a row, and every other member still gets a note.
        let calls = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&calls);
        let flaky = TestServer::start(move |_| match counter.fetch_add(1, Ordering::SeqCst) % 2 {
            0 => Response::status(400, "overloaded"),
            _ => Response::json(candidate(
                &serde_json::json!({ "note": "Voted aye on the bill." }).to_string(),
            )),
        });
        let store = new_store("scattered");
        person_notes(&store, &gemini(&flaky), &members, &divisions)
            .await
            .expect("scattered failures are not fatal");
        assert_eq!(flaky.hits(), 10, "every member was tried");
        let mut written = 0;
        for member in &members {
            if store
                .get_json::<AiPersonNote>(&note_key(&member.slug))
                .await
                .unwrap()
                .is_some()
            {
                written += 1;
            }
        }
        assert_eq!(written, 5);

        let down = TestServer::start(|_| Response::status(400, "down"));
        let store = new_store("down");
        let err = person_notes(&store, &gemini(&down), &members, &divisions)
            .await
            .expect_err("five in a row abort");
        assert!(err.to_string().contains("in a row"), "{err}");
        assert_eq!(down.hits(), 5, "the sixth member is not tried");
    }

    #[tokio::test]
    async fn a_note_is_written_from_counts_and_kept_only_if_its_numbers_are_in_them() {
        let (members, divisions) = ten_members_with_votes();
        let member = members[0].clone();

        let server = TestServer::start(|req| {
            // The model sees the sums, never the vote list.
            assert!(
                req.body
                    .contains("- Example Bill 2026: Second Reading: 10 divisions: aye 10, no 0"),
                "prompt lost the counts: {}",
                req.body
            );
            assert!(
                !req.body.contains("| voted aye"),
                "the vote list is not the model's to add up: {}",
                req.body
            );
            Response::json(candidate(
                &serde_json::json!({
                    "note": "Voted aye in all 10 second reading divisions on Example Bill 2026."
                })
                .to_string(),
            ))
        });
        let store = new_store("counted");
        person_notes(
            &store,
            &gemini(&server),
            std::slice::from_ref(&member),
            &divisions,
        )
        .await
        .expect("note");
        let note: AiPersonNote = store
            .get_json(&note_key(&member.slug))
            .await
            .unwrap()
            .expect("every number in the note is in the record");
        assert!(note.text.starts_with("Voted aye in all 10"));

        // A number the record does not contain is a number the model made up.
        let invented = TestServer::start(|_| {
            Response::json(candidate(
                &serde_json::json!({ "note": "Voted aye in 12 divisions on the bill." })
                    .to_string(),
            ))
        });
        let store = new_store("invented");
        person_notes(
            &store,
            &gemini(&invented),
            std::slice::from_ref(&member),
            &divisions,
        )
        .await
        .expect("a rejected note is skipped, not fatal");
        assert!(
            store
                .get_json::<AiPersonNote>(&note_key(&member.slug))
                .await
                .unwrap()
                .is_none(),
            "a note citing 12 of 10 divisions is not kept"
        );
    }

    /// A model's reply holding this note.
    fn note_reply(note: &str) -> Response {
        Response::json(candidate(&serde_json::json!({ "note": note }).to_string()))
    }

    #[tokio::test]
    async fn a_note_refused_for_a_number_is_asked_for_again_with_what_was_wrong() {
        let (members, divisions) = ten_members_with_votes();
        let member = members[0].clone();

        // The first answer adds counts up; told so, the second copies them.
        let server = TestServer::start(|req| {
            match req.body.contains("Your last answer could not be used") {
                false => note_reply("Voted aye in 12 of 15 divisions on the bill."),
                true => {
                    note_reply("Voted aye in all 10 second reading divisions on Example Bill 2026.")
                }
            }
        });
        let store = new_store("corrected");
        person_notes(
            &store,
            &gemini(&server),
            std::slice::from_ref(&member),
            &divisions,
        )
        .await
        .expect("note");

        let note: AiPersonNote = store
            .get_json(&note_key(&member.slug))
            .await
            .unwrap()
            .expect("the corrected note is kept");
        assert!(note.text.starts_with("Voted aye in all 10"));

        let sent = server.requests();
        assert_eq!(sent.len(), 2, "one correction was enough");
        assert!(!sent[0].body.contains("could not be used"));
        // The second asking has the same data, the refused text and its figures.
        assert!(
            sent[1]
                .body
                .contains("- Example Bill 2026: Second Reading: 10 divisions: aye 10, no 0"),
            "{}",
            sent[1].body
        );
        assert!(
            sent[1]
                .body
                .contains("Voted aye in 12 of 15 divisions on the bill."),
            "{}",
            sent[1].body
        );
        assert!(sent[1].body.contains("(12, 15)"), "{}", sent[1].body);
    }

    #[tokio::test]
    async fn a_note_still_refused_after_its_corrections_is_left_for_another_night() {
        let (members, divisions) = ten_members_with_votes();
        let member = members[0].clone();

        // Each answer cites a different number the record does not hold.
        let calls = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&calls);
        let server = TestServer::start(move |_| {
            let n = 12 + counter.fetch_add(1, Ordering::SeqCst);
            note_reply(&format!("Voted aye in {n} divisions on the bill."))
        });
        let store = new_store("uncorrected");
        person_notes(
            &store,
            &gemini(&server),
            std::slice::from_ref(&member),
            &divisions,
        )
        .await
        .expect("a refused note is skipped, not fatal");
        assert!(
            store
                .get_json::<AiPersonNote>(&note_key(&member.slug))
                .await
                .unwrap()
                .is_none(),
            "no answer passed the check"
        );

        let sent = server.requests();
        assert_eq!(sent.len(), 1 + NOTE_CORRECTIONS);
        // Each correction answers the text just refused, not the first one.
        assert!(sent[1].body.contains("Voted aye in 12 divisions"));
        assert!(sent[2].body.contains("Voted aye in 13 divisions"));
        assert!(!sent[2].body.contains("Voted aye in 12 divisions"));
    }

    #[tokio::test]
    async fn corrections_are_calls_that_count_towards_the_runs_cap() {
        let (members, divisions) = ten_members_with_votes();
        let server = TestServer::start(|_| note_reply("Voted aye in 12 divisions on the bill."));
        let mut capped = gemini(&server);
        capped.request_cap = 3;
        let store = new_store("capped-corrections");
        person_notes(&store, &capped, &members, &divisions)
            .await
            .expect("capped");
        assert_eq!(
            server.hits(),
            3,
            "the first member's three askings spent the cap"
        );
    }

    /// A store with one item for each job, and one bill no job writes for.
    async fn one_of_each(name: &str) -> (Store, Person) {
        let store = new_store(name);
        let member = person("alex-paterson", "Alex Paterson");
        let mut transcript = division(
            "representatives/2026-08-12/1",
            1,
            "Rearrangement",
            Some("Alex Paterson\n\nThe question is that the motion be agreed to."),
        );
        transcript.votes = vec![vote("alex-paterson", false)];
        store
            .put_json(
                "canonical/divisions/representatives-2026-08-12-1.json",
                &transcript,
            )
            .await
            .unwrap();
        for n in 2..=10 {
            let mut d = division(
                &format!("representatives/2026-08-12/{n}"),
                n,
                "Bills — Example Bill 2026; Second Reading",
                None,
            );
            d.votes = vec![vote("alex-paterson", false)];
            store
                .put_json(
                    &format!("canonical/divisions/representatives-2026-08-12-{n}.json"),
                    &d,
                )
                .await
                .unwrap();
        }
        for (id, summary) in [
            ("r1", Some("Standing appropriations.")),
            ("r2", None),
            ("r3", None),
        ] {
            store
                .put_json(
                    &format!("canonical/bills/{id}.json"),
                    &bill(id, "Example Bill 2026", summary),
                )
                .await
                .unwrap();
        }
        // r3 is yet to be summarised, but its memorandum has been read.
        store
            .put_json(
                &memorandum_key("r3"),
                &Memorandum {
                    source: "https://parlinfo.aph.gov.au/em.docx".to_string(),
                    outline: "The Bill amends the Example Act 2001.".to_string(),
                },
            )
            .await
            .unwrap();
        (store, member)
    }

    #[tokio::test]
    async fn every_prompt_input_is_exported_as_the_model_would_be_given_it() {
        let (store, member) = one_of_each("export").await;
        let dir = scratch("export-out");
        export(&store, std::slice::from_ref(&member), &dir)
            .await
            .expect("export");

        let templates: Value =
            serde_json::from_str(&std::fs::read_to_string(dir.join("templates.json")).unwrap())
                .unwrap();
        assert_eq!(templates["member"]["prompt"], "pollywiki.member-note");
        assert_eq!(templates["bill"]["version"], BILL_NOTE_PROMPT_VERSION);
        assert_eq!(
            templates["bill-memorandum"]["prompt"],
            "pollywiki.bill-notes-memorandum"
        );
        assert!(templates["division"]["template"]
            .as_str()
            .unwrap()
            .contains("{{items}}"));

        let items: Vec<ExportedItem> = std::fs::read_to_string(dir.join("items.jsonl"))
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str(l).expect("item"))
            .collect();
        let keys: Vec<(&str, &str)> = items
            .iter()
            .map(|i| (i.kind.as_str(), i.id.as_str()))
            .collect();
        assert_eq!(
            keys,
            [
                ("bill", "r1"),
                ("bill-memorandum", "r3"),
                ("division", "representatives/2026-08-12/1"),
                ("member", "alex-paterson")
            ],
            "a bill with neither a summary nor a memorandum is nobody's to write for"
        );
        // The inputs are the ones a nightly prompt carries, letter for letter.
        let (_, bills) = load_records(&store).await.unwrap();
        assert_eq!(items[0].input, bill_block(&bills["r1"]));
        assert_eq!(
            items[1].input,
            memorandum_block(&bills["r3"], "The Bill amends the Example Act 2001.")
        );
        assert!(items[2]
            .input
            .contains("Official record excerpt:\nAlex Paterson"));
        assert!(items[2]
            .input
            .contains("Other divisions in this chamber the same day, in order:"));
        assert!(items[3]
            .input
            .starts_with("Data for Alex Paterson (Example), House of Representatives:"));
    }

    #[tokio::test]
    async fn imported_text_is_checked_like_a_reply_and_kept_by_the_nightly_run() {
        let (store, member) = one_of_each("import").await;
        let people = std::slice::from_ref(&member);
        let dir = scratch("import-files");
        let lines = |rows: &[Value]| {
            rows.iter()
                .map(|r| r.to_string())
                .collect::<Vec<_>>()
                .join("\n")
        };
        let good = dir.join("good.jsonl");
        std::fs::write(
            &good,
            lines(&[
                serde_json::json!({"kind": "bill", "id": "r1", "text": " Plain words. "}),
                serde_json::json!({"kind": "bill-memorandum", "id": "r3",
                                   "text": "The bill would amend the Example Act 2001."}),
                serde_json::json!({"kind": "division", "id": "representatives/2026-08-12/1",
                                   "text": "The motion changed the order of business."}),
                serde_json::json!({"kind": "member", "id": "alex-paterson",
                                   "text": "Voted aye in all 10 divisions recorded."}),
            ]),
        )
        .unwrap();
        import(&store, people, &good, "claude-opus-5-5")
            .await
            .expect("every line is usable");

        let bill_note: AiSummary = store.get_json(&bill_note_key("r1")).await.unwrap().unwrap();
        assert_eq!(bill_note.text, "Plain words.", "trimmed as a reply is");
        assert_eq!(bill_note.model, "claude-opus-5-5");
        assert_eq!(bill_note.prompt_version, Some(BILL_NOTE_PROMPT_VERSION));
        assert_eq!(bill_note.source, None);
        let memorandum_note: AiSummary =
            store.get_json(&bill_note_key("r3")).await.unwrap().unwrap();
        assert_eq!(memorandum_note.source, Some(NoteSource::Memorandum));
        assert_eq!(
            memorandum_note.prompt_version,
            Some(MEMORANDUM_NOTE_PROMPT_VERSION)
        );
        let context: AiSummary = store
            .get_json(&ai_key("representatives/2026-08-12/1"))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(context.prompt_version, Some(SUMMARY_PROMPT_VERSION));
        let note: AiPersonNote = store
            .get_json(&note_key("alex-paterson"))
            .await
            .unwrap()
            .unwrap();
        assert_eq!((note.votes_considered, note.crossed_considered), (10, 0));
        assert!(
            note_is_current(&note, 10, 0),
            "the nightly run leaves it until the record moves on"
        );
        assert!(!note_is_current(&note, 20, 0));

        // What a reply could not get away with, an import cannot either; the
        // stored note is left as it was.
        let bad = dir.join("bad.jsonl");
        std::fs::write(
            &bad,
            lines(&[
                serde_json::json!({"kind": "bill", "id": "r2", "text": "From a title alone."}),
                serde_json::json!({"kind": "bill", "id": "r3", "text": "As if summarised."}),
                serde_json::json!({"kind": "bill-memorandum", "id": "r1", "text": "Has a summary."}),
                serde_json::json!({"kind": "bill-memorandum", "id": "r3", "text": " "}),
                serde_json::json!({"kind": "division", "id": "representatives/2026-08-12/2",
                                   "text": "Not a transcript division."}),
                serde_json::json!({"kind": "division", "id": "representatives/2026-08-12/1",
                                   "text": "  "}),
                serde_json::json!({"kind": "member", "id": "alex-paterson",
                                   "text": "Voted aye in 12 divisions."}),
                serde_json::json!({"kind": "member", "id": "nobody", "text": "A note."}),
                serde_json::json!({"kind": "speech", "id": "x", "text": "Anything."}),
            ]),
        )
        .unwrap();
        let err = import(&store, people, &bad, "claude-opus-5-5")
            .await
            .expect_err("rejections fail the command");
        assert_eq!(err.to_string(), "9 imported texts rejected");
        let kept_memorandum: AiSummary =
            store.get_json(&bill_note_key("r3")).await.unwrap().unwrap();
        assert_eq!(kept_memorandum.text, memorandum_note.text);
        let kept: AiPersonNote = store
            .get_json(&note_key("alex-paterson"))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(kept.text, note.text);
        assert!(store
            .get_json::<AiSummary>(&bill_note_key("r2"))
            .await
            .unwrap()
            .is_none());

        let err = import(&store, people, &good, " ")
            .await
            .expect_err("text needs a model to be credited to");
        assert!(err.to_string().contains("model"), "{err}");
    }

    #[tokio::test]
    async fn an_unusable_reply_is_an_error_in_the_trace_and_a_short_one_a_warning() {
        let server = TestServer::start(|req| {
            if req.path.contains(":generateContent") {
                let answer = if req.body.contains("explain bills") {
                    // One of the two bills asked about is missing.
                    serde_json::json!([{ "id": "r1", "summary": "What it does." }]).to_string()
                } else {
                    "Sorry, I cannot help.".to_string()
                };
                return Response::json(candidate(&answer));
            }
            Response::json("{}")
        });
        let mut traced = gemini(&server);
        traced.telemetry = Some(crate::telemetry::Langfuse::at(&server.base));

        let err = traced
            .generate(&MEMBER_NOTE, "prompt", &[], |t| {
                let _: Value = serde_json::from_str(t)?;
                Ok(Parsed::clean(()))
            })
            .await
            .expect_err("prose is not the JSON asked for");
        assert!(err.to_string().contains("expected"), "{err}");

        let first = bill("r1", "First Bill 2026", Some("Dense."));
        let second = bill("r2", "Second Bill 2026", Some("Dense."));
        let notes = generate_bill_batch(
            &traced,
            &FROM_SUMMARY,
            &[(&first, bill_block(&first)), (&second, bill_block(&second))],
        )
        .await
        .expect("a short batch is still used");
        assert_eq!(notes.len(), 1);

        let exports: Vec<_> = server
            .requests()
            .into_iter()
            .filter(|r| r.path.contains("/otel/"))
            .collect();
        assert_eq!(exports.len(), 2);
        let unusable = exports[0].body.as_str();
        assert!(unusable.contains(r#""stringValue":"ERROR""#), "{unusable}");
        assert!(unusable.contains("unusable reply: expected"), "{unusable}");
        assert!(
            unusable.contains("Sorry, I cannot help."),
            "the text that could not be used is recorded: {unusable}"
        );
        let short = exports[1].body.as_str();
        assert!(short.contains(r#""stringValue":"WARNING""#), "{short}");
        assert!(
            short.contains("1 of 2 bills missing from the reply: r2"),
            "{short}"
        );
    }
}

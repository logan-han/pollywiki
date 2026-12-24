mod bills;
mod divisions;
mod gemini;
mod members;
mod prompts;
mod transfer;

pub use self::bills::bill_note_key;
use self::bills::{bill_block, bill_notes, memorandum_block};
pub use self::divisions::{ai_key, is_transcript};
use self::divisions::{division_block, division_summaries, divisions_by_day};
pub use self::gemini::{Gemini, Parsed};
pub use self::members::note_key;
use self::members::{
    chamber_totals, member_record, person_notes, unrecorded_number, votes_by_slug,
    MIN_VOTES_FOR_NOTE,
};
pub use self::prompts::Prompt;
use self::prompts::{
    BILL_NOTES, BILL_NOTE_PROMPT_VERSION, DIVISION_CONTEXT, MEMBER_NOTE, MEMORANDUM_NOTES,
    MEMORANDUM_NOTE_PROMPT_VERSION, NOTE_PROMPT_VERSION, PROMPTS, SUMMARY_PROMPT_VERSION,
};
pub use self::transfer::{export, import};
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

const BATCH_SIZE: usize = 8;

/// Failures in a row before a job gives up for the night. In a row, not in
/// total: an overloaded model answers 503 to every third call for a few
/// minutes and then recovers, and the night that happened five scattered
/// failures among eight successes stopped the person notes at the letter A.
const MAX_FAILURES_IN_A_ROW: usize = 5;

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
    let divisions = store.load_all("canonical/divisions/").await?;
    let bills = store
        .load_all::<Bill>("canonical/bills/")
        .await?
        .into_iter()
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

/// String.prototype.slice counts UTF-16 code units.
fn utf16_slice(input: &str, max_units: usize) -> String {
    let units: Vec<u16> = input.encode_utf16().take(max_units).collect();
    String::from_utf16_lossy(&units)
}

#[cfg(test)]
mod tests;

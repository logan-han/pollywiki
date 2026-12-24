use super::*;

pub fn bill_note_key(id: &str) -> String {
    format!("derived/ai-bill-notes/{id}.json")
}

/// One kind of bill note: the prompt it is written to, and what it is
/// written from where that is not the official summary.
pub(super) struct BillNoteKind {
    prompt: &'static Prompt,
    source: Option<NoteSource>,
    /// Whether an empty reply is the model's judgement that the bill needs
    /// no note, rather than a reply that left it out.
    empty_is_an_answer: bool,
}

pub(super) const FROM_SUMMARY: BillNoteKind = BillNoteKind {
    prompt: &BILL_NOTES,
    source: None,
    empty_is_an_answer: true,
};

const FROM_MEMORANDUM: BillNoteKind = BillNoteKind {
    prompt: &MEMORANDUM_NOTES,
    source: Some(NoteSource::Memorandum),
    empty_is_an_answer: false,
};

pub(super) async fn bill_notes(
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
pub(super) fn bill_block(b: &Bill) -> String {
    format!(
        "<bill id=\"{}\">\nTitle: {}\nOfficial summary: {}\n</bill>",
        b.id,
        b.title,
        b.summary.as_deref().unwrap_or_default()
    )
}

/// One bill APH has yet to summarise, as the memorandum prompt gives it: its
/// title, what kind of bill it is, and the opening of its memorandum.
pub(super) fn memorandum_block(b: &Bill, outline: &str) -> String {
    format!(
        "<bill id=\"{}\">\nTitle: {}\nType: {}\nExplanatory memorandum (opening):\n{}\n</bill>",
        b.id,
        b.title,
        b.bill_type.as_deref().unwrap_or("not recorded"),
        outline
    )
}

pub(super) async fn generate_bill_batch(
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

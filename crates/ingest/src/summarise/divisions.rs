use super::*;

/// TVFY's context field is a written summary for most bill votes but a raw
/// Hansard excerpt for procedural motions. A transcript quotes speakers, so a
/// paragraph consisting solely of a sitting member's name marks it.
pub fn is_transcript(summary: &str, member_names: &HashSet<String>) -> bool {
    summary
        .split('\n')
        .map(str::trim)
        .any(|line| member_names.contains(line))
}

pub(super) async fn division_summaries(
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
pub(super) fn divisions_by_day(divisions: &[Division]) -> IndexMap<String, Vec<&Division>> {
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

/// One division as a prompt gives it: the motion, the bills it concerned
/// with their official summaries, the rest of that day's divisions in the
/// chamber, and the start of the Hansard excerpt.
pub(super) fn division_block(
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

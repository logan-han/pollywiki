use super::*;

pub fn note_key(slug: &str) -> String {
    format!("derived/ai-person-notes/{slug}.json")
}

pub(super) const MIN_VOTES_FOR_NOTE: usize = 10;

/// New divisions a member must have voted in before their note is rewritten.
/// Rewriting after every sitting day churned the text of every note for
/// three nights at a time; ten divisions is about a sitting week.
const REWRITE_AFTER_VOTES: i64 = 10;

/// Whether a stored note still describes the record: written with the
/// current prompt, with the same crossings (one more is news), and before
/// the record grew by `REWRITE_AFTER_VOTES` divisions or shrank at all.
pub(super) fn note_is_current(existing: &AiPersonNote, votes: usize, crossed: usize) -> bool {
    let grown = votes as i64 - existing.votes_considered;
    existing.prompt_version == Some(NOTE_PROMPT_VERSION)
        && existing.crossed_considered == crossed as i64
        && (0..REWRITE_AFTER_VOTES).contains(&grown)
}

pub(super) async fn person_notes(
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
pub(super) fn votes_by_slug(divisions: &[Division]) -> IndexMap<&str, Vec<VoteRow<'_>>> {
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
pub(super) fn chamber_totals(divisions: &[Division]) -> (usize, usize) {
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
pub(super) fn unrecorded_number(note: &str, record: &str) -> Option<u64> {
    unrecorded_numbers(note, record).into_iter().next()
}

/// Times a note the number check refused is asked for again in one run.
pub(super) const NOTE_CORRECTIONS: usize = 2;

/// What a refused note is sent back with, after the prompt it answered: the
/// text, the figures the data does not hold, and the rule they broke.
pub(super) fn correction(note: &str, unrecorded: &[u64]) -> String {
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
pub(super) fn member_record(
    person: &Person,
    votes: &[VoteRow<'_>],
    chamber_divisions: usize,
) -> String {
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

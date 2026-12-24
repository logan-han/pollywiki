use super::*;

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

use super::bills::{generate_bill_batch, FROM_SUMMARY};
use super::gemini::request_cap;
use super::members::{note_is_current, NOTE_CORRECTIONS};
use super::transfer::ExportedItem;
use super::*;
use crate::store::{LocalStore, Store};
use crate::test_http::{Response, TestServer};
use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

fn scratch(name: &str) -> PathBuf {
    crate::store::scratch_dir("summarise-tests", name)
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
        attrs.contains(r#""key":"langfuse.observation.prompt.version","value":{"intValue":"6"}"#),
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
                    serde_json::json!({ "version": 3, "prompt": BILL_NOTES.template }).to_string(),
                )
            } else if req.path.contains(DIVISION_CONTEXT.name) {
                // Mirrored once, but the template has changed since.
                Response::json(
                    serde_json::json!({ "version": 1, "prompt": "an older template" }).to_string(),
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
        export
            .body
            .contains(r#""key":"langfuse.observation.prompt.version","value":{"intValue":"3"}"#),
        "{}",
        export.body
    );
    assert!(export.body.contains(
        r#""key":"langfuse.observation.prompt.name","value":{"stringValue":"pollywiki.bill-notes"}"#
    ));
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
            &serde_json::json!({ "note": "Voted aye in 12 divisions on the bill." }).to_string(),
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
    let server =
        TestServer::start(
            |req| match req.body.contains("Your last answer could not be used") {
                false => note_reply("Voted aye in 12 of 15 divisions on the bill."),
                true => {
                    note_reply("Voted aye in all 10 second reading divisions on Example Bill 2026.")
                }
            },
        );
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
    let memorandum_note: AiSummary = store.get_json(&bill_note_key("r3")).await.unwrap().unwrap();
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
    let kept_memorandum: AiSummary = store.get_json(&bill_note_key("r3")).await.unwrap().unwrap();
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

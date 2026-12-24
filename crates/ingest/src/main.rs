mod derive;
mod docx;
mod endpoints;
mod html;
mod http;
mod js_url;
mod manifest;
mod sources;
mod store;
mod summarise;
mod tally;
mod telemetry;
#[cfg(test)]
mod test_http;

use anyhow::Result;
use endpoints::Endpoints;
use futures::future::{try_join_all, FutureExt, LocalBoxFuture, TryFutureExt};
use manifest::record_sync;
use pollywiki_schema::Person;
use std::future::Future;
use store::{LocalStore, S3Store, Store};

const USAGE: &str = "usage: pollywiki-ingest <sync|summarise|derive|all> [options]
  --store local|s3       default local (.store/); s3 needs POLLYWIKI_DATA_BUCKET
  --sources a,b,c        default wikidata,aec-profiles; also: aph,aph-history,tvfy,handbook,aec,
                         legislation,ipea,aec-disclosures,boundaries, states
                         (every parliament) or one of nsw-parliament ... nt-parliament,
                         state-bills or one of nsw-bills ... nt-bills, and state-photos
  --event <ids>          AEC event id(s), comma-separated, or all (default 31496)
  --rebuild              tvfy only: re-normalise from cached raw, no API calls
  --export <dir>         summarise only: write every prompt input, no model calls
  --import <file>        summarise only: store text written for exported items
  --model <name>         the model that wrote an --import file
summarise needs GEMINI_API_KEY; 'all' runs it between sync and derive when set.
";

/// new Date().toISOString(): UTC with millisecond precision.
pub fn now_iso() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

/// Days since a timestamp as `now_iso` writes them, and forever since one that
/// does not parse, so a record with no readable date is always due.
pub fn age_days(iso: &str) -> f64 {
    let Ok(then) = chrono::DateTime::parse_from_rfc3339(iso) else {
        return f64::INFINITY;
    };
    (chrono::Utc::now().timestamp_millis() - then.timestamp_millis()) as f64 / 86_400_000.0
}

/// Hand-curated reference data checked into the repository.
pub fn reference_path(name: &str) -> std::path::PathBuf {
    let dir =
        std::env::var("POLLYWIKI_REFERENCE_DIR").unwrap_or_else(|_| "data/reference".to_string());
    std::path::Path::new(&dir).join(name)
}

/// Opening date of the newest parliament in the reference data. Division
/// records begin there, so it bounds how far back departed members are kept.
/// Without the file the cutoff sits in the future, which keeps only sitting
/// members rather than pulling in every member since Federation.
pub fn records_begin() -> String {
    records_begin_from(&reference_path("parliaments.json"))
}

/// Split out so the fallback and the happy path are both reachable from a
/// test without moving the process's working directory.
fn records_begin_from(path: &std::path::Path) -> String {
    #[derive(serde::Deserialize)]
    struct Entry {
        opened: String,
    }
    let parsed: Option<indexmap::IndexMap<String, Entry>> = std::fs::read_to_string(path)
        .ok()
        .and_then(|raw| serde_json::from_str(&raw).ok());
    match parsed.and_then(|p| p.into_values().map(|e| e.opened).max()) {
        Some(opened) => opened,
        None => {
            eprintln!(
                "ingest: data/reference/parliaments.json unreadable, keeping sitting members only"
            );
            "9999-01-01".to_string()
        }
    }
}

struct Options {
    store: String,
    sources: Vec<String>,
    event: String,
    rebuild: bool,
    /// summarise: a directory to export every prompt input to.
    export: Option<String>,
    /// summarise: a file of text written for exported items, and the model
    /// that wrote it.
    import: Option<String>,
    model: Option<String>,
}

#[tokio::main]
async fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some(command) = args.first().map(String::as_str) else {
        eprint!("{USAGE}");
        std::process::exit(2);
    };
    if !["sync", "summarise", "derive", "all"].contains(&command) {
        eprint!("{USAGE}");
        std::process::exit(2);
    }
    let options = parse_options(&args[1..]);

    let result = run(command, &options).await;
    match result {
        Ok(()) => {}
        Err(err) => {
            eprintln!("{err}");
            std::process::exit(1);
        }
    }
}

async fn run(command: &str, options: &Options) -> Result<()> {
    let store = make_store(&options.store).await?;
    run_on(command, options, &store, &Endpoints::default()).await
}

/// The command dispatch itself, against a store and endpoints the caller
/// supplies. Tests drive this with a scratch directory and a local server
/// rather than whatever `--store` and the live hosts would resolve to.
async fn run_on(
    command: &str,
    options: &Options,
    store: &Store,
    endpoints: &Endpoints,
) -> Result<()> {
    let mut failures = 0;

    if command == "sync" || command == "all" {
        failures = sync(
            store,
            &options.sources,
            &options.event,
            options.rebuild,
            endpoints,
        )
        .await?;
    }
    // Text written outside the nightly run goes out and comes back through
    // the same inputs and checks; no model is called.
    if command == "summarise" && (options.export.is_some() || options.import.is_some()) {
        let people = load_people(store).await?;
        if let Some(dir) = &options.export {
            summarise::export(store, &people, std::path::Path::new(dir)).await?;
        }
        if let Some(file) = &options.import {
            let model = options.model.as_deref().ok_or_else(|| {
                anyhow::anyhow!("--import needs --model, the model that wrote the text")
            })?;
            summarise::import(store, &people, std::path::Path::new(file), model).await?;
        }
        return Ok(());
    }
    if command == "summarise" || (command == "all" && std::env::var("GEMINI_API_KEY").is_ok()) {
        let people = load_people(store).await?;
        if let Err(err) = summarise::summarise(store, &people).await {
            eprintln!("summarise: FAILED - {err}");
            // Inside `all` the job still goes green (below), so on a runner the
            // failure would be one line in a long log. A workflow command
            // puts it in the run's summary instead.
            github_warning("summarise", &err.to_string());
            // The AI layer is an enhancement: inside `all` its failure must never
            // block record updates from deploying. Pending items resume next run.
            if command == "summarise" {
                failures += 1;
            }
        }
    }
    if command == "derive" || command == "all" {
        derive::derive(store).await?;
    }
    if failures > 0 {
        anyhow::bail!("{failures} source(s) failed");
    }
    Ok(())
}

/// A GitHub Actions warning annotation, printed only on a runner, which
/// reads workflow commands off stdout. The message is escaped the way the
/// command syntax needs.
fn github_warning(title: &str, message: &str) {
    if std::env::var_os("GITHUB_ACTIONS").is_none() {
        return;
    }
    let message = message
        .replace('%', "%25")
        .replace('\r', "%0D")
        .replace('\n', "%0A");
    println!("::warning title={title}::{message}");
}

/// How long a failed source waits before its second try, besides the time
/// the sources after it take.
const RETRY_PAUSE_MS: u64 = 60_000;

/// Runs the named sources, then tries once more each one that failed. Most
/// failures are an upstream blip (a 503, a dropped connection, a download
/// cut short) that is over a few minutes later, and the sources still to
/// run put those minutes between the two tries. A source's sync record is
/// its last try's, so one that reads the second time is recorded ok.
///
/// A source whose host is still not answering on the second try is counted
/// apart from the failures: there is nothing in the run to mend, and failing
/// night after night for another site's outage would hide the failures that
/// are the run's own. What was last read of it stands, its sync record says
/// it could not be read, and the run carries a warning that names it.
async fn sync(
    store: &Store,
    sources: &[String],
    event: &str,
    rebuild: bool,
    endpoints: &Endpoints,
) -> Result<usize> {
    let first = sync_pass(store, sources, event, rebuild, endpoints).await?;
    if first.sources.is_empty() {
        return Ok(first.count());
    }
    let mut again: Vec<String> = Vec::new();
    for name in &first.sources {
        if !again.contains(name) {
            again.push(name.clone());
        }
    }
    println!("sync: trying {} again", again.join(", "));
    let pause = endpoints.backoff_ms.unwrap_or(RETRY_PAUSE_MS);
    tokio::time::sleep(std::time::Duration::from_millis(pause)).await;
    let second = sync_pass(store, &again, &first.events.join(","), rebuild, endpoints).await?;
    for (name, met) in &second.unreachable {
        github_warning(
            name,
            &format!("Its host is not answering, so what was last read stands. {met}"),
        );
    }
    if !second.unreachable.is_empty() {
        let names: Vec<&str> = second
            .unreachable
            .iter()
            .map(|(name, _)| name.as_str())
            .collect();
        println!("sync: {} unreachable, kept as last read", names.join(", "));
    }
    Ok(first.unrecorded + second.count())
}

/// What one pass over the sources could not read.
#[derive(Default)]
struct Failed {
    /// Each source by the name it is recorded under, which also runs it:
    /// the AEC results once for each event.
    sources: Vec<String>,
    /// The AEC events whose results could not be read.
    events: Vec<String>,
    /// Runs that keep no sync record. They are backfills run by hand, too
    /// long to start over, so they are not tried again.
    unrecorded: usize,
    /// Those of `sources` whose host was not answering, each with what the
    /// last request to it met.
    unreachable: Vec<(String, String)>,
}

impl Failed {
    /// The failures a run answers for, which a host's outage is not.
    fn count(&self) -> usize {
        self.sources.len() - self.unreachable.len() + self.unrecorded
    }
}

/// One pass over the sources a run was asked for. Each is recorded as it
/// finishes, under a lock, since the sync manifest is one file.
struct Pass<'a> {
    store: &'a Store,
    sources: &'a [String],
    failed: tokio::sync::Mutex<Failed>,
}

impl Pass<'_> {
    fn asked_for(&self, names: &[&str]) -> bool {
        self.sources.iter().any(|s| names.contains(&s.as_str()))
    }

    /// Runs a source if any of `names` asked for it, and records it under the
    /// first of them, which is the name that runs it alone.
    fn run<'f>(
        &'f self,
        names: &'f [&'f str],
        source: impl Future<Output = Result<()>> + 'f,
    ) -> LocalBoxFuture<'f, Result<()>> {
        self.run_if_read(names, source.map_ok(|()| true))
    }

    /// The same for a source that may have nothing to read, and says whether
    /// it did: one that did not leaves no sync record, so nothing claims it
    /// was read. Each source is boxed as it comes, or a pass over all of them
    /// would be one future too big for a thread's stack.
    fn run_if_read<'f>(
        &'f self,
        names: &'f [&'f str],
        source: impl Future<Output = Result<bool>> + 'f,
    ) -> LocalBoxFuture<'f, Result<()>> {
        let source = source.boxed_local();
        async move {
            if !self.asked_for(names) {
                return Ok(());
            }
            let outcome = source.await;
            let mut failed = self.failed.lock().await;
            record_outcome(self.store, names[0], outcome, &mut failed).await
        }
        .boxed_local()
    }
}

/// Runs the named sources. Those that build on one another run in order and
/// the rest at the same time: nearly all of a source's time is spent waiting
/// on a host of its own, and requests to one host are paced however many
/// sources ask (see `polite_fetch`).
async fn sync_pass(
    store: &Store,
    sources: &[String],
    event: &str,
    rebuild: bool,
    endpoints: &Endpoints,
) -> Result<Failed> {
    use sources::*;
    let pass = Pass {
        store,
        sources,
        failed: Default::default(),
    };
    let state_reference = std::sync::LazyLock::new(states::reference);

    // Each of these adds to the members the one before it filed.
    let members = async {
        let mut people: Vec<Person> = Vec::new();
        pass.run(&["wikidata"], async {
            people = wikidata::sync_wikidata(store, endpoints).await?;
            Ok(())
        })
        .await?;
        pass.run(&["handbook"], async {
            if people.is_empty() {
                people = load_people(store).await?;
            }
            handbook::sync_handbook(store, &mut people, endpoints).await
        })
        .await?;
        if pass.asked_for(&["tvfy"]) && std::env::var("TVFY_API_KEY").is_err() && !rebuild {
            println!("tvfy: skipped (TVFY_API_KEY not set)");
            return Ok(());
        }
        pass.run(&["tvfy"], async {
            if people.is_empty() {
                people = load_people(store).await?;
            }
            tvfy::sync_tvfy(store, &mut people, rebuild, endpoints).await
        })
        .await
    };
    // The profiles are read for the electorates the results name.
    let electorates = async {
        let events = if event == "all" {
            aec::all_event_ids()
        } else {
            event.to_string()
        };
        for id in events.split(',').map(str::trim).filter(|s| !s.is_empty()) {
            pass.run(&["aec"], async {
                let outcome = aec::sync_aec(store, id, endpoints).await;
                if outcome.is_err() {
                    pass.failed.lock().await.events.push(id.to_string());
                }
                outcome
            })
            .await?;
        }
        pass.run(
            &["aec-profiles"],
            aec_profiles::sync_aec_profiles(store, "31496", endpoints),
        )
        .await
    };
    // The Register's Acts are joined to the bills stored.
    let bills = async {
        pass.run(
            &["aph-bills", "aph"],
            aph_bills::sync_aph_bills(store, aph_bills::CURRENT_PARLIAMENT, endpoints),
        )
        .await?;
        // The earlier parliaments' bills, read once by hand: no nightly run
        // renews them, so they keep no sync record that would go stale.
        if pass.asked_for(&["aph-history"]) {
            if let Err(err) = aph_bills::sync_aph_history(store, endpoints).await {
                pass.failed.lock().await.unrecorded += 1;
                eprintln!("aph-history: FAILED - {err}");
            }
        }
        pass.run(
            &["legislation"],
            legislation::sync_legislation(store, endpoints),
        )
        .await
    };
    // "states" runs every parliament; each is recorded, and can be run, alone.
    // The photos come after them, so a run that reads both finds today's
    // members.
    let state_members = async {
        try_join_all(state_codes().map(|state| {
            let reference = &state_reference;
            let pass = &pass;
            async move {
                pass.run_if_read(&[&states::source_name(state), "states"], async {
                    states::sync_state(store, state, reference.get(state.as_str()), endpoints).await
                })
                .await
            }
        }))
        .await?;
        pass.run(&["state-photos"], async {
            states::photos::sync_state_photos(store, &state_reference, endpoints).await
        })
        .await
    };
    // "state-bills" likewise.
    let state_bills = try_join_all(state_codes().map(|state| {
        let reference = &state_reference;
        let pass = &pass;
        async move {
            pass.run_if_read(
                &[&states::bills::source_name(state), "state-bills"],
                async {
                    states::bills::sync_state_bills(
                        store,
                        state,
                        reference.get(state.as_str()),
                        endpoints,
                    )
                    .await
                },
            )
            .await
        }
    }));

    futures::try_join!(
        members,
        electorates,
        bills,
        state_members,
        state_bills,
        pass.run(
            &["aec-disclosures"],
            aec_disclosures::sync_aec_disclosures(store, endpoints)
        ),
        pass.run(
            &["boundaries"],
            boundaries::sync_boundaries(store, endpoints)
        ),
        pass.run(&["ipea"], ipea::sync_ipea(store, endpoints)),
    )?;
    Ok(pass.failed.into_inner())
}

fn state_codes() -> impl Iterator<Item = pollywiki_schema::StateCode> {
    pollywiki_schema::STATES
        .into_iter()
        .filter_map(pollywiki_schema::StateCode::parse)
}

/// What a source's run leaves: an ok record and line when it read, a failed
/// record and line when it could not, and nothing when it had nothing to read.
/// The record is the same whether the source failed or its host was not
/// answering, since either way it was not read; the line and the count differ.
async fn record_outcome(
    store: &Store,
    name: &str,
    outcome: Result<bool>,
    failed: &mut Failed,
) -> Result<()> {
    match outcome {
        Ok(true) => {
            record_sync(store, name, true, None).await?;
            println!("{name}: ok");
        }
        Ok(false) => {}
        Err(err) => {
            failed.sources.push(name.to_string());
            let note = err.to_string();
            record_sync(store, name, false, Some(&note)).await?;
            if http::is_unreachable(&err) {
                eprintln!("{name}: UNREACHABLE - {note}");
                failed.unreachable.push((name.to_string(), note));
            } else {
                eprintln!("{name}: FAILED - {note}");
            }
        }
    }
    Ok(())
}

async fn load_people(store: &Store) -> Result<Vec<Person>> {
    store.load_all("canonical/people/").await
}

async fn make_store(kind: &str) -> Result<Store> {
    if kind == "s3" {
        let bucket = std::env::var("POLLYWIKI_DATA_BUCKET")
            .map_err(|_| anyhow::anyhow!("POLLYWIKI_DATA_BUCKET must be set for --store s3"))?;
        return Ok(Store::S3(S3Store::new(&bucket).await?));
    }
    Ok(Store::Local(LocalStore::new(
        std::env::var("POLLYWIKI_STORE_DIR").unwrap_or_else(|_| ".store".to_string()),
    )))
}

fn parse_options(args: &[String]) -> Options {
    let get = |flag: &str| -> Option<String> {
        args.iter()
            .position(|a| a == &format!("--{flag}"))
            .and_then(|i| args.get(i + 1))
            .cloned()
    };
    Options {
        store: get("store").unwrap_or_else(|| "local".to_string()),
        sources: get("sources")
            .unwrap_or_else(|| "wikidata,aec-profiles".to_string())
            .split(',')
            .map(|s| s.trim().to_string())
            .collect(),
        event: get("event").unwrap_or_else(|| "31496".to_string()),
        rebuild: args.iter().any(|a| a == "--rebuild"),
        export: get("export"),
        import: get("import"),
        model: get("model"),
    }
}

#[cfg(test)]
mod orchestration_tests {
    //! The dispatch layer itself: which sources a run reaches, what it does
    //! with a failure, and which commands each verb sets going. Every source
    //! is pointed at a local server, so a run here touches no network.

    use super::*;
    use crate::manifest::read_manifest;
    use crate::test_http::{Request, Response, TestServer};
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;

    const ALL_SOURCES: [&str; 12] = [
        "wikidata",
        "aec",
        "aph",
        "handbook",
        "legislation",
        "aec-disclosures",
        "boundaries",
        "ipea",
        "aec-profiles",
        "tvfy",
        "states",
        "state-bills",
    ];

    fn new_store(name: &str) -> Store {
        Store::scratch("orchestration-tests", name)
    }

    fn options(sources: &[&str], rebuild: bool) -> Options {
        Options {
            store: "local".to_string(),
            sources: sources.iter().map(|s| s.to_string()).collect(),
            event: "31496".to_string(),
            rebuild,
            export: None,
            import: None,
            model: None,
        }
    }

    /// Answers nothing, so every source fails on its first request.
    fn dead_server() -> TestServer {
        TestServer::start(|_| Response::status(404, "no such source"))
    }

    #[test]
    fn the_cutoff_is_the_newest_parliament_and_the_future_when_unreadable() {
        let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/records-begin");
        std::fs::create_dir_all(&dir).expect("scratch dir");

        let path = dir.join("parliaments.json");
        std::fs::write(
            &path,
            r#"{"47":{"opened":"2022-07-26"},"48":{"opened":"2025-07-22"}}"#,
        )
        .expect("fixture");
        assert_eq!(records_begin_from(&path), "2025-07-22");

        // A file that is missing, or there but not a parliament map, keeps the
        // cutoff in the future so only sitting members survive the filter.
        assert_eq!(records_begin_from(&dir.join("absent.json")), "9999-01-01");
        std::fs::write(&path, "not json").expect("fixture");
        assert_eq!(records_begin_from(&path), "9999-01-01");
    }

    #[tokio::test]
    async fn every_named_source_runs_and_each_failure_is_counted_and_recorded() {
        let server = dead_server();
        let store = new_store("failures");
        // --rebuild reaches tvfy without an API key, so every source runs.
        let failures = sync(
            &store,
            &options(&ALL_SOURCES, true).sources,
            "31496",
            true,
            &Endpoints::at(&server.base),
        )
        .await
        .expect("a source failure is not a run failure");
        // "states" and "state-bills" are eight sources each, one per
        // parliament.
        assert_eq!(
            failures,
            ALL_SOURCES.len() - 2 + 2 * pollywiki_schema::STATES.len(),
            "one per source"
        );

        let manifest = read_manifest(&store).await.expect("manifest");
        let mut names: Vec<&String> = manifest.sources.keys().collect();
        names.sort();
        assert_eq!(
            names,
            vec![
                "act-bills",
                "act-parliament",
                "aec",
                "aec-disclosures",
                "aec-profiles",
                "aph-bills",
                "boundaries",
                "handbook",
                "ipea",
                "legislation",
                "nsw-bills",
                "nsw-parliament",
                "nt-bills",
                "nt-parliament",
                "qld-bills",
                "qld-parliament",
                "sa-bills",
                "sa-parliament",
                "tas-bills",
                "tas-parliament",
                "tvfy",
                "vic-bills",
                "vic-parliament",
                "wa-bills",
                "wa-parliament",
                "wikidata"
            ],
            "every source leaves a record of its attempt"
        );
        for (name, status) in &manifest.sources {
            assert!(!status.ok, "{name} should be marked failed");
            assert!(status.note.is_some(), "{name} should carry the reason");
        }
    }

    #[tokio::test]
    async fn one_aec_run_happens_per_event_id() {
        let server = dead_server();
        let store = new_store("events");
        let failures = sync(
            &store,
            &["aec".to_string()],
            "31496, 31633 ,",
            false,
            &Endpoints::at(&server.base),
        )
        .await
        .expect("sync");
        // Two ids, one empty entry dropped; both are attempted separately.
        assert_eq!(failures, 2);
    }

    #[tokio::test]
    async fn tvfy_is_skipped_rather_than_failed_without_a_key() {
        if std::env::var("TVFY_API_KEY").is_ok() {
            eprintln!("TVFY_API_KEY set; skipping the skip test");
            return;
        }
        let server = dead_server();
        let store = new_store("tvfy-skip");
        let failures = sync(
            &store,
            &["tvfy".to_string()],
            "31496",
            false,
            &Endpoints::at(&server.base),
        )
        .await
        .expect("sync");
        assert_eq!(failures, 0, "a skip is not a failure");
        assert_eq!(server.hits(), 0, "nothing was fetched");
        assert!(
            read_manifest(&store)
                .await
                .expect("manifest")
                .sources
                .is_empty(),
            "a skipped source leaves no sync record"
        );
    }

    /// Answers the members query and the electorate profile scrape, so
    /// wikidata and aec-profiles both succeed; anything else is a miss.
    fn working_server() -> TestServer {
        TestServer::start(working)
    }

    fn working(req: &Request) -> Response {
        if req.path.starts_with("/sparql") {
            if req.path.contains("P571") || req.path.contains("inception") {
                return Response::json(
                    serde_json::json!({ "results": { "bindings": [] } }).to_string(),
                );
            }
            return Response::json(
                serde_json::json!({ "results": { "bindings": [{
                    "person": { "value": "http://www.wikidata.org/entity/Q1" },
                    "personLabel": { "value": "Alex Paterson" },
                    "houseQ": { "value": "http://www.wikidata.org/entity/Q18912794" },
                    "electorateLabel": { "value": "Sampleford" },
                    "partyLabel": { "value": "Example Party" }
                }] } })
                .to_string(),
            );
        }
        if req.path.contains("GeneralEnrolmentByDivisionDownload") {
            return Response::text(
                "Enrolment as at some date\nStateAb,DivisionID,DivisionNm,Enrolment\nVIC,101,Sampleford,118432",
            );
        }
        if req.path.starts_with("/aec/profiles/") {
            return Response::html(
                "<dl><dt>Area:</dt><dd>52 sq km</dd><dt>Demographic rating:</dt>\
                 <dd>Inner Metropolitan</dd></dl>",
            );
        }
        Response::status(404, "unexpected path")
    }

    #[tokio::test]
    async fn a_failed_source_is_tried_once_more_and_its_second_read_stands() {
        // The first members query is refused outright, which no request
        // retry gets past; every later one is answered.
        let refused = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&refused);
        let server = TestServer::start(move |req| {
            if req.path.starts_with("/sparql") && !flag.swap(true, Ordering::SeqCst) {
                return Response::status(404, "not now");
            }
            working(req)
        });
        let store = new_store("second-try");
        let failures = sync(
            &store,
            &["wikidata".to_string()],
            "31496",
            false,
            &Endpoints::at(&server.base),
        )
        .await
        .expect("sync");
        assert_eq!(failures, 0, "the second try read it");

        let manifest = read_manifest(&store).await.expect("manifest");
        assert!(manifest.sources["wikidata"].ok, "the last try is recorded");
        assert!(manifest.sources["wikidata"].note.is_none());
        let people = load_people(&store).await.expect("people");
        assert_eq!(people.len(), 1);
    }

    #[tokio::test]
    async fn a_source_that_keeps_failing_is_tried_twice_and_counted_once() {
        let server = dead_server();
        let store = new_store("second-try-fails");
        let failures = sync(
            &store,
            &["ipea".to_string()],
            "31496",
            false,
            &Endpoints::at(&server.base),
        )
        .await
        .expect("sync");
        assert_eq!(failures, 1);
        // Its one request, refused on each try.
        assert_eq!(server.hits(), 2);
        assert!(!read_manifest(&store).await.expect("manifest").sources["ipea"].ok);
    }

    #[tokio::test]
    async fn a_source_whose_host_is_down_is_recorded_unread_and_is_not_the_runs_failure() {
        // Every request answered as a gateway does for an origin that is down.
        let server = TestServer::start(|_| Response::status(504, "origin timed out"));
        let store = new_store("host-down");
        let endpoints = Endpoints::at(&server.base);
        let failures = sync(&store, &["ipea".to_string()], "31496", false, &endpoints)
            .await
            .expect("sync");
        assert_eq!(failures, 0, "an outage is not the run's failure");
        // Its one request, given every attempt on each of the two tries.
        assert_eq!(server.hits(), 8);

        let manifest = read_manifest(&store).await.expect("manifest");
        assert!(!manifest.sources["ipea"].ok, "nothing claims it was read");
        let note = manifest.sources["ipea"].note.as_deref().unwrap_or_default();
        assert!(note.contains("504"), "the record says what was met: {note}");

        run_on("sync", &options(&["ipea"], false), &store, &endpoints)
            .await
            .expect("a run with only an outage to report has not failed");
    }

    /// The sources whose failure fails the nightly run, but for the state
    /// photos, which ask for nothing until a parliament's members are stored.
    /// Each must tell its host's outage apart from a failure of its own.
    #[tokio::test]
    async fn no_source_of_the_nightly_run_takes_an_outage_for_its_own_failure() {
        let server = TestServer::start(|_| Response::status(503, "down"));
        for name in ["wikidata", "ipea", "aec-disclosures", "boundaries"] {
            let store = new_store(&format!("nightly-outage-{name}"));
            let endpoints = Endpoints::at(&server.base);
            let failures = sync(&store, &[name.to_string()], "31496", false, &endpoints)
                .await
                .expect("sync");
            assert_eq!(failures, 0, "{name} counts its host's outage");
            let manifest = read_manifest(&store).await.expect("manifest");
            assert!(!manifest.sources[name].ok, "{name} was not read");
        }
    }

    #[tokio::test]
    async fn an_outage_beside_a_failure_leaves_the_failure_counted() {
        // The members query is refused; the expenses host is down.
        let server = TestServer::start(|req| match req.path.starts_with("/sparql") {
            true => Response::status(403, "refused"),
            false => Response::status(503, "down"),
        });
        let store = new_store("outage-and-failure");
        let endpoints = Endpoints::at(&server.base);
        let sources = ["wikidata".to_string(), "ipea".to_string()];
        let failures = sync(&store, &sources, "31496", false, &endpoints)
            .await
            .expect("sync");
        assert_eq!(failures, 1, "the refusal is the run's to answer for");

        let manifest = read_manifest(&store).await.expect("manifest");
        assert!(!manifest.sources["wikidata"].ok);
        assert!(!manifest.sources["ipea"].ok);

        let err = run_on(
            "sync",
            &options(&["wikidata", "ipea"], false),
            &store,
            &endpoints,
        )
        .await
        .expect_err("a failed source still fails the run");
        assert_eq!(err.to_string(), "1 source(s) failed");
    }

    #[tokio::test]
    async fn the_name_bills_are_recorded_under_runs_them_too() {
        let server = dead_server();
        let store = new_store("aph-bills-name");
        let failures = sync(
            &store,
            &["aph-bills".to_string()],
            "31496",
            false,
            &Endpoints::at(&server.base),
        )
        .await
        .expect("sync");
        assert_eq!(failures, 1, "it ran, and failed against nothing");
        assert!(read_manifest(&store)
            .await
            .expect("manifest")
            .sources
            .contains_key("aph-bills"));
    }

    #[tokio::test]
    async fn a_source_that_succeeds_is_recorded_ok_and_its_people_are_reused() {
        let server = working_server();
        let store = new_store("success");
        let electorate: pollywiki_schema::Electorate =
            serde_json::from_str(r#"{"slug":"sampleford","name":"Sampleford","state":"VIC"}"#)
                .expect("electorate fixture");
        store
            .put_json("canonical/electorates/sampleford.json", &electorate)
            .await
            .expect("seed");

        // handbook sits between the two so it sees the list wikidata returned.
        let failures = sync(
            &store,
            &[
                "wikidata".to_string(),
                "handbook".to_string(),
                "aec-profiles".to_string(),
            ],
            "31496",
            false,
            &Endpoints::at(&server.base),
        )
        .await
        .expect("sync");
        assert_eq!(failures, 1, "only the handbook had nothing to answer it");

        let manifest = read_manifest(&store).await.expect("manifest");
        assert!(manifest.sources["wikidata"].ok);
        assert!(manifest.sources["aec-profiles"].ok);
        assert!(manifest.sources["wikidata"].note.is_none());
        assert!(!manifest.sources["handbook"].ok);

        let people = load_people(&store).await.expect("people");
        assert_eq!(people.len(), 1);
        assert_eq!(people[0].name, "Alex Paterson");
    }

    #[tokio::test]
    async fn sync_reports_its_failures_as_a_run_failure() {
        let server = dead_server();
        let store = new_store("run-sync");
        let err = run_on(
            "sync",
            &options(&["wikidata"], false),
            &store,
            &Endpoints::at(&server.base),
        )
        .await
        .expect_err("a failed source fails the run");
        assert_eq!(err.to_string(), "1 source(s) failed");
    }

    #[tokio::test]
    async fn derive_runs_on_its_own_and_as_part_of_all() {
        let server = dead_server();
        let store = new_store("run-derive");
        let endpoints = Endpoints::at(&server.base);

        run_on("derive", &options(&[], false), &store, &endpoints)
            .await
            .expect("derive over an empty store");
        assert!(
            store
                .get_raw("bundles/people.jsonl")
                .await
                .expect("read")
                .is_some(),
            "derive writes the bundles"
        );

        // 'all' syncs first: no sources named, so nothing fails and derive runs.
        run_on("all", &options(&[], false), &store, &endpoints)
            .await
            .expect("all over an empty store");
        assert_eq!(server.hits(), 0);
    }

    #[tokio::test]
    async fn summarise_without_a_key_fails_its_own_command_but_not_all() {
        if std::env::var("GEMINI_API_KEY").is_ok() {
            eprintln!("GEMINI_API_KEY set; skipping the no-key test");
            return;
        }
        let server = dead_server();
        let store = new_store("run-summarise");
        let endpoints = Endpoints::at(&server.base);

        let err = run_on("summarise", &options(&[], false), &store, &endpoints)
            .await
            .expect_err("no key is a failure for the summarise command");
        assert_eq!(err.to_string(), "1 source(s) failed");

        // Inside 'all' the AI layer is optional, so the same missing key is
        // not even reached: records still derive and deploy.
        run_on("all", &options(&[], false), &store, &endpoints)
            .await
            .expect("all tolerates a missing key");
    }

    #[tokio::test]
    async fn summarise_exports_and_imports_without_calling_a_model() {
        let server = dead_server();
        let store = new_store("run-export");
        let endpoints = Endpoints::at(&server.base);
        let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/orchestration-tests/run-export-out");

        let mut export = options(&[], false);
        export.export = Some(dir.to_string_lossy().into_owned());
        run_on("summarise", &export, &store, &endpoints)
            .await
            .expect("an export needs no key");
        assert!(dir.join("items.jsonl").is_file());
        assert!(dir.join("templates.json").is_file());

        let mut import = options(&[], false);
        import.import = Some(dir.join("items.jsonl").to_string_lossy().into_owned());
        let err = run_on("summarise", &import, &store, &endpoints)
            .await
            .expect_err("text is credited to the model that wrote it");
        assert!(err.to_string().contains("--model"), "{err}");
        assert_eq!(server.hits(), 0, "no model was called");
    }

    #[tokio::test]
    async fn the_default_store_is_a_local_directory_and_s3_needs_a_bucket() {
        let Store::Local(_) = make_store("local").await.expect("local store") else {
            panic!("--store local must open the development directory");
        };
        // Anything unrecognised is local too, rather than a hard failure.
        let Store::Local(_) = make_store("").await.expect("default store") else {
            panic!("an unknown store must fall back to local");
        };
        if std::env::var("POLLYWIKI_DATA_BUCKET").is_ok() {
            eprintln!("POLLYWIKI_DATA_BUCKET set; skipping the missing-bucket test");
            return;
        }
        let message = match make_store("s3").await {
            Ok(_) => panic!("s3 without a bucket must fail"),
            Err(err) => err.to_string(),
        };
        assert_eq!(message, "POLLYWIKI_DATA_BUCKET must be set for --store s3");
    }
}

#[cfg(test)]
mod tests {
    use crate::parse_options;
    use crate::sources::aec::{to_candidates, AecRow};
    use crate::sources::tvfy::key_for;
    use pollywiki_schema::JsNum;

    fn row(pairs: &[(&str, &str)]) -> AecRow {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }

    #[test]
    fn aec_to_candidates_filters_computes_and_sorts() {
        let rows = vec![
            row(&[
                ("DivisionNm", "Bean"),
                ("GivenNm", "DAVID"),
                ("Surname", "SMITH"),
                ("PartyNm", "Australian Labor Party"),
                ("PartyAb", "ALP"),
                ("TotalVotes", "60000"),
                ("Swing", "1.25"),
                ("Elected", "Y"),
            ]),
            row(&[
                ("DivisionNm", "Bean"),
                ("GivenNm", "Jessie"),
                ("Surname", "PRICE"),
                ("PartyNm", "Independent"),
                ("PartyAb", "IND"),
                ("TotalVotes", "40000"),
                ("Swing", ""),
                ("Elected", "N"),
            ]),
            row(&[
                ("DivisionNm", "Fenner"),
                ("GivenNm", "Andrew"),
                ("Surname", "LEIGH"),
                ("PartyNm", "Australian Labor Party"),
                ("PartyAb", "ALP"),
                ("TotalVotes", "70000"),
                ("Swing", "2.0"),
                ("Elected", "Y"),
            ]),
        ];
        let candidates = to_candidates(&rows, "Bean");
        assert_eq!(candidates.len(), 2);
        assert_eq!(candidates[0].name, "David Smith");
        assert_eq!(candidates[0].party, "Australian Labor Party");
        assert_eq!(candidates[0].votes, 60000);
        assert_eq!(candidates[0].pct, JsNum(60.0));
        assert_eq!(candidates[0].swing, Some(JsNum(1.25)));
        assert!(candidates[0].elected);
        assert_eq!(candidates[1].swing, None);
    }

    #[test]
    fn aec_title_cases_mc_prefixes() {
        let rows = vec![row(&[
            ("DivisionNm", "Bean"),
            ("GivenNm", "MICHAEL"),
            ("Surname", "MCCORMACK"),
            ("PartyNm", "Australian Labor Party"),
            ("PartyAb", "ALP"),
            ("TotalVotes", "60000"),
            ("Swing", "1.25"),
            ("Elected", "Y"),
        ])];
        let candidates = to_candidates(&rows, "Bean");
        assert_eq!(candidates[0].name, "Michael McCormack");
    }

    #[test]
    fn options_default_to_the_documented_values() {
        let options = parse_options(&[]);
        assert_eq!(options.store, "local");
        assert_eq!(options.sources, vec!["wikidata", "aec-profiles"]);
        assert_eq!(options.event, "31496");
        assert!(!options.rebuild);
    }

    #[test]
    fn options_read_flags_and_trim_the_source_list() {
        let args: Vec<String> = [
            "--store",
            "s3",
            "--sources",
            "aph, tvfy ,handbook",
            "--event",
            "31633",
            "--rebuild",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        let options = parse_options(&args);
        assert_eq!(options.store, "s3");
        assert_eq!(options.sources, vec!["aph", "tvfy", "handbook"]);
        assert_eq!(options.event, "31633");
        assert!(options.rebuild);
    }

    #[test]
    fn summarise_reads_where_to_export_and_what_to_import() {
        let args: Vec<String> = [
            "--export",
            "/tmp/prompts",
            "--import",
            "texts.jsonl",
            "--model",
            "claude-opus-5-5",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        let options = parse_options(&args);
        assert_eq!(options.export.as_deref(), Some("/tmp/prompts"));
        assert_eq!(options.import.as_deref(), Some("texts.jsonl"));
        assert_eq!(options.model.as_deref(), Some("claude-opus-5-5"));
        let none = parse_options(&[]);
        assert!(none.export.is_none() && none.import.is_none() && none.model.is_none());
    }

    #[test]
    fn a_flag_with_no_value_falls_back_to_the_default() {
        let options = parse_options(&["--event".to_string()]);
        assert_eq!(options.event, "31496");
    }

    #[test]
    fn tvfy_key_for_flattens_division_ids() {
        assert_eq!(
            key_for("representatives/2025-07-24/3"),
            "representatives-2025-07-24-3"
        );
    }

    #[test]
    fn dot_net_dates_apply_the_event_offset() {
        assert_eq!(
            crate::sources::aph_bills::dot_net_date(Some("/Date(1764075600000+1100)/")),
            Some("2025-11-26".to_string())
        );
        assert_eq!(crate::sources::aph_bills::dot_net_date(Some("nope")), None);
    }
}

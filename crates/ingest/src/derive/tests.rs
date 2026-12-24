use super::money::tidy_event;
use super::states::state_parliaments;
use super::*;
use crate::store::LocalStore;
use std::path::PathBuf;

fn scratch(name: &str) -> PathBuf {
    crate::store::scratch_dir("derive-tests", name)
}

async fn put(store: &Store, key: &str, json: &str) {
    let value: serde_json::Value = serde_json::from_str(json).expect("fixture json");
    store.put_json(key, &value).await.expect("put fixture");
}

fn lines<T: serde::de::DeserializeOwned>(raw: &str) -> Vec<T> {
    raw.lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| serde_json::from_str(l).expect("bundle line"))
        .collect()
}

/// A canonical store with one of everything derive reads.
async fn seeded(name: &str) -> Store {
    let store = Store::Local(LocalStore::new(scratch(name)));

    put(
        &store,
        "canonical/people/alex-paterson.json",
        r#"{
            "slug":"alex-paterson","name":"Alex Paterson","house":"representatives","state":"VIC",
            "electorate":"sampleford","group":"Example Party","groupSlug":"example-party",
            "ids":{"aph":"ALEX1"},"links":{}}"#,
    )
    .await;
    put(
        &store,
        "canonical/people/morgan-rossi.json",
        r#"{
            "slug":"morgan-rossi","name":"Morgan Rossi","house":"senate","state":"TAS",
            "group":"Example Party","groupSlug":"example-party","ids":{},"links":{}}"#,
    )
    .await;

    put(
        &store,
        "canonical/electorates/sampleford.json",
        r#"{
            "slug":"sampleford","name":"Sampleford","state":"VIC","memberSlug":"alex-paterson"}"#,
    )
    .await;
    put(
        &store,
        "canonical/electorates/placeholder-bay.json",
        r#"{
            "slug":"placeholder-bay","name":"Placeholder Bay","state":"NSW"}"#,
    )
    .await;

    // Two divisions: the House one carries a crossed vote and cites a bill.
    put(
        &store,
        "canonical/divisions/a.json",
        r#"{
            "id":"representatives/2026-08-12/2","house":"representatives","date":"2026-08-12",
            "number":2,"name":"Bills - Example Bill 2026; Second Reading","result":"passed",
            "ayes":1,"noes":0,"billIds":["r100"],"links":{},
            "votes":[{"personSlug":"alex-paterson","vote":"aye","againstGroupMajority":true}]}"#,
    )
    .await;
    put(
        &store,
        "canonical/divisions/b.json",
        r#"{
            "id":"senate/2026-07-01/1","house":"senate","date":"2026-07-01","number":1,
            "name":"Motions - Example","result":"rejected","ayes":0,"noes":1,"links":{},
            "votes":[{"personSlug":"morgan-rossi","vote":"no"}]}"#,
    )
    .await;

    // One bill raised by phid, one by a name that resolves to a slug, and a
    // third raised by someone who is not a sitting member.
    put(
        &store,
        "canonical/bills/r100.json",
        r#"{
            "id":"r100","title":"Example Bill 2026","parliament":48,"chamber":"representatives",
            "status":"Before Senate","links":{},
            "movers":[{"name":"Alex Paterson","phid":"alex1"}],
            "timeline":[{"date":"2026-08-01","event":"Introduced (House of Representatives)"}]}"#,
    )
    .await;
    put(
        &store,
        "canonical/bills/r200.json",
        r#"{
            "id":"r200","title":"Another Bill 2026","parliament":48,"chamber":"senate",
            "status":"Act","links":{},
            "sponsors":[{"name":"Morgan Rossi"},{"name":"Someone Retired"}]}"#,
    )
    .await;
    // And one from an earlier parliament, listed after the current ones.
    put(
        &store,
        "canonical/bills/r050.json",
        r#"{
            "id":"r50","title":"An Earlier Bill 2023","parliament":47,"chamber":"representatives",
            "status":"Act","links":{},
            "movers":[{"name":"Alex Paterson","phid":"alex1"}],
            "timeline":[{"date":"2023-03-01","event":"Introduced (House of Representatives)"}]}"#,
    )
    .await;

    // Two contests for the same seat; only the newer event is current.
    put(
        &store,
        "canonical/elections/old.json",
        r#"{
            "eventId":"27966","eventName":"2022 federal election","electorateSlug":"sampleford",
            "electorateName":"Sampleford","state":"VIC",
            "firstPrefs":[{"name":"Casey Doe","party":"Independent","votes":150,"pct":60.0,
                           "elected":true},
                          {"name":"Alex Paterson","party":"Example Party","votes":100,"pct":40.0,
                           "elected":false}],"tcp":[]}"#,
    )
    .await;
    // Stored as the ingest once wrote it: the informal ballots named
    // twice over and counted into every share, so 222 of 500 ballots
    // reads 44.4 where the formal share is 222 of 400.
    put(
        &store,
        "canonical/elections/new.json",
        r#"{
            "eventId":"31496","eventName":"2025 federal election","electorateSlug":"sampleford",
            "electorateName":"Sampleford","state":"VIC",
            "firstPrefs":[{"name":"Alex Paterson","party":"Example Party","votes":222,"pct":44.4,
                           "swing":15.5,"elected":true},
                          {"name":"Casey Doe","party":"Independent","votes":178,"pct":35.6,
                           "elected":false},
                          {"name":"Informal Informal","party":"Informal","votes":100,"pct":20.0,
                           "swing":1.2,"elected":false}],"tcp":[]}"#,
    )
    .await;
    // A contest for a seat that no longer exists must not reach the bundle.
    put(
        &store,
        "canonical/elections/gone.json",
        r#"{
            "eventId":"31496","eventName":"2025 federal election","electorateSlug":"abolished",
            "electorateName":"Abolished","state":"NSW","firstPrefs":[],"tcp":[]}"#,
    )
    .await;

    put(
        &store,
        "canonical/electorate-profiles/sampleford.json",
        r#"{
            "storedAt":"2026-08-01T00:00:00.000Z","enrolment":118432,
            "profile":{"area":"142 sq km","demographic":"Inner metropolitan"}}"#,
    )
    .await;
    put(&store, "canonical/party-facts/example-party.json", r#"{
            "website":"https://example.org.au/","wikipedia":"https://en.wikipedia.org/wiki/Example"}"#).await;
    put(
        &store,
        "canonical/handbook/alex-paterson.json",
        r#"{
            "phid":"ALEX1","storedAt":"2026-08-01T00:00:00.000Z",
            "background":{"born":"1970-01-01","occupations":["Grazier"],"qualifications":[]},
            "positions":[{"role":"Prime Minister","kind":"ministry","from":"2025-05-03"}]}"#,
    )
    .await;

    crate::manifest::record_sync(&store, "wikidata", true, None)
        .await
        .expect("manifest");
    store
}

#[tokio::test]
async fn derive_assembles_every_bundle_from_the_canonical_store() {
    let store = seeded("bundles").await;
    // No env mutation here: tests share a process, and build_parties falls
    // back to the group name from the record when the reference file is not
    // on the test's relative path, which is what these assertions check.
    derive(&store).await.expect("derive");

    let people: Vec<Person> = lines(
        &store
            .get_raw("bundles/people.jsonl")
            .await
            .unwrap()
            .unwrap(),
    );
    assert_eq!(
        people.iter().map(|p| p.slug.as_str()).collect::<Vec<_>>(),
        vec!["alex-paterson", "morgan-rossi"],
        "people are written in slug order"
    );

    // The Handbook profile and positions are folded in.
    let alex = &people[0];
    assert_eq!(
        alex.background.as_ref().map(|b| b.occupations.clone()),
        Some(vec!["Grazier".to_string()])
    );
    assert_eq!(
        alex.positions.as_ref().map(|p| p.len()),
        Some(1),
        "positions come from the handbook record"
    );

    // Election history attaches by candidate name, newest event first.
    let elections = alex.elections.as_ref().expect("election history");
    assert_eq!(
        elections
            .iter()
            .map(|e| e.event.as_str())
            .collect::<Vec<_>>(),
        vec!["31496", "27966"]
    );
    assert!(elections[0].elected);
    // Each share is of the formal votes, whatever the stored figure was,
    // and the informal ballots are nobody's contest.
    assert_eq!(elections[0].pct.0, 55.5);
    assert_eq!(elections[0].votes, 222);
    assert_eq!(elections[1].pct.0, 40.0);
    assert!(people
        .iter()
        .flat_map(|p| p.elections.iter().flatten())
        .all(|e| e.party != "Informal"));

    // Vote stats count per chamber: one division each, both voted in.
    let stats = alex.stats.as_ref().expect("stats");
    assert_eq!(
        (
            stats.divisions_eligible,
            stats.divisions_voted,
            stats.against_group_majority
        ),
        (1, 1, 1)
    );
    let rossi_stats = people[1].stats.as_ref().expect("stats");
    assert_eq!(rossi_stats.against_group_majority, 0);

    // Divisions come out newest first, which is what every index relies on.
    let divisions: Vec<Division> = lines(
        &store
            .get_raw("bundles/divisions.jsonl")
            .await
            .unwrap()
            .unwrap(),
    );
    assert_eq!(
        divisions.iter().map(|d| d.id.as_str()).collect::<Vec<_>>(),
        vec!["representatives/2026-08-12/2", "senate/2026-07-01/1"]
    );

    // Bills are alphabetical, linked back to their divisions, with raisers
    // resolved by phid or name and unknown raisers left unresolved.
    let bills: Vec<Bill> = lines(&store.get_raw("bundles/bills.jsonl").await.unwrap().unwrap());
    assert_eq!(
        bills.iter().map(|b| b.title.as_str()).collect::<Vec<_>>(),
        vec![
            "An Earlier Bill 2023",
            "Another Bill 2026",
            "Example Bill 2026"
        ]
    );
    let example = bills.iter().find(|b| b.id == "r100").unwrap();
    assert_eq!(example.division_ids, vec!["representatives/2026-08-12/2"]);
    assert_eq!(
        example.movers[0].slug.as_deref(),
        Some("alex-paterson"),
        "phid match is case-insensitive"
    );
    let another = bills.iter().find(|b| b.id == "r200").unwrap();
    assert_eq!(another.sponsors[0].slug.as_deref(), Some("morgan-rossi"));
    assert!(
        another.sponsors[1].slug.is_none(),
        "a raiser who is not a sitting member stays unlinked"
    );

    // Electorate profiles and enrolment are merged onto the seat.
    let electorates: Vec<Electorate> = lines(
        &store
            .get_raw("bundles/electorates.jsonl")
            .await
            .unwrap()
            .unwrap(),
    );
    let sampleford = electorates.iter().find(|e| e.slug == "sampleford").unwrap();
    assert_eq!(sampleford.enrolment, Some(118432));
    assert_eq!(
        sampleford.profile.as_ref().and_then(|p| p.area.clone()),
        Some("142 sq km".to_string())
    );
    assert!(electorates
        .iter()
        .find(|e| e.slug == "placeholder-bay")
        .unwrap()
        .profile
        .is_none());

    // One party, both members counted per chamber, with its facts attached.
    let parties: Vec<Party> = lines(
        &store
            .get_raw("bundles/parties.jsonl")
            .await
            .unwrap()
            .unwrap(),
    );
    assert_eq!(parties.len(), 1);
    let seats = parties[0].seats.as_ref().expect("seats");
    assert_eq!((seats.representatives, seats.senate), (1, 1));
    assert!(parties[0].facts.is_some(), "party facts are merged in");

    // Only the newest contest per current seat; abolished seats drop out.
    let current: Vec<ElectorateResult> = lines(
        &store
            .get_raw("bundles/elections.jsonl")
            .await
            .unwrap()
            .unwrap(),
    );
    assert_eq!(current.len(), 1);
    assert_eq!(current[0].event_id, "31496");
    assert_eq!(current[0].electorate_slug, "sampleford");

    // Meta records the manifest and is never marked as sample data.
    let meta: Meta =
        serde_json::from_str(&store.get_raw("bundles/meta.json").await.unwrap().unwrap())
            .expect("meta");
    assert!(!meta.sample);
    assert!(meta.sources.contains_key("wikidata"));
    assert!(!meta.generated_at.is_empty());

    // The quick-search index leads with bills, then people, then seats.
    let quick: Vec<QuickSearchEntry> = serde_json::from_str(
        &store
            .get_raw("bundles/quick-search.json")
            .await
            .unwrap()
            .unwrap(),
    )
    .expect("quick search");
    let kinds: Vec<&str> = quick.iter().map(|e| e.t.as_str()).collect();
    assert_eq!(
        kinds,
        vec![
            "bill",
            "bill",
            "bill",
            "person",
            "person",
            "electorate",
            "electorate"
        ]
    );
    // The sitting parliament's bills lead; an earlier one says which it was.
    assert_eq!(quick[2].slug, "r50");
    assert_eq!(quick[2].sub, "47th Parliament \u{b7} Act");
    let bill_entry = &quick[0];
    assert!(
        bill_entry.slug == "r100" || bill_entry.slug == "r200",
        "bills are indexed by id"
    );
    assert!(quick.iter().any(|e| e.sub == "Before Senate"));
    // States are named in the Style Manual's short forms, not their codes.
    assert!(quick.iter().any(|e| e.sub == "Senator \u{b7} Tas"));
    assert!(quick.iter().any(|e| e.sub == "Electorate \u{b7} Vic"));
    assert!(quick.iter().any(|e| e.sub == "Electorate \u{b7} NSW"));
}

#[tokio::test]
async fn senate_counts_seat_histories_and_handbook_extras_join_within_the_state() {
    let store = seeded("senate-history").await;
    put(
        &store,
        "canonical/senate/31496/tas.json",
        r#"{
            "eventId":"31496","eventName":"2025 federal election","state":"TAS",
            "vacancies":6,"formalVotes":1000,
            "groups":[{"ticket":"A","party":"Example Party","votes":400,"pct":40,
              "candidates":[
                {"name":"Morgan Lee Rossi","shortName":"Morgan Rossi","party":"Example Party",
                 "votes":50,"electedOrder":2},
                {"name":"Alex Paterson","party":"Example Party","votes":3}]}]}"#,
    )
    .await;
    // The roll's long form of a member's first name, and a different
    // first name on the same surname.
    put(
        &store,
        "canonical/senate/24310/tas.json",
        r#"{
            "eventId":"24310","eventName":"2019 federal election","state":"TAS",
            "vacancies":6,"formalVotes":1000,
            "groups":[{"ticket":"B","party":"Example Party","votes":300,"pct":30,
              "candidates":[
                {"name":"Morgana Rossi","party":"Example Party","votes":20,"electedOrder":3},
                {"name":"Mo Rossi","party":"Example Party","votes":5}]}]}"#,
    )
    .await;
    // A namesake who stood for a House seat in another state.
    put(
        &store,
        "canonical/elections/namesake.json",
        r#"{
            "eventId":"24310","eventName":"2019 federal election","electorateSlug":"elsewhere",
            "electorateName":"Elsewhere","state":"NSW",
            "firstPrefs":[{"name":"Alex Paterson","party":"Other Party","votes":10,"pct":10,
                           "elected":false}],"tcp":[]}"#,
    )
    .await;
    put(
        &store,
        "canonical/elections/2004.json",
        r#"{
            "eventId":"12246","eventName":"2004 federal election","electorateSlug":"sampleford",
            "electorateName":"Sampleford","state":"VIC",
            "firstPrefs":[{"name":"Casey Doe","party":"Independent","votes":60,"pct":60,
                           "elected":true},
                          {"name":"Alex Paterson","party":"Example Party","votes":40,"pct":40,
                           "elected":false}],
            "tcp":[{"name":"Casey Doe","party":"Independent","votes":55,"pct":55,"elected":true},
                   {"name":"Alex Paterson","party":"Example Party","votes":45,"pct":45,
                    "elected":false}]}"#,
    )
    .await;
    put(
            &store,
            "canonical/handbook/alex-paterson.json",
            r#"{
            "phid":"ALEX1","storedAt":"2026-08-01T00:00:00.000Z",
            "background":{"occupations":[],"qualifications":[]},"positions":[],
            "committees":[{"name":"Example Affairs","kind":"Joint Standing","from":"2025-07-28"}]}"#,
        )
        .await;
    put(
        &store,
        ELECTORATES_KEY,
        r#"{"storedAt":"2026-08-01T00:00:00.000Z","electorates":[
              {"name":"Sampleford","state":"NSW","established":"1949-03-11"},
              {"name":"Sampleford","state":"VIC","established":"1900-10-08","ceased":"1922-01-01"},
              {"name":"Sampleford","state":"VIC","established":"1922-01-02"}]}"#,
    )
    .await;
    derive(&store).await.expect("derive");

    let people: Vec<Person> = lines(
        &store
            .get_raw("bundles/people.jsonl")
            .await
            .unwrap()
            .unwrap(),
    );
    let alex = people.iter().find(|p| p.slug == "alex-paterson").unwrap();
    let events: Vec<&str> = alex
        .elections
        .iter()
        .flatten()
        .map(|e| e.event.as_str())
        .collect();
    // The NSW namesake and the Tasmanian Senate candidate are someone else.
    assert_eq!(events, ["31496", "27966", "12246"]);
    assert!(alex.elections.iter().flatten().all(|e| e.senate.is_none()));
    assert_eq!(
        alex.committees.as_ref().map(|c| c[0].name.as_str()),
        Some("Example Affairs")
    );

    let rossi = people.iter().find(|p| p.slug == "morgan-rossi").unwrap();
    let contests = rossi.elections.as_ref().expect("senate contests");
    // "Mo" is too short a form to stand for anyone.
    assert_eq!(contests.len(), 2);
    assert_eq!(
        contests[1].senate.as_ref().and_then(|s| s.elected_order),
        Some(3),
        "the long form of the first name is the same member"
    );
    let contest = &contests[0];
    let seat = contest.senate.as_ref().expect("a Senate row");
    assert_eq!((seat.vacancies, seat.elected_order), (6, Some(2)));
    assert!(contest.elected);
    assert_eq!(
        contest.votes, 400,
        "the group's votes, not the candidate's own"
    );
    assert_eq!(contest.pct.0, 40.0);
    assert!(rossi.committees.is_none(), "no profile, no committees");

    let electorates: Vec<Electorate> = lines(
        &store
            .get_raw("bundles/electorates.jsonl")
            .await
            .unwrap()
            .unwrap(),
    );
    let sampleford = electorates.iter().find(|e| e.slug == "sampleford").unwrap();
    // The sitting division of the name in the seat's own state.
    assert_eq!(sampleford.established.as_deref(), Some("1922-01-02"));
    let history = sampleford.history.as_ref().expect("history");
    let rows: Vec<(&str, &str, Option<&str>)> = history
        .iter()
        .map(|h| {
            (
                h.event.as_str(),
                h.member.as_str(),
                h.person_slug.as_deref(),
            )
        })
        .collect();
    assert_eq!(
        rows,
        [
            ("31496", "Alex Paterson", Some("alex-paterson")),
            ("27966", "Casey Doe", None),
            ("12246", "Casey Doe", None)
        ]
    );
    assert!(
        history[0].tcp_pct.is_none(),
        "no two-candidate count, no figure"
    );
    assert_eq!(history[2].tcp_pct.map(|p| p.0), Some(55.0));
    assert!(electorates
        .iter()
        .find(|e| e.slug == "placeholder-bay")
        .unwrap()
        .history
        .is_none());
}

#[tokio::test]
async fn expenses_attach_by_name_then_seat_and_never_to_a_guess() {
    let store = seeded("expenses").await;
    let quarter = |period: &str, label: &str, rows: &str| {
        format!(
            r#"{{"period":"{period}","label":"{label}","sourceUrl":"u","lastModified":"m",
                    "parliamentarians":[{rows}]}}"#
        )
    };
    // Alex under a formal first name but the right seat; Rossi under
    // initials in the right state; a namesake senator in another state.
    let rows = r#"
            {"officeCode":"PATA","name":"Alexander PATERSON MP","firstName":"Alexander",
             "surname":"PATERSON","electorate":"SAMPLEFORD","state":"VIC",
             "categories":[["Office Facilities",1000050],["Travel Allowance",-50]]},
            {"officeCode":"ROSM","name":"Senator M ROSSI","firstName":"M","surname":"ROSSI",
             "state":"TAS","categories":[["Office Administration",2500]]},
            {"officeCode":"ROSS","name":"Senator Sam ROSSI","firstName":"Sam","surname":"ROSSI",
             "state":"NSW","categories":[["Office Administration",9900]]}"#;
    put(
        &store,
        "canonical/ipea/2026Q01.json",
        &quarter("2026Q01", "Jan-Mar 2026", rows),
    )
    .await;
    put(
        &store,
        "canonical/ipea/2026Q02.json",
        &quarter("2026Q02", "Apr-Jun 2026", rows),
    )
    .await;
    derive(&store).await.expect("derive");

    let people: Vec<Person> = lines(
        &store
            .get_raw("bundles/people.jsonl")
            .await
            .unwrap()
            .unwrap(),
    );
    let alex = people.iter().find(|p| p.slug == "alex-paterson").unwrap();
    let expenses = alex.expenses.as_ref().expect("matched on seat");
    assert_eq!(
        expenses
            .iter()
            .map(|q| q.period.as_str())
            .collect::<Vec<_>>(),
        ["2026Q02", "2026Q01"],
        "newest first"
    );
    assert_eq!(
        expenses[0].total.0, 10000.0,
        "cents summed, then to dollars"
    );
    assert_eq!(expenses[0].categories[0].amount.0, 10000.5);
    assert_eq!(expenses[0].categories[1].amount.0, -0.5);

    let rossi = people.iter().find(|p| p.slug == "morgan-rossi").unwrap();
    let expenses = rossi
        .expenses
        .as_ref()
        .expect("matched on surname and state");
    assert_eq!(
        expenses[0].total.0, 25.0,
        "the NSW namesake is not added in"
    );
}

#[test]
fn party_funding_lists_a_group_s_returns_and_sums_the_latest_year_s_donors() {
    use crate::sources::aec_disclosures::DonationRow;
    let ret = |year: &str, name: &str, group: Option<&str>, receipts: i64| PartyReturnRow {
        year: year.to_string(),
        name: name.to_string(),
        group: group.map(str::to_string),
        receipts,
        payments: 1,
        debts: 0,
    };
    let gift = |year: &str, recipient: &str, donor: &str, value: i64| DonationRow {
        year: year.to_string(),
        recipient: recipient.to_string(),
        donor: donor.to_string(),
        value,
    };
    let disclosures = Disclosures {
        party_returns: vec![
            ret("2023-24", "Example Party (VIC)", Some("Example"), 50),
            ret("2024-25", "Example Party (VIC)", Some("Example"), 10),
            ret("2024-25", "Example Party", Some("Example"), 90),
            ret("2024-25", "Small Party", None, 5),
            ret("2024-25", "Example Lookalike", None, 5),
        ],
        party_donations: vec![
            gift("2024-25", "Example Party", "Acme", 100),
            gift("2024-25", "Example Party (VIC)", "Acme", 50),
            gift("2024-25", "Example Party", "Zed", 150),
            gift("2023-24", "Example Party", "Old Donor", 999),
            gift("2024-25", "Small Party", "Elsewhere", 1),
        ],
        ..Default::default()
    };
    let funding = party_funding(&["Example".to_string()], &disclosures).expect("funding");
    let rows: Vec<(&str, &str)> = funding
        .returns
        .iter()
        .map(|r| (r.year.as_str(), r.name.as_str()))
        .collect();
    assert_eq!(
        rows,
        [
            ("2024-25", "Example Party"),
            ("2024-25", "Example Party (VIC)"),
            ("2023-24", "Example Party (VIC)")
        ],
        "newest year first, then by receipts; another group's names are not matched"
    );
    assert_eq!(funding.donations_year.as_deref(), Some("2024-25"));
    let donors: Vec<(&str, i64, i64)> = funding
        .donations
        .iter()
        .map(|d| (d.donor.as_str(), d.value, d.gifts))
        .collect();
    // Summed across the group's returns; ties by value go alphabetical.
    assert_eq!(donors, [("Acme", 150, 2), ("Zed", 150, 1)]);

    // An ungrouped party is matched by its own name.
    let small = party_funding(&["Small Party".to_string()], &disclosures).expect("small");
    assert_eq!(small.returns.len(), 1);
    assert_eq!(small.donations[0].donor, "Elsewhere");
    assert!(party_funding(&[], &disclosures).is_none());
}

#[tokio::test]
async fn members_returns_attach_by_name_without_styles_and_within_the_state() {
    let store = seeded("member-funding").await;
    put(
        &store,
        DISCLOSURES_KEY,
        r#"{"partyReturns":[],"partyDonations":[],
              "memberReturns":[
                {"year":"2023-24","name":"Dr Alex Paterson MP","donations":100,"donors":1},
                {"year":"2024-25","name":"Hon. Alex Paterson MP","donations":200,"donors":2},
                {"year":"2024-25","name":"Senator the Hon Someone Else","donations":9,"donors":9}],
              "candidateReturns":[
                {"event":"2025 Federal Election","name":"PATERSON, Alex James","party":"Example",
                 "electorate":"Sampleford","state":"VIC","nil":false,"gifts":1200,"donors":3,
                 "expenditure":5100},
                {"event":"2019 Federal Election","name":"PATERSON, Alex","party":"Other",
                 "electorate":"Elsewhere","state":"NSW","nil":false,"gifts":1,"donors":1,
                 "expenditure":1},
                {"event":"2025 Federal Election","name":"ROSSI, Morgan","party":"Example",
                 "electorate":"","state":"tas","nil":true,"gifts":0,"donors":0,"expenditure":0}]}"#,
    )
    .await;
    derive(&store).await.expect("derive");
    let people: Vec<Person> = lines(
        &store
            .get_raw("bundles/people.jsonl")
            .await
            .unwrap()
            .unwrap(),
    );
    let alex = people.iter().find(|p| p.slug == "alex-paterson").unwrap();
    let funding = alex.funding.as_ref().expect("funding");
    assert_eq!(
        funding
            .annual
            .iter()
            .map(|a| a.year.as_str())
            .collect::<Vec<_>>(),
        ["2024-25", "2023-24"],
        "titles stripped, newest first"
    );
    assert_eq!(
        funding.elections.len(),
        1,
        "the NSW namesake is someone else"
    );
    assert_eq!(funding.elections[0].expenditure, 5100);
    assert_eq!(
        funding.elections[0].event, "2025 federal election",
        "one spelling"
    );
    let rossi = people.iter().find(|p| p.slug == "morgan-rossi").unwrap();
    assert!(rossi.funding.as_ref().expect("funding").elections[0].nil);
    assert_eq!(
        tidy_event("Eden-Monaro by-election"),
        "Eden-Monaro by-election"
    );
    assert_eq!(tidy_event("2022 Federal election"), "2022 federal election");
}

#[tokio::test]
async fn eligibility_and_seats_follow_each_member_s_own_term() {
    let store = Store::Local(LocalStore::new(scratch("terms")));

    // Sitting throughout, in a seat of their own.
    put(
        &store,
        "canonical/people/alex-paterson.json",
        r#"{
            "slug":"alex-paterson","name":"Alex Paterson","house":"representatives",
            "electorate":"placeholder-bay","group":"Example Party","groupSlug":"example-party",
            "since":"2022-05-21","ids":{},"links":{}}"#,
    )
    .await;
    // Left mid-parliament; the seat went to a by-election.
    put(
        &store,
        "canonical/people/casey-obrien.json",
        r#"{
            "slug":"casey-obrien","name":"Casey O'Brien","house":"representatives",
            "electorate":"sampleford","group":"Retired Party","groupSlug":"retired-party",
            "since":"2022-05-21","until":"2026-03-14","ids":{},"links":{}}"#,
    )
    .await;
    // Won that by-election, so the earlier division was never theirs to vote in.
    put(
        &store,
        "canonical/people/dana-brooks.json",
        r#"{
            "slug":"dana-brooks","name":"Dana Brooks","house":"representatives",
            "electorate":"sampleford","group":"Example Party","groupSlug":"example-party",
            "since":"2026-05-09","ids":{},"links":{}}"#,
    )
    .await;
    put(
        &store,
        "canonical/electorates/sampleford.json",
        r#"{"slug":"sampleford","name":"Sampleford","state":"VIC"}"#,
    )
    .await;
    put(
        &store,
        "canonical/electorates/placeholder-bay.json",
        r#"{"slug":"placeholder-bay","name":"Placeholder Bay","state":"NSW"}"#,
    )
    .await;
    put(
        &store,
        "canonical/divisions/a.json",
        r#"{
            "id":"representatives/2026-02-10/1","house":"representatives","date":"2026-02-10",
            "number":1,"name":"Motions - Before the by-election","result":"passed",
            "ayes":2,"noes":0,"links":{},
            "votes":[{"personSlug":"alex-paterson","name":"Alex Paterson","vote":"aye"},
                     {"personSlug":"casey-obrien","name":"Casey O'Brien","vote":"aye"}]}"#,
    )
    .await;
    put(
        &store,
        "canonical/divisions/b.json",
        r#"{
            "id":"representatives/2026-06-15/1","house":"representatives","date":"2026-06-15",
            "number":1,"name":"Motions - After the by-election","result":"passed",
            "ayes":2,"noes":0,"links":{},
            "votes":[{"personSlug":"alex-paterson","name":"Alex Paterson","vote":"aye"},
                     {"personSlug":"dana-brooks","name":"Dana Brooks","vote":"aye"}]}"#,
    )
    .await;

    derive(&store).await.expect("derive");

    let people: Vec<Person> = lines(
        &store
            .get_raw("bundles/people.jsonl")
            .await
            .unwrap()
            .unwrap(),
    );
    let eligible = |slug: &str| {
        people
            .iter()
            .find(|p| p.slug == slug)
            .and_then(|p| p.stats.as_ref())
            .map(|s| (s.divisions_eligible, s.divisions_voted))
            .expect("stats")
    };
    assert_eq!(eligible("alex-paterson"), (2, 2), "sat for both divisions");
    assert_eq!(
        eligible("casey-obrien"),
        (1, 1),
        "a division held after they left was never theirs to vote in"
    );
    assert_eq!(
        eligible("dana-brooks"),
        (1, 1),
        "a division held before they arrived is not a missed vote"
    );

    // The seat belongs to whoever holds it now.
    let electorates: Vec<Electorate> = lines(
        &store
            .get_raw("bundles/electorates.jsonl")
            .await
            .unwrap()
            .unwrap(),
    );
    let sampleford = electorates
        .iter()
        .find(|e| e.slug == "sampleford")
        .expect("sampleford");
    assert_eq!(sampleford.member_slug.as_deref(), Some("dana-brooks"));

    // Seat counts and party pages describe the parliament as it stands.
    let parties: Vec<Party> = lines(
        &store
            .get_raw("bundles/parties.jsonl")
            .await
            .unwrap()
            .unwrap(),
    );
    assert_eq!(
        parties.iter().map(|p| p.slug.as_str()).collect::<Vec<_>>(),
        vec!["example-party"],
        "a group only a former member belonged to holds no seats"
    );
    assert_eq!(
        parties[0].seats.as_ref().map(|s| s.representatives),
        Some(2)
    );
}

fn state_reference_fixture() -> IndexMap<String, StateReferenceEntry> {
    serde_json::from_str(
        r#"{"NSW":{"name":"Parliament of Example","url":"https://example.org",
                "leaderTitle":"Premier","chambers":[
                {"slug":"legislative-assembly","name":"Legislative Assembly","kind":"lower",
                 "seats":4,"seatLabel":"Electorate"},
                {"slug":"legislative-council","name":"Legislative Council","kind":"upper",
                 "seats":2}]}}"#,
    )
    .expect("state reference fixture")
}

fn party_reference_fixture() -> IndexMap<String, PartyReferenceEntry> {
    serde_json::from_str(
        r##"{"example-party":{"name":"Example Party","code":"EXP","colour":"#47664f",
                 "aliases":["Example Party (NSW Branch)"]},
                "liberal-national-coalition":{"name":"Liberal–National Coalition","code":"LNP"},
                "independent":{"name":"Independent","code":"IND","colour":"#6e7b74",
                 "aliases":["Ind."]}}"##,
    )
    .expect("party reference fixture")
}

#[test]
fn state_rolls_join_their_reference_and_count_each_chamber_by_party() {
    let rolls: Vec<StateRoll> = serde_json::from_str(
        r#"[{"state":"NSW","listedAt":"2026-10-30T01:00:00.000Z","chambers":[
                  {"slug":"legislative-council","source":"https://example.org/lc","members":[
                    {"name":"Jane Smith","party":"Example Party"}]},
                  {"slug":"legislative-assembly","source":"https://example.org/la","members":[
                    {"name":"Jane Smith","party":"Example Party (NSW Branch)","seat":"Sampleford",
                     "since":"2015-03-28","offices":["Premier"]},
                    {"name":"Bo Lee","party":"ind.","seat":"Placeholder Bay"},
                    {"name":"Kim Ray","party":"LNP","seat":"Oldbridge"}]}]},
                {"state":"WA","listedAt":"2026-10-30T01:00:00.000Z","chambers":[]}]"#,
    )
    .expect("rolls fixture");
    let mut reference = state_reference_fixture();
    reference.insert(
        "TAS".to_string(),
        serde_json::from_str(
            r#"{"name":"Parliament of Elsewhere","url":"https://example.net",
                    "leaderTitle":"Premier","chambers":[],
                    "unavailable":"Its website turns away automated readers."}"#,
        )
        .unwrap(),
    );
    let photos: HashMap<StateCode, Vec<StatePhoto>> = HashMap::from([(
        StateCode::NSW,
        serde_json::from_str(
            r#"[{"chamber":"legislative-council","name":"Jane Smith","wikidata":"Q1",
                     "photo":{"commonsFile":"Jane.jpg","url":"https://example.org/Jane.jpg",
                              "licence":"CC BY 4.0","attribution":"A Photographer",
                              "thumb":"/img/states/Q1-96.jpg"}}]"#,
        )
        .expect("photos fixture"),
    )]);
    let states = state_parliaments(&rolls, &photos, &[], &reference, &party_reference_fixture());
    let codes: Vec<&str> = states.iter().map(|s| s.state.as_str()).collect();
    assert_eq!(
        codes,
        ["NSW", "TAS"],
        "a state the reference lacks is skipped; one never read keeps its place"
    );
    let tas = &states[1];
    assert!(tas.chambers.is_empty() && tas.listed_at.is_none());
    assert_eq!(
        tas.unavailable.as_deref(),
        Some("Its website turns away automated readers.")
    );
    let nsw = &states[0];
    assert!(nsw.unavailable.is_none());
    assert!(nsw.hand_listed.is_none(), "read by a script, not by hand");

    // A parliament that turns scripts away but whose list was downloaded
    // by hand is read from that download, and says how it arrived.
    let mut hand = state_reference_fixture();
    let entry = hand.get_mut("NSW").expect("fixture");
    entry.unavailable = Some("Turns away automated readers.".to_string());
    entry.drop = Some(crate::sources::states::DropConfig {
        note: "Downloaded by hand each month.".to_string(),
        source: "https://example.org/lists".to_string(),
    });
    let states = state_parliaments(&rolls, &photos, &[], &hand, &party_reference_fixture());
    assert_eq!(states[0].chambers.len(), 2);
    assert!(states[0].unavailable.is_none());
    assert_eq!(
        states[0].hand_listed.as_deref(),
        Some("Downloaded by hand each month.")
    );
    // With no download filed, the reason stands in its place.
    let unread = state_parliaments(&[], &photos, &[], &hand, &party_reference_fixture());
    assert!(unread[0].chambers.is_empty());
    assert!(unread[0].hand_listed.is_none());
    assert_eq!(
        unread[0].unavailable.as_deref(),
        Some("Turns away automated readers.")
    );
    assert_eq!(nsw.name, "Parliament of Example");
    assert_eq!(nsw.listed_at.as_deref(), Some("2026-10-30T01:00:00.000Z"));
    let slugs: Vec<&str> = nsw.chambers.iter().map(|c| c.slug.as_str()).collect();
    assert_eq!(
        slugs,
        ["legislative-assembly", "legislative-council"],
        "the reference orders the chambers, not the roll"
    );

    let la = &nsw.chambers[0];
    assert_eq!((la.seats, la.vacancies()), (4, 1));
    assert_eq!(la.seat_label.as_deref(), Some("Electorate"));
    assert_eq!(la.source, "https://example.org/la");
    let parties: Vec<(&str, &str, i64)> = la
        .parties
        .iter()
        .map(|p| (p.party_slug.as_str(), p.party.as_str(), p.seats))
        .collect();
    assert_eq!(
        parties,
        [
            ("example-party", "Example Party", 1),
            ("independent", "Independent", 1),
            ("lnp", "LNP", 1)
        ],
        "a branch and a short form find their party by alias; a code alone does not"
    );
    assert_eq!(la.parties[0].colour.as_deref(), Some("#47664f"));
    assert!(
        la.parties[2].colour.is_none(),
        "an unknown party has no colour"
    );
    assert_eq!(
        la.members[0].party, "Example Party (NSW Branch)",
        "the member keeps the label the parliament wrote"
    );

    // Two members of one name: the lower house claims the plain slug and
    // the other, elected state-wide, is told apart by chamber.
    assert_eq!(la.members[0].slug, "jane-smith");
    assert_eq!(
        nsw.chambers[1].members[0].slug,
        "jane-smith-legislative-council"
    );
    // A photo is filed under chamber and name, so it finds the member of
    // the chamber it was matched in and not their namesake.
    let photo = nsw.chambers[1].members[0].photo.as_ref().expect("photo");
    assert_eq!(photo.thumb.as_deref(), Some("/img/states/Q1-96.jpg"));
    assert!(la.members[0].photo.is_none());
    let (_, leader) = nsw.leader().expect("the Premier");
    assert_eq!(leader.slug, "jane-smith");
    assert_eq!(leader.since.as_deref(), Some("2015-03-28"));
}

#[test]
fn state_bills_get_slugs_sponsor_links_and_the_newest_first() {
    let rolls: Vec<StateRoll> = serde_json::from_str(
        r#"[{"state":"NSW","listedAt":"2026-10-30T01:00:00.000Z","chambers":[
                  {"slug":"legislative-assembly","source":"https://example.org/la","members":[
                    {"name":"Jane Smith","party":"Example Party","seat":"Sampleford"}]}]}]"#,
    )
    .expect("rolls fixture");
    let bill_rolls: Vec<BillRoll> = serde_json::from_str(
            r#"[{"state":"NSW","listedAt":"2026-10-30T02:00:00.000Z","publisher":"Parliament of Example",
                 "source":"https://example.org/bills","bills":[
                {"title":"Roads Bill 2026","number":"12","origin":"Legislative Assembly",
                 "sponsor":"The Hon. Jane Smith MP","status":"Assented","stage":4,
                 "timeline":[{"date":"2026-03-01","event":"Introduced"},{"date":"2026-05-01","event":"Assent"}],
                 "source":"https://example.org/bills/12"},
                {"title":"Roads Bill 2026","number":"40","origin":"legislative council",
                 "sponsor":"Someone Else","status":"Before the Legislative Council","stage":1,
                 "timeline":[{"date":"2026-09-01","event":"Introduced"}],
                 "source":"https://example.org/bills/40"},
                {"title":"Undated Bill 2026","status":"Introduced","stage":1,
                 "source":"https://example.org/bills/41"}]},
               {"state":"WA","listedAt":"2026-10-30T02:00:00.000Z","publisher":"Example Register",
                 "source":"https://example.net/bills","bills":[
                {"title":"Water Bill 2026","status":"Introduced","stage":1,
                 "source":"https://example.net/bills/1"}]}]"#,
        )
        .expect("bill rolls fixture");
    let mut reference = state_reference_fixture();
    reference.insert(
            "WA".to_string(),
            serde_json::from_str(
                r#"{"name":"Parliament of Elsewhere","url":"https://example.net",
                    "leaderTitle":"Premier","chambers":[
                      {"slug":"legislative-assembly","name":"Legislative Assembly","kind":"lower","seats":59}],
                    "unavailable":"Its website turns away automated readers."}"#,
            )
            .unwrap(),
        );
    let states = state_parliaments(
        &rolls,
        &HashMap::new(),
        &bill_rolls,
        &reference,
        &party_reference_fixture(),
    );
    let nsw = &states[0];
    assert_eq!(nsw.houses, 2);
    let slugs: Vec<&str> = nsw.bills.iter().map(|b| b.slug.as_str()).collect();
    assert_eq!(
        slugs,
        ["roads-bill-2026-40", "roads-bill-2026", "undated-bill-2026"],
        "newest step first, undated last; a shared title is told apart by number"
    );
    let first = &nsw.bills[1];
    assert_eq!(
        first.sponsor_slug.as_deref(),
        Some("jane-smith"),
        "styles dropped"
    );
    assert_eq!(
        first.origin_kind,
        Some(pollywiki_schema::ChamberKind::Lower)
    );
    assert_eq!(
        nsw.bills[0].origin_kind,
        Some(pollywiki_schema::ChamberKind::Upper),
        "case ignored"
    );
    assert!(nsw.bills[0].sponsor_slug.is_none(), "not a sitting member");
    let source = nsw.bills_source.as_ref().expect("source");
    assert_eq!(source.name, "Parliament of Example");
    assert_eq!(source.listed_at, "2026-10-30T02:00:00.000Z");
    // A parliament whose members cannot be read still shows its bills.
    let wa = states
        .iter()
        .find(|p| p.state == StateCode::WA)
        .expect("WA");
    assert!(wa.chambers.is_empty());
    assert_eq!(wa.bills.len(), 1);
    assert_eq!(wa.houses, 1);
}

#[tokio::test]
async fn derive_over_an_empty_store_writes_empty_bundles() {
    let store = Store::Local(LocalStore::new(scratch("empty")));
    derive(&store).await.expect("derive over nothing");
    for file in [
        "people.jsonl",
        "parties.jsonl",
        "electorates.jsonl",
        "divisions.jsonl",
        "bills.jsonl",
        "elections.jsonl",
        "states.jsonl",
    ] {
        let raw = store
            .get_raw(&format!("bundles/{file}"))
            .await
            .unwrap()
            .unwrap_or_default();
        assert!(raw.trim().is_empty(), "{file} should be empty, got {raw}");
    }
}

#[tokio::test]
async fn a_member_who_left_their_party_sits_where_they_sit_now() {
    let reference: IndexMap<String, PartyReferenceEntry> =
        serde_json::from_str(include_str!("../../../../data/reference/parties.json")).unwrap();
    let member = |id: i64, group: &str| -> Person {
        serde_json::from_value(serde_json::json!({
            "slug": format!("member-{id}"), "name": format!("Member {id}"),
            "house": "representatives", "group": group, "groupSlug": slugify(group),
            "ids": { "tvfy": id }, "links": {},
        }))
        .unwrap()
    };
    let listed = |id: i64, party: &str| {
        serde_json::json!({ "id": id, "latest_member": {
            "name": { "first": "Member", "last": id.to_string() },
            "electorate": "Sampleford", "house": "representatives", "party": party,
        } })
    };
    const COALITION: &str = "Liberal-National Coalition";
    // Each member as Wikidata has them, the label listed for them now, and
    // the group they belong in. The Speaker's label names no party.
    let cases = [
        (COALITION, "Independent", "independent"),
        (COALITION, "National Party", "liberal-national-coalition"),
        (COALITION, "Liberal Party", "liberal-national-coalition"),
        (COALITION, "LNP", "liberal-national-coalition"),
        (
            COALITION,
            "Country Liberal Party",
            "liberal-national-coalition",
        ),
        (
            COALITION,
            "Pauline Hanson's One Nation Party",
            "pauline-hansons-one-nation",
        ),
        (
            "Australian Labor Party",
            "Australia's Voice",
            "australias-voice",
        ),
        (
            "Australian Greens",
            "Australian Labor Party",
            "australian-labor-party",
        ),
        ("Australian Labor Party", "SPK", "australian-labor-party"),
    ];
    let store = Store::scratch("derive-tests", "changed-party");
    let mut rows = Vec::new();
    let mut people = Vec::new();
    for (id, (group, party, _)) in (1..).zip(&cases) {
        people.push(member(id, group));
        rows.push(listed(id, party));
    }
    put(&store, PEOPLE_KEY, &serde_json::to_string(&rows).unwrap()).await;

    let before = people.clone();
    settle_parties(&store, &mut people, &reference).await;
    for (person, (_, party, group)) in people.iter().zip(&cases) {
        assert_eq!(person.group_slug, *group, "listed under {party}");
    }
    let one_nation = people
        .iter()
        .find(|p| p.group_slug == "pauline-hansons-one-nation");
    assert_eq!(one_nation.unwrap().group, "Pauline Hanson's One Nation");

    // A list that changed shape leaves the parties as they were.
    put(&store, PEOPLE_KEY, "{\"unexpected\":true}").await;
    let mut people = before.clone();
    settle_parties(&store, &mut people, &reference).await;
    assert!(people
        .iter()
        .zip(&before)
        .all(|(is, was)| is.group_slug == was.group_slug));
}

#[tokio::test]
async fn an_independent_is_never_marked_against_a_party_majority() {
    let store = seeded("independent").await;
    // Marked as a crossing in the seeded division, as every independent who
    // differs from most of the others is.
    put(
        &store,
        "canonical/people/alex-paterson.json",
        r#"{
            "slug":"alex-paterson","name":"Alex Paterson","house":"representatives","state":"VIC",
            "electorate":"sampleford","group":"Independent","groupSlug":"independent",
            "ids":{},"links":{}}"#,
    )
    .await;
    derive(&store).await.expect("derive");
    let read = |raw: Option<String>| raw.expect("bundle");
    let divisions: Vec<Division> = lines(&read(
        store.get_raw("bundles/divisions.jsonl").await.unwrap(),
    ));
    assert!(divisions
        .iter()
        .flat_map(|d| &d.votes)
        .all(|v| v.against_group_majority.is_none()));
    let people: Vec<Person> = lines(&read(store.get_raw("bundles/people.jsonl").await.unwrap()));
    let alex = people.iter().find(|p| p.slug == "alex-paterson").unwrap();
    assert_eq!(
        alex.stats.as_ref().expect("stats").against_group_majority,
        0
    );
}

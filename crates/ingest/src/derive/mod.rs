mod elections;
mod money;
mod parties;
mod search;
mod states;

use self::elections::{
    attach_elections, attach_electorate_records, find_candidate, latest_results,
};
use self::money::{attach_expenses, attach_person_funding, party_funding};
use self::parties::{
    build_parties, party_reference, party_slug_for, settle_parties, PartyReferenceEntry,
};
use self::search::quick_search;
use self::states::load_state_parliaments;
use crate::manifest::read_manifest;
use crate::sources::aec::pct_of;
use crate::sources::aec_disclosures::{Disclosures, PartyReturnRow, KEY as DISCLOSURES_KEY};
use crate::sources::aec_profiles::ElectorateProfile;
use crate::sources::handbook::{HandbookElectorates, HandbookProfile, ELECTORATES_KEY};
use crate::sources::ipea::{IpeaParliamentarian, IpeaQuarter};
use crate::sources::legislation::ACTS_KEY;
use crate::sources::states::bills::BillRoll;
use crate::sources::states::photos::{photos_key, StatePhoto};
use crate::sources::states::{StateReferenceEntry, StateRoll};
use crate::sources::tvfy::{TvfyPersonSummary, PEOPLE_KEY};
use crate::store::Store;
use crate::summarise::{ai_key, bill_note_key, is_transcript, AiSummary};
use anyhow::Result;
use indexmap::IndexMap;
use pollywiki_schema::{
    js_compare, slugify, title_from_slug, Act, AiText, AnnualReturn, Bill, Boundary,
    CandidateFunding, Division, DonorTotal, ElectionContest, Electorate, ElectorateResult,
    ExpenseLine, ExpenseQuarter, House, JsNum, MemberFunding, Meta, Party, PartyFacts,
    PartyFunding, PartySeats, Person, PersonStats, QuickSearchEntry, SeatResult, SenateResult,
    SenateSeat, StateBill, StateBillsSource, StateChamber, StateCode, StateMember, StateParliament,
    StateSeatCount, SummaryKind, BUNDLE_BILLS, BUNDLE_DIVISIONS, BUNDLE_ELECTIONS,
    BUNDLE_ELECTORATES, BUNDLE_PARTIES, BUNDLE_PEOPLE, BUNDLE_STATES, STATES,
};
use serde::Serialize;
use std::collections::{HashMap, HashSet};

/// Turns canonical entities into the precomputed bundles the site build reads.
/// Everything expensive happens here so page templates only render.
pub async fn derive(store: &Store) -> Result<()> {
    let mut people = store.load_all::<Person>("canonical/people/").await?;
    let mut electorates = store
        .load_all::<Electorate>("canonical/electorates/")
        .await?;
    let mut divisions = store.load_all::<Division>("canonical/divisions/").await?;
    let reference = party_reference();
    settle_parties(store, &mut people, &reference).await;
    clear_independents(&mut divisions, &people);
    let mut bills = store.load_all::<Bill>("canonical/bills/").await?;
    let elections = store
        .load_all::<ElectorateResult>("canonical/elections/")
        .await?;
    let senate = store.load_all::<SenateResult>("canonical/senate/").await?;

    seat_members(&mut people, &mut electorates);
    attach_division_context(store, &mut divisions, &people).await?;
    attach_person_records(store, &mut people).await?;
    attach_bill_records(store, &mut bills, &people).await?;

    // Election history per person: every contest across every ingested event,
    // matched by candidate name (current members only).
    let slug_to_index: HashMap<String, usize> = people
        .iter()
        .enumerate()
        .map(|(i, p)| (p.slug.clone(), i))
        .collect();
    attach_elections(&mut people, &slug_to_index, &elections, &senate);
    attach_electorate_records(store, &mut electorates, &elections, &people).await?;

    attach_expenses(store, &mut people).await?;
    compute_vote_stats(&mut people, &divisions);
    link_bills(&mut bills, &divisions);
    let disclosures: Disclosures = store.get_json(DISCLOSURES_KEY).await?.unwrap_or_default();
    let mut parties = build_parties(&people, &reference);
    let keys: Vec<String> = parties
        .iter()
        .map(|p| format!("canonical/party-facts/{}.json", p.slug))
        .collect();
    let facts = store.get_json_many::<PartyFacts>(&keys).await?;
    for (party, facts) in parties.iter_mut().zip(facts) {
        party.facts = facts;
        if let Some(entry) = reference.get(&party.slug) {
            party.funding = party_funding(&entry.aec, &disclosures);
        }
    }
    attach_person_funding(&mut people, &slug_to_index, &disclosures);
    let states = load_state_parliaments(store, &reference).await?;
    let current_elections = latest_results(&electorates, &elections);

    write_bundle(
        store,
        BUNDLE_PEOPLE,
        &sorted_by(&people, |p| p.slug.clone()),
    )
    .await?;
    write_bundle(
        store,
        BUNDLE_PARTIES,
        &sorted_by(&parties, |p| p.slug.clone()),
    )
    .await?;
    write_bundle(
        store,
        BUNDLE_ELECTORATES,
        &sorted_by(&electorates, |e| e.slug.clone()),
    )
    .await?;
    let mut divisions_sorted = sorted_by(&divisions, |d| {
        format!("{}-{:0>4}-{}", d.date, d.number.to_string(), d.house)
    });
    divisions_sorted.reverse();
    write_bundle(store, BUNDLE_DIVISIONS, &divisions_sorted).await?;
    write_bundle(store, BUNDLE_BILLS, &sorted_by(&bills, |b| b.title.clone())).await?;
    write_bundle(
        store,
        BUNDLE_ELECTIONS,
        &sorted_by(&current_elections, |e| e.electorate_slug.clone()),
    )
    .await?;
    write_bundle(store, BUNDLE_STATES, &states).await?;

    let manifest = read_manifest(store).await?;
    let meta = Meta {
        generated_at: crate::now_iso(),
        sample: false,
        sources: manifest.sources,
    };
    store.put_json("bundles/meta.json", &meta).await?;

    store
        .put_json(
            "bundles/quick-search.json",
            &quick_search(&bills, &people, &electorates, &states),
        )
        .await?;

    println!(
        "derive: {} people ({} former), {} parties, {} electorates, {} divisions, {} bills, {} electorate results, {} state members in {} parliaments",
        people.len(),
        people.iter().filter(|p| p.is_former()).count(),
        parties.len(),
        electorates.len(),
        divisions.len(),
        bills.len(),
        current_elections.len(),
        states
            .iter()
            .flat_map(|s| &s.chambers)
            .map(|c| c.members.len())
            .sum::<usize>(),
        states.len()
    );
    Ok(())
}

/// Places each member in their electorate's state, and names each seat's
/// sitting member.
fn seat_members(people: &mut [Person], electorates: &mut [Electorate]) {
    let electorate_index: HashMap<String, usize> = electorates
        .iter()
        .enumerate()
        .map(|(i, e)| (e.slug.clone(), i))
        .collect();
    for person in people.iter_mut() {
        if let Some(slug) = &person.electorate {
            if let Some(&i) = electorate_index.get(slug) {
                person.state = Some(electorates[i].state);
                // Only whoever sits for the seat now is its member; a
                // predecessor keeps the electorate on their own record.
                if !person.is_former() {
                    electorates[i].member_slug = Some(person.slug.clone());
                }
            }
        }
    }
}

/// They Vote For You files every independent under one heading, so a vote is
/// marked against "their party's majority" when it was only against most other
/// independents. They have no party to leave, and no such marks.
fn clear_independents(divisions: &mut [Division], people: &[Person]) {
    let independents: HashSet<&str> = people
        .iter()
        .filter(|p| p.group_slug == "independent")
        .map(|p| p.slug.as_str())
        .collect();
    for vote in divisions.iter_mut().flat_map(|d| &mut d.votes) {
        if independents.contains(vote.person_slug.as_str()) {
            vote.against_group_majority = None;
        }
    }
}

/// Tells a division's context apart as a summary or a transcript, and gives
/// a transcript the note written for it.
async fn attach_division_context(
    store: &Store,
    divisions: &mut [Division],
    people: &[Person],
) -> Result<()> {
    let member_names: HashSet<String> = people.iter().map(|p| p.name.clone()).collect();
    for division in divisions.iter_mut() {
        if let Some(summary) = &division.summary {
            division.summary_kind = Some(if is_transcript(summary, &member_names) {
                SummaryKind::Transcript
            } else {
                SummaryKind::Summary
            });
        }
    }
    // Only a division whose context is a transcript has a note to read.
    let transcripts: Vec<usize> = (0..divisions.len())
        .filter(|&i| divisions[i].summary_kind == Some(SummaryKind::Transcript))
        .collect();
    let keys: Vec<String> = transcripts
        .iter()
        .map(|&i| ai_key(&divisions[i].id))
        .collect();
    for (i, ai) in transcripts
        .into_iter()
        .zip(store.get_json_many::<AiSummary>(&keys).await?)
    {
        if let Some(ai) = ai {
            divisions[i].ai_summary = Some(AiText {
                text: ai.text,
                model: ai.model,
                generated_at: ai.generated_at,
                source: None,
            });
        }
    }
    Ok(())
}

/// Gives each member their Handbook background, positions and committees.
async fn attach_person_records(store: &Store, people: &mut [Person]) -> Result<()> {
    let keys: Vec<String> = people
        .iter()
        .map(|p| format!("canonical/handbook/{}.json", p.slug))
        .collect();
    let profiles = store.get_json_many::<HandbookProfile>(&keys).await?;
    for (person, profile) in people.iter_mut().zip(profiles) {
        if let Some(profile) = profile {
            person.background = Some(profile.background);
            if !profile.positions.is_empty() {
                person.positions = Some(profile.positions);
            }
            person.committees = profile.committees.filter(|c| !c.is_empty());
        }
    }
    Ok(())
}

/// Gives each bill the Act it became and its written note, and links its
/// sponsors and movers to their pages.
async fn attach_bill_records(store: &Store, bills: &mut [Bill], people: &[Person]) -> Result<()> {
    let people_slugs: HashSet<String> = people.iter().map(|p| p.slug.clone()).collect();
    let phid_to_slug: HashMap<String, String> = people
        .iter()
        .filter_map(|p| {
            p.ids
                .aph
                .as_ref()
                .map(|phid| (phid.to_lowercase(), p.slug.clone()))
        })
        .collect();
    let acts: IndexMap<String, Act> = store.get_json(ACTS_KEY).await?.unwrap_or_default();
    let keys: Vec<String> = bills.iter().map(|b| bill_note_key(&b.id)).collect();
    let notes = store.get_json_many::<AiSummary>(&keys).await?;
    for (bill, note) in bills.iter_mut().zip(notes) {
        bill.act = acts.get(&bill.id.to_lowercase()).cloned();
        // Empty text records the model's judgement that the official summary
        // is already plain enough; no box renders for those. A note written
        // from the memorandum says so, wherever the bill now stands.
        if let Some(note) = note {
            if !note.text.is_empty() {
                bill.ai_summary = Some(AiText {
                    text: note.text,
                    model: note.model,
                    generated_at: note.generated_at,
                    source: note.source,
                });
            }
        }
        for raiser in bill.sponsors.iter_mut().chain(bill.movers.iter_mut()) {
            raiser.slug = raiser
                .phid
                .as_ref()
                .and_then(|phid| phid_to_slug.get(&phid.to_lowercase()).cloned())
                .or_else(|| {
                    let slug = slugify(&raiser.name);
                    people_slugs.contains(&slug).then_some(slug)
                });
        }
    }
    Ok(())
}

fn compute_vote_stats(people: &mut [Person], divisions: &[Division]) {
    struct Tally {
        voted: i64,
        against: i64,
    }
    let mut stats: HashMap<&str, Tally> = HashMap::new();
    for division in divisions {
        for vote in &division.votes {
            let s = stats.entry(&vote.person_slug).or_insert(Tally {
                voted: 0,
                against: 0,
            });
            s.voted += 1;
            if vote.against_group_majority == Some(true) {
                s.against += 1;
            }
        }
    }
    for person in people {
        // Only divisions held while the person sat: someone who arrived at a
        // by-election or left mid-term never had the chance to vote in the rest,
        // and counting those against them would misread the record.
        let eligible = divisions
            .iter()
            .filter(|d| d.house == person.house && person.served_on(&d.date))
            .count() as i64;
        if eligible == 0 {
            continue;
        }
        let s = stats.get(person.slug.as_str());
        person.stats = Some(PersonStats {
            divisions_eligible: eligible,
            divisions_voted: s.map(|s| s.voted).unwrap_or(0),
            against_group_majority: s.map(|s| s.against).unwrap_or(0),
        });
    }
}

fn link_bills(bills: &mut [Bill], divisions: &[Division]) {
    let by_id: HashMap<String, usize> = bills
        .iter()
        .enumerate()
        .map(|(i, b)| (b.id.clone(), i))
        .collect();
    for division in divisions {
        for bill_id in &division.bill_ids {
            if let Some(&i) = by_id.get(bill_id) {
                if !bills[i].division_ids.contains(&division.id) {
                    bills[i].division_ids.push(division.id.clone());
                }
            }
        }
    }
}

async fn write_bundle<T: Serialize>(store: &Store, file: &str, records: &[T]) -> Result<()> {
    let mut jsonl = String::new();
    for record in records {
        jsonl.push_str(&serde_json::to_string(record)?);
        jsonl.push('\n');
    }
    store
        .put_raw(&format!("bundles/{file}"), jsonl.as_bytes())
        .await
}

fn sorted_by<T: Clone>(items: &[T], key: impl Fn(&T) -> String) -> Vec<T> {
    let mut keyed: Vec<(String, T)> = items.iter().map(|i| (key(i), i.clone())).collect();
    keyed.sort_by(|a, b| js_compare(&a.0, &b.0));
    keyed.into_iter().map(|(_, i)| i).collect()
}

#[cfg(test)]
mod tests;

use super::*;

/// Each member's House and Senate contests, the newest event first.
pub(super) fn attach_elections(
    people: &mut [Person],
    slug_to_index: &HashMap<String, usize>,
    elections: &[ElectorateResult],
    senate: &[SenateResult],
) {
    // The share is worked out again here from the votes, over the formal
    // total, rather than copied: results stored before the ingest set the
    // informal ballots apart took every share over all ballots cast, and
    // this corrects them on the next derive without refetching the AEC.
    for result in elections {
        let formal = result.formal_votes() as f64;
        for candidate in result.first_prefs.iter().filter(|c| !c.is_informal()) {
            let Some(i) = find_candidate(people, slug_to_index, &[&candidate.name], result.state)
            else {
                continue;
            };
            let person = &mut people[i];
            person
                .elections
                .get_or_insert_with(Vec::new)
                .push(ElectionContest {
                    event: result.event_id.clone(),
                    event_name: result.event_name.clone(),
                    electorate_slug: result.electorate_slug.clone(),
                    electorate_name: result.electorate_name.clone(),
                    party: candidate.party.clone(),
                    votes: candidate.votes,
                    pct: pct_of(candidate.votes as f64, formal),
                    swing: candidate.swing,
                    elected: candidate.elected,
                    senate: None,
                });
        }
    }
    // Senate contests carry the whole group's share: the count is state-wide
    // and most votes are cast for the group, not the candidate.
    for result in senate {
        for group in &result.groups {
            for candidate in &group.candidates {
                let names: Vec<&str> = [Some(&candidate.name), candidate.short_name.as_ref()]
                    .into_iter()
                    .flatten()
                    .map(String::as_str)
                    .collect();
                let Some(i) = find_candidate(people, slug_to_index, &names, result.state) else {
                    continue;
                };
                if people[i].state != Some(result.state) {
                    continue;
                }
                people[i]
                    .elections
                    .get_or_insert_with(Vec::new)
                    .push(ElectionContest {
                        event: result.event_id.clone(),
                        event_name: result.event_name.clone(),
                        electorate_slug: String::new(),
                        electorate_name: result.state.as_str().to_string(),
                        party: candidate.party.clone(),
                        votes: group.votes,
                        pct: group.pct,
                        swing: None,
                        elected: candidate.elected_order.is_some(),
                        senate: Some(SenateSeat {
                            state: result.state,
                            vacancies: result.vacancies,
                            elected_order: candidate.elected_order,
                        }),
                    });
            }
        }
    }
    for person in people.iter_mut() {
        if let Some(elections) = &mut person.elections {
            elections.sort_by(|a, b| js_compare(&b.event, &a.event));
        }
    }
}

/// Gives each electorate its profile, boundary, results history and the year
/// it was established.
pub(super) async fn attach_electorate_records(
    store: &Store,
    electorates: &mut [Electorate],
    elections: &[ElectorateResult],
    people: &[Person],
) -> Result<()> {
    let handbook_electorates = store
        .get_json::<HandbookElectorates>(ELECTORATES_KEY)
        .await?
        .map(|h| h.electorates)
        .unwrap_or_default();
    let keys = |prefix: &str| -> Vec<String> {
        electorates
            .iter()
            .map(|e| format!("{prefix}{}.json", e.slug))
            .collect()
    };
    let profiles = store
        .get_json_many::<ElectorateProfile>(&keys("canonical/electorate-profiles/"))
        .await?;
    let boundaries = store
        .get_json_many::<Boundary>(&keys(crate::sources::boundaries::PREFIX))
        .await?;
    for ((electorate, profile), boundary) in electorates.iter_mut().zip(profiles).zip(boundaries) {
        if let Some(profile) = profile {
            electorate.profile = Some(profile.profile);
            electorate.enrolment = profile.enrolment;
        }
        electorate.boundary = boundary;
        let history: Vec<SeatResult> = newest_first(
            elections
                .iter()
                .filter(|r| r.electorate_slug == electorate.slug && r.state == electorate.state)
                .filter_map(|r| seat_result(r, people)),
        );
        electorate.history = (!history.is_empty()).then_some(history);
        // A name can be reused after a division is abolished, so only the
        // sitting division of that name in that state counts.
        electorate.established = handbook_electorates
            .iter()
            .find(|h| {
                h.ceased.is_none()
                    && h.state == electorate.state.as_str()
                    && slugify(&h.name) == electorate.slug
            })
            .and_then(|h| h.established.clone());
    }
    Ok(())
}

/// Each current electorate shows its own most recent contest, so a seat
/// decided at a by-election displays that result, not the older general.
pub(super) fn latest_results<'a>(
    electorates: &[Electorate],
    elections: &'a [ElectorateResult],
) -> Vec<&'a ElectorateResult> {
    let current_slugs: HashSet<&str> = electorates.iter().map(|e| e.slug.as_str()).collect();
    let mut latest_by_electorate: IndexMap<String, &ElectorateResult> = IndexMap::new();
    for result in elections {
        if !current_slugs.contains(result.electorate_slug.as_str()) {
            continue;
        }
        match latest_by_electorate.get(&result.electorate_slug) {
            Some(current) if result.event_id <= current.event_id => {}
            _ => {
                latest_by_electorate.insert(result.electorate_slug.clone(), result);
            }
        }
    }
    latest_by_electorate.values().copied().collect()
}

/// The member a ballot name belongs to. Twenty years of candidates hold
/// namesakes, so a match must sit in the contest's state. Failing the exact
/// name, one member with the same surname whose first name is the other's
/// short form ("Raff" on the roll as "Raffaele") is taken, and only one.
pub(super) fn find_candidate(
    people: &[Person],
    slug_to_index: &HashMap<String, usize>,
    names: &[&str],
    state: StateCode,
) -> Option<usize> {
    let in_state = |i: usize| people[i].state.is_none_or(|s| s == state);
    if let Some(&i) = names
        .iter()
        .find_map(|name| slug_to_index.get(&slugify(name)))
    {
        return in_state(i).then_some(i);
    }
    let split = |slug: String| -> Option<(String, String)> {
        let (first, rest) = slug.split_once('-')?;
        Some((first.to_string(), rest.to_string()))
    };
    let (first, rest) = split(slugify(names.first()?))?;
    let close: Vec<usize> = people
        .iter()
        .enumerate()
        .filter(|(i, p)| {
            in_state(*i)
                && p.state.is_some()
                && split(p.slug.clone()).is_some_and(|(pf, pr)| {
                    pr == rest
                        && pf.len().min(first.len()) >= 3
                        && (pf.starts_with(&first) || first.starts_with(&pf))
                })
        })
        .map(|(i, _)| i)
        .collect();
    match close.as_slice() {
        [only] => Some(*only),
        _ => None,
    }
}

/// Who took the seat at one event, with their two-candidate-preferred share
/// where the AEC published the count. The winner links to a profile only
/// when that member sat for the same state.
fn seat_result(result: &ElectorateResult, people: &[Person]) -> Option<SeatResult> {
    let winner = result
        .first_prefs
        .iter()
        .find(|c| c.elected && !c.is_informal())?;
    let tcp_total: i64 = result.tcp.iter().map(|c| c.votes).sum();
    let tcp_pct = result
        .tcp
        .iter()
        .find(|c| c.name == winner.name)
        .filter(|_| tcp_total > 0)
        .map(|c| pct_of(c.votes as f64, tcp_total as f64));
    let slug = slugify(&winner.name);
    let person_slug = people
        .iter()
        .any(|p| p.slug == slug && p.state.is_none_or(|s| s == result.state))
        .then_some(slug);
    Some(SeatResult {
        event: result.event_id.clone(),
        event_name: result.event_name.clone(),
        member: winner.name.clone(),
        party: winner.party.clone(),
        tcp_pct,
        person_slug,
    })
}

/// Seat results, the newest event first.
fn newest_first(results: impl Iterator<Item = SeatResult>) -> Vec<SeatResult> {
    let mut out: Vec<SeatResult> = results.collect();
    out.sort_by(|a, b| js_compare(&b.event, &a.event));
    out
}

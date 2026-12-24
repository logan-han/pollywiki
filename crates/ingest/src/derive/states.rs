use super::*;

/// The state and territory parliaments, from their stored rolls, photos and
/// bills.
pub(super) async fn load_state_parliaments(
    store: &Store,
    reference: &IndexMap<String, PartyReferenceEntry>,
) -> Result<Vec<StateParliament>> {
    let rolls = store
        .load_all::<StateRoll>(crate::sources::states::PREFIX)
        .await?;
    let keys: Vec<String> = rolls.iter().map(|r| photos_key(r.state)).collect();
    let state_photos: HashMap<StateCode, Vec<StatePhoto>> = rolls
        .iter()
        .zip(store.get_json_many(&keys).await?)
        .filter_map(|(roll, photos)| Some((roll.state, photos?)))
        .collect();
    let bill_rolls = store
        .load_all::<BillRoll>(crate::sources::states::bills::PREFIX)
        .await?;
    Ok(state_parliaments(
        &rolls,
        &state_photos,
        &bill_rolls,
        &crate::sources::states::reference(),
        reference,
    ))
}

/// Each parliament's roll joined to its fixed facts: the chambers in the
/// reference's order and size, members given page slugs unique within their
/// parliament, and their parties matched to the reference and counted.
pub(super) fn state_parliaments(
    rolls: &[StateRoll],
    photos: &HashMap<StateCode, Vec<StatePhoto>>,
    bill_rolls: &[BillRoll],
    states: &IndexMap<String, StateReferenceEntry>,
    parties: &IndexMap<String, PartyReferenceEntry>,
) -> Vec<StateParliament> {
    let mut out: Vec<StateParliament> = Vec::new();
    for roll in rolls {
        let Some(entry) = states.get(roll.state.as_str()) else {
            eprintln!("derive: no reference entry for {}, skipped", roll.state);
            continue;
        };
        if entry.unavailable.is_some() && entry.drop.is_none() {
            // A roll read before the lists became unreadable is out of date
            // by an unknown amount; the reason is shown instead.
            continue;
        }
        // Sitting members only, so a name is unique unless two members share
        // it; the second is told apart by seat, or by chamber if elected
        // state-wide.
        let mut taken: HashSet<String> = HashSet::new();
        let mut chambers: Vec<StateChamber> = Vec::new();
        for reference in &entry.chambers {
            let Some(listed) = roll.chambers.iter().find(|c| c.slug == reference.slug) else {
                eprintln!(
                    "derive: {} {} has no member list",
                    roll.state, reference.name
                );
                continue;
            };
            let members: Vec<StateMember> = listed
                .members
                .iter()
                .map(|m| {
                    let mut slug = slugify(&m.name);
                    if taken.contains(&slug) {
                        let extra = m.seat.as_deref().unwrap_or(&reference.slug);
                        slug = slugify(&format!("{} {extra}", m.name));
                    }
                    taken.insert(slug.clone());
                    StateMember {
                        slug,
                        name: m.name.clone(),
                        party: m.party.clone(),
                        party_slug: party_slug_for(&m.party, parties),
                        seat: m.seat.clone(),
                        since: m.since.clone(),
                        offices: m.offices.clone(),
                        profile: m.profile.clone(),
                        photo: photos
                            .get(&roll.state)
                            .and_then(|filed| {
                                filed
                                    .iter()
                                    .find(|p| p.chamber == reference.slug && p.name == m.name)
                            })
                            .map(|p| p.photo.clone()),
                    }
                })
                .collect();
            chambers.push(StateChamber {
                slug: reference.slug.clone(),
                name: reference.name.clone(),
                kind: reference.kind,
                seats: reference.seats,
                seat_label: reference.seat_label.clone(),
                source: listed.source.clone(),
                parties: state_seat_counts(&members, parties),
                members,
            });
        }
        let (bills, bills_source) = attach_bills(roll.state, bill_rolls, entry, &chambers);
        out.push(StateParliament {
            state: roll.state,
            name: entry.name.clone(),
            url: entry.url.clone(),
            leader_title: entry.leader_title.clone(),
            listed_at: Some(roll.listed_at.clone()),
            chambers,
            unavailable: None,
            hand_listed: entry.drop.as_ref().map(|d| d.note.clone()),
            houses: entry.chambers.len() as u8,
            bills,
            bills_source,
        });
    }
    // Every parliament has a place, read or not: one with no roll yet keeps
    // its name and website, and one that cannot be read says why.
    for (code, entry) in states {
        let Some(state) = StateCode::parse(code) else {
            continue;
        };
        if out.iter().any(|p| p.state == state) {
            continue;
        }
        // A parliament whose members cannot be read may still publish its
        // bills somewhere that can be.
        let (bills, bills_source) = attach_bills(state, bill_rolls, entry, &[]);
        out.push(StateParliament {
            state,
            name: entry.name.clone(),
            url: entry.url.clone(),
            leader_title: entry.leader_title.clone(),
            listed_at: None,
            chambers: Vec::new(),
            unavailable: entry.unavailable.clone(),
            hand_listed: None,
            houses: entry.chambers.len() as u8,
            bills,
            bills_source,
        });
    }
    out.sort_by_key(|p| STATES.iter().position(|code| *code == p.state.as_str()));
    out
}

/// A parliament's bills as the site shows them, with where they were read
/// from: each with a slug of its own, the kind of chamber it began in, and
/// its sponsor's page where they sit now, the most recently active first.
fn attach_bills(
    state: StateCode,
    bill_rolls: &[BillRoll],
    entry: &StateReferenceEntry,
    chambers: &[StateChamber],
) -> (Vec<StateBill>, Option<StateBillsSource>) {
    let Some(roll) = bill_rolls.iter().find(|r| r.state == state) else {
        return (Vec::new(), None);
    };
    let members: Vec<&StateMember> = chambers.iter().flat_map(|c| c.members.iter()).collect();
    let mut taken: HashSet<String> = HashSet::new();
    let mut bills: Vec<StateBill> = Vec::with_capacity(roll.bills.len());
    for b in &roll.bills {
        let base = slugify(&b.title);
        let mut slug = base.clone();
        if !taken.insert(slug.clone()) {
            slug = slugify(&format!(
                "{} {}",
                b.title,
                b.number.as_deref().unwrap_or("")
            ));
            let mut n = 2;
            while !taken.insert(slug.clone()) {
                slug = format!("{base}-{n}");
                n += 1;
            }
        }
        let origin_kind = b.origin.as_deref().and_then(|origin| {
            entry
                .chambers
                .iter()
                .find(|c| c.name.eq_ignore_ascii_case(origin))
                .map(|c| c.kind)
        });
        let sponsor_slug = b.sponsor.as_deref().and_then(|sponsor| {
            let wanted = slugify(&crate::sources::states::plain_name(sponsor));
            members
                .iter()
                .find(|m| slugify(&m.name) == wanted)
                .map(|m| m.slug.clone())
        });
        bills.push(StateBill {
            slug,
            title: b.title.clone(),
            number: b.number.clone(),
            origin: b.origin.clone(),
            origin_kind,
            sponsor: b.sponsor.clone(),
            sponsor_slug,
            kind: b.kind.clone(),
            status: b.status.clone(),
            stage: b.stage,
            stopped: b.stopped,
            timeline: b.timeline.clone(),
            source: b.source.clone(),
            text: b.text.clone(),
            explanatory: b.explanatory.clone(),
            act: b.act.clone(),
        });
    }
    bills.sort_by(|a, b| {
        b.latest()
            .map(|s| s.date.as_str())
            .cmp(&a.latest().map(|s| s.date.as_str()))
            .then_with(|| a.title.cmp(&b.title))
    });
    let source = StateBillsSource {
        name: roll.publisher.clone(),
        url: roll.source.clone(),
        listed_at: roll.listed_at.clone(),
    };
    (bills, Some(source))
}

/// Members per party in one chamber, the largest first and ties by name,
/// each named and coloured as the reference has it.
fn state_seat_counts(
    members: &[StateMember],
    parties: &IndexMap<String, PartyReferenceEntry>,
) -> Vec<StateSeatCount> {
    let mut counts: IndexMap<&str, StateSeatCount> = IndexMap::new();
    for m in members {
        let entry = parties.get(&m.party_slug);
        counts
            .entry(&m.party_slug)
            .or_insert_with(|| StateSeatCount {
                party_slug: m.party_slug.clone(),
                party: entry
                    .and_then(|e| e.name.clone())
                    .unwrap_or_else(|| m.party.clone()),
                code: entry.and_then(|e| e.code.clone()),
                colour: entry.and_then(|e| e.colour.clone()),
                seats: 0,
            })
            .seats += 1;
    }
    let mut out: Vec<StateSeatCount> = counts.into_values().collect();
    out.sort_by(|a, b| {
        b.seats
            .cmp(&a.seats)
            .then_with(|| js_compare(&a.party, &b.party))
    });
    out
}

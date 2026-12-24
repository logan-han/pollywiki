use super::*;

#[derive(Debug, Default, serde::Deserialize)]
pub(super) struct PartyReferenceEntry {
    pub(super) name: Option<String>,
    pub(super) code: Option<String>,
    pub(super) colour: Option<String>,
    /// The AEC party groups, or party names for parties with no group, whose
    /// disclosure returns are this group's.
    #[serde(default)]
    pub(super) aec: Vec<String>,
    /// Other names the state and territory parliaments list this party under,
    /// such as a state branch or a short form.
    #[serde(default)]
    pub(super) aliases: Vec<String>,
}

pub(super) fn party_reference() -> IndexMap<String, PartyReferenceEntry> {
    let path = crate::reference_path("parties.json");
    match std::fs::read_to_string(&path) {
        Ok(raw) => serde_json::from_str(&raw).unwrap_or_default(),
        Err(_) => {
            eprintln!("derive: data/reference/parties.json not found, using defaults");
            IndexMap::new()
        }
    }
}

/// The reference party a parliament's label stands for: the entry it names
/// or is an alias of, ignoring case, else a group of its own. Codes are not
/// matched: "LNP" is the Coalition federally and a party of its own in
/// Queensland.
pub(super) fn party_slug_for(
    label: &str,
    parties: &IndexMap<String, PartyReferenceEntry>,
) -> String {
    let wanted = label.trim().to_lowercase();
    parties
        .iter()
        .find(|(slug, entry)| {
            **slug == slugify(label)
                || entry
                    .name
                    .iter()
                    .chain(entry.aliases.iter())
                    .any(|name| name.to_lowercase() == wanted)
        })
        .map(|(slug, _)| slug.clone())
        .unwrap_or_else(|| slugify(label))
}

pub(super) fn build_parties(
    people: &[Person],
    reference: &IndexMap<String, PartyReferenceEntry>,
) -> Vec<Party> {
    let mut groups: IndexMap<String, Party> = IndexMap::new();
    // Seat counts describe the parliament as it stands, so former members are
    // left out; a group only they belonged to drops off with them.
    for person in people.iter().filter(|p| !p.is_former()) {
        let entry = groups.entry(person.group_slug.clone()).or_insert_with(|| {
            let default = PartyReferenceEntry::default();
            let reference_entry = reference.get(&person.group_slug).unwrap_or(&default);
            Party {
                slug: person.group_slug.clone(),
                name: reference_entry
                    .name
                    .clone()
                    .unwrap_or_else(|| person.group.clone()),
                code: reference_entry.code.clone(),
                colour: reference_entry.colour.clone(),
                seats: Some(PartySeats {
                    representatives: 0,
                    senate: 0,
                }),
                facts: None,
                funding: None,
            }
        });
        if let Some(seats) = &mut entry.seats {
            *seats.get_mut(person.house) += 1;
        }
    }
    groups.into_values().collect()
}

/// Puts each member with the party they sit with now. Wikidata gives the
/// group a member was elected with and is slow to learn that they left it;
/// They Vote For You follows the parliament's own lists, day by day. A label
/// it uses for an office rather than a party (the Speaker's, the President's)
/// matches no party and changes nothing.
pub(super) async fn settle_parties(
    store: &Store,
    people: &mut [Person],
    reference: &IndexMap<String, PartyReferenceEntry>,
) {
    // The list is another site's, kept raw, so one that changed shape costs
    // only this and never the run.
    let listed = store
        .get_json::<Vec<TvfyPersonSummary>>(PEOPLE_KEY)
        .await
        .unwrap_or_else(|err| {
            eprintln!("derive: members kept in the party Wikidata gives - {err:#}");
            None
        });
    let sits_with: HashMap<i64, String> = listed
        .unwrap_or_default()
        .into_iter()
        .map(|p| (p.id, p.latest_member.party))
        .collect();
    for person in people {
        let Some(label) = person.ids.tvfy.and_then(|id| sits_with.get(&id)) else {
            continue;
        };
        let slug = federal_group(label, reference);
        let Some(entry) = reference.get(&slug).filter(|_| slug != person.group_slug) else {
            continue;
        };
        println!(
            "derive: {} sits with {label}, not {}",
            person.name, person.group
        );
        person.group = entry.name.clone().unwrap_or_else(|| label.clone());
        person.group_slug = slug;
    }
}

/// The group a party's members sit in federally, where the Coalition's
/// parties sit as one.
fn federal_group(label: &str, reference: &IndexMap<String, PartyReferenceEntry>) -> String {
    let slug = party_slug_for(label, reference);
    match slug.as_str() {
        "liberal-party-of-australia"
        | "national-party-of-australia"
        | "liberal-national-party-of-queensland"
        | "liberal-national-party"
        | "national-party"
        | "country-liberal-party" => "liberal-national-coalition".to_string(),
        _ => slug,
    }
}

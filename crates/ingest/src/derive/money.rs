use super::*;

/// A party's returns: those lodged by its AEC party group, or under its own
/// name where the AEC groups it with nothing. Branches lodge separately and
/// pass money between themselves, so the returns are listed, never summed.
pub(super) fn party_funding(names: &[String], disclosures: &Disclosures) -> Option<PartyFunding> {
    let belongs = |r: &PartyReturnRow| match &r.group {
        Some(group) => names.contains(group),
        None => names.contains(&r.name),
    };
    let mut returns: Vec<&PartyReturnRow> = disclosures
        .party_returns
        .iter()
        .filter(|r| belongs(r))
        .collect();
    if returns.is_empty() {
        return None;
    }
    returns.sort_by(|a, b| b.year.cmp(&a.year).then(b.receipts.cmp(&a.receipts)));
    let latest = returns[0].year.clone();
    let recipients: HashSet<&str> = returns.iter().map(|r| r.name.as_str()).collect();
    let mut by_donor: IndexMap<&str, DonorTotal> = IndexMap::new();
    for d in disclosures
        .party_donations
        .iter()
        .filter(|d| d.year == latest && recipients.contains(d.recipient.as_str()))
    {
        let total = by_donor.entry(&d.donor).or_insert_with(|| DonorTotal {
            donor: d.donor.clone(),
            value: 0,
            gifts: 0,
        });
        total.value += d.value;
        total.gifts += 1;
    }
    let mut donations: Vec<DonorTotal> = by_donor.into_values().collect();
    donations.sort_by(|a, b| {
        b.value
            .cmp(&a.value)
            .then_with(|| js_compare(&a.donor, &b.donor))
    });
    Some(PartyFunding {
        returns: returns
            .into_iter()
            .map(|r| AnnualReturn {
                year: r.year.clone(),
                name: r.name.clone(),
                receipts: r.receipts,
                payments: r.payments,
                debts: r.debts,
            })
            .collect(),
        donations_year: (!donations.is_empty()).then_some(latest),
        donations,
    })
}

/// Honorifics and post-nominals the AEC keeps on a member's return name.
const STYLES: [&str; 22] = [
    "the",
    "hon",
    "dr",
    "mr",
    "mrs",
    "ms",
    "miss",
    "prof",
    "professor",
    "senator",
    "mp",
    "am",
    "ao",
    "ac",
    "oam",
    "csc",
    "psm",
    "apm",
    "kc",
    "qc",
    "sc",
    "mbe",
];

/// Members' own returns: annual returns matched on the name with its styles
/// removed, candidate returns as election history is, within the state.
pub(super) fn attach_person_funding(
    people: &mut [Person],
    slug_to_index: &HashMap<String, usize>,
    disclosures: &Disclosures,
) {
    for r in &disclosures.member_returns {
        let bare: Vec<&str> = r
            .name
            .split_whitespace()
            .filter(|w| !STYLES.contains(&w.trim_matches(['.', ',']).to_lowercase().as_str()))
            .collect();
        let Some(&i) = slug_to_index.get(&slugify(&bare.join(" "))) else {
            continue;
        };
        people[i]
            .funding
            .get_or_insert_with(Default::default)
            .annual
            .push(MemberFunding {
                year: r.year.clone(),
                donations: r.donations,
                donors: r.donors,
            });
    }
    for r in &disclosures.candidate_returns {
        let Some(state) = StateCode::parse(&r.state.to_uppercase()) else {
            continue;
        };
        let (surname, given) = r.name.split_once(',').unwrap_or((r.name.as_str(), ""));
        let first = given.split_whitespace().next().unwrap_or("");
        let names = [
            format!("{} {}", given.trim(), surname.trim()),
            format!("{first} {}", surname.trim()),
        ];
        let names: Vec<&str> = names.iter().map(String::as_str).collect();
        let Some(i) = find_candidate(people, slug_to_index, &names, state) else {
            continue;
        };
        people[i]
            .funding
            .get_or_insert_with(Default::default)
            .elections
            .push(CandidateFunding {
                event: tidy_event(&r.event),
                electorate: r.electorate.clone(),
                nil: r.nil,
                gifts: r.gifts,
                donors: r.donors,
                expenditure: r.expenditure,
            });
    }
    for person in people.iter_mut() {
        if let Some(funding) = &mut person.funding {
            funding.annual.sort_by(|a, b| b.year.cmp(&a.year));
        }
    }
}

/// The register writes "2022 Federal election" and "2025 Federal Election";
/// both read as the results do, "2025 federal election".
pub(super) fn tidy_event(event: &str) -> String {
    match event.to_lowercase().find("federal election") {
        Some(at) => format!("{}federal election", &event[..at]),
        None => event.to_string(),
    }
}

/// Each member's latest quarters of IPEA expenses, newest first. IPEA names
/// members as they are styled, so the match is on first name and surname,
/// then on surname and electorate for a member, or surname and state for a
/// senator, and only where one member fits.
pub(super) async fn attach_expenses(store: &Store, people: &mut [Person]) -> Result<()> {
    let mut quarters = store
        .load_all::<IpeaQuarter>(crate::sources::ipea::PREFIX)
        .await?;
    quarters.sort_by(|a, b| b.period.cmp(&a.period));
    for quarter in &quarters {
        for record in &quarter.parliamentarians {
            let Some(i) = expense_owner(people, record) else {
                continue;
            };
            let to_dollars = |cents: i64| JsNum(cents as f64 / 100.0);
            people[i]
                .expenses
                .get_or_insert_with(Vec::new)
                .push(ExpenseQuarter {
                    period: quarter.period.clone(),
                    label: quarter.label.clone(),
                    total: to_dollars(record.categories.iter().map(|(_, c)| c).sum()),
                    categories: record
                        .categories
                        .iter()
                        .map(|(category, cents)| ExpenseLine {
                            category: category.clone(),
                            amount: to_dollars(*cents),
                        })
                        .collect(),
                });
        }
    }
    Ok(())
}

fn expense_owner(people: &[Person], record: &IpeaParliamentarian) -> Option<usize> {
    let state = StateCode::parse(&record.state.to_uppercase());
    let in_state = |p: &Person| state.is_none() || p.state.is_none() || p.state == state;
    let surname = slugify(&record.surname);
    let exact = slugify(&format!("{} {}", record.first_name, record.surname));
    let only = |hits: Vec<usize>| match hits.as_slice() {
        [one] => Some(*one),
        _ => None,
    };
    let by = |keep: &dyn Fn(&Person) -> bool| -> Vec<usize> {
        people
            .iter()
            .enumerate()
            .filter(|(_, p)| keep(p))
            .map(|(i, _)| i)
            .collect()
    };
    let ends_with_surname = |p: &Person| p.slug.ends_with(&format!("-{surname}"));
    if let Some(i) = only(by(&|p: &Person| p.slug == exact && in_state(p))) {
        return Some(i);
    }
    if let Some(electorate) = &record.electorate {
        let electorate = slugify(electorate);
        if let Some(i) = only(by(&|p: &Person| {
            p.electorate.as_deref() == Some(electorate.as_str()) && ends_with_surname(p)
        })) {
            return Some(i);
        }
    }
    only(by(&|p: &Person| {
        p.house == House::Senate && state.is_some() && p.state == state && ends_with_surname(p)
    }))
}

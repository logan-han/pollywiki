use super::*;

/// The site's quick search: bills, members and electorates, then state
/// members and state bills.
pub(super) fn quick_search(
    bills: &[Bill],
    people: &[Person],
    electorates: &[Electorate],
    states: &[StateParliament],
) -> Vec<QuickSearchEntry> {
    let mut quick_search: Vec<QuickSearchEntry> = Vec::new();
    // Bills first: they are the most-searched entity, and the site's dropdown
    // groups by type anyway. The sitting parliament's lead, so a title an
    // earlier bill shares finds the current one first; an earlier bill is
    // labelled with its parliament. The sort is stable within a parliament.
    let current = bills.iter().map(|b| b.parliament).max().unwrap_or_default();
    let mut by_parliament: Vec<&Bill> = bills.iter().collect();
    by_parliament.sort_by_key(|b| std::cmp::Reverse(b.parliament));
    for b in by_parliament {
        quick_search.push(QuickSearchEntry {
            t: "bill".to_string(),
            slug: b.id.clone(),
            name: b.title.clone(),
            sub: if b.parliament == current {
                b.status.clone()
            } else {
                format!(
                    "{} Parliament \u{b7} {}",
                    pollywiki_schema::ordinal(b.parliament),
                    b.status
                )
            },
        });
    }
    for p in people {
        let seat = match p.house {
            House::Senate => format!(
                "Senator \u{b7} {}",
                p.state.map(|s| s.short()).unwrap_or("")
            ),
            House::Representatives => {
                format!("MP \u{b7} {}", title_from_slug(p.electorate.as_deref()))
            }
        };
        quick_search.push(QuickSearchEntry {
            t: "person".to_string(),
            slug: p.slug.clone(),
            name: p.name.clone(),
            sub: if p.is_former() {
                format!("Former {seat}")
            } else {
                seat
            },
        });
    }
    for e in electorates {
        quick_search.push(QuickSearchEntry {
            t: "electorate".to_string(),
            slug: e.slug.clone(),
            name: e.name.clone(),
            sub: format!("Electorate \u{b7} {}", e.state.short()),
        });
    }
    // State members last, keyed by their path under /states/, so a name
    // shared with a federal member lands on the right parliament.
    for parliament in states {
        for chamber in &parliament.chambers {
            let house = chamber.name.rsplit(' ').next().unwrap_or(&chamber.name);
            for m in &chamber.members {
                quick_search.push(QuickSearchEntry {
                    t: "state".to_string(),
                    slug: format!("{}/{}", parliament.state.as_str().to_lowercase(), m.slug),
                    name: m.name.clone(),
                    sub: match &m.seat {
                        Some(seat) => format!("{} {house} \u{b7} {seat}", parliament.state.short()),
                        None => format!("{} {house}", parliament.state.short()),
                    },
                });
            }
        }
    }
    // State bills after them, under each parliament's bills.
    for parliament in states {
        for bill in &parliament.bills {
            quick_search.push(QuickSearchEntry {
                t: "state-bill".to_string(),
                slug: format!(
                    "{}/bills/{}",
                    parliament.state.as_str().to_lowercase(),
                    bill.slug
                ),
                name: bill.title.clone(),
                sub: format!("{} bill \u{b7} {}", parliament.state.short(), bill.status),
            });
        }
    }
    quick_search
}

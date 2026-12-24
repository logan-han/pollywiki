use super::*;

pub fn home(data: &SiteData) -> Page {
    let mut body = String::new();
    body.push_str("<div class=\"masthead front\"><h1>What Australia's parliaments actually did.</h1><div class=\"standfirst\"><p class=\"lede\">Decisions that change people's lives should stay on the record. pollywiki keeps the record of all nine of Australia's parliaments, federal, state and territory: who sits in them and what they pass, and for federal parliament how every member voted, straight from official sources, with no commentary.</p><p class=\"tenets\">No scores \u{b7} No rankings \u{b7} Linked to source</p></div></div>");
    body.push_str(&parliament_ledger(data, "The nine parliaments", true));
    body.push_str(&activity(
        &latest_activity_everywhere(data),
        &latest_divisions_section(data, "Latest federal divisions"),
    ));

    let mut page = Page::new("pollywiki", None, "/", body);
    // The front page turns over with any parliament's bills.
    let newest_state_bill = data
        .states
        .iter()
        .flat_map(|p| p.bills.iter())
        .filter_map(|b| b.latest().map(|s| s.date.clone()))
        .max();
    page.lastmod = newest_division_date(data)
        .max(newest_bill_date(data))
        .max(newest_state_bill);
    page.jsonld = Some(jsonld_script(vec![serde_json::json!({
        "@context": "https://schema.org",
        "@type": "WebSite",
        "name": "pollywiki",
        "url": format!("{}/", data.site_url),
        "description": crate::layout::DEFAULT_DESCRIPTION,
        "inLanguage": "en-AU",
        "potentialAction": {
            "@type": "SearchAction",
            "target": {
                "@type": "EntryPoint",
                "urlTemplate": format!("{}/search/?q={{search_term_string}}", data.site_url),
            },
            "query-input": "required name=search_term_string",
        },
    })]));
    page
}

/// The federal parliament's own front page, laid out as each state's is.
pub fn federal_page(data: &SiteData) -> Page {
    let mut body = String::new();
    body.push_str("<div class=\"masthead\"><h1>Parliament of Australia</h1><p class=\"lede\">The federal parliament: who sits in the House of Representatives and the Senate, how every member voted, and what became law.</p></div>");
    // The facts boxed beside the composition; on a narrow screen, first.
    body.push_str("<div class=\"overview\"><div class=\"side-box\">");
    body.push_str(&table_scroll("Parliament facts"));
    body.push_str("<table class=\"facts\"><tbody>");
    if let Some(pm) = data.prime_minister() {
        body.push_str(&format!(
            "<tr><th class=\"label\" scope=\"row\">Prime Minister</th><td><a href=\"/people/{}/\">{}</a></td></tr>",
            pm.slug,
            esc(&pm.name)
        ));
    }
    body.push_str("<tr><th class=\"label\" scope=\"row\">Website</th><td><a href=\"https://www.aph.gov.au\">aph.gov.au</a></td></tr></tbody></table></div></div>");
    body.push_str("<div><h2>Composition of the 48th Parliament</h2>");
    body.push_str(&format!(
        "<p class=\"note\">{} sitting parliamentarians, grouped by parliamentary group.</p>",
        data.sitting().count()
    ));
    body.push_str(&seat_bar(data, House::Representatives));
    body.push_str(&seat_bar(data, House::Senate));
    body.push_str("</div></div>");
    body.push_str(&activity(
        &latest_bills_section(data, "Latest bill activity"),
        &latest_divisions_section(data, "Latest divisions"),
    ));

    const DESCRIPTION: &str = "The Parliament of Australia: who sits in the House of Representatives and the Senate, how every member voted, and what became law.";
    let mut page = Page::new(
        "Parliament of Australia",
        Some(DESCRIPTION.to_string()),
        "/federal/",
        body,
    );
    page.lastmod = newest_division_date(data).max(newest_bill_date(data));
    page.jsonld = Some(jsonld_script(vec![
        serde_json::json!({
            "@context": "https://schema.org",
            "@type": "GovernmentOrganization",
            "name": "Parliament of Australia",
            "url": format!("{}/federal/", data.site_url),
            "sameAs": "https://www.aph.gov.au",
            "areaServed": "Australia",
        }),
        breadcrumb(
            &data.site_url,
            &[("pollywiki", "/"), ("Parliament of Australia", "/federal/")],
        ),
    ]));
    page
}

/// Bill activity and the latest divisions side by side, the bills taking the
/// wider column; on a narrow screen the divisions follow the bills.
fn activity(bills: &str, divisions: &str) -> String {
    format!("<div class=\"latest\"><div>{bills}</div><div>{divisions}</div></div>")
}

/// The newest divisions, one row per matter: a contested bill can be put
/// ten times in a sitting day and would otherwise fill the list on its own.
/// The list sits in the narrow column, so each row stacks its title over
/// one line of figures.
fn latest_divisions_section(data: &SiteData, heading: &str) -> String {
    let mut out = format!(
        "<div class=\"section-head\"><h2>{heading}</h2><a href=\"/divisions/\">All divisions →</a></div>"
    );
    let latest = data.latest_series(8);
    if !latest.is_empty() {
        out.push_str("<ul class=\"ledger stacked\">");
        for series in &latest {
            out.push_str(&series_row(data, series));
        }
        out.push_str("</ul>");
    } else {
        out.push_str("<p class=\"note\">No division records loaded yet. Votes appear here once the They Vote For You sync runs.</p>");
    }
    out
}

/// The bills that moved most recently, newest step first. The sort is
/// stable, so bills with no timeline keep the bundle's order at the bottom.
fn latest_bills_section(data: &SiteData, heading: &str) -> String {
    let mut out = format!(
        "<div class=\"section-head\"><h2>{heading}</h2><a href=\"/bills/\">All bills →</a></div>"
    );
    let mut by_activity: Vec<&Bill> = data.bills.iter().collect();
    by_activity.sort_by(|a, b| newest_step_first(a, b));
    let recent: Vec<&Bill> = by_activity.into_iter().take(8).collect();
    if !recent.is_empty() {
        out.push_str("<ul class=\"bill-list activity\">");
        for b in recent {
            out.push_str(&bill_activity_row(b));
        }
        out.push_str("</ul>");
        out.push_str(BILL_DOTS_LEGEND);
    } else {
        out.push_str("<p class=\"note\">No bill records loaded yet.</p>");
    }
    out
}

/// The bills that moved most recently in any parliament, newest step first,
/// each tagged with its parliament: the tag links to that parliament's bills.
fn latest_activity_everywhere(data: &SiteData) -> String {
    struct Row {
        date: Option<String>,
        tag: String,
        title: String,
        dots: String,
        event: String,
    }
    let mut rows: Vec<Row> = Vec::new();
    for bill in &data.bills {
        let (_, event) = bill_event(bill);
        rows.push(Row {
            date: bill.latest().map(|s| s.date.clone()),
            tag: "<a class=\"jur\" href=\"/bills/\">Federal</a>".to_string(),
            title: format!("<a href=\"/bills/{}/\">{}</a>", bill.id, esc(&bill.title)),
            dots: bill_dots(bill),
            event,
        });
    }
    for parliament in &data.states {
        let short = parliament.state.short();
        for bill in &parliament.bills {
            let (_, event) = state_bill_event(bill);
            rows.push(Row {
                date: bill.latest().map(|s| s.date.clone()),
                tag: format!(
                    "<a class=\"jur\" href=\"{}\">{short}</a>",
                    state_bills_path(parliament.state)
                ),
                title: format!(
                    "<a href=\"{}\">{}</a>",
                    state_bill_path(parliament.state, &bill.slug),
                    esc(&bill.title)
                ),
                dots: state_bill_dots(bill, parliament.houses),
                event,
            });
        }
    }
    // Newest first; the sort is stable, so undated bills keep their order last.
    rows.sort_by(|a, b| b.date.cmp(&a.date));
    let mut out = String::from("<div class=\"section-head\"><h2>Latest bill activity</h2><a href=\"/bills/\">All bills \u{2192}</a></div>");
    if rows.is_empty() {
        out.push_str("<p class=\"note\">No bill records loaded yet.</p>");
        return out;
    }
    // Parliaments sit at different times of year, so a row from an earlier
    // year than the newest says which.
    let newest_year: String = rows[0]
        .date
        .as_deref()
        .map(|d| d.chars().take(4).collect())
        .unwrap_or_default();
    out.push_str("<ul class=\"bill-list activity everywhere\">");
    for row in rows.into_iter().take(10) {
        let when = match &row.date {
            Some(date) => format!(
                "<span class=\"when\"><time datetime=\"{}\">{}</time></span>",
                esc_attr(date),
                esc(&if date.starts_with(&newest_year) {
                    short_date(date)
                } else {
                    format_date(date)
                }),
            ),
            None => "<span class=\"when\"></span>".to_string(),
        };
        out.push_str(&format!(
            "<li>{when}{} <span class=\"what\">{} {}</span><span class=\"dots\">{}</span></li>",
            row.tag, row.title, row.event, row.dots
        ));
    }
    out.push_str("</ul>");
    out.push_str("<p class=\"note\">Dots show how far each bill has come: four stages in a parliament of two chambers, three in a parliament of one. Each parliament's own list has the rest.</p>");
    out
}

/// Australia's parliaments as a front page of tiles, federal first and then
/// the states and territories in the Style Manual's order, every tile laid
/// out alike: who leads its government, the house that government is formed
/// in by party, and the bills still before it. The bars share one width, so
/// the parliaments compare at a glance; the mark on each is a majority.
pub(super) fn parliament_ledger(data: &SiteData, heading: &str, with_federal: bool) -> String {
    struct Row {
        short: &'static str,
        name: &'static str,
        href: String,
        leader: Option<String>,
        house: Option<String>,
        seats: Option<String>,
        /// Why its members cannot be shown, when they cannot.
        unread: Option<String>,
        bills: Option<(usize, String)>,
    }
    let mut rows: Vec<Row> = Vec::new();
    if with_federal {
        let segments = federal_segments(data, House::Representatives);
        let total: i64 = segments.iter().map(|s| s.seats).sum();
        let pm = data.prime_minister();
        let governing = pm
            .and_then(|p| data.party_by_slug(&p.group_slug))
            .map(|party| {
                format!(
                    "{} {} of {total}",
                    party.code.as_deref().unwrap_or(&party.name),
                    party
                        .seats
                        .as_ref()
                        .map(|s| s.get(House::Representatives))
                        .unwrap_or(0)
                )
            });
        rows.push(Row {
            short: "Federal",
            name: "Parliament of Australia",
            href: "/federal/".to_string(),
            leader: pm.map(|p| format!("Prime Minister {}", p.name)),
            house: Some(mini_bar("House of Representatives", &segments, 0)),
            seats: governing,
            unread: None,
            bills: Some((
                data.bills
                    .iter()
                    .filter(|b| b.status.starts_with("Before"))
                    .count(),
                "/bills/".to_string(),
            )),
        });
    }
    for (short, name, href) in crate::layout::PARLIAMENTS.iter().skip(1) {
        let code = href.trim_matches('/').rsplit('/').next().unwrap_or("");
        let record = StateCode::parse(&code.to_uppercase()).and_then(|s| data.state_parliament(s));
        let mut row = Row {
            short,
            name,
            href: href.to_string(),
            leader: None,
            house: None,
            seats: None,
            unread: None,
            bills: None,
        };
        match record.filter(|p| !p.chambers.is_empty()) {
            Some(parliament) => {
                let lower = parliament
                    .chambers
                    .iter()
                    .find(|c| c.kind == ChamberKind::Lower)
                    .unwrap_or(&parliament.chambers[0]);
                row.leader = parliament
                    .leader()
                    .map(|(_, l)| format!("{} {}", parliament.leader_title, l.name));
                row.house = Some(mini_bar(
                    &lower.name,
                    &state_segments(data, lower),
                    lower.vacancies(),
                ));
                // The governing party's share of that house, or the largest
                // party's where no leader is listed.
                row.seats = parliament
                    .leader()
                    .and_then(|(_, l)| lower.parties.iter().find(|p| p.party_slug == l.party_slug))
                    .or_else(|| lower.parties.first())
                    .map(|party| {
                        format!(
                            "{} {} of {}",
                            party.code.as_deref().unwrap_or(&party.party),
                            party.seats,
                            lower.seats
                        )
                    });
            }
            None => {
                row.unread = Some(
                    record
                        .and_then(|p| p.unavailable.clone())
                        .unwrap_or_else(|| "Its member list has not been read yet.".to_string()),
                );
            }
        }
        if let Some(parliament) = record.filter(|p| !p.bills.is_empty()) {
            // Still before it: not yet through every chamber it has. A bill
            // that has passed and waits only on assent is no longer.
            let through = if parliament.houses == 1 { 2 } else { 3 };
            let open = parliament
                .bills
                .iter()
                .filter(|b| b.stage < through && !b.stopped)
                .count();
            row.bills = Some((open, state_bills_path(parliament.state)));
        }
        rows.push(row);
    }

    // The key to the bars sits with the heading, ahead of the tiles it reads.
    let mut out = format!(
        "<div class=\"parliaments\"><div class=\"section-head\"><h2>{}</h2><p class=\"key\">Seats by party in the house government is formed in \u{b7} tick marks a majority</p></div><ul role=\"list\">",
        esc(heading)
    );
    let label = |row: &Row| match row.short {
        "Federal" => row.short.to_string(),
        short => format!(
            "{short}<span class=\"visually-hidden\"> ({})</span>",
            row.name
        ),
    };
    let open_bills = |row: &Row| {
        row.bills.as_ref().map(|(open, href)| {
            format!(
                "<a class=\"open\" href=\"{href}\">{open} {} before it</a>",
                if *open == 1 { "bill" } else { "bills" }
            )
        })
    };
    let (unread, read): (Vec<&Row>, Vec<&Row>) = rows.iter().partition(|r| r.unread.is_some());
    for row in read {
        // The name's link covers the tile; the bills count is a link of its
        // own over it, to the parliament's bills.
        out.push_str(&format!(
            "<li><span class=\"head\"><a class=\"name\" href=\"{}\">{}</a> {}</span> <span class=\"leader\">{}</span> <span class=\"house\">{}</span> <span class=\"seats\">{}</span></li>",
            row.href,
            label(row),
            open_bills(row).unwrap_or_default(),
            esc(row.leader.as_deref().unwrap_or(row.name)),
            row.house.as_deref().unwrap_or(""),
            esc(row.seats.as_deref().unwrap_or("")),
        ));
    }
    // A parliament whose members cannot be read earns no tile. One small cell
    // at the end names them all and says why of each.
    if !unread.is_empty() {
        out.push_str("<li class=\"closed\"><h3>Not shown, and why</h3><dl>");
        for row in unread {
            out.push_str(&format!(
                "<dt><a href=\"{}\">{}</a></dt><dd>{} {}</dd>",
                row.href,
                label(row),
                esc(row.unread.as_deref().unwrap_or("")),
                open_bills(row).unwrap_or_default(),
            ));
        }
        out.push_str("</dl></li>");
    }
    out.push_str("</ul></div>");
    out
}

use super::*;

pub fn parties_index(data: &SiteData) -> Page {
    let mut body = String::new();
    body.push_str("<div class=\"masthead\"><h1>Parties</h1><p class=\"lede\">Parliamentary groups of the 48th Parliament. Grouping follows the official record; Coalition members sit as one parliamentary group.</p></div>");
    body.push_str(&table_scroll("Parties"));
    body.push_str("<table><thead><tr><th scope=\"col\">Group</th><th class=\"num\" scope=\"col\">House</th><th class=\"num\" scope=\"col\">Senate</th><th class=\"num\" scope=\"col\">Total</th></tr></thead><tbody>");
    for p in &data.parties {
        body.push_str(&format!(
            "<tr><td>{}</td><td class=\"num\">{}</td><td class=\"num\">{}</td><td class=\"num\">{}</td></tr>",
            group_chip(data, &p.slug, &p.name, true),
            p.seats.as_ref().map(|s| s.representatives).unwrap_or(0),
            p.seats.as_ref().map(|s| s.senate).unwrap_or(0),
            data::seat_total(p),
        ));
    }
    body.push_str("</tbody></table></div>");
    const DESCRIPTION: &str = "Parliamentary groups of the 48th Parliament and their seat counts.";
    let mut page = Page::new("Parties", Some(DESCRIPTION.to_string()), "/parties/", body);
    page.jsonld = Some(jsonld_script(vec![
        collection_page(
            &data.site_url,
            "Parties",
            DESCRIPTION,
            "/parties/",
            data.parties.len(),
        ),
        breadcrumb(
            &data.site_url,
            &[("pollywiki", "/"), ("Parties", "/parties/")],
        ),
    ]));
    page
}

// Every office is anchored to the start of the role, so a junior post named
// after one ("Assistant Minister to the Prime Minister") is not taken for the
// office itself. Whips alone match anywhere: the Handbook writes "Chief
// Government Whip", "Opposition Whip in the Senate" and so on.
static LEADERSHIP: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^(prime minister|deputy prime minister|leader|deputy leader|manager of (government|opposition) business|president of the senate|deputy president|speaker|deputy speaker)|whip").unwrap()
});

/// Whether a Handbook role belongs in a party's parliamentary leadership table.
pub(crate) fn is_leadership_role(role: &str) -> bool {
    LEADERSHIP.is_match(role)
}

pub fn party_page(data: &SiteData, party: &Party) -> Page {
    let members = data.members_of_party(&party.slug);
    let mut reps: Vec<&&Person> = members
        .iter()
        .filter(|m| m.house == House::Representatives)
        .collect();
    reps.sort_by(|a, b| pollywiki_schema::js_compare(&a.name, &b.name));
    let mut senators: Vec<&&Person> = members
        .iter()
        .filter(|m| m.house == House::Senate)
        .collect();
    senators.sort_by(|a, b| pollywiki_schema::js_compare(&a.name, &b.name));

    // Current parliamentary leadership roles held by this group's members,
    // straight from the Handbook position records.
    struct Leader<'b> {
        person: &'b Person,
        role: &'b str,
        from: Option<&'b str>,
    }
    let mut leadership: Vec<Leader> = Vec::new();
    for m in &members {
        for p in m.positions.as_deref().unwrap_or_default() {
            if p.to.is_none() && is_leadership_role(&p.role) {
                // The Handbook records one entry per ministry, so a continuing
                // role spans several. This table names the role, not the
                // ministry, so keep one row per person and role, dated from the
                // earliest of them.
                let existing = leadership
                    .iter_mut()
                    .find(|l| l.person.slug == m.slug && l.role == p.role);
                match existing {
                    Some(l) => {
                        if let Some(from) = p.from.as_deref() {
                            if l.from.is_none_or(|held| from < held) {
                                l.from = Some(from);
                            }
                        }
                    }
                    None => leadership.push(Leader {
                        person: m,
                        role: &p.role,
                        from: p.from.as_deref(),
                    }),
                }
            }
        }
    }
    leadership.sort_by(|a, b| {
        pollywiki_schema::js_compare(a.role, b.role)
            .then_with(|| pollywiki_schema::js_compare(&a.person.name, &b.person.name))
    });

    let reps_seats = party.seats.as_ref().map(|s| s.representatives).unwrap_or(0);
    let senate_seats = party.seats.as_ref().map(|s| s.senate).unwrap_or(0);

    let mut body = String::new();
    body.push_str(&record_article("Party", None));
    body.push_str(&format!(
        "<div class=\"masthead\"><h1 data-pagefind-meta=\"title\">{}</h1><p class=\"motto\">{} House {} · {} Senate {}</p></div>",
        group_chip(data, &party.slug, &party.name, false),
        reps_seats,
        if reps_seats == 1 { "seat" } else { "seats" },
        senate_seats,
        if senate_seats == 1 { "seat" } else { "seats" },
    ));

    if let Some(facts) = party
        .facts
        .as_ref()
        .filter(|f| f.website.is_some() || f.wikipedia.is_some())
    {
        body.push_str(&table_scroll("Party links"));
        body.push_str("<table class=\"facts\"><tbody>");
        if let Some(website) = &facts.website {
            body.push_str(&format!(
                "<tr><th class=\"label\" scope=\"row\">Website</th><td>{}</td></tr>",
                website_link(website)
            ));
        }
        if let Some(wikipedia) = &facts.wikipedia {
            let article = wikipedia
                .split_once("/wiki/")
                .map(|x| x.1)
                .map(data::decode_uri_component)
                .unwrap_or_else(|| "article".to_string())
                .replace('_', " ");
            body.push_str(&format!(
                "<tr><th class=\"label\" scope=\"row\">Wikipedia</th><td><a href=\"{}\">{}</a></td></tr>",
                esc_attr(wikipedia),
                esc(&article)
            ));
        }
        body.push_str("</tbody></table></div>");
    }

    if !leadership.is_empty() {
        body.push_str("<h2>Parliamentary leadership</h2>");
        body.push_str(&table_scroll("Parliamentary leadership"));
        body.push_str("<table><thead data-pagefind-ignore><tr><th scope=\"col\">Role</th><th scope=\"col\">Member</th><th class=\"num\" scope=\"col\">Since</th></tr></thead><tbody>");
        for l in &leadership {
            body.push_str(&format!(
                "<tr><td>{}</td><td><a href=\"/people/{}/\">{}</a></td>{}</tr>",
                esc(l.role),
                l.person.slug,
                esc(&l.person.name),
                // The Handbook leaves some start dates out. The cell says so,
                // with a dash to the eye and in words to a screen reader,
                // rather than sitting empty like a rendering fault.
                match l.from {
                    Some(from) => format!("<td class=\"num\">{}</td>", esc(&format_date(from))),
                    None => "<td class=\"num zero\"><span aria-hidden=\"true\">\u{2014}</span><span class=\"visually-hidden\">Not recorded</span></td>".to_string(),
                },
            ));
        }
        body.push_str("</tbody></table></div>");
    }

    if !reps.is_empty() {
        body.push_str("<h2>House of Representatives</h2><div class=\"person-grid\">");
        for p in &reps {
            body.push_str(&person_card(data, p));
        }
        body.push_str("</div>");
    }
    if !senators.is_empty() {
        body.push_str("<h2>Senate</h2><div class=\"person-grid\">");
        for p in &senators {
            body.push_str(&person_card(data, p));
        }
        body.push_str("</div>");
    }

    let state_seats = data.state_seats_of_party(&party.slug);
    if !state_seats.is_empty() {
        body.push_str("<h2 id=\"states\">State and territory parliaments</h2>");
        body.push_str(&table_scroll("State and territory seats"));
        body.push_str("<table><thead data-pagefind-ignore><tr><th scope=\"col\">Chamber</th><th class=\"num\" scope=\"col\">Seats</th><th class=\"num\" scope=\"col\">Of</th></tr></thead><tbody>");
        for (parliament, chamber, seats) in &state_seats {
            body.push_str(&format!(
                "<tr><td><a href=\"{}#{}\">{} {}</a></td><td class=\"num\">{seats}</td><td class=\"num\">{}</td></tr>",
                state_members_path(parliament.state),
                chamber.slug,
                parliament.state,
                esc(&chamber.name),
                chamber.seats
            ));
        }
        body.push_str("</tbody></table></div>");
        body.push_str("<p class=\"note\">Members each parliament lists under this party or its state branch. <a href=\"/states/\">Every state and territory parliament.</a></p>");
    }

    if let Some(funding) = party.funding.as_ref().filter(|f| !f.returns.is_empty()) {
        body.push_str("<h2 id=\"funding\">Funding disclosures</h2>");
        body.push_str(&table_scroll("Annual returns"));
        // One row group per financial year, headed by it, newest first.
        body.push_str("<table><thead data-pagefind-ignore><tr><th scope=\"col\">Return</th><th class=\"num\" scope=\"col\">Receipts</th><th class=\"num\" scope=\"col\">Payments</th><th class=\"num\" scope=\"col\">Debts</th></tr></thead>");
        for year in funding.returns.chunk_by(|a, b| a.year == b.year) {
            body.push_str(&format!(
                "<tbody><tr class=\"month\"><th colspan=\"4\" scope=\"rowgroup\">{}</th></tr>",
                esc(&year[0].year)
            ));
            for r in year {
                body.push_str(&format!(
                    "<tr><td>{}</td><td class=\"num\">{}</td><td class=\"num\">{}</td><td class=\"num\">{}</td></tr>",
                    esc(&r.name),
                    dollars(r.receipts as f64),
                    dollars(r.payments as f64),
                    dollars(r.debts as f64)
                ));
            }
            body.push_str("</tbody>");
        }
        body.push_str("</table></div>");
        if let (Some(year), false) = (&funding.donations_year, funding.donations.is_empty()) {
            let total: i64 = funding.donations.iter().map(|d| d.value).sum();
            let donors = funding.donations.len();
            body.push_str(&format!(
                "<details class=\"donations\"><summary>Donations itemised in {} returns: {} from {} donor{}</summary>",
                esc(year),
                dollars(total as f64),
                locale_int(donors as i64),
                if donors == 1 { "" } else { "s" }
            ));
            body.push_str(&table_scroll("Donations itemised"));
            body.push_str("<table><thead data-pagefind-ignore><tr><th scope=\"col\">Donor</th><th class=\"num\" scope=\"col\">Gifts</th><th class=\"num\" scope=\"col\">Value</th></tr></thead><tbody>");
            for d in &funding.donations {
                body.push_str(&format!(
                    "<tr><td>{}</td><td class=\"num\">{}</td><td class=\"num\">{}</td></tr>",
                    esc(&d.donor),
                    locale_int(d.gifts),
                    dollars(d.value as f64)
                ));
            }
            body.push_str("</tbody></table></div></details>");
        }
        body.push_str("<p class=\"note\">Annual returns as lodged with the AEC. A party's branches lodge their own and pass money between themselves, so the returns are listed, not added together. Only gifts above the disclosure threshold are itemised; donations are those the returns list as donations, summed by donor across the party's returns for the latest year. <a href=\"https://transparency.aec.gov.au\">AEC Transparency Register.</a></p>");
        body.push_str("<p class=\"attribution\">Funding disclosures © Commonwealth of Australia (AEC), CC BY 4.0.</p>");
    }
    body.push_str("</article>");

    let description = format!("{}: members in the 48th federal parliament.", party.name);
    let path = format!("/parties/{}/", party.slug);
    let mut page = Page::new(party.name.clone(), Some(description), path.clone(), body);
    page.jsonld = Some(jsonld_script(vec![breadcrumb(
        &data.site_url,
        &[
            ("pollywiki", "/"),
            ("Parties", "/parties/"),
            (&party.name, &path),
        ],
    )]));
    page
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The sample bundles carry no party facts, so the block that renders them
    /// is driven from a fixture: a website label with the scheme, the www and
    /// the trailing slash stripped, and a Wikipedia title decoded out of its
    /// URL.
    #[test]
    fn party_facts_render_a_readable_website_and_article_title() {
        let data = crate::data::SiteData::load(
            &std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../data/sample/bundles"),
            "https://pollywiki.test",
        )
        .expect("sample bundles load");

        let party: Party = serde_json::from_value(serde_json::json!({
            "slug": "example-party",
            "name": "Example Party",
            "facts": {
                "founded": "1901-05-08",
                "website": "https://www.example.org.au/",
                "wikipedia": "https://en.wikipedia.org/wiki/Example_Party_(Australia)",
            },
        }))
        .expect("party fixture");
        let html = party_page(&data, &party).body;
        assert!(
            html.contains("<a href=\"https://www.example.org.au/\">example.org.au</a>"),
            "the label drops the scheme, the www and the trailing slash: {html}"
        );
        assert!(
            html.contains(
                "<a href=\"https://en.wikipedia.org/wiki/Example_Party_(Australia)\">Example Party (Australia)</a>"
            ),
            "the article title is decoded and unescaped: {html}"
        );

        // A party with no facts at all renders no table.
        let bare: Party = serde_json::from_value(serde_json::json!({
            "slug": "example-party",
            "name": "Example Party",
        }))
        .expect("party fixture");
        assert!(!party_page(&data, &bare)
            .body
            .contains("table class=\"facts\""));
    }
}

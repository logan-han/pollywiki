use super::*;

static ELECTORATE_FILTER_JS: LazyLock<String> =
    LazyLock::new(|| filter_script(include_str!("../../assets/js/electorate-filter.js")));

pub fn electorates_index(data: &SiteData) -> Page {
    let mut sorted: Vec<&Electorate> = data.electorates.iter().collect();
    sorted.sort_by(|a, b| pollywiki_schema::js_compare(&a.name, &b.name));

    let mut body = String::new();
    body.push_str("<div class=\"masthead\"><h1>Electorates</h1><p class=\"lede\">");
    body.push_str(&format!(
        "{} House of Representatives seats.",
        data.electorates.len()
    ));
    body.push_str("</p></div>");
    body.push_str("<div class=\"filter-bar\"><input type=\"search\" id=\"electorate-filter\" placeholder=\"Filter by name, state or member\" enterkeyhint=\"done\" aria-label=\"Filter electorates\"></div>");
    body.push_str(&filter_feedback("No electorates match these filters."));
    body.push_str(&table_scroll("Electorates"));
    body.push_str("<table id=\"electorate-table\"><thead><tr><th scope=\"col\">Electorate</th><th scope=\"col\">State</th><th scope=\"col\">Member</th></tr></thead><tbody>");
    for e in sorted {
        let member = e
            .member_slug
            .as_deref()
            .and_then(|slug| data.person_by_slug(slug));
        body.push_str(&format!(
            "<tr data-text=\"{}\"><td><a href=\"/electorates/{}/\">{}</a></td><td>{}</td><td>{}</td></tr>",
            esc_attr(
                &format!(
                    "{} {} {} {}",
                    e.name,
                    e.state,
                    state_name(e.state.as_str()).unwrap_or(""),
                    member.map(|m| m.name.as_str()).unwrap_or("")
                )
                .to_lowercase()
            ),
            e.slug,
            esc(&e.name),
            e.state.short(),
            match member {
                Some(m) => format!("<a href=\"/people/{}/\">{}</a>", m.slug, esc(&m.name)),
                None => String::new(),
            },
        ));
    }
    body.push_str("</tbody></table></div>");

    const DESCRIPTION: &str = "All 150 federal electorates and their members.";
    let mut page = Page::new(
        "Electorates",
        Some(DESCRIPTION.to_string()),
        "/electorates/",
        body,
    );
    page.page_script = Some(ELECTORATE_FILTER_JS.as_str());
    page.jsonld = Some(jsonld_script(vec![
        collection_page(
            &data.site_url,
            "Electorates",
            DESCRIPTION,
            "/electorates/",
            data.electorates.len(),
        ),
        breadcrumb(
            &data.site_url,
            &[("pollywiki", "/"), ("Electorates", "/electorates/")],
        ),
    ]));
    page
}

/// Both result tables on an electorate page open with one head and one set
/// of columns, so the deciding count and the first preferences under it
/// read down the same grid.
const RESULT_HEAD: &str = "<colgroup><col class=\"cand\"><col class=\"party\"><col class=\"votes\"><col class=\"pct\"><col class=\"swing\"></colgroup><thead data-pagefind-ignore><tr><th scope=\"col\">Candidate</th><th scope=\"col\">Party</th><th class=\"num\" scope=\"col\">Votes</th><th class=\"num\" scope=\"col\">%</th><th class=\"num\" scope=\"col\">Swing</th></tr></thead>";

/// One candidate in a result table, at the share the caller worked out.
fn result_row(c: &CandidateResult, share: f64) -> String {
    format!(
        "<tr><td>{}{}</td><td>{}</td><td class=\"num\">{}</td><td class=\"num\">{}</td><td class=\"num\">{}</td></tr>",
        esc(&c.name),
        if c.elected { " ✓" } else { "" },
        esc(&c.party),
        locale_int(c.votes),
        to_fixed(share, 2),
        signed(c.swing),
    )
}

pub fn electorate_page(data: &SiteData, electorate: &Electorate) -> Page {
    let member = electorate
        .member_slug
        .as_deref()
        .and_then(|slug| data.person_by_slug(slug));
    let result = data.election_for_electorate(&electorate.slug);
    let tcp = result.map(|r| r.tcp.as_slice()).unwrap_or(&[]);
    let tcp_total: i64 = tcp.iter().map(|c| c.votes).sum();

    let mut body = String::new();
    body.push_str(&record_article("Electorate", None));
    body.push_str(&format!(
        "<div class=\"masthead\"><h1 data-pagefind-meta=\"title\">{}</h1><p class=\"motto\">Federal electorate · {}</p></div>",
        esc(&electorate.name),
        esc(state_name(electorate.state.as_str()).unwrap_or(electorate.state.as_str())),
    ));

    let profile = electorate.profile.as_ref();
    if let Some(derivation) = profile.and_then(|p| p.name_derivation.as_deref()) {
        body.push_str(&format!("<p class=\"lede\">{}</p>", esc(derivation)));
    }
    if let Some(location) = profile.and_then(|p| p.location.as_deref()) {
        body.push_str(&format!(
            "<p class=\"note covers\"><strong>Covers:</strong> {}</p>",
            esc(location)
        ));
    }
    if let Some(map) = &electorate.boundary {
        body.push_str(&format!(
            "<figure class=\"boundary-map\"><svg viewBox=\"{}\" role=\"img\" aria-labelledby=\"map-title\"><title id=\"map-title\">Map of {} and the divisions around it</title><g class=\"neighbours\">",
            esc_attr(&map.view_box),
            esc(&electorate.name)
        ));
        for n in &map.neighbours {
            body.push_str(&format!("<path d=\"{}\"/>", esc_attr(&n.path)));
        }
        body.push_str(&format!(
            "</g><path class=\"division\" d=\"{}\"/><g class=\"labels\" aria-hidden=\"true\">",
            esc_attr(&map.path)
        ));
        for n in &map.neighbours {
            if let Some((x, y)) = n.label {
                body.push_str(&format!(
                    "<text x=\"{x}\" y=\"{y}\">{}</text>",
                    esc(&n.name)
                ));
            }
        }
        body.push_str(&format!(
            "</g></svg><figcaption>Boundary as the ABS approximates it ({}), © Commonwealth of Australia (ABS), CC BY 4.0. The AEC's own maps show the legal boundary.</figcaption></figure>",
            esc(&map.set)
        ));
    }
    if profile.is_some() || electorate.enrolment.is_some() || electorate.established.is_some() {
        body.push_str(&table_scroll("Electorate profile"));
        body.push_str("<table class=\"facts\"><tbody>");
        if let Some(enrolment) = electorate.enrolment {
            body.push_str(&format!(
                "<tr><th class=\"label\" scope=\"row\">Enrolled voters</th><td>{}</td></tr>",
                locale_int(enrolment)
            ));
        }
        if let Some(area) = profile.and_then(|p| p.area.as_deref()) {
            body.push_str(&format!(
                "<tr><th class=\"label\" scope=\"row\">Area</th><td>{}</td></tr>",
                esc(area)
            ));
        }
        if let Some(demographic) = profile.and_then(|p| p.demographic.as_deref()) {
            body.push_str(&format!(
                "<tr><th class=\"label\" scope=\"row\">Demographic rating</th><td>{}</td></tr>",
                esc(demographic)
            ));
        }
        if let Some(established) = &electorate.established {
            body.push_str(&format!(
                "<tr><th class=\"label\" scope=\"row\">Established</th><td>{}</td></tr>",
                esc(&format_date(established))
            ));
        }
        if let Some(first) = profile.and_then(|p| p.first_contested.as_deref()) {
            body.push_str(&format!(
                "<tr><th class=\"label\" scope=\"row\">Name first used</th><td>{}</td></tr>",
                esc(first)
            ));
        }
        if let Some(gazetted) = profile.and_then(|p| p.gazetted.as_deref()) {
            body.push_str(&format!(
                "<tr><th class=\"label\" scope=\"row\">Boundary gazetted</th><td>{}</td></tr>",
                esc(gazetted)
            ));
        }
        body.push_str("</tbody></table></div>");
    }

    if let Some(member) = member {
        body.push_str("<h2>Current member</h2><div class=\"current-member\">");
        body.push_str(&person_card(data, member));
        body.push_str("</div>");
    }

    if let Some(result) = result {
        if tcp.len() == 2 {
            let heading = format!("{}: two-candidate preferred", result.event_name);
            body.push_str(&format!("<h2>{}</h2>", esc(&heading)));
            body.push_str(&table_scroll(&heading));
            body.push_str(&format!("<table class=\"results\">{RESULT_HEAD}<tbody>"));
            for c in tcp {
                body.push_str(&result_row(c, share(c.votes, tcp_total)));
            }
            body.push_str("</tbody></table></div>");
        }
        if result.first_prefs.iter().any(|c| !c.is_informal()) {
            // Each share is worked out from the votes over the formal total,
            // as the AEC does, so a result stored with the informal ballots
            // counted in still reads right. The informal ballots are no
            // candidate's: they close the table, as a share of every ballot
            // cast, beside the AEC's swing in informality.
            let formal = result.formal_votes();
            let heading = format!("{}: first preferences", result.event_name);
            body.push_str(&format!("<h2>{}</h2>", esc(&heading)));
            body.push_str(&table_scroll(&heading));
            body.push_str(&format!("<table class=\"results\">{RESULT_HEAD}<tbody>"));
            for c in result.first_prefs.iter().filter(|c| !c.is_informal()) {
                body.push_str(&result_row(c, share(c.votes, formal)));
            }
            body.push_str("</tbody>");
            let informal = result.informal();
            if let Some(informal) = informal {
                body.push_str(&format!(
                    "<tfoot><tr><td colspan=\"2\">Informal ballots</td><td class=\"num\">{}</td><td class=\"num\">{}</td><td class=\"num\">{}</td></tr></tfoot>",
                    locale_int(informal.votes),
                    to_fixed(share(informal.votes, formal + informal.votes), 2),
                    signed(informal.swing),
                ));
            }
            body.push_str("</table></div>");
            if informal.is_some() {
                body.push_str("<p class=\"note\">Candidate percentages are of formal votes; the informal share is of all ballots cast.</p>");
            }
        }
    }

    if let Some(history) = electorate.history.as_deref().filter(|h| !h.is_empty()) {
        body.push_str("<h2 id=\"past-results\">Results at each election</h2>");
        body.push_str(&table_scroll("Results at each election"));
        body.push_str("<table><thead data-pagefind-ignore><tr><th scope=\"col\">Election</th><th scope=\"col\">Elected</th><th scope=\"col\">Party</th><th class=\"num\" scope=\"col\">Two-candidate %</th></tr></thead><tbody>");
        for h in history {
            let member = match &h.person_slug {
                Some(slug) => format!("<a href=\"/people/{slug}/\">{}</a>", esc(&h.member)),
                None => esc(&h.member),
            };
            body.push_str(&format!(
                "<tr><td>{}</td><td>{}</td><td>{}</td><td class=\"num\">{}</td></tr>",
                esc(&h.event_name),
                member,
                esc(&h.party),
                h.tcp_pct.map(|p| to_fixed(p.0, 2)).unwrap_or_default(),
            ));
        }
        body.push_str("</tbody></table></div><p class=\"note\">Every contest for a division of this name since 2004, each on the boundaries in force at the time. The two-candidate figure is the winner's share of the final count.</p>");
    }

    body.push_str(&format!(
        "<p class=\"attribution\">Election figures and profile © Commonwealth of Australia (AEC), CC BY 4.0.{} ✓ marks the elected candidate.</p>",
        if electorate.established.is_some() {
            " Date established from the Parliamentary Handbook."
        } else {
            ""
        }
    ));
    body.push_str("</article>");

    let title = format!("{} ({})", electorate.name, electorate.state.short());
    let description = format!(
        "Federal electorate of {}, {}: member and election results.",
        electorate.name,
        state_name(electorate.state.as_str()).unwrap_or("undefined")
    );
    let path = format!("/electorates/{}/", electorate.slug);
    let mut page = Page::new(title, Some(description), path.clone(), body);
    page.jsonld = Some(jsonld_script(vec![breadcrumb(
        &data.site_url,
        &[
            ("pollywiki", "/"),
            ("Electorates", "/electorates/"),
            (&electorate.name, &path),
        ],
    )]));
    page
}

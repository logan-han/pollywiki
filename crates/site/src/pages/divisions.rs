use super::*;

static DIVISION_FILTER_JS: LazyLock<String> =
    LazyLock::new(|| filter_script(include_str!("../../assets/js/division-filter.js")));

pub fn divisions_index(data: &SiteData) -> Page {
    let mut body = String::new();
    body.push_str("<div class=\"masthead\"><h1>Divisions</h1><p class=\"lede\">");
    body.push_str(&format!(
        "A division is a formally recorded vote. {} recorded in the 48th Parliament so far, newest first.",
        data.divisions.len()
    ));
    body.push_str("</p></div>");
    body.push_str("<div class=\"filter-bar\"><span class=\"segmented\" id=\"division-house\" role=\"group\" aria-label=\"Filter by chamber\"><button aria-pressed=\"true\" data-house=\"\">Both chambers</button><button aria-pressed=\"false\" data-house=\"representatives\">House</button><button aria-pressed=\"false\" data-house=\"senate\">Senate</button></span><input type=\"search\" id=\"division-filter-text\" placeholder=\"Filter by division name\" enterkeyhint=\"done\" aria-label=\"Filter divisions\"></div>");
    body.push_str(&filter_feedback("No divisions match these filters."));
    if !data.divisions.is_empty() {
        // One entry per matter a chamber divided on in a sitting day, as on
        // home: a bill put fifteen times in a day reads as one story rather
        // than fifteen lines told apart only by their tallies. Series sit
        // where their newest division does, so each month is already one
        // run, and its divider counts divisions, not entries.
        let all = data.latest_series(usize::MAX);
        let months: Vec<(&str, &[data::DivisionSeries])> = all
            .chunk_by(|a, b| month_key(a.date) == month_key(b.date))
            .map(|run| (month_key(run[0].date), run))
            .collect();
        let counts: Vec<(&str, usize)> = months
            .iter()
            .map(|(month, entries)| (*month, entries.iter().map(|s| s.divisions.len()).sum()))
            .collect();
        body.push_str(&month_jump(&counts, "division"));
        body.push_str("<ul class=\"ledger\" id=\"division-list\">");
        for ((month, entries), (_, count)) in months.iter().zip(&counts) {
            body.push_str(&ledger_month(month, *count, "division"));
            for series in *entries {
                body.push_str(&series_row_in_month(data, series));
            }
        }
        body.push_str("</ul>");
    } else {
        body.push_str("<p class=\"note\">No division records loaded yet. They appear once the They Vote For You sync runs.</p>");
    }
    const DESCRIPTION: &str =
        "Recorded votes of the Australian House of Representatives and Senate.";
    let mut page = Page::new(
        "Divisions",
        Some(DESCRIPTION.to_string()),
        "/divisions/",
        body,
    );
    page.lastmod = newest_division_date(data);
    page.page_script = Some(DIVISION_FILTER_JS.as_str());
    page.jsonld = Some(jsonld_script(vec![
        collection_page(
            &data.site_url,
            "Divisions",
            DESCRIPTION,
            "/divisions/",
            data.divisions.len(),
        ),
        breadcrumb(
            &data.site_url,
            &[("pollywiki", "/"), ("Divisions", "/divisions/")],
        ),
    ]));
    page
}

pub fn division_page(data: &SiteData, division: &Division) -> Page {
    let breakdown = data.group_breakdown(division);
    let ayes: Vec<_> = division
        .votes
        .iter()
        .filter(|v| v.vote == Vote::Aye)
        .collect();
    let noes: Vec<_> = division
        .votes
        .iter()
        .filter(|v| v.vote == Vote::No)
        .collect();
    let related: Vec<&Bill> = division
        .bill_ids
        .iter()
        .filter_map(|id| data.bill_by_id(id))
        .collect();
    let procedure = procedure_for(&division.name);
    let sitting_day = data.sitting_day(division);
    // The markdown renderer escapes raw HTML, so the output is safe to inline.
    let summary_html = match (&division.summary, division.summary_kind) {
        (Some(summary), kind) if kind != Some(SummaryKind::Transcript) => {
            Some(markdown::to_html(summary))
        }
        _ => None,
    };
    // A vote can name someone the register has no page for: a member who
    // arrived too recently for Wikidata to have recorded the seat. The record
    // carries their name, so it renders as plain text rather than as a link
    // into nothing.
    let voter = |v: &pollywiki_schema::VoteCast| -> String {
        match data.person_by_slug(&v.person_slug) {
            Some(person) => format!(
                "<a href=\"/people/{}/\">{}</a>",
                person.slug,
                esc(&person.name)
            ),
            None => esc(&data.voter_name(v)),
        }
    };

    // The record's head, then the tables that support it beside the body: on
    // a narrow screen they follow the result, ahead of the context.
    let mut body = String::new();
    body.push_str(&record_article("Division", Some(division.house)));
    body.push_str("<div class=\"record\"><div class=\"record-head\"><div class=\"meta-row\"><span class=\"ids\">");
    body.push_str(&format!(
        "<span class=\"chip {}\">{}</span>",
        match division.house {
            House::Senate => "senate",
            House::Representatives => "house",
        },
        full_chamber(division.house)
    ));
    body.push_str(&format!(
        " Division {} <span>{}</span>",
        division.number,
        esc(&format_date(&division.date))
    ));
    body.push_str("</span></div>");
    body.push_str(&format!(
        "<h1 class=\"{}\" data-pagefind-meta=\"title\">{}</h1>",
        title_tier(&division.name),
        esc(&division.name)
    ));
    body.push_str(&format!(
        "<div class=\"result-line {}\"><strong>{}</strong> <span class=\"figures\">{} aye · {} no</span>{}</div></div>",
        match division.result {
            pollywiki_schema::DivisionResult::Passed => "carried",
            pollywiki_schema::DivisionResult::Rejected => "negatived",
        },
        result_word(division.result),
        division.ayes,
        division.noes,
        vote_bar(division.ayes, division.noes, true),
    ));

    body.push_str("<div class=\"record-side\"><div class=\"side-box\"><h2>By party</h2>");
    body.push_str(&table_scroll("By party"));
    body.push_str("<table><thead data-pagefind-ignore><tr><th scope=\"col\">Party</th><th class=\"num\" scope=\"col\">Aye</th><th class=\"num\" scope=\"col\">No</th></tr></thead><tbody>");
    for row in &breakdown {
        body.push_str(&format!(
            "<tr><td>{}</td><td class=\"{}\">{}</td><td class=\"{}\">{}</td></tr>",
            group_chip(
                data,
                row.party.map(|p| p.slug.as_str()).unwrap_or(""),
                &row.group,
                true
            ),
            if row.aye == 0 { "num zero" } else { "num" },
            row.aye,
            if row.no == 0 { "num zero" } else { "num" },
            row.no,
        ));
    }
    body.push_str("</tbody></table></div></div>");
    if !related.is_empty() {
        body.push_str(&format!(
            "<div class=\"side-box\"><h2>Related bill{}</h2><ul class=\"related\">",
            if related.len() == 1 { "" } else { "s" }
        ));
        for bill in &related {
            body.push_str(&format!(
                "<li><a href=\"/bills/{}/\">{}</a> {} <span class=\"status\">{}</span></li>",
                bill.id,
                esc(&bill.title),
                bill_dots(bill),
                esc(&bill_progress_line(bill)),
            ));
        }
        body.push_str("</ul></div>");
    }
    body.push_str("</div><div class=\"record-body\">");

    let tvfy_link = division
        .links
        .tvfy
        .as_deref()
        .unwrap_or("https://theyvoteforyou.org.au");
    if let Some(html) = &summary_html {
        body.push_str("<aside class=\"context-box\"><div class=\"context-top\" data-pagefind-ignore><span class=\"context-head\">What this vote was about</span></div><div class=\"context-body\">");
        body.push_str(html);
        body.push_str(&format!(
            "</div><div class=\"context-credit\">Context written by <a href=\"{}\">They Vote For You</a> volunteers (ODbL), reproduced unchanged.</div></aside>",
            esc_attr(tvfy_link)
        ));
    }

    if let Some(ai) = &division.ai_summary {
        body.push_str("<aside class=\"context-box\"><div class=\"context-top\" data-pagefind-ignore><span class=\"context-head\">What this vote was about</span><span class=\"ai-tag\">AI-generated</span></div><div class=\"context-body\"><p>");
        body.push_str(&data.link_bill_titles(&ai.text));
        body.push_str(&format!(
            "</p></div><div class=\"context-credit\">Written by AI from the <a href=\"{}\">official record</a>; may contain errors — the record is authoritative. <a href=\"/about/methodology/\">How this works.</a></div></aside>",
            esc_attr(tvfy_link)
        ));
    }

    if let Some(procedure) = procedure {
        body.push_str(&format!(
            "<p class=\"procedure-note\"><strong>{}:</strong> {}</p>",
            esc(procedure.label),
            esc(procedure.text)
        ));
    }

    // Every name, grouped as the By party table counts them and in its order,
    // so a party's split reads straight off the list. The groups nest: a
    // group's label heads its own list and is never counted as a voter.
    body.push_str("<h2>Every vote</h2>");
    if division
        .votes
        .iter()
        .any(|v| v.against_group_majority == Some(true))
    {
        body.push_str("<p class=\"note\">\u{201c}Crossed\u{201d} marks a vote against the majority of the member's own party in this division.</p>");
    }
    body.push_str("<div class=\"vote-columns\">");
    // Each column heads its own list, so a screen reader can jump past up to
    // 150 aye votes straight to the noes.
    for (label, list) in [("AYE", &ayes), ("NO", &noes)] {
        body.push_str(&format!(
            "<div><h3 class=\"col-head\">{label} ({})</h3><ul>",
            list.len()
        ));
        for (row, votes) in data.votes_by_group(&breakdown, list) {
            // The chip gives the party's code, or its name where it has none,
            // and the count of names under it.
            let chip = group_chip_labelled(
                data,
                &row.slug,
                row.party
                    .map(|p| p.code.as_deref().unwrap_or(&p.name))
                    .unwrap_or(&row.group),
                &format!(" <span class=\"n\">{}</span>", votes.len()),
                false,
            );
            body.push_str(&format!("<li class=\"vote-group\">{chip}<ul>"));
            for v in votes {
                body.push_str(&format!(
                    "<li>{}{}</li>",
                    voter(v),
                    if v.against_group_majority == Some(true) {
                        "<span class=\"note\"> ·\u{a0}crossed</span>"
                    } else {
                        ""
                    },
                ));
            }
            body.push_str("</ul></li>");
        }
        body.push_str("</ul></div>");
    }
    body.push_str("</div></div></div>");

    // Below the record and as wide as the page, so the titles keep to a line.
    if sitting_day.len() > 1 {
        body.push_str(&format!(
            "<h2>Divisions this sitting day</h2><p class=\"note\">Every division the {} held that day, in order; the one on this page is marked.</p><ul class=\"ledger one-chamber\">",
            chamber_word(division.house)
        ));
        for d in &sitting_day {
            body.push_str(&sitting_day_row(d, d.id == division.id));
        }
        body.push_str("</ul>");
    }
    body.push_str("</article>");

    // The page's sources. What "crossed" means is said beside the list that
    // uses the word, not down here.
    let mut sources = Vec::new();
    if let Some(tvfy) = &division.links.tvfy {
        sources.push(format!(
            "Record via <a href=\"{}\">They Vote For You</a> (ODbL).",
            esc_attr(tvfy)
        ));
    }
    if let Some(hansard) = &division.links.hansard {
        sources.push(format!(
            "Official transcript: <a href=\"{}\">Hansard</a>.",
            esc_attr(hansard)
        ));
    }
    let footer_note = (!sources.is_empty())
        .then(|| format!("<p class=\"attribution\">{}</p>", sources.join(" ")));

    let description = format!(
        "Division in the {}, {}: {} ayes, {} noes.",
        full_chamber(division.house),
        format_date(&division.date),
        division.ayes,
        division.noes
    );
    let path = division_path(division);
    let mut page = Page::new(division.name.clone(), Some(description), path.clone(), body);
    page.footer_note = footer_note;
    page.og_type = "article";
    page.lastmod = Some(division.date.clone());
    page.jsonld = Some(jsonld_script(vec![breadcrumb(
        &data.site_url,
        &[
            ("pollywiki", "/"),
            ("Divisions", "/divisions/"),
            (&division.name, &path),
        ],
    )]));
    page
}

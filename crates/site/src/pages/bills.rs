use super::*;

pub fn bills_index(data: &SiteData) -> Page {
    bills_ledger(data, data.current_parliament())
}

/// One parliament's bills, newest step first under month dividers: the bills
/// index for the parliament sitting, and a page of its own for each earlier
/// one. A row of links joins them.
pub fn bills_ledger(data: &SiteData, parliament: i64) -> Page {
    let current = parliament == data.current_parliament();
    let bills: Vec<&Bill> = data
        .bills
        .iter()
        .filter(|b| b.parliament == parliament)
        .collect();
    let name = format!("{} Parliament", data::ordinal(parliament));
    let path = data.parliament_bills_path(parliament);
    let title = if current {
        "Bills".to_string()
    } else {
        format!("Bills of the {name}")
    };

    let mut body = String::new();
    body.push_str(&format!(
        "<div class=\"masthead\"><h1>{}</h1><p class=\"lede\">",
        esc(&title)
    ));
    // An earlier parliament is dated by the first and last steps its bills took.
    let years: Vec<&str> = bills
        .iter()
        .flat_map(|b| b.timeline.iter())
        .filter_map(|step| step.date.get(..4))
        .collect();
    let span = match (years.iter().min(), years.iter().max()) {
        (Some(first), Some(last)) if !current && first != last => {
            format!(", {first} to {last}")
        }
        _ => String::new(),
    };
    body.push_str(&format!(
        "{} {} of the {name}{span}, from the official APH record, most recent step first.",
        bills.len(),
        if bills.len() == 1 { "bill" } else { "bills" }
    ));
    body.push_str("</p>");
    let earlier = data.earlier_parliaments();
    if !earlier.is_empty() {
        let links: Vec<String> = std::iter::once(data.current_parliament())
            .chain(earlier)
            .map(|p| {
                let label = data::ordinal(p);
                if p == parliament {
                    format!(
                        "<a aria-current=\"page\" href=\"{}\">{label}</a>",
                        data.parliament_bills_path(p)
                    )
                } else {
                    format!("<a href=\"{}\">{label}</a>", data.parliament_bills_path(p))
                }
            })
            .collect();
        body.push_str(&format!(
            "<nav class=\"parliament-nav\" aria-label=\"Bills by parliament\"><span class=\"label\">Parliament</span> {}</nav>",
            links.join(" ")
        ));
    }
    body.push_str("</div>");
    // A closed parliament has no bills before it, so it offers no such filter.
    let open_pill = if current {
        "<button aria-pressed=\"false\" data-status=\"open\">Before parliament</button>"
    } else {
        ""
    };
    body.push_str(&format!("<div class=\"filter-bar\"><span class=\"pills\" id=\"bill-status\" role=\"group\" aria-label=\"Filter by status\"><button aria-pressed=\"true\" data-status=\"\">All</button>{open_pill}<button aria-pressed=\"false\" data-status=\"act\">Act</button><button aria-pressed=\"false\" data-status=\"other\">Other</button></span><input type=\"search\" id=\"bill-filter\" placeholder=\"Filter by title or portfolio\" enterkeyhint=\"done\" aria-label=\"Filter bills\"></div>"));
    body.push_str(&filter_feedback("No bills match these filters."));
    if !bills.is_empty() {
        // The bundle arrives alphabetically, so the ledger order is built here.
        // The sort is stable, which keeps that alphabetical order inside a
        // month and among any bills the APH record has yet to date.
        let mut by_activity: Vec<&Bill> = bills.clone();
        by_activity.sort_by(|a, b| newest_step_first(a, b));
        // Sorted newest first, so each month is one run.
        let months: Vec<(&str, &[&Bill])> = by_activity
            .chunk_by(|a, b| bill_month(a.latest()) == bill_month(b.latest()))
            .map(|run| (bill_month(run[0].latest()), run))
            .collect();
        body.push_str(&bill_rows_by_month(&months, BILL_DOTS_LEGEND, |b| {
            bill_row(b)
        }));
    } else {
        body.push_str("<p class=\"note\">No bill records loaded yet. They appear once the APH bills sync runs.</p>");
    }
    let description = if current {
        "Bills before the Australian federal parliament and their progress.".to_string()
    } else {
        format!("Bills of the {name} of Australia and how far each went.")
    };
    let mut page = Page::new(title.clone(), Some(description.clone()), path.clone(), body);
    page.lastmod = bills
        .iter()
        .filter_map(|b| b.latest().map(|s| s.date.clone()))
        .max();
    page.page_script = Some(BILL_FILTER_JS.as_str());
    let mut crumbs: Vec<(&str, &str)> = vec![("pollywiki", "/"), ("Bills", "/bills/")];
    if !current {
        crumbs.push((&name, &path));
    }
    page.jsonld = Some(jsonld_script(vec![
        collection_page(&data.site_url, &title, &description, &path, bills.len()),
        breadcrumb(&data.site_url, &crumbs),
    ]));
    page
}

static LEADING_AND_SPACE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^and ").unwrap());

static SUMMARY_SPLIT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r";\s+").unwrap());

/// The chamber a timeline step names, from the "(Chamber)" the ingest
/// writes after it. Steps outside either chamber, such as assent, name none.
fn step_chamber(event: &str) -> Option<House> {
    if event.ends_with(" (Senate)") {
        Some(House::Senate)
    } else if event.ends_with(" (House of Representatives)") {
        Some(House::Representatives)
    } else {
        None
    }
}

/// A bill's progress as the chamber phases it passed through: each run of
/// steps in one chamber is its own row group, headed by the chamber, and
/// its steps drop the chamber they would otherwise repeat. A run of steps
/// that names no chamber gets a group with no header, so a heading never
/// claims assent, or a step off the Notice Paper, for a chamber the record
/// does not name.
fn progress_phases(bill: &Bill) -> String {
    let mut out = String::new();
    for run in bill
        .timeline
        .chunk_by(|a, b| step_chamber(&a.event) == step_chamber(&b.event))
    {
        out.push_str("<tbody>");
        if let Some(house) = step_chamber(&run[0].event) {
            out.push_str(&format!(
                "<tr class=\"phase\"><th colspan=\"2\" scope=\"rowgroup\">{}</th></tr>",
                chamber_chip(house)
            ));
        }
        for step in run {
            out.push_str(&format!(
                "<tr><td class=\"date\">{}</td><td>{}</td></tr>",
                esc(&format_date(&step.date)),
                esc(event_description(&step.event))
            ));
        }
        out.push_str("</tbody>");
    }
    out
}

/// What a division on a bill's page is called there. Under the bill's own
/// heading, a division on this bill alone reads as its stage. A division
/// that names other bills too, as a cognate debate's does, keeps its whole
/// name: the stage alone would hide what else the vote decided.
fn bill_division_label<'d>(bill: &Bill, division: &'d Division) -> &'d str {
    match (
        data::division_matter(&division.name).strip_prefix("Bills \u{2014} "),
        data::division_stage(&division.name),
    ) {
        (Some(matter), Some(stage)) if matter == bill.title => stage,
        _ => &division.name,
    }
}

/// A bill's supporting tables, each boxed beside the page's body: the Act it
/// became, with the Register's own credit, and its progress.
fn bill_side(bill: &Bill) -> String {
    let mut side = String::new();
    if let Some(act) = &bill.act {
        side.push_str("<div class=\"side-box\"><h2 id=\"act\">Became law</h2>");
        side.push_str(&table_scroll("Became law"));
        side.push_str("<table class=\"facts\"><tbody>");
        side.push_str(&format!(
            "<tr><th class=\"label\" scope=\"row\">Act</th><td><a href=\"https://www.legislation.gov.au/{}/asmade/text\">{}</a></td></tr>",
            esc_attr(&act.id),
            esc(&act.name)
        ));
        if let (Some(number), Some(year)) = (act.number, act.year) {
            side.push_str(&format!(
                "<tr><th class=\"label\" scope=\"row\">Number</th><td>No. {number}, {year}</td></tr>"
            ));
        }
        if let Some(assent) = &act.assent {
            side.push_str(&format!(
                "<tr><th class=\"label\" scope=\"row\">Assent</th><td>{}</td></tr>",
                esc(&format_date(assent))
            ));
        }
        side.push_str(&format!(
            "<tr><th class=\"label\" scope=\"row\">Status</th><td>{}</td></tr>",
            esc(&register_status(&act.status))
        ));
        side.push_str("</tbody></table></div>");
        if act.status != "InForce" {
            side.push_str("<p class=\"note\">The status is the Register's own. An amending Act is spent once its amendments take effect; the changes live on in the Acts it amended.</p>");
        }
        // The Register's licence asks for this wording, dated by the sync.
        side.push_str("<p class=\"attribution\">Sourced from the Federal Register of Legislation<span data-fresh=\"register\"></span>. For the latest information on Australian Government law please go to <a href=\"https://www.legislation.gov.au\">https://www.legislation.gov.au</a>.</p></div>");
    }

    if !bill.timeline.is_empty() {
        side.push_str("<div class=\"side-box\"><h2>Progress</h2>");
        side.push_str(&table_scroll("Progress"));
        side.push_str("<table class=\"progress\"><thead data-pagefind-ignore><tr><th scope=\"col\">Date</th><th scope=\"col\">Step</th></tr></thead>");
        side.push_str(&progress_phases(bill));
        side.push_str("</table></div></div>");
    }
    if side.is_empty() {
        side
    } else {
        format!("<div class=\"record-side\">{side}</div>")
    }
}

/// Where APH has yet to write a bill's summary, the page says so in the
/// summary's place and points at the documents that explain the bill, so it
/// is never left with nothing on what the bill does.
fn no_summary_lede(bill: &Bill) -> String {
    let em = bill.links.em.as_deref().map(|url| {
        format!(
            "<a href=\"{}\">explanatory memorandum</a> tabled with it",
            esc_attr(url)
        )
    });
    let digest = bill.links.digest.as_deref().map(|url| {
        format!(
            "Parliamentary Library's <a href=\"{}\">Bills Digest</a>",
            esc_attr(url)
        )
    });
    let pointer = match (em, digest) {
        (Some(em), Some(digest)) => format!(" The {em} and the {digest} explain what it does."),
        (Some(em), None) => format!(" The {em} explains what it does."),
        (None, Some(digest)) => format!(" The {digest} explains what it does."),
        (None, None) => String::new(),
    };
    format!(
        "<div class=\"lede bill-summary\"><p>The official bill homepage has no summary of this bill yet.{pointer}</p></div>"
    )
}

/// What a link preview says of a bill, in the order a reader wants it: what
/// it does, where it stands, what kind of bill it is. The official summary
/// says what it does where APH has written one; otherwise the note on the
/// page does, labelled as the AI's as it is there.
fn bill_preview(bill: &Bill) -> String {
    let what = match (&bill.summary, &bill.ai_summary) {
        (Some(summary), _) if !summary.trim().is_empty() => {
            format!("{} ", clip(summary.trim(), 200))
        }
        (_, Some(ai)) => format!("AI summary: {} ", clip(ai.text.trim(), 180)),
        _ => String::new(),
    };
    let when = bill
        .latest()
        .map(|step| format!(", last step {}", format_date(&step.date)))
        .unwrap_or_default();
    let kind = match (&bill.bill_type, &bill.portfolio) {
        (Some(kind), Some(portfolio)) => format!("{kind} bill, {portfolio} portfolio"),
        (Some(kind), None) if kind.ends_with(" bill") => kind.clone(),
        (Some(kind), None) => format!("{kind} bill"),
        (None, _) => "Federal bill".to_string(),
    };
    format!(
        "{what}Status: {}{when}. {kind}, {} Parliament.",
        bill_progress_line(bill),
        data::ordinal(bill.parliament)
    )
}

pub fn bill_page(data: &SiteData, bill: &Bill) -> Page {
    let related: Vec<&Division> = bill
        .division_ids
        .iter()
        .filter_map(|id| data.division_by_id(id))
        .collect();

    // Official summaries are semicolon-delimited lists of amendments. Multi-act
    // bills nest items under act headings; single-act bills render as a flat
    // list when long enough to be unreadable as a paragraph.
    let summary_groups = bill.summary.as_deref().and_then(parse_bill_summary);
    let summary_parts: Vec<&str> = SUMMARY_SPLIT
        .split(bill.summary.as_deref().unwrap_or(""))
        .filter(|s| !s.trim().is_empty())
        .collect();
    let summary_as_list = summary_groups.is_none() && summary_parts.len() >= 4;
    let lead_colon = summary_parts
        .first()
        .and_then(|p| p.rfind(": "))
        .map(|i| i as isize)
        .unwrap_or(-1);
    let summary_lead = summary_parts.first().map(|p| {
        if lead_colon > 0 {
            &p[..(lead_colon as usize + 1)]
        } else {
            *p
        }
    });
    let summary_items: Vec<String> = if summary_as_list {
        let mut items: Vec<String> = Vec::new();
        if lead_colon > 0 {
            if let Some(first) = summary_parts.first() {
                items.push(first[(lead_colon as usize + 2)..].to_string());
            }
        }
        items.extend(summary_parts.iter().skip(1).map(|p| p.to_string()));
        items
            .into_iter()
            .map(|part| LEADING_AND_SPACE.replace(&part, "").into_owned())
            .collect()
    } else {
        Vec::new()
    };

    let mut body = String::new();
    body.push_str(&record_article("Bill", Some(bill.chamber)));
    body.push_str("<div class=\"record\"><div class=\"record-head\"><div class=\"meta-row\"><span class=\"ids\">");
    body.push_str(&chamber_chip(bill.chamber));
    body.push(' ');
    body.push_str(&esc(&bill.id));
    body.push_str(
        "</span> <span class=\"status\"><span class=\"label\">Status</span> <span class=\"value\">",
    );
    body.push_str(&esc(&bill.status));
    body.push_str("</span>");
    body.push_str(&bill_dots(bill));
    body.push_str("</span></div>");
    body.push_str(&format!(
        "<h1 class=\"{}\" data-pagefind-meta=\"title\">{}</h1>",
        title_tier(&bill.title),
        esc(&bill.title)
    ));

    // Every bill names its parliament, which links to that parliament's bills.
    {
        body.push_str(&format!(
            "<div class=\"meta-line\"><span><a href=\"{}\">{} Parliament</a></span>",
            data.parliament_bills_path(bill.parliament),
            data::ordinal(bill.parliament)
        ));
        if let Some(t) = &bill.bill_type {
            body.push_str(&format!(" <span>{}</span>", esc(t)));
        }
        if let Some(portfolio) = &bill.portfolio {
            body.push_str(&format!(
                " <span><strong>Portfolio:</strong> {}</span>",
                esc(portfolio)
            ));
        }
        let raiser_links = |raisers: &[pollywiki_schema::BillRaiser]| -> String {
            raisers
                .iter()
                .enumerate()
                .map(|(i, r)| {
                    let name = match &r.slug {
                        Some(slug) => format!("<a href=\"/people/{slug}/\">{}</a>", esc(&r.name)),
                        None => esc(&r.name),
                    };
                    if i > 0 {
                        format!(", {name}")
                    } else {
                        name
                    }
                })
                .collect()
        };
        if !bill.sponsors.is_empty() {
            body.push_str(&format!(
                " <span><strong>Sponsor{}:</strong> {}</span>",
                if bill.sponsors.len() > 1 { "s" } else { "" },
                raiser_links(&bill.sponsors)
            ));
        } else if !bill.movers.is_empty() {
            body.push_str(&format!(
                " <span><strong>Introduced by</strong> {}</span>",
                raiser_links(&bill.movers)
            ));
        }
        body.push_str("</div>");
    }
    body.push_str("</div>");
    body.push_str(&bill_side(bill));
    body.push_str("<div class=\"record-body\">");

    if bill.summary.is_some() {
        if let Some(groups) = &summary_groups {
            body.push_str("<div class=\"lede bill-summary\"><p>Amends:</p>");
            for group in groups {
                body.push_str(&format!("<div class=\"act\"><p>{}</p>", esc(&group.acts)));
                if !group.items.is_empty() {
                    body.push_str("<ul>");
                    for item in &group.items {
                        body.push_str(&format!("<li>{}</li>", esc(item)));
                    }
                    body.push_str("</ul>");
                }
                body.push_str("</div>");
            }
            body.push_str("<p class=\"note\">Summary from the official bill homepage.</p></div>");
        } else if !summary_as_list {
            body.push_str(&format!(
                "<div class=\"lede bill-summary\"><p>{}</p><p class=\"note\">Summary from the official bill homepage.</p></div>",
                esc(bill.summary.as_deref().unwrap_or(""))
            ));
        } else {
            body.push_str("<div class=\"lede bill-summary\"><p>");
            body.push_str(&esc(summary_lead.unwrap_or("")));
            body.push_str("</p><ul>");
            for part in &summary_items {
                body.push_str(&format!("<li>{}</li>", esc(part)));
            }
            body.push_str(
                "</ul><p class=\"note\">Summary from the official bill homepage.</p></div>",
            );
        }
    } else {
        body.push_str(&no_summary_lede(bill));
    }

    if let Some(ai) = &bill.ai_summary {
        // The credit names the official text the note was written from.
        let grounding = match ai.source {
            Some(NoteSource::Memorandum) => "Written by AI from the bill's explanatory memorandum while the official summary is unpublished; it says what the bill would do, not why.",
            None => "Written by AI to explain the official summary in plain terms; specifics come from that summary only.",
        };
        body.push_str(&format!(
            "<aside class=\"context-box\"><div class=\"context-top\" data-pagefind-ignore><span class=\"context-head\">What this bill is about</span><span class=\"ai-tag\">AI-generated</span></div><div class=\"context-body\"><p>{}</p></div><div class=\"context-credit\">{grounding} May contain errors — the record is authoritative. <a href=\"/about/methodology/\">How this works.</a></div></aside>",
            esc(&ai.text)
        ));
    }

    if !related.is_empty() {
        body.push_str("<h2>Divisions on this bill</h2><ul class=\"ledger\">");
        for d in &related {
            body.push_str(&ledger_row_labelled(d, bill_division_label(bill, d)));
        }
        body.push_str("</ul>");
    }

    let documents: Vec<String> = [
        (&bill.links.text, "Text of the bill"),
        (&bill.links.em, "Explanatory memorandum"),
        (&bill.links.digest, "Bills Digest"),
    ]
    .into_iter()
    .filter_map(|(url, label)| {
        url.as_deref()
            .map(|url| format!("<li><a href=\"{}\">{label}</a></li>", esc_attr(url)))
    })
    .collect();
    if !documents.is_empty() {
        body.push_str("<h2>Documents</h2><ul class=\"doc-links\">");
        body.push_str(&documents.concat());
        body.push_str("</ul>");
    }

    body.push_str("<p class=\"attribution\">");
    match &bill.links.aph {
        Some(aph) => {
            body.push_str(&format!(
                "Official record: <a href=\"{}\">bill homepage at aph.gov.au</a>",
                esc_attr(aph)
            ));
            if let Some(parlinfo) = &bill.links.parlinfo {
                body.push_str(&format!(
                    ", <a href=\"{}\">full text and documents on ParlInfo</a>",
                    esc_attr(parlinfo)
                ));
            }
            body.push('.');
        }
        None => body.push_str("Source: Parliament of Australia."),
    }
    body.push_str("</p></div></div></article>");

    let description = bill_preview(bill);
    let path = format!("/bills/{}/", bill.id);
    let mut legislation = serde_json::json!({
        "@context": "https://schema.org",
        "@type": "Legislation",
        "name": bill.title,
        "legislationStatus": bill.status,
        "url": bill
            .links
            .aph
            .clone()
            .unwrap_or_else(|| format!("{}{path}", data.site_url)),
    });
    if let Some(bill_type) = &bill.bill_type {
        legislation["legislationType"] = serde_json::json!(bill_type);
    }
    let mut page = Page::new(bill.title.clone(), Some(description), path.clone(), body);
    page.og_type = "article";
    page.lastmod = bill.latest().map(|step| step.date.clone());
    let parliament_name = format!("{} Parliament", data::ordinal(bill.parliament));
    let parliament_path = data.parliament_bills_path(bill.parliament);
    let mut crumbs: Vec<(&str, &str)> = vec![("pollywiki", "/"), ("Bills", "/bills/")];
    if bill.parliament != data.current_parliament() {
        crumbs.push((&parliament_name, &parliament_path));
    }
    crumbs.push((&bill.title, &path));
    page.jsonld = Some(jsonld_script(vec![
        legislation,
        breadcrumb(&data.site_url, &crumbs),
    ]));
    page
}

/// How far a bill has come, in the dots key's words, then its official status
/// while it is still before a chamber; a bill that has finished one way or
/// another is told by its status alone.
pub(crate) fn bill_progress_line(bill: &Bill) -> String {
    let stage = match crate::components::bill_stage(bill) {
        1 => "Introduced",
        2 => "Passed 1st house",
        3 => "Passed 2nd house",
        _ => return bill.status.clone(),
    };
    if bill.status.starts_with("Before") {
        format!("{stage} \u{b7} {}", bill.status)
    } else {
        bill.status.clone()
    }
}

/// The ingest stores each step as "description (Chamber)", which reads right on
/// the bill page but is far too long for a homepage row. The chamber is already
/// carried by the progress dots, so the row shows the description alone and
/// keeps the full string in a title attribute.
fn event_description(event: &str) -> &str {
    for suffix in [" (House of Representatives)", " (Senate)"] {
        if let Some(head) = event.strip_suffix(suffix) {
            return head;
        }
    }
    event
}

/// Index row: when the bill last moved, title, chamber, progress, status. The
/// date drops its year because the month divider above the run already carries
/// it; the full date stays machine-readable in the <time> element.
fn bill_row(bill: &Bill) -> String {
    let li = format!(
        "<li data-status=\"{}\" data-text=\"{}\">",
        bill_status_key(bill),
        esc_attr(
            &format!("{} {}", bill.title, bill.portfolio.as_deref().unwrap_or("")).to_lowercase()
        )
    );
    let when = match bill.latest() {
        Some(step) => format!(
            "<span class=\"when\" title=\"{}\">{}</span>",
            esc_attr(&format!(
                "{} \u{b7} {}",
                event_description(&step.event),
                format_date(&step.date)
            )),
            month_day(&step.date),
        ),
        None => "<span class=\"when\"></span>".to_string(),
    };
    format!(
        "{li}{when}<span class=\"what\"><a href=\"/bills/{id}/\">{title}</a></span><span class=\"chamber\">{chamber}</span><span>{dots}</span><span class=\"{status_class}\">{status}</span></li>",
        id = bill.id,
        title = esc(&bill.title),
        chamber = chamber_word(bill.chamber),
        dots = bill_dots(bill),
        status_class = if bill.status.starts_with("Before") {
            "status open"
        } else {
            "status"
        },
        status = esc(&bill.status),
    )
}

/// A bill's latest dated step, else its status, for the activity rows.
pub(super) fn bill_event(bill: &Bill) -> (String, String) {
    match bill.latest() {
        Some(step) => (
            format!("<span class=\"when\">{}</span>", month_day(&step.date)),
            format!(
                "<span class=\"event\" title=\"{}\">{}</span>",
                esc_attr(&format!(
                    "{} \u{b7} {}",
                    step.event,
                    format_date(&step.date)
                )),
                esc(event_description(&step.event)),
            ),
        ),
        None => (
            "<span class=\"when\"></span>".to_string(),
            format!("<span class=\"event\">{}</span>", esc(&bill.status)),
        ),
    }
}

/// An activity row: when the bill last moved, its title over what that step
/// was, and its progress dots. The date drops its year, as it does on the
/// index; the full date stays machine-readable in the <time> and in the
/// event's title.
pub(super) fn bill_activity_row(bill: &Bill) -> String {
    let (when, event) = bill_event(bill);
    format!(
        "<li>{when}<span class=\"what\"><a href=\"/bills/{id}/\">{title}</a> {event}</span><span class=\"dots\">{dots}</span></li>",
        id = bill.id,
        title = esc(&bill.title),
        dots = bill_dots(bill),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bill(json: &str) -> Bill {
        serde_json::from_str(json).expect("bill fixture")
    }

    #[test]
    fn status_pills_bucket_every_bill() {
        let key = |status: &str| {
            bill_status_key(&bill(&format!(
                r#"{{"id":"a","title":"A","parliament":48,"chamber":"senate","status":"{status}"}}"#
            )))
        };
        // The five statuses APH actually reports, plus the longer "Before the
        // Senate" wording the sample bundles use.
        assert_eq!(key("Before Senate"), "open");
        assert_eq!(key("Before Reps"), "open");
        assert_eq!(key("Before the Senate"), "open");
        assert_eq!(key("Act"), "act");
        assert_eq!(key("Assent"), "act");
        assert_eq!(key("Not Proceeding"), "other");
        assert_eq!(key("Discharged"), "other");
    }

    #[test]
    fn event_descriptions_drop_only_the_chamber_suffix() {
        assert_eq!(
            event_description("Referred to Federation Chamber (House of Representatives)"),
            "Referred to Federation Chamber"
        );
        assert_eq!(
            event_description("Committee of the Whole debate (Senate)"),
            "Committee of the Whole debate"
        );
        // No chamber suffix, and a parenthetical that is not one, both survive.
        assert_eq!(event_description("Assent"), "Assent");
        assert_eq!(
            event_description("Second reading (adjourned)"),
            "Second reading (adjourned)"
        );
    }

    #[test]
    fn latest_step_is_the_newest_by_date_not_by_position() {
        let out_of_order = bill(
            r#"{"id":"b","title":"B","parliament":48,"chamber":"senate","status":"Act",
                "timeline":[{"date":"2026-05-01","event":"Assent"},
                            {"date":"2026-01-01","event":"Introduced"}]}"#,
        );
        assert_eq!(out_of_order.latest().unwrap().event, "Assent");
        let empty =
            bill(r#"{"id":"c","title":"C","parliament":48,"chamber":"senate","status":"Act"}"#);
        assert!(empty.latest().is_none());
    }
}

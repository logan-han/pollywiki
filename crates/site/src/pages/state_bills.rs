use super::*;

/// A state bill's progress as dots, filled as far as it has come: four for a
/// parliament of two chambers (introduced, passed the first, passed the
/// second, assent), three for a parliament of one (introduced, passed,
/// assent).
pub(super) fn state_bill_dots(bill: &StateBill, houses: u8) -> String {
    let (filled, total, reached): (u8, u8, &str) = if houses == 1 {
        match bill.stage {
            0 => (0, 3, "not yet introduced"),
            1 => (1, 3, "introduced"),
            2 | 3 => (2, 3, "passed"),
            _ => (3, 3, "assented"),
        }
    } else {
        match bill.stage {
            0 => (0, 4, "not yet introduced"),
            1 => (1, 4, "introduced"),
            2 => (2, 4, "passed the chamber it began in"),
            3 => (3, 4, "passed both chambers"),
            _ => (4, 4, "assented"),
        }
    };
    stage_dots(filled, total, reached)
}

/// The key to a state's progress dots: the federal key for a parliament of
/// two chambers, three stages for a parliament of one.
fn state_dots_legend(houses: u8) -> &'static str {
    if houses == 1 {
        "<p class=\"dots-legend\"><span><span class=\"bill-dots\" aria-hidden=\"true\"><i class=\"on\"></i><i class=\"off\"></i><i class=\"off\"></i></span>Introduced</span> <span><span class=\"bill-dots\" aria-hidden=\"true\"><i class=\"on\"></i><i class=\"on\"></i><i class=\"off\"></i></span>Passed</span> <span><span class=\"bill-dots\" aria-hidden=\"true\"><i class=\"on\"></i><i class=\"on\"></i><i class=\"on\"></i></span>Assent</span></p>"
    } else {
        BILL_DOTS_LEGEND
    }
}

/// The bills index's status filter key: still before the parliament, an Act,
/// or gone no further.
fn state_bill_status_key(bill: &StateBill) -> &'static str {
    if bill.stage >= 4 {
        "act"
    } else if bill.stopped {
        "other"
    } else {
        "open"
    }
}

/// The chamber a bill began in as its members speak of it: "Assembly",
/// "Council".
fn origin_short(bill: &StateBill) -> &str {
    bill.origin
        .as_deref()
        .and_then(|o| o.rsplit(' ').next())
        .unwrap_or("")
}

/// A state bill's latest dated step, else its status, for the activity rows.
pub(super) fn state_bill_event(bill: &StateBill) -> (String, String) {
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
                esc(&step.event),
            ),
        ),
        None => (
            "<span class=\"when\"></span>".to_string(),
            format!("<span class=\"event\">{}</span>", esc(&bill.status)),
        ),
    }
}

/// Bills index row, in the federal index's columns: latest step, title,
/// chamber of origin, progress and status.
fn state_bill_row(state: StateCode, bill: &StateBill, houses: u8) -> String {
    let when = match bill.latest() {
        Some(step) => format!(
            "<span class=\"when\" title=\"{}\">{}</span>",
            esc_attr(&format!(
                "{} \u{b7} {}",
                step.event,
                format_date(&step.date)
            )),
            month_day(&step.date),
        ),
        None => "<span class=\"when\"></span>".to_string(),
    };
    format!(
        "<li data-status=\"{key}\" data-text=\"{text}\">{when}<span class=\"what\"><a href=\"{href}\">{title}</a></span><span class=\"chamber\">{origin}</span><span>{dots}</span><span class=\"{status_class}\">{status}</span></li>",
        key = state_bill_status_key(bill),
        text = esc_attr(&bill.title.to_lowercase()),
        href = state_bill_path(state, &bill.slug),
        title = esc(&bill.title),
        origin = esc(origin_short(bill)),
        dots = state_bill_dots(bill, houses),
        status_class = if state_bill_status_key(bill) == "open" {
            "status open"
        } else {
            "status"
        },
        status = esc(&bill.status),
    )
}

/// The bills that moved most recently in one parliament, newest step first.
pub(super) fn state_bill_activity(parliament: &StateParliament, limit: usize) -> String {
    let mut out = String::from("<ul class=\"bill-list activity\">");
    for bill in parliament.bills.iter().take(limit) {
        let (when, event) = state_bill_event(bill);
        out.push_str(&format!(
            "<li>{when}<span class=\"what\"><a href=\"{}\">{}</a> {event}</span><span class=\"dots\">{}</span></li>",
            state_bill_path(parliament.state, &bill.slug),
            esc(&bill.title),
            state_bill_dots(bill, parliament.houses),
        ));
    }
    out.push_str("</ul>");
    out.push_str(state_dots_legend(parliament.houses));
    out
}

/// Where a parliament's bills were read from, credited.
pub(super) fn state_bills_attribution(parliament: &StateParliament) -> String {
    match &parliament.bills_source {
        // The list is read every night, so its day is a slot (see
        // `layout::freshness_file`).
        Some(source) => format!(
            "<p class=\"attribution\">Source: {}, <a href=\"{}\">bills list</a><span data-fresh=\"{}-read\"></span>. Parliamentary material reproduced fairly and accurately with acknowledgement.{} Errors? <a href=\"/about/corrections/\">Request a correction.</a></p>",
            esc(&source.name),
            esc_attr(&source.url),
            parliament.state.as_str().to_lowercase(),
            state_bills_credit(parliament.state),
        ),
        None => String::new(),
    }
}

/// Every bill in a parliament's current term, laid out as the federal index
/// is: by the month each last moved, filterable by status and title.
pub fn state_bills_index(data: &SiteData, parliament: &StateParliament) -> Page {
    let state = parliament.state;
    let path = state_bills_path(state);
    let title = format!("Bills in the {}", parliament.name);
    let publisher = parliament
        .bills_source
        .as_ref()
        .map(|s| s.name.as_str())
        .unwrap_or(&parliament.name);

    let mut body = String::new();
    body.push_str(&format!(
        "<div class=\"masthead\"><h1 class=\"{}\">{}</h1><p class=\"lede\">{} of the current parliament, from the record the {} keeps, most recent step first.</p></div>",
        title_tier(&title),
        esc(&title),
        esc(&counted(parliament.bills.len(), "bill")),
        esc(publisher),
    ));
    body.push_str("<div class=\"filter-bar\"><span class=\"pills\" id=\"bill-status\" role=\"group\" aria-label=\"Filter by status\"><button aria-pressed=\"true\" data-status=\"\">All</button><button aria-pressed=\"false\" data-status=\"open\">Before parliament</button><button aria-pressed=\"false\" data-status=\"act\">Act</button><button aria-pressed=\"false\" data-status=\"other\">Other</button></span><input type=\"search\" id=\"bill-filter\" placeholder=\"Filter by title\" enterkeyhint=\"done\" aria-label=\"Filter bills\"></div>");
    body.push_str(&filter_feedback("No bills match these filters."));
    let months: Vec<(&str, &[StateBill])> = parliament
        .bills
        .chunk_by(|a, b| bill_month(a.latest()) == bill_month(b.latest()))
        .map(|run| (bill_month(run[0].latest()), run))
        .collect();
    body.push_str(&bill_rows_by_month(
        &months,
        state_dots_legend(parliament.houses),
        |bill| state_bill_row(state, bill, parliament.houses),
    ));
    body.push_str(&state_bills_attribution(parliament));

    let description = format!(
        "Bills before the {} in its current term and how far each has come, from the official record.",
        parliament.name
    );
    let mut page = Page::new(title.clone(), Some(description.clone()), path.clone(), body);
    page.page_script = Some(BILL_FILTER_JS.as_str());
    page.jsonld = Some(jsonld_script(vec![
        collection_page(
            &data.site_url,
            &title,
            &description,
            &path,
            parliament.bills.len(),
        ),
        breadcrumb(
            &data.site_url,
            &[
                ("pollywiki", "/"),
                ("States and territories", "/states/"),
                (&parliament.name, &state_path(state)),
                ("Bills", &path),
            ],
        ),
    ]));
    page
}

/// One state bill: where it stands, who brought it in, the steps it has
/// taken, and its documents on the official site.
pub fn state_bill_page(data: &SiteData, parliament: &StateParliament, bill: &StateBill) -> Page {
    let state = parliament.state;
    let path = state_bill_path(state, &bill.slug);

    let mut body = String::new();
    body.push_str(&record_article("Bill", None));
    body.push_str("<div class=\"record\"><div class=\"record-head\"><div class=\"meta-row\"><span class=\"ids\">");
    if bill.origin.is_some() {
        body.push_str(&format!(
            "<span class=\"chip {}\">{} {}</span>",
            match bill.origin_kind {
                Some(ChamberKind::Upper) => "senate",
                _ => "house",
            },
            state.short(),
            esc(origin_short(bill))
        ));
    }
    if let Some(number) = &bill.number {
        body.push_str(&format!(" {}", esc(number)));
    }
    body.push_str(
        "</span> <span class=\"status\"><span class=\"label\">Status</span> <span class=\"value\">",
    );
    body.push_str(&esc(&bill.status));
    body.push_str("</span>");
    body.push_str(&state_bill_dots(bill, parliament.houses));
    body.push_str("</span></div>");
    body.push_str(&format!(
        "<h1 class=\"{}\" data-pagefind-meta=\"title\">{}</h1>",
        title_tier(&bill.title),
        esc(&bill.title)
    ));
    let mut meta: Vec<String> = Vec::new();
    if let Some(kind) = &bill.kind {
        meta.push(format!("<span>{}</span>", esc(kind)));
    }
    if let Some(sponsor) = &bill.sponsor {
        let name = match &bill.sponsor_slug {
            Some(slug) => format!(
                "<a href=\"{}\">{}</a>",
                state_member_path(state, slug),
                esc(sponsor)
            ),
            None => esc(sponsor),
        };
        meta.push(format!(
            "<span><strong>Introduced by</strong> {name}</span>"
        ));
    }
    meta.push(format!(
        "<span><a href=\"{}\">{}</a></span>",
        state_path(state),
        esc(&parliament.name)
    ));
    body.push_str(&format!(
        "<div class=\"meta-line\">{}</div></div>",
        meta.join(" ")
    ));

    // Its progress is the supporting table, boxed beside the body.
    body.push_str("<div class=\"record-side\"><div class=\"side-box\"><h2>Progress</h2>");
    if bill.timeline.is_empty() {
        body.push_str("<p class=\"note\">The record gives no dated steps for this bill yet.</p>");
    } else {
        body.push_str(&table_scroll("Progress"));
        body.push_str("<table class=\"progress\"><tbody>");
        for step in &bill.timeline {
            body.push_str(&format!(
                "<tr><td class=\"date\">{}</td><td>{}</td></tr>",
                esc(&format_date(&step.date)),
                esc(&step.event)
            ));
        }
        body.push_str("</tbody></table></div>");
    }
    body.push_str("</div></div><div class=\"record-body\">");

    if let Some(act) = &bill.act {
        body.push_str(&format!(
            "<p class=\"procedure-note\"><strong>Became law</strong> as the {}.</p>",
            esc(act)
        ));
    } else if bill.stopped {
        body.push_str(&format!(
            "<p class=\"procedure-note\"><strong>Went no further:</strong> {}.</p>",
            esc(&bill.status.to_lowercase())
        ));
    }

    body.push_str("<h2>Documents</h2><ul class=\"doc-links\">");
    if let Some(text) = &bill.text {
        body.push_str(&format!(
            "<li><a href=\"{}\">Text of the bill</a></li>",
            esc_attr(text)
        ));
    }
    if let Some(explanatory) = &bill.explanatory {
        body.push_str(&format!(
            "<li><a href=\"{}\">Explanatory memorandum</a></li>",
            esc_attr(explanatory)
        ));
    }
    body.push_str(&format!(
        "<li><a href=\"{}\">The bill's record on the official site</a></li></ul>",
        esc_attr(&bill.source)
    ));
    body.push_str(&state_bills_attribution(parliament));
    body.push_str("</div></div></article>");

    let description = format!(
        "{}. Progress of this bill through the {}.",
        bill.status, parliament.name
    );
    let mut legislation = serde_json::json!({
        "@context": "https://schema.org",
        "@type": "Legislation",
        "name": bill.title,
        "legislationStatus": bill.status,
        "legislationJurisdiction": state_name(state.as_str()).unwrap_or(state.as_str()),
        "url": bill.source,
    });
    if let Some(number) = &bill.number {
        legislation["legislationIdentifier"] = serde_json::json!(number);
    }
    let mut page = Page::new(bill.title.clone(), Some(description), path.clone(), body);
    page.og_type = "article";
    page.lastmod = bill.latest().map(|step| step.date.clone());
    page.jsonld = Some(jsonld_script(vec![
        legislation,
        breadcrumb(
            &data.site_url,
            &[
                ("pollywiki", "/"),
                ("States and territories", "/states/"),
                (&parliament.name, &state_path(state)),
                ("Bills", &state_bills_path(state)),
                (&bill.title, &path),
            ],
        ),
    ]));
    page
}

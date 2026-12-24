//! Every page template, a module to each family of pages and what they share
//! here. Text flows are written pre-collapsed, so these strings carry the
//! exact bytes the pages render.

mod about;

mod bills;

mod divisions;

mod electorates;

mod home;

mod parties;

mod people;

mod state_bills;

mod states;

pub use about::{about_index, corrections, data_sources, methodology, not_found, search_page};
pub(crate) use bills::bill_progress_line;
pub use bills::{bill_page, bills_index, bills_ledger};
pub use divisions::{division_page, divisions_index};
pub use electorates::{electorate_page, electorates_index};
pub use home::{federal_page, home};
#[cfg(test)]
pub(crate) use parties::is_leadership_role;
pub use parties::{parties_index, party_page};
pub use people::{people_index, person_page};
pub use state_bills::{state_bill_page, state_bills_index};
pub use states::{state_member_page, state_members_page, state_page, states_index};

use about::state_bills_credit;
use bills::{bill_activity_row, bill_event};
use home::parliament_ledger;
use state_bills::{
    state_bill_activity, state_bill_dots, state_bill_event, state_bills_attribution,
};
use states::state_segments;

use crate::components::{
    avatar, bill_dots, chamber_chip, chamber_word, composition_bar, federal_segments, full_chamber,
    group_chip, group_chip_labelled, ledger_month, ledger_row_labelled, mini_bar, month_day,
    month_jump, month_label, person_card, portrait, result_chip, result_word, seat_bar, series_row,
    series_row_in_month, sitting_day_row, stage_dots, vote_bar, BarSegment, BILL_DOTS_LEGEND,
    GROUP_FALLBACK_COLOUR,
};
use crate::data::{
    self, division_path, format_date, iso_day, locale_int, parse_bill_summary, parse_occupation,
    parse_qualification, short_date, state_bill_path, state_bills_path, state_member_path,
    state_members_path, state_name, state_path, title_from_slug, title_tier, to_fixed, Occupation,
    SiteData,
};
use crate::html::{esc, esc_attr};
use crate::layout::Page;
use crate::markdown;
use crate::procedures::procedure_for;
use crate::strip::js_without_comment_lines;
use pollywiki_schema::{
    Background, Bill, CandidateResult, ChamberKind, CommitteeService, Division, ElectionContest,
    Electorate, ExpenseQuarter, House, JsNum, NoteSource, Party, Person, PersonFunding,
    PersonStats, PositionRecord, StateBill, StateChamber, StateCode, StateMember, StateParliament,
    SummaryKind, TimelineStep, Vote,
};
use regex::Regex;
use std::sync::LazyLock;

// One filter script per index page, inlined where the page needs it, each
// behind the helpers all four share: folded any-order matching, state in the
// URL, a settled live count. Inlined scripts ship without their comment
// lines; the commented sources stay in assets/js.
fn filter_script(page_js: &str) -> String {
    js_without_comment_lines(&format!(
        "{}{page_js}",
        include_str!("../../assets/js/filter-kit.js")
    ))
}

/// Live count plus an explicit empty state, shared by the four index pages.
/// The count element stays in the DOM so its aria-live region is stable; it
/// reads empty while nothing is filtered.
fn filter_feedback(empty_message: &str) -> String {
    format!(
        "<p class=\"note filter-count\" id=\"filter-count\" aria-live=\"polite\"></p><div class=\"filter-empty\" id=\"filter-empty\" hidden><p>{}</p><button type=\"button\" id=\"filter-clear\">Clear filters</button></div>",
        esc(empty_message)
    )
}

/// Sideways-scrolling wrapper for a table that can outgrow a phone screen.
/// It is a named region, so a keyboard user who tabs to it hears which table
/// the arrow keys will scroll; the layout's table-scroll script gives it that
/// tab stop only while the table overflows. A region is a landmark, so every
/// label must be unique on its page: use the section heading, or a short noun
/// where the table has none.
pub(crate) fn table_scroll(label: &str) -> String {
    format!(
        "<div class=\"table-scroll\" role=\"region\" aria-label=\"{}\">",
        esc_attr(label)
    )
}

/// Opens a record page: the article Pagefind indexes, carrying the facts
/// /search/ offers as filters. Type says what kind of record it is; chamber
/// is given only where the record belongs to one. Pagefind takes a literal
/// `key:value` only as the last filter in its attribute, so the chamber is
/// read by reference from an attribute of its own.
fn record_article(kind: &str, chamber: Option<House>) -> String {
    match chamber {
        Some(house) => format!(
            "<article data-pagefind-body data-pagefind-filter=\"chamber[data-chamber], type:{kind}\" data-chamber=\"{}\">",
            chamber_word(house)
        ),
        None => format!("<article data-pagefind-body data-pagefind-filter=\"type:{kind}\">"),
    }
}

/// JSON-LD for a <script> block. Angle brackets are escaped so no title can
/// close the element early.
fn jsonld_script(items: Vec<serde_json::Value>) -> String {
    let value = if items.len() == 1 {
        items.into_iter().next().unwrap_or(serde_json::Value::Null)
    } else {
        serde_json::Value::Array(items)
    };
    value
        .to_string()
        .replace('<', "\\u003c")
        .replace('>', "\\u003e")
}

fn breadcrumb(site_url: &str, trail: &[(&str, &str)]) -> serde_json::Value {
    serde_json::json!({
        "@context": "https://schema.org",
        "@type": "BreadcrumbList",
        "itemListElement": trail
            .iter()
            .enumerate()
            .map(|(i, (name, path))| serde_json::json!({
                "@type": "ListItem",
                "position": i + 1,
                "name": name,
                "item": format!("{site_url}{path}"),
            }))
            .collect::<Vec<_>>(),
    })
}

/// The site node every page hangs off, so a crawler can tell an index of this
/// site from a page that happens to list things.
fn part_of_site(site_url: &str) -> serde_json::Value {
    serde_json::json!({
        "@type": "WebSite",
        "name": "pollywiki",
        "url": format!("{site_url}/"),
    })
}

/// A listing page, typed as what it collects and how much of it there is.
fn collection_page(
    site_url: &str,
    name: &str,
    description: &str,
    path: &str,
    count: usize,
) -> serde_json::Value {
    serde_json::json!({
        "@context": "https://schema.org",
        "@type": "CollectionPage",
        "name": name,
        "description": description,
        "url": format!("{site_url}{path}"),
        "inLanguage": "en-AU",
        "isPartOf": part_of_site(site_url),
        "mainEntity": { "@type": "ItemList", "numberOfItems": count },
    })
}

/// A page of prose about the site itself.
fn about_page(site_url: &str, name: &str, description: &str, path: &str) -> serde_json::Value {
    serde_json::json!({
        "@context": "https://schema.org",
        "@type": "AboutPage",
        "name": name,
        "description": description,
        "url": format!("{site_url}{path}"),
        "inLanguage": "en-AU",
        "isPartOf": part_of_site(site_url),
    })
}

/// Newest division date in the bundle. ISO dates sort lexically.
fn newest_division_date(data: &SiteData) -> Option<String> {
    data.divisions.iter().map(|d| d.date.clone()).max()
}

/// Newest timeline step across every bill.
fn newest_bill_date(data: &SiteData) -> Option<String> {
    data.bills
        .iter()
        .filter_map(|b| b.latest().map(|s| s.date.clone()))
        .max()
}

/// Pill bucket for the bills index: still before a chamber, already law, or
/// finished some other way (negatived, discharged, not proceeding). APH reports
/// law as either "Act" or "Assent"; both belong in the same bucket.
fn bill_status_key(bill: &Bill) -> &'static str {
    if bill.status.starts_with("Before") {
        "open"
    } else if bill.status == "Act" || bill.status == "Assent" {
        "act"
    } else {
        "other"
    }
}

/// Bills by their newest step, newest first; a bill the record has yet to
/// date sorts after every dated one.
fn newest_step_first(a: &Bill, b: &Bill) -> std::cmp::Ordering {
    b.latest()
        .map(|s| s.date.as_str())
        .cmp(&a.latest().map(|s| s.date.as_str()))
}

/// The month an ISO date falls in, "2026-08", as a dated index groups by it.
fn month_key(date: &str) -> &str {
    date.get(..7).unwrap_or(date)
}

/// A bills index's list: the month strip, the dots key, then each month's
/// rows under its divider, as the federal and every state index lay it out.
fn bill_rows_by_month<T>(
    months: &[(&str, &[T])],
    legend: &str,
    row: impl Fn(&T) -> String,
) -> String {
    let counts: Vec<(&str, usize)> = months
        .iter()
        .map(|(month, rows)| (*month, rows.len()))
        .collect();
    let mut out = month_jump(&counts, "bill");
    // The key comes before the rows it explains, not after the last of them.
    out.push_str(legend);
    out.push_str("<ul class=\"bill-list\" id=\"bill-rows\">");
    // Column labels for the eye. Each row already says what its cells are
    // (the date's title, the dots' label), so the header stays out of the
    // accessibility tree, and with neither data-month nor data-status the
    // filter passes over it. The date is the bill's latest step, and the
    // label says so; "Moved" read as the day the bill was introduced.
    out.push_str("<li class=\"bill-head\" aria-hidden=\"true\"><span>Latest</span><span>Bill</span><span>Origin</span><span>Stage</span><span>Status</span></li>");
    for (month, rows) in months {
        out.push_str(&ledger_month(month, rows.len(), "bill"));
        for r in *rows {
            out.push_str(&row(r));
        }
    }
    out.push_str("</ul>");
    out
}

/// The text cut at the last word before `max` characters, marked as cut.
fn clip(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_string();
    }
    let cut: String = text.chars().take(max).collect();
    let end = cut.rfind(' ').unwrap_or(cut.len());
    format!(
        "{}\u{2026}",
        cut[..end].trim_end_matches([',', ';', ':', ' '])
    )
}

/// A dollar figure rounded to the dollar, "-$12" for a credit.
fn dollars(amount: f64) -> String {
    let whole = amount.round() as i64;
    if whole < 0 {
        format!("-${}", locale_int(-whole))
    } else {
        format!("${}", locale_int(whole))
    }
}

/// The Register's status words, "InForce" or "NotYetInForce", as a phrase.
fn register_status(status: &str) -> String {
    let mut out = String::new();
    for (i, c) in status.chars().enumerate() {
        if c.is_uppercase() && i > 0 {
            out.push(' ');
            out.extend(c.to_lowercase());
        } else {
            out.push(c);
        }
    }
    out
}

/// Votes as a percentage of a total, or nothing of nothing.
fn share(votes: i64, total: i64) -> f64 {
    if total > 0 {
        votes as f64 / total as f64 * 100.0
    } else {
        0.0
    }
}

/// A swing to the AEC's two places, signed when it is a gain; blank where
/// the AEC published none.
fn signed(swing: Option<JsNum>) -> String {
    match swing {
        Some(swing) => format!(
            "{}{}",
            if swing.0 > 0.0 { "+" } else { "" },
            to_fixed(swing.0, 2)
        ),
        None => String::new(),
    }
}

/// "1 seat", "2 seats": a count with its noun.
fn counted(n: usize, noun: &str) -> String {
    if n == 1 {
        format!("1 {noun}")
    } else {
        format!("{n} {noun}s")
    }
}

/// new Date(str).getTime() for the two shapes the record contains:
/// date-only strings parse as UTC; date-times without a zone parse as local
/// time the build runs in, which is UTC in CI.
fn parse_js_date_millis(input: &str) -> Option<i64> {
    if let Ok(date) = chrono::NaiveDate::parse_from_str(input, "%Y-%m-%d") {
        return Some(date.and_hms_opt(0, 0, 0)?.and_utc().timestamp_millis());
    }
    if let Ok(datetime) = chrono::NaiveDateTime::parse_from_str(input, "%Y-%m-%dT%H:%M:%S") {
        return Some(datetime.and_utc().timestamp_millis());
    }
    chrono::DateTime::parse_from_rfc3339(input)
        .ok()
        .map(|dt| dt.timestamp_millis())
}

static BILL_FILTER_JS: LazyLock<String> =
    LazyLock::new(|| filter_script(include_str!("../../assets/js/bill-filter.js")));

/// The run a bill's latest step puts it in on a bills index. Undated bills
/// land in a final run of their own; "undated" is not a month key, so it never
/// collides with one, and month_label passes it through to the divider.
fn bill_month(step: Option<&TimelineStep>) -> &str {
    step.map_or("undated", |s| month_key(&s.date))
}

static WEBSITE_PREFIX: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^https?://(www\.)?").unwrap());

/// A website, named by its host.
fn website_link(url: &str) -> String {
    let label = WEBSITE_PREFIX.replace(url, "");
    format!(
        "<a href=\"{}\">{}</a>",
        esc_attr(url),
        esc(label.strip_suffix('/').unwrap_or(&label))
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn jsonld_cannot_close_its_own_script_element() {
        let out = jsonld_script(vec![serde_json::json!({ "name": "</script><b>x" })]);
        assert!(!out.contains("</script>"));
        assert!(out.contains("\\u003c/script\\u003e"));
    }

    #[test]
    fn breadcrumbs_are_absolute_and_ordered() {
        let value = breadcrumb(
            "https://pollywiki.au",
            &[("pollywiki", "/"), ("Bills", "/bills/")],
        );
        let items = value["itemListElement"].as_array().expect("list");
        assert_eq!(items.len(), 2);
        assert_eq!(items[0]["position"], 1);
        assert_eq!(items[1]["item"], "https://pollywiki.au/bills/");
    }
}

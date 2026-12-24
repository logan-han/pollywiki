//! A member's voting record in brief: how they voted when bills came to be
//! passed, what they voted on most, and where they left their party. Every
//! figure is counted here from the votes the page lists, so it is as current
//! and as exact as they are.

use crate::components::vote_bar;
use crate::data::{division_path, format_date, PersonVote, SiteData};
use crate::html::esc;
use crate::pages::table_scroll;
use indexmap::IndexMap;
use pollywiki_schema::Vote;
use regex::Regex;
use std::sync::LazyLock;

/// What a division decided, read from its name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Motion {
    /// The bill, or the subject of a motion. None for a plain business motion.
    pub subject: Option<String>,
    /// The question put: a bill's stage, or the kind of motion.
    pub kind: String,
    /// Whether `subject` names a bill.
    pub bill: bool,
}

/// Division names come in two shapes. They Vote For You's edited titles read
/// "<bill> - <stage> - <what the amendment sought>", or for motions
/// "<category> - <subject> - <kind>". Unedited Hansard titles read
/// "<category> — <subject>; <stage>", where the category is Bills, Business,
/// Motions, Documents, Committees and so on.
pub fn parse_motion(name: &str) -> Motion {
    let name = name.trim();
    if let Some((category, rest)) = split_category(name) {
        return from_category(category, rest);
    }
    let parts: Vec<&str> = name.split(" - ").map(str::trim).collect();
    match parts.as_slice() {
        [bill, stage, ..] if looks_like_bill(bill) => Motion {
            subject: Some(bill.to_string()),
            kind: stage.to_string(),
            bill: true,
        },
        [_, subject, kind, ..] => Motion {
            subject: Some(subject.to_string()),
            kind: kind.to_string(),
            bill: false,
        },
        [category, rest] => from_category(category, rest),
        _ => Motion {
            subject: None,
            kind: name.to_string(),
            bill: false,
        },
    }
}

fn split_category(name: &str) -> Option<(&str, &str)> {
    [" — ", " – "]
        .iter()
        .find_map(|sep| name.split_once(sep))
        .map(|(category, rest)| (category.trim(), rest.trim()))
}

fn from_category(category: &str, rest: &str) -> Motion {
    let (subject, stage) = match rest.rsplit_once("; ") {
        Some((subject, stage)) => (subject.trim(), Some(stage.trim())),
        None => (rest, None),
    };
    match category {
        "Bills" => Motion {
            subject: Some(subject.to_string()),
            kind: stage.unwrap_or("Bill").to_string(),
            bill: true,
        },
        // "Business — Rearrangement": the motion is its own kind.
        "Business" => Motion {
            subject: None,
            kind: rest.to_string(),
            bill: false,
        },
        _ => match stage {
            Some(stage) => Motion {
                subject: Some(subject.to_string()),
                kind: stage.to_string(),
                bill: false,
            },
            // "Matters of Urgency — Fossil Fuel Industry": the category is the kind.
            None => Motion {
                subject: Some(rest.to_string()),
                kind: category.to_string(),
                bill: false,
            },
        },
    }
}

fn looks_like_bill(s: &str) -> bool {
    s != "Bills" && (s.contains(" Bill ") || s.ends_with(" Bill") || s.contains(" Bills "))
}

/// Ayes and noes in one group of divisions.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Count {
    ayes: i64,
    noes: i64,
}

impl Count {
    fn of<'v>(votes: impl IntoIterator<Item = &'v PersonVote<'v>>) -> Count {
        let mut count = Count::default();
        for vote in votes {
            match vote.vote {
                Vote::Aye => count.ayes += 1,
                Vote::No => count.noes += 1,
            }
        }
        count
    }
}

/// One line of the table: what was voted on, as HTML, and how.
struct Line {
    label: String,
    count: Count,
}

/// A kind of motion in everyday words, to stand as a line's label.
fn kind_words(kind: &str) -> String {
    match kind.to_lowercase().as_str() {
        "order for the production of documents" => "Orders to produce documents",
        "reference" => "Referring matters to committees",
        "rearrangement" => "Rearranging the day's business",
        "consideration of legislation" => "Bringing on or managing legislation",
        "report" => "Committee reports",
        "appointment" => "Appointing committees",
        "membership" => "Committee membership",
        "reporting date" => "Committee reporting dates",
        "attempted censure" | "censure" => "Censure motions",
        "disallowance" => "Disallowing regulations",
        "suspension of standing and sessional orders" | "suspension of standing orders" => {
            "Suspending standing orders"
        }
        _ => return kind.to_string(),
    }
    .to_string()
}

/// Names joined as a sentence joins them.
fn list(names: &[String]) -> String {
    match names {
        [] => String::new(),
        [one] => one.clone(),
        [first @ .., last] => format!("{} and {last}", first.join(", ")),
    }
}

/// The bills a division was on, each linked. Bills debated together share a
/// division, whose title runs theirs together with commas.
fn bills(data: &SiteData, subject: &str) -> Vec<String> {
    static BETWEEN: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(Bill(?: \(No\. \d+\))? \d{4}(?: \[No\. \d+\])?), ").unwrap()
    });
    BETWEEN
        .replace_all(subject, "$1\n")
        .split('\n')
        .map(|bill| data.link_bill_titles(bill))
        .collect()
}

/// The brief as a page section, or nothing for a member with too few votes to
/// say anything of. `votes` are newest first.
pub fn section(data: &SiteData, votes: &[PersonVote], independent: bool) -> Option<String> {
    const MIN_VOTES: usize = 10;
    if votes.len() < MIN_VOTES {
        return None;
    }
    let lines: Vec<Line> = final_votes(data, votes)
        .into_iter()
        .chain(most_voted_on(data, votes))
        .collect();
    if lines.is_empty() {
        return None;
    }
    let mut out = String::from("<h2 id=\"in-brief\">Voting record in brief</h2><p class=\"note\">Their votes on whether bills should pass, then what they voted on most. <a href=\"/about/methodology/#in-brief\">How this is counted.</a></p>");
    out.push_str(&table_scroll("Voting record in brief"));
    out.push_str("<table class=\"brief\"><thead data-pagefind-ignore><tr><th scope=\"col\">Divisions on</th><th class=\"num\" scope=\"col\">Aye</th><th class=\"num\" scope=\"col\">No</th><td aria-hidden=\"true\"></td></tr></thead><tbody>");
    for Line { label, count } in &lines {
        let zero = |n: i64| if n == 0 { " zero" } else { "" };
        // The bar draws the two figures beside it, so it is not read out.
        out.push_str(&format!(
            "<tr><td>{label}</td><td class=\"num{}\">{}</td><td class=\"num{}\">{}</td><td class=\"bar\" aria-hidden=\"true\">{}</td></tr>",
            zero(count.ayes),
            count.ayes,
            zero(count.noes),
            count.noes,
            vote_bar(count.ayes, count.noes, false)
        ));
    }
    out.push_str("</tbody></table></div>");
    if let Some(crossed) = crossings(votes).filter(|_| !independent) {
        out.push_str(&format!("<p>{crossed}</p>"));
    }
    Some(out)
}

/// The third reading is the vote that passes a bill, so it says most of where
/// a member stood on one. The bills on the rarer side are named.
fn final_votes(data: &SiteData, votes: &[PersonVote]) -> Option<Line> {
    const NAMED: usize = 3;
    let passing: Vec<(&PersonVote, String)> = votes
        .iter()
        .filter_map(|v| {
            let motion = parse_motion(&v.division.name);
            let third = motion.kind.eq_ignore_ascii_case("third reading");
            let bill = motion.subject.filter(|_| motion.bill && third)?;
            Some((v, bill))
        })
        .collect();
    let count = Count::of(passing.iter().map(|(v, _)| *v));
    let mut label = match passing.len() {
        0 => return None,
        1 => "Passing a bill (its third reading)".to_string(),
        _ => "Passing a bill (third readings)".to_string(),
    };
    // A lone vote is named whichever side it fell.
    let rarer = match (count.ayes, count.noes) {
        (ayes, noes) if ayes < noes && ayes > 0 || (ayes, noes) == (1, 0) => Vote::Aye,
        _ => Vote::No,
    };
    let mut named: Vec<String> = Vec::new();
    for (_, subject) in passing.iter().filter(|(v, _)| v.vote == rarer) {
        for bill in bills(data, subject) {
            let bill = format!("the {bill}");
            if !named.contains(&bill) {
                named.push(bill);
            }
        }
    }
    if count.ayes != count.noes && (1..=NAMED).contains(&named.len()) {
        let side = match rarer {
            Vote::Aye => "Aye",
            Vote::No => "No",
        };
        label.push_str(&format!(
            " <span class=\"which\">{side} on {}</span>",
            list(&named)
        ));
    }
    Some(Line { label, count })
}

/// The bills and kinds of motion they voted on most often.
fn most_voted_on(data: &SiteData, votes: &[PersonVote]) -> Vec<Line> {
    const SHOWN: usize = 3;
    const MIN_DIVISIONS: usize = 3;
    // By name whatever its capitals, which the record varies: "by 20 Per
    // Cent" in one division's title is "by 20 per Cent" in the next.
    let mut groups: IndexMap<String, (String, Vec<&PersonVote>)> = IndexMap::new();
    for vote in votes {
        let motion = parse_motion(&vote.division.name);
        let (name, label) = match motion.subject.filter(|_| motion.bill) {
            Some(bill) => (bill.to_lowercase(), list(&bills(data, &bill))),
            None => {
                let kind = kind_words(&motion.kind);
                (kind.to_lowercase(), esc(&kind))
            }
        };
        let (_, group) = groups.entry(name).or_insert_with(|| (label, Vec::new()));
        group.push(vote);
    }
    // A stable sort leaves the most recent first among equals.
    groups.sort_by(|_, (_, a), _, (_, b)| b.len().cmp(&a.len()));
    groups
        .into_values()
        .filter(|(_, votes)| votes.len() >= MIN_DIVISIONS)
        .take(SHOWN)
        .map(|(label, votes)| Line {
            label,
            count: Count::of(votes),
        })
        .collect()
}

/// The divisions where they voted against their party's majority, the newest
/// of them linked.
fn crossings(votes: &[PersonVote]) -> Option<String> {
    const LINKED: usize = 2;
    let crossed: Vec<&PersonVote> = votes.iter().filter(|v| v.against_group_majority).collect();
    let linked: Vec<String> = crossed
        .iter()
        .take(LINKED)
        .map(|v| {
            // "Example Bill 2026 (second reading, 20 Aug 2026)".
            let motion = parse_motion(&v.division.name);
            let kind = motion.kind.to_lowercase();
            let (matter, stage) = match &motion.subject {
                Some(subject) => (subject.as_str(), format!("{kind}, ")),
                None => (motion.kind.as_str(), String::new()),
            };
            format!(
                "{} on <a href=\"{}\">{}</a> ({}{})",
                match v.vote {
                    Vote::Aye => "aye",
                    Vote::No => "no",
                },
                division_path(v.division),
                esc(matter),
                esc(&stage),
                format_date(&v.division.date)
            )
        })
        .collect();
    let times = match crossed.len() {
        0 => return None,
        1 => "once".to_string(),
        2 => "twice".to_string(),
        n => format!("{n} times"),
    };
    let recently = if crossed.len() > LINKED {
        "most recently "
    } else {
        ""
    };
    Some(format!(
        "Voted against their party's majority {times}: {recently}{}.",
        list(&linked)
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use pollywiki_schema::Division;

    fn motion(subject: Option<&str>, kind: &str, bill: bool) -> Motion {
        Motion {
            subject: subject.map(str::to_string),
            kind: kind.to_string(),
            bill,
        }
    }

    #[test]
    fn hansard_titles_split_into_category_subject_and_stage() {
        assert_eq!(
            parse_motion("Bills — Treasury Laws Amendment (Tax Reform No. 1) Bill 2026; Consideration in Detail"),
            motion(Some("Treasury Laws Amendment (Tax Reform No. 1) Bill 2026"), "Consideration in Detail", true)
        );
        assert_eq!(
            parse_motion("Motions — Prime Minister; Attempted Censure"),
            motion(Some("Prime Minister"), "Attempted Censure", false)
        );
        assert_eq!(
            parse_motion("Documents — Census; Order for the Production of Documents"),
            motion(
                Some("Census"),
                "Order for the Production of Documents",
                false
            )
        );
        assert_eq!(
            parse_motion("Business — Suspension of Standing and Sessional Orders"),
            motion(None, "Suspension of Standing and Sessional Orders", false)
        );
        assert_eq!(
            parse_motion("Matters of Urgency — Fossil Fuel Industry"),
            motion(Some("Fossil Fuel Industry"), "Matters of Urgency", false)
        );
        // A bill title with no stage after it.
        assert_eq!(
            parse_motion("Bills — Example Bill 2026"),
            motion(Some("Example Bill 2026"), "Bill", true)
        );
    }

    #[test]
    fn edited_titles_split_on_hyphens_with_the_bill_or_category_first() {
        assert_eq!(
            parse_motion("Fair Work Amendment (Protecting Penalty and Overtime Rates) Bill 2025 - Second Reading - Increase flexibility"),
            motion(Some("Fair Work Amendment (Protecting Penalty and Overtime Rates) Bill 2025"), "Second Reading", true)
        );
        assert_eq!(
            parse_motion("Universities Accord (Australian Tertiary Education Commission) Bill 2025 and another - Second Reading - Antisemitism"),
            motion(Some("Universities Accord (Australian Tertiary Education Commission) Bill 2025 and another"), "Second Reading", true)
        );
        assert_eq!(
            parse_motion("Motions - Telecommunications - Suspend the usual procedural rules"),
            motion(
                Some("Telecommunications"),
                "Suspend the usual procedural rules",
                false
            )
        );
        assert_eq!(
            parse_motion("Bills - Example; Second Reading"),
            motion(Some("Example"), "Second Reading", true)
        );
        assert_eq!(
            parse_motion("Second reading"),
            motion(None, "Second reading", false)
        );
    }

    fn division(name: &str) -> Division {
        serde_json::from_value(serde_json::json!({
            "id": "representatives/2026-08-12/1", "house": "representatives",
            "date": "2026-08-12", "number": 1, "name": name,
            "result": "passed", "ayes": 80, "noes": 40,
        }))
        .expect("division fixture")
    }

    fn sample() -> SiteData {
        let bundles =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../data/sample/bundles");
        SiteData::load(&bundles, "https://pollywiki.test").expect("sample bundles load")
    }

    /// The section's lines, tags dropped, for votes given as a division's
    /// name, aye or not, crossed or not.
    fn read(votes: &[(&str, bool, bool)], independent: bool) -> Vec<String> {
        let divisions: Vec<Division> = votes.iter().map(|(name, _, _)| division(name)).collect();
        let votes: Vec<PersonVote> = divisions
            .iter()
            .zip(votes)
            .map(|(division, (_, aye, crossed))| PersonVote {
                division,
                vote: if *aye { Vote::Aye } else { Vote::No },
                against_group_majority: *crossed,
            })
            .collect();
        let Some(html) = section(&sample(), &votes, independent) else {
            return Vec::new();
        };
        let tag = Regex::new("<[^>]+>").unwrap();
        let (_, table) = html.split_once("<tbody>").expect("a table");
        table
            .replace("</td><td", "</td> | <td")
            .split_inclusive("</tr>")
            .map(|line| {
                tag.replace_all(line, "")
                    .trim_end_matches(" | ")
                    .to_string()
            })
            .filter(|line| !line.is_empty())
            .collect()
    }

    #[test]
    fn each_line_is_a_count_of_the_votes() {
        let detail = "Bills \u{2014} Alpha Bill 2026; Consideration in Detail";
        let mut votes = vec![
            ("Bills \u{2014} Alpha Bill 2026; Third Reading", true, false),
            (
                "Bills \u{2014} Beta Bill 2026, Gamma Levy Bill 2026; Third Reading",
                false,
                false,
            ),
            (
                "Delta Bill 2025 - Third Reading - Pass the bill",
                true,
                false,
            ),
            ("Matters of Urgency \u{2014} Water", true, true),
        ];
        votes.extend([(detail, false, false); 3]);
        // The same bill, its title capitalised another way.
        votes.push((
            "Bills \u{2014} ALPHA Bill 2026; Second Reading",
            false,
            false,
        ));
        votes.extend(
            [(
                "Documents \u{2014} Census; Order for the Production of Documents",
                true,
                false,
            ); 3],
        );
        let lines = [
            "Passing a bill (third readings) No on the Beta Bill 2026 and the Gamma Levy Bill 2026 | 2 | 1",
            "Alpha Bill 2026 | 1 | 4",
            "Orders to produce documents | 3 | 0",
        ];
        let read_all = read(&votes, false);
        assert_eq!(read_all[..3], lines);
        assert_eq!(
            read_all[3],
            "Voted against their party's majority once: aye on Water (matters of urgency, 12 Aug 2026)."
        );
        // An independent has no party majority to vote against.
        assert_eq!(read(&votes, true), lines);
        assert!(
            read(&votes[..9], false).is_empty(),
            "too few votes to sum up"
        );
    }

    #[test]
    fn one_sided_and_level_counts_name_no_bills() {
        let names: Vec<String> = (0..10)
            .map(|n| format!("Bills \u{2014} Bill {n} Bill 2026; Third Reading"))
            .collect();
        let votes = |aye: fn(usize) -> bool| -> Vec<(&str, bool, bool)> {
            names
                .iter()
                .enumerate()
                .map(|(i, n)| (n.as_str(), aye(i), false))
                .collect()
        };
        assert_eq!(
            read(&votes(|_| false), false),
            ["Passing a bill (third readings) | 0 | 10"]
        );
        assert_eq!(
            read(&votes(|i| i % 2 == 0), false),
            ["Passing a bill (third readings) | 5 | 5"]
        );
    }
}

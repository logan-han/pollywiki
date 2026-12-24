//! A member's voting record in brief: how they voted when bills came to be
//! passed, what they voted on most, and where they left their party. Every
//! figure is counted here from the votes the page lists, so it is as current
//! and as exact as they are.

use crate::data::{division_path, format_date, PersonVote, SiteData};
use crate::html::esc;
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
    ayes: usize,
    noes: usize,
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

    fn total(&self) -> usize {
        self.ayes + self.noes
    }

    /// "aye in 3 and no in 11", or the one side there is: "no in both".
    fn words(&self) -> String {
        let one_side = |side: &str, n: usize| match n {
            2 => format!("{side} in both"),
            _ => format!("{side} in all {n}"),
        };
        match (self.ayes, self.noes) {
            (n, 0) => one_side("aye", n),
            (0, n) => one_side("no", n),
            (ayes, noes) => format!("aye in {ayes} and no in {noes}"),
        }
    }
}

/// A kind of motion in the words of a sentence: "divisions on ...".
fn kind_words(kind: &str) -> String {
    match kind.to_lowercase().as_str() {
        "order for the production of documents" => "orders to produce documents",
        "reference" => "referring matters to committees",
        "rearrangement" => "rearranging the day's business",
        "consideration of legislation" => "bringing on or managing legislation",
        "report" => "committee reports",
        "appointment" => "appointing committees",
        "membership" => "committee membership",
        "reporting date" => "committee reporting dates",
        "attempted censure" | "censure" => "censure motions",
        "disallowance" => "disallowing regulations",
        "suspension of standing and sessional orders" | "suspension of standing orders" => {
            "suspending standing orders"
        }
        other => return other.to_string(),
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

/// The bill or bills a division was on, linked. Bills debated together share
/// a division, whose title runs theirs together with commas.
fn bills(data: &SiteData, subject: &str) -> String {
    static BETWEEN: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(Bill(?: \(No\. \d+\))? \d{4}(?: \[No\. \d+\])?), ").unwrap()
    });
    let split = BETWEEN.replace_all(subject, "$1\n");
    let names: Vec<String> = split
        .split('\n')
        .map(|bill| format!("the {}", data.link_bill_titles(bill)))
        .collect();
    list(&names)
}

/// The brief, one fact to a line of HTML, and empty for a member with too few
/// votes to say anything of. `votes` are newest first.
pub fn facts(data: &SiteData, votes: &[PersonVote], independent: bool) -> Vec<String> {
    const MIN_VOTES: usize = 10;
    if votes.len() < MIN_VOTES {
        return Vec::new();
    }
    [
        passing_bills(data, votes),
        most_voted_on(data, votes),
        crossings(votes).filter(|_| !independent),
    ]
    .into_iter()
    .flatten()
    .collect()
}

/// The third reading is the vote that passes a bill, so it says most of where
/// a member stood on one. The bills on the rarer side are named.
fn passing_bills(data: &SiteData, votes: &[PersonVote]) -> Option<String> {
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
    if let [(vote, bill)] = passing.as_slice() {
        return Some(format!(
            "Took part in 1 vote to pass a bill (its third reading): {} on {}.",
            side(vote.vote),
            bills(data, bill)
        ));
    }
    if count.total() == 0 {
        return None;
    }
    let opening = format!(
        "Took part in {} votes to pass a bill (third readings): {}",
        count.total(),
        count.words()
    );
    let rarer = if count.ayes < count.noes {
        Vote::Aye
    } else {
        Vote::No
    };
    let mut named: Vec<String> = Vec::new();
    for (_, bill) in passing.iter().filter(|(v, _)| v.vote == rarer) {
        let bill = bills(data, bill);
        if !named.contains(&bill) {
            named.push(bill);
        }
    }
    let few = count.ayes != count.noes && (1..=NAMED).contains(&named.len());
    Some(match few {
        true => format!(
            "{opening}. The {} on {}.",
            votes_word(rarer, count),
            list(&named)
        ),
        false => format!("{opening}."),
    })
}

/// "no vote was" or "no votes were", for the side named after a count.
fn votes_word(rarer: Vote, count: Count) -> String {
    let n = match rarer {
        Vote::Aye => count.ayes,
        Vote::No => count.noes,
    };
    match n {
        1 => format!("{} vote was", side(rarer)),
        _ => format!("{} votes were", side(rarer)),
    }
}

/// The bills and kinds of motion they voted on most often, with both sides of
/// each count.
fn most_voted_on(data: &SiteData, votes: &[PersonVote]) -> Option<String> {
    const SHOWN: usize = 3;
    const MIN_DIVISIONS: usize = 3;
    let mut groups: IndexMap<(String, bool), Vec<&PersonVote>> = IndexMap::new();
    for vote in votes {
        let motion = parse_motion(&vote.division.name);
        let key = match motion.subject.filter(|_| motion.bill) {
            Some(bill) => (bill, true),
            None => (kind_words(&motion.kind), false),
        };
        groups.entry(key).or_default().push(vote);
    }
    // A stable sort leaves the most recent first among equals.
    groups.sort_by(|_, a, _, b| b.len().cmp(&a.len()));
    let named: Vec<String> = groups
        .iter()
        .filter(|(_, votes)| votes.len() >= MIN_DIVISIONS)
        .take(SHOWN)
        .map(|((name, bill), votes)| {
            let count = Count::of(votes.iter().copied());
            let name = match bill {
                true => bills(data, name),
                false => esc(name),
            };
            format!("{name} (aye {}, no {})", count.ayes, count.noes)
        })
        .collect();
    (!named.is_empty()).then(|| format!("Voted most often on {}.", list(&named)))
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
                side(v.vote),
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

fn side(vote: Vote) -> &'static str {
    match vote {
        Vote::Aye => "aye",
        Vote::No => "no",
    }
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

    /// The facts for votes given as a division's name, aye or not, crossed or
    /// not, with plain text for links.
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
        let tag = Regex::new("<[^>]+>").unwrap();
        facts(&sample(), &votes, independent)
            .iter()
            .map(|fact| tag.replace_all(fact, "").into_owned())
            .collect()
    }

    #[test]
    fn each_fact_is_a_count_of_the_votes() {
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
        votes.extend([(detail, false, false); 4]);
        votes.extend(
            [(
                "Documents \u{2014} Census; Order for the Production of Documents",
                true,
                false,
            ); 3],
        );
        assert_eq!(
            read(&votes, false),
            [
                "Took part in 3 votes to pass a bill (third readings): aye in 2 and no in 1. The no vote was on the Beta Bill 2026 and the Gamma Levy Bill 2026.",
                "Voted most often on the Alpha Bill 2026 (aye 1, no 4) and orders to produce documents (aye 3, no 0).",
                "Voted against their party's majority once: aye on Water (matters of urgency, 12 Aug 2026).",
            ]
        );
        // An independent has no party majority to vote against.
        assert_eq!(read(&votes, true).len(), 2);
        assert!(
            read(&votes[..9], false).is_empty(),
            "too few votes to sum up"
        );
    }

    #[test]
    fn one_sided_and_level_counts_name_no_rarer_side() {
        let third = |n: usize| format!("Bills \u{2014} Bill {n} Bill 2026; Third Reading");
        let names: Vec<String> = (0..10).map(third).collect();
        let all: Vec<(&str, bool, bool)> =
            names.iter().map(|n| (n.as_str(), false, false)).collect();
        assert_eq!(
            read(&all, false),
            ["Took part in 10 votes to pass a bill (third readings): no in all 10."]
        );
        let level: Vec<(&str, bool, bool)> = names
            .iter()
            .enumerate()
            .map(|(i, n)| (n.as_str(), i % 2 == 0, false))
            .collect();
        assert_eq!(
            read(&level, false),
            ["Took part in 10 votes to pass a bill (third readings): aye in 5 and no in 5."]
        );
    }
}

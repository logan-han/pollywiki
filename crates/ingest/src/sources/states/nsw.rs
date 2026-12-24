//! New South Wales. The Parliament's site turns automated readers away, and
//! has given this one a key to its downloadable lists. Its page of them links
//! a spreadsheet for each house, kept up separately and renamed with each
//! edition, so each is found by the words it is linked with. A row names a
//! member's party, electorate and ministry; columns are found by their
//! headings, so a layout that moves them still reads, and one that drops
//! them says which.

use super::{split_offices, RollChamber, RollMember};
use crate::endpoints::Endpoints;
use crate::html::strip_html;
use crate::http::{fetch_bytes, fetch_text};
use crate::office;
use crate::store::Store;
use anyhow::{anyhow, bail, Result};
use regex::Regex;
use std::sync::LazyLock;

const PAGE: &str = "/members-and-electorates/members-and-ministers/downloadable-lists";

/// Each house and the words its list is linked with.
const LISTS: [(&str, &str); 2] = [
    (
        "legislative-assembly",
        "Members of the Legislative Assembly",
    ),
    ("legislative-council", "Members of the Legislative Council"),
];

pub async fn read(store: &Store, endpoints: &Endpoints, key: &str) -> Result<Vec<RollChamber>> {
    let source = format!("{}{PAGE}", endpoints.nsw_parliament);
    // The names the Parliament's firewall knows this reader by. They are for
    // its own host alone.
    let mut opts = endpoints
        .opts(1500)
        .with_header("x-client-id", "client-c")
        .with_header("x-api-key", key);
    opts.stay_on_host = true;
    let page = fetch_text(&source, &opts).await?;
    let mut chambers = Vec::new();
    for (slug, label) in LISTS {
        let link = list_link(&page, label)
            .ok_or_else(|| anyhow!("no spreadsheet linked as \"{label}\" from {source}"))?;
        let url = reqwest::Url::parse(&source)?.join(&link)?;
        if !url
            .as_str()
            .starts_with(&format!("{}/", endpoints.nsw_parliament))
        {
            bail!("the list linked as \"{label}\" is on another site");
        }
        let file = fetch_bytes(url.as_str(), &opts).await?;
        let rows = rows(&file)?;
        let kind = if file.starts_with(b"PK") {
            "xlsx"
        } else {
            "csv"
        };
        store
            .put_raw(&format!("raw/states/nsw/{slug}.{kind}"), &file)
            .await?;
        chambers.push(RollChamber {
            slug: slug.to_string(),
            source: source.clone(),
            members: members(&rows).map_err(|err| anyhow!("{label}: {err}"))?,
        });
    }
    Ok(chambers)
}

/// The address of the spreadsheet linked with these words. The page links
/// each list as a PDF too, in other words.
fn list_link(page: &str, label: &str) -> Option<String> {
    static LINK: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"(?is)<a\b[^>]*?href="([^"]+\.(?:xlsx|csv))(?:\?[^"]*)?"[^>]*>(.*?)</a>"#)
            .unwrap()
    });
    LINK.captures_iter(page)
        .find(|link| strip_html(&link[2]).eq_ignore_ascii_case(label))
        .map(|link| strip_html(&link[1]))
}

/// A list's rows, whether it came as an Excel file or as CSV: the Parliament
/// publishes both.
fn rows(file: &[u8]) -> Result<Vec<Vec<String>>> {
    if file.starts_with(b"PK") {
        return office::sheet(file, "the member list");
    }
    let text = String::from_utf8_lossy(file);
    csv::ReaderBuilder::new()
        .flexible(true)
        .has_headers(false)
        .from_reader(text.trim_start_matches('\u{feff}').as_bytes())
        .records()
        .map(|row| Ok(row?.iter().map(str::to_string).collect()))
        .collect()
}

fn members(rows: &[Vec<String>]) -> Result<Vec<RollMember>> {
    let (headings, rows) = rows.split_first().ok_or_else(|| anyhow!("no rows"))?;
    let column = |name: &str| {
        headings
            .iter()
            .position(|h| h.trim().eq_ignore_ascii_case(name))
            .ok_or_else(|| anyhow!("no {name} column"))
    };
    let (given, surname) = (column("NAME")?, column("SURNAME")?);
    let (party, seat, ministry) = (column("PARTY")?, column("ELECTORATE")?, column("MINISTRY")?);
    let cell = |row: &[String], at: usize| row.get(at).map_or(String::new(), |c| c.trim().into());
    Ok(rows
        .iter()
        .filter(|row| !cell(row, surname).is_empty())
        .map(|row| RollMember {
            name: format!("{} {}", cell(row, given), cell(row, surname))
                .trim()
                .to_string(),
            party: cell(row, party),
            seat: Some(cell(row, seat)).filter(|s| !s.is_empty()),
            since: None,
            offices: split_offices(&cell(row, ministry)),
            profile: None,
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_http::{Response, TestServer};

    const LISTS_PAGE: &str = r#"<ul>
        <li><a href="/_media/lists/List-of-Members-No-50.pdf">List of members of the Legislative Assembly</a></li>
        <li><a class="x" href="/_media/lists/both-house-members-July-2026-1.xlsx">Members of both Houses</a></li>
        <li><a class="x" href="/_media/lists/la-members-July-2026.xlsx"><span>Members of the
            Legislative&nbsp;Assembly</span></a></li>
        <li><a href="/_media/lists/lc-members-nov-26.csv?v=2">Members of the Legislative Council</a></li>
        </ul>"#;

    /// The Council's list as the Parliament lays it out: a byte-order mark,
    /// its own headings, and rows that run on past them.
    const COUNCIL: &str = "\u{feff}INITIALS,NAME,SURNAME,TITLE,POST-NOMINALS,SALUTATION,PARTY,ELECTORATE,MINISTRY,CONTACT ADDRESS EMAIL\n\
        M.,Morgan,Rossi,The Hon.,MLC,Ms Rossi,\"Shooters, Fishers and Farmers Party\",,,office@example.org\n\
        J.,Jordan,Nguyen,The Hon.,MLC,Mr Nguyen,Liberal Party,,Parliamentary Secretary,office@example.org,,,extra\n\
        ,,,,,,,,,\n";

    /// The Assembly's, as an Excel file with its empty cells left out.
    fn assembly() -> Vec<u8> {
        let cell = |at: &str, text: &str| {
            format!("<c r=\"{at}\" t=\"inlineStr\"><is><t>{text}</t></is></c>")
        };
        let headings = [
            ("A1", "INITIALS"),
            ("B1", "NAME"),
            ("C1", "SURNAME"),
            ("G1", "PARTY"),
            ("H1", "ELECTORATE"),
            ("I1", "MINISTRY"),
        ];
        let row = [
            ("B2", "Alex"),
            ("C2", "Paterson"),
            ("G2", "Australian Labor Party"),
            ("H2", "Sampleford"),
            ("I2", "Premier and Minister for Western Sydney"),
        ];
        let line = |cells: &[(&str, &str)]| -> String {
            cells.iter().map(|(at, text)| cell(at, text)).collect()
        };
        let sheet = format!(
            "<worksheet><sheetData><row r=\"1\">{}</row><row r=\"2\">{}</row></sheetData></worksheet>",
            line(&headings),
            line(&row)
        );
        office::file(&[("xl/worksheets/sheet1.xml", &sheet)])
    }

    #[tokio::test]
    async fn each_house_is_read_from_the_list_linked_by_its_name() {
        let server = TestServer::start(|req| {
            if req.header("x-api-key") != Some("the key") || req.header("x-client-id").is_none() {
                return Response::status(403, "Access Denied");
            }
            match req.path.as_str() {
                path if path.ends_with("/downloadable-lists") => Response::html(LISTS_PAGE),
                "/_media/lists/la-members-July-2026.xlsx" => {
                    Response::bytes(assembly(), "application/octet-stream")
                }
                "/_media/lists/lc-members-nov-26.csv" => Response::text(COUNCIL),
                other => Response::status(404, other),
            }
        });
        let endpoints = Endpoints {
            nsw_parliament: server.base.clone(),
            ..Endpoints::at(&server.base)
        };
        let store = Store::scratch("states-tests", "nsw");
        let chambers = read(&store, &endpoints, "the key").await.expect("read");

        assert_eq!(chambers[0].slug, "legislative-assembly");
        let premier = &chambers[0].members[0];
        assert_eq!(premier.name, "Alex Paterson");
        assert_eq!(premier.party, "Australian Labor Party");
        assert_eq!(premier.seat.as_deref(), Some("Sampleford"));
        assert_eq!(premier.offices, ["Premier", "Minister for Western Sydney"]);

        assert_eq!(chambers[1].slug, "legislative-council");
        assert_eq!(chambers[1].members.len(), 2, "a blank row is no member");
        let rossi = &chambers[1].members[0];
        assert_eq!(rossi.name, "Morgan Rossi");
        assert_eq!(rossi.party, "Shooters, Fishers and Farmers Party");
        assert!(rossi.seat.is_none(), "elected state-wide");
        assert!(chambers[1].source.ends_with("/downloadable-lists"));
        assert_eq!(server.hits(), 3, "the page and the two lists");
        assert_eq!(store.list("raw/states/nsw/").await.unwrap().len(), 2);
    }

    #[tokio::test]
    async fn the_key_goes_to_the_parliaments_own_host_alone() {
        // A list hosted elsewhere, and one its own host redirects elsewhere.
        let other = TestServer::start(|_| Response::text(COUNCIL));
        let away = format!("{}/lists/members.csv", other.base);
        let linked = LISTS_PAGE.replace("/_media/lists/la-members-July-2026.xlsx", &away);
        let server = TestServer::start(move |_| Response::html(linked.clone()));
        let at = |base: &str| Endpoints {
            nsw_parliament: base.to_string(),
            ..Endpoints::at(base)
        };
        let store = Store::scratch("states-tests", "nsw-elsewhere");
        let err = read(&store, &at(&server.base), "the key")
            .await
            .unwrap_err();
        assert!(err.to_string().contains("on another site"), "{err}");

        let server = TestServer::start(move |_| Response::redirect(&away));
        let err = read(&store, &at(&server.base), "the key")
            .await
            .unwrap_err();
        assert!(err.to_string().contains("302"), "{err}");
        assert_eq!(other.hits(), 0, "the other host was never asked");
    }

    #[test]
    fn a_list_without_a_column_it_needs_says_which() {
        let list = rows(b"NAME,SURNAME,ELECTORATE,MINISTRY\nJane,Smith,Sampleford,\n").unwrap();
        assert_eq!(members(&list).unwrap_err().to_string(), "no PARTY column");
        assert!(list_link(LISTS_PAGE, "Ministers").is_none());
    }
}

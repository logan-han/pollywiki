use super::*;

// Pagefind's interface on /search/, labelled, announced and kept in the URL.
static SEARCH_JS: LazyLock<String> =
    LazyLock::new(|| js_without_comment_lines(include_str!("../../assets/js/search.js")));

pub fn search_page() -> Page {
    let mut body = String::new();
    body.push_str("<div class=\"masthead\"><h1 id=\"search-heading\">Search the record</h1><p class=\"lede\">People, divisions, bills, electorates and parties.</p></div>");
    body.push_str("<link href=\"/pagefind/pagefind-ui.css\" rel=\"stylesheet\"><script src=\"/pagefind/pagefind-ui.js\"></script><p id=\"search-status\" class=\"visually-hidden\" role=\"status\"></p><div id=\"search\"></div>");
    let mut page = Page::new(
        "Search",
        Some(
            "Search people, divisions, bills and electorates across Australia's parliaments."
                .to_string(),
        ),
        "/search/",
        body,
    );
    page.page_script = Some(SEARCH_JS.as_str());
    // A search box holds no record of its own, and indexed result pages are
    // exactly what search engines ask you not to publish.
    page.robots = Some("noindex, follow");
    page
}

pub fn not_found() -> Page {
    let body = "<div class=\"masthead\"><h1>Not on the record.</h1><p class=\"motto\">This page doesn't exist. Try <a href=\"/search/\">searching the record</a> or start from the <a href=\"/\">front page</a>.</p></div>".to_string();
    let mut page = Page::new("Page not found", None, "/404/", body);
    page.robots = Some("noindex, follow");
    page
}

pub fn about_index(data: &SiteData) -> Page {
    let body = concat!(
        "<div class=\"masthead\"><h1>About pollywiki</h1>",
        "<p class=\"lede\">pollywiki is a public register of Australia's nine parliaments, federal, state and territory: who sits in each and the bills before them. For federal parliament it also keeps every division vote and the results of the elections that put its members there.</p></div>",
        "<p><strong>This service does not evaluate politicians or laws.</strong> There are no scores, rankings, endorsements or opinions here. Every page is generated automatically from official public records, reproduced faithfully, and every figure links back to its source. Where a number needs interpretation (like attendance), the limits of the official record are stated next to it.</p>",
        "<h2>What powers it</h2>",
        "<p>Data comes from the Parliament of Australia, the eight state and territory parliaments, the Australian Electoral Commission, the Federal Register of Legislation, the Independent Parliamentary Expenses Authority, the Australian Bureau of Statistics, the OpenAustralia Foundation's <a href=\"https://theyvoteforyou.org.au\">They Vote For You</a>, and Wikidata. Full details, licences and sync times are on the <a href=\"/about/data-sources/\">data sources</a> page. The site rebuilds automatically after each sync.</p>",
        "<h2>Who runs it</h2>",
        "<p>pollywiki is an independent, non-commercial project run by <a href=\"https://han.life\">Logan Han</a>. It is not affiliated with the Parliament of Australia, the AEC, any party or any candidate. The <a href=\"https://github.com/logan-han/pollywiki\">source code is open</a>.</p>",
        "<p>Found something wrong? <a href=\"/about/corrections/\">Request a correction.</a></p>",
    )
    .to_string();
    const DESCRIPTION: &str = "What pollywiki is, what it is not, and how it works.";
    let mut page = Page::new("About", Some(DESCRIPTION.to_string()), "/about/", body);
    page.jsonld = Some(jsonld_script(vec![
        about_page(&data.site_url, "About", DESCRIPTION, "/about/"),
        breadcrumb(&data.site_url, &[("pollywiki", "/"), ("About", "/about/")]),
    ]));
    page
}

/// The terms a state or territory parliament publishes its member list
/// under, as its own site states them.
fn state_licence(parliament: &StateParliament) -> &'static str {
    if parliament.chambers.is_empty() {
        return "Not read";
    }
    match parliament.state {
        StateCode::VIC => {
            "All rights reserved; the facts of membership reproduced with acknowledgement"
        }
        StateCode::ACT => "CC BY-NC-ND 4.0, Legislative Assembly for the ACT",
        StateCode::QLD | StateCode::SA | StateCode::TAS => {
            "No licence stated; the facts of membership reproduced with acknowledgement"
        }
        StateCode::NSW => {
            "Read with a key the Parliament gave this site; the facts of membership reproduced with acknowledgement"
        }
        StateCode::WA | StateCode::NT => {
            "Downloaded by hand; the facts of membership reproduced with acknowledgement"
        }
    }
}

/// The terms a parliament's bills are read under, where its bills are read.
fn state_bills_licence(state: StateCode) -> &'static str {
    match state {
        StateCode::VIC => {
            "Victorian Legislation: all rights reserved; the facts of each bill reproduced with acknowledgement"
        }
        StateCode::QLD => "Queensland Legislation: CC BY 4.0",
        StateCode::ACT => "ACT Legislation Register: CC BY 4.0, \u{a9} Australian Capital Territory",
        StateCode::NT => {
            "NT Legislation: published under its terms of use, never as the official version"
        }
        _ => "No licence stated; the facts of each bill reproduced with acknowledgement",
    }
}

/// What a bill's page owes its source beyond the usual acknowledgement, in
/// the words the source's licence asks for. `read` is the day of download.
pub(super) fn state_bills_credit(state: StateCode, read: &str) -> String {
    match state {
        StateCode::QLD => format!(
            " Sourced from the Queensland Legislation website at {read}. For the latest information on Queensland Government legislation please go to <a href=\"https://www.legislation.qld.gov.au\">https://www.legislation.qld.gov.au</a>."
        ),
        StateCode::ACT => " Register material \u{a9} Australian Capital Territory, CC BY 4.0.".to_string(),
        StateCode::NT => {
            " This is not an official version of the legislation; the official version is the NT Legislation database's.".to_string()
        }
        _ => String::new(),
    }
}

pub fn data_sources(data: &SiteData) -> Page {
    struct Source {
        key: &'static str,
        name: &'static str,
        what: &'static str,
        licence: &'static str,
        link: &'static str,
    }
    const SOURCES: [Source; 9] = [
        Source {
            key: "wikidata",
            name: "Wikidata & Wikimedia Commons",
            what: "Federal members of both chambers, parliamentary groups, seats and photos; state and territory members' photos.",
            licence: "CC0 (data); photos individually licensed and credited on each page",
            link: "https://www.wikidata.org",
        },
        Source {
            key: "tvfy",
            name: "They Vote For You (OpenAustralia Foundation)",
            what: "Divisions and every individual vote, derived from the official Hansard.",
            licence: "Open Database Licence (ODbL) 1.0",
            link: "https://theyvoteforyou.org.au",
        },
        Source {
            key: "aph-bills",
            name: "Parliament of Australia",
            what: "Bills of every parliament since the 40th (2002), their progress and their documents, and the explanatory memorandum of any bill not yet summarised.",
            licence: "Commonwealth of Australia; reproduced fairly and accurately with acknowledgement",
            link: "https://www.aph.gov.au",
        },
        Source {
            key: "aec-disclosures",
            name: "AEC Transparency Register",
            what: "Parties' and members' annual returns, the donations party returns itemise, and candidates' election returns.",
            licence: "CC BY 4.0 © Commonwealth of Australia (AEC)",
            link: "https://transparency.aec.gov.au",
        },
        Source {
            key: "ipea",
            name: "Independent Parliamentary Expenses Authority",
            what: "Each parliamentarian's expenses for the latest four quarters, by IPEA category.",
            licence: "CC BY 3.0 AU, via data.gov.au",
            link: "https://www.ipea.gov.au",
        },
        Source {
            key: "boundaries",
            name: "Australian Bureau of Statistics",
            what: "Electorate maps, from the ABS's yearly approximation of each division's boundary.",
            licence: "CC BY 4.0 © Commonwealth of Australia (ABS)",
            link: "https://www.abs.gov.au/statistics/standards/australian-statistical-geography-standard-asgs-edition-3/jul2021-jun2026/non-abs-structures/commonwealth-electoral-divisions",
        },
        Source {
            key: "legislation",
            name: "Federal Register of Legislation",
            what: "The Act each passed bill became: its number, assent date and status.",
            licence: "CC BY 4.0, sourced from the Federal Register of Legislation",
            link: "https://www.legislation.gov.au",
        },
        Source {
            key: "aec",
            name: "Australian Electoral Commission",
            what: "Federal election results: House by electorate and Senate by state, from 2004 including by-elections.",
            licence: "CC BY 4.0 © Commonwealth of Australia",
            link: "https://results.aec.gov.au",
        },
        Source {
            key: "handbook",
            name: "Parliamentary Handbook",
            what: "Careers before parliament, qualifications, ministries, shadow ministries, positions held, committee service and when each division was established.",
            licence: "Commonwealth of Australia; reproduced fairly and accurately with acknowledgement",
            link: "https://handbook.aph.gov.au",
        },
    ];

    let mut body = String::new();
    body.push_str("<div class=\"masthead\"><h1>Data sources</h1><p class=\"lede\">Everything on this site is generated from the sources below. Nothing is written by hand and nothing is edited after ingestion.</p></div>");
    body.push_str(&table_scroll("Data sources"));
    body.push_str("<table><thead><tr><th scope=\"col\">Source</th><th scope=\"col\">Used for</th><th scope=\"col\">Licence</th><th scope=\"col\">Last synced</th></tr></thead><tbody>");
    let last_synced = |key: &str| match data.meta.sources.get(key) {
        Some(status) => format!(
            "{}{}",
            format_date(&iso_day(&status.last_sync)),
            if status.ok { "" } else { " (failed)" }
        ),
        None => "not yet".to_string(),
    };
    for s in &SOURCES {
        body.push_str(&format!(
            "<tr><td><a href=\"{}\">{}</a></td><td>{}</td><td>{}</td><td class=\"num\">{}</td></tr>",
            s.link,
            esc(s.name),
            s.what,
            s.licence,
            last_synced(s.key),
        ));
    }
    body.push_str("</tbody></table></div>");

    if !data.states.is_empty() {
        body.push_str("<h2 id=\"states\">State and territory parliaments</h2><p>Each parliament's members, parties, seats and offices are read from the member list that parliament publishes, and its bills from the official record of them that it or its legislation register keeps. Only those facts are reproduced: no photos, biographies or other material from the parliaments' sites. Members' photos, where shown, come from Wikimedia Commons under free licences, found through Wikidata as federal members' are.</p>");
        body.push_str(&table_scroll("State and territory sources"));
        body.push_str("<table><thead><tr><th scope=\"col\">Parliament</th><th scope=\"col\">Read from</th><th scope=\"col\">Licence</th><th scope=\"col\">Last synced</th></tr></thead><tbody>");
        for parliament in &data.states {
            let mut read_from = if parliament.chambers.is_empty() {
                esc(parliament.unavailable.as_deref().unwrap_or("Not read yet."))
            } else {
                let lists = parliament
                    .chambers
                    .iter()
                    .map(|c| format!("<a href=\"{}\">{}</a>", esc_attr(&c.source), esc(&c.name)))
                    .collect::<Vec<_>>()
                    .join(", ");
                match parliament.hand_listed {
                    Some(_) => format!("{lists} (downloaded by hand)"),
                    None => lists,
                }
            };
            if let Some(source) = &parliament.bills_source {
                read_from.push_str(&format!(
                    "<br>Bills: <a href=\"{}\">{}</a>",
                    esc_attr(&source.url),
                    esc(&source.name)
                ));
            }
            let mut licence = state_licence(parliament).to_string();
            let mut synced = last_synced(&format!(
                "{}-parliament",
                parliament.state.as_str().to_lowercase()
            ));
            if parliament.bills_source.is_some() {
                licence.push_str(&format!(
                    "<br>Bills: {}",
                    state_bills_licence(parliament.state)
                ));
                synced.push_str(&format!(
                    "<br>{}",
                    last_synced(&format!(
                        "{}-bills",
                        parliament.state.as_str().to_lowercase()
                    ))
                ));
            }
            body.push_str(&format!(
                "<tr><td><a href=\"{}\">{}</a></td><td>{read_from}</td><td>{licence}</td><td class=\"num\">{synced}</td></tr>",
                esc_attr(&parliament.url),
                esc(&parliament.name),
            ));
        }
        body.push_str("</tbody></table></div>");
    }
    body.push_str("<h2>Attribution and reuse</h2><p>Voting data is used under the ODbL: it is attributed on every page where it appears and derived data remains open. Election figures are © Commonwealth of Australia (AEC), CC BY 4.0, and this site does not use AEC branding. Parliamentary material is reproduced fairly and accurately with acknowledgement and without any implication of parliamentary endorsement. Photos come only from Wikimedia Commons under free licences, with the photographer credited on the page where the photo appears.</p>");
    body.push_str("<p>The site's own code is <a href=\"https://github.com/logan-han/pollywiki\">open source on GitHub</a>.</p>");
    const DESCRIPTION: &str =
        "Where every figure on pollywiki comes from, its licence and when it last synced.";
    let mut page = Page::new(
        "Data sources",
        Some(DESCRIPTION.to_string()),
        "/about/data-sources/",
        body,
    );
    page.jsonld = Some(jsonld_script(vec![
        about_page(
            &data.site_url,
            "Data sources",
            DESCRIPTION,
            "/about/data-sources/",
        ),
        breadcrumb(
            &data.site_url,
            &[
                ("pollywiki", "/"),
                ("About", "/about/"),
                ("Data sources", "/about/data-sources/"),
            ],
        ),
    ]));
    page
}

pub fn methodology(data: &SiteData) -> Page {
    let body = concat!(
        "<div class=\"masthead\"><h1>Methodology</h1>",
        "<p class=\"lede\">pollywiki publishes official records verbatim plus simple arithmetic. This page defines every derived figure that appears on the site.</p></div>",
        "<h2>Divisions voted</h2>",
        "<p>\"Voted in <em>n</em> of <em>m</em> divisions\" counts the divisions in the member's own chamber held while they sat (<em>m</em>) and the divisions where their name appears in the ayes or noes (<em>n</em>). A member sworn in at a by-election, or one who has since left, is measured against their own time in the seat, not the whole parliament.</p>",
        "<p><strong>Absence is not abstention.</strong> The official record does not distinguish pairing arrangements, approved leave, ministerial or committee duties, or illness from any other reason for not voting. A low attendance figure is not, by itself, evidence of anything. This caveat is shown wherever the figure appears.</p>",
        "<h2>Votes against party majority (\"crossed\")</h2>",
        "<p>For each division, each parliamentary group's majority position is the side (aye or no) with more of that group's votes. A member's vote is marked \"crossed\" when it lands on the other side. Groups that split evenly have no majority position, so no vote in that division is marked. Independents have no group majority and are never marked.</p>",
        "<h2 id=\"in-brief\">Voting record in brief</h2>",
        "<p>Each member's page opens with a few counts of the votes listed on it, worked out as the page is built. The first is of third readings, the divisions that pass a bill. The second is of the bills and kinds of motion they voted on most often, with their ayes and noes. A bill's count takes in every division on it, amendments and debate limits as well as readings, so voting no most often on a bill is not the same as opposing it. The last is of votes against the majority of their own party, where there are any.</p>",
        "<h2>Chamber composition</h2>",
        "<p>Seat counts group members by the party they sit with now: the group recorded on Wikidata, corrected by They Vote For You's current member list for anyone who has changed party since. Coalition members are shown as one group. Counts reflect current sitting members, not the election result.</p>",
        "<h2>Election percentages</h2>",
        "<p>First preference and two-candidate-preferred percentages are computed from AEC final totals per electorate. Candidate shares are of formal votes, the base the AEC's own percentages and swings use. Informal ballots are shown after the candidates as a share of all ballots cast, beside the AEC's swing in informality. Swing figures are the AEC's own published swings.</p>",
        "<h2>Senate results</h2>",
        "<p>A senator's election history gives their group's first preferences as a share of the state's formal vote: above-the-line votes for the group plus every group candidate's own first preferences, over all formal votes in the state. Most Senate votes are cast for a group, so a candidate's personal count would understate the support they were elected on. Places elected are the AEC's order of election.</p>",
        "<h2>Results at each election</h2>",
        "<p>An electorate's list of past results names the winner of every contest for a division of that name since 2004, with their share of the two-candidate-preferred count where the AEC published one. Each contest was held on the boundaries then in force, so the list follows a name, not an unchanged area. Election history on a profile is matched by name within the member's state; a candidate on the roll under a longer first name (\"Raffaele\" for \"Raff\") counts only where exactly one member fits.</p>",
        "<h2>Expenses</h2>",
        "<p>Parliamentary expenses are IPEA's published transactions, summed per parliamentarian and per IPEA category for each of the latest four quarters and rounded to the dollar. Travel distances, office locations and roles differ, so totals are not compared or ranked.</p>",
        "<h2>Funding disclosures</h2>",
        "<p>Party returns are listed as lodged with the AEC, one row per return, never added together: a party's branches lodge separately and money passed between them counts in each. Donations are the gifts a party's returns list as donations received, summed by donor across the party's returns for the latest financial year. A member's returns are matched by name with titles removed; candidate returns as election history is.</p>",
        "<h2 id=\"states\">State and territory parliaments</h2>",
        "<p>Each state and territory parliament's members are read from the member list that parliament publishes, and nothing else: who sits in which chamber, for which party, for which seat, and the offices the list gives them. A member who leaves drops off at the next reading, and a seat the list leaves empty is shown as vacant.</p>",
        "<p>Seats are counted by the party each parliament lists a member under, with a state branch counted as its party. A chamber's majority is more than half of all its seats, vacancies included, so a party can hold most of the members sitting today and still lack a majority. The Premier or Chief Minister is the member the parliament's list gives that office.</p>",
        "<p>Where a parliament's website turns away automated readers, its member list is downloaded by hand from that site about once a month, and its page says so and dates the list by the day it was downloaded. Until a download is filed, its place on the site says why the list cannot be read and links to the parliament's own list. The Parliament of New South Wales turns automated readers away too, but has given this site a key to its lists, so they are read each night.</p>",
        "<p>Each state and territory parliament's bills are read from the official list of them that the parliament or its legislation register publishes: title, the chamber it began in, who introduced it, where it stands and the dated steps it took. How far a bill has come is shown as for federal bills, in four stages for a parliament of two chambers and three for a parliament of one, worked out from those steps and the list's own status. State bills carry no machine-written summaries.</p>",
        "<p>For the states and territories there are no voting records or election results yet: only federal parliament has a source that records every vote in a form this site can read.</p>",
        "<h2>Bills</h2>",
        "<p>Federal bills are kept from the 40th Parliament, which opened in 2002, the first whose bills the Parliament summarised throughout. Each bill stays with the parliament it was introduced in: one that lapsed when that parliament was dissolved is shown as the record has it, and a bill introduced again later is a new bill. Divisions, and so members' voting records, run from the opening of the 48th Parliament only.</p>",
        "<h2>Maps</h2>",
        "<p>Electorate maps draw the ABS's approximation of each division, built from mesh blocks, simplified to what the map can show. The AEC's own maps show the legal boundary.</p>",
        "<h2>AI summaries and notes</h2>",
        "<p>Machine-written text appears in three places, always labelled \"AI-generated\".</p>",
        "<p><strong>Bill context.</strong> Each bill's page explains the official summary in plain terms. General knowledge of Australian parliamentary practice is used to explain the mechanism (what an appropriation bill is, for example); anything specific to the bill comes from its official summary only. Until APH publishes a summary, the note is written from the opening of the bill's explanatory memorandum instead, the document tabled with the bill to explain it, and says so. A memorandum makes its sponsor's case, so a note written from one says only what the bill would do, never why, and it is rewritten from the official summary once that appears. A bill with neither gets no note.</p>",
        "<p><strong>Division context.</strong> They Vote For You provides written context for most bill votes; for procedural motions their context field is a raw Hansard excerpt. For those, a one-to-two sentence note explains what the bill, amendment or motion was about and what question was being decided, grounded on that excerpt and the official bill summaries. It never restates the result, which the page already shows, and links to the full record.</p>",
        "<p><strong>Series of divisions.</strong> When a chamber divides on one matter several times in a sitting day, the home page and the divisions index fold those divisions into one entry; the index's counts are still of divisions, not entries. On the home page each vote in a series is labelled with the first sentence of its context: They Vote For You's where volunteers have written it, otherwise the machine-written division note, marked AI. The sequence of amendments put and lost before the question itself then reads as one story. The divisions index names each vote by its official stage, or by its division number, and describes none.</p>",
        "<p>AI text is never part of the record. If a summary or note misstates the record, <a href=\"/about/corrections/\">request a correction</a> and it will be regenerated or removed.</p>",
        "<h2>What this site never does</h2>",
        "<p>No scoring, no ranking, no summarising of speeches, no inference of positions from votes. Where They Vote For You provides a plain-English description of a motion, it is shown with explicit attribution to them.</p>",
    )
    .to_string();
    const DESCRIPTION: &str = "How every derived figure on pollywiki is computed, and what the official record cannot tell you.";
    let mut page = Page::new(
        "Methodology",
        Some(DESCRIPTION.to_string()),
        "/about/methodology/",
        body,
    );
    page.jsonld = Some(jsonld_script(vec![
        about_page(
            &data.site_url,
            "Methodology",
            DESCRIPTION,
            "/about/methodology/",
        ),
        breadcrumb(
            &data.site_url,
            &[
                ("pollywiki", "/"),
                ("About", "/about/"),
                ("Methodology", "/about/methodology/"),
            ],
        ),
    ]));
    page
}

pub fn corrections(data: &SiteData) -> Page {
    let body = concat!(
        "<div class=\"masthead\"><h1>Corrections</h1>",
        "<p class=\"lede\">Every page here is generated from official sources, but pipelines have bugs and sources have errors. If anything on this site is wrong, incomplete or misleading, report it and it will be fixed or taken down quickly.</p></div>",
        "<h2>How to report</h2>",
        "<p><a href=\"https://github.com/logan-han/pollywiki/issues\">Open an issue on GitHub</a> with a link to the affected page and, if you can, a link to the official record that shows the correct information.</p>",
        "<h2>What happens</h2>",
        "<p>Reports about a person are treated with priority. If a claim about a person cannot be verified against the official source promptly, the content is removed while it is checked. Corrections are applied at the data pipeline level so they cannot regress on the next sync.</p>",
        "<h2>Upstream errors</h2>",
        "<p>Where the error is in the source itself (Hansard, the AEC, Wikidata or They Vote For You), it needs fixing there; this site will pick up the fix on the next sync. Reports are forwarded upstream where possible.</p>",
    )
    .to_string();
    const DESCRIPTION: &str = "How to report an error on pollywiki and what happens next.";
    let mut page = Page::new(
        "Corrections",
        Some(DESCRIPTION.to_string()),
        "/about/corrections/",
        body,
    );
    page.jsonld = Some(jsonld_script(vec![
        about_page(
            &data.site_url,
            "Corrections",
            DESCRIPTION,
            "/about/corrections/",
        ),
        breadcrumb(
            &data.site_url,
            &[
                ("pollywiki", "/"),
                ("About", "/about/"),
                ("Corrections", "/about/corrections/"),
            ],
        ),
    ]));
    page
}

use crate::data::{format_date, iso_day, state_name, SiteData};
use crate::html::{esc, esc_attr};
use crate::strip::js_without_comment_lines;
use pollywiki_schema::StateCode;

pub const DEFAULT_DESCRIPTION: &str = "The record of Australia's nine parliaments, unedited: members, bills, votes and election results, federal, state and territory, generated from official sources.";

/// Site-wide share card, shipped as a static asset (assets/public/og-default.png).
pub const DEFAULT_OG_IMAGE: &str = "/og-default.png";

pub const DEFAULT_OG_IMAGE_ALT: &str = "pollywiki: the record of Australia's nine parliaments";

/// What an indexable page asks crawlers for. Pages that opt out set their own.
pub const INDEXED_ROBOTS: &str = "index, follow, max-image-preview:large";

const GTAG_SCRIPT: &str = "\n      window.dataLayer = window.dataLayer || []\n      function gtag() {\n        dataLayer.push(arguments)\n      }\n      gtag('js', new Date())\n      gtag('config', 'G-ZHJ3V1JWPX')\n    ";

/// What every page runs: the header's quick search and phone nav row, the
/// days its slots wait for, and the tab stop a sideways-scrolling table has
/// while it overflows. One file the browser keeps, as the stylesheet is: in
/// the pages themselves it was half of a bill page's weight. Each script has
/// a block of its own, so none can trip on another's names.
pub fn site_js() -> String {
    [
        include_str!("../assets/js/quick-search.js"),
        include_str!("../assets/js/freshness.js"),
        include_str!("../assets/js/table-scroll.js"),
    ]
    .map(|js| format!("{{\n{}}}\n", js_without_comment_lines(js)))
    .concat()
}

/// The files every page loads, by the content-hashed names they are written
/// under.
pub struct Assets {
    pub css: String,
    pub js: String,
}

/// The three latin subsets every page renders text with, the strip above the
/// header's mono among them; the rest load on demand.
const PRELOAD_FONTS: [&str; 3] = [
    "/_assets/fonts/source-serif-4-latin-opsz-normal.woff2",
    "/_assets/fonts/public-sans-latin-wght-normal.woff2",
    "/_assets/fonts/spline-sans-mono-latin-wght-normal.woff2",
];

/// Australia's nine parliaments, federal first and then the states and
/// territories in the order the Style Manual lists them, each under the
/// short form the Style Manual gives it. Every one is a peer in the header.
pub(crate) const PARLIAMENTS: [(&str, &str, &str); 9] = [
    ("Federal", "Parliament of Australia", "/federal/"),
    ("NSW", "New South Wales", "/states/nsw/"),
    ("Vic", "Victoria", "/states/vic/"),
    ("Qld", "Queensland", "/states/qld/"),
    ("WA", "Western Australia", "/states/wa/"),
    ("SA", "South Australia", "/states/sa/"),
    ("Tas", "Tasmania", "/states/tas/"),
    ("ACT", "Australian Capital Territory", "/states/act/"),
    ("NT", "Northern Territory", "/states/nt/"),
];

/// The federal parliament's sections. Their paths predate the other
/// parliaments, so they sit at the top level rather than under /federal/.
pub(crate) const FEDERAL_SECTIONS: [(&str, &str); 6] = [
    ("Overview", "/federal/"),
    ("People", "/people/"),
    ("Divisions", "/divisions/"),
    ("Bills", "/bills/"),
    ("Electorates", "/electorates/"),
    ("Parties", "/parties/"),
];

/// The parliament a page belongs to, as its link in the header: none for the
/// pages about the whole site, or about all the states at once.
pub(crate) fn parliament_of(path: &str) -> Option<&'static str> {
    if FEDERAL_SECTIONS
        .iter()
        .any(|(_, href)| path.starts_with(href))
    {
        return Some("/federal/");
    }
    PARLIAMENTS
        .iter()
        .skip(1)
        .map(|(_, _, href)| *href)
        .find(|href| path.starts_with(href))
}

/// How a nav link relates to the page it sits on: its own index is the page,
/// and anything under it is inside the section, which is not the same thing
/// to a screen reader ("People, current page" on a person's profile misleads).
pub(crate) fn nav_state(current: &str, href: &str) -> Option<&'static str> {
    if current == href {
        Some("page")
    } else if current.starts_with(href) {
        Some("true")
    } else {
        None
    }
}

fn source_label(name: &str) -> &str {
    match name {
        "wikidata" => "Wikidata",
        "aec" => "AEC",
        "aec-profiles" => "AEC profiles",
        "tvfy" => "They Vote For You",
        "aph-bills" => "APH bills",
        "handbook" => "Parliamentary Handbook",
        "legislation" => "Legislation Register",
        "ipea" => "IPEA expenses",
        "aec-disclosures" => "AEC disclosures",
        "boundaries" => "ABS boundaries",
        "nsw-parliament" => "NSW Parliament",
        "vic-parliament" => "Victorian Parliament",
        "qld-parliament" => "Queensland Parliament",
        "wa-parliament" => "WA Parliament",
        "sa-parliament" => "SA Parliament",
        "tas-parliament" => "Tasmanian Parliament",
        "act-parliament" => "ACT Assembly",
        "nt-parliament" => "NT Assembly",
        "state-photos" => "State member photos",
        "nsw-bills" => "NSW bills",
        "vic-bills" => "Victorian bills",
        "qld-bills" => "Queensland bills",
        "wa-bills" => "WA bills",
        "sa-bills" => "SA bills",
        "tas-bills" => "Tasmanian bills",
        "act-bills" => "ACT bills",
        "nt-bills" => "NT bills",
        other => other,
    }
}

/// The days the sources last synced without failing, each with the sources
/// that synced on it. The commonest day leads; a tie goes to the newer.
fn sync_days(data: &SiteData) -> Vec<(String, Vec<&str>)> {
    let mut days: Vec<(String, Vec<&str>)> = Vec::new();
    for (name, status) in data.meta.sources.iter().filter(|(_, s)| s.ok) {
        let date = iso_day(&status.last_sync);
        match days.iter_mut().find(|(d, _)| *d == date) {
            Some((_, names)) => names.push(source_label(name)),
            None => days.push((date, vec![source_label(name)])),
        }
    }
    days.sort_by(|a, b| b.1.len().cmp(&a.1.len()).then_with(|| b.0.cmp(&a.0)));
    days
}

/// How current the data is, in as few words as the syncs allow: the date
/// most sources last synced as one count, then by name only the sources that
/// synced on another day. A failed run is always named and says so in words
/// as well as in its hollow mark, so the state never rests on colour alone.
fn freshness(data: &SiteData) -> String {
    let days = sync_days(data);
    let mut out = String::new();
    for (i, (date, names)) in days.iter().enumerate() {
        let when = esc(&format_date(date));
        if i == 0 && names.len() > 1 {
            out.push_str(&format!(
                "<span class=\"ok\"><a href=\"/about/data-sources/\">{} sources</a> synced {when}</span>",
                names.len()
            ));
        } else {
            out.push_str(&format!(
                "<span class=\"ok\">{} · {when}</span>",
                esc(&names.join(", "))
            ));
        }
    }
    for (name, status) in data.meta.sources.iter().filter(|(_, s)| !s.ok) {
        out.push_str(&format!(
            "<span class=\"stale\">{} · {} · sync failed</span>",
            esc(source_label(name)),
            esc(&format_date(&iso_day(&status.last_sync)))
        ));
    }
    out
}

/// The freshness line's lead alone, for the strip above the header: the day
/// most sources last synced. The footer keeps the whole line, failures and all.
fn freshness_short(data: &SiteData) -> Option<String> {
    let days = sync_days(data);
    let (date, names) = days.first()?;
    let what = match names.as_slice() {
        [one] => esc(one),
        _ => format!("{} sources", names.len()),
    };
    Some(format!(
        "<a href=\"/about/data-sources/\">{what}</a> synced {}",
        esc(&format_date(date))
    ))
}

/// Every day that moves with the nightly run, as `/freshness.json`: the
/// markup for each slot, by the name in the slot's `data-fresh`. A page that
/// carried one of these itself would be a new file every night, uploaded and
/// kept again however little else in it had changed.
pub fn freshness_file(data: &SiteData) -> String {
    let register = data
        .meta
        .sources
        .get("legislation")
        .map(|s| format!(" at {}", esc(&format_date(&iso_day(&s.last_sync)))));
    let mut slots = serde_json::json!({
        "strip": freshness_short(data).unwrap_or_default(),
        "built": format!(" Built {}.", esc(&format_date(&iso_day(&data.meta.generated_at)))),
        "syncs": freshness(data),
        "register": register.unwrap_or_default(),
    });
    // The day each parliament's bills were read, which every one of its bill
    // pages gives; Queensland's licence asks for it a second time.
    for parliament in &data.states {
        let Some(source) = &parliament.bills_source else {
            continue;
        };
        let day = esc(&format_date(&iso_day(&source.listed_at)));
        let code = parliament.state.as_str().to_lowercase();
        slots[format!("{code}-read")] = format!(", read {day}").into();
        if parliament.state == StateCode::QLD {
            slots["qld-at"] = format!(" at {day}").into();
        }
    }
    slots.to_string()
}

/// The sections of the parliament a page belongs to, at the top of the page:
/// the same few tabs for every parliament, so a state's bills are as near to
/// hand as federal ones. A state shows a tab only for what has been read.
fn parliament_bar(data: &SiteData, path: &str) -> Option<String> {
    let home = parliament_of(path)?;
    let (name, sections): (String, Vec<(&str, String)>) = if home == "/federal/" {
        (
            "Parliament of Australia".to_string(),
            FEDERAL_SECTIONS
                .iter()
                .map(|(label, href)| (*label, href.to_string()))
                .collect(),
        )
    } else {
        let code = home.trim_matches('/').rsplit('/').next()?.to_uppercase();
        let parliament = StateCode::parse(&code).and_then(|s| data.state_parliament(s));
        let name = match parliament {
            Some(p) => p.name.clone(),
            None => state_name(&code)?.to_string(),
        };
        let mut sections = vec![("Overview", home.to_string())];
        if parliament.is_some_and(|p| !p.chambers.is_empty()) {
            sections.push(("Members", format!("{home}members/")));
        }
        if parliament.is_some_and(|p| !p.bills.is_empty()) {
            sections.push(("Bills", format!("{home}bills/")));
        }
        (name, sections)
    };
    let mut out = format!(
        "<nav class=\"parliament-bar\" aria-label=\"{}\"><a class=\"house-name\" href=\"{home}\">{}</a><span class=\"tabs\">",
        esc_attr(&name),
        esc(&name)
    );
    for (label, href) in &sections {
        // The overview is the parliament's own page, so everything else
        // inside it is not "in" the overview. A state member's page sits
        // under the parliament's path but belongs with its members.
        let state = if path == href {
            Some("page")
        } else if href.as_str() == home {
            None
        } else if *label == "Members" {
            path.strip_prefix(home)
                .is_some_and(|rest| !rest.is_empty() && !rest.starts_with("bills/"))
                .then_some("true")
        } else {
            nav_state(path, href)
        };
        out.push_str(&match state {
            Some(state) => format!("<a href=\"{href}\" aria-current=\"{state}\">{label}</a>"),
            None => format!("<a href=\"{href}\">{label}</a>"),
        });
    }
    out.push_str("</span></nav>");
    Some(out)
}

pub struct Page {
    pub title: String,
    pub description: Option<String>,
    /// URL path with trailing slash, e.g. "/people/anthony-albanese/".
    pub path: String,
    pub body: String,
    /// Rendered right before </main>, matching the authored script position.
    pub page_script: Option<&'static str>,
    pub footer_note: Option<String>,
    /// Site-relative override for the share card; falls back to the default.
    pub og_image: Option<String>,
    /// What the share card shows, for screen readers and for the crawlers that
    /// read image alternatives. Falls back to a description of the default card.
    pub og_image_alt: Option<String>,
    /// og:type — "profile" for people, "article" for divisions and bills.
    pub og_type: &'static str,
    /// Rendered as <script type="application/ld+json"> when set.
    pub jsonld: Option<String>,
    /// ISO date for the sitemap entry; omitted when the page has no natural one.
    pub lastmod: Option<String>,
    /// Robots directive for pages that should stay out of the index. A page
    /// carrying "noindex" is also left out of the sitemap.
    pub robots: Option<&'static str>,
}

impl Page {
    pub fn new(
        title: impl Into<String>,
        description: Option<String>,
        path: impl Into<String>,
        body: String,
    ) -> Self {
        Page {
            title: title.into(),
            description,
            path: path.into(),
            body,
            page_script: None,
            footer_note: None,
            og_image: None,
            og_image_alt: None,
            og_type: "website",
            jsonld: None,
            lastmod: None,
            robots: None,
        }
    }
}

pub fn render(data: &SiteData, assets: &Assets, page: &Page) -> String {
    let description = page.description.as_deref().unwrap_or(DEFAULT_DESCRIPTION);
    let title_tag = if page.title == "pollywiki" {
        page.title.clone()
    } else {
        format!("{} · pollywiki", page.title)
    };
    let origin = &data.site_url;
    let og_image = page.og_image.as_deref().unwrap_or(DEFAULT_OG_IMAGE);
    let image_alt = match (&page.og_image_alt, &page.og_image) {
        (Some(alt), _) => alt.clone(),
        // A page with its own card gets a card about it; everything else
        // shares the site-wide one.
        (None, Some(_)) => format!("pollywiki share card: {}", page.title),
        (None, None) => DEFAULT_OG_IMAGE_ALT.to_string(),
    };

    let mut out = String::with_capacity(page.body.len() + 8 * 1024);
    out.push_str("<!DOCTYPE html><html lang=\"en-AU\"><head><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width, initial-scale=1\"><title>");
    out.push_str(&esc(&title_tag));
    out.push_str("</title><meta name=\"description\" content=\"");
    out.push_str(&esc_attr(description));
    out.push_str("\">");
    // A page that stays out of the index says only that. Everything else asks
    // for the large image preview, which is what puts a share card next to the
    // result rather than a thumbnail.
    let robots = page.robots.unwrap_or(INDEXED_ROBOTS);
    out.push_str(&format!("<meta name=\"robots\" content=\"{robots}\">"));
    out.push_str("<meta name=\"theme-color\" content=\"#f6f3ec\"><meta name=\"theme-color\" content=\"#161513\" media=\"(prefers-color-scheme: dark)\"><link rel=\"icon\" href=\"/favicon.svg\" type=\"image/svg+xml\">");
    // The analytics tag is the only third-party origin on the page; opening
    // the connection alongside the fonts keeps it off the critical path.
    out.push_str("<link rel=\"preconnect\" href=\"https://www.googletagmanager.com\" crossorigin>");
    for font in PRELOAD_FONTS {
        out.push_str(&format!(
            "<link rel=\"preload\" href=\"{font}\" as=\"font\" type=\"font/woff2\" crossorigin>"
        ));
    }
    out.push_str("<link rel=\"canonical\" href=\"");
    out.push_str(&esc_attr(&format!("{origin}{}", page.path)));
    out.push_str("\"><link rel=\"alternate\" type=\"application/atom+xml\" title=\"pollywiki: divisions\" href=\"/divisions/feed.xml\"><link rel=\"alternate\" type=\"application/atom+xml\" title=\"pollywiki: bills\" href=\"/bills/feed.xml\"><meta property=\"og:title\" content=\"");
    out.push_str(&esc_attr(&page.title));
    out.push_str("\"><meta property=\"og:description\" content=\"");
    out.push_str(&esc_attr(description));
    out.push_str("\"><meta property=\"og:type\" content=\"");
    out.push_str(page.og_type);
    out.push_str("\"><meta property=\"og:url\" content=\"");
    out.push_str(&esc_attr(&format!("{origin}{}", page.path)));
    out.push_str("\"><meta property=\"og:image\" content=\"");
    out.push_str(&esc_attr(&format!("{origin}{og_image}")));
    out.push_str("\"><meta property=\"og:image:alt\" content=\"");
    out.push_str(&esc_attr(&image_alt));
    out.push_str("\"><meta property=\"og:image:width\" content=\"1200\"><meta property=\"og:image:height\" content=\"630\"><meta property=\"og:site_name\" content=\"pollywiki\"><meta property=\"og:locale\" content=\"en_AU\"><meta name=\"twitter:card\" content=\"summary_large_image\"><meta name=\"generator\" content=\"pollywiki\">");
    // A module waits for the document, so this holds nothing up from here.
    out.push_str(&format!(
        "<link rel=\"stylesheet\" href=\"{}\"><script type=\"module\" src=\"{}\"></script>",
        assets.css, assets.js
    ));
    if let Some(jsonld) = &page.jsonld {
        out.push_str("<script type=\"application/ld+json\">");
        out.push_str(jsonld);
        out.push_str("</script>");
    }
    out.push_str("<!-- Google tag (gtag.js) --><script async src=\"https://www.googletagmanager.com/gtag/js?id=G-ZHJ3V1JWPX\"></script><script>");
    out.push_str(GTAG_SCRIPT);
    out.push_str("</script></head><body><a class=\"skip\" href=\"#main\">Skip to content</a>");

    if data.meta.sample {
        out.push_str("<div class=\"sample-banner\">Sample data only. This build is not showing the parliamentary record.</div>");
    }

    // A strip over the masthead row: what the site is, and how fresh it is.
    out.push_str("<header class=\"site-header\"><div class=\"top-strip\"><div class=\"wrap\"><p>The record of Australia's nine parliaments, unedited</p><p class=\"synced\" data-fresh=\"strip\"></p></div></div><div class=\"wrap\"><a class=\"wordmark\" href=\"/\">pollywiki<span class=\"tld\">.au</span></a><nav class=\"site-nav\" aria-label=\"Parliaments\">");
    let current = page.path.as_str();
    let within = parliament_of(current);
    for (short, name, href) in PARLIAMENTS {
        // The short form is what shows; the full name is read out with it,
        // so the link's name still starts with the words on screen.
        let label = if short == "Federal" {
            short.to_string()
        } else {
            format!("{short}<span class=\"visually-hidden\"> ({name})</span>")
        };
        let state = if current == href {
            Some("page")
        } else if within == Some(href) {
            Some("true")
        } else {
            None
        };
        out.push_str(&match state {
            Some(state) => {
                format!("<a href=\"{href}\" aria-current=\"{state}\">{label}</a>")
            }
            None => format!("<a href=\"{href}\">{label}</a>"),
        });
    }
    // A real search form, so Enter reaches /search/?q= with no script, before
    // the index arrives, or when no suggestion list is showing. The label
    // keeps it apart from Pagefind's own search landmark on /search/.
    out.push_str("</nav><form class=\"quick-search\" role=\"search\" aria-label=\"Quick find\" action=\"/search/\"><input type=\"search\" id=\"quick-search-input\" name=\"q\" placeholder=\"Bill, person or electorate\" autocomplete=\"off\" aria-label=\"Find a bill, person or electorate\" role=\"combobox\" aria-expanded=\"false\" aria-controls=\"quick-search-results\" aria-autocomplete=\"list\"><ul id=\"quick-search-results\" role=\"listbox\" aria-label=\"Suggestions\" tabindex=\"-1\" hidden></ul><p id=\"quick-search-status\" class=\"visually-hidden\" role=\"status\"></p></form></div></header><main class=\"wrap\" id=\"main\">");
    if let Some(bar) = parliament_bar(data, current) {
        out.push_str(&bar);
    }
    out.push_str(&page.body);
    if let Some(script) = page.page_script {
        out.push_str("<script type=\"module\">");
        out.push_str(script);
        out.push_str("</script>");
    }
    // The disclaimer stands on its own; beside it, the page's own sources,
    // the site's links, the licences and how fresh the record is.
    out.push_str("</main><footer class=\"site-footer\"><div class=\"wrap\"><p class=\"disclaimer\">This service does not evaluate politicians or laws. Every page reproduces official records, linked to their source; machine-written summaries are labelled \u{201C}AI-generated\u{201D} and are never part of the record.</p><div class=\"colophon\">");
    if let Some(note) = &page.footer_note {
        out.push_str(note);
    }
    out.push_str("<nav aria-label=\"About\"><a href=\"/about/\">About</a><a href=\"/about/data-sources/\">Data sources</a><a href=\"/about/methodology/\">Methodology</a><a href=\"/about/corrections/\">Corrections</a><a href=\"/divisions/feed.xml\">Divisions feed</a><a href=\"/bills/feed.xml\">Bills feed</a><a href=\"https://github.com/logan-han/pollywiki\">Source code</a><a href=\"https://han.life/coffee\" target=\"_blank\" rel=\"noopener\">\u{2615} Buy me a coffee</a></nav><p class=\"legal\">Voting data © <a href=\"https://theyvoteforyou.org.au\">They Vote For You</a> (ODbL). Election data © AEC (CC BY 4.0). Photos via Wikimedia Commons, credited per page.<span data-fresh=\"built\"></span></p><div class=\"freshness\" data-fresh=\"syncs\"></div></div></div></footer></body></html>");
    out
}

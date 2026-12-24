use super::*;

/// A state chamber's seats by party. The key links a party wherever the site
/// has a page for it, which is wherever it sits in federal parliament.
fn state_chamber_bar(data: &SiteData, chamber: &StateChamber) -> String {
    composition_bar(
        &chamber.name,
        &state_segments(data, chamber),
        chamber.vacancies(),
    )
}

/// A state chamber's parties by seats held, as the derive step ordered them.
pub(super) fn state_segments<'a>(
    data: &SiteData,
    chamber: &'a StateChamber,
) -> Vec<BarSegment<'a>> {
    chamber
        .parties
        .iter()
        .map(|p| BarSegment {
            name: &p.party,
            code: p.code.as_deref().unwrap_or(&p.party),
            colour: p.colour.as_deref().unwrap_or(GROUP_FALLBACK_COLOUR),
            seats: p.seats,
            href: data
                .party_by_slug(&p.party_slug)
                .map(|_| format!("/parties/{}/", p.party_slug)),
        })
        .collect()
}

/// A member's party as its chip, named and coloured as the chamber's bar
/// has it, and linked as the bar's key is.
fn state_party_chip(data: &SiteData, chamber: &StateChamber, member: &StateMember) -> String {
    let count = chamber
        .parties
        .iter()
        .find(|p| p.party_slug == member.party_slug);
    let colour = count
        .and_then(|c| c.colour.as_deref())
        .unwrap_or(GROUP_FALLBACK_COLOUR);
    let label = count.map_or(member.party.as_str(), |c| c.party.as_str());
    let inner = format!(
        "<span class=\"dot\" style=\"background:{colour}\" aria-hidden=\"true\"></span>{}",
        esc(label)
    );
    match data.party_by_slug(&member.party_slug) {
        Some(_) => format!(
            "<a class=\"group-chip\" href=\"/parties/{}/\">{inner}</a>",
            member.party_slug
        ),
        None => format!("<span class=\"group-chip\">{inner}</span>"),
    }
}

/// The chamber as a parliament's members speak of it: "Assembly", "Council".
fn chamber_short(chamber: &StateChamber) -> &str {
    chamber.name.rsplit(' ').next().unwrap_or(&chamber.name)
}

/// A state chamber as a chip, coloured as the federal chambers are: green for
/// the house government is formed in, red for the house of review.
fn state_chamber_chip(state: StateCode, chamber: &StateChamber) -> String {
    format!(
        "<span class=\"chip {}\">{} {}</span>",
        match chamber.kind {
            ChamberKind::Lower => "house",
            ChamberKind::Upper => "senate",
        },
        state.short(),
        esc(chamber_short(chamber))
    )
}

/// What a member sits for: their seat, or the chamber itself for a member
/// elected state-wide.
fn state_seat(chamber: &StateChamber, member: &StateMember) -> String {
    match &member.seat {
        Some(seat) => format!("Member for {seat}"),
        None => format!("Member of the {}", chamber.name),
    }
}

pub fn states_index(data: &SiteData) -> Page {
    let mut body = String::new();
    body.push_str("<div class=\"masthead\"><h1>States and territories</h1><p class=\"lede\">The eight state and territory parliaments as they stand: who sits in each chamber, for which party, and who leads the government, from the member lists each parliament publishes.</p></div>");
    body.push_str(&parliament_ledger(data, "The eight parliaments", false));
    // Those that could be read come first; the rest follow with the reason.
    let mut codes = pollywiki_schema::STATES;
    codes.sort_by_key(|code| {
        StateCode::parse(code)
            .and_then(|s| data.state_parliament(s))
            .is_none_or(|p| p.chambers.is_empty())
    });
    for code in codes {
        let Some(state) = StateCode::parse(code) else {
            continue;
        };
        let name = state_name(code).unwrap_or(code);
        let id = code.to_lowercase();
        let record = data.state_parliament(state);
        let Some(parliament) = record.filter(|p| !p.chambers.is_empty()) else {
            // Not read: the reason where there is one, and the parliament's
            // own site, which lists its members for a person to read.
            let reason = record.and_then(|p| p.unavailable.as_deref()).unwrap_or(
                "No member list loaded yet. This parliament appears here once its sync runs.",
            );
            let website = match record {
                Some(p) => format!(" Its members are listed at {}.", website_link(&p.url)),
                None => String::new(),
            };
            body.push_str(&format!(
                "<section aria-labelledby=\"{id}\"><h2 id=\"{id}\"><a href=\"{}\">{}</a></h2><p class=\"note\">{}{website}</p></section>",
                state_path(state),
                esc(name),
                esc(reason)
            ));
            continue;
        };
        let members: usize = parliament.chambers.iter().map(|c| c.members.len()).sum();
        body.push_str(&format!(
            "<section aria-labelledby=\"{id}\"><div class=\"section-head\"><h2 id=\"{id}\"><a href=\"{}\">{}</a></h2><a href=\"{}\">All {} \u{2192}</a></div>",
            state_path(state),
            esc(name),
            state_members_path(state),
            counted(members, "member"),
        ));
        if let Some((_, leader)) = parliament.leader() {
            body.push_str(&format!(
                "<p class=\"note\">{}: <a href=\"{}\">{}</a></p>",
                esc(&parliament.leader_title),
                state_member_path(state, &leader.slug),
                esc(&leader.name)
            ));
        }
        for chamber in &parliament.chambers {
            body.push_str(&state_chamber_bar(data, chamber));
        }
        body.push_str("</section>");
    }
    body.push_str("<p class=\"note\">Seats are counted by the party each parliament lists a member under, and a chamber's majority is of all its seats, empty ones included. <a href=\"/about/methodology/#states\">How the state figures are read.</a></p>");

    const DESCRIPTION: &str = "The eight Australian state and territory parliaments: members, parties and who leads each government.";
    let mut page = Page::new(
        "States and territories",
        Some(DESCRIPTION.to_string()),
        "/states/",
        body,
    );
    page.jsonld = Some(jsonld_script(vec![
        collection_page(
            &data.site_url,
            "States and territories",
            DESCRIPTION,
            "/states/",
            data.listed_states().count(),
        ),
        breadcrumb(
            &data.site_url,
            &[("pollywiki", "/"), ("States and territories", "/states/")],
        ),
    ]));
    page
}

/// "127 sitting members: 87 in the Legislative Assembly and 40 in the
/// Legislative Council."
fn state_members_lede(parliament: &StateParliament) -> String {
    let members: usize = parliament.chambers.iter().map(|c| c.members.len()).sum();
    match parliament.chambers.as_slice() {
        [only] => format!(
            "{} in a single chamber, the {}.",
            counted(members, "sitting member"),
            only.name
        ),
        chambers => format!(
            "{}: {}.",
            counted(members, "sitting member"),
            chambers
                .iter()
                .map(|c| format!("{} in the {}", c.members.len(), c.name))
                .collect::<Vec<_>>()
                .join(" and ")
        ),
    }
}

/// The member lists a parliament's figures come from, credited.
fn state_lists_attribution(parliament: &StateParliament) -> String {
    format!(
        "<p class=\"attribution\">Source: {}, member lists ({}). Parliamentary material reproduced fairly and accurately with acknowledgement. Errors? <a href=\"/about/corrections/\">Request a correction.</a></p>",
        esc(&parliament.name),
        parliament
            .chambers
            .iter()
            .map(|c| format!("<a href=\"{}\">{}</a>", esc_attr(&c.source), esc(&c.name)))
            .collect::<Vec<_>>()
            .join(", ")
    )
}

/// A state or territory parliament's front page: who leads it, how its
/// chambers divide, and where to go next. A parliament whose lists cannot be
/// read still has one, saying why and where its members are listed.
pub fn state_page(data: &SiteData, parliament: &StateParliament) -> Page {
    let state = parliament.state;
    let path = state_path(state);
    let read = !parliament.chambers.is_empty();

    let mut body = String::new();
    body.push_str(&record_article("Parliament", None));
    let lede = if read {
        state_members_lede(parliament)
    } else {
        parliament.unavailable.clone().unwrap_or_else(|| {
            "No member list loaded yet. Its members appear here once its sync runs.".to_string()
        })
    };
    body.push_str(&format!(
        "<div class=\"masthead\"><h1 data-pagefind-meta=\"title\">{}</h1><p class=\"lede\">{}</p></div>",
        esc(&parliament.name),
        esc(&lede)
    ));

    // The facts boxed beside the composition; on a narrow screen, first.
    body.push_str("<div class=\"overview\"><div class=\"side-box\">");
    body.push_str(&table_scroll("Parliament facts"));
    body.push_str("<table class=\"facts\"><tbody>");
    if let Some((chamber, leader)) = parliament.leader() {
        body.push_str(&format!(
            "<tr><th class=\"label\" scope=\"row\">{}</th><td><a href=\"{}\">{}</a>, {}</td></tr>",
            esc(&parliament.leader_title),
            state_member_path(state, &leader.slug),
            esc(&leader.name),
            esc(&state_seat(chamber, leader))
        ));
    }
    body.push_str(&format!(
        "<tr><th class=\"label\" scope=\"row\">Website</th><td>{}</td></tr>",
        website_link(&parliament.url)
    ));
    if let Some(listed) = &parliament.listed_at {
        body.push_str(&format!(
            "<tr><th class=\"label\" scope=\"row\">Members listed</th><td>{}</td></tr>",
            esc(&format_date(&iso_day(listed)))
        ));
    }
    body.push_str("</tbody></table></div>");
    if let Some(note) = &parliament.hand_listed {
        body.push_str(&format!(
            "<p class=\"procedure-note\"><strong>Downloaded by hand:</strong> {}</p>",
            esc(note)
        ));
    }
    body.push_str("</div><div>");

    if read {
        body.push_str("<h2 id=\"composition\">Composition</h2>");
        for chamber in &parliament.chambers {
            body.push_str(&state_chamber_bar(data, chamber));
        }
        let members: usize = parliament.chambers.iter().map(|c| c.members.len()).sum();
        body.push_str(&format!(
            "<div class=\"section-head\"><h2 id=\"members\">Members</h2><a href=\"{}\">All {} \u{2192}</a></div>",
            state_members_path(state),
            counted(members, "member"),
        ));
        body.push_str("<ul class=\"chamber-links\">");
        for chamber in &parliament.chambers {
            body.push_str(&format!(
                "<li><a href=\"{}#{}\">{}</a> <span class=\"note\">{} of {}</span></li>",
                state_members_path(state),
                chamber.slug,
                esc(&chamber.name),
                counted(chamber.members.len(), "member"),
                counted(chamber.seats as usize, "seat"),
            ));
        }
        body.push_str("</ul>");
    } else {
        body.push_str(&format!(
            "<p class=\"note\">Its members are listed on its own website, {}.</p>",
            website_link(&parliament.url)
        ));
    }
    body.push_str("</div></div>");
    if !parliament.bills.is_empty() {
        body.push_str(&format!(
            "<div class=\"section-head\"><h2 id=\"bills\">Latest bill activity</h2><a href=\"{}\">All {} \u{2192}</a></div>",
            state_bills_path(state),
            counted(parliament.bills.len(), "bill"),
        ));
        body.push_str(&state_bill_activity(parliament, 6));
    }
    if read {
        body.push_str(&state_lists_attribution(parliament));
    }
    body.push_str(&state_bills_attribution(parliament));
    body.push_str("</article>");

    let description = if read {
        format!(
            "{}: who leads the government and how its chambers divide, from the parliament's own member lists.",
            parliament.name
        )
    } else {
        format!(
            "{}: why its member list is not shown here yet.",
            parliament.name
        )
    };
    // No lastmod on any state page: the lists are read every night, and the
    // date of a reading would claim the page changed when only the reading did.
    let mut page = Page::new(
        parliament.name.clone(),
        Some(description),
        path.clone(),
        body,
    );
    page.jsonld = Some(jsonld_script(vec![
        serde_json::json!({
            "@context": "https://schema.org",
            "@type": "GovernmentOrganization",
            "name": parliament.name,
            "url": format!("{}{path}", data.site_url),
            "sameAs": parliament.url,
            "areaServed": state_name(state.as_str()).unwrap_or(state.as_str()),
        }),
        breadcrumb(
            &data.site_url,
            &[
                ("pollywiki", "/"),
                ("States and territories", "/states/"),
                (&parliament.name, &path),
            ],
        ),
    ]));
    page
}

/// Everyone sitting in a parliament, chamber by chamber.
pub fn state_members_page(data: &SiteData, parliament: &StateParliament) -> Page {
    let state = parliament.state;
    let path = state_members_path(state);
    let title = format!("Members of the {}", parliament.name);

    let mut body = String::new();
    body.push_str(&format!(
        "<div class=\"masthead\"><h1 class=\"{}\">{}</h1><p class=\"lede\">{}</p></div>",
        title_tier(&title),
        esc(&title),
        esc(&state_members_lede(parliament))
    ));
    for chamber in &parliament.chambers {
        body.push_str(&format!(
            "<h2 id=\"{}\">{}</h2>",
            chamber.slug,
            esc(&chamber.name)
        ));
        let vacant = chamber.vacancies();
        let mut note = format!(
            "{} of {}.",
            counted(chamber.members.len(), "member"),
            counted(chamber.seats as usize, "seat")
        );
        if vacant > 0 {
            note.push_str(&format!(
                " {} vacant at the last listing.",
                if vacant == 1 {
                    "One seat was".to_string()
                } else {
                    format!("{vacant} seats were")
                }
            ));
        }
        if chamber.seat_label.is_none() {
            note.push_str(" Members are elected by the whole state.");
        }
        body.push_str(&format!("<p class=\"note\">{}</p>", esc(&note)));
        body.push_str(&table_scroll(&format!("{} members", chamber.name)));
        body.push_str("<table><thead data-pagefind-ignore><tr><th scope=\"col\">Member</th>");
        if let Some(label) = &chamber.seat_label {
            body.push_str(&format!("<th scope=\"col\">{}</th>", esc(label)));
        }
        body.push_str(
            "<th scope=\"col\">Party</th><th scope=\"col\">Offices</th></tr></thead><tbody>",
        );
        for member in &chamber.members {
            body.push_str(&format!(
                "<tr><td><a href=\"{}\">{}</a></td>",
                state_member_path(state, &member.slug),
                esc(&member.name)
            ));
            if chamber.seat_label.is_some() {
                body.push_str(&format!(
                    "<td>{}</td>",
                    esc(member.seat.as_deref().unwrap_or(""))
                ));
            }
            body.push_str(&format!(
                "<td>{}</td><td>{}</td></tr>",
                state_party_chip(data, chamber, member),
                member
                    .offices
                    .iter()
                    .map(|o| esc(o))
                    .collect::<Vec<_>>()
                    .join("<br>")
            ));
        }
        body.push_str("</tbody></table></div>");
    }
    body.push_str(&state_lists_attribution(parliament));

    let members: usize = parliament.chambers.iter().map(|c| c.members.len()).sum();
    let description = format!(
        "The {members} sitting members of the {}, chamber by chamber, with their seats, parties and offices.",
        parliament.name
    );
    let mut page = Page::new(title.clone(), Some(description.clone()), path.clone(), body);
    page.jsonld = Some(jsonld_script(vec![
        collection_page(&data.site_url, &title, &description, &path, members),
        breadcrumb(
            &data.site_url,
            &[
                ("pollywiki", "/"),
                ("States and territories", "/states/"),
                (&parliament.name, &state_path(state)),
                ("Members", &path),
            ],
        ),
    ]));
    page
}

pub fn state_member_page(
    data: &SiteData,
    parliament: &StateParliament,
    chamber: &StateChamber,
    member: &StateMember,
) -> Page {
    let state = parliament.state;
    let path = state_member_path(state, &member.slug);
    let seat = state_seat(chamber, member);

    let mut body = String::new();
    body.push_str(&record_article("Person", None));
    body.push_str("<div class=\"profile-head\">");
    body.push_str(&portrait(&member.name, member.photo.as_ref(), true));
    body.push_str("<div><div class=\"meta-row\"><span class=\"ids\">");
    body.push_str(&state_chamber_chip(state, chamber));
    body.push_str(&format!(" <span class=\"seat\">{}</span>", esc(&seat)));
    if let Some(since) = &member.since {
        body.push_str(&format!(
            " <span class=\"term\"><span class=\"sep\" aria-hidden=\"true\">\u{b7} </span>since {}</span>",
            esc(&format_date(since))
        ));
    }
    body.push_str("</span></div>");
    body.push_str(&format!(
        "<h1 data-pagefind-meta=\"title\">{}</h1>",
        esc(&member.name)
    ));
    body.push_str("<div class=\"meta-line\">");
    body.push_str(&state_party_chip(data, chamber, member));
    body.push_str(&format!(
        " <a href=\"{}\">{}</a>",
        state_path(state),
        esc(&parliament.name)
    ));
    if let Some(profile) = &member.profile {
        body.push_str(&format!(
            " <a href=\"{}\">Parliament profile</a>",
            esc_attr(profile)
        ));
    }
    body.push_str("</div></div></div>");

    if !member.offices.is_empty() {
        body.push_str("<h2 id=\"offices\">Offices</h2><ul class=\"offices\">");
        for office in &member.offices {
            body.push_str(&format!("<li>{}</li>", esc(office)));
        }
        body.push_str("</ul>");
    }
    // A territory's parliament is named for its one chamber: "the
    // Legislative Assembly for the Australian Capital Territory", not the
    // Legislative Assembly of it.
    let house = if parliament.name.starts_with(&chamber.name) {
        parliament.name.clone()
    } else {
        format!("{} of the {}", chamber.name, parliament.name)
    };
    body.push_str(&format!(
        "<p class=\"note\">One of {} in the {}. State members' pages carry what their parliament lists: seat, party, offices and service. Voting records, bills and election results are kept for federal parliament only.</p>",
        counted(chamber.members.len(), "member"),
        esc(&house),
    ));
    if let Some(photo) = &member.photo {
        body.push_str(&format!(
            "<p class=\"attribution\">Photo: {} ({}), via Wikimedia Commons.</p>",
            esc(&photo.attribution),
            esc(&photo.licence)
        ));
    }
    body.push_str(&format!(
        "<p class=\"attribution\">Source: {}, <a href=\"{}\">{} member list</a>. Errors? <a href=\"/about/corrections/\">Request a correction.</a></p>",
        esc(&parliament.name),
        esc_attr(&chamber.source),
        esc(&chamber.name)
    ));
    body.push_str("</article>");

    let job = format!(
        "{seat}, {} {}",
        state_name(state.as_str()).unwrap_or(state.as_str()),
        chamber.name
    );
    let description = format!("{job}. Party and offices from the parliament's member list.");
    let mut person_ld = serde_json::json!({
        "@context": "https://schema.org",
        "@type": "Person",
        "name": member.name,
        "url": format!("{}{path}", data.site_url),
        "jobTitle": job,
        "affiliation": {
            "@type": "GovernmentOrganization",
            "name": parliament.name,
            "url": format!("{}{}", data.site_url, state_path(state)),
        },
    });
    if let Some(profile) = &member.profile {
        person_ld["sameAs"] = serde_json::json!(profile);
    }
    if let Some(photo) = &member.photo {
        person_ld["image"] = serde_json::json!(photo.url);
    }
    let mut page = Page::new(member.name.clone(), Some(description), path.clone(), body);
    page.og_type = "profile";
    page.jsonld = Some(jsonld_script(vec![
        person_ld,
        breadcrumb(
            &data.site_url,
            &[
                ("pollywiki", "/"),
                ("States and territories", "/states/"),
                (&parliament.name, &state_path(state)),
                (&member.name, &path),
            ],
        ),
    ]));
    page
}

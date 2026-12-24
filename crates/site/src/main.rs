mod brief;
mod components;
mod data;
mod feeds;
mod html;
mod layout;
mod markdown;
mod og;
mod pages;
mod procedures;
#[cfg(test)]
mod render_tests;
mod strip;

use anyhow::{Context, Result};
use data::SiteData;
use include_dir::{include_dir, Dir};
use layout::Page;
use rayon::prelude::*;
use std::path::{Path, PathBuf};

pub(crate) static ASSETS: Dir<'_> = include_dir!("$CARGO_MANIFEST_DIR/assets");

const USAGE: &str = "usage: pollywiki-site [--out <dir>] [--serve [port]]
  BUNDLES_DIR   bundles directory (default data/sample/bundles)
  SITE_URL      canonical origin (default https://pollywiki.au)
";

struct Args {
    help: bool,
    out_dir: PathBuf,
    /// Some(port) when --serve was passed; the port is optional after it.
    serve_port: Option<u16>,
}

fn parse_args(args: &[String]) -> Args {
    Args {
        help: args.iter().any(|a| a == "--help" || a == "-h"),
        out_dir: args
            .iter()
            .position(|a| a == "--out")
            .and_then(|i| args.get(i + 1))
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("dist")),
        serve_port: args.iter().position(|a| a == "--serve").map(|i| {
            args.get(i + 1)
                .and_then(|p| p.parse::<u16>().ok())
                .unwrap_or(4321)
        }),
    }
}

fn main() {
    let args = parse_args(&std::env::args().skip(1).collect::<Vec<String>>());
    if args.help {
        print!("{USAGE}");
        return;
    }

    if let Err(err) = build(&args.out_dir) {
        eprintln!("build failed: {err:#}");
        std::process::exit(1);
    }
    if let Some(port) = args.serve_port {
        if let Err(err) = serve(&args.out_dir, port) {
            eprintln!("serve failed: {err:#}");
            std::process::exit(1);
        }
    }
}

fn bundles_dir() -> PathBuf {
    std::env::var("BUNDLES_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("data/sample/bundles"))
}

/// Reads the configuration from the environment, then builds.
fn build(out_dir: &Path) -> Result<()> {
    let bundles = bundles_dir();
    let site_url = std::env::var("SITE_URL").unwrap_or_else(|_| "https://pollywiki.au".to_string());
    build_site(out_dir, &bundles, &site_url)
}

fn build_site(out_dir: &Path, bundles: &Path, site_url: &str) -> Result<()> {
    let data = SiteData::load(bundles, site_url)
        .with_context(|| format!("loading bundles from {}", bundles.display()))?;

    if out_dir.exists() {
        std::fs::remove_dir_all(out_dir)?;
    }
    std::fs::create_dir_all(out_dir)?;

    let assets = write_assets(out_dir)?;
    copy_public(&data, out_dir)?;
    std::fs::write(
        out_dir.join("freshness.json"),
        layout::freshness_file(&data),
    )?;

    let mut page_list: Vec<Page> = vec![
        pages::home(&data),
        pages::federal_page(&data),
        pages::people_index(&data),
        pages::divisions_index(&data),
        pages::bills_index(&data),
        pages::electorates_index(&data),
        pages::parties_index(&data),
        pages::states_index(&data),
        pages::search_page(),
        pages::about_index(&data),
        pages::data_sources(&data),
        pages::methodology(&data),
        pages::corrections(&data),
    ];
    for person in &data.people {
        page_list.push(pages::person_page(&data, person));
    }
    // Per-division and per-bill share cards. Best-effort: a page with no
    // card falls back to the site-wide default image.
    let (cards, bill_cards) = match og::Cards::load() {
        Some(cards) => {
            cards.write_default(out_dir)?;
            (
                cards.write_all(out_dir, &data)?,
                cards.write_bills(out_dir, &data)?,
            )
        }
        None => Default::default(),
    };
    if !cards.is_empty() {
        println!(
            "og: {} division cards, {} bill cards",
            cards.len(),
            bill_cards.len()
        );
    }
    for division in &data.divisions {
        let mut page = pages::division_page(&data, division);
        page.og_image = cards.get(&division.id).cloned();
        page_list.push(page);
    }
    for bill in &data.bills {
        let mut page = pages::bill_page(&data, bill);
        page.og_image = bill_cards.get(&bill.id).cloned();
        page_list.push(page);
    }
    for parliament in data.earlier_parliaments() {
        page_list.push(pages::bills_ledger(&data, parliament));
    }
    for electorate in &data.electorates {
        page_list.push(pages::electorate_page(&data, electorate));
    }
    for party in &data.parties {
        page_list.push(pages::party_page(&data, party));
    }
    // Every parliament has a page, read or not: the header links to all nine.
    for parliament in &data.states {
        page_list.push(pages::state_page(&data, parliament));
        if !parliament.bills.is_empty() {
            page_list.push(pages::state_bills_index(&data, parliament));
            for bill in &parliament.bills {
                page_list.push(pages::state_bill_page(&data, parliament, bill));
            }
        }
    }
    for parliament in data.listed_states() {
        page_list.push(pages::state_members_page(&data, parliament));
        for chamber in &parliament.chambers {
            for member in &chamber.members {
                page_list.push(pages::state_member_page(&data, parliament, chamber, member));
            }
        }
    }

    page_list.par_iter().try_for_each(|page| {
        let dir = out_dir.join(page.path.trim_start_matches('/'));
        std::fs::create_dir_all(&dir)?;
        std::fs::write(dir.join("index.html"), layout::render(&data, &assets, page))
    })?;
    // A page told not to index itself has no business in the sitemap.
    let sitemap_urls: Vec<(String, Option<String>)> = page_list
        .iter()
        .filter(|page| !page.robots.is_some_and(|r| r.contains("noindex")))
        .map(|page| (page.path.clone(), page.lastmod.clone()))
        .collect();

    // The not-found page lives at /404.html, outside the sitemap.
    let not_found = pages::not_found();
    std::fs::write(
        out_dir.join("404.html"),
        layout::render(&data, &assets, &not_found),
    )?;

    write_sitemap(out_dir, site_url, &sitemap_urls)?;
    feeds::write_feeds(out_dir, &data)?;

    println!(
        "site: {} pages from {}",
        page_list.len() + 1,
        bundles.display()
    );

    run_pagefind(out_dir)?;
    Ok(())
}

fn write_assets(out_dir: &Path) -> Result<layout::Assets> {
    let fonts_css = ASSETS
        .get_file("fonts.css")
        .context("fonts.css missing from embedded assets")?
        .contents_utf8()
        .context("fonts.css not utf8")?;
    let global_css = ASSETS
        .get_file("global.css")
        .context("global.css missing from embedded assets")?
        .contents_utf8()
        .context("global.css not utf8")?;
    // The commented sources stay in assets/; the file every page waits on
    // ships without them.
    let css = strip::css_without_comments(&format!("{fonts_css}\n{global_css}"));

    let assets_dir = out_dir.join("_assets");
    std::fs::create_dir_all(assets_dir.join("fonts"))?;
    // Named by content, so a browser can keep each for good.
    let write = |ext: &str, body: &str| -> Result<String> {
        let name = format!("site.{:08x}.{ext}", fnv1a(body.as_bytes()) & 0xffff_ffff);
        std::fs::write(assets_dir.join(&name), body)?;
        Ok(format!("/_assets/{name}"))
    };
    let assets = layout::Assets {
        css: write("css", &css)?,
        js: write("js", &layout::site_js())?,
    };
    if let Some(fonts) = ASSETS.get_dir("fonts") {
        for file in fonts.files() {
            let name = file.path().file_name().unwrap();
            std::fs::write(assets_dir.join("fonts").join(name), file.contents())?;
        }
    }
    Ok(assets)
}

fn copy_public(data: &SiteData, out_dir: &Path) -> Result<()> {
    if let Some(public) = ASSETS.get_dir("public") {
        for file in public.files() {
            let name = file.path().file_name().unwrap();
            std::fs::write(out_dir.join(name), file.contents())?;
        }
    }
    // Build-time data artefacts that must also be served as static files.
    let quick_search = data.bundles_dir.join("quick-search.json");
    if quick_search.exists() {
        std::fs::copy(&quick_search, out_dir.join("quick-search.json"))?;
    } else {
        eprintln!(
            "prepare-public: {} missing, skipped",
            quick_search.display()
        );
    }
    Ok(())
}

fn write_sitemap(
    out_dir: &Path,
    site_url: &str,
    entries: &[(String, Option<String>)],
) -> Result<()> {
    let origin = site_url.trim_end_matches('/');
    let mut urls: Vec<(String, Option<&str>)> = entries
        .iter()
        .map(|(path, lastmod)| (format!("{origin}{path}"), lastmod.as_deref()))
        .collect();
    // Natural sort (digit runs compare numerically), matching the reference
    // sitemap: /bills/s996/ sorts before /bills/s1138/.
    urls.sort_by_key(|(url, _)| natural_key(url));
    let mut sitemap = String::from(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?><urlset xmlns=\"http://www.sitemaps.org/schemas/sitemap/0.9\">",
    );
    for (url, lastmod) in &urls {
        match lastmod {
            Some(date) => sitemap.push_str(&format!(
                "<url><loc>{url}</loc><lastmod>{date}</lastmod></url>"
            )),
            None => sitemap.push_str(&format!("<url><loc>{url}</loc></url>")),
        }
    }
    sitemap.push_str("</urlset>");
    std::fs::write(out_dir.join("sitemap-0.xml"), sitemap)?;
    let index_lastmod = urls
        .iter()
        .filter_map(|(_, lastmod)| *lastmod)
        .max()
        .map(|date| format!("<lastmod>{date}</lastmod>"))
        .unwrap_or_default();
    std::fs::write(
        out_dir.join("sitemap-index.xml"),
        format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?><sitemapindex xmlns=\"http://www.sitemaps.org/schemas/sitemap/0.9\"><sitemap><loc>{origin}/sitemap-0.xml</loc>{index_lastmod}</sitemap></sitemapindex>"
        ),
    )?;
    Ok(())
}

#[derive(PartialEq, Eq, PartialOrd, Ord)]
enum NaturalToken {
    Number(u64),
    Text(String),
}

fn natural_key(input: &str) -> Vec<NaturalToken> {
    let mut tokens = Vec::new();
    let mut buffer = String::new();
    let mut digits = false;
    for c in input.chars() {
        if c.is_ascii_digit() == digits {
            buffer.push(c);
        } else {
            if !buffer.is_empty() {
                tokens.push(natural_token(&buffer, digits));
            }
            buffer = c.to_string();
            digits = c.is_ascii_digit();
        }
    }
    if !buffer.is_empty() {
        tokens.push(natural_token(&buffer, digits));
    }
    tokens
}

fn natural_token(buffer: &str, digits: bool) -> NaturalToken {
    if digits {
        match buffer.parse() {
            Ok(n) => NaturalToken::Number(n),
            Err(_) => NaturalToken::Text(buffer.to_string()),
        }
    } else {
        NaturalToken::Text(buffer.to_string())
    }
}

fn run_pagefind(out_dir: &Path) -> Result<()> {
    let runtime = tokio::runtime::Runtime::new()?;
    runtime.block_on(async {
        let mut index = pagefind::api::PagefindIndex::new(None)
            .map_err(|e| anyhow::anyhow!("pagefind init: {e}"))?;
        let count = index
            .add_directory(out_dir.to_string_lossy().into_owned(), None)
            .await
            .map_err(|e| anyhow::anyhow!("pagefind index: {e}"))?;
        index
            .write_files(Some(
                out_dir.join("pagefind").to_string_lossy().into_owned(),
            ))
            .await
            .map_err(|e| anyhow::anyhow!("pagefind write: {e}"))?;
        println!("pagefind: indexed {count} pages");
        Ok::<(), anyhow::Error>(())
    })
}

fn fnv1a(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for b in bytes {
        hash ^= *b as u64;
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

fn serve(out_dir: &Path, port: u16) -> Result<()> {
    let server = tiny_http::Server::http(("127.0.0.1", port))
        .map_err(|e| anyhow::anyhow!("bind failed: {e}"))?;
    println!("serving {} at http://127.0.0.1:{port}/", out_dir.display());
    for request in server.incoming_requests() {
        let url_path = request.url().split('?').next().unwrap_or("/").to_string();
        let mut rel = url_path.trim_start_matches('/').to_string();
        if rel.is_empty() || rel.ends_with('/') {
            rel.push_str("index.html");
        }
        let mut file = out_dir.join(&rel);
        if !file.exists() && file.extension().is_none() {
            file = out_dir.join(&rel).join("index.html");
        }
        if !file.exists() {
            file = out_dir.join("404.html");
        }
        match std::fs::read(&file) {
            Ok(body) => {
                let content_type = match file.extension().and_then(|e| e.to_str()) {
                    Some("html") => "text/html; charset=utf-8",
                    Some("css") => "text/css",
                    Some("js") => "text/javascript",
                    Some("json") => "application/json",
                    Some("svg") => "image/svg+xml",
                    Some("xml") => "application/xml",
                    Some("woff2") => "font/woff2",
                    Some("woff") => "font/woff",
                    Some("wasm") | Some("pagefind") => "application/octet-stream",
                    _ => "application/octet-stream",
                };
                let header =
                    tiny_http::Header::from_bytes(&b"Content-Type"[..], content_type.as_bytes())
                        .unwrap();
                let _ = request.respond(tiny_http::Response::from_data(body).with_header(header));
            }
            Err(_) => {
                let _ = request.respond(tiny_http::Response::empty(404));
            }
        }
    }
    Ok(())
}

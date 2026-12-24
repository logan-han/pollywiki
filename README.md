# pollywiki

[![ci](https://github.com/logan-han/pollywiki/actions/workflows/ci.yml/badge.svg)](https://github.com/logan-han/pollywiki/actions/workflows/ci.yml)
[![codecov](https://codecov.io/gh/logan-han/pollywiki/branch/main/graph/badge.svg)](https://codecov.io/gh/logan-han/pollywiki)

The record of Australia's nine parliaments, unedited. A public register of
who sits in the federal, state and territory parliaments and the bills before
them, with federal division votes and election results, generated
automatically from official sources with no editorial layer.

**This service does not evaluate politicians or laws.** No scores, no rankings,
no opinions. Official records plus arithmetic, always linked to the source.

## Architecture

```
Wikidata  TVFY API  APH bills + Handbook  AEC results + disclosures
Legislation Register  IPEA expenses  ABS boundaries  state member lists
    └──────────┴──────────┴──────────┘
                  ▼
   [GitHub Actions: ingest, nightly]
                  ▼
   s3://data  raw/ → canonical/ → bundles/*.jsonl
                  ▼
   [GitHub Actions: deploy on push or after ingest]
   pollywiki-site build + pagefind → s3://site → CloudFront
```

Everything is Rust, one Cargo workspace:

- `crates/schema`: entity types, the single source of truth
- `crates/ingest`: source syncs, normalisation, derived bundles
- `crates/site`: static site generator; reads bundles, never computes
- `data/reference`: hand-curated party colours and aliases, AEC party names,
  parliament dates, and each state and territory parliament's chambers and sizes
- `data/sample`: fictional bundles so the site builds without credentials
- `infra`: Terraform for S3, CloudFront and the GitHub OIDC deploy roles
- `tools`: one-off asset generators (the default social card)

The site build also rasterises one 1200x630 share card per division under
`/og/divisions/`, drawn from the same tokens and vendored fonts as the pages.

## Develop

```sh
cargo run -p pollywiki-site -- --out dist --serve   # site on sample data
cargo test                                          # unit tests
cargo clippy --workspace --all-targets
cargo llvm-cov --workspace --codecov --output-path codecov.json   # coverage
python3 tools/og-default.py                         # redraw /og-default.png
```

Run a real ingest locally (no key needed for wikidata/aec):

```sh
cargo run -p pollywiki-ingest -- sync --sources wikidata,aec --event 31496   # writes .store/
cargo run -p pollywiki-ingest -- sync --sources aec --event all              # every event since 2004
cargo run -p pollywiki-ingest -- derive
BUNDLES_DIR=$PWD/.store/bundles cargo run -p pollywiki-site -- --out dist
```

State and territory parliaments sync with `--sources states` (all eight) or
one at a time, e.g. `--sources vic-parliament`; each reads that parliament's
own member list. New South Wales, Western Australia and the Northern
Territory answer automated readers with a browser challenge, so their lists
are downloaded by hand about once a month from the pages named under `drop`
in `data/reference/state-parliaments.json`, and filed as
`data/reference/state-drops/<state>/<yyyy-mm-dd>-<name>.<ext>`. The newest
day's files are read and that day is shown as when the members were listed;
the sync warns once a download is more than 45 days old. With nothing filed,
the parliament stays marked unavailable. `--sources state-photos` then finds
each sitting member on Wikidata, by the chamber's position and their name
and seat, and mirrors any freely licensed Commons photo; the parliaments'
own portraits are not licensed for reuse.

Bills sync with `--sources state-bills`, or one parliament at a time, e.g.
`--sources vic-bills`. Each reads the official record its parliament or
legislation register keeps, for the term that began with the election dated
`billsSince` in `data/reference/state-parliaments.json`; move that date on
after each election. Pages that do not change once a bill is settled are
cached in the store, and every reader keeps to its host's crawl delay.

A bill APH has yet to summarise is explained from its explanatory
memorandum meanwhile. The bills sync reads the outline of each such bill's
memorandum from ParlInfo once, as a browser like the ParlWork reader, and
the note written from it is replaced by one written from the official
summary once APH publishes that.

AI text can also be written outside the nightly Gemini run. `summarise
--export <dir>` writes every prompt input, pending or not, with the
instructions each kind is written to; `summarise --import <file> --model
<name>` stores text written for them (one `{"kind","id","text"}` line each)
after the same checks a model's reply gets, at the current prompt versions,
so the nightly run leaves it until the record moves on.

They Vote For You divisions need `TVFY_API_KEY`
([sign up](https://theyvoteforyou.org.au/help/data), free for low-volume
non-commercial use; email the OpenAustralia Foundation before bulk backfills).

## Deploy

GitHub Actions assume scoped IAM roles via OIDC (no stored keys):

- `deploy.yml`: push to main → build from live bundles → S3 → CloudFront invalidation
- `ingest.yml`: nightly sync → bundles to S3 → dispatches deploy when data changed
- Repo variables: `SITE_BUCKET`, `DATA_BUCKET`, `CLOUDFRONT_DISTRIBUTION_ID`, `SITE_URL`
- Repo secrets: `AWS_DEPLOY_ROLE_ARN`, `AWS_INGEST_ROLE_ARN`, `TVFY_API_KEY`,
  `CODECOV_TOKEN`; optional `LANGFUSE_PUBLIC_KEY`, `LANGFUSE_SECRET_KEY`
  (and variable `LANGFUSE_BASE_URL` outside the EU cloud) for tracing

A deploy uploads only the files whose content differs from the published
copy. The days that move every night (when the site was built and each source
last synced) are served in one file, `freshness.json`, that every page fills
its own dates from, so a page changes only when its record does.

A source the nightly run cannot read is tried once more at the end of its
job, and fails the job if it still cannot be read. The exception is a source
whose host is not answering (a 502, 503 or 504, or no connection, on every
attempt): that is the host's outage, so the job passes with a warning
annotation naming the source, and what was last read of it stands. Either
way the source's sync record says it was not read, and the site's footer
shows that.

Infra lives in `infra/` (Terraform, state in S3). The CloudFront distribution
serves `pollywiki.au` and `www.pollywiki.au`; add further aliases to `domains`
once their ACM validation records are in place.

## Observability

With `LANGFUSE_PUBLIC_KEY` and `LANGFUSE_SECRET_KEY` set, every Gemini call
in `summarise` is traced to Langfuse as one generation: prompt, reply, tokens,
timing and failures. Traces are named by the job (`pollywiki.bill-notes`,
`pollywiki.bill-notes-memorandum`, `pollywiki.division-context`,
`pollywiki.member-note`), versioned by the prompt (`v4`) and grouped into one
session per workflow run. The reply is
parsed inside the trace: a reply the job could not use is an ERROR generation
carrying the text, and a batch reply that left items out is a WARNING naming
them. Gemini's finish reason and model version land in the metadata. A
member note refused for citing a number its record does not hold is asked
for again, up to twice, with the refused text and the figures at fault; each
asking is a generation of its own, the later ones with `correction` in the
metadata. The
four prompt templates are mirrored into Langfuse prompt management at the
start of each run and every generation links to the version whose text it
ran: code is the source of truth, a template changed here becomes a new
version there, and an edit made there is superseded the same way. Spans go
to Langfuse's v4 OpenTelemetry endpoint as OTLP/HTTP JSON; without the keys
nothing is sent. `LANGFUSE_RECORD_CONTENT=off` keeps only the shape of each
call. When `summarise` gives up for the night inside `all`, the job still
succeeds (the record deploys without new AI text) but a warning annotation
appears on the run.

Read traces back through the Observations API v2
(`GET /api/public/v2/observations`, scores through
`GET /api/public/v3/scores`): the v1 reads such as `/api/public/observations`
and `/api/public/traces` stop working when Langfuse Cloud moves to v4 on
16 November 2026, and until then each call shows as an action item on the
project's migration page.

## Data licences

- Voting data © [They Vote For You](https://theyvoteforyou.org.au), ODbL 1.0
- Election data and funding disclosures © Commonwealth of Australia (AEC), CC BY 4.0
- Acts sourced from the [Federal Register of Legislation](https://www.legislation.gov.au), CC BY 4.0
- Parliamentary expenses © Independent Parliamentary Expenses Authority, CC BY 3.0 AU
- Electorate boundaries © Commonwealth of Australia (ABS), CC BY 4.0
- Parliamentary material reproduced fairly and accurately with acknowledgement
- People data from Wikidata (CC0); photos of federal and state members from
  Wikimedia Commons, credited per page
- State and territory members: facts of membership from each parliament's own
  list, with acknowledgement (ACT: CC BY-NC-ND 4.0; Victoria: all rights
  reserved; Queensland, South Australia and Tasmania state no licence)

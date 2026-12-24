//! Polite fetch: identifying UA, per-host rate limit, retry with backoff on
//! 429, 5xx and a dropped connection. A host that still is not answering
//! once the tries run out is told apart from one that answered with a
//! refusal or an error of its own (see `Unreachable`).

use anyhow::{anyhow, Result};
use reqwest::redirect;
use serde::de::DeserializeOwned;
use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

const USER_AGENT: &str = "pollywiki/0.1 (https://pollywiki.au; contact: logan@han.life)";

/// A browser's User-Agent, for hosts that refuse an identifying one.
pub const BROWSER_UA: &str = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/127.0.0.0 Safari/537.36";

static LAST_REQUEST_AT: Mutex<Option<HashMap<String, Instant>>> = Mutex::new(None);

/// The client for a request, by whether it may follow a redirect to another
/// host.
fn client(stay_on_host: bool) -> &'static reqwest::Client {
    static CLIENTS: std::sync::OnceLock<[reqwest::Client; 2]> = std::sync::OnceLock::new();
    let clients = CLIENTS.get_or_init(|| {
        // The origin, so neither another port nor a fall back to plain http
        // counts as the same host.
        let same_host = redirect::Policy::custom(|attempt| {
            let from = attempt.previous().last().map(|url| url.origin());
            if attempt.previous().len() > 5 || from != Some(attempt.url().origin()) {
                attempt.stop()
            } else {
                attempt.follow()
            }
        });
        [redirect::Policy::default(), same_host].map(|policy| {
            reqwest::Client::builder()
                .timeout(Duration::from_secs(120))
                .redirect(policy)
                .build()
                .expect("reqwest client")
        })
    });
    &clients[usize::from(stay_on_host)]
}

#[derive(Clone, Default)]
pub struct FetchOpts {
    /// Minimum spacing between requests to the same host; defaults to 1000ms.
    pub min_interval_ms: Option<u64>,
    pub accept: Option<String>,
    pub headers: Vec<(String, String)>,
    pub post_json: Option<String>,
    /// Tries before a retryable status or a dropped connection is given up
    /// on; defaults to 4.
    pub max_attempts: Option<u32>,
    /// Backoff base, multiplied by the attempt number. Defaults to 20s for a
    /// 429 (a per-minute quota needs real time to clear) and 2s otherwise.
    pub backoff_ms: Option<u64>,
    /// Statuses besides 2xx that are answers rather than failures and are
    /// returned to the caller as they are: a 404 from a lookup that may
    /// legitimately find nothing.
    pub accept_statuses: Vec<u16>,
    /// Refuses a redirect to another host, for a request whose headers carry
    /// a key: a redirect would take them along.
    pub stay_on_host: bool,
}

/// A host that is not answering: its gateway said the origin was down or too
/// slow (502, 503, 504) on every try, or no connection could be made or
/// kept, or the request ran out its time. Nothing was wrong with what was
/// asked and nothing came back to act on, so whoever asked has an outage to
/// report and no failure of its own. A 500 is not one: a host answers that
/// to a request it cannot handle, which asking again later will not mend.
#[derive(Debug)]
pub struct Unreachable(String);

impl std::fmt::Display for Unreachable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Unreachable {}

/// Whether an error came of a host not answering, whatever context a caller
/// has since wrapped around it.
pub fn is_unreachable(err: &anyhow::Error) -> bool {
    err.chain().any(|cause| cause.is::<Unreachable>())
}

impl FetchOpts {
    pub fn min_interval(ms: u64) -> Self {
        FetchOpts {
            min_interval_ms: Some(ms),
            ..Default::default()
        }
    }

    pub fn with_header(mut self, name: &str, value: &str) -> Self {
        self.headers.push((name.to_string(), value.to_string()));
        self
    }
}

pub async fn polite_fetch(url: &str, opts: &FetchOpts) -> Result<reqwest::Response> {
    let min_interval = Duration::from_millis(opts.min_interval_ms.unwrap_or(1000));
    let host = reqwest::Url::parse(url)?
        .host_str()
        .ok_or_else(|| anyhow!("no host in {url}"))?
        .to_string();

    let max_attempts = opts.max_attempts.unwrap_or(4);
    let mut attempt = 1u32;
    loop {
        let delay = {
            let mut guard = LAST_REQUEST_AT.lock().unwrap();
            let map = guard.get_or_insert_with(HashMap::new);
            let now = Instant::now();
            let wait = map
                .get(&host)
                .and_then(|last| (*last + min_interval).checked_duration_since(now))
                .unwrap_or(Duration::ZERO);
            map.insert(host.clone(), now + wait);
            wait
        };
        if !delay.is_zero() {
            tokio::time::sleep(delay).await;
        }

        let req = match &opts.post_json {
            Some(body) => client(opts.stay_on_host)
                .post(url)
                .header("content-type", "application/json")
                .body(body.clone()),
            None => client(opts.stay_on_host).get(url),
        };
        // Later values replace earlier ones, so a caller-supplied user-agent
        // (browser strings for WAF-fronted sources) wins over the default.
        let mut headers = reqwest::header::HeaderMap::new();
        headers.insert("user-agent", USER_AGENT.parse()?);
        if let Some(accept) = &opts.accept {
            headers.insert("accept", accept.parse()?);
        }
        for (name, value) in &opts.headers {
            headers.insert(
                reqwest::header::HeaderName::from_bytes(name.as_bytes())?,
                value.parse()?,
            );
        }
        let req = req.headers(headers);

        let (failure, retryable, default_base, unanswered) = match req.send().await {
            Ok(res) => {
                let status = res.status();
                if status.is_success() || opts.accept_statuses.contains(&status.as_u16()) {
                    return Ok(res);
                }
                let code = status.as_u16();
                (
                    format!(
                        "GET {url} failed: {code} {}",
                        status.canonical_reason().unwrap_or("")
                    ),
                    // Codes past 599 are no server's fault: a firewall
                    // answering 999 has refused the request, and says so
                    // again however often it is asked.
                    code == 429 || (500..600).contains(&code),
                    // 429s are per-minute quotas: short backoffs just burn
                    // more attempts.
                    if code == 429 { 20_000 } else { 2_000 },
                    // A host swamped or down, or its gateway saying so.
                    matches!(code, 502..=504),
                )
            }
            // A connection refused or dropped is retried as a 5xx is. A
            // timeout is not: the host has had the whole timeout already.
            Err(err) => (
                with_causes(&err),
                err.is_request() && !err.is_timeout(),
                2_000,
                err.is_request() || err.is_connect() || err.is_timeout(),
            ),
        };
        if !retryable || attempt >= max_attempts {
            return Err(match unanswered {
                true => anyhow::Error::new(Unreachable(failure)),
                false => anyhow!(failure),
            });
        }
        let base = opts.backoff_ms.unwrap_or(default_base);
        let backoff = Duration::from_millis(attempt as u64 * base);
        tokio::time::sleep(backoff).await;
        attempt += 1;
    }
}

/// A transport error with the causes under it, which say what happened:
/// reqwest's own message says only that the request could not be sent.
fn with_causes(err: &reqwest::Error) -> String {
    let mut text = err.to_string();
    let mut cause = std::error::Error::source(err);
    while let Some(inner) = cause {
        text.push_str(": ");
        text.push_str(&inner.to_string());
        cause = inner.source();
    }
    text
}

pub async fn fetch_json<T: DeserializeOwned>(url: &str, opts: &FetchOpts) -> Result<T> {
    let mut with_accept = opts.clone();
    if with_accept.accept.is_none() {
        with_accept.accept = Some("application/json".to_string());
    }
    let res = polite_fetch(url, &with_accept).await?;
    Ok(res.json::<T>().await?)
}

pub async fn fetch_text(url: &str, opts: &FetchOpts) -> Result<String> {
    let res = polite_fetch(url, opts).await?;
    Ok(res.text().await?)
}

pub async fn fetch_bytes(url: &str, opts: &FetchOpts) -> Result<Vec<u8>> {
    let res = polite_fetch(url, opts).await?;
    Ok(res.bytes().await?.to_vec())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_http::{Response, TestServer};
    use std::io::{Read, Write};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    /// Retryable statuses with the waiting shrunk to nothing; production keeps
    /// the real backoff, which is measured in tens of seconds.
    fn fast() -> FetchOpts {
        FetchOpts {
            min_interval_ms: Some(1),
            backoff_ms: Some(1),
            ..Default::default()
        }
    }

    /// A caller-supplied user-agent must replace the default, never join it:
    /// WAF-fronted sources reject requests carrying two user-agent headers.
    #[tokio::test]
    async fn custom_user_agent_replaces_the_default() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut buf = [0u8; 4096];
            let n = stream.read(&mut buf).unwrap();
            let request = String::from_utf8_lossy(&buf[..n]).to_string();
            stream
                .write_all(b"HTTP/1.1 200 OK\r\ncontent-length: 2\r\n\r\nok")
                .unwrap();
            request
        });

        let opts = FetchOpts::min_interval(1).with_header("user-agent", "test-browser/1.0");
        let res = polite_fetch(&format!("http://{addr}/x"), &opts)
            .await
            .unwrap();
        assert_eq!(res.status().as_u16(), 200);

        let request = server.join().unwrap();
        let ua_lines: Vec<&str> = request
            .lines()
            .filter(|l| l.to_lowercase().starts_with("user-agent:"))
            .collect();
        assert_eq!(
            ua_lines.len(),
            1,
            "exactly one user-agent header: {request}"
        );
        assert!(ua_lines[0].contains("test-browser/1.0"));
    }

    #[tokio::test]
    async fn a_retryable_status_is_retried_and_the_later_success_is_returned() {
        for status in [429u16, 500, 503] {
            let calls = Arc::new(AtomicUsize::new(0));
            let counter = Arc::clone(&calls);
            let server = TestServer::start(move |_| match counter.fetch_add(1, Ordering::SeqCst) {
                0 | 1 => Response::status(status, "not yet"),
                _ => Response::text("done"),
            });
            let body = fetch_text(&format!("{}/x", server.base), &fast())
                .await
                .unwrap_or_else(|e| panic!("{status} should recover: {e}"));
            assert_eq!(body, "done");
            assert_eq!(calls.load(Ordering::SeqCst), 3, "{status} took two retries");
        }
    }

    #[tokio::test]
    async fn attempts_run_out_and_the_status_is_reported() {
        let server = TestServer::start(|_| Response::status(503, "still down"));
        let mut opts = fast();
        opts.max_attempts = Some(2);
        let err = fetch_text(&format!("{}/x", server.base), &opts)
            .await
            .expect_err("exhausted");
        assert!(err.to_string().contains("503"), "got {err}");
        assert_eq!(server.hits(), 2, "the attempt cap is honoured");
    }

    #[tokio::test]
    async fn a_dropped_connection_is_retried_and_the_later_success_is_returned() {
        let calls = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&calls);
        let server = TestServer::start(move |_| match counter.fetch_add(1, Ordering::SeqCst) {
            0 => Response::hang_up(),
            _ => Response::text("done"),
        });
        let body = fetch_text(&format!("{}/x", server.base), &fast())
            .await
            .expect("a dropped connection should recover");
        assert_eq!(body, "done");
        assert_eq!(server.hits(), 2, "one retry");
    }

    #[tokio::test]
    async fn a_connection_that_keeps_dropping_runs_out_and_says_why() {
        let server = TestServer::start(|_| Response::hang_up());
        let mut opts = fast();
        opts.max_attempts = Some(3);
        let err = fetch_text(&format!("{}/x", server.base), &opts)
            .await
            .expect_err("exhausted");
        assert_eq!(server.hits(), 3, "the attempt cap is honoured");
        // reqwest's own message stops at "error sending request"; the
        // causes under it say the connection closed.
        let message = err.to_string();
        assert!(
            message.starts_with("error sending request"),
            "got {message}"
        );
        assert!(message.contains(": "), "causes follow: {message}");
    }

    #[tokio::test]
    async fn a_firewall_refusal_past_599_fails_on_the_first_try() {
        let server = TestServer::start(|_| Response::status(999, "Request Blocked"));
        let err = fetch_text(&format!("{}/x", server.base), &fast())
            .await
            .expect_err("a refusal is final");
        assert!(err.to_string().contains("999"), "got {err}");
        assert_eq!(server.hits(), 1, "asking again changes nothing");
    }

    #[tokio::test]
    async fn a_host_that_does_not_answer_is_unreachable_and_one_that_refuses_is_not() {
        // Swamped or down on every try, in a gateway's words or the host's.
        for status in [502u16, 503, 504] {
            let server = TestServer::start(move |_| Response::status(status, "no origin"));
            let err = fetch_text(&format!("{}/x", server.base), &fast())
                .await
                .expect_err("down");
            assert!(is_unreachable(&err), "{status} is a host not answering");
            assert!(err.to_string().contains(&status.to_string()), "got {err}");
            assert!(
                is_unreachable(&err.context("reading the members file")),
                "context a caller adds does not hide it"
            );
        }

        // A connection that keeps dropping, and one nothing accepts.
        let dropping = TestServer::start(|_| Response::hang_up());
        let err = fetch_text(&format!("{}/x", dropping.base), &fast())
            .await
            .expect_err("dropped");
        assert!(is_unreachable(&err), "got {err}");
        let closed = {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            listener.local_addr().unwrap()
        };
        let err = fetch_text(&format!("http://{closed}/x"), &fast())
            .await
            .expect_err("refused");
        assert!(is_unreachable(&err), "got {err}");

        // An answer, however unwelcome, is the host answering.
        for status in [400u16, 403, 404, 429, 500, 999] {
            let server = TestServer::start(move |_| Response::status(status, "no"));
            let err = fetch_text(&format!("{}/x", server.base), &fast())
                .await
                .expect_err("an error status");
            assert!(!is_unreachable(&err), "{status} is an answer: {err}");
        }
    }

    #[tokio::test]
    async fn a_status_the_caller_accepts_comes_back_as_an_answer() {
        let server = TestServer::start(|_| Response::status(404, "no such prompt"));
        let mut opts = fast();
        opts.accept_statuses = vec![404];
        let res = polite_fetch(&format!("{}/x", server.base), &opts)
            .await
            .expect("a 404 the caller expects is not an error");
        assert_eq!(res.status().as_u16(), 404);
        assert_eq!(server.hits(), 1, "and it is not retried either");
    }

    #[tokio::test]
    async fn a_client_error_fails_on_the_first_try() {
        for status in [400u16, 403, 404] {
            let server = TestServer::start(move |_| Response::status(status, "no"));
            let err = fetch_text(&format!("{}/x", server.base), &fast())
                .await
                .expect_err("client errors are final");
            assert!(err.to_string().contains(&status.to_string()), "got {err}");
            assert_eq!(server.hits(), 1, "{status} is not worth retrying");
        }
    }

    #[tokio::test]
    async fn json_asks_for_json_and_bytes_come_back_whole() {
        let server = TestServer::start(|req| match req.path.starts_with("/json") {
            true => Response::json(serde_json::json!({ "n": 7 }).to_string()),
            false => Response::bytes(vec![0u8, 159, 146, 150], "application/octet-stream"),
        });

        let value: serde_json::Value = fetch_json(&format!("{}/json", server.base), &fast())
            .await
            .expect("json");
        assert_eq!(value["n"], 7);

        // Not valid utf-8, so it must survive as bytes rather than as text.
        let bytes = fetch_bytes(&format!("{}/bin", server.base), &fast())
            .await
            .expect("bytes");
        assert_eq!(bytes, vec![0u8, 159, 146, 150]);

        let sent = server.requests();
        assert_eq!(
            sent[0].header("accept"),
            Some("application/json"),
            "fetch_json defaults the accept header"
        );
        assert_eq!(sent[0].method, "GET");
    }

    #[tokio::test]
    async fn a_caller_supplied_accept_header_is_not_overwritten() {
        let server = TestServer::start(|_| Response::json("{}"));
        let mut opts = fast();
        opts.accept = Some("application/sparql-results+json".to_string());
        let _: serde_json::Value = fetch_json(&format!("{}/q", server.base), &opts)
            .await
            .expect("json");
        assert_eq!(
            server.requests()[0].header("accept"),
            Some("application/sparql-results+json")
        );
    }

    #[tokio::test]
    async fn requests_to_one_host_are_spaced_by_the_minimum_interval() {
        let server = TestServer::start(|_| Response::text("ok"));
        let opts = FetchOpts::min_interval(120);
        let started = Instant::now();
        for _ in 0..3 {
            fetch_text(&format!("{}/x", server.base), &opts)
                .await
                .expect("ok");
        }
        // Three requests means two gaps; the first goes out immediately.
        assert!(
            started.elapsed() >= Duration::from_millis(240),
            "spacing collapsed: {:?}",
            started.elapsed()
        );
    }

    #[tokio::test]
    async fn a_url_with_no_host_is_rejected_before_any_request() {
        let err = fetch_text("file:///etc/hosts", &fast())
            .await
            .expect_err("no host");
        assert!(err.to_string().contains("no host"), "got {err}");
    }
}

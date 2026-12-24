use super::*;

const DEFAULT_MODEL: &str = "gemini-3.1-flash-lite";

const DEFAULT_BASE_URL: &str = "https://generativelanguage.googleapis.com/v1beta";

/// Free-tier headroom: nightly needs a handful; the backfill spans a few runs.
pub(super) fn request_cap() -> u32 {
    std::env::var("GEMINI_REQUEST_CAP")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(80)
}

/// Where the model lives and how hard this run may lean on it. A value rather
/// than a set of constants so the whole summarise flow can be pointed at a
/// local server under test.
#[derive(Clone)]
pub struct Gemini {
    pub base_url: String,
    pub api_key: String,
    pub model: String,
    /// Spacing between calls; the free tier counts requests per minute.
    pub min_interval_ms: u64,
    /// Calls per run, so a backfill spans several nights instead of tripping
    /// the daily quota in one.
    pub request_cap: u32,
    /// Langfuse tracing of every call, when its keys are set.
    pub telemetry: Option<Langfuse>,
    /// The Langfuse prompt-management version of each prompt's template, by
    /// prompt name, once registered; a generation links to it.
    pub prompt_versions: HashMap<&'static str, i64>,
}

/// What a parser made of the model's text, plus anything it had to leave
/// out, which the trace records as a warning.
pub struct Parsed<T> {
    pub value: T,
    pub warning: Option<String>,
}

impl<T> Parsed<T> {
    pub(super) fn clean(value: T) -> Self {
        Parsed {
            value,
            warning: None,
        }
    }
}

/// A reply the API gave: the text, what it cost and why it stopped.
struct Reply {
    text: String,
    usage: Option<Usage>,
    /// Gemini's finishReason: STOP for a complete answer, otherwise why the
    /// text ends where it does (MAX_TOKENS, SAFETY, ...).
    finish_reason: Option<String>,
    /// The concrete model version that served the call, when reported.
    model_version: Option<String>,
}

impl Gemini {
    pub fn from_env() -> Result<Self> {
        Ok(Gemini {
            base_url: DEFAULT_BASE_URL.to_string(),
            api_key: std::env::var("GEMINI_API_KEY")
                .map_err(|_| anyhow!("GEMINI_API_KEY not set; skipping AI summaries"))?,
            model: std::env::var("GEMINI_MODEL").unwrap_or_else(|_| DEFAULT_MODEL.to_string()),
            min_interval_ms: 6500,
            request_cap: request_cap(),
            telemetry: Langfuse::from_env().inspect(|_| {
                println!("summarise: Langfuse tracing on");
            }),
            prompt_versions: HashMap::new(),
        })
    }

    /// Mirrors each prompt's template into Langfuse prompt management and
    /// remembers the version there whose text it is, so every generation
    /// links to the exact text that produced it. Code stays the source of
    /// truth: a template changed here becomes a new version there on the
    /// next run, and an edit made there is superseded the same way. Without
    /// tracing, or when Langfuse cannot be reached, calls simply go unlinked.
    pub async fn with_prompts_registered(&self) -> Gemini {
        let mut gemini = self.clone();
        let Some(telemetry) = &self.telemetry else {
            return gemini;
        };
        for prompt in PROMPTS {
            match telemetry
                .register_prompt(prompt.name, prompt.template)
                .await
            {
                Ok(version) => {
                    gemini.prompt_versions.insert(prompt.name, version);
                }
                Err(err) => eprintln!(
                    "telemetry: {} not registered in Langfuse prompt management: {err}",
                    prompt.name
                ),
            }
        }
        if !gemini.prompt_versions.is_empty() {
            let listed = PROMPTS
                .iter()
                .filter_map(|p| {
                    gemini
                        .prompt_versions
                        .get(p.name)
                        .map(|v| format!("{} {v}", p.name))
                })
                .collect::<Vec<_>>()
                .join(", ");
            println!("summarise: prompts registered in Langfuse ({listed})");
        }
        gemini
    }

    /// One call to the model, parsed and traced as a unit under the prompt's
    /// name. The parse runs inside the trace so that a reply the job could
    /// not use is an error on the generation in Langfuse, with the text that
    /// was unusable, and a reply that left items out is a warning there,
    /// rather than either being a success with a line in the workflow log.
    pub(super) async fn generate<T>(
        &self,
        prompt: &Prompt,
        text: &str,
        metadata: &[(&str, String)],
        parse: impl FnOnce(&str) -> Result<Parsed<T>>,
    ) -> Result<T> {
        let parameters =
            serde_json::json!({ "responseMimeType": "application/json", "temperature": 0.2 });
        let started = SystemTime::now();
        let (reply, result) = match self.call(text, &parameters).await {
            Ok(reply) => {
                let result = parse(&reply.text);
                (Some(reply), result)
            }
            Err(err) => (None, Err(err)),
        };
        if let Some(telemetry) = &self.telemetry {
            let mut metadata: Vec<(&str, String)> = metadata.to_vec();
            if let Some(reason) = reply.as_ref().and_then(|r| r.finish_reason.clone()) {
                metadata.push(("finish_reason", reason));
            }
            if let Some(model_version) = reply.as_ref().and_then(|r| r.model_version.clone()) {
                metadata.push(("model_version", model_version));
            }
            let status = match (&reply, &result) {
                (
                    _,
                    Ok(Parsed {
                        warning: Some(warning),
                        ..
                    }),
                ) => CallStatus::Warning(warning.clone()),
                (_, Ok(_)) => CallStatus::Ok,
                (Some(_), Err(err)) => CallStatus::Error(format!("unusable reply: {err}")),
                (None, Err(err)) => CallStatus::Error(err.to_string()),
            };
            let version = format!("v{}", prompt.version);
            telemetry
                .record(&ModelCall {
                    name: prompt.name,
                    version: &version,
                    prompt_version: self.prompt_versions.get(prompt.name).copied(),
                    model: &self.model,
                    parameters: &parameters,
                    prompt: text,
                    output: reply.as_ref().map(|r| r.text.as_str()),
                    status,
                    usage: reply.as_ref().and_then(|r| r.usage),
                    started,
                    ended: SystemTime::now(),
                    metadata: &metadata,
                })
                .await;
        }
        result.map(|parsed| parsed.value)
    }

    /// politeFetch paces requests per host and retries 429/5xx with backoff,
    /// which keeps the run inside the free-tier per-minute limits.
    async fn call(&self, prompt: &str, parameters: &Value) -> Result<Reply> {
        let body = serde_json::json!({
            "contents": [{ "parts": [{ "text": prompt }] }],
            "generationConfig": parameters,
        });
        let mut opts = FetchOpts::min_interval(self.min_interval_ms)
            .with_header("x-goog-api-key", &self.api_key);
        opts.post_json = Some(serde_json::to_string(&body)?);
        // An overloaded model answers 503 for minutes at a time, and the
        // default two-second steps burn every attempt before it clears.
        // Twenty-second steps (20, 40, then 60 seconds) ride out most windows.
        opts.backoff_ms = Some(20_000);
        let res = polite_fetch(
            &format!(
                "{}/models/{}:generateContent",
                self.base_url.trim_end_matches('/'),
                self.model
            ),
            &opts,
        )
        .await?;
        let data: Value = res.json().await?;
        let text_at = |pointer: &str| {
            data.pointer(pointer)
                .and_then(Value::as_str)
                .map(str::to_string)
        };
        let finish_reason = text_at("/candidates/0/finishReason");
        let model_version = text_at("/modelVersion");
        let Some(text) = text_at("/candidates/0/content/parts/0/text").filter(|t| !t.is_empty())
        else {
            // Why there is no text is the useful part: a reply cut off at the
            // token limit and one blocked for safety call for different fixes.
            let why = finish_reason
                .clone()
                .or_else(|| text_at("/promptFeedback/blockReason"))
                .map(|reason| format!(" ({reason})"))
                .unwrap_or_default();
            return Err(anyhow!("gemini: empty response{why}"));
        };
        Ok(Reply {
            text,
            usage: Usage::from_gemini(&data),
            finish_reason,
            model_version,
        })
    }
}

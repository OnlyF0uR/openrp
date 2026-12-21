//! Blocking HTTP client for an OpenAI-compatible provider, spoken to with
//! Chat Completions (see `completions.rs`), or for Anthropic's own API,
//! spoken to with Messages (see `messages.rs`).
//!
//! Every call blocks the calling thread; the desktop app runs them on worker
//! threads so the render loop never waits on the network.

use std::time::Duration;

use serde::Deserialize;
use serde_json::Value;
use ureq::http::Response;

use crate::error::{Error, Result};

/// Longest a response body may take to arrive, streams included.
const BODY_TIMEOUT: Duration = Duration::from_mins(30);
/// Longest wait a `Retry-After` header is trusted with.
const MAX_RETRY_AFTER: Duration = Duration::from_mins(10);
/// Anthropic's API root, whichever way its address was entered.
const ANTHROPIC: &str = "https://api.anthropic.com/v1";
/// The `anthropic-version` requests are made against.
const ANTHROPIC_VERSION: &str = "2026-10-21";

/// A cheaply clonable handle to the API. Clones share one connection pool.
#[derive(Clone)]
pub struct Client {
    agent: ureq::Agent,
    /// The provider's API root: the part before `/chat/completions`.
    base: String,
    /// The provider's API key.
    token: Option<String>,
    /// Whether the provider is spoken to with Messages: Anthropic, or
    /// Cloudflare at its `/messages` address.
    pub(crate) anthropic: bool,
    /// Whether the provider is Cloudflare's AI REST API (AI Gateway).
    cloudflare: bool,
    /// Whether the provider is Google's Gemini API, whose models want their
    /// thought signatures back with every call of the current turn.
    pub(crate) google: bool,
    /// Whether the provider is `OpenRouter`, which passes cache breakpoints
    /// on to the models that want them.
    pub(crate) openrouter: bool,
    /// Whether the provider runs on this machine or the local network.
    local: bool,
}

impl std::fmt::Debug for Client {
    // Hand-written so the bearer token never ends up in logs.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Client")
            .field("base", &self.base)
            .field("anthropic", &self.anthropic)
            .field("authenticated", &self.token.is_some())
            .finish_non_exhaustive()
    }
}

/// A chat model offered by the API.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
pub struct Model {
    /// Identifier sent in requests, e.g. `claude-sonnet-5.5`.
    pub id: String,
    /// Display name, e.g. `Claude Sonnet 5.5`.
    #[serde(default)]
    pub name: String,
    /// USD per million prompt tokens; `0` when the server omits it.
    #[serde(default)]
    pub input_cost_per_million: f64,
    /// USD per million generated tokens; `0` when the server omits it.
    #[serde(default)]
    pub output_cost_per_million: f64,
    /// USD per million prompt tokens read from the cache; the input price when omitted.
    #[serde(default)]
    pub cache_read_cost_per_million: Option<f64>,
    /// USD per million prompt tokens written to the cache; the input price when omitted.
    #[serde(default)]
    pub cache_write_cost_per_million: Option<f64>,
    /// Prompt plus output tokens the model accepts; `0` when the server omits
    /// it. OpenRouter calls it `context_length`.
    #[serde(default, alias = "context_length")]
    pub context_window: u64,
    /// Reasoning efforts the model accepts (`none`, `minimal`, `low`,
    /// `medium`, `high`, `xhigh`, `max`); empty when it cannot reason.
    #[serde(default)]
    pub reasoning_levels: Vec<String>,
    /// Request parameters the model takes, as `OpenRouter` lists them;
    /// empty when the server does not say.
    #[serde(default)]
    pub supported_parameters: Vec<String>,
}

/// Parts of the ids of models that cannot hold a conversation: speech,
/// images, video, music, embeddings and the like, which providers such as
/// Google list beside their chat models.
const NOT_CHAT: [&str; 16] = [
    "embed",
    "tts",
    "imagen",
    "-image",
    "veo",
    "lyria",
    "aqa",
    "audio",
    "speech",
    "transcribe",
    "whisper",
    "dall-e",
    "moderation",
    "rerank",
    "-live",
    "robotics",
];

impl Model {
    /// Whether the model looks made for conversation, judged by its id.
    #[must_use]
    pub fn chats(&self) -> bool {
        let id = self.id.to_lowercase();
        !NOT_CHAT.iter().any(|part| id.contains(part))
    }

    /// Whether the model is a preview or experiment, by its id: one that
    /// may be withdrawn, so a poor default.
    #[must_use]
    pub fn trial(&self) -> bool {
        let id = self.id.to_lowercase();
        id.contains("preview") || id.contains("exp")
    }

    /// Whether the model may be sent a sampling temperature: unless its
    /// server lists what it takes and leaves temperature out.
    #[must_use]
    pub fn takes_temperature(&self) -> bool {
        self.supported_parameters.is_empty() || self.supported_parameters.iter().any(|p| p == "temperature")
    }

    /// Whether the model's server lists `min_p` among what it takes.
    #[must_use]
    pub fn takes_min_p(&self) -> bool {
        self.supported_parameters.iter().any(|p| p == "min_p")
    }

    /// One entry of a server's model list; `None` when it names no model.
    /// Prices also come as `OpenRouter` lists them (`pricing`: USD per
    /// token, as text), and a model that takes `reasoning` without naming
    /// its efforts gets the three every such model is offered with there.
    fn listed(entry: &Value) -> Option<Self> {
        let mut model: Self = serde_json::from_value(entry.clone()).ok()?;
        let price = |key: &str| {
            let price = entry.pointer(&format!("/pricing/{key}"))?;
            let price = price.as_f64().or_else(|| price.as_str()?.parse().ok())?;
            // `-1` stands for a price that varies (a router's).
            // Rounded, as `0.0000003` a token is not quite 0.3 a million.
            (price.is_finite() && price >= 0.0).then(|| (price * 1e10).round() / 1e4)
        };
        if model.input_cost_per_million == 0.0 && model.output_cost_per_million == 0.0 {
            model.input_cost_per_million = price("prompt").unwrap_or(0.0);
            model.output_cost_per_million = price("completion").unwrap_or(0.0);
            model.cache_read_cost_per_million = model.cache_read_cost_per_million.or(price("input_cache_read"));
            model.cache_write_cost_per_million = model.cache_write_cost_per_million.or(price("input_cache_write"));
        }
        if model.reasoning_levels.is_empty() && model.supported_parameters.iter().any(|p| p == "reasoning") {
            model.reasoning_levels = ["low", "medium", "high"].map(str::to_owned).to_vec();
        }
        (!model.id.is_empty()).then_some(model)
    }

    /// Cost in USD of a response with the given token counts, pricing cached
    /// prompt tokens the way the server bills them.
    #[must_use]
    pub fn cost(&self, usage: crate::Usage) -> f64 {
        let cached = usage.cached_tokens;
        let written = usage.cache_write_tokens;
        let uncached = usage.input_tokens.saturating_sub(cached.saturating_add(written));
        (uncached as f64 * self.input_cost_per_million
            + cached as f64 * self.cache_read_cost_per_million.unwrap_or(self.input_cost_per_million)
            + written as f64 * self.cache_write_cost_per_million.unwrap_or(self.input_cost_per_million)
            + usage.output_tokens as f64 * self.output_cost_per_million)
            / 1_000_000.0
    }
}

impl Client {
    /// Creates a client for an OpenAI-compatible provider whose API root is
    /// `base_url` (e.g. `https://openrouter.ai/api/v1`), authenticated with
    /// `api_key` when there is one (local servers often need none). An
    /// address on `api.anthropic.com` means Anthropic's own API. One on
    /// `api.cloudflare.com` is AI Gateway: `…/ai/v1/messages` speaks
    /// Messages, any other of its endpoints Chat Completions at `…/ai/v1`.
    #[must_use]
    pub fn new(base_url: &str, api_key: Option<String>) -> Self {
        let agent = ureq::Agent::config_builder()
            .http_status_as_error(false)
            .timeout_connect(Some(Duration::from_secs(15)))
            .timeout_recv_response(Some(Duration::from_secs(120)))
            // Streams may legitimately idle while a model thinks, and the
            // caller gives up on silent ones by itself. This only bounds how
            // long a dead connection can keep its worker thread blocked.
            .timeout_recv_body(Some(BODY_TIMEOUT))
            .user_agent(concat!("openrp/", env!("CARGO_PKG_VERSION")))
            .build()
            .into();
        let host = base_url.split_once("://").and_then(|(_, rest)| rest.split(['/', ':']).next());
        let on = |name: &str| host.is_some_and(|host| host.eq_ignore_ascii_case(name));
        let cloudflare = on("api.cloudflare.com");
        let base = base_url.trim_end_matches('/');
        // Whichever of Cloudflare's endpoints was pasted (`/ai/run`, `/ai/v1/chat/completions`,
        // `/ai/v1/responses`, `/ai/v1/messages`), its root is `…/ai/v1`; only `/messages` means Messages.
        let gateway = base.find("/ai/").filter(|_| cloudflare).map(|at| format!("{}/ai/v1", &base[..at]));
        let anthropic = on("api.anthropic.com") || (gateway.is_some() && base.ends_with("/messages"));
        let base = match gateway {
            _ if on("api.anthropic.com") => ANTHROPIC.to_owned(),
            Some(root) => root,
            None => base.to_owned(),
        };
        let google = on("generativelanguage.googleapis.com");
        let openrouter = on("openrouter.ai");
        let local = host.is_some_and(local);
        Self { agent, base, token: api_key, anthropic, cloudflare, google, openrouter, local }
    }

    /// Lists the available chat models.
    ///
    /// # Errors
    /// Network failure or a non-success response.
    pub fn models(&self) -> Result<Vec<Model>> {
        #[derive(Deserialize)]
        struct Body {
            data: Vec<Value>,
        }
        // ponytail: Cloudflare lists no models (`GET /ai/v1/models` is a 405),
        // so their names are typed; read its list once cloudflare/ai#549 adds one.
        if self.cloudflare {
            return Ok(Vec::new());
        }
        if self.anthropic {
            let request = self.agent.get(format!("{}/models?limit=1000", self.base));
            let response = self.authorize(request.header("anthropic-version", ANTHROPIC_VERSION)).call()?;
            return crate::messages::models(response);
        }
        let response = self.authorize(self.agent.get(format!("{}/models", self.base))).call()?;
        let body: Body = read_json(response)?;
        // An entry that does not read as a model costs only itself.
        Ok(body.data.iter().filter_map(Model::listed).collect())
    }

    /// Whether the provider runs on this machine or the local network: a
    /// server of the user's own, whose samplers are theirs to set.
    #[must_use]
    pub fn is_local(&self) -> bool {
        self.local
    }

    /// Whether replies from `model` use Messages: every model on Anthropic
    /// (or Cloudflare's `/messages`), and Claude (`anthropic/…`) anywhere on
    /// Cloudflare, whose Chat Completions answers Claude in Messages events.
    pub(crate) fn speaks_messages(&self, model: &str) -> bool {
        self.anthropic || (self.cloudflare && model.starts_with("anthropic/"))
    }

    /// POSTs `body` as JSON, authenticated, and returns the raw response
    /// after checking the status. Used by streaming calls that consume the
    /// body incrementally.
    pub(crate) fn post(&self, path: &str, body: &Value) -> Result<Response<ureq::Body>> {
        let mut request = self.agent.post(format!("{}{path}", self.base)).content_type("application/json");
        if path == "/messages" {
            request = request.header("anthropic-version", ANTHROPIC_VERSION);
        }
        check_status(self.authorize(request).send(&serde_json::to_vec(body)?[..])?)
    }

    /// `request` with the provider's credentials: Anthropic's own header,
    /// or a bearer token (Cloudflare's, with its default gateway named,
    /// which its own Workers AI models need).
    fn authorize<B>(&self, mut request: ureq::RequestBuilder<B>) -> ureq::RequestBuilder<B> {
        if self.cloudflare {
            request = request.header("cf-aig-gateway-id", "default");
        }
        match &self.token {
            Some(token) if self.anthropic && !self.cloudflare => request.header("x-api-key", token),
            Some(token) => request.header("Authorization", format!("Bearer {token}")),
            None => request,
        }
    }
}

/// Whether `host` is this machine or one on the local network, by its name.
fn local(host: &str) -> bool {
    let host = host.to_ascii_lowercase();
    match host.parse::<std::net::Ipv4Addr>() {
        Ok(ip) => ip.is_loopback() || ip.is_private(),
        // `[` begins an IPv6 address; one typed by hand is the loopback.
        Err(_) => host == "localhost" || host.rsplit('.').next() == Some("local") || host.starts_with('['),
    }
}

impl Default for Client {
    /// A client with no provider yet: every request fails.
    fn default() -> Self {
        Self::new("", None)
    }
}

/// Decodes a JSON body after checking the status code.
pub(crate) fn read_json<T: serde::de::DeserializeOwned>(response: Response<ureq::Body>) -> Result<T> {
    let mut response = check_status(response)?;
    let text = response.body_mut().read_to_string()?;
    Ok(serde_json::from_str(&text)?)
}

/// Turns non-2xx responses into [`Error::Api`], extracting the server's
/// message from the OpenAI-style `{"error": {...}}` envelope when present.
fn check_status(mut response: Response<ureq::Body>) -> Result<Response<ureq::Body>> {
    let status = response.status();
    if status.is_success() {
        return Ok(response);
    }
    let retry_after = response.headers().get("retry-after").and_then(|v| v.to_str().ok()).and_then(parse_retry_after);
    let text = response.body_mut().read_to_string().unwrap_or_default();
    let (code, message) = parse_error_body(&text);
    let reason = status.canonical_reason().unwrap_or("request failed");
    Err(Error::Api {
        status: status.as_u16(),
        code,
        message: message.unwrap_or_else(|| unparsed_error(reason, &text)),
        retry_after,
    })
}

/// Most characters of an error body that is not JSON shown with its status.
const RAW_ERROR_CHARS: usize = 300;

/// The message of an error whose body (`text`) has no envelope to read:
/// the status's `reason`, then what the server said, if anything, cut to
/// [`RAW_ERROR_CHARS`], so a refusal still says why.
fn unparsed_error(reason: &str, text: &str) -> String {
    let said: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if said.is_empty() {
        return reason.to_owned();
    }
    let mut cut: String = said.chars().take(RAW_ERROR_CHARS).collect();
    if cut.len() < said.len() {
        cut.push('…');
    }
    format!("{reason}: {cut}")
}

/// A `Retry-After` header in seconds, capped at [`MAX_RETRY_AFTER`]. HTTP
/// dates are not worth a date parser here: they mean "use your default".
fn parse_retry_after(value: &str) -> Option<Duration> {
    value.trim().parse::<u64>().ok().map(|secs| Duration::from_secs(secs).min(MAX_RETRY_AFTER))
}

/// Extracts `(code, message)` from an error body. Accepts both
/// `{"error": {"code", "message"}}` and flat `{"error": "code", "message"}`,
/// and Google's, which wraps the envelope in an array and puts a number in
/// `code` and the name in `status` (`[{"error": {"code": 404, "status":
/// "NOT_FOUND", "message"}}]`).
pub(crate) fn parse_error_body(text: &str) -> (Option<String>, Option<String>) {
    let Ok(mut value) = serde_json::from_str::<Value>(text) else {
        return (None, None);
    };
    if let Some(first) = value.as_array_mut().and_then(|all| all.first_mut()) {
        value = first.take();
    }
    let error = value.get("error").unwrap_or(&value);
    let field = |v: &Value, key: &str| v.get(key).and_then(Value::as_str).map(str::to_owned);
    let code = field(error, "code").or_else(|| field(error, "status")).or_else(|| error.as_str().map(str::to_owned));
    let message = field(error, "message").or_else(|| field(&value, "message"));
    (code, message)
}

#[cfg(test)]
mod tests {
    use super::{Client, Model, RAW_ERROR_CHARS, parse_error_body, parse_retry_after, unparsed_error};
    use crate::Usage;

    #[test]
    fn model_pricing() {
        let json = r#"{"id":"m","name":"M","input_cost_per_million":2,"output_cost_per_million":10}"#;
        let model: Model = serde_json::from_str(json).unwrap();
        let cost = model.cost(Usage::new(1_000, 500));
        assert!((cost - 0.007).abs() < 1e-12);
        let bare: Model = serde_json::from_str(r#"{"id":"m"}"#).unwrap();
        assert!(bare.cost(Usage::new(5, 5)).abs() < f64::EPSILON);
        assert_eq!(bare.context_window, 0);

        // 1M input: 600k cached at 0.2, 100k written at 2.5, 300k plain at 2.
        let json = r#"{"id":"m","input_cost_per_million":2,"output_cost_per_million":10,
            "cache_read_cost_per_million":0.2,"cache_write_cost_per_million":2.5,"context_window":1000000}"#;
        let cached: Model = serde_json::from_str(json).unwrap();
        let usage =
            Usage { input_tokens: 1_000_000, output_tokens: 0, cached_tokens: 600_000, cache_write_tokens: 100_000 };
        assert!((cached.cost(usage) - (0.6 + 0.12 + 0.25)).abs() < 1e-9);
        assert_eq!(cached.context_window, 1_000_000);
    }

    #[test]
    fn model_lists_are_read_as_openrouter_writes_them() {
        let entry = serde_json::json!({
            "id": "anthropic/claude", "name": "Claude", "context_length": 200_000,
            "pricing": { "prompt": "0.000003", "completion": "0.000015", "input_cache_read": "0.0000003", "request": "0" },
            "supported_parameters": ["reasoning", "min_p", "temperature"],
        });
        let model = Model::listed(&entry).unwrap();
        assert!(
            (model.input_cost_per_million - 3.0).abs() < 1e-9 && (model.output_cost_per_million - 15.0).abs() < 1e-9
        );
        assert_eq!(model.cache_read_cost_per_million, Some(0.3));
        assert_eq!((model.cache_write_cost_per_million, model.context_window), (None, 200_000));
        assert_eq!(model.reasoning_levels, ["low", "medium", "high"]);
        assert!(model.takes_min_p() && model.takes_temperature());
        // A router's price varies: none is shown.
        let auto = serde_json::json!({ "id": "auto", "pricing": { "prompt": "-1", "completion": "-1" } });
        assert!(Model::listed(&auto).is_some_and(|m| m.input_cost_per_million == 0.0));
        for bad in [serde_json::json!({}), serde_json::json!("m"), serde_json::json!({ "id": "" })] {
            assert!(Model::listed(&bad).is_none());
        }
    }

    #[test]
    fn local_servers_are_known_by_their_address() {
        for url in [
            "http://localhost:11434/v1",
            "http://127.0.0.1:8080",
            "http://192.168.1.20:1234/v1",
            "http://[::1]:80",
            "http://rig.local/v1",
        ] {
            assert!(Client::new(url, None).is_local(), "{url}");
        }
        for url in ["https://openrouter.ai/api/v1", "https://8.8.8.8/v1", "https://localhost.example.com/v1", ""] {
            assert!(!Client::new(url, None).is_local(), "{url}");
        }
    }

    #[test]
    fn chat_models_are_told_from_the_rest() {
        let model = |id: &str| Model { id: id.into(), ..Model::default() };
        for id in ["models/gemini-2.5-flash", "gpt-5", "claude-sonnet-5.5", "gemma-4-27b-it", "meta/llama-4"] {
            assert!(model(id).chats(), "{id}");
        }
        for id in [
            "models/gemini-2.5-flash-preview-tts",
            "models/gemini-2.5-flash-image",
            "models/text-embedding-004",
            "models/imagen-4.0-generate-001",
            "models/veo-3.0-generate-001",
            "models/gemini-2.5-flash-native-audio-latest",
            "models/gemini-live-2.5-flash",
        ] {
            assert!(!model(id).chats(), "{id}");
        }
        assert!(model("models/gemini-3-pro-preview").trial() && !model("models/gemini-2.5-pro").trial());
    }

    #[test]
    fn anthropic_is_known_by_its_host() {
        let client = |url: &str| super::Client::new(url, None);
        for url in
            ["https://api.anthropic.com", "https://API.anthropic.com/v1/messages", "http://api.anthropic.com:443/"]
        {
            assert!(client(url).anthropic && client(url).base == super::ANTHROPIC, "{url}");
        }
        for url in ["https://openrouter.ai/api/v1", "https://api.anthropic.com.evil.example/v1", "api.anthropic.com"] {
            assert!(!client(url).anthropic, "{url}");
        }
        assert_eq!(client("http://localhost:11434/v1/").base, "http://localhost:11434/v1");
        assert!(!client("https://example.com/v1/messages").anthropic, "only Cloudflare's /messages");
    }

    #[test]
    fn cloudflare_speaks_what_its_address_ends_in() {
        let account = "https://api.cloudflare.com/client/v4/accounts/abc";
        let root = format!("{account}/ai/v1");
        let messages = super::Client::new(&format!("{root}/messages/"), None);
        assert!(messages.cloudflare && messages.anthropic && messages.base == root);
        for end in ["/ai/v1", "/ai/v1/chat/completions", "/ai/v1/responses", "/ai/run"] {
            let completions = super::Client::new(&format!("{account}{end}"), None);
            assert!(completions.cloudflare && !completions.anthropic && completions.base == root, "{end}");
            // Its Chat Completions answers Claude in Messages events: Claude speaks Messages.
            assert!(completions.speaks_messages("anthropic/claude-haiku-5.5"), "{end}");
            assert!(!completions.speaks_messages("@cf/google/gemma-4"), "{end}");
        }
        assert!(
            !super::Client::new("https://openrouter.ai/api/v1", None).speaks_messages("anthropic/claude-haiku-5.5")
        );
        assert!(super::Client::new(&root, None).models().unwrap().is_empty(), "no request: Cloudflare lists none");
    }

    #[test]
    fn error_bodies() {
        let nested = r#"{"error":{"message":"Wrong code","type":"x","code":"invalid_code"}}"#;
        assert_eq!(parse_error_body(nested), (Some("invalid_code".into()), Some("Wrong code".into())));
        let flat = r#"{"error":"authorization_pending","message":"Not yet"}"#;
        assert_eq!(parse_error_body(flat), (Some("authorization_pending".into()), Some("Not yet".into())));
        assert_eq!(parse_error_body("<html>"), (None, None));
        let google = r#"[{"error":{"code":404,"message":"models/x is not found","status":"NOT_FOUND"}}]"#;
        assert_eq!(parse_error_body(google), (Some("NOT_FOUND".into()), Some("models/x is not found".into())));
        assert_eq!(parse_error_body("[]"), (None, None));
        // A body with no envelope still says why, cut short.
        assert_eq!(unparsed_error("Bad Request", " \n"), "Bad Request");
        assert_eq!(unparsed_error("Bad Request", "Invalid\n  argument"), "Bad Request: Invalid argument");
        let long = unparsed_error("Bad Request", &"é".repeat(400));
        assert!(long.ends_with('…') && long.chars().count() == "Bad Request: ".len() + RAW_ERROR_CHARS + 1);
    }

    #[test]
    fn retry_after_headers() {
        assert_eq!(parse_retry_after(" 7 "), Some(std::time::Duration::from_secs(7)));
        assert_eq!(parse_retry_after("999999"), Some(super::MAX_RETRY_AFTER), "capped");
        assert_eq!(parse_retry_after("Wed, 21 Oct 2015 07:28:00 GMT"), None);
    }
}

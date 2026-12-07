//! Runtime settings: a session's `config.json`, loaded once when the session starts. Each key is documented in the
//! file itself (`_doc`), for the person and for the model, which can read it.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

pub const RESPONSES: &str = "openai-responses";
pub const ANTHROPIC: &str = "anthropic";
pub const CHAT: &str = "openai-chat";
pub const PROVIDERS: [&str; 3] = [RESPONSES, ANTHROPIC, CHAT];

pub const DEFAULT_STUDIO_PORT: u16 = 44877;

/// The Studio bridge port: `ROHAND_STUDIO_PORT`, else the person's setting, else the default.
pub fn studio_port(setting: Option<u16>) -> u16 {
    std::env::var("ROHAND_STUDIO_PORT")
        .ok()
        .and_then(|v| v.trim().parse().ok())
        .or(setting)
        .unwrap_or(DEFAULT_STUDIO_PORT)
}

/// USD per token for one model, overriding the built-in table.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PriceOverride {
    pub input: f64,
    pub cached_input: f64,
    pub output: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_write: Option<f64>,
}

/// Which environment variables bash commands get. Not a security boundary: it keeps keys out of command output.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct EnvPolicy {
    /// all | core | none
    pub inherit: Option<String>,
    /// false drops every *KEY*, *SECRET* and *TOKEN* variable
    pub ignore_default_excludes: Option<bool>,
    pub exclude: Vec<String>,
    pub include_only: Vec<String>,
    pub set: Map<String, Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub model: String,
    pub provider: String,
    pub api_base: Option<String>,
    pub api_key_env: Option<String>,
    pub auth: String,
    pub stream: bool,
    pub prompt_cache_key: bool,
    pub reasoning_effort: Option<String>,
    pub reasoning_summary: Option<String>,
    pub service_tier: Option<String>,
    pub max_output_tokens: Option<u64>,
    pub parallel_tool_calls: bool,
    pub keep_reasoning_items: bool,
    pub workdir: String,
    pub bash_timeout_s: u64,
    pub tool_output_max_chars: usize,
    pub status_line: bool,
    pub max_turns: Option<u64>,
    pub max_cost_usd: Option<f64>,
    pub pricing_per_token: Option<PriceOverride>,
    pub context_window: Option<u64>,
    pub shell_environment_policy: Option<EnvPolicy>,
    pub send_reasoning: Value,
    pub request_extra: Option<Map<String, Value>>,
    pub request_max_retries: u32,
    pub stream_max_retries: u32,
    pub stream_idle_timeout_ms: u64,
    pub unbounded_connection_retries: bool,
    pub retry_budget_s: Option<f64>,
    /// Gateway prefix -> one account behind it (`{"gw-": "team-a"}`), as LiteLLM names deployments.
    pub accounts: Option<Map<String, Value>>,
    pub studio_port: u16,
    pub progress_updates: bool,
    pub image_max_bytes: usize,
    pub compaction: Option<CompactionCfg>,
    #[serde(rename = "_doc", skip_serializing_if = "Option::is_none")]
    pub doc: Option<Value>,
}

/// Opt-in rolling summaries; off unless `enabled`. By default the model manages its own context.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct CompactionCfg {
    pub enabled: bool,
    pub threshold_tokens: Option<u64>,
    pub reserve_tokens: u64,
    pub keep_recent_tokens: u64,
    /// `"provider/model"` -> token budgets for that model only.
    pub model_overrides: Map<String, Value>,
}

impl Default for CompactionCfg {
    fn default() -> Self {
        CompactionCfg {
            enabled: false,
            threshold_tokens: None,
            reserve_tokens: 16384,
            keep_recent_tokens: 20000,
            model_overrides: Map::new(),
        }
    }
}

impl Default for Config {
    fn default() -> Self {
        Config {
            model: "gpt-6.1-sol".into(),
            provider: RESPONSES.into(),
            api_base: None,
            api_key_env: None,
            auth: "auto".into(),
            stream: true,
            prompt_cache_key: true,
            reasoning_effort: Some("high".into()),
            reasoning_summary: None,
            service_tier: None,
            max_output_tokens: None,
            parallel_tool_calls: true,
            keep_reasoning_items: true,
            workdir: ".".into(),
            bash_timeout_s: 120,
            tool_output_max_chars: 40000,
            status_line: true,
            max_turns: Some(1000),
            max_cost_usd: None,
            pricing_per_token: None,
            context_window: None,
            shell_environment_policy: None,
            send_reasoning: Value::String("auto".into()),
            request_extra: None,
            request_max_retries: 4,
            stream_max_retries: 5,
            stream_idle_timeout_ms: 300_000,
            unbounded_connection_retries: true,
            retry_budget_s: None,
            accounts: None,
            studio_port: DEFAULT_STUDIO_PORT,
            progress_updates: false,
            image_max_bytes: 4_000_000,
            compaction: None,
            doc: None,
        }
    }
}

impl Config {
    pub fn with_doc(mut self) -> Self {
        self.doc = Some(doc());
        self
    }

    pub fn api_base(&self) -> String {
        let default = match self.provider.as_str() {
            ANTHROPIC => "https://api.anthropic.com",
            CHAT => "",
            _ => "https://api.openai.com/v1",
        };
        self.api_base.clone().filter(|s| !s.is_empty()).unwrap_or_else(|| default.to_string())
    }

    pub fn api_key_env(&self) -> String {
        let default = if self.provider == ANTHROPIC { "ANTHROPIC_API_KEY" } else { "OPENAI_API_KEY" };
        self.api_key_env.clone().filter(|s| !s.is_empty()).unwrap_or_else(|| default.to_string())
    }

    /// The effort each request asks for: the one the model's name asks for (gpt-5.6-sol-low), else the setting.
    pub fn request_effort(&self) -> Option<String> {
        crate::models::effort_in_name(&self.model).map(str::to_string).or_else(|| self.reasoning_effort.clone())
    }

    pub fn effort(&self) -> String {
        self.request_effort().unwrap_or_else(|| "medium".into())
    }
}

/// The default model for a provider; Chat Completions has none, the service decides what it serves.
pub fn default_model(provider: &str) -> Option<&'static str> {
    match provider {
        ANTHROPIC => Some("claude-opus-5-5"),
        CHAT => None,
        _ => Some("gpt-6.1-sol"),
    }
}

fn doc() -> Value {
    json!({
        "model": "model name sent to the API (a gateway at api_base may map it to a deployment)",
        "provider": "openai-responses | anthropic | openai-chat: the API, and the native format of transcript.json",
        "api_base": "API base URL; null = the provider's own (Chat Completions needs one, e.g. a gateway)",
        "api_key_env": "environment variable holding the API key (else the key saved under that name by \
                        `rohand login`); null = the provider's usual variable",
        "auth": "auto | api_key | none: none sends no key (a local server or a gateway that needs none)",
        "stream": "stream responses as server-sent events",
        "prompt_cache_key": "openai-responses: send the session ID as prompt_cache_key so turns share a prompt cache",
        "reasoning_effort": "reasoning effort of every model call (none | low | medium | high | xhigh | max, as the \
                             model supports); a model whose name ends in one (gpt-5.6-sol-low) uses that one",
        "reasoning_summary": "auto | concise | detailed: ask for reasoning summaries to show the person; null = none",
        "service_tier": "openai-responses: processing tier sent unchanged, e.g. priority; null = omit",
        "max_output_tokens": "cap on output tokens per model call; null = the model's maximum",
        "parallel_tool_calls": "whether the model may emit several tool calls in one turn (they run in order)",
        "keep_reasoning_items": "keep reasoning items (encrypted reasoning, thinking blocks) in the transcript",
        "workdir": "cwd of bash and the base for relative paths",
        "bash_timeout_s": "default seconds before a bash command is killed (bash may pass timeout_s per call)",
        "tool_output_max_chars": "a tool result longer than this is truncated in the middle in the transcript; the \
                                  full text is saved under log/outputs/",
        "status_line": "append a one-line status (turn, context size, tokens, cost, elapsed) after every turn",
        "max_turns": "maximum loop iterations per run or user message; null = unlimited",
        "max_cost_usd": "the loop stops when the accumulated cost exceeds this; null = unlimited",
        "pricing_per_token": "USD per token for the cost shown to you: input, cached_input, output and optionally \
                              cache_write; null = the built-in price of the model, or no cost when it is unknown",
        "context_window": "the model's context window in tokens, shown to you in the status line; null = not shown",
        "shell_environment_policy": "environment of bash commands: inherit (all | core | none), \
                                     ignore_default_excludes, exclude, include_only, set",
        "send_reasoning": "openai-chat: auto | true | false: send earlier reasoning back where the model expects it",
        "request_extra": "extra request fields merged into every request (they win over RoHand's own)",
        "request_max_retries": "HTTP request retries (0-100)",
        "stream_max_retries": "stream reconnection retries (0-100)",
        "stream_idle_timeout_ms": "milliseconds without response data before the call is retried",
        "unbounded_connection_retries": "keep waiting for a lost network (5, 10, 20, 40, then 60 seconds between \
                                         attempts) until stopped, instead of giving up after the request retries",
        "retry_budget_s": "optional cap on the seconds spent waiting between retries of one model call; null = none",
        "accounts": "gateway prefix -> one account behind it, e.g. {\"gw-\": \"team-a\"}: gw-gpt-6-astra is requested \
                     as gw/gpt-6-astra@team-a (LiteLLM deployment names); null = the gateway picks",
        "studio_port": "port of the local Roblox Studio bridge (`rohand studio`) on 127.0.0.1",
        "progress_updates": "progress instructions in the prompt and bounded silence reminders (interactive \
                             sessions default to true)",
        "image_max_bytes": "largest image file attached from the person's message",
        "compaction": "optional automatic summaries of older context: {\"enabled\": true, \"threshold_tokens\", \
                       \"reserve_tokens\", \"keep_recent_tokens\", \"model_overrides\"}; null = off, the model \
                       manages its own context",
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn partial_config_keeps_defaults() {
        let cfg: Config = serde_json::from_str(r#"{"model": "claude-opus-5-5", "provider": "anthropic"}"#).unwrap();
        assert_eq!(cfg.bash_timeout_s, 120);
        assert_eq!(cfg.api_base(), "https://api.anthropic.com");
        assert_eq!(cfg.api_key_env(), "ANTHROPIC_API_KEY");
        assert_eq!(cfg.studio_port, DEFAULT_STUDIO_PORT);
    }

    #[test]
    fn a_models_name_sets_its_effort() {
        let mut cfg =
            Config { model: "gpt-5.5-extra-high".into(), reasoning_effort: Some("low".into()), ..Default::default() };
        assert_eq!(cfg.request_effort().as_deref(), Some("xhigh"));
        assert_eq!(cfg.effort(), "xhigh");
        cfg.model = "composer-2.5-fast".into();
        assert_eq!(cfg.request_effort().as_deref(), Some("low"), "a variant that is no effort keeps the setting");
        cfg.reasoning_effort = None;
        assert_eq!(cfg.request_effort(), None);
        assert_eq!(cfg.effort(), "medium");
    }

    #[test]
    fn doc_round_trips() {
        let cfg = Config::default().with_doc();
        let text = serde_json::to_string(&cfg).unwrap();
        assert!(text.contains("\"_doc\""));
        let back: Config = serde_json::from_str(&text).unwrap();
        assert!(back.doc.is_some());
    }
}

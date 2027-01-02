//! The OpenAI-compatible client and `ChatBackend` implementation.
//!
//! Unlike the other three, everything about this backend is user-supplied: a
//! display name, a base URL, an optional key and optional headers. Several can
//! be configured at once, each with its own `BackendId`, which is also the
//! account name its key is stored under.

use futures_util::stream::BoxStream;
use std::collections::BTreeMap;
use std::sync::Arc;
use tokio_util::sync::CancellationToken;
use ws_context::{
    BackendError, BackendEvent, BackendId, BackendRequest, ChatBackend, ModelCapabilities,
    ModelInfo, ModelProfiles, ModelRef, ReasoningSupport,
};
use ws_secrets::SecretStore;

use super::decode::CompatDecoder;
use super::encode::build_body;
use crate::http::{post_with_retry, summarise_error};
use crate::retry::RetryPolicy;
use crate::stream::event_stream;

/// A user-configured OpenAI-compatible endpoint.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompatConfig {
    pub id: BackendId,
    pub display_name: String,
    pub base_url: String,
    /// Extra headers some gateways require (a routing header, say).
    pub extra_headers: BTreeMap<String, String>,
    /// False for a local server that needs no key, so a missing key is not
    /// reported as an error.
    pub requires_key: bool,
}

#[derive(Debug, Clone)]
pub struct CompatBackend {
    config: CompatConfig,
    http: reqwest::Client,
    secrets: SecretStore,
    profiles: Arc<dyn ModelProfiles>,
    retry: RetryPolicy,
}

impl CompatBackend {
    #[must_use]
    pub fn new(config: CompatConfig, profiles: Arc<dyn ModelProfiles>) -> Self {
        Self {
            config,
            http: reqwest::Client::new(),
            secrets: SecretStore::new(),
            profiles,
            retry: RetryPolicy::default(),
        }
    }

    #[must_use]
    pub fn with_retry(mut self, retry: RetryPolicy) -> Self {
        self.retry = retry;
        self
    }

    #[must_use]
    pub fn display_name(&self) -> &str {
        &self.config.display_name
    }

    fn base(&self) -> &str {
        self.config.base_url.trim_end_matches('/')
    }

    /// Headers for a request, including the bearer token when one is set.
    fn headers(&self) -> Result<Vec<(&str, String)>, BackendError> {
        let mut headers: Vec<(&str, String)> = Vec::new();

        match self.secrets.get_key(self.config.id.as_str()) {
            Ok(Some(key)) => {
                headers.push(("authorization", format!("Bearer {}", key.expose())));
            }
            Ok(None) if self.config.requires_key => {
                return Err(BackendError::MissingApiKey {
                    backend: self.config.id.clone(),
                });
            }
            // A local server that needs no key is the normal case here, and it
            // must work on a machine with no credential store at all (a Linux
            // box without a desktop keyring).
            Ok(None) => {}
            Err(ws_secrets::SecretError::NoStore(_)) if !self.config.requires_key => {}
            Err(e) => {
                return Err(BackendError::Transport {
                    backend: self.config.id.clone(),
                    message: e.to_string(),
                });
            }
        }

        for (name, value) in &self.config.extra_headers {
            headers.push((name.as_str(), value.clone()));
        }
        Ok(headers)
    }
}

#[async_trait::async_trait]
impl ChatBackend for CompatBackend {
    fn id(&self) -> BackendId {
        self.config.id.clone()
    }

    async fn list_models(&self) -> Result<Vec<ModelInfo>, BackendError> {
        let headers = self.headers()?;
        for path in list_paths(self.base()) {
            let mut builder = self.http.get(format!("{}{path}", self.base()));
            for (name, value) in &headers {
                builder = builder.header(*name, value);
            }

            let resp = builder.send().await.map_err(|e| BackendError::Transport {
                backend: self.config.id.clone(),
                message: e.to_string(),
            })?;

            // `/models` is optional in this protocol. A server without it is
            // usable; the user adds model ids by hand.
            if !resp.status().is_success() {
                tracing::debug!(
                    backend = %self.config.id,
                    status = resp.status().as_u16(),
                    path,
                    "endpoint does not serve a model list"
                );
                continue;
            }

            let body: serde_json::Value =
                resp.json().await.map_err(|e| BackendError::Protocol {
                    backend: self.config.id.clone(),
                    message: e.to_string(),
                })?;
            return Ok(parse_model_list(&self.config.id, &body));
        }
        Ok(Vec::new())
    }

    fn capabilities(&self, model: &ModelRef) -> ModelCapabilities {
        // Whatever the profile says, this protocol cannot replay reasoning:
        // there is nothing signed to replay. Declaring it
        // here keeps the context builder from ever trying.
        ModelCapabilities {
            reasoning: ReasoningSupport::None,
            ..self.profiles.capabilities(model)
        }
    }

    /// Chat Completions takes `tools`; a server or model that cannot use
    /// them answers with an error (OpenRouter's tool-less models are left out
    /// of the list for that reason).
    fn supports_tools(&self, _model: &ModelRef) -> bool {
        true
    }

    fn quiet_limit(&self) -> Option<std::time::Duration> {
        (!is_near(self.base())).then_some(std::time::Duration::from_secs(10 * 60))
    }

    async fn stream(
        &self,
        request: BackendRequest,
        cancel: CancellationToken,
    ) -> Result<BoxStream<'static, BackendEvent>, BackendError> {
        let headers = self.headers()?;
        let mut body = build_body(&request, true);
        if is_openrouter(self.base()) {
            keep_cached(&mut body, &request);
        }

        let resp = post_with_retry(
            &self.http,
            &self.config.id,
            &format!("{}/chat/completions", self.base()),
            headers,
            &body,
            self.retry,
            summarise_error,
        )
        .await?;

        let decoder = CompatDecoder::new(self.config.id.clone(), request.model.model_id.clone());
        Ok(event_stream(resp, decoder, self.config.id.clone(), cancel))
    }
}

/// Where to ask for the models, best first. OpenRouter's plain list has every
/// model it knows; its `/models/user` has the ones this key may use, without
/// those the account's privacy settings and guardrails refuse.
fn list_paths(base: &str) -> &'static [&'static str] {
    if is_openrouter(base) {
        &["/models/user", "/models"]
    } else {
        &["/models"]
    }
}

fn is_openrouter(base: &str) -> bool {
    let host = host(base);
    host == "openrouter.ai" || host.ends_with(".openrouter.ai")
}

/// Have OpenRouter reuse what it has already read of a conversation. It sends
/// requests with one session id to one provider, whose cache then has the
/// earlier steps; Claude models also have to be asked to cache at all.
fn keep_cached(body: &mut serde_json::Value, req: &BackendRequest) {
    if !crate::is_conversation(req) {
        return;
    }
    // A chat's or worker's first message stays its first, and its id is random.
    if let Some(first) = req.view.messages.first() {
        body["session_id"] = serde_json::json!(first.source_id.to_string());
    }
    if req
        .model
        .model_id
        .trim_start_matches('~')
        .starts_with("anthropic/")
    {
        body["cache_control"] = serde_json::json!({"type": "ephemeral"});
    }
}

fn host(base: &str) -> String {
    reqwest::Url::parse(base)
        .ok()
        .and_then(|u| u.host_str().map(str::to_owned))
        .unwrap_or_default()
}

/// Whether the endpoint is on this computer or its own network.
fn is_near(base: &str) -> bool {
    let host = host(base);
    let ip = host.trim_matches(['[', ']']).parse::<std::net::IpAddr>();
    host == "localhost"
        || host.ends_with(".local")
        || ip.is_ok_and(|ip| match ip {
            std::net::IpAddr::V4(v4) => v4.is_loopback() || v4.is_private(),
            std::net::IpAddr::V6(v6) => v6.is_loopback() || v6.is_unique_local(),
        })
}

/// The largest reply allowance taken from a gateway's list.
const MAX_REPLY: u32 = 32_768;

/// The limits a gateway reports for a model, when it reports any: OpenRouter
/// says `context_length` and `top_provider.max_completion_tokens`, Groq
/// `context_window` and `max_completion_tokens`.
fn reported_limits(item: &serde_json::Value, tools: bool) -> Option<ModelCapabilities> {
    let number = |v: Option<&serde_json::Value>| {
        v.and_then(serde_json::Value::as_u64)
            .and_then(|n| u32::try_from(n).ok())
    };
    let context_window = number(item.get("context_length"))
        .or_else(|| number(item.get("context_window")))
        .filter(|&n| n > 0)?;
    let reported = number(item.pointer("/top_provider/max_completion_tokens"))
        .or_else(|| number(item.get("max_completion_tokens")));
    let vision = item
        .pointer("/architecture/input_modalities")
        .and_then(|v| v.as_array())
        .is_some_and(|m| m.iter().any(|v| v.as_str() == Some("image")));
    Some(ModelCapabilities {
        context_window,
        // At most a quarter of the window, since the reply's room comes out of
        // it before the chat gets any; and at most 32k, since gateways charge
        // credit up front for the largest reply allowed (OpenRouter refused a
        // 262k allowance on a 1M-window model), and few replies need more.
        max_output_tokens: reported
            .unwrap_or(u32::MAX)
            .min(context_window / 4)
            .clamp(256, MAX_REPLY),
        vision,
        tools,
        ..ModelCapabilities::default()
    })
}

fn parse_model_list(backend: &BackendId, body: &serde_json::Value) -> Vec<ModelInfo> {
    body.get("data")
        .and_then(|d| d.as_array())
        .map(|items| {
            items
                .iter()
                .filter_map(|item| {
                    let id = item.get("id").and_then(|v| v.as_str())?;
                    // Gateways that list what each model takes (OpenRouter does):
                    // one that cannot call tools fails every request, since the
                    // agent's tools go with each one. Plain servers list nothing.
                    let params = item.get("supported_parameters").and_then(|v| v.as_array());
                    let tools = params.map(|p| p.iter().any(|v| v.as_str() == Some("tools")));
                    if tools == Some(false) {
                        return None;
                    }
                    // And which requests it answers: OpenRouter's batch models
                    // take only `/batches`, and refuse every chat.
                    let chats = item.get("endpoints").and_then(|v| v.as_array()).map(|e| {
                        e.iter()
                            .filter_map(|v| v.as_str())
                            .any(|p| p.ends_with("/chat/completions"))
                    });
                    if chats == Some(false) {
                        return None;
                    }
                    // OpenRouter names its models ("Cohere: North Mini Code
                    // (free)"): easier to find among hundreds than the id.
                    let name = item
                        .get("name")
                        .and_then(|v| v.as_str())
                        .filter(|n| !n.trim().is_empty())
                        .unwrap_or(id);
                    // Said before it goes, so it is not picked for long work.
                    let ends = item.get("expiration_date").and_then(|v| v.as_str());
                    Some(ModelInfo {
                        model: ModelRef::new(backend.clone(), id),
                        display_name: match ends {
                            Some(day) => format!("{name} (ends {day})"),
                            None => name.to_owned(),
                        },
                        known_capabilities: reported_limits(item, tools.unwrap_or(false)),
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    // Tests may unwrap and expect: a panic is the failure report.
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;
    use ws_context::DefaultProfiles;

    fn config() -> CompatConfig {
        CompatConfig {
            id: BackendId::new("local-llama"),
            display_name: "Local llama.cpp".to_owned(),
            base_url: "http://localhost:8080/v1/".to_owned(),
            extra_headers: BTreeMap::new(),
            requires_key: false,
        }
    }

    #[test]
    fn a_trailing_slash_on_the_base_url_does_not_double_up() {
        let b = CompatBackend::new(config(), Arc::new(DefaultProfiles));
        assert_eq!(b.base(), "http://localhost:8080/v1");
    }

    #[test]
    fn a_server_needing_no_key_produces_no_auth_header_and_no_error() {
        let b = CompatBackend::new(config(), Arc::new(DefaultProfiles));
        let headers = b.headers().unwrap();
        assert!(
            !headers.iter().any(|(n, _)| *n == "authorization"),
            "a local server should not be sent a bearer token it never set"
        );
    }

    #[test]
    fn extra_headers_are_passed_through() {
        let mut cfg = config();
        cfg.extra_headers
            .insert("x-route".to_owned(), "eu-west".to_owned());
        let b = CompatBackend::new(cfg, Arc::new(DefaultProfiles));
        let headers = b.headers().unwrap();
        assert!(headers.contains(&("x-route", "eu-west".to_owned())));
    }

    #[test]
    fn reasoning_replay_is_refused_whatever_the_profile_claims() {
        // This protocol has nothing signed to replay, so the
        // capability is denied at the adapter rather than trusted from config.
        #[derive(Debug)]
        struct Optimistic;
        impl ModelProfiles for Optimistic {
            fn capabilities(&self, _m: &ModelRef) -> ModelCapabilities {
                ModelCapabilities {
                    reasoning: ReasoningSupport::Available,
                    ..ModelCapabilities::default()
                }
            }
            fn thinking(&self, _m: &ModelRef) -> ws_context::ThinkingMode {
                ws_context::ThinkingMode::Off
            }
        }

        let b = CompatBackend::new(config(), Arc::new(Optimistic));
        let caps = b.capabilities(&ModelRef::new("local-llama", "any"));
        assert_eq!(caps.reasoning, ReasoningSupport::None);
    }

    #[test]
    fn the_model_list_comes_from_the_endpoint() {
        let backend = BackendId::new("local-llama");
        let body = serde_json::json!({"data": [
            {"id": "llama-3-8b"},
            {"id": "cohere/north-mini-code:free", "name": "Cohere: North Mini Code (free)"}
        ]});
        let models = parse_model_list(&backend, &body);
        assert_eq!(models.len(), 2);
        assert_eq!(models[0].model.model_id, "llama-3-8b");
        assert_eq!(models[0].display_name, "llama-3-8b", "no name: the id");
        assert_eq!(models[1].display_name, "Cohere: North Mini Code (free)");
    }

    #[test]
    fn a_gateway_list_drops_models_without_tools_and_reports_limits() {
        let backend = BackendId::new("openrouter");
        let body = serde_json::json!({"data": [
            {"id": "z-ai/glm-4.6", "context_length": 202_752, "supported_parameters": ["tools", "temperature"],
             "top_provider": {"max_completion_tokens": 131_072}, "architecture": {"input_modalities": ["text"]}},
            {"id": "translator", "context_length": 8192, "supported_parameters": ["temperature"]},
            {"id": "vision-small", "context_length": 32_000, "supported_parameters": ["tools"],
             "top_provider": {"max_completion_tokens": 2000}, "architecture": {"input_modalities": ["text", "image"]}},
            {"id": "plain"}
        ]});
        let models = parse_model_list(&backend, &body);
        let ids: Vec<_> = models.iter().map(|m| m.model.model_id.as_str()).collect();
        assert_eq!(ids, ["z-ai/glm-4.6", "vision-small", "plain"]);
        let glm = models[0].known_capabilities.as_ref().unwrap();
        assert_eq!(
            (
                glm.context_window,
                glm.max_output_tokens,
                glm.tools,
                glm.vision
            ),
            (202_752, 32_768, true, false)
        );
        let small = models[1].known_capabilities.as_ref().unwrap();
        assert_eq!((small.max_output_tokens, small.vision), (2000, true));
        // A plain server says nothing, so the model keeps its profile's numbers.
        assert!(models[2].known_capabilities.is_none());
    }

    #[test]
    fn a_gateway_list_drops_models_that_do_not_chat_and_says_which_are_ending() {
        let backend = BackendId::new("openrouter");
        let body = serde_json::json!({"data": [
            {"id": "qwen/qwen4", "name": "Qwen4", "supported_parameters": ["tools"], "expiration_date": null,
             "endpoints": ["/api/v1/chat/completions", "/api/v1/messages"]},
            {"id": "qwen/qwen4:batch", "name": "Qwen4 (batch)", "supported_parameters": ["tools"],
             "endpoints": ["/api/v1/batches"]},
            {"id": "old/one", "name": "Old One", "supported_parameters": ["tools"], "expiration_date": "2027-01-28",
             "endpoints": ["/api/v1/chat/completions"]}
        ]});
        let names: Vec<_> = parse_model_list(&backend, &body)
            .into_iter()
            .map(|m| m.display_name)
            .collect();
        assert_eq!(names, ["Qwen4", "Old One (ends 2027-01-28)"]);
    }

    #[test]
    fn only_openrouter_is_asked_for_the_accounts_own_list() {
        assert_eq!(
            list_paths("https://openrouter.ai/api/v1"),
            ["/models/user", "/models"]
        );
        assert_eq!(list_paths("http://localhost:8080/v1"), ["/models"]);
        assert_eq!(list_paths("https://notopenrouter.ai/v1"), ["/models"]);
    }

    #[test]
    fn openrouter_is_asked_to_reuse_a_conversations_cache() {
        let first = ws_context::MsgId::new();
        let message = |id| ws_context::RenderedMessage {
            source_id: id,
            role: ws_context::Role::User,
            parts: vec![ws_context::Part::text("hi")],
        };
        let sent = |model: &str, messages| {
            let req = BackendRequest {
                model: ModelRef::new("openrouter", model),
                view: ws_context::RenderedView {
                    system: None,
                    messages,
                },
                max_output_tokens: 10,
                thinking: ws_context::ThinkingMode::Off,
                raw_payloads: BTreeMap::new(),
                blobs: BTreeMap::new(),
                tools: Vec::new(),
            };
            let mut body = serde_json::json!({});
            keep_cached(&mut body, &req);
            body
        };
        let two = || vec![message(first), message(ws_context::MsgId::new())];
        let claude = sent("anthropic/claude-sonnet-5.6", two());
        assert_eq!(claude["session_id"], first.to_string());
        assert_eq!(claude["cache_control"]["type"], "ephemeral");
        // The rest cache by themselves, once they stay with one provider.
        let other = sent("deepseek/deepseek-v4.1-flash-1214", two());
        assert_eq!(other, serde_json::json!({"session_id": first.to_string()}));
        // A single question is never asked again.
        assert_eq!(
            sent("anthropic/claude-sonnet-5.6", vec![message(first)]),
            serde_json::json!({})
        );
        assert!(is_openrouter("https://openrouter.ai/api/v1"));
        assert!(!is_openrouter("https://api.groq.com/openai/v1"));
    }

    #[test]
    fn only_a_server_nearby_may_stay_silent() {
        for base in [
            "http://localhost:8080/v1",
            "http://127.0.0.1:1234/v1",
            "http://[::1]:8080/v1",
            "http://192.168.1.20:8000/v1",
            "http://box.local/v1",
        ] {
            let mut cfg = config();
            cfg.base_url = base.to_owned();
            let b = CompatBackend::new(cfg, Arc::new(DefaultProfiles));
            assert_eq!(b.quiet_limit(), None, "{base}");
        }
        assert!(!is_near("https://openrouter.ai/api/v1"));
        assert!(!is_near("https://8.8.8.8/v1"));
    }

    #[test]
    fn groq_names_its_limits_differently() {
        let backend = BackendId::new("groq");
        let body = serde_json::json!({"data": [
            {"id": "llama-3.3-70b-versatile", "context_window": 131_072, "max_completion_tokens": 32_768}
        ]});
        let caps = parse_model_list(&backend, &body)[0]
            .known_capabilities
            .clone()
            .unwrap();
        // The reported 32k, a quarter of the window and the 32k cap all agree here.
        assert_eq!(
            (caps.context_window, caps.max_output_tokens),
            (131_072, 32_768)
        );
        let body = serde_json::json!({"data": [{"id": "small", "context_window": 8192, "max_completion_tokens": 1024}]});
        let caps = parse_model_list(&backend, &body)[0]
            .known_capabilities
            .clone()
            .unwrap();
        assert_eq!((caps.context_window, caps.max_output_tokens), (8192, 1024));
    }

    #[test]
    fn an_unexpected_model_list_yields_nothing_rather_than_panicking() {
        let backend = BackendId::new("local-llama");
        assert!(parse_model_list(&backend, &serde_json::json!({})).is_empty());
        assert!(parse_model_list(&backend, &serde_json::json!({"data": "no"})).is_empty());
    }
}

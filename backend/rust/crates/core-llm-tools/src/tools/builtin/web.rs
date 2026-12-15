//! Built-in `web_search` and `web_fetch` tools.
//!
//! Every outbound request goes through `netguard` (Law L6: public addresses only),
//! and every response body is wrapped with `untrusted::wrap_untrusted`.

use std::sync::Arc;

use agent_proto::{ToolContext, ToolHandler, ToolNetwork, ToolOutput, ToolSpecMeta};
use async_trait::async_trait;
use serde_json::{json, Value};

use crate::tools::builtin::html_text::{html_to_text, parse_results};
use crate::tools::builtin::netguard::{
    fetch as guarded_fetch, FetchError, FetchErrorKind, FetchOptions, Fetched, TIMEOUT_S,
};
use crate::tools::builtin::untrusted::wrap_untrusted;

pub const SEARCH_URL: &str = "https://html.duckduckgo.com/html/";
pub const MAX_QUERY_CHARS: usize = 400;
pub const MAX_URL_CHARS: usize = 2_000;
pub const MAX_RESULTS: usize = 5;
pub const MAX_PAGE_CHARS: usize = 8_000;
pub const FRAME_ALLOWANCE: usize = 1_000;
pub const CUT_NOTE: &str = "\n[... cut: the page is longer]";

const TEXT_TYPES: &[&str] = &[
    "application/json",
    "application/xml",
    "application/xhtml+xml",
    "application/rss+xml",
    "application/atom+xml",
];

#[async_trait]
pub trait Fetcher: Send + Sync {
    async fn fetch(
        &self,
        url: &str,
        form: Option<&[(String, String)]>,
    ) -> Result<Fetched, FetchError>;
}

#[derive(Debug, Default, Clone)]
pub struct NetguardFetcher {
    pub options: FetchOptions,
}

impl NetguardFetcher {
    pub fn new(options: FetchOptions) -> Self {
        Self { options }
    }
}

#[async_trait]
impl Fetcher for NetguardFetcher {
    async fn fetch(
        &self,
        url: &str,
        form: Option<&[(String, String)]>,
    ) -> Result<Fetched, FetchError> {
        guarded_fetch(url, form, &self.options).await
    }
}

fn failure_reason(kind: FetchErrorKind) -> &'static str {
    match kind {
        FetchErrorKind::Blocked => "that address cannot be reached from here",
        FetchErrorKind::Scheme => "only http and https addresses can be read",
        FetchErrorKind::Redirects => "the page sends the reader round in circles",
        FetchErrorKind::Timeout => "the site did not answer in time",
        FetchErrorKind::Network => "the site could not be reached",
    }
}

fn decode_body(page: &Fetched) -> String {
    String::from_utf8_lossy(&page.data).into_owned()
}

fn is_text_content_type(content_type: &str) -> bool {
    let kind = content_type
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    kind.is_empty()
        || kind.starts_with("text/")
        || TEXT_TYPES.contains(&kind.as_str())
        || kind.ends_with("+json")
        || kind.ends_with("+xml")
}

pub struct WebSearchTool {
    spec: ToolSpecMeta,
    fetcher: Arc<dyn Fetcher>,
    max_results: usize,
}

impl WebSearchTool {
    pub fn new(fetcher: Arc<dyn Fetcher>, max_results: usize) -> Self {
        let max_results = max_results.max(1);
        let spec = ToolSpecMeta {
            name: "web_search".to_string(),
            description: "Search the web (news, prices, events, anything newer than your training). Returns titles, addresses and short snippets. To read a page in full, call web_fetch with its address.".to_string(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "query": {
                        "type": "string",
                        "minLength": 1,
                        "maxLength": MAX_QUERY_CHARS,
                        "description": "What to look for; keep it short."
                    }
                },
                "required": ["query"],
                "additionalProperties": false
            }),
            timeout_s: TIMEOUT_S + 5.0,
            max_result_chars: max_results * 1_000 + FRAME_ALLOWANCE,
            read_only: true,
            prompt_args: Vec::new(),
            network: ToolNetwork::Internet,
        };
        Self {
            spec,
            fetcher,
            max_results,
        }
    }
}

#[async_trait]
impl ToolHandler for WebSearchTool {
    fn spec(&self) -> &ToolSpecMeta {
        &self.spec
    }

    async fn call(&self, args: Value, _ctx: &ToolContext) -> ToolOutput {
        let Some(query) = args.get("query").and_then(Value::as_str) else {
            return ToolOutput::err("Invalid arguments: query is required");
        };
        let q_len = query.chars().count();
        if q_len == 0 || q_len > MAX_QUERY_CHARS {
            return ToolOutput::err(format!(
                "Invalid arguments: query length must be between 1 and {MAX_QUERY_CHARS} characters"
            ));
        }

        let form = vec![
            ("q".to_string(), query.to_string()),
            ("b".to_string(), String::new()),
        ];
        let page = match self.fetcher.fetch(SEARCH_URL, Some(&form)).await {
            Ok(p) => p,
            Err(err) => {
                return ToolOutput::err(format!(
                    "The search could not run: {}.",
                    failure_reason(err.kind)
                ));
            }
        };

        let results = if page.status < 400 {
            let decoded = decode_body(&page);
            let limit = self.max_results;
            match tokio::task::spawn_blocking(move || parse_results(&decoded, limit)).await {
                Ok(r) => r,
                Err(_) => Vec::new(),
            }
        } else {
            Vec::new()
        };

        if results.is_empty() {
            return ToolOutput::err(
                "No results (or the search service is not answering). Try other keywords.",
            );
        }

        let mut lines = Vec::with_capacity(results.len());
        for (idx, r) in results.iter().enumerate() {
            let n = idx + 1;
            if r.snippet.is_empty() {
                lines.push(format!("{n}. {}\n   {}", r.title, r.url));
            } else {
                lines.push(format!("{n}. {}\n   {}\n   {}", r.title, r.url, r.snippet));
            }
        }

        let wrapped = wrap_untrusted(&lines.join("\n"), &format!("search results: {query}"));
        ToolOutput::ok(wrapped).with_detail(json!({ "results": results.len() }))
    }
}

pub struct WebFetchTool {
    spec: ToolSpecMeta,
    fetcher: Arc<dyn Fetcher>,
    max_chars: usize,
}

impl WebFetchTool {
    pub fn new(fetcher: Arc<dyn Fetcher>, max_chars: usize) -> Self {
        let max_chars = max_chars.max(1);
        let spec = ToolSpecMeta {
            name: "web_fetch".to_string(),
            description: "Read the text of one web page by its address (public http/https). Use it after web_search, or when the user sends a link. Pages that need a login cannot be read.".to_string(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "url": {
                        "type": "string",
                        "minLength": 1,
                        "maxLength": MAX_URL_CHARS,
                        "description": "The full address, e.g. https://example.com/article"
                    }
                },
                "required": ["url"],
                "additionalProperties": false
            }),
            timeout_s: TIMEOUT_S + 5.0,
            max_result_chars: max_chars + FRAME_ALLOWANCE,
            read_only: true,
            prompt_args: Vec::new(),
            network: ToolNetwork::Internet,
        };
        Self {
            spec,
            fetcher,
            max_chars,
        }
    }
}

#[async_trait]
impl ToolHandler for WebFetchTool {
    fn spec(&self) -> &ToolSpecMeta {
        &self.spec
    }

    async fn call(&self, args: Value, _ctx: &ToolContext) -> ToolOutput {
        let Some(url) = args.get("url").and_then(Value::as_str) else {
            return ToolOutput::err("Invalid arguments: url is required");
        };
        let u_len = url.chars().count();
        if u_len == 0 || u_len > MAX_URL_CHARS {
            return ToolOutput::err(format!(
                "Invalid arguments: url length must be between 1 and {MAX_URL_CHARS} characters"
            ));
        }

        let page = match self.fetcher.fetch(url, None).await {
            Ok(p) => p,
            Err(err) => {
                return ToolOutput::err(format!(
                    "Could not read {url}: {}.",
                    failure_reason(err.kind)
                ));
            }
        };

        if page.status >= 400 {
            return ToolOutput::err(format!(
                "Could not read {url}: the site answered HTTP {}.",
                page.status
            ));
        }

        if !is_text_content_type(&page.content_type) {
            let mime = page.content_type.split(';').next().unwrap_or("").trim();
            return ToolOutput::err(format!("{url} is not a text page ({mime})."));
        }

        let raw = decode_body(&page);
        let is_html = page.content_type.to_ascii_lowercase().contains("html")
            || raw.trim_start().starts_with('<');

        let (title, text) = if is_html {
            match tokio::task::spawn_blocking(move || html_to_text(&raw)).await {
                Ok(parsed) => (parsed.title, parsed.text),
                Err(_) => return ToolOutput::err(format!("Could not parse HTML from {url}.")),
            }
        } else {
            (String::new(), raw.trim().to_string())
        };

        if text.is_empty() {
            return ToolOutput::err(format!(
                "{url} has no text a reader can use (it may need JavaScript or a login)."
            ));
        }

        let total_chars = text.chars().count();
        let cut = total_chars > self.max_chars || page.truncated;
        let mut body: String = text.chars().take(self.max_chars).collect();
        if cut {
            body.push_str(CUT_NOTE);
        }

        let source = if title.is_empty() {
            page.url.clone()
        } else {
            format!("{} - {title}", page.url)
        };
        let wrapped = wrap_untrusted(&body, &source);
        ToolOutput::ok(wrapped).with_detail(json!({ "chars": total_chars, "cut": cut }))
    }
}

pub fn make_web_search_tool(
    fetcher: Option<Arc<dyn Fetcher>>,
    max_results: Option<usize>,
) -> Arc<dyn ToolHandler> {
    let fetcher = fetcher.unwrap_or_else(|| Arc::new(NetguardFetcher::default()));
    Arc::new(WebSearchTool::new(
        fetcher,
        max_results.unwrap_or(MAX_RESULTS),
    ))
}

pub fn make_web_fetch_tool(
    fetcher: Option<Arc<dyn Fetcher>>,
    max_chars: Option<usize>,
) -> Arc<dyn ToolHandler> {
    let fetcher = fetcher.unwrap_or_else(|| Arc::new(NetguardFetcher::default()));
    Arc::new(WebFetchTool::new(
        fetcher,
        max_chars.unwrap_or(MAX_PAGE_CHARS),
    ))
}

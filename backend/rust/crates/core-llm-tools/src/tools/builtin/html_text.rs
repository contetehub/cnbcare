//! Readable text extraction from HTML pages and DuckDuckGo HTML search result parsing,
//! powered by `scraper` (html5ever).

use std::sync::OnceLock;

use regex::Regex;
use scraper::{ElementRef, Html, Node, Selector};
use url::Url;

pub const SEARCH_HOST: &str = "duckduckgo.com";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Page {
    pub title: String,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchResult {
    pub title: String,
    pub url: String,
    pub snippet: String,
}

fn spaces_re() -> &'static Regex {
    static CELL: OnceLock<Regex> = OnceLock::new();
    CELL.get_or_init(|| Regex::new(r"[ \t\r\x0C\x0B\u{00A0}]+").expect("valid spaces regex"))
}

fn blank_lines_re() -> &'static Regex {
    static CELL: OnceLock<Regex> = OnceLock::new();
    CELL.get_or_init(|| Regex::new(r"\n{3,}").expect("valid blank lines regex"))
}

fn is_skip_tag(tag: &str) -> bool {
    matches!(
        tag,
        "script"
            | "style"
            | "noscript"
            | "svg"
            | "head"
            | "nav"
            | "footer"
            | "aside"
            | "form"
            | "select"
            | "iframe"
            | "template"
            | "header"
    )
}

fn is_break_tag(tag: &str) -> bool {
    matches!(
        tag,
        "p" | "div"
            | "br"
            | "li"
            | "ul"
            | "ol"
            | "tr"
            | "table"
            | "section"
            | "article"
            | "main"
            | "blockquote"
            | "pre"
            | "hr"
            | "dt"
            | "dd"
            | "figure"
            | "figcaption"
            | "details"
            | "summary"
            | "h1"
            | "h2"
            | "h3"
            | "h4"
            | "h5"
            | "h6"
    )
}

fn normalize_spaces(raw: &str) -> String {
    spaces_re().replace_all(raw, " ").trim().to_string()
}

fn walk_element(el: ElementRef<'_>, out: &mut String) {
    let tag = el.value().name();
    if is_skip_tag(tag) {
        return;
    }
    let is_break = is_break_tag(tag);
    if is_break {
        out.push('\n');
    }
    for child in el.children() {
        match child.value() {
            Node::Text(text) => {
                out.push_str(&text.text);
            }
            Node::Element(_) => {
                if let Some(child_el) = ElementRef::wrap(child) {
                    walk_element(child_el, out);
                }
            }
            _ => {}
        }
    }
    if is_break {
        out.push('\n');
    }
}

pub fn html_to_text(html: &str) -> Page {
    let doc = Html::parse_document(html);

    let title_sel = Selector::parse("title").expect("valid title selector");
    let raw_title = doc
        .select(&title_sel)
        .next()
        .map(|el| el.text().collect::<String>())
        .unwrap_or_default();
    let title = normalize_spaces(&raw_title);

    let body_sel = Selector::parse("body").expect("valid body selector");
    let mut raw_text = String::new();
    if let Some(body) = doc.select(&body_sel).next() {
        walk_element(body, &mut raw_text);
    } else {
        walk_element(doc.root_element(), &mut raw_text);
    }

    let lines: Vec<String> = raw_text.split('\n').map(normalize_spaces).collect();
    let joined = lines.join("\n");
    let text = blank_lines_re()
        .replace_all(&joined, "\n\n")
        .trim()
        .to_string();

    Page { title, text }
}

/// Unwraps DuckDuckGo redirect links (`/l/?uddg=<encoded_url>`).
fn unwrap_target(href: &str) -> String {
    let parsed = Url::parse(href).or_else(|_| {
        let base = Url::parse("https://html.duckduckgo.com").expect("valid base url");
        base.join(href)
    });
    if let Ok(url) = parsed {
        for (k, v) in url.query_pairs() {
            if k == "uddg" && !v.is_empty() {
                return v.into_owned();
            }
        }
    }
    href.to_string()
}

/// Extracts up to `limit` external http(s) results from a DuckDuckGo HTML search page.
pub fn parse_results(html: &str, limit: usize) -> Vec<SearchResult> {
    let doc = Html::parse_document(html);
    let sel = Selector::parse("a.result__a, a.result__snippet").expect("valid ddg selector");

    let mut raw_results: Vec<SearchResult> = Vec::new();
    for el in doc.select(&sel) {
        let text = normalize_spaces(&el.text().collect::<String>());
        let is_title = el.value().classes().any(|c| c == "result__a");
        let is_snippet = el.value().classes().any(|c| c == "result__snippet");
        if is_title {
            let href = el.value().attr("href").unwrap_or("");
            raw_results.push(SearchResult {
                title: text,
                url: unwrap_target(href),
                snippet: String::new(),
            });
        } else if is_snippet {
            if let Some(last) = raw_results.last_mut() {
                if last.snippet.is_empty() {
                    last.snippet = text;
                }
            }
        }
    }

    raw_results
        .into_iter()
        .filter(|r| {
            if r.title.is_empty() {
                return false;
            }
            let Ok(url) = Url::parse(&r.url) else {
                return false;
            };
            if !matches!(url.scheme(), "http" | "https") {
                return false;
            }
            let host = url.host_str().unwrap_or("").to_ascii_lowercase();
            host != SEARCH_HOST && host != format!("www.{SEARCH_HOST}")
        })
        .take(limit)
        .collect()
}

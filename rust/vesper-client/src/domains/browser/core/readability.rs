//! `scraper`-powered HTML readability extractor (`readability.extract_article`).
//!
//! Parses arbitrary HTML documents, strips non-content chrome (`<script>`, `<style>`, `<nav>`,
//! `<header>`, `<footer>`, `<aside>`, `<noscript>`, `<template>`, `<svg>`, `<iframe>`, `<form>`),
//! selects `<article>` / `<main>` / highest text-density block, and extracts structured article
//! metadata, clean plain text, markdown-formatted paragraphs, word count, and reading time.

use scraper::{ElementRef, Html, Selector};
use serde::{Deserialize, Serialize};

const STRIPPED_TAGS: &[&str] = &[
    "script", "style", "nav", "header", "footer", "aside", "noscript", "template", "svg", "iframe",
    "form",
];

const BOILERPLATE_HINTS: &[&str] = &[
    "nav",
    "navbar",
    "sidebar",
    "footer",
    "header",
    "comment",
    "comments",
    "cookie",
    "banner",
    "promo",
    "advert",
    "menu",
    "share",
    "social",
    "related",
    "breadcrumb",
];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReadableArticle {
    pub title: String,
    pub byline: Option<String>,
    pub excerpt: Option<String>,
    pub text_content: String,
    pub markdown: String,
    pub word_count: usize,
    pub reading_minutes: usize,
    pub url: String,
}

fn collapse_whitespace(input: &str) -> String {
    input.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn is_stripped_tag(tag: &str) -> bool {
    STRIPPED_TAGS.contains(&tag)
}

fn clean_text_of_element(el: ElementRef<'_>) -> String {
    let root_id = el.id();
    let mut parts: Vec<&str> = Vec::new();
    for node in el.descendants() {
        if let Some(text) = node.value().as_text() {
            let mut stripped = false;
            let mut cur = node.parent();
            while let Some(anc) = cur {
                if let Some(anc_el) = anc.value().as_element()
                    && is_stripped_tag(anc_el.name())
                {
                    stripped = true;
                    break;
                }
                if anc.id() == root_id {
                    break;
                }
                cur = anc.parent();
            }
            if !stripped {
                let s: &str = text;
                if !s.trim().is_empty() {
                    parts.push(s);
                }
            }
        }
    }
    collapse_whitespace(&parts.join(" "))
}

fn meta_content(doc: &Html, selector_str: &str) -> Option<String> {
    let sel = Selector::parse(selector_str).ok()?;
    for el in doc.select(&sel) {
        if let Some(content) = el.value().attr("content") {
            let cleaned = collapse_whitespace(content);
            if !cleaned.is_empty() {
                return Some(cleaned);
            }
        }
    }
    None
}

fn first_selector_text(doc: &Html, selector_str: &str) -> Option<String> {
    let sel = Selector::parse(selector_str).ok()?;
    for el in doc.select(&sel) {
        let text = clean_text_of_element(el);
        if !text.is_empty() {
            return Some(text);
        }
    }
    None
}

fn extract_title(doc: &Html, content_root: Option<ElementRef<'_>>) -> String {
    if let Some(t) = meta_content(doc, r#"meta[property="og:title"]"#) {
        return t;
    }
    if let Some(t) = meta_content(doc, r#"meta[name="twitter:title"]"#) {
        return t;
    }
    if let Some(root) = content_root
        && let Ok(h1_sel) = Selector::parse("h1")
        && let Some(h1) = root.select(&h1_sel).next()
    {
        let text = clean_text_of_element(h1);
        if !text.is_empty() {
            return text;
        }
    }
    if let Some(t) = first_selector_text(doc, "title") {
        return t;
    }
    first_selector_text(doc, "h1").unwrap_or_default()
}

fn extract_byline(doc: &Html) -> Option<String> {
    meta_content(doc, r#"meta[name="author"]"#)
        .or_else(|| meta_content(doc, r#"meta[property="article:author"]"#))
        .or_else(|| first_selector_text(doc, r#"[rel="author"]"#))
        .or_else(|| first_selector_text(doc, ".byline"))
        .or_else(|| first_selector_text(doc, ".author"))
}

fn boilerplate_penalty(el: ElementRef<'_>) -> i64 {
    let mut hint_text = String::new();
    if let Some(id) = el.value().id() {
        hint_text.push_str(&id.to_lowercase());
        hint_text.push(' ');
    }
    for cls in el.value().classes() {
        hint_text.push_str(&cls.to_lowercase());
        hint_text.push(' ');
    }
    let mut penalty = 0i64;
    for hint in BOILERPLATE_HINTS {
        if hint_text.contains(hint) {
            penalty += 250;
        }
    }
    penalty
}

fn score_candidate(el: ElementRef<'_>) -> i64 {
    let text = clean_text_of_element(el);
    let text_len = text.len() as i64;
    if text_len < 40 {
        return 0;
    }
    let mut link_len = 0i64;
    if let Ok(a_sel) = Selector::parse("a") {
        for a in el.select(&a_sel) {
            link_len += clean_text_of_element(a).len() as i64;
        }
    }
    let p_count = Selector::parse("p")
        .ok()
        .map(|sel| el.select(&sel).count() as i64)
        .unwrap_or(0);

    let non_link = (text_len - link_len).max(0);
    let link_ratio_penalty = if text_len > 0 && link_len * 2 > text_len {
        text_len / 2
    } else {
        0
    };
    non_link + (p_count * 60) - link_ratio_penalty - boilerplate_penalty(el)
}

fn select_content_root(doc: &Html) -> Option<ElementRef<'_>> {
    // 1. Prefer semantic containers (<article>, <main>, [role="main"]) with highest score.
    for selector_str in ["article", "main", r#"[role="main"]"#] {
        if let Ok(sel) = Selector::parse(selector_str) {
            let best = doc
                .select(&sel)
                .filter(|el| !is_stripped_tag(el.value().name()))
                .map(|el| (score_candidate(el), el))
                .max_by_key(|(score, _)| *score);
            if let Some((score, el)) = best
                && score >= 80
            {
                return Some(el);
            }
        }
    }

    // 2. Fall back to highest text-density <section> or <div>.
    if let Ok(sel) = Selector::parse("section, div") {
        let best = doc
            .select(&sel)
            .filter(|el| !is_stripped_tag(el.value().name()))
            .map(|el| (score_candidate(el), el))
            .max_by_key(|(score, _)| *score);
        if let Some((score, el)) = best
            && score >= 80
        {
            return Some(el);
        }
    }

    // 3. Final fallback: <body>.
    Selector::parse("body")
        .ok()
        .and_then(|sel| doc.select(&sel).next())
}

fn extract_blocks(root: ElementRef<'_>) -> (Vec<String>, Vec<String>) {
    let mut plain_blocks: Vec<String> = Vec::new();
    let mut md_blocks: Vec<String> = Vec::new();

    if let Ok(block_sel) = Selector::parse("h1, h2, h3, h4, h5, h6, p, blockquote, pre, li") {
        let root_id = root.id();
        for el in root.select(&block_sel) {
            // Skip elements inside stripped chrome or nested inside another captured block (e.g. <p> inside <blockquote>).
            let in_stripped = el.ancestors().any(|anc| {
                anc.id() != root_id
                    && anc
                        .value()
                        .as_element()
                        .is_some_and(|e| is_stripped_tag(e.name()))
            });
            if in_stripped {
                continue;
            }
            let tag = el.value().name();
            if tag == "p" {
                let in_blockquote_or_li = el.ancestors().any(|anc| {
                    anc.id() != root_id
                        && anc
                            .value()
                            .as_element()
                            .is_some_and(|e| matches!(e.name(), "blockquote" | "li"))
                });
                if in_blockquote_or_li {
                    continue;
                }
            }
            let text = clean_text_of_element(el);
            if text.is_empty() {
                continue;
            }

            plain_blocks.push(text.clone());
            let md = match tag {
                "h1" => format!("# {text}"),
                "h2" => format!("## {text}"),
                "h3" => format!("### {text}"),
                "h4" => format!("#### {text}"),
                "h5" => format!("##### {text}"),
                "h6" => format!("###### {text}"),
                "blockquote" => format!("> {text}"),
                "li" => format!("- {text}"),
                "pre" => format!("```\n{text}\n```"),
                _ => text,
            };
            md_blocks.push(md);
        }
    }

    if plain_blocks.is_empty() {
        let fallback = clean_text_of_element(root);
        if !fallback.is_empty() {
            plain_blocks.push(fallback.clone());
            md_blocks.push(fallback);
        }
    }

    (plain_blocks, md_blocks)
}

pub fn extract_article(html: &str, url: &str) -> ReadableArticle {
    let doc = Html::parse_document(html);
    let content_root = select_content_root(&doc);
    let title = extract_title(&doc, content_root);
    let byline = extract_byline(&doc);

    let (plain_blocks, md_blocks) = match content_root {
        Some(root) => extract_blocks(root),
        None => {
            let root = doc.root_element();
            extract_blocks(root)
        }
    };

    let text_content = plain_blocks.join("\n\n");
    let markdown = md_blocks.join("\n\n");
    let word_count = text_content.split_whitespace().count();
    let reading_minutes = if word_count == 0 {
        0
    } else {
        ((word_count as f64) / 200.0).ceil() as usize
    };

    let excerpt = meta_content(&doc, r#"meta[name="description"]"#)
        .or_else(|| meta_content(&doc, r#"meta[property="og:description"]"#))
        .or_else(|| {
            plain_blocks.first().map(|p| {
                if p.chars().count() > 240 {
                    let prefix: String = p.chars().take(240).collect();
                    format!("{prefix}…")
                } else {
                    p.clone()
                }
            })
        });

    ReadableArticle {
        title,
        byline,
        excerpt,
        text_content,
        markdown,
        word_count,
        reading_minutes,
        url: url.to_string(),
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct BrReadableArticle {
    pub title: String,
    pub byline: Option<String>,
    pub excerpt: Option<String>,
    pub text_content: String,
    pub markdown: String,
    pub raw_word_count: i64,
    pub raw_reading_minutes: i64,
    pub url: String,
}

impl From<ReadableArticle> for BrReadableArticle {
    fn from(a: ReadableArticle) -> Self {
        Self {
            title: a.title,
            byline: a.byline,
            excerpt: a.excerpt,
            text_content: a.text_content,
            markdown: a.markdown,
            raw_word_count: i64::try_from(a.word_count).unwrap_or(i64::MAX),
            raw_reading_minutes: i64::try_from(a.reading_minutes).unwrap_or(i64::MAX),
            url: a.url,
        }
    }
}

#[uniffi::export]
pub fn br_readability_extract_article(html: String, url: String) -> BrReadableArticle {
    extract_article(&html, &url).into()
}

#[derive(Deserialize)]
struct ExtractArticleReq {
    html: String,
    #[serde(default)]
    url: String,
}

pub fn dispatch(op: &str, input_json: &str) -> Result<String, String> {
    match op {
        "readability.extract_article" => {
            let req: ExtractArticleReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&extract_article(&req.html, &req.url)).map_err(|e| e.to_string())
        }
        _ => Err(format!("unknown readability op: {op}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_article_and_strips_chrome() {
        let html = r#"
        <!doctype html>
        <html>
          <head>
            <title>Fallback Title</title>
            <meta property="og:title" content="Deep Dive into Rust FFI" />
            <meta name="author" content="Ada Lovelace" />
            <meta name="description" content="A practical guide to coarse UniFFI bridges." />
            <style>body { color: red; }</style>
            <script>console.log('tracking');</script>
          </head>
          <body>
            <header><nav><a href="/">Home</a><a href="/about">About</a></nav></header>
            <aside class="sidebar">Related links and ads</aside>
            <article>
              <h1>Deep Dive into Rust FFI</h1>
              <p>Coarse JSON boundaries keep FFI fast and maintainable across macOS and iOS.</p>
              <h2>Why Coarse Calls Matter</h2>
              <p>Sending one structured payload avoids per-field overhead and keeps bindings tiny.</p>
              <blockquote>Design deep modules behind narrow interfaces.</blockquote>
              <noscript>Enable JavaScript</noscript>
            </article>
            <footer>Copyright 2026</footer>
          </body>
        </html>
        "#;

        let article = extract_article(html, "https://example.com/rust-ffi");
        assert_eq!(article.title, "Deep Dive into Rust FFI");
        assert_eq!(article.byline.as_deref(), Some("Ada Lovelace"));
        assert_eq!(
            article.excerpt.as_deref(),
            Some("A practical guide to coarse UniFFI bridges.")
        );
        assert!(article.text_content.contains("Coarse JSON boundaries"));
        assert!(!article.text_content.contains("console.log"));
        assert!(!article.text_content.contains("Related links and ads"));
        assert!(!article.text_content.contains("Copyright 2026"));
        assert!(!article.text_content.contains("Enable JavaScript"));
        assert!(article.markdown.contains("## Why Coarse Calls Matter"));
        assert!(article.markdown.contains("> Design deep modules"));
        assert!(article.word_count >= 25);
        assert_eq!(article.reading_minutes, 1);
    }

    #[test]
    fn density_fallback_picks_main_div_over_nav() {
        let html = r#"
        <html>
          <head><title>Plain Page</title></head>
          <body>
            <div class="nav-menu">
              <a href="/1">Link 1</a> <a href="/2">Link 2</a> <a href="/3">Link 3</a>
            </div>
            <div id="content">
              <p>First substantial paragraph explaining the architecture of Vesper browser core in clear detail.</p>
              <p>Second paragraph covering readability extraction, link density scoring, and clean markdown output.</p>
            </div>
          </body>
        </html>
        "#;
        let article = extract_article(html, "https://example.com/plain");
        assert_eq!(article.title, "Plain Page");
        assert!(article.text_content.contains("First substantial paragraph"));
        assert!(!article.text_content.contains("Link 1"));
        assert!(article.word_count > 15);
    }

    #[test]
    fn handles_empty_html_gracefully() {
        let article = extract_article("", "https://example.com/empty");
        assert_eq!(article.title, "");
        assert_eq!(article.word_count, 0);
        assert_eq!(article.reading_minutes, 0);
        assert_eq!(article.text_content, "");
    }
}

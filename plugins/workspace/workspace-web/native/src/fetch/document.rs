/*
 * Licensed to the Apache Software Foundation (ASF) under one
 * or more contributor license agreements.  See the NOTICE file
 * distributed with this work for additional information
 * regarding copyright ownership.  The ASF licenses this file
 * to you under the Apache License, Version 2.0 (the
 * "License"); you may not use this file except in compliance
 * with the License.  You may obtain a copy of the License at
 *
 *     http://www.apache.org/licenses/LICENSE-2.0
 *
 * Unless required by applicable law or agreed to in writing,
 * software distributed under the License is distributed on an
 * "AS IS" BASIS, WITHOUT WARRANTIES OR CONDITIONS OF ANY
 * KIND, either express or implied.  See the License for the
 * specific language governing permissions and limitations
 * under the License.
 */

use super::{Error, Format, Page};
use dom_smoothie::dom_query::{Document, NodeRef, Selection};
use dom_smoothie::{Config, Metadata, Readability};
use encoding_rs::Encoding;
use tokio::sync::Semaphore;
use url::Url;

// A cancelled spawn_blocking job keeps its permit until it actually exits.
// Plugin reload must not turn timed-out parses into unbounded CPU work.
static PARSERS: Semaphore = Semaphore::const_new(2);

#[derive(Clone, Copy)]
pub(super) enum Media {
    Html,
    Markdown,
    Text,
}

pub(super) fn media_type(content_type: &str) -> Result<Media, Error> {
    let media = content_type
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    match media.as_str() {
        "text/html" | "application/xhtml+xml" => Ok(Media::Html),
        "text/markdown" | "text/x-markdown" | "application/markdown" => Ok(Media::Markdown),
        "application/json" | "application/xml" => Ok(Media::Text),
        _ if media.starts_with("text/") => Ok(Media::Text),
        _ => Err(Error::ContentType(media)),
    }
}

pub(super) async fn extract(
    url: Url,
    bytes: Vec<u8>,
    content_type: &str,
    media: Media,
) -> Result<Page, Error> {
    let encoding = content_type
        .split(';')
        .skip(1)
        .find_map(|parameter| {
            let (key, value) = parameter.split_once('=')?;
            key.trim()
                .eq_ignore_ascii_case("charset")
                .then(|| Encoding::for_label(value.trim().trim_matches(['"', '\'']).as_bytes()))
                .flatten()
        })
        .unwrap_or(encoding_rs::UTF_8);
    let permit = PARSERS
        .acquire()
        .await
        .map_err(|error| Error::Document(error.to_string()))?;
    tokio::task::spawn_blocking(move || {
        let _permit = permit;
        let (text, _, _) = encoding.decode(&bytes);
        render(url, text.into_owned(), media)
    })
    .await
    .map_err(|error| Error::Document(error.to_string()))?
}

fn render(url: Url, text: String, media: Media) -> Result<Page, Error> {
    let (title, content, format) = match media {
        Media::Html => render_html(&url, &text)?,
        Media::Markdown => (None, text, Format::Markdown),
        Media::Text => (None, text, Format::Text),
    };
    if content.trim().is_empty() {
        return Err(Error::Empty);
    }
    Ok(Page {
        url: url.into(),
        title,
        content,
        format,
    })
}

fn render_html(url: &Url, source: &str) -> Result<(Option<String>, String, Format), Error> {
    let config = Config {
        keep_classes: true,
        disable_json_ld: true,
        ..Config::default()
    };
    let reader = Readability::new(source, Some(url.as_str()), Some(config))
        .map_err(|error| Error::Document(error.to_string()))?;
    let ld = json_ld(&reader);
    clean(&reader.doc);
    let metadata = reader.get_article_metadata(ld);
    let mut content = html_content(reader, url, source)?;
    let mut prefix = String::new();
    for (label, field) in [("By ", metadata.byline), ("", metadata.excerpt)] {
        if let Some(value) = field.as_deref().map(str::trim)
            && !value.is_empty()
            && value.len() <= 1024
            && !value.contains(['<', '>', '\n', '\r'])
            && !content.contains(value)
        {
            prefix.push_str(label);
            prefix.push_str(value);
            prefix.push_str("\n\n");
        }
    }
    if !prefix.is_empty() && !content.trim().is_empty() {
        content.insert_str(0, &prefix);
    }
    let title =
        (!metadata.title.is_empty() && metadata.title.len() <= 1024).then_some(metadata.title);
    Ok((title, content, Format::Markdown))
}

const ENTRIES: &str = "article, [role=article], .comment, [itemprop=comment]";

fn html_content(reader: Readability, url: &Url, source: &str) -> Result<String, Error> {
    let doc = if too_deep(&reader.doc) {
        reader.doc
    } else {
        let root = content_root(&reader.doc)?;
        let entries = nonempty(root, ENTRIES);
        let (minimum, code, tables) = if root.has_name("body") {
            (0, 0, 0)
        } else {
            (
                root.normalized_char_count() / 2,
                nonempty(root, "pre"),
                nonempty(root, "table"),
            )
        };
        // Readability drops headings that partially match the page title.
        let heading = if code > 0 || tables > 0 {
            Selection::from(root)
                .select_single("h1")
                .nodes()
                .first()
                .map(|node| markdown(*node, url))
        } else {
            None
        };
        if let Ok(article) = reader.extract()
            && (minimum == 0 || article.root().normalized_char_count() >= minimum)
            && (code == 0 || nonempty(article.root(), "pre") >= code)
            && (tables == 0 || nonempty(article.root(), "table") >= tables)
            && (entries < 2 || nonempty(article.root(), ENTRIES) >= entries)
        {
            let mut md = markdown(article.root(), url);
            if !md.trim().is_empty() {
                if let Some(heading) = heading
                    && !heading.is_empty()
                    && !md
                        .lines()
                        .any(|line| line.strip_prefix("## ") == Some(&heading))
                {
                    md.insert_str(0, &format!("# {heading}\n\n"));
                }
                return Ok(md);
            }
        }
        // Readability mutates its DOM even on failure.
        let doc = Document::from(source);
        clean(&doc);
        doc
    };
    doc.select("noscript").remove();
    Ok(markdown(content_root(&doc)?, url))
}

fn nonempty(root: NodeRef<'_>, selector: &str) -> usize {
    Selection::from(root)
        .select(selector)
        .nodes()
        .iter()
        .filter(|node| node.normalized_char_count() > 0)
        .count()
}

fn json_ld(reader: &Readability) -> Option<Metadata> {
    // dom_smoothie uses gjson queries, which do not validate the entire JSON input.
    let mut remaining = 64 * 1024;
    for script in reader
        .doc
        .select(r#"script[type="application/ld+json"]"#)
        .nodes()
    {
        let text = script.text();
        if text.len() > remaining {
            script.remove_from_parent();
            continue;
        }
        remaining -= text.len();
        if serde_json::from_str::<serde_json::Value>(&text).is_err() {
            script.remove_from_parent();
        }
    }
    reader.parse_json_ld()
}

fn clean(doc: &Document) {
    doc.select(
        "script, style, template, nav, footer, aside, svg, iframe, \
         [hidden], [aria-hidden=true i], [role=navigation]",
    )
    .remove();
    for node in doc.select("[style]").nodes() {
        let style = node.attr_or("style", "");
        if style.split(';').any(|declaration| {
            let Some((key, value)) = declaration.split_once(':') else {
                return false;
            };
            let value = value.split('!').next().unwrap_or_default().trim();
            (key.trim().eq_ignore_ascii_case("display") && value.eq_ignore_ascii_case("none"))
                || (key.trim().eq_ignore_ascii_case("visibility")
                    && value.eq_ignore_ascii_case("hidden"))
        }) {
            node.remove_from_parent();
        }
    }
}

fn content_root(doc: &Document) -> Result<NodeRef<'_>, Error> {
    let root = doc
        .select_single("main, [role=main]")
        .nodes()
        .first()
        .copied()
        .filter(|main| main.normalized_char_count() > 0)
        .or_else(|| doc.body())
        .ok_or(Error::Empty)?;
    let entries = Selection::from(root).select(ENTRIES);
    let mut entries = entries
        .nodes()
        .iter()
        .filter(|entry| entry.normalized_char_count() > 0);
    if let Some(&article) = entries.next()
        && article.has_name("article")
        && entries.next().is_none()
    {
        return Ok(article);
    }
    Ok(root)
}

fn too_deep(doc: &Document) -> bool {
    // Readability recurses over the DOM. dom_query 0.30 walks iteratively and
    // caps nested Markdown handlers at 128.
    let mut nodes = vec![(doc.root(), 0)];
    while let Some((node, depth)) = nodes.pop() {
        if depth > 128 {
            return true;
        }
        nodes.extend(node.children_it(false).map(|child| (child, depth + 1)));
    }
    false
}

fn markdown(root: NodeRef<'_>, url: &Url) -> String {
    let base = root.base_uri().and_then(|href| url.join(&href).ok());
    let base = base.as_ref().unwrap_or(url);
    for node in Selection::from(root).select("a[href], img").nodes() {
        if node.has_name("a") {
            match base.join(&node.attr_or("href", "")) {
                Ok(link) if matches!(link.scheme(), "http" | "https" | "mailto") => {
                    node.set_attr("href", link.as_str())
                }
                _ => node.remove_attr("href"),
            }
            continue;
        }

        let src = node.attr("src");
        let srcset = node.attr("srcset");
        let lazy = node.attr("data-src");
        let first = srcset
            .as_deref()
            .and_then(|set| set.split_ascii_whitespace().next())
            .map(|url| url.trim_end_matches(','));
        let image = [src.as_deref(), first, lazy.as_deref()]
            .into_iter()
            .flatten()
            .filter(|value| !value.trim().is_empty())
            .filter_map(|value| base.join(value).ok())
            .find(|url| matches!(url.scheme(), "http" | "https"));
        node.remove_attrs(&["srcset", "data-src"]);
        if let Some(image) = image {
            node.set_attr("src", image.as_str());
        } else {
            node.remove_attr("src");
        }
    }
    root.md(None).to_string()
}

#[cfg(test)]
mod tests;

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

use super::*;

async fn page(html: &str) -> Page {
    let page = extract(
        Url::parse("https://example.org/docs/index.html").unwrap(),
        html.as_bytes().to_vec(),
        "text/html",
        Media::Html,
    )
    .await
    .unwrap();
    assert!(matches!(page.format, Format::Markdown));
    page
}

#[tokio::test]
async fn api_reference_keeps_code_and_parameter_table() {
    let html = format!(
        r#"<title>Client API reference</title><base href="/api/">
        <header>NOISE</header><main><nav>NOISE</nav><aside>NOISE</aside>
        <h1>Client</h1><p>{}</p><p>See <a href="auth">authentication</a>.</p>
        <pre><code class="language-python">def send():
    <span>return</span> client.post()</code></pre>
        <pre data-lang="makefile">build:
&#9;cargo build</pre>
        <table><thead><tr><th>Field</th><th>Type</th></tr></thead>
        <tbody><tr><td><code>name</code></td><td>string</td></tr>
        <tr><td>limit</td><td>integer</td></tr></tbody></table>
        <div class="related">NOISE</div></main><footer>NOISE</footer>"#,
        "Pass the authorization header when creating a Client. ".repeat(10)
    );
    let md = page(&html).await.content;
    for part in [
        "# Client",
        "[authentication](https://example.org/api/auth)",
        "```python\ndef send():\n    return client.post()\n```",
        "```makefile\nbuild:\n\tcargo build\n```",
        "| Field | Type |\n| ----- | ---- |\n| `name` | string |\n| limit | integer |",
    ] {
        assert!(md.contains(part), "{md}");
    }
    assert!(!md.contains("NOISE"));
}

#[tokio::test]
async fn issue_thread_keeps_replies_in_order() {
    let html = format!(
        r#"<div role="main"><h1>Build failed</h1>
        <article><p>{}</p></article>
        <article class="comment">Try a clean build.</article>
        <article class="comment">Fixed in 1.2.</article></div>"#,
        "The linker cannot find the library after the update. ".repeat(12)
    );
    let md = page(&html).await.content;
    assert!(md.contains("The linker cannot find the library"));
    assert!(md.ends_with("Try a clean build.\n\nFixed in 1.2."), "{md}");
}

#[tokio::test]
async fn structured_metadata_complements_the_body() {
    let result = page(
        r#"<script type="application/ld+json">{broken}</script>
        <script type="application/ld+json">{"@context":"https://schema.org",
        "@type":"NewsArticle","headline":"Harbor reopens","author":{"name":"A. Lee"},
        "description":"A new ferry schedule."}</script>
        <article><p>Service resumes Monday.</p></article>"#,
    )
    .await;
    assert_eq!(result.title.as_deref(), Some("Harbor reopens"));
    assert_eq!(
        result.content,
        "By A. Lee\n\nA new ferry schedule.\n\nService resumes Monday."
    );
}

#[tokio::test]
async fn invalid_or_oversized_metadata_leaves_meta_and_body_intact() {
    let html = format!(
        r#"<meta property="og:title" content="Local routes">
        <meta name="author" content="Transit desk">
        <script type="application/ld+json">{{"@context":"https://schema.org","@type":"Article","headline":"Wrong",</script>
        <script type="application/ld+json">{{"@context":"https://schema.org","@type":"Article","headline":"{}"}}</script>
        <p>Route 4 runs hourly.</p>"#,
        "X".repeat(100_000)
    );
    let result = page(&html).await;
    assert_eq!(result.title.as_deref(), Some("Local routes"));
    assert_eq!(result.content, "By Transit desk\n\nRoute 4 runs hourly.");
}

#[tokio::test]
async fn short_non_article_keeps_only_visible_markdown() {
    let result = page(
        r#"<style>p { color: red }</style><script>boot()</script>
        <body><nav>Home</nav><h2>Status</h2><ul><li>Online</li></ul>
        <noscript>Enable JS</noscript><template>placeholder</template>
        <svg><text>icon</text></svg><p hidden>old</p><div aria-hidden="true">copy</div>
        <div style="display: none !important">stale</div><footer>legal</footer>"#,
    )
    .await;
    assert_eq!(result.content, "## Status\n\n- Online");
}

#[tokio::test]
async fn deep_markup_keeps_the_innermost_text_without_scripts() {
    let text = "Deep result ".repeat(55);
    for tag in ["div", "blockquote"] {
        let html = format!(
            "<main>{}<script>boot()</script><h2>{text}</h2>{}</main>",
            format!("<{tag}>").repeat(2048),
            format!("</{tag}>").repeat(2048)
        );
        let md = page(&html).await.content;
        assert_eq!(md.trim_start_matches("> "), format!("## {}", text.trim()));
    }
}

#[tokio::test]
async fn long_news_story_excludes_related_links() {
    let html = format!(
        r#"<title>The river rises again</title><main>
        <article><h1>The river rises again</h1><p>Residents returned at dawn.</p>
        <p>{}</p><p>The final crossing opened at noon.</p></article>
        <div class="related"><a href="/other">More stories</a></div></main>"#,
        "The river gauge recorded a steady rise, while the eastern bank stayed dry. ".repeat(10)
    );
    let result = page(&html).await;
    assert_eq!(result.title.as_deref(), Some("The river rises again"));
    assert!(result.content.contains("Residents returned at dawn."));
    assert!(
        result
            .content
            .ends_with("The final crossing opened at noon."),
        "{}",
        result.content
    );
    assert!(!result.content.contains("More stories"));
}

#[tokio::test]
async fn reference_sections_survive_partial_article_selection() {
    let html = format!(
        r#"<main><h1>Transport reference</h1><section><p>{}</p></section>
        <section class="sidebar"><h2>Available methods</h2><dl>{}</dl></section></main>"#,
        "These methods accept an optional list of headers. ".repeat(12),
        "<dt>open</dt><dd>Starts an asynchronous connection to the selected address.</dd>"
            .repeat(24)
    );
    let md = page(&html).await.content;
    assert!(md.contains("These methods accept"));
    assert!(md.contains("## Available methods"));
    assert_eq!(md.matches("Starts an asynchronous connection").count(), 24);
}

#[tokio::test]
async fn metadata_and_scripts_alone_do_not_make_a_readable_page() {
    let result = extract(
        Url::parse("https://example.org/").unwrap(),
        br#"<meta name="description" content="Loading"><script>boot()</script><main></main>"#
            .to_vec(),
        "text/html",
        Media::Html,
    )
    .await;
    assert!(matches!(result, Err(Error::Empty)));
}

#[tokio::test]
async fn layout_table_and_code_do_not_pull_in_the_sidebar() {
    let html = format!(
        r#"<body><table role="presentation"><tr><td>Search the site</td></tr></table>
        <div class="sidebar">Subscribe now</div>
        <div class="post"><p>{}</p>
        <pre><code class="language-rust">fn main() {{}}</code></pre></div></body>"#,
        "The compiler accepts a single file as the entry point. ".repeat(15)
    );
    let md = page(&html).await.content;
    assert!(md.contains("The compiler accepts"));
    assert!(md.contains("```rust\nfn main() {}\n```"), "{md}");
    assert!(
        !md.contains("Subscribe now") && !md.contains("Search the site"),
        "{md}"
    );
}

#[tokio::test]
async fn related_stories_do_not_count_toward_the_article_length() {
    let html = format!(
        r#"<main><article><p>{}</p></article>
        <div class="related">{}</div></main>"#,
        "The ferry has a new route between the islands. ".repeat(32),
        r#"<a href="/more">Read another story about the harbor.</a>"#.repeat(64)
    );
    let md = page(&html).await.content;
    assert_eq!(md.matches("The ferry has a new route").count(), 32);
    assert!(!md.contains("Read another story"));
}

#[tokio::test]
async fn whitespace_only_main_leaves_the_body_available() {
    for depth in [0, 200] {
        let html = format!(
            "<main>\n  <nav>Navigation</nav>\n</main>{}<p>System online.</p>{}",
            "<div>".repeat(depth),
            "</div>".repeat(depth)
        );
        assert_eq!(page(&html).await.content, "System online.");
    }
}

#[tokio::test]
async fn lazy_images_use_http_sources_in_articles_and_deep_documents() {
    for depth in [0, 200] {
        let html = format!(
            r#"<main>{}<p>{}</p>
            <img alt="Photo" src="photo.png" srcset="photo-small.png 1x" data-src="/other.png">
            <img alt="Chart" src="data:image/gif;base64,AA==" data-src="/img/chart.png">
            <img alt="Map" srcset="map.png 1x, large.png 2x">
            <img alt="View" src="data:image/gif;base64,AA==" srcset="view.png 1x" data-src="/other.png">
            <img alt="Invalid" src="data:image/gif;base64,AA==" data-src="javascript:alert(1)">
            <img alt="Invalid" srcset="javascript:alert(2) 1x" data-src="mailto:user@example.org">
            {}</main>"#,
            "<div>".repeat(depth),
            "The field report includes maps and photos from each station. ".repeat(12),
            "</div>".repeat(depth)
        );
        let md = page(&html).await.content;
        for image in [
            "![Photo](https://example.org/docs/photo.png)",
            "![Chart](https://example.org/img/chart.png)",
            "![Map](https://example.org/docs/map.png)",
            "![View](https://example.org/docs/view.png)",
        ] {
            assert!(md.contains(image), "{depth}: {md}");
        }
        assert_eq!(md.matches("![").count(), 4, "{depth}: {md}");
        assert!(!md.contains("javascript:") && !md.contains("data:image"));
    }
}

#[tokio::test]
async fn article_recovers_the_noscript_image() {
    let html = format!(
        r#"<article><p>{}</p><img src="/stub.gif">
        <noscript><img alt="Harbor" src="/harbor.jpg"></noscript></article>"#,
        "The waterfront has changed since the last photograph. ".repeat(12)
    );
    let md = page(&html).await.content;
    assert!(
        md.contains("![Harbor](https://example.org/harbor.jpg)"),
        "{md}"
    );
    assert!(!md.contains("stub.gif"));
}

#[tokio::test]
async fn reference_preserves_small_blocks_removed_by_article_extraction() {
    for (block, expected) in [
        (
            r#"<pre><code class="language-sh">make check</code></pre>"#,
            "```sh\nmake check\n```",
        ),
        (
            "<table><tr><th>Flag</th></tr><tr><td>verbose</td></tr></table>",
            "| Flag |\n| ---- |\n| verbose |",
        ),
    ] {
        let html = format!(
            r#"<main><p>{}</p><div class="sidebar">{block}</div></main>"#,
            "Use the following options to run the local checks. ".repeat(13)
        );
        let md = page(&html).await.content;
        assert!(md.contains(expected), "{md}");
    }
}

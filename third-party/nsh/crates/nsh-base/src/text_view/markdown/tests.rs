//! Tests of the Markdown parser.

use std::time::Instant;

use super::super::{
    Alert, Block, CodeBlock, ColumnAlign, CustomNode, Document, Footnote, Image, Inline, ListItem,
    MarkdownExtension, MarkdownOptions, MarkdownPlugin, ParseContext, Parser, Table, TableCell,
    mdast,
};

fn md(source: &str) -> Document {
    Parser::new().markdown(source)
}

fn blocks(source: &str) -> Vec<Block> {
    md(source).blocks
}

fn t(text: &str) -> Inline {
    Inline::text(text)
}

fn p(content: Vec<Inline>) -> Block {
    Block::paragraph(content)
}

fn strong(content: Vec<Inline>) -> Inline {
    Inline::Strong { content }
}

fn em(content: Vec<Inline>) -> Inline {
    Inline::Emphasis { content }
}

fn code(code: &str) -> Inline {
    Inline::Code { code: code.into() }
}

fn link(url: &str, content: Vec<Inline>) -> Inline {
    Inline::Link {
        url: url.into(),
        title: None,
        content,
    }
}

fn heading(level: u8, text: &str, anchor: &str) -> Block {
    Block::Heading {
        level,
        content: vec![t(text)],
        anchor: Some(anchor.into()),
        align: ColumnAlign::None,
    }
}

fn item(children: Vec<Block>) -> ListItem {
    ListItem::new(children)
}

fn options() -> MarkdownOptions {
    MarkdownOptions::default()
}

#[test]
fn paragraphs_and_emphasis() {
    assert_eq!(
        blocks("Hello **bold** and *it* and ~~gone~~ and `code`.\n\nSecond"),
        vec![
            p(vec![
                t("Hello "),
                strong(vec![t("bold")]),
                t(" and "),
                em(vec![t("it")]),
                t(" and "),
                Inline::Strikethrough {
                    content: vec![t("gone")]
                },
                t(" and "),
                code("code"),
                t("."),
            ]),
            p(vec![t("Second")]),
        ]
    );
}

#[test]
fn single_tildes_are_literal_alongside_double_tilde_strikethrough() {
    assert_eq!(
        blocks("全部、~1.1M 字符，预期省 ~100~200 轮，约 -10~18s，~~删~~"),
        vec![p(vec![
            t("全部、~1.1M 字符，预期省 ~100~200 轮，约 -10~18s，"),
            Inline::Strikethrough {
                content: vec![t("删")]
            },
        ])]
    );
    assert_eq!(
        blocks("About ~5 and ~10 items, 3~4 days."),
        vec![p(vec![t("About ~5 and ~10 items, 3~4 days.")])]
    );
}

#[test]
fn emphasis_beside_cjk_text() {
    // Closing after full-width punctuation, before a digit or a letter.
    assert_eq!(
        blocks("**涨幅：**5%"),
        vec![p(vec![strong(vec![t("涨幅：")]), t("5%")])]
    );
    // Opening after a CJK letter, before punctuation; no mispairing.
    assert_eq!(
        blocks("**涨幅：**5%，中**“引号”**中"),
        vec![p(vec![
            strong(vec![t("涨幅：")]),
            t("5%，中"),
            strong(vec![t("“引号”")]),
            t("中"),
        ])]
    );
    assert_eq!(
        blocks("这是**「重点」**吗，*注：*见下"),
        vec![p(vec![
            t("这是"),
            strong(vec![t("「重点」")]),
            t("吗，"),
            em(vec![t("注：")]),
            t("见下"),
        ])]
    );
    assert_eq!(
        blocks("~~旧价：~~新价"),
        vec![p(vec![
            Inline::Strikethrough {
                content: vec![t("旧价：")]
            },
            t("新价"),
        ])]
    );
    assert_eq!(
        blocks("**[文档](https://a.dev)**里有"),
        vec![p(vec![
            strong(vec![link("https://a.dev", vec![t("文档")])]),
            t("里有"),
        ])]
    );
    assert_eq!(
        blocks("- **注意：**这里\n\n| 项 |\n|---|\n| **说明：**内容 |"),
        vec![
            Block::List {
                ordered: false,
                start: 1,
                loose: false,
                items: vec![item(vec![p(vec![strong(vec![t("注意：")]), t("这里")])])],
            },
            Block::Table(Table {
                align: vec![ColumnAlign::None],
                head: vec![TableCell::new(vec![t("项")])],
                rows: vec![vec![TableCell::new(vec![
                    strong(vec![t("说明：")]),
                    t("内容")
                ])]],
            }),
        ]
    );
    // Full-width brackets inside, punctuation after; plain CJK letters.
    assert_eq!(
        blocks("说明**（可选）**为"),
        vec![p(vec![t("说明"), strong(vec![t("（可选）")]), t("为")])]
    );
    assert_eq!(
        blocks("**注意**：这里，中文**加粗**中文"),
        vec![p(vec![
            strong(vec![t("注意")]),
            t("：这里，中文"),
            strong(vec![t("加粗")]),
            t("中文"),
        ])]
    );
    // `_` reads as in CommonMark: not inside words.
    assert_eq!(blocks("中_“x”_中"), vec![p(vec![t("中_“x”_中")])]);
    // Code, HTML and links keep their text as written.
    let doc = md("`**涨幅：**5%` <span>中**“引号”**中</span>");
    let [Block::Paragraph { content, .. }] = doc.blocks.as_slice() else {
        panic!("{doc:?}");
    };
    assert_eq!(content[0], code("**涨幅：**5%"));
    assert_eq!(doc.plain_text().trim(), "**涨幅：**5% 中**“引号”**中");
    let doc =
        md("[中**“x”**中](https://a.dev/中**“x”**中 \"中**：**x\")\n\n```\n**涨幅：**5%\n```");
    assert!(!format!("{doc:?}").contains('\u{FDD0}'), "{doc:?}");
}

/// Each node of `text`'s tree, in order, as its kind and the text its
/// position slices from `text`; every position's line and column checked
/// against its offset.
fn node_sources(text: &str) -> Vec<String> {
    let tree = super::tree(&Parser::new(), super::mapped::Source::original(text), true);
    assert_eq!(&*tree.source, text);
    let mut out = Vec::new();
    let mut stack: Vec<&mdast::Node> = vec![&tree.root];
    while let Some(node) = stack.pop() {
        let position = node.position().expect("a position");
        for point in [&position.start, &position.end] {
            let before = &text[..point.offset];
            let line_start = before.rfind('\n').map_or(0, |i| i + 1);
            assert_eq!(point.line, before.matches('\n').count() + 1, "{node:?}");
            assert_eq!(point.column, point.offset - line_start + 1, "{node:?}");
        }
        let debug = format!("{node:?}");
        let kind = debug.split([' ', '(']).next().unwrap_or_default();
        out.push(format!(
            "{kind}: {}",
            &text[position.start.offset..position.end.offset]
        ));
        if let Some(children) = node.children() {
            stack.extend(children.iter().rev());
        }
    }
    out
}

#[test]
fn positions_are_offsets_in_the_text_given() {
    // Marks beside the emphasis and the escapes of prose `$` are inserted
    // before parsing; the positions leave them out.
    let text = "**涨幅：**5%，中**“引号”**中\n\ncosts $5 and **$10：**涨";
    assert_eq!(
        node_sources(text),
        vec![
            format!("Root: {text}"),
            "Paragraph: **涨幅：**5%，中**“引号”**中".to_owned(),
            "Strong: **涨幅：**".to_owned(),
            "Text: 涨幅：".to_owned(),
            "Text: 5%，中".to_owned(),
            "Strong: **“引号”**".to_owned(),
            "Text: “引号”".to_owned(),
            "Text: 中".to_owned(),
            "Paragraph: costs $5 and **$10：**涨".to_owned(),
            "Text: costs $5 and ".to_owned(),
            "Strong: **$10：**".to_owned(),
            "Text: $10：".to_owned(),
            "Text: 涨".to_owned(),
        ]
    );
    // A plugin reads the text given.
    struct Sources(std::sync::Arc<std::sync::Mutex<Vec<String>>>);
    impl MarkdownPlugin for Sources {
        fn name(&self) -> &str {
            "sources"
        }
        fn inline(&self, node: &mdast::Node, cx: &mut ParseContext<'_>) -> Option<Inline> {
            assert!(!cx.source().contains('\u{FDD0}'));
            if let mdast::Node::Strong(_) = node {
                let source = cx.node_source(node).unwrap_or_default().to_owned();
                self.0.lock().unwrap().push(source);
            }
            None
        }
    }
    let sources = std::sync::Arc::default();
    Parser::new()
        .plugin(Sources(std::sync::Arc::clone(&sources)))
        .markdown("中**“引号”**中，**涨幅：**5%");
    assert_eq!(*sources.lock().unwrap(), vec!["**“引号”**", "**涨幅：**"]);
}

#[test]
fn bare_urls_end_at_cjk_text() {
    let url = |url: &str| link(url, vec![t(url)]);
    assert_eq!(
        blocks("https://example.com。下一句"),
        vec![p(vec![url("https://example.com"), t("。下一句")])]
    );
    assert_eq!(
        blocks("详见 https://a.dev/docs，然后看www.b.dev"),
        vec![p(vec![
            t("详见 "),
            url("https://a.dev/docs"),
            t("，然后看www.b.dev"),
        ])]
    );
    assert_eq!(
        blocks("www.a.dev很好"),
        vec![p(vec![
            link("http://www.a.dev", vec![t("www.a.dev")]),
            t("很好")
        ])]
    );
    // Curly quotes, trailing punctuation, a second URL after CJK text.
    assert_eq!(
        blocks("见“https://a.dev/x”。或 https://b.dev.。"),
        vec![p(vec![
            t("见“"),
            url("https://a.dev/x"),
            t("”。或 "),
            url("https://b.dev"),
            t(".。"),
        ])]
    );
    assert_eq!(
        blocks("https://a.dev中https://b.dev"),
        vec![p(vec![url("https://a.dev"), t("中"), url("https://b.dev")])]
    );
    // Emphasis closing after the URL.
    assert_eq!(
        blocks("**来源：https://x.dev**。后面"),
        vec![p(vec![
            strong(vec![t("来源："), url("https://x.dev")]),
            t("。后面"),
        ])]
    );
    // Emphasis after the CJK text that ends the URL.
    assert_eq!(
        blocks("访问https://a.dev获取**数据**"),
        vec![p(vec![
            t("访问"),
            url("https://a.dev"),
            t("获取"),
            strong(vec![t("数据")]),
        ])]
    );
    // A path keeps its CJK characters and ends at CJK punctuation; angle
    // brackets and links keep the whole URL.
    assert_eq!(
        blocks("https://zh.wikipedia.org/wiki/中文"),
        vec![p(vec![url("https://zh.wikipedia.org/wiki/中文")])]
    );
    assert_eq!(
        blocks("见https://zh.wikipedia.org/wiki/中文（维基）。"),
        vec![p(vec![
            t("见"),
            url("https://zh.wikipedia.org/wiki/中文"),
            t("（维基）。"),
        ])]
    );
    assert_eq!(
        blocks("<https://zh.wikipedia.org/wiki/中文> [维基](https://zh.wikipedia.org/wiki/中文)"),
        vec![p(vec![
            url("https://zh.wikipedia.org/wiki/中文"),
            t(" "),
            link("https://zh.wikipedia.org/wiki/中文", vec![t("维基")]),
        ])]
    );
    // Code keeps its text; positions are offsets in the text given.
    assert_eq!(
        blocks("`https://a.dev中`"),
        vec![p(vec![code("https://a.dev中")])]
    );
    assert_eq!(
        node_sources("https://example.com。下一句"),
        vec![
            "Root: https://example.com。下一句",
            "Paragraph: https://example.com。下一句",
            "Link: https://example.com",
            "Text: https://example.com",
            "Text: 。下一句",
        ]
    );
}

#[test]
fn bare_urls_beside_latin_text_are_githubs() {
    let url = |url: &str| link(url, vec![t(url)]);
    assert_eq!(
        blocks(
            "See https://example.com/a?b#c. Or www.example.com/path, (https://x.dev/a_(b)) café"
        ),
        vec![p(vec![
            t("See "),
            url("https://example.com/a?b#c"),
            t(". Or "),
            link(
                "http://www.example.com/path",
                vec![t("www.example.com/path")]
            ),
            t(", ("),
            url("https://x.dev/a_(b)"),
            t(") café"),
        ])]
    );
    assert_eq!(
        blocks("https://a.dev/é/ü"),
        vec![p(vec![url("https://a.dev/é/ü")])]
    );
}

#[test]
fn bare_urls_in_link_text_are_text() {
    // Links do not contain other links (GFM): a URL written as a link's
    // text is that text, at any depth, from a reference or `<a>` too.
    assert_eq!(
        blocks("[https://a.com](https://b.com)"),
        vec![p(vec![link("https://b.com", vec![t("https://a.com")])])]
    );
    assert_eq!(
        blocks("[see **www.a.com** 中文](https://b.com)"),
        vec![p(vec![link(
            "https://b.com",
            vec![t("see "), strong(vec![t("www.a.com")]), t(" 中文")]
        )])]
    );
    assert_eq!(
        blocks("[https://a.com][r]\n\n[r]: https://b.com"),
        vec![p(vec![link("https://b.com", vec![t("https://a.com")])])]
    );
    assert_eq!(
        blocks("<a href=\"https://b.com\">https://a.com</a>"),
        vec![p(vec![link("https://b.com", vec![t("https://a.com")])])]
    );
}

#[test]
fn emphasis_beside_latin_text_is_commonmarks() {
    // CommonMark's examples, unchanged.
    assert_eq!(blocks("a**\"foo\"**"), vec![p(vec![t("a**\"foo\"**")])]);
    assert_eq!(blocks("a*\"foo\"*"), vec![p(vec![t("a*\"foo\"*")])]);
    assert_eq!(blocks("__foo__bar"), vec![p(vec![t("__foo__bar")])]);
    assert_eq!(
        blocks("foo**bar**"),
        vec![p(vec![t("foo"), strong(vec![t("bar")])])]
    );
    assert_eq!(
        blocks("**foo \"*bar*\" foo**"),
        vec![p(vec![strong(vec![
            t("foo \""),
            em(vec![t("bar")]),
            t("\" foo"),
        ])])]
    );
    assert_eq!(blocks("naïve**“q”**x"), vec![p(vec![t("naïve**“q”**x")])]);
    assert_eq!(
        blocks("**bold**text a*b*c"),
        vec![p(vec![
            strong(vec![t("bold")]),
            t("text a"),
            em(vec![t("b")]),
            t("c"),
        ])]
    );
}

#[test]
fn soft_and_hard_breaks() {
    assert_eq!(
        blocks("one\ntwo  \nthree\\\nfour"),
        vec![p(vec![
            t("one two"),
            Inline::Break,
            t("three"),
            Inline::Break,
            t("four"),
        ])]
    );
    assert_eq!(
        Parser::new()
            .options(MarkdownOptions {
                preserve_line_breaks: true,
                ..options()
            })
            .markdown("one\ntwo\n*three\nfour*")
            .blocks,
        vec![p(vec![
            t("one"),
            Inline::Break,
            t("two"),
            Inline::Break,
            em(vec![t("three"), Inline::Break, t("four")]),
        ])]
    );
    // Unresolved references and non-tag HTML preserve line breaks too.
    assert_eq!(
        Parser::new()
            .options(MarkdownOptions {
                preserve_line_breaks: true,
                html: false,
                ..options()
            })
            .markdown("[missing\nref] <raw\ntag>")
            .blocks,
        vec![p(vec![
            t("[missing"),
            Inline::Break,
            t("ref] <raw"),
            Inline::Break,
            t("tag>"),
        ])]
    );
    // CRLF reads as LF.
    assert_eq!(blocks("a\r\nb\r\n\r\nc"), blocks("a\nb\n\nc"));
    assert_eq!(
        Parser::new()
            .options(MarkdownOptions {
                preserve_line_breaks: true,
                ..options()
            })
            .markdown("a\r\nb")
            .blocks,
        vec![p(vec![t("a"), Inline::Break, t("b")])]
    );
    // Multiline Setext headings (soft or hard break) keep their default content and anchor.
    assert_eq!(
        Parser::new()
            .options(MarkdownOptions {
                preserve_line_breaks: true,
                ..options()
            })
            .markdown("Getting\nstarted\n-------")
            .blocks,
        vec![Block::Heading {
            level: 2,
            content: vec![t("Getting started")],
            anchor: Some("getting-started".into()),
            align: ColumnAlign::None,
        }]
    );
    for preserve in [false, true] {
        assert_eq!(
            Parser::new()
                .options(MarkdownOptions {
                    preserve_line_breaks: preserve,
                    ..options()
                })
                .markdown("Getting  \nstarted\n-------")
                .blocks,
            vec![Block::Heading {
                level: 2,
                content: vec![t("Getting"), Inline::Break, t("started")],
                anchor: Some("gettingstarted".into()),
                align: ColumnAlign::None,
            }]
        );
    }
}

#[test]
fn headings_and_anchors() {
    assert_eq!(
        blocks("# Intro\n\nIntro\n=====\n\n## Intro\n\nSub\n---\n\n###### Getting *started*!"),
        vec![
            heading(1, "Intro", "intro"),
            heading(1, "Intro", "intro-1"),
            heading(2, "Intro", "intro-2"),
            heading(2, "Sub", "sub"),
            Block::Heading {
                level: 6,
                content: vec![t("Getting "), em(vec![t("started")]), t("!")],
                anchor: Some("getting-started".into()),
                align: ColumnAlign::None,
            },
        ]
    );
}

#[test]
fn links_images_and_references() {
    let source = "[a](https://a.com \"T\") [b][ref] [ref] ![i](i.png) ![r][img] <https://auto.dev> www.x.com x@y.com [none]\n\n[ref]: https://ref.dev\n[img]: r.png \"R\"";
    assert_eq!(
        blocks(source),
        vec![p(vec![
            Inline::Link {
                url: "https://a.com".into(),
                title: Some("T".into()),
                content: vec![t("a")],
            },
            t(" "),
            link("https://ref.dev", vec![t("b")]),
            t(" "),
            link("https://ref.dev", vec![t("ref")]),
            t(" "),
            Inline::Image(Image {
                src: "i.png".into(),
                alt: "i".into(),
                title: None,
                ..Image::default()
            }),
            t(" "),
            Inline::Image(Image {
                src: "r.png".into(),
                alt: "r".into(),
                title: Some("R".into()),
                ..Image::default()
            }),
            t(" "),
            link("https://auto.dev", vec![t("https://auto.dev")]),
            t(" "),
            link("http://www.x.com", vec![t("www.x.com")]),
            t(" "),
            link("mailto:x@y.com", vec![t("x@y.com")]),
            t(" [none]"),
        ])]
    );
}

#[test]
fn links_and_images_can_be_left_out() {
    let source = "[a](https://a.com) [b][ref] ![i](i.png) [![linked](i.png)](https://x.y) <a href=\"https://h.dev\">**html**</a> <img src=\"x.png\" alt=\"Alt\">\n\n[ref]: https://ref.dev";
    let parser = Parser::new().options(MarkdownOptions {
        links: false,
        images: false,
        ..options()
    });
    // A link is its text, an image its `alt` text; what is around them
    // stays as it is.
    assert_eq!(
        parser.markdown(source).blocks,
        vec![p(vec![
            t("a b i linked "),
            strong(vec![t("html")]),
            t(" Alt"),
        ])]
    );
}

#[test]
fn images_off_keeps_their_links() {
    let parser = Parser::new().options(MarkdownOptions {
        images: false,
        ..options()
    });
    assert_eq!(
        parser.markdown("[![alt](i.png)](https://x.y)").blocks,
        vec![p(vec![link("https://x.y", vec![t("alt")])])]
    );
    // A reference image too.
    assert_eq!(
        parser.markdown("![r][img]\n\n[img]: r.png").blocks,
        vec![p(vec![t("r")])]
    );
}

#[test]
fn links_off_keeps_their_images() {
    let parser = Parser::new().options(MarkdownOptions {
        links: false,
        ..options()
    });
    assert_eq!(
        parser.markdown("[![alt](i.png)](https://x.y)").blocks,
        vec![p(vec![Inline::Image(Image {
            alt: "alt".into(),
            ..Image::new("i.png")
        })])]
    );
}

#[test]
fn entities_are_decoded() {
    assert_eq!(
        blocks("a &amp; b &copy; &#65;"),
        vec![p(vec![t("a & b © A")])]
    );
}

#[test]
fn quotes_and_alerts() {
    assert_eq!(
        blocks("> quoted\n> > nested"),
        vec![Block::Blockquote {
            children: vec![
                p(vec![t("quoted")]),
                Block::Blockquote {
                    children: vec![p(vec![t("nested")])],
                    alert: None,
                },
            ],
            alert: None,
        }]
    );
    assert_eq!(
        blocks("> [!NOTE]\n> Useful **info**.\n\n> [!warning]\n\n> [!TIP]\n> \n> Para"),
        vec![
            Block::Blockquote {
                children: vec![p(vec![t("Useful "), strong(vec![t("info")]), t(".")])],
                alert: Some(Alert::Note),
            },
            Block::Blockquote {
                children: vec![],
                alert: Some(Alert::Warning),
            },
            Block::Blockquote {
                children: vec![p(vec![t("Para")])],
                alert: Some(Alert::Tip),
            },
        ]
    );
    // Not alone on its line, unknown, or turned off: a quote.
    for (source, options) in [
        ("> [!NOTE] inline", options()),
        ("> [!OTHER]\n> x", options()),
        (
            "> [!NOTE]\n> x",
            MarkdownOptions {
                alerts: false,
                ..options()
            },
        ),
    ] {
        let doc = Parser::new().options(options).markdown(source);
        assert!(
            matches!(&doc.blocks[0], Block::Blockquote { alert: None, .. }),
            "{source}: {doc:?}"
        );
    }
}

#[test]
fn lists() {
    assert_eq!(
        blocks("- a\n- b\n  1. c\n\n3. x\n4. y\n\n   z\n\n- [ ] todo\n- [x] done"),
        vec![
            Block::List {
                ordered: false,
                start: 1,
                loose: false,
                items: vec![
                    item(vec![p(vec![t("a")])]),
                    item(vec![
                        p(vec![t("b")]),
                        Block::List {
                            ordered: true,
                            start: 1,
                            loose: false,
                            items: vec![item(vec![p(vec![t("c")])])],
                        },
                    ]),
                ],
            },
            Block::List {
                ordered: true,
                start: 3,
                loose: true,
                items: vec![
                    item(vec![p(vec![t("x")])]),
                    item(vec![p(vec![t("y")]), p(vec![t("z")])]),
                ],
            },
            Block::List {
                ordered: false,
                start: 1,
                loose: false,
                items: vec![
                    ListItem {
                        checked: Some(false),
                        children: vec![p(vec![t("todo")])],
                    },
                    ListItem {
                        checked: Some(true),
                        children: vec![p(vec![t("done")])],
                    },
                ],
            },
        ]
    );
}

#[test]
fn code_blocks_and_rules() {
    assert_eq!(
        blocks(
            "```rust title=\"main.rs\"\nfn main() {}\n```\n\n    indented\n\n***\n\n~~~\nplain\n~~~"
        ),
        vec![
            Block::CodeBlock(CodeBlock {
                source: Vec::new(),
                language: Some("rust".into()),
                meta: Some("title=\"main.rs\"".into()),
                code: "fn main() {}".into(),
                ..Default::default()
            }),
            Block::CodeBlock(CodeBlock::new(None, "indented")),
            Block::Rule,
            Block::CodeBlock(CodeBlock::new(None, "plain")),
        ]
    );
    // An unclosed fence runs to the end.
    assert_eq!(
        blocks("```js\nlet a"),
        vec![Block::CodeBlock(CodeBlock::new(Some("js".into()), "let a"))]
    );
}

#[test]
fn tables() {
    assert_eq!(
        blocks("| a | b | c |\n|:--|:-:|--:|\n| 1 | **2** |\n| x | y | z | extra |"),
        vec![Block::Table(Table {
            align: vec![ColumnAlign::Left, ColumnAlign::Center, ColumnAlign::Right],
            head: vec![
                TableCell::new(vec![t("a")]),
                TableCell::new(vec![t("b")]),
                TableCell::new(vec![t("c")]),
            ],
            rows: vec![
                vec![
                    TableCell::new(vec![t("1")]),
                    TableCell::new(vec![strong(vec![t("2")])]),
                    TableCell::default(),
                ],
                vec![
                    TableCell::new(vec![t("x")]),
                    TableCell::new(vec![t("y")]),
                    TableCell::new(vec![t("z")]),
                ],
            ],
        })]
    );
}

#[test]
fn footnotes_numbered_by_first_reference() {
    let doc = md(
        "B[^b] A[^a] B again[^b]\n\n[^a]: Note A[^c]\n[^b]: Note B\n[^c]: Note C\n[^unused]: Never",
    );
    assert_eq!(
        doc.blocks,
        vec![p(vec![
            t("B"),
            Inline::FootnoteReference {
                label: "b".into(),
                index: 1
            },
            t(" A"),
            Inline::FootnoteReference {
                label: "a".into(),
                index: 2
            },
            t(" B again"),
            Inline::FootnoteReference {
                label: "b".into(),
                index: 1
            },
        ])]
    );
    assert_eq!(
        doc.footnotes,
        vec![
            Footnote {
                label: "b".into(),
                index: 1,
                children: vec![p(vec![t("Note B")])],
            },
            Footnote {
                label: "a".into(),
                index: 2,
                children: vec![p(vec![
                    t("Note A"),
                    Inline::FootnoteReference {
                        label: "c".into(),
                        index: 3
                    }
                ])],
            },
            Footnote {
                label: "c".into(),
                index: 3,
                children: vec![p(vec![t("Note C")])],
            },
        ]
    );
}

#[test]
fn math() {
    assert_eq!(
        blocks(
            "Euler: $e^{i\\pi}+1=0$ and $$x$$.\n\n$$\n\\int_0^1 x\\,dx\n$$\n\n```math\na^2\n```"
        ),
        vec![
            p(vec![
                t("Euler: "),
                Inline::Math {
                    tex: "e^{i\\pi}+1=0".into()
                },
                t(" and "),
                Inline::Math { tex: "x".into() },
                t("."),
            ]),
            Block::Math {
                source: Vec::new(),
                tex: "\\int_0^1 x\\,dx".into()
            },
            Block::Math {
                source: Vec::new(),
                tex: "a^2".into()
            },
        ]
    );
    // Prices are prose.
    assert_eq!(
        blocks("It costs $5 and $10, or $x$."),
        vec![p(vec![
            t("It costs $5 and $10, or "),
            Inline::Math { tex: "x".into() },
            t("."),
        ])]
    );
    assert_eq!(
        blocks("Between $1 and *$2*"),
        vec![p(vec![t("Between $1 and "), em(vec![t("$2")])])]
    );
    // Turned off: text.
    let doc = Parser::new()
        .options(MarkdownOptions {
            math: false,
            ..options()
        })
        .markdown("$x$\n\n```math\na\n```");
    assert_eq!(
        doc.blocks,
        vec![
            p(vec![t("$x$")]),
            Block::CodeBlock(CodeBlock::new(Some("math".into()), "a"))
        ]
    );
}

#[test]
fn tex_delimiters() {
    assert_eq!(
        blocks(
            "Euler \\(e^{i\\pi} + 1 = 0\\), inline \\[x\\].\n\n\\[\n\\int_0^1 x\\,dx\n\\]\n\nAfter `\\(code\\)`"
        ),
        vec![
            p(vec![
                t("Euler "),
                Inline::Math {
                    tex: "e^{i\\pi} + 1 = 0".into()
                },
                t(", inline "),
                Inline::Math { tex: "x".into() },
                t("."),
            ]),
            Block::Math {
                source: Vec::new(),
                tex: "\\int_0^1 x\\,dx".into()
            },
            p(vec![t("After "), code("\\(code\\)")]),
        ]
    );
    // In a list item and a quote.
    assert_eq!(
        blocks("> \\[ a^2 \\]"),
        vec![Block::Blockquote {
            children: vec![Block::Math {
                source: Vec::new(),
                tex: "a^2".into()
            }],
            alert: None,
        }]
    );
    // In a fence: code.
    assert_eq!(
        blocks("```\n\\(x\\)\n```"),
        vec![Block::CodeBlock(CodeBlock::new(None, "\\(x\\)"))]
    );
    // Math off: escaped parentheses, as Markdown reads them.
    let doc = Parser::new()
        .options(MarkdownOptions {
            math: false,
            ..options()
        })
        .markdown("\\(x\\)");
    assert_eq!(doc.blocks, vec![p(vec![t("(x)")])]);
    // Streamed: closed while open.
    let doc = Parser::new()
        .options(MarkdownOptions {
            streaming: true,
            ..options()
        })
        .markdown("So \\(x^2 + y");
    assert_eq!(
        doc.blocks,
        vec![p(vec![
            t("So "),
            Inline::Math {
                tex: "x^2 + y".into()
            }
        ])]
    );
}

/// A closing fence is followed by spaces or tabs only (CommonMark): after
/// a no-break space or an ideographic space the line is content, so the
/// TeX rewrite and the streaming repair leave the code after it as written.
#[test]
fn fence_closer_with_unicode_space_is_content() {
    let streamed = Parser::new().options(MarkdownOptions {
        streaming: true,
        ..options()
    });
    for space in ['\u{a0}', '\u{3000}'] {
        let code = format!("a\n```{space}\n\\(x\\) **b");
        let expected = vec![Block::CodeBlock(CodeBlock::new(None, &code))];
        let source = format!("```\n{code}\n```\n");
        assert_eq!(super::latex::rewrite(&source), source.as_str());
        assert_eq!(blocks(&source), expected, "{space:?}");
        assert_eq!(streamed.markdown(&source).blocks, expected, "{space:?}");
        // Still open: the code runs to the end, repaired as written.
        let open = format!("```\n{code}");
        assert_eq!(super::streaming::repair_streaming(&open), open.as_str());
        assert_eq!(streamed.markdown(&open).blocks, expected, "{space:?}");
    }
}

#[test]
fn escaped_brackets_are_text() {
    // Reference numbers written with escaped brackets: text, not display
    // formulas.
    assert_eq!(blocks("\\[1\\]\\[3\\]"), vec![p(vec![t("[1][3]")])]);
    assert_eq!(
        blocks("增长较快\\[1\\]\\[3\\]，见\\[注\\]。"),
        vec![p(vec![t("增长较快[1][3]，见[注]。")])]
    );
    // A formula in the same brackets.
    assert_eq!(
        blocks("\\[x^2\\]"),
        vec![Block::Math {
            source: Vec::new(),
            tex: "x^2".into()
        }]
    );
}

#[test]
fn frontmatter() {
    let source = "---\ntitle: Hi\n---\n# Body";
    let doc = Parser::new()
        .options(MarkdownOptions {
            frontmatter: true,
            ..options()
        })
        .markdown(source);
    assert_eq!(
        doc.blocks,
        vec![
            Block::Custom(CustomNode::new("frontmatter").with_text("title: Hi")),
            heading(1, "Body", "body"),
        ]
    );
    // Off: a rule and a heading.
    assert_eq!(blocks(source)[0], Block::Rule);
}

/// Front matter that nothing closes is a rule and the Markdown after it, as
/// without the option.
#[test]
fn frontmatter_that_nothing_closes() {
    for source in ["---\n   1. item\n> # Head", "---\ntext\n- a\n- b"] {
        let doc = Parser::new()
            .options(MarkdownOptions {
                frontmatter: true,
                ..options()
            })
            .markdown(source);
        assert_eq!(doc.blocks[0], Block::Rule, "{source:?}");
        assert_eq!(doc.blocks, blocks(source), "{source:?}");
    }
}

#[test]
fn html_in_markdown() {
    let doc = md("Press <kbd>Ctrl</kbd> + <b>x</b>, E=mc<sup>2</sup><br>next");
    let [Block::Paragraph { content, .. }] = doc.blocks.as_slice() else {
        panic!("{doc:?}");
    };
    assert_eq!(content[0], t("Press "));
    assert!(
        content.contains(&Inline::Keyboard {
            text: "Ctrl".into()
        }),
        "{content:?}"
    );
    assert!(content.contains(&strong(vec![t("x")])), "{content:?}");
    assert!(
        content.contains(&Inline::Superscript {
            content: vec![t("2")]
        }),
        "{content:?}"
    );
    assert!(content.contains(&Inline::Break), "{content:?}");

    // Flow HTML with Markdown between its tags.
    let doc = md("<details>\n<summary>More</summary>\n\nHidden **text**\n\n</details>\n\nAfter");
    assert_eq!(
        doc.blocks,
        vec![
            Block::Details {
                open: false,
                summary: vec![t("More")],
                children: vec![p(vec![t("Hidden "), strong(vec![t("text")])])],
            },
            p(vec![t("After")]),
        ]
    );

    // Turned off: text.
    let doc = Parser::new()
        .options(MarkdownOptions {
            html: false,
            ..options()
        })
        .markdown("a <b>x</b>\n\n<div>\nblock\n</div>");
    assert_eq!(
        doc.blocks,
        vec![
            p(vec![t("a <b>x</b>")]),
            p(vec![
                t("<div>"),
                Inline::Break,
                t("block"),
                Inline::Break,
                t("</div>")
            ]),
        ]
    );
}

#[test]
fn tags_of_no_element_are_text() {
    // Not HTML's elements: the tags show as written.
    assert_eq!(
        blocks("美股 <US tech> 板块与 <公司名> 都涨了"),
        vec![p(vec![t("美股 <US tech> 板块与 <公司名> 都涨了")])]
    );
    assert_eq!(
        blocks("a <Foo bar>b</Foo> c"),
        vec![p(vec![t("a <Foo bar>b</Foo> c")])]
    );
    // Alone on its line: the tag is text, the lines after it Markdown.
    assert_eq!(
        blocks("<US tech>\n**涨了** 2%\n\nNext"),
        vec![
            p(vec![t("<US tech> "), strong(vec![t("涨了")]), t(" 2%")]),
            p(vec![t("Next")]),
        ]
    );
    // HTML's elements, any case, and comments read as before.
    assert_eq!(
        blocks("x <B>y</B> <!-- hidden --> z"),
        blocks("x <b>y</b> <!-- hidden --> z")
    );
    assert_eq!(
        blocks("x <b>y</b>"),
        vec![p(vec![t("x "), strong(vec![t("y")])])]
    );
    // A `tag` extension's element is read as the extension.
    let doc = Parser::new()
        .extension(MarkdownExtension::tag("ticker", "Ticker"))
        .markdown("Buy <Ticker sym=\"AAPL\">Apple</Ticker> now");
    let [Block::Paragraph { content, .. }] = doc.blocks.as_slice() else {
        panic!("{doc:?}");
    };
    assert!(
        content
            .iter()
            .any(|i| matches!(i, Inline::Custom(node) if node.name == "ticker")),
        "{content:?}"
    );
}

#[test]
fn mdx() {
    let parser = Parser::new()
        .options(MarkdownOptions {
            mdx: true,
            ..options()
        })
        .extension(MarkdownExtension::tag("callout", "Callout"));
    let doc = parser.markdown(
        "<Callout kind=\"tip\" open n={1 + 1}>\n  Some *text*\n</Callout>\n\nHi <Badge tone='x'>New</Badge> {name}\n\n{flow}\n\n<>\nfrag\n</>",
    );
    assert_eq!(
        doc.blocks,
        vec![
            Block::Custom(CustomNode {
                name: "callout".into(),
                attributes: [("kind", "tip"), ("open", "true"), ("n", "1 + 1")]
                    .into_iter()
                    .map(|(k, v)| (k.into(), v.into()))
                    .collect(),
                text: "Some text".into(),
                children: vec![p(vec![t("Some "), em(vec![t("text")])])],
                ..CustomNode::default()
            }),
            p(vec![
                t("Hi "),
                Inline::Custom(CustomNode {
                    name: "Badge".into(),
                    attributes: [("tone".into(), "x".into())].into_iter().collect(),
                    text: "New".into(),
                    content: vec![t("New")],
                    ..CustomNode::default()
                }),
                t(" "),
                Inline::Custom(CustomNode::new("expression").with_text("name")),
            ]),
            Block::Custom(CustomNode::new("expression").with_text("flow")),
            p(vec![t("frag")]),
        ]
    );
    // JSX not closed yet: read as Markdown.
    let doc = parser.markdown("Text <Callout");
    assert_eq!(doc.blocks.len(), 1);
}

#[test]
fn language_extension() {
    let doc = Parser::new()
        .extension(MarkdownExtension::language("chart", "Chart"))
        .markdown("```chart {\"w\":1}\nbar 1 2\n```\n\n```rust\nx\n```");
    assert_eq!(
        doc.blocks,
        vec![
            Block::Custom(
                CustomNode::new("chart")
                    .with_text("bar 1 2")
                    .with_attribute("meta", "{\"w\":1}")
            ),
            Block::CodeBlock(CodeBlock::new(Some("rust".into()), "x")),
        ]
    );
}

#[test]
fn pattern_extension() {
    let doc = Parser::new()
        .extension(MarkdownExtension::pattern("mention", r"@(\w+)"))
        .markdown("# Hi @ann\n\n**@bo** `@code` [@link](u) | x |\n\n| @c |\n|--|\n| @d |");
    let mention = |name: &str| {
        Inline::Custom(
            CustomNode::new("mention")
                .with_text(format!("@{name}"))
                .with_attribute("1", name),
        )
    };
    assert_eq!(
        doc.blocks,
        vec![
            Block::Heading {
                level: 1,
                content: vec![t("Hi "), mention("ann")],
                anchor: Some("hi-ann".into()),
                align: ColumnAlign::None,
            },
            p(vec![
                strong(vec![mention("bo")]),
                t(" "),
                code("@code"),
                t(" "),
                link("u", vec![t("@link")]),
                t(" | x |"),
            ]),
            Block::Table(Table {
                align: vec![ColumnAlign::None],
                head: vec![TableCell::new(vec![mention("c")])],
                rows: vec![vec![TableCell::new(vec![mention("d")])]],
            }),
        ]
    );
}

#[test]
fn container_extension() {
    let parser = Parser::new()
        .extension(MarkdownExtension::container("note", "note"))
        .extension(MarkdownExtension::pattern("mention", r"@\w+"));
    let doc = parser.markdown(
        "Intro[^1]\n\n:::note[Heads up]{kind=tip .wide}\nInside **bold** @x\n\n```\n:::\n```\n:::\n\n:::other\nstays\n:::\n\n[^1]: Foot",
    );
    assert_eq!(
        doc.blocks,
        vec![
            p(vec![
                t("Intro"),
                Inline::FootnoteReference {
                    label: "1".into(),
                    index: 1
                }
            ]),
            Block::Custom(CustomNode {
                name: "note".into(),
                attributes: [("label", "Heads up"), ("kind", "tip"), ("class", "wide")]
                    .into_iter()
                    .map(|(k, v)| (k.into(), v.into()))
                    .collect(),
                children: vec![
                    p(vec![
                        t("Inside "),
                        strong(vec![t("bold")]),
                        t(" "),
                        Inline::Custom(CustomNode::new("mention").with_text("@x")),
                    ]),
                    Block::CodeBlock(CodeBlock::new(None, ":::")),
                ],
                ..CustomNode::default()
            }),
            p(vec![t(":::other stays :::")]),
        ]
    );
    assert_eq!(doc.footnotes.len(), 1);
}

/// Inline code starting with `=` is a formula of the plugin's.
struct Formulas;

impl MarkdownPlugin for Formulas {
    fn name(&self) -> &str {
        "formulas"
    }

    fn inline(&self, node: &mdast::Node, cx: &mut ParseContext<'_>) -> Option<Inline> {
        let mdast::Node::InlineCode(code) = node else {
            return None;
        };
        let formula = code.value.strip_prefix('=')?;
        assert!(cx.node_source(node).is_some_and(|s| s.starts_with('`')));
        Some(Inline::Custom(
            CustomNode::new("formula").with_text(formula),
        ))
    }

    fn block(&self, node: &mdast::Node, cx: &mut ParseContext<'_>) -> Option<Block> {
        let mdast::Node::Blockquote(quote) = node else {
            return None;
        };
        // Read the children as the parser would, inside a node of its own.
        let children = cx.blocks(&quote.children);
        Some(Block::Custom(
            CustomNode::new("aside").with_children(children),
        ))
    }
}

#[test]
fn plugins() {
    let doc = Parser::new()
        .plugin(Formulas)
        .markdown("Sum `=A1+B1` and `code`\n\n> quoted `=x`");
    assert_eq!(
        doc.blocks,
        vec![
            p(vec![
                t("Sum "),
                Inline::Custom(CustomNode::new("formula").with_text("A1+B1")),
                t(" and "),
                code("code"),
            ]),
            Block::Custom(CustomNode::new("aside").with_children(vec![p(vec![
                t("quoted "),
                Inline::Custom(CustomNode::new("formula").with_text("x")),
            ])])),
        ]
    );
}

#[test]
fn streaming() {
    let parser = Parser::new().options(MarkdownOptions {
        streaming: true,
        ..options()
    });
    assert_eq!(
        parser.markdown("Some **bold").blocks,
        vec![p(vec![t("Some "), strong(vec![t("bold")])])]
    );
    assert_eq!(
        parser.markdown("See [docs](https://exa").blocks,
        vec![p(vec![t("See docs")])]
    );
    assert_eq!(
        parser.markdown("Run `cargo").blocks,
        vec![p(vec![t("Run "), code("cargo")])]
    );
    assert_eq!(
        parser.markdown("| a | b |\n| -").blocks,
        vec![Block::Table(Table {
            align: vec![ColumnAlign::None, ColumnAlign::None],
            head: vec![TableCell::new(vec![t("a")]), TableCell::new(vec![t("b")])],
            rows: vec![],
        })]
    );
    // Without the option, as written.
    assert_eq!(md("Some **bold").blocks, vec![p(vec![t("Some **bold")])]);
}

#[test]
fn streamed_reference_brackets_and_unknown_tags_stay_text() {
    // Every prefix of a streamed reply: reference numbers in escaped
    // brackets never flash as a formula, and words in an unknown tag never
    // vanish once their `>` has arrived.
    let parser = Parser::new().options(MarkdownOptions {
        streaming: true,
        ..options()
    });
    for source in [
        "增长较快\\[1\\]\\[3\\]，见 <US tech> 板块",
        "\\[1\\] \\[3\\]",
        "<foo> and <US tech>\nnext",
    ] {
        for (end, _) in source.char_indices().skip(1).chain([(source.len(), ' ')]) {
            let prefix = &source[..end];
            let doc = parser.markdown(prefix);
            let debug = format!("{:?}", doc.blocks);
            assert!(!debug.contains("Math"), "{prefix:?}: {debug}");
            let text = doc.plain_text();
            for tag in ["<US tech>", "<foo>"] {
                if prefix.contains(tag) {
                    assert!(text.contains(tag), "{prefix:?}: {text:?}");
                }
            }
        }
    }
    // Finished, the same text.
    assert_eq!(
        blocks("增长较快\\[1\\]\\[3\\]，见 <US tech> 板块"),
        vec![p(vec![t("增长较快[1][3]，见 <US tech> 板块")])]
    );
    assert_eq!(blocks("\\[1\\] \\[3\\]"), vec![p(vec![t("[1] [3]")])]);
    assert_eq!(blocks("<foo> x"), vec![p(vec![t("<foo> x")])]);
}

#[test]
fn streamed_closers_brackets_and_task_boxes_show_no_markers() {
    // Every prefix of a streamed reply: a closer typed in part, a label
    // whose `(` has not arrived and a task box alone never show their
    // markers as text.
    for source in [
        "Some **bold** and *it* and __b__ and ~~del~~ end",
        "See [the docs](https://example.com) and ![alt](a.png) end",
    ] {
        for (prefix, doc) in streamed_prefixes(source) {
            let text = doc.plain_text();
            assert!(
                !text.contains(['*', '_', '~', '[', ']']),
                "{prefix:?}: {text:?}"
            );
        }
    }
    for (prefix, doc) in streamed_prefixes("Run ``a`b`` now") {
        let debug = format!("{:?}", doc.blocks);
        assert!(!debug.contains("``"), "{prefix:?}: {debug}");
    }
    for (prefix, doc) in streamed_prefixes("- [x] done\n- [ ] todo\n\n1. [X] one") {
        let text = doc.plain_text();
        assert!(!text.contains(['[', ']']), "{prefix:?}: {text:?}");
        let (mut items, mut code) = (Vec::new(), Vec::new());
        walk(&doc.blocks, &mut items, &mut code);
        assert!(
            items.iter().all(|item| item.checked.is_some()),
            "{prefix:?}: {:?}",
            doc.blocks
        );
    }
}

/// Every prefix of `source` (at each character), as a streamed reply
/// shows it.
fn streamed_prefixes(source: &str) -> impl Iterator<Item = (&str, Document)> {
    let parser = Parser::new().options(MarkdownOptions {
        streaming: true,
        ..options()
    });
    source
        .char_indices()
        .skip(1)
        .map(|(end, _)| end)
        .chain([source.len()])
        .map(move |end| (&source[..end], parser.markdown(&source[..end])))
}

/// The list items and blocks of code in `blocks`, at any depth.
fn walk<'b>(blocks: &'b [Block], items: &mut Vec<&'b ListItem>, code: &mut Vec<&'b CodeBlock>) {
    for block in blocks {
        match block {
            Block::List { items: list, .. } => {
                for item in list {
                    items.push(item);
                    walk(&item.children, items, code);
                }
            }
            Block::Blockquote { children, .. } | Block::Details { children, .. } => {
                walk(children, items, code);
            }
            Block::CodeBlock(block) => code.push(block),
            _ => {}
        }
    }
}

#[test]
fn streamed_markers_never_flash_empty_items_or_headings() {
    // A list marker alone, digits that become one and a `-` line being
    // typed: no empty item and no heading of the line above in any
    // prefix, and the finished reply as it parses without streaming.
    for source in [
        "para\n\n- one\n- two\n\n1. first\n2. second\n10. tenth",
        "Intro\n- **bold** item\n  - nested\n> - quoted\n> - again",
        "Title\n-- not a heading, a dash\n\nText\n== and equals",
        "Done: 1 + 1\n= 2, and -1\n-2 stays text",
    ] {
        for (prefix, doc) in streamed_prefixes(source) {
            let debug = format!("{:?}", doc.blocks);
            assert!(!debug.contains("Heading"), "{prefix:?}: {debug}");
            let (mut items, mut code) = (Vec::new(), Vec::new());
            walk(&doc.blocks, &mut items, &mut code);
            assert!(
                items.iter().all(|item| !item.children.is_empty()),
                "{prefix:?}: {debug}"
            );
        }
        let (_, streamed) = streamed_prefixes(source).last().expect("a prefix");
        assert_eq!(streamed.blocks, blocks(source), "{source:?}");
    }
    // A heading's underline is one once its line ends.
    let source = "Title\n---\nBody";
    for (prefix, doc) in streamed_prefixes(source) {
        let heading = doc
            .blocks
            .iter()
            .any(|b| matches!(b, Block::Heading { .. }));
        assert_eq!(heading, prefix.contains("---\n"), "{prefix:?}: {doc:?}");
    }
    assert_eq!(
        blocks(source),
        vec![heading(2, "Title", "title"), p(vec![t("Body")])]
    );
    // Finished, CommonMark as written.
    assert_eq!(
        blocks("para\n\n-"),
        vec![
            p(vec![t("para")]),
            Block::List {
                ordered: false,
                start: 1,
                loose: false,
                items: vec![item(vec![])],
            }
        ]
    );
    assert_eq!(blocks("Title\n--")[0], heading(2, "Title", "title"));
}

#[test]
fn streamed_heading_markers_never_flash_empty_headings() {
    // `#` markers alone: no heading until its text arrives, then the
    // heading of their level, after a paragraph and after a closed fence.
    for (source, level) in [("Intro\n\n### Title", 3), ("```\ncode\n```\n## Title", 2)] {
        for (prefix, doc) in streamed_prefixes(source) {
            let headings: Vec<_> = doc
                .blocks
                .iter()
                .filter_map(|b| match b {
                    Block::Heading { level, content, .. } => Some((*level, content.len())),
                    _ => None,
                })
                .collect();
            let expected = if prefix.contains("# T") {
                vec![(level, 1)]
            } else {
                vec![]
            };
            assert_eq!(headings, expected, "{prefix:?}: {doc:?}");
        }
    }
    // Finished, CommonMark as written.
    assert!(matches!(
        &blocks("###")[..],
        [Block::Heading { level: 3, content, .. }] if content.is_empty()
    ));
}

#[test]
fn streamed_fences_never_flash_empty_code_or_their_closer() {
    // A fence's info string and its closer being typed: no block of code
    // before its opening line ends, and no backtick of the closer in the
    // code.
    for source in [
        "Intro\n\n```python\nprint(1)\n```\n\nAfter",
        "- step\n\n  ```sh\n  ls\n  ```",
        "````md\n```\nnested\n```\n````",
        "~~~\nplain\n~~~",
    ] {
        let finished = blocks(source);
        let mut finished_code = Vec::new();
        walk(&finished, &mut Vec::new(), &mut finished_code);
        for (prefix, doc) in streamed_prefixes(source) {
            let (mut items, mut code) = (Vec::new(), Vec::new());
            walk(&doc.blocks, &mut items, &mut code);
            for block in code {
                // What a block holds is the start of what it holds
                // finished, never more (a closer's backtick).
                assert!(
                    finished_code
                        .iter()
                        .any(|f| f.code.starts_with(&block.code) && f.language == block.language),
                    "{prefix:?}: {block:?}"
                );
                // A language's name never shows half typed.
                let opener = format!("{}\n", block.language.as_deref().unwrap_or(""));
                assert!(prefix.contains(&opener), "{prefix:?}: {block:?}");
            }
        }
        let (_, streamed) = streamed_prefixes(source).last().expect("a prefix");
        assert_eq!(streamed.blocks, finished, "{source:?}");
    }
    // Finished, CommonMark as written: an open fence runs to the end.
    assert_eq!(
        blocks("```py\nx\n``"),
        vec![Block::CodeBlock(CodeBlock {
            source: Vec::new(),
            language: Some("py".into()),
            meta: None,
            code: "x\n``".into(),
            ..Default::default()
        })]
    );
}

#[test]
fn streamed_stars_inside_words_stay_text() {
    // A `*` inside a word is closed by nothing the stream adds: no prefix
    // shows emphasis the finished reply does not have.
    for source in ["a*b", "f(x) = a*x + b\n\nso 2*3 is 6", "- x*y\n- a*b"] {
        for (prefix, doc) in streamed_prefixes(source) {
            let debug = format!("{:?}", doc.blocks);
            assert!(!debug.contains("Emphasis"), "{prefix:?}: {debug}");
        }
        let (_, streamed) = streamed_prefixes(source).last().expect("a prefix");
        assert_eq!(streamed.blocks, blocks(source), "{source:?}");
    }
    assert_eq!(blocks("a*b"), vec![p(vec![t("a*b")])]);
    // Emphasis written inside a word is still emphasis once closed.
    assert_eq!(
        blocks("a*b*c"),
        vec![p(vec![t("a"), em(vec![t("b")]), t("c")])]
    );
}

#[test]
fn empty_paragraphs_are_dropped() {
    assert_eq!(
        blocks("<!-- comment -->\n\na <!-- c --> b"),
        vec![p(vec![t("a  b")])]
    );
    assert_eq!(blocks(""), vec![]);
    assert_eq!(blocks("   \n\n  "), vec![]);
}

#[test]
fn never_panics() {
    let deep_list: String = (0..200)
        .map(|i| format!("{}- x\n", "  ".repeat(i)))
        .collect();
    let deep_quote = format!("{} x", ">".repeat(500));
    let parser = Parser::new()
        .options(MarkdownOptions {
            frontmatter: true,
            streaming: true,
            ..options()
        })
        .extension(MarkdownExtension::container("box", "box"))
        .extension(MarkdownExtension::pattern("any", r"\b"))
        .extension(MarkdownExtension::pattern("bad", r"("));
    let mdx = Parser::new().options(MarkdownOptions {
        mdx: true,
        streaming: true,
        ..options()
    });
    for source in [
        "",
        "***",
        "---",
        "\n",
        "\r\n\r\n",
        "[",
        "![",
        "<",
        "$",
        "$$",
        "`",
        "|",
        "| a |\n|",
        "> [!NOTE]",
        ":::box",
        ":::box\n:::",
        "::::::",
        "[^1]",
        "[^1]:",
        "<details>",
        "</details>",
        "{",
        "<A",
        "中文 **粗体** 😀 *é*",
        "a\u{0}b",
        &deep_list,
        &deep_quote,
    ] {
        let _ = parser.markdown(source);
        let _ = mdx.markdown(source);
        let _ = md(source);
    }
}

/// Thousands of nested quotes and lists (a degenerate reply) are read on a
/// thread of a common stack size: what is past the depth read is gathered
/// as text without recursion.
#[test]
fn deep_nesting_past_the_bound_is_read_as_text() {
    std::thread::Builder::new()
        .stack_size(2 * 1024 * 1024)
        .spawn(|| {
            // 5000 levels, a list in a quote in each: gathered recursively,
            // their text ran the stack out (lists alone do too, but
            // `markdown-rs` takes seconds to parse them this deep).
            let doc = md(&format!("{}deep", "> - ".repeat(2_500)));
            assert!(format!("{doc:?}").contains("deep"));
        })
        .unwrap()
        .join()
        .unwrap();
}

/// A wide header does not fill every row with as many empty cells.
#[test]
fn rows_far_shorter_than_the_header_stay_short() {
    let table = |columns: usize, rows: usize| {
        let source = format!(
            "{}\n{}\n{}",
            "|a".repeat(columns),
            "|-".repeat(columns),
            "|b|\n".repeat(rows)
        );
        let [Block::Table(table)] = &blocks(&source)[..] else {
            panic!("one table");
        };
        table.clone()
    };
    assert_eq!(table(3, 1).rows[0].len(), 3);
    assert_eq!(table(65, 1).rows[0].len(), 65);
    let wide = table(1_000, 1_000);
    assert_eq!(wide.columns(), 1_000);
    assert!(wide.rows.iter().all(|row| row.len() == 1));
}

/// Containers inside others, and lines of a tag that is text each starting
/// the next, are read to a depth: past it they are text, on the stack of a
/// small thread too.
#[test]
fn deep_containers_and_unknown_tags_are_read_as_text() {
    fn depth(blocks: &[Block]) -> usize {
        blocks
            .iter()
            .map(|b| match b {
                Block::Custom(node) => 1 + depth(&node.children),
                _ => 0,
            })
            .max()
            .unwrap_or(0)
    }
    std::thread::Builder::new()
        .stack_size(512 * 1024)
        .spawn(|| {
            let notes = Parser::new().extension(MarkdownExtension::container("note", "note"));
            let nested = |n: usize| {
                let fences = |i: usize| ":".repeat(3 + n - i);
                let open: String = (0..n).map(|i| format!("{}note\n", fences(i))).collect();
                let close: String = (0..n).rev().map(|i| fences(i) + "\n").collect();
                format!("{open}deep\n{close}after\n")
            };
            for (n, read) in [(3, 3), (32, 32), (40, 32)] {
                let doc = notes.markdown(&nested(n));
                assert_eq!(depth(&doc.blocks), read, "{n}");
                assert!(format!("{doc:?}").contains("deep"), "{n}");
                assert_eq!(doc.blocks.last(), Some(&p(vec![t("after")])), "{n}");
            }
            let doc = notes.markdown(&":::note\n".repeat(5_000));
            assert_eq!(depth(&doc.blocks), 32);

            // The levels of both count together.
            let mixed = format!("{}<x>\n", ":::note\n".repeat(20)).repeat(20);
            assert!(depth(&notes.markdown(&mixed).blocks) <= 32);

            let headings = |n: usize| {
                let blocks = blocks(&"<x>\n# a\n".repeat(n));
                let read = |b: &&Block| matches!(b, Block::Heading { .. });
                (blocks.iter().filter(read).count(), blocks.len())
            };
            assert_eq!(headings(10), (10, 20));
            let (read, all) = headings(500);
            assert!((20..=32).contains(&read), "{read}");
            // The rest is one paragraph, as written.
            assert_eq!(all, 2 * read + 1);
        })
        .unwrap()
        .join()
        .unwrap();
}

#[test]
fn a_long_reply_parses_quickly() {
    let chunk = "## Section\n\nSome **bold** text with `code`, a [link](https://example.com) and $x^2$.\n\n- item one\n- item two with *emphasis*\n\n```rust\nfn main() { println!(\"hi\"); }\n```\n\n| a | b |\n|---|---|\n| 1 | 2 |\n\n> [!NOTE]\n> A note.\n\n";
    let source = chunk.repeat(20_000 / chunk.len() + 1);
    let parser = Parser::new()
        .options(MarkdownOptions {
            streaming: true,
            ..options()
        })
        .extension(MarkdownExtension::pattern("mention", r"@\w+"));
    let start = Instant::now();
    let doc = parser.markdown(&source);
    let elapsed = start.elapsed();
    assert!(doc.blocks.len() > 100);
    // Generous for debug builds; a release build takes a few milliseconds.
    assert!(elapsed.as_secs_f64() < 2.0, "{elapsed:?}");
}

#[test]
fn inline_html_images_keep_their_size_in_the_paragraph() {
    use nsh_core::geometry::Points;

    use super::super::ImageLength;
    // gpui-kit's `test_inline_html_image_stays_in_markdown_paragraph`.
    assert_eq!(
        blocks(
            r#"Before <img src="https://example.com/avatar.png" alt="Avatar" width="32" height="32" /> after."#
        ),
        vec![p(vec![
            t("Before "),
            Inline::Image(Image {
                alt: "Avatar".into(),
                width: Some(ImageLength::Points(Points(32.0))),
                height: Some(ImageLength::Points(Points(32.0))),
                ..Image::new("https://example.com/avatar.png")
            }),
            t(" after."),
        ])]
    );
    // `..._without_size_...`: no size is none.
    assert_eq!(
        blocks(r#"Before <img src="https://example.com/avatar.png" alt="Avatar"> after."#),
        vec![p(vec![
            t("Before "),
            Inline::Image(Image {
                alt: "Avatar".into(),
                ..Image::new("https://example.com/avatar.png")
            }),
            t(" after."),
        ])]
    );
    // A percentage, in an HTML block of its own.
    assert_eq!(
        blocks(r#"<img src="a.png" alt="A" width="100%" />"#),
        vec![p(vec![Inline::Image(Image {
            alt: "A".into(),
            width: Some(ImageLength::Fraction(nsh_core::geometry::Percentage(1.0))),
            ..Image::new("a.png")
        })])]
    );
}

#[test]
fn linked_images_are_in_their_link() {
    let image = Inline::Image(Image {
        alt: "alt".into(),
        ..Image::new("i.png")
    });
    assert_eq!(
        blocks("[![alt](i.png)](https://x.y)"),
        vec![p(vec![link("https://x.y", vec![image.clone()])])]
    );
    assert_eq!(
        blocks(r#"<a href="https://x.y"><img src="i.png" alt="alt"></a>"#),
        vec![p(vec![link("https://x.y", vec![image])])]
    );
}

#[test]
fn inline_html_marks_keep_their_color() {
    // gpui-kit's `inline_html_mark_applies_highlight_colors`.
    assert_eq!(
        blocks(
            r#"a <mark color="yellow">b</mark> <mark style="background-color: #336699">c</mark>"#
        ),
        vec![p(vec![
            t("a "),
            Inline::Highlight {
                content: vec![t("b")],
                color: Some("#facc15".into()),
            },
            t(" "),
            Inline::Highlight {
                content: vec![t("c")],
                color: Some("#336699".into()),
            },
        ])]
    );
}

#[test]
fn inline_html_marks_follow_gpui_kits_colors() {
    // gpui-kit's `inline_html_mark_applies_highlight_colors`.
    let source = concat!(
        r#"Plain <mark>highlighted</mark> text and "#,
        r##"<mark data_id="1" color="#ff000059">red</mark> and "##,
        r#"<mark style="background-color: #336699">hex</mark>."#
    );
    let mark = |text: &str, color: Option<&str>| Inline::Highlight {
        content: vec![t(text)],
        color: color.map(str::to_owned),
    };
    assert_eq!(
        blocks(source),
        vec![p(vec![
            t("Plain "),
            mark("highlighted", None),
            t(" text and "),
            mark("red", Some("#ff000059")),
            t(" and "),
            mark("hex", Some("#336699")),
            t("."),
        ])]
    );
}

#[test]
fn inline_html_formatting_holds_markdown() {
    // gpui-kit's `inline_html_formatting_tags_pair_across_siblings`: the
    // Markdown between paired tags is read as Markdown.
    let doc = blocks(
        "a <strong>b *c* <em>d</em></strong> e <b>f</b> <i>g</i> <del>h</del> <br> <strong>unclosed",
    );
    assert_eq!(
        doc,
        vec![p(vec![
            t("a "),
            strong(vec![
                t("b "),
                Inline::Emphasis {
                    content: vec![t("c")]
                },
                t(" "),
                Inline::Emphasis {
                    content: vec![t("d")]
                },
            ]),
            t(" e "),
            strong(vec![t("f")]),
            t(" "),
            Inline::Emphasis {
                content: vec![t("g")]
            },
            t(" "),
            Inline::Strikethrough {
                content: vec![t("h")]
            },
            t(" "),
            Inline::Break,
            t(" unclosed"),
        ])]
    );
    // A link's content as well; a `<mark>` keeps its color around it.
    assert_eq!(
        blocks(r#"<a href="https://x.y" title="T">**go**</a> <mark color="blue">`x`</mark>"#),
        vec![p(vec![
            Inline::Link {
                url: "https://x.y".into(),
                title: Some("T".into()),
                content: vec![strong(vec![t("go")])],
            },
            t(" "),
            Inline::Highlight {
                content: vec![Inline::Code { code: "x".into() }],
                color: Some("#3b82f6".into()),
            },
        ])]
    );
    // Elements with literal content stay HTML.
    assert_eq!(
        blocks("<code>*x*</code>"),
        vec![p(vec![Inline::Code { code: "*x*".into() }])]
    );
}

/// Read the actual native source-bearing leaves, in presentation order.
type SourceRange = (u32, u32, u64, u64, nsh_core::TextSourceKind);
type SourceLeaf = (String, Vec<SourceRange>);
fn source_leaves(document: &Document) -> Vec<SourceLeaf> {
    fn inlines(content: &[Inline], out: &mut Vec<SourceLeaf>) {
        for inline in content {
            match inline {
                Inline::Source { content, segments } => out.push((
                    if matches!(content.as_slice(), [Inline::Image(_)]) {
                        "\u{fffc}".into()
                    } else {
                        content.iter().map(Inline::plain_text).collect()
                    },
                    segments
                        .iter()
                        .map(|s| (s.start, s.end, s.source_start, s.source_end, s.kind))
                        .collect(),
                )),
                Inline::Strong { content }
                | Inline::Emphasis { content }
                | Inline::Strikethrough { content }
                | Inline::Link { content, .. } => inlines(content, out),
                _ => {}
            }
        }
    }
    fn block_leaves(blocks: &[Block], out: &mut Vec<SourceLeaf>) {
        for block in blocks {
            match block {
                Block::Paragraph { content, .. } | Block::Heading { content, .. } => {
                    inlines(content, out)
                }
                Block::Blockquote { children, .. } => block_leaves(children, out),
                Block::List { items, .. } => {
                    for item in items {
                        block_leaves(&item.children, out);
                    }
                }
                Block::Custom(node) => block_leaves(&node.children, out),
                Block::Table(table) => {
                    for cell in table.head.iter().chain(table.rows.iter().flatten()) {
                        inlines(&cell.content, out);
                    }
                }
                _ => {}
            }
        }
    }
    let mut out = Vec::new();
    block_leaves(&document.blocks, &mut out);
    for note in &document.footnotes {
        block_leaves(&note.children, &mut out);
    }
    out
}

#[test]
fn native_source_leaves_keep_utf8_entities_escapes_and_code_atoms() {
    use nsh_core::TextSourceKind::{Literal as L, Replacement as R};
    let document = Parser::new().markdown_projection("A &amp; \\* &#x1F642; ` a🙂 `");
    assert_eq!(
        source_leaves(&document),
        vec![
            (
                "A & * 🙂 ".into(),
                vec![
                    (0, 2, 0, 2, L),
                    (2, 3, 2, 7, R),
                    (3, 4, 7, 8, L),
                    (4, 5, 8, 10, R),
                    (5, 6, 10, 11, L),
                    (6, 8, 11, 20, R),
                    (8, 9, 20, 21, L)
                ]
            ),
            ("a🙂".into(), vec![(0, 3, 23, 28, L)]),
        ]
    );
    let unicode = Parser::new().markdown_projection("你好 **粗体** 👩🏽‍💻 e\u{301}");
    assert_eq!(
        source_leaves(&unicode),
        vec![
            ("你好 ".into(), vec![(0, 3, 0, 7, L)]),
            ("粗体".into(), vec![(0, 2, 9, 15, L)]),
            (" 👩🏽‍💻 e\u{301}".into(), vec![(0, 11, 17, 37, L)]),
        ]
    );
    for original in ["&#00000038;", "&#x0000026;", "&#999999999999999999999999;"] {
        assert_eq!(
            Parser::new()
                .markdown_projection(&format!("&amp; {original}"))
                .plain_text(),
            format!("& {original}")
        );
    }
}

#[test]
fn native_sources_compose_crlf_streaming_deletions_and_tex_rewrites() {
    use nsh_core::TextSourceKind::{Literal as L, Replacement as R};
    let parser = Parser::new().options(MarkdownOptions {
        streaming: true,
        ..options()
    });
    assert_eq!(
        source_leaves(&parser.markdown_projection("a\r\nb")),
        vec![(
            "a b".into(),
            vec![(0, 1, 0, 1, L), (1, 2, 1, 3, R), (2, 3, 3, 4, L)]
        )]
    );
    assert_eq!(
        source_leaves(&parser.markdown_projection("dup [dup](http")),
        vec![("dup dup".into(), vec![(0, 4, 0, 4, L), (4, 7, 5, 8, L)])]
    );
    assert_eq!(
        source_leaves(&parser.markdown_projection("同🙂\r\n\r\n[同🙂](x)\r\n\r\n**同🙂")),
        vec![
            ("同🙂".into(), vec![(0, 3, 0, 7, L)]),
            ("同🙂".into(), vec![(0, 3, 12, 19, L)]),
            ("同🙂".into(), vec![(0, 3, 29, 36, L)]),
        ]
    );
    assert_eq!(
        source_leaves(&parser.markdown_projection("A \\(x\\) B")),
        vec![
            ("A ".into(), vec![(0, 2, 0, 2, L)]),
            ("x".into(), vec![(0, 1, 2, 7, R)]),
            (" B".into(), vec![(0, 2, 7, 9, L)]),
        ]
    );
}

#[test]
fn native_sources_keep_offsets_when_streaming_holds_undecided_lines() {
    use nsh_core::TextSourceKind::Literal as L;
    let parser = Parser::new().options(MarkdownOptions {
        streaming: true,
        ..options()
    });
    // Holding an unfinished fence also repairs the preceding emphasis.
    // CRLF normalization and synthetic closers never become source bytes.
    assert_eq!(
        source_leaves(&parser.markdown_projection("同🙂\r\n\r\n**粗体\r\n```ru")),
        vec![
            ("同🙂".into(), vec![(0, 3, 0, 7, L)]),
            ("粗体".into(), vec![(0, 2, 13, 19, L)]),
        ]
    );
    // Removing the unfinished emphasis exposes a list marker; that line
    // stays held too, without shifting the paragraph's original interval.
    assert_eq!(
        source_leaves(&parser.markdown_projection("同🙂\r\n- **")),
        vec![("同🙂".into(), vec![(0, 3, 0, 7, L)])]
    );
}

#[test]
fn native_source_positions_survive_alert_container_and_definition_reading() {
    use nsh_core::TextSourceKind::{Literal as L, Replacement as R};
    let parser = Parser::new().extension(MarkdownExtension::container("note", "note"));
    assert_eq!(
        source_leaves(&parser.markdown_projection("> [!NOTE]\n> Useful **info**.")),
        vec![
            ("Useful ".into(), vec![(0, 7, 12, 19, L)]),
            ("info".into(), vec![(0, 4, 21, 25, L)]),
            (".".into(), vec![(0, 1, 27, 28, L)]),
        ]
    );
    let source = "before [x][id]\n\n:::note\ninside **x**\n:::\n\n[id]: target\n";
    let document = parser.markdown_projection(source);
    assert_eq!(
        source_leaves(&document),
        vec![
            ("before ".into(), vec![(0, 7, 0, 7, L)]),
            ("x".into(), vec![(0, 1, 8, 9, L)]),
            ("inside ".into(), vec![(0, 7, 24, 31, L)]),
            ("x".into(), vec![(0, 1, 33, 34, L)]),
        ]
    );
    let footnote = Parser::new().markdown_projection("word[^n]\n\n[^n]: note &amp;\n");
    assert_eq!(
        source_leaves(&footnote).last().unwrap(),
        &("note &".into(), vec![(0, 5, 16, 21, L), (5, 6, 21, 26, R)])
    );
    let formula = Parser::new().markdown_projection("$$\na\nb\n$$");
    let Block::Math {
        tex,
        source: mappings,
    } = &formula.blocks[0]
    else {
        panic!("formula")
    };
    assert_eq!(tex, "a\nb");
    assert_eq!(
        mappings
            .iter()
            .map(|s| (s.start, s.end, s.source_start, s.source_end, s.kind))
            .collect::<Vec<_>>(),
        vec![(0, 3, 3, 6, L)]
    );
    assert_eq!(
        source_leaves(&Parser::new().markdown_projection("<div>A &amp; B</div>")),
        vec![("A & B".into(), vec![(0, 5, 0, 20, R)])]
    );
    assert_eq!(
        source_leaves(
            &Parser::new()
                .options(MarkdownOptions {
                    html: false,
                    ..options()
                })
                .markdown_projection("<div>A &amp; B</div>")
        ),
        vec![("<div>A &amp; B</div>".into(), vec![(0, 20, 0, 20, L)])]
    );
    // JS custom renderers receive content, never native provenance wrappers.
    assert_eq!(
        serde_json::to_value(document.document).unwrap(),
        serde_json::to_value(parser.markdown(source)).unwrap()
    );
}

#[test]
fn native_code_source_preserves_tabs_blank_lines_and_indentation() {
    use nsh_core::TextSourceKind::Literal as L;
    let parser = Parser::new();
    let document = parser.markdown_projection(
        "```rust\n  let 你好 = \"👩🏽‍💻 e\u{301}\";  \n\tprintln!(\"完成\");\n\n```",
    );
    let Block::CodeBlock(code) = &document.blocks[0] else {
        panic!("native code block")
    };
    assert_eq!(
        code.code,
        "  let 你好 = \"👩🏽‍💻 e\u{301}\";  \n\tprintln!(\"完成\");\n"
    );
    let indented = parser.markdown_projection("    ```\n    x\n    ```");
    let Block::CodeBlock(code) = &indented.blocks[0] else {
        panic!("indented code block")
    };
    assert_eq!(code.code, "```\nx\n```");
    assert_eq!(
        code.source
            .iter()
            .map(|s| (s.start, s.end, s.source_start, s.source_end, s.kind))
            .collect::<Vec<_>>(),
        vec![(0, 4, 4, 8, L), (4, 6, 12, 14, L), (6, 9, 18, 21, L)]
    );
}

#[test]
fn native_images_tables_and_references_retain_their_own_source_atoms() {
    use nsh_core::TextSourceKind::{Literal as L, Replacement as R};
    let parser = Parser::new();
    let document = parser.markdown_projection(
        "中🙂 ![图](a.png) [![图](b.png)](file.txt)\n\n| x | y |\n|---|---|\n| x | `y` |",
    );
    assert_eq!(
        source_leaves(&document),
        vec![
            ("中🙂 ".into(), vec![(0, 4, 0, 8, L)]),
            ("\u{fffc}".into(), vec![(0, 1, 8, 21, R)]),
            (" ".into(), vec![(0, 1, 21, 22, L)]),
            ("\u{fffc}".into(), vec![(0, 1, 23, 36, R)]),
            ("x".into(), vec![(0, 1, 51, 52, L)]),
            ("y".into(), vec![(0, 1, 55, 56, L)]),
            ("x".into(), vec![(0, 1, 71, 72, L)]),
            ("y".into(), vec![(0, 1, 76, 77, L)]),
        ]
    );
    let unresolved = "same [late][r]";
    assert_eq!(
        parser.markdown_projection(unresolved).plain_text(),
        "same [late][r]"
    );
    let resolved = parser.markdown_projection("same [late][r]\n\n[r]: file.txt");
    let Block::Paragraph { content, .. } = &resolved.blocks[0] else {
        panic!("paragraph")
    };
    assert!(matches!(&content[1],Inline::Link {url,..} if url=="file.txt"));
}

#[test]
fn native_root_rows_use_original_utf8_ranges_after_lexical_rewrites() {
    let projection = Parser::new().markdown_projection("中🙂\r\n\r\n**后**\r\n\r\n\\(x\\)");
    assert_eq!(projection.raw_len, 27);
    assert_eq!(projection.plain_text(), "中🙂\n\n后\n\nx");
    assert_eq!(
        projection.rows.to_vec(),
        vec![vec![0..7], vec![11..18], vec![22..27]]
    );

    let streaming = Parser::new().options(MarkdownOptions {
        streaming: true,
        ..options()
    });
    let projection = streaming.markdown_projection("**尾");
    assert_eq!(projection.plain_text(), "尾");
    assert_eq!(projection.raw_len, 5);
    assert_eq!(projection.rows.to_vec(), vec![vec![0..5]]);
}

#[test]
fn native_root_rows_keep_containers_and_skip_copied_definitions() {
    let source =
        "before [x][id]\n\n:::note\ninside **x**\n:::\n\n[id]: target\n\nword[^n]\n\n[^n]: note\n";
    let parser = Parser::new().extension(MarkdownExtension::container("note", "note"));
    let projection = parser.markdown_projection(source);
    assert_eq!(projection.raw_len, 77);
    assert_eq!(projection.blocks.len(), 3);
    assert_eq!(projection.footnotes.len(), 1);
    assert_eq!(
        projection.rows.to_vec(),
        vec![vec![0..14], vec![16..41], vec![56..64], vec![66..76]]
    );
    assert_eq!(
        serde_json::to_value(&projection.document).unwrap()["blocks"][0]["content"][1]["url"],
        "target"
    );

    let empty_container = parser.markdown_projection(":::note\n:::\n");
    assert!(matches!(&empty_container.blocks[0], Block::Custom(node) if node.children.is_empty()));
    assert_eq!(empty_container.rows.to_vec(), vec![vec![0..12]]);
    let empty = parser.markdown_projection("");
    assert!(empty.blocks.is_empty());
    assert_eq!(empty.raw_len, 0);
    assert!(empty.rows.is_empty());
}

#[test]
fn native_root_rows_group_only_referenced_footnotes_and_keep_custom_origins() {
    let projection = Parser::new()
        .markdown_projection("ref[^b] [^a]\n\n[^a]: alpha\n\n[id]: skip\n\n[^b]: beta\n");
    assert_eq!(
        projection
            .footnotes
            .iter()
            .map(|note| note.label.as_str())
            .collect::<Vec<_>>(),
        vec!["b", "a"]
    );
    // The first definition's AST range includes its closing LF before the blank line.
    assert_eq!(
        projection.rows.to_vec(),
        vec![vec![0..12], vec![14..26, 39..49]]
    );

    let custom = Parser::new()
        .plugin(Formulas)
        .markdown_projection("> custom\n\nend");
    assert!(matches!(&custom.blocks[0], Block::Custom(node) if node.name == "aside"));
    assert_eq!(custom.rows.to_vec(), vec![vec![0..8], vec![10..13]]);

    let fragment = Parser::new()
        .options(MarkdownOptions {
            mdx: true,
            ..options()
        })
        .markdown_projection("<>\nfirst\n\nsecond\n</>");
    assert_eq!(fragment.plain_text(), "first\n\nsecond");
    assert_eq!(fragment.rows.to_vec(), vec![vec![3..8], vec![10..16]]);
}

#[test]
fn source_anchors_preserve_markdown_and_original_text() {
    let source = "**😀A&amp;B** [website](https://example.com) and more.";
    let ends = ["**😀A", "**😀A&amp;", "**😀A&amp;B** [web", source];
    let extensions: Vec<_> = ends
        .iter()
        .enumerate()
        .map(|(index, prefix)| MarkdownExtension {
            name: format!("ref{index}").into(),
            after_byte: Some(prefix.len() as u32),
            ..MarkdownExtension::default()
        })
        .collect();
    let parsed = Parser::new()
        .extensions(extensions)
        .markdown_projection(source);
    assert_eq!(parsed.document.plain_text(), "😀A&B website and more.");
    let marker = |n| Inline::Custom(CustomNode::new(format!("ref{n}")));
    let expected = p(vec![
        strong(vec![t("😀A"), marker(0), t("&"), marker(1), t("B")]),
        t(" "),
        link("https://example.com", vec![t("website")]),
        marker(2),
        t(" and more."),
        marker(3),
    ]);
    assert_eq!(
        serde_json::to_value(&parsed.document.blocks[0]).unwrap(),
        serde_json::to_value(expected).unwrap()
    );
}

#[test]
fn source_anchors_keep_their_ranges_across_streaming_repairs_and_appends() {
    use nsh_core::TextSourceKind::{Literal, Replacement};
    let parser = Parser::new()
        .options(MarkdownOptions {
            streaming: true,
            ..options()
        })
        .extension(MarkdownExtension {
            name: "site".into(),
            after_byte: Some("**😀&amp;".len() as u32),
            ..MarkdownExtension::default()
        });
    let prefix = parser.markdown_projection("**😀");
    assert_eq!(
        serde_json::to_value(&prefix.blocks[0]).unwrap(),
        serde_json::to_value(p(vec![strong(vec![t("😀")])])).unwrap()
    );

    let marker = || Inline::Custom(CustomNode::new("site"));
    for (text, tail) in [
        ("**😀&amp;", ""),
        ("**😀&amp;中", "中"),
        ("**😀&amp;中*", "中"),
        ("**😀&amp;中**", "中"),
    ] {
        let parsed = parser.markdown_projection(text);
        let mut expected = vec![t("😀"), t("&"), marker()];
        let mut leaves = vec![
            ("😀".into(), vec![(0, 2, 2, 6, Literal)]),
            ("&".into(), vec![(0, 1, 6, 11, Replacement)]),
        ];
        if !tail.is_empty() {
            expected.push(t(tail));
            leaves.push((tail.into(), vec![(0, 1, 11, 14, Literal)]));
        }
        assert_eq!(
            serde_json::to_value(&parsed.blocks[0]).unwrap(),
            serde_json::to_value(p(vec![strong(expected)])).unwrap(),
            "{text}"
        );
        assert_eq!(source_leaves(&parsed), leaves, "{text}");
    }
}

#[test]
fn inline_html_text_colors_hold_markdown() {
    // A colored span or font keeps its color around the Markdown in it.
    assert_eq!(
        blocks(r#"a <span style="color: #e54545">**b** c</span> <font color="blue">d</font>"#),
        vec![p(vec![
            t("a "),
            Inline::TextStyle {
                content: vec![strong(vec![t("b")]), t(" c")],
                color: Some("#e54545".into()),
            },
            t(" "),
            Inline::TextStyle {
                content: vec![t("d")],
                color: Some("blue".into()),
            },
        ])]
    );
    // A span without a color is its content, read as HTML, as before.
    assert_eq!(
        blocks(r#"a <span class="x">**b**</span>"#),
        vec![p(vec![t("a **b**")])]
    );
}

#[test]
fn prose_math_does_not_leak_escapes_into_inline_code_autolinks_or_math() {
    let prices_and_code = "**估算 ~$2,400（窗口 $600）**，按 `$3/M in + $0.15/M cache + $15/M out` 计费，折合 **$24**。";
    assert_eq!(
        blocks(prices_and_code),
        vec![p(vec![
            strong(vec![t("估算 ~$2,400（窗口 $600）")]),
            t("，按 "),
            Inline::Code {
                code: "$3/M in + $0.15/M cache + $15/M out".into(),
            },
            t(" 计费，折合 "),
            strong(vec![t("$24")]),
            t("。"),
        ])]
    );
    assert!(
        node_sources(prices_and_code)
            .contains(&"InlineCode: `$3/M in + $0.15/M cache + $15/M out`".to_owned())
    );

    let autolink = "$0 https://example.com/$1/$2 $3";
    assert_eq!(
        blocks(autolink),
        vec![p(vec![
            t("$0 "),
            link(
                "https://example.com/$1/$2",
                vec![t("https://example.com/$1/$2")],
            ),
            t(" $3"),
        ])]
    );

    assert_eq!(
        blocks("$1 $a+$ 2$c$"),
        vec![p(vec![
            t("$1 "),
            Inline::Math { tex: "a+".into() },
            t(" 2"),
            Inline::Math { tex: "c".into() },
        ])]
    );

    // Leading prose `$` at paragraph or emphasis start.
    assert_eq!(
        blocks("**$10** and $20"),
        vec![p(vec![strong(vec![t("$10")]), t(" and $20")])]
    );
    assert_eq!(blocks("\\\\$1 $2"), vec![p(vec![t("\\$1 $2")])]);

    // Surrounding spaces inside `$ ... $` are prose even though `markdown-rs`
    // strips one padding space from `InlineMath.value`.
    assert_eq!(
        blocks("costs $ 5 and $ more"),
        vec![p(vec![t("costs $ 5 and $ more")])]
    );

    let many = (1..=100)
        .map(|n| format!("${n}"))
        .collect::<Vec<_>>()
        .join(" ");
    assert_eq!(blocks(&many), vec![p(vec![t(&many)])]);
}

#[test]
fn container_multiline_inline_code_and_leading_escape_provenance() {
    let parser = Parser::new();
    let prices_and_code = "**估算 ~$2,400（窗口 $600）**，按 `$3/M in + $0.15/M cache + $15/M out` 计费，折合 **$24**。";
    let streaming = Parser::new().options(MarkdownOptions {
        streaming: true,
        preserve_line_breaks: true,
        ..options()
    });
    for (i, _) in prices_and_code
        .char_indices()
        .chain(std::iter::once((prices_and_code.len(), '\0')))
    {
        let _ = streaming.markdown_projection(&prices_and_code[..i]);
    }

    for (input, expected) in [
        ("> ` foo\n> `", " foo\n"),
        ("> ` foo\n>  `", "foo\n"),
        ("> ` > `", ">"),
        ("- ` foo\n  `", " foo\n"),
        ("- ` foo\n   `", "foo\n"),
        ("1. ` foo\n   `", " foo\n"),
        ("> - ` foo\n>   `", " foo\n"),
        ("- > ` foo\n  > `", " foo\n"),
        ("- - ` foo\n    `", " foo\n"),
        ("- a\n\ta", "a \ta"),
        ("\\\\-\\>", "\\->"),
        ("\\\\(\\[", "\\(["),
        ("\\&amp;\n)", "&amp; )"),
        ("https://example.com/\\.", "https://example.com/\\."),
    ] {
        assert_eq!(
            parser.markdown_projection(input).plain_text(),
            expected,
            "input: {input:?}"
        );
    }
}

#[test]
fn markdown_inside_an_aligned_div_takes_its_alignment() {
    let source = concat!(
        "<div align=\"center\">\n",
        "<img src=\"logo.png\" alt=\"Logo\">\n",
        "\n",
        "# Title\n",
        "\n",
        "A **fast** shell.\n",
        "\n",
        "<div>\n\nNested\n\n</div>\n",
        "\n",
        "</div>\n",
        "\n",
        "After.\n",
    );
    let got: Vec<(String, ColumnAlign)> = blocks(source)
        .iter()
        .filter_map(|b| match b {
            Block::Paragraph { align, .. } | Block::Heading { align, .. } => {
                Some((b.plain_text(), *align))
            }
            _ => None,
        })
        .collect();
    let a = |s: &str, align| (s.to_owned(), align);
    assert_eq!(
        got,
        vec![
            a("Logo", ColumnAlign::Center),
            a("Title", ColumnAlign::Center),
            a("A fast shell.", ColumnAlign::Center),
            a("Nested", ColumnAlign::Center),
            a("After.", ColumnAlign::None),
        ]
    );
}

/// Text `markdown-rs` panics on is shown as it is.
#[test]
fn a_text_the_parser_fails_on_is_shown_as_its_source() {
    let source = "- | a |\n  | --- |\n- <";
    assert_eq!(blocks(source), [p(vec![t("- | a |   | --- | - <")])]);
}

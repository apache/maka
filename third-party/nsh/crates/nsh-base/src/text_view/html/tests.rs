use super::*;
use crate::text_view::{MarkdownExtension, MarkdownOptions};

fn doc(source: &str) -> Vec<Block> {
    parse(&Parser::new(), source).blocks
}

fn t(text: &str) -> Inline {
    Inline::text(text)
}

fn p(content: Vec<Inline>) -> Block {
    Block::paragraph(content)
}

fn cell(text: &str) -> TableCell {
    TableCell::new(if text.is_empty() {
        vec![]
    } else {
        vec![t(text)]
    })
}

#[test]
fn later_inline_declarations_win_at_equal_priority() {
    let html = "<p style='display:none;display:block'>one</p>\
                <p style='display:block; DISPLAY: none'>two</p>\
                <p style='display:none !important; display:block'>three</p>\
                <p style='display:none!important; display:block !IMPORTANT'>four</p>";
    assert_eq!(doc(html), [p(vec![t("one")]), p(vec![t("four")])]);
}

#[test]
fn unsupported_inline_styles_keep_the_usable_fallback() {
    let html = concat!(
        "<p><span style='color:#ff0000;color:color(display-p3 1 0 0)'>red</span>",
        "<img src='x' style='width:100px;width:calc(100% - 1px);height:40px;height:var(--h)!important'></p>"
    );
    assert_eq!(
        doc(html),
        [p(vec![
            Inline::TextStyle {
                content: vec![t("red")],
                color: Some("#ff0000".into()),
            },
            sized("x", pt(100.0), pt(40.0)),
        ])]
    );
    let html = concat!(
        "<p style='text-align:center;text-align:-webkit-center'>center</p>",
        "<p style='display:none;display:bogus'>hidden</p>",
        "<p style='display:block!important;display:none'>shown</p>"
    );
    assert_eq!(
        aligns(&doc(html)),
        [
            ("center".into(), ColumnAlign::Center),
            ("shown".into(), ColumnAlign::None)
        ]
    );
}

#[test]
fn paragraphs_and_containers() {
    assert_eq!(
        doc("<p>One</p><p>Two</p>"),
        vec![p(vec![t("One")]), p(vec![t("Two")])]
    );
    // Inline runs between blocks of a container are paragraphs.
    assert_eq!(
        doc("<div>before<section><p>inner</p></section>after <span>span</span></div>"),
        vec![
            p(vec![t("before")]),
            p(vec![t("inner")]),
            p(vec![t("after span")])
        ]
    );
    // Empty paragraphs are dropped.
    assert_eq!(doc("<p>  </p><div>\n</div><p><br></p>"), vec![]);
    // A bare fragment is a paragraph.
    assert_eq!(
        doc("Hello <b>world</b>"),
        vec![p(vec![
            t("Hello "),
            Inline::Strong {
                content: vec![t("world")]
            }
        ])]
    );
}

#[test]
fn whitespace_collapses() {
    assert_eq!(
        doc("<p>\n   a \t\n b  <em> c </em>  d\u{a0}\u{a0}e   </p>"),
        vec![p(vec![
            t("a b "),
            Inline::Emphasis {
                content: vec![t("c")]
            },
            t(" d\u{a0}\u{a0}e"),
        ])]
    );
    // No space at the start of a line after a break, none before it.
    assert_eq!(
        doc("<p>a <br>  b</p>"),
        vec![p(vec![t("a"), Inline::Break, t("b")])]
    );
    // A space at the end of a link goes after it.
    assert_eq!(
        doc("<p><a href=\"/x\">link </a>next</p>"),
        vec![p(vec![
            Inline::Link {
                url: "/x".into(),
                title: None,
                content: vec![t("link")]
            },
            t(" next"),
        ])]
    );
    // Text nodes merge.
    assert_eq!(doc("<p>a<span>b</span>c</p>"), vec![p(vec![t("abc")])]);
}

#[test]
fn inline_elements() {
    let blocks = doc(concat!(
        "<p><strong>s</strong><b>b</b><em>e</em><i>i</i><cite>c</cite><del>d</del><s>s</s>",
        "<u>u</u><ins>n</ins><mark>m</mark><sup>2</sup><sub>0</sub>",
        "<code>let  x</code><tt>tt</tt><kbd><kbd>Ctrl</kbd>+<kbd>C</kbd></kbd>",
        "<a href=\"https://a.b\" title=\"T\">l</a><a name=\"x\">plain</a>",
        "<img src=\"i.png\" alt=\"A\" title=\"I\"><q>q</q><abbr title=\"x\">ab</abbr><small>sm</small>",
        "</p>"
    ));
    assert_eq!(
        blocks,
        vec![p(vec![
            Inline::Strong {
                content: vec![t("s")]
            },
            Inline::Strong {
                content: vec![t("b")]
            },
            Inline::Emphasis {
                content: vec![t("e")]
            },
            Inline::Emphasis {
                content: vec![t("i")]
            },
            Inline::Emphasis {
                content: vec![t("c")]
            },
            Inline::Strikethrough {
                content: vec![t("d")]
            },
            Inline::Strikethrough {
                content: vec![t("s")]
            },
            Inline::Underline {
                content: vec![t("u")]
            },
            Inline::Underline {
                content: vec![t("n")]
            },
            Inline::Highlight {
                content: vec![t("m")],
                color: None,
            },
            Inline::Superscript {
                content: vec![t("2")]
            },
            Inline::Subscript {
                content: vec![t("0")]
            },
            Inline::Code {
                code: "let x".into()
            },
            Inline::Code { code: "tt".into() },
            Inline::Keyboard {
                text: "Ctrl+C".into()
            },
            Inline::Link {
                url: "https://a.b".into(),
                title: Some("T".into()),
                content: vec![t("l")]
            },
            t("plain"),
            Inline::Image(Image {
                src: "i.png".into(),
                alt: "A".into(),
                title: Some("I".into()),
                ..Image::default()
            }),
            t("\u{201c}q\u{201d}ab"),
            Inline::Small {
                content: vec![t("sm")]
            },
        ])]
    );
}

#[test]
fn links_and_images_can_be_left_out() {
    let parser = Parser::new().options(MarkdownOptions {
        links: false,
        images: false,
        ..MarkdownOptions::default()
    });
    assert_eq!(
        parse(
            &parser,
            r#"<p><a href="/x">link</a> <img src="a.png" alt="Alt"></p>"#
        )
        .blocks,
        vec![p(vec![t("link Alt")])]
    );
    assert_eq!(
        parse(
            &parser,
            r#"<a href="https://x.y"><img src="a.png" alt="Alt"></a>"#
        )
        .blocks,
        vec![p(vec![t("Alt")])]
    );
}

#[test]
fn images_off_keeps_their_links() {
    let parser = Parser::new().options(MarkdownOptions {
        images: false,
        ..MarkdownOptions::default()
    });
    assert_eq!(
        parse(
            &parser,
            r#"<a href="https://x.y"><img src="a.png" alt="Alt"></a>"#
        )
        .blocks,
        vec![p(vec![Inline::Link {
            url: "https://x.y".into(),
            title: None,
            content: vec![t("Alt")],
        }])]
    );
}

#[test]
fn entities_are_decoded() {
    assert_eq!(
        doc("<p>a &amp; b &lt;c&gt; &copy; &#x4e2d;</p>"),
        vec![p(vec![t("a & b <c> \u{a9} \u{4e2d}")])]
    );
}

#[test]
fn headings_have_anchors() {
    assert_eq!(
        doc("<h1>Getting started!</h1><h2>Intro</h2><h3 id=\"own\">Intro</h3><h2>Intro</h2>"),
        vec![
            Block::Heading {
                level: 1,
                content: vec![t("Getting started!")],
                anchor: Some("getting-started".into()),
                align: ColumnAlign::None
            },
            Block::Heading {
                level: 2,
                content: vec![t("Intro")],
                anchor: Some("intro".into()),
                align: ColumnAlign::None
            },
            Block::Heading {
                level: 3,
                content: vec![t("Intro")],
                anchor: Some("own".into()),
                align: ColumnAlign::None
            },
            Block::Heading {
                level: 2,
                content: vec![t("Intro")],
                anchor: Some("intro-1".into()),
                align: ColumnAlign::None
            },
        ]
    );
}

#[test]
fn blockquote_rule_and_image() {
    assert_eq!(
        doc("<blockquote><p>q</p>tail</blockquote><hr><img src=\"a.png\">"),
        vec![
            Block::Blockquote {
                children: vec![p(vec![t("q")]), p(vec![t("tail")])],
                alert: None
            },
            Block::Rule,
            p(vec![Inline::Image(Image {
                src: "a.png".into(),
                ..Image::default()
            })]),
        ]
    );
    // GitHub's alerts.
    assert_eq!(
        doc(concat!(
            "<div class=\"markdown-alert markdown-alert-warning\">",
            "<p class=\"markdown-alert-title\"><svg><path/></svg>Warning</p><p>Careful</p></div>"
        )),
        vec![Block::Blockquote {
            children: vec![p(vec![t("Careful")])],
            alert: Some(Alert::Warning)
        }]
    );
}

#[test]
fn lists() {
    assert_eq!(
        doc("<ol start=\"3\"><li>a</li><li>b<ul><li>c</li></ul></li></ol>"),
        vec![Block::List {
            ordered: true,
            start: 3,
            loose: false,
            items: vec![
                ListItem::new(vec![p(vec![t("a")])]),
                ListItem::new(vec![
                    p(vec![t("b")]),
                    Block::List {
                        ordered: false,
                        start: 1,
                        loose: false,
                        items: vec![ListItem::new(vec![p(vec![t("c")])])],
                    },
                ]),
            ],
        }]
    );
    assert_eq!(
        doc("<ul><li><p>a</p></li></ul>"),
        vec![Block::List {
            ordered: false,
            start: 1,
            loose: true,
            items: vec![ListItem::new(vec![p(vec![t("a")])])],
        }]
    );
}

#[test]
fn task_lists() {
    let blocks = doc(concat!(
        "<ul><li><input type=\"checkbox\" checked disabled> done</li>",
        "<li><input type=checkbox> todo</li>",
        "<li><p><input type=\"checkbox\"> in p</p></li><li>plain</li></ul>"
    ));
    let Block::List { items, .. } = &blocks[0] else {
        panic!("{blocks:?}")
    };
    let states: Vec<_> = items.iter().map(|i| i.checked).collect();
    assert_eq!(states, vec![Some(true), Some(false), Some(false), None]);
    assert_eq!(items[0].children, vec![p(vec![t("done")])]);
    assert_eq!(items[2].children, vec![p(vec![t("in p")])]);
}

#[test]
fn hidden_code_annotations_are_omitted() {
    let html = "<pre><span hidden>01</span>a<br hidden><span style='display:none'>x</span>\
                <br><code>b<span aria-hidden='true'>!</span></code></pre>";
    assert_eq!(Parser::new().html(html).plain_text(), "a\nb");
}

#[test]
fn pre_keeps_text() {
    assert_eq!(
        doc(
            "<pre><code class=\"hljs language-rust\">fn main() {\n    <span>x</span>  &lt;y&gt;\n}\n</code></pre>"
        ),
        vec![Block::CodeBlock(CodeBlock::new(
            Some("rust".into()),
            "fn main() {\n    x  <y>\n}"
        ))]
    );
    assert_eq!(
        doc("<pre>a\n\n  b</pre>"),
        vec![Block::CodeBlock(CodeBlock::new(None, "a\n\n  b"))]
    );
}

#[test]
fn tables() {
    let blocks = doc(concat!(
        "<table><caption>Cap</caption><thead><tr><th align=\"left\">A</th>",
        "<th style=\"text-align: center\">B</th><th>C</th></tr></thead>",
        "<tbody><tr><td>1</td><td>2</td></tr><tr><td>3</td><td>4</td><td align=right>5</td><td>6</td></tr></tbody>",
        "</table>"
    ));
    assert_eq!(
        blocks,
        vec![
            p(vec![t("Cap")]),
            Block::Table(Table {
                align: vec![
                    ColumnAlign::Left,
                    ColumnAlign::Center,
                    ColumnAlign::None,
                    ColumnAlign::None
                ],
                head: vec![cell("A"), cell("B"), cell("C"), cell("")],
                rows: vec![
                    vec![cell("1"), cell("2"), cell(""), cell("")],
                    vec![cell("3"), cell("4"), cell("5"), cell("6")]
                ],
            }),
        ]
    );
}

#[test]
fn table_without_head_and_spans() {
    let blocks = doc(
        "<table><tr><td>a</td><td>b</td></tr><tr><td colspan=2 style='text-align:right'>c</td></tr></table>",
    );
    assert_eq!(
        blocks,
        vec![Block::Table(Table {
            align: vec![ColumnAlign::None, ColumnAlign::None],
            head: vec![],
            rows: vec![
                vec![cell("a"), cell("b")],
                vec![TableCell {
                    colspan: Some(2),
                    ..cell("c")
                }]
            ],
        })]
    );
}

/// A first row of `<td>` is a row, not a header (emails lay out their
/// tables so); a first row of `<th>` alone is one.
#[test]
fn table_header_is_th_only() {
    let rows = |blocks: Vec<Block>| match blocks.as_slice() {
        [Block::Table(table)] => (table.head.clone(), table.rows.clone()),
        other => panic!("not one table: {other:?}"),
    };
    let (head, body) = rows(doc(
        "<table><tr><td>Item</td><td>Amount</td></tr><tr><td>A</td><td>1</td></tr></table>",
    ));
    assert!(head.is_empty());
    assert_eq!(
        body,
        vec![
            vec![cell("Item"), cell("Amount")],
            vec![cell("A"), cell("1")]
        ]
    );

    let (head, body) = rows(doc(
        "<table><tr><th>Item</th><th>Amount</th></tr><tr><td>A</td><td>1</td></tr></table>",
    ));
    assert_eq!(head, vec![cell("Item"), cell("Amount")]);
    assert_eq!(body, vec![vec![cell("A"), cell("1")]]);

    // A row header (`<th>` then `<td>`) does not make a header row.
    let (head, body) = rows(doc(
        "<table><tr><th>Item</th><td>A</td></tr><tr><th>Total</th><td>1</td></tr></table>",
    ));
    assert!(head.is_empty());
    assert_eq!(body.len(), 2);

    // A `<thead>` is one, whatever its cells.
    let (head, body) = rows(doc(
        "<table><tbody><tr><td>A</td><td>1</td></tr></tbody><thead><tr><td>Item</td><td>Amount</td></tr></thead></table>",
    ));
    assert_eq!(head, vec![cell("Item"), cell("Amount")]);
    assert_eq!(body, vec![vec![cell("A"), cell("1")]]);
}

#[test]
fn details() {
    assert_eq!(
        doc("<details open><summary>More <b>info</b></summary><p>Body</p>text</details>"),
        vec![Block::Details {
            open: true,
            summary: vec![
                t("More "),
                Inline::Strong {
                    content: vec![t("info")]
                }
            ],
            children: vec![p(vec![t("Body")]), p(vec![t("text")])],
        }]
    );
    assert_eq!(
        doc("<details>x</details>"),
        vec![Block::Details {
            open: false,
            summary: vec![],
            children: vec![p(vec![t("x")])],
        }]
    );
}

#[test]
fn definition_lists() {
    assert_eq!(
        doc("<dl><dt>Term</dt><dd>Meaning</dd></dl>"),
        vec![
            p(vec![Inline::Strong {
                content: vec![t("Term")]
            }]),
            p(vec![t("Meaning")]),
        ]
    );
}

#[test]
fn figure() {
    assert_eq!(
        doc("<figure><img src=\"a.png\" alt=\"A\"><figcaption>Caption</figcaption></figure>"),
        vec![
            p(vec![Inline::Image(Image {
                src: "a.png".into(),
                alt: "A".into(),
                title: None,
                ..Image::default()
            })]),
            p(vec![t("Caption")]),
        ]
    );
}

#[test]
fn whole_page() {
    let blocks = doc(concat!(
        "<!DOCTYPE html><html><head><title>Title</title><style>p{}</style>",
        "<script>alert(1)</script></head><body><!-- comment --><nav hidden>menu</nav>",
        "<article><h1>Story</h1><p>Text<script>x()</script></p>",
        "<template><p>t</p></template><noscript>ns</noscript></article></body></html>"
    ));
    assert_eq!(
        blocks,
        vec![
            Block::Heading {
                level: 1,
                content: vec![t("Story")],
                anchor: Some("story".into()),
                align: ColumnAlign::None
            },
            p(vec![t("Text")]),
        ]
    );
}

#[test]
fn malformed_html() {
    assert_eq!(
        doc("<p>a<b>bold<i>both</p><p>next"),
        vec![
            p(vec![
                t("a"),
                Inline::Strong {
                    content: vec![
                        t("bold"),
                        Inline::Emphasis {
                            content: vec![t("both")]
                        }
                    ]
                }
            ]),
            p(vec![Inline::Strong {
                content: vec![Inline::Emphasis {
                    content: vec![t("next")]
                }]
            }]),
        ]
    );
    // Never panics, whatever it is given.
    for source in [
        "",
        "<",
        "</p>",
        "<table><td>x",
        "<ul><li><ul>",
        "<<>>&&;",
        "<pre>",
        "<details><summary>",
    ] {
        doc(source);
        inlines(&Parser::new(), source);
    }
    let deep = "<div><span>".repeat(5000) + "x";
    doc(&deep);
    inlines(&Parser::new(), &deep);
}

#[test]
fn tag_extensions() {
    let parser = Parser::new().extension(MarkdownExtension::tag("callout", "Callout"));
    let blocks = parse(&parser, "<Callout kind=\"tip\"><p>Use <b>it</b></p></Callout><p>See <callout kind=x>this</callout>.</p>")
        .blocks;
    assert_eq!(
        blocks,
        vec![
            Block::Custom(
                CustomNode::new("callout")
                    .with_attribute("kind", "tip")
                    .with_text("Use it")
                    .with_children(vec![p(vec![
                        t("Use "),
                        Inline::Strong {
                            content: vec![t("it")]
                        }
                    ])])
            ),
            p(vec![
                t("See "),
                Inline::Custom(
                    CustomNode::new("callout")
                        .with_attribute("kind", "x")
                        .with_text("this")
                        .with_content(vec![t("this")])
                ),
                t("."),
            ]),
        ]
    );
    // Written as JSX writes an empty element.
    let blocks = parse(&parser, "<Callout kind=\"a\" /><p>after</p>").blocks;
    assert_eq!(
        blocks,
        vec![
            Block::Custom(CustomNode::new("callout").with_attribute("kind", "a")),
            p(vec![t("after")]),
        ]
    );
}

#[test]
fn pattern_extensions() {
    let parser = Parser::new().extension(MarkdownExtension::pattern("mention", r"@(\w+)"));
    let blocks = parse(&parser, "<p>hi <b>@ann</b> <code>@not</code></p>").blocks;
    assert_eq!(
        blocks,
        vec![p(vec![
            t("hi "),
            Inline::Strong {
                content: vec![Inline::Custom(
                    CustomNode::new("mention")
                        .with_text("@ann")
                        .with_attribute("1", "ann")
                )]
            },
            t(" "),
            Inline::Code {
                code: "@not".into()
            },
        ])]
    );
}

#[test]
fn math() {
    assert_eq!(
        doc(concat!(
            "<p>Area <span class=\"katex\"><math><semantics><mi>r</mi>",
            "<annotation encoding=\"application/x-tex\">\\pi r^2</annotation></semantics></math>",
            "<span class=\"katex-html\" aria-hidden=\"true\">πr2</span></span></p>"
        )),
        vec![p(vec![
            t("Area "),
            Inline::Math {
                tex: "\\pi r^2".into()
            }
        ])]
    );

    // Other common TeX/LaTeX MIME types (with optional parameters and casing).
    for (encoding, tex) in [
        ("application/x-latex", "a^2 + b^2 = c^2"),
        ("text/x-tex; charset=utf-8", "\\alpha + \\beta"),
        ("TEXT/X-LATEX", "\\sum_i x_i"),
    ] {
        assert_eq!(
            doc(&format!(
                "<p><math><semantics><mi>x</mi><annotation encoding=\"{encoding}\">{tex}</annotation></semantics></math></p>"
            )),
            vec![p(vec![Inline::Math { tex: tex.into() }])],
            "inline encoding: {encoding}"
        );
        assert_eq!(
            doc(&format!(
                "<math display=\"block\"><semantics><mi>x</mi><annotation encoding=\"{encoding}\">{tex}</annotation></semantics></math>"
            )),
            vec![Block::Math {
                tex: tex.into(),
                source: Vec::new()
            }],
            "block encoding: {encoding}"
        );
    }

    // LaTeXML (`class="ltx_Math"`) `alttext` fallback.
    assert_eq!(
        doc(
            "<math class=\"ltx_Math\" display=\"block\" alttext=\"  x^2 + y^2 = z^2  \"><mrow><msup><mi>x</mi><mn>2</mn></msup></mrow></math>"
        ),
        vec![Block::Math {
            tex: "x^2 + y^2 = z^2".into(),
            source: Vec::new(),
        }]
    );

    // Ordinary MathML `alttext` (accessible prose without `ltx_Math`) keeps the formula's text.
    assert_eq!(
        doc(concat!(
            "<p><math alttext=\"x squared plus 5% of y\">",
            "<mrow><msup><mi>x</mi><mn>2</mn></msup><mo>+</mo><mn>5</mn><mo>%</mo><mtext> of </mtext><mi>y</mi></mrow>",
            "</math></p>"
        )),
        vec![p(vec![t("x2+5% of y")])]
    );
    assert_eq!(
        doc(
            "<math display=\"block\" alttext=\"Equation 3\"><mrow><mi>E</mi><mo>=</mo><mi>m</mi><msup><mi>c</mi><mn>2</mn></msup></mrow></math>"
        ),
        vec![p(vec![t("E=mc2")])]
    );
    assert_eq!(
        doc(concat!(
            "<p><math alttext=\"x plus y\"><semantics>",
            "<mrow><mi>x</mi><mo>+</mo><mi>y</mi></mrow>",
            "<annotation encoding=\"application/x-tex\">   </annotation>",
            "</semantics></math></p>"
        )),
        vec![p(vec![t("x+y")])]
    );

    // Non-empty TeX annotation takes precedence over `alttext`.
    assert_eq!(
        doc(concat!(
            "<p><math class=\"ltx_Math\" alttext=\"fallback\"><semantics><mi>x</mi>",
            "<annotation encoding=\"application/x-latex\">\\frac{1}{2}</annotation>",
            "</semantics></math></p>"
        )),
        vec![p(vec![Inline::Math {
            tex: "\\frac{1}{2}".into()
        }])]
    );

    // Empty / whitespace annotations are skipped rather than emitting empty math.
    assert_eq!(
        doc(concat!(
            "<p><math class=\"ltx_Math ltx_eqn_inline\" alttext=\"a + b\"><semantics><mi>x</mi>",
            "<annotation encoding=\"application/x-tex\">   </annotation>",
            "</semantics></math></p>"
        )),
        vec![p(vec![Inline::Math {
            tex: "a + b".into()
        }])]
    );
    assert_eq!(
        doc(concat!(
            "<p><math><semantics><mi>r</mi>",
            "<annotation encoding=\"application/x-tex\">   </annotation>",
            "<annotation encoding=\"text/x-latex\">E = mc^2</annotation>",
            "</semantics></math></p>"
        )),
        vec![p(vec![Inline::Math {
            tex: "E = mc^2".into()
        }])]
    );
    assert_eq!(
        doc(concat!(
            "<p><math class=\"ltx_Math\" alttext=\"   \"><semantics><mi>r</mi>",
            "<annotation encoding=\"application/x-tex\">   </annotation>",
            "</semantics></math></p>"
        )),
        vec![p(vec![t("r")])]
    );
}

#[test]
fn fragments() {
    let parser = Parser::new();
    assert_eq!(
        inlines(&parser, "<b>x</b>"),
        vec![Inline::Strong {
            content: vec![t("x")]
        }]
    );
    assert_eq!(inlines(&parser, "<br>"), vec![Inline::Break]);
    assert_eq!(
        inlines(&parser, " <sup>2</sup> "),
        vec![
            t(" "),
            Inline::Superscript {
                content: vec![t("2")]
            },
            t(" ")
        ]
    );
    assert_eq!(
        inlines(&parser, "<p>a</p><p>b</p>"),
        vec![t("a"), Inline::Break, t("b")]
    );
    assert_eq!(
        blocks(&parser, "<div>\n<p>x</p>\n</div>"),
        vec![p(vec![t("x")])]
    );
}

/// An image of `src` sized `width` × `height`.
fn sized(src: &str, width: Option<ImageLength>, height: Option<ImageLength>) -> Inline {
    Inline::Image(Image {
        width,
        height,
        ..Image::new(src)
    })
}

fn pt(points: f32) -> Option<ImageLength> {
    Some(ImageLength::Points(nsh_core::geometry::Points(points)))
}

fn pct(fraction: f32) -> Option<ImageLength> {
    Some(ImageLength::Fraction(nsh_core::geometry::Percentage(
        fraction,
    )))
}

#[test]
fn image_lengths_parse_as_gpui_kit_reads_them() {
    // gpui-kit's `test_value_to_length`.
    assert_eq!(ImageLength::parse("100px"), pt(100.0));
    assert_eq!(ImageLength::parse("100%"), pct(1.0));
    assert_eq!(ImageLength::parse("56%"), pct(0.56));
    assert_eq!(ImageLength::parse("240"), pt(240.0));
    assert_eq!(ImageLength::parse(" 32 px "), pt(32.0));
    assert_eq!(ImageLength::parse("12.5"), pt(12.5));
    for bad in ["", "auto", "2em", "-4", "px", "%", "NaN", "inf"] {
        assert_eq!(ImageLength::parse(bad), None, "{bad}");
    }
}

#[test]
fn images_keep_their_size() {
    // gpui-kit's `test_image`: attributes, then the style's.
    assert_eq!(
        doc(
            r#"<img src="https://example.com/image.png" alt="Example" width="100" height="200" title="Example Image" />"#
        ),
        vec![p(vec![Inline::Image(Image {
            alt: "Example".into(),
            title: Some("Example Image".into()),
            width: pt(100.0),
            height: pt(200.0),
            ..Image::new("https://example.com/image.png")
        })])]
    );
    assert_eq!(
        doc(r#"<img src="a.png" style="width: 80%" />"#),
        vec![p(vec![sized("a.png", pct(0.8), None)])]
    );
    assert_eq!(
        doc(r#"<img src="a.png" style="width:120px;height:40px">"#),
        vec![p(vec![sized("a.png", pt(120.0), pt(40.0))])]
    );
    // An attribute wins over the style; each side is read on its own.
    assert_eq!(
        doc(r#"<img src="a.png" width="10" style="width: 50px; height: 20px">"#),
        vec![p(vec![sized("a.png", pt(10.0), pt(20.0))])]
    );
    // What is not a length is no size.
    assert_eq!(
        doc(r#"<img src="a.png" width="auto" height="2em">"#),
        vec![p(vec![sized("a.png", None, None)])]
    );
    // `data:` URLs are sources as any other.
    assert_eq!(
        doc(r#"<img src="data:image/png;base64,iVBORw0KGgo=" width="16">"#),
        vec![p(vec![sized(
            "data:image/png;base64,iVBORw0KGgo=",
            pt(16.0),
            None
        )])]
    );
}

#[test]
fn images_in_text_and_links() {
    // gpui-kit's fixture: avatars inside a sentence stay in its flow.
    assert_eq!(
        doc(
            r#"<p>Avatars <img src="a.png" alt="A" width="32" height="32" /> and <img src="b.png" width="32" height="32"> here.</p>"#
        ),
        vec![p(vec![
            t("Avatars "),
            Inline::Image(Image {
                alt: "A".into(),
                width: pt(32.0),
                height: pt(32.0),
                ..Image::new("a.png")
            }),
            t(" and "),
            sized("b.png", pt(32.0), pt(32.0)),
            t(" here."),
        ])]
    );
    // A linked image: the link holds it (a press on it is the link's).
    assert_eq!(
        doc(r#"<a href="https://x.y"><img src="a.png" width="20"></a>"#),
        vec![p(vec![Inline::Link {
            url: "https://x.y".into(),
            title: None,
            content: vec![sized("a.png", pt(20.0), None)],
        }])]
    );
}

#[test]
fn mark_colors() {
    // gpui-kit's `test_mark`: `color` first, then the style's background.
    let marks = |html: &str| -> Vec<Option<String>> {
        let blocks = doc(html);
        let Some(Block::Paragraph { content, .. }) = blocks.first() else {
            panic!("{blocks:?}");
        };
        content
            .iter()
            .filter_map(|i| match i {
                Inline::Highlight { color, .. } => Some(color.clone()),
                _ => None,
            })
            .collect()
    };
    assert_eq!(marks("<p>Hello <mark>world</mark></p>"), vec![None]);
    assert_eq!(
        marks(
            r#"<p><mark color="blue">blue</mark> and <mark style="background-color: #336699">hex</mark></p>"#
        ),
        vec![Some("#3b82f6".into()), Some("#336699".into())]
    );
    assert_eq!(
        marks(r##"<p><mark color="#abc" style="background-color: red">a</mark></p>"##),
        vec![Some("#abc".into())]
    );
    // CSS colors in the style, as CSS means them; the rest is no color.
    assert_eq!(
        marks(
            r#"<p><mark style="background-color: rgb(1 2 3)">a</mark><mark color="nope">b</mark></p>"#
        ),
        vec![Some("rgb(1 2 3)".into()), None]
    );
}

#[test]
fn text_colors() {
    let colored = |color: &str, content: Vec<Inline>| Inline::TextStyle {
        content,
        color: Some(color.into()),
    };
    // A span's style, as written; whitespace collapses around it as around
    // other formatting.
    assert_eq!(
        doc(r##"<p>a <span style="font-weight: bold; color: #e54545"> b </span> c</p>"##),
        vec![p(vec![t("a "), colored("#e54545", vec![t("b")]), t(" c")])]
    );
    // A font's attribute, its style ranking first; formatting inside keeps
    // the color around it.
    assert_eq!(
        doc(
            r#"<p><font color="red">r</font><font color="red" style="color: rgb(0 0 255)"><b>b</b> c</font></p>"#
        ),
        vec![p(vec![
            colored("red", vec![t("r")]),
            colored(
                "rgb(0 0 255)",
                vec![
                    Inline::Strong {
                        content: vec![t("b")]
                    },
                    t(" c")
                ]
            )
        ])]
    );
    // No color, none CSS reads, one that would hide the text, a span's
    // `color` attribute (only a font has one): the content alone.
    assert_eq!(
        doc(
            r#"<p><span>a</span> <span style="color: nope">b</span> <span style="color: transparent">c</span> <span color="red">d</span> <font style="color: inherit">e</font></p>"#
        ),
        vec![p(vec![t("a b c d e")])]
    );
    // A span an extension names is the extension's, its style an
    // attribute.
    let parser = Parser::new().extension(MarkdownExtension::tag("span", "span"));
    let blocks = parse(&parser, r#"<p>x <span style="color: red">y</span></p>"#).blocks;
    let Some(Block::Paragraph { content, .. }) = blocks.first() else {
        panic!("{blocks:?}");
    };
    assert!(matches!(&content[1], Inline::Custom(node) if node.name == "span"));
}

/// The text and alignment of each paragraph and heading in `blocks`.
fn aligns(blocks: &[Block]) -> Vec<(String, ColumnAlign)> {
    let mut out = Vec::new();
    for block in blocks {
        match block {
            Block::Paragraph { align, .. } | Block::Heading { align, .. } => {
                out.push((block.plain_text(), *align))
            }
            Block::Blockquote { children, .. } => out.extend(aligns(children)),
            _ => {}
        }
    }
    out
}

#[test]
fn blocks_align_as_their_align_attribute_says() {
    let a = |s: &str, align| (s.to_owned(), align);
    assert_eq!(
        aligns(&doc(concat!(
            "<p align=\"center\">Centered</p>",
            "<h1 align=\"right\">Right</h1>",
            "<div align=\"center\"><p>Inner</p><h2>Title</h2>",
            "<p align=\"left\">Own</p><blockquote>Quoted</blockquote></div>",
            "<div style=\"text-align: right\">Styled</div>",
            "<center>Old</center>",
            "<p align=\"justify\">Ignored</p>",
            "<p>Plain</p>",
        ))),
        vec![
            a("Centered", ColumnAlign::Center),
            a("Right", ColumnAlign::Right),
            a("Inner", ColumnAlign::Center),
            a("Title", ColumnAlign::Center),
            a("Own", ColumnAlign::Left),
            a("Quoted", ColumnAlign::Center),
            a("Styled", ColumnAlign::Right),
            a("Old", ColumnAlign::Center),
            a("Ignored", ColumnAlign::None),
            a("Plain", ColumnAlign::None),
        ]
    );
}

#[test]
fn an_aligned_paragraph_serializes_its_alignment() {
    let json = serde_json::to_value(doc("<p align=\"center\">A</p><p>B</p>")).unwrap();
    assert_eq!(json[0]["align"], "center");
    assert!(json[1].get("align").is_none());
}

/// One wide row does not fill every other with as many empty cells: a row
/// that misses many stays short, and all that is written is kept.
#[test]
fn a_very_wide_row_leaves_the_others_short() {
    let cells = |source: &str| -> Vec<Vec<usize>> {
        let [Block::Table(t)] = &doc(source)[..] else {
            panic!("one table");
        };
        t.rows
            .iter()
            .map(|row| row.iter().map(TableCell::span).collect())
            .collect()
    };
    let table = |wide: usize| {
        let wide = "<td colspan=\"64\"></td>".repeat(wide);
        format!("<table><tr>{wide}</tr><tr><td>a</td><td>b</td></tr></table>")
    };
    assert_eq!(cells(&table(1)), [vec![64], vec![1; 64]]);
    assert_eq!(cells(&table(2)), [vec![64, 64], vec![1, 1]]);
    // 6,400 columns in 5,000 rows, from 100 KB.
    let wide = "<td colspan=\"64\"></td>".repeat(100);
    let rows = "<tr><td>a</td></tr>".repeat(5_000);
    let read = cells(&format!("<table><tr>{wide}</tr>{rows}</table>"));
    assert_eq!(read.iter().map(Vec::len).sum::<usize>(), 5_100);
}

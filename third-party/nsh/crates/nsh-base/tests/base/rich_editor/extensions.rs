//! Extensions (Tiptap's layer) on the state alone: the starter kit as
//! extensions makes the starter editor, `configure` leaves parts out and
//! configures them, an app's extension adds a type, a shortcut and a
//! command, priority orders keymaps, `extend` replaces parts, and
//! `Mod-Shift-b` quotes while `Mod-b` bolds.

use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

use nsh_base::rich_editor::{
    commands::{CommandFactory, command, tiptap},
    extensions::{Extension, ExtensionManager, kit, starter},
    formats::{DocFormat, DomParser, JsonFormat, MarkdownFormat, ParseOptions, doc_to_html},
    model::{Fragment, MarkSpec, Node, NodeSpec, ParseRule, Schema},
    state::{EditorState, EditorStateConfig, KeyEvent, TextSelection},
};
use serde_json::{Value, json};

/// An editor state of `manager`'s schema and plugins, holding a paragraph
/// of `text` with `from..to` selected.
fn state(manager: &ExtensionManager, text: &str, from: usize, to: usize) -> EditorState {
    let schema = manager.schema().clone();
    let doc = schema
        .node_from_json(&json!({"type": "doc", "content": [
            {"type": "paragraph", "content": [{"type": "text", "text": text}]}
        ]}))
        .unwrap();
    let state = EditorState::create(
        EditorStateConfig::new(schema)
            .doc(doc)
            .plugins(manager.plugins()),
    )
    .unwrap();
    let mut tr = state.tr();
    tr.set_selection(TextSelection::create(state.doc(), from, Some(to)));
    state.apply(tr).unwrap()
}

/// A press of `key` with Ctrl as the platform's command key (and Shift
/// when `shift`), as the editor's plugins take it: the state after, or
/// `None` when no plugin handled it.
fn press(state: &EditorState, key: &str, shift: bool, alt: bool) -> Option<EditorState> {
    let mut event = KeyEvent::new(key);
    event.mod_key = true;
    event.ctrl = true;
    event.shift = shift;
    event.alt = alt;
    let mut out = None;
    let handled = state.plugins().iter().any(|plugin| {
        plugin.handle_key_down(state, &event, &mut |tr| {
            out = Some(tr);
        })
    });
    handled.then(|| match out {
        Some(tr) => state.apply(tr).unwrap(),
        None => state.clone(),
    })
}

fn starter_manager() -> ExtensionManager {
    ExtensionManager::with_core(vec![kit::starter_kit()]).unwrap()
}

#[test]
fn the_starter_kit_makes_the_starter_editor() {
    let manager = starter_manager();
    let names = |schema: &nsh_base::rich_editor::model::Schema| {
        let mut names: Vec<String> = schema
            .node_types()
            .iter()
            .map(|t| t.name().to_owned())
            .collect();
        names.extend(schema.mark_types().iter().map(|t| t.name().to_owned()));
        names
    };
    assert_eq!(names(manager.schema()), names(&starter::schema()));
    for command in [
        "toggleBold",
        "toggleHeading",
        "toggleBulletList",
        "toggleCodeBlock",
        "setTextAlign",
        "setHardBreak",
        "setLink",
    ] {
        assert!(manager.commands().contains(command), "{command}");
    }
    // As many plugins as `starter::plugins` makes.
    assert_eq!(
        manager.plugins().len(),
        starter::plugins(manager.schema()).len()
    );
}

#[test]
fn mod_shift_b_quotes_and_mod_b_bolds() {
    let manager = starter_manager();
    let quoted = press(&state(&manager, "Hello", 1, 6), "B", true, false).unwrap();
    assert_eq!(quoted.doc().child(0).ty().name(), "blockquote");
    assert!(quoted.doc().child(0).child(0).child(0).marks().is_empty());
    // Some platforms report the key lowercase with Shift held.
    let quoted = press(&state(&manager, "Hello", 1, 6), "b", true, false).unwrap();
    assert_eq!(quoted.doc().child(0).ty().name(), "blockquote");
    let bold = press(&state(&manager, "Hello", 1, 6), "b", false, false).unwrap();
    assert_eq!(bold.doc().child(0).ty().name(), "paragraph");
    assert_eq!(bold.doc().child(0).child(0).marks()[0].ty().name(), "bold");
}

#[test]
fn configure_leaves_out_and_configures() {
    let kit = kit::starter_kit().configure(json!({
        "bold": false,
        "heading": { "levels": [1, 2] },
    }));
    let manager = ExtensionManager::with_core(vec![kit]).unwrap();
    assert!(manager.schema().mark_type("bold").is_none());
    let state = state(&manager, "Title", 1, 1);
    let run = |name: &str, args: Value| {
        let command = manager
            .commands()
            .make(name, &args, manager.schema())
            .unwrap();
        let mut out = None;
        command(&state, Some(&mut |tr| out = Some(tr))).then(|| state.apply(out.unwrap()).unwrap())
    };
    assert!(run("toggleHeading", json!({"level": 3})).is_none());
    let heading = run("toggleHeading", json!({"level": 2})).unwrap();
    assert_eq!(heading.doc().child(0).ty().name(), "heading");
    assert_eq!(heading.doc().child(0).attrs()["level"], json!(2));
    // Mod-Alt-3 is no shortcut either.
    assert!(
        press(&state, "3", false, true).is_none_or(|s| s.doc().child(0).ty().name() != "heading")
    );
}

/// An app's extension: a `shout` mark, `Mod-Alt-s` toggling it, and a
/// `toggleShout` command.
fn shout() -> Extension {
    Extension::mark("shout", |_| {
        let mut spec = MarkSpec::default();
        spec.parse_dom = vec![ParseRule::tag("strong.shout")];
        spec
    })
    .add_keyboard_shortcuts(|cx| {
        let ty = cx.schema.mark_type("shout").unwrap();
        vec![(
            "Mod-Alt-s".into(),
            tiptap::toggle_mark(ty, Default::default(), false),
        )]
    })
    .add_commands(|_| {
        let factory: CommandFactory = Arc::new(|_, schema| {
            let ty = schema.mark_type("shout").ok_or("no shout")?;
            Ok(tiptap::toggle_mark(ty, Default::default(), false))
        });
        vec![("toggleShout".into(), factory)]
    })
}

#[test]
fn an_apps_extension_adds_a_type_a_shortcut_and_a_command() {
    let manager = ExtensionManager::with_core(vec![kit::starter_kit(), shout()]).unwrap();
    assert!(manager.schema().mark_type("shout").is_some());
    let shouted = press(&state(&manager, "Hey", 1, 4), "s", false, true).unwrap();
    assert_eq!(
        shouted.doc().child(0).child(0).marks()[0].ty().name(),
        "shout"
    );
    assert!(manager.commands().contains("toggleShout"));
}

#[test]
fn priority_and_order_decide_which_binding_runs_first() {
    let runs = Arc::new(AtomicUsize::new(0));
    let bind = |name: &'static str, n: usize| {
        let runs = runs.clone();
        Extension::new(name).add_keyboard_shortcuts(move |_| {
            let runs = runs.clone();
            vec![(
                "Mod-k".into(),
                command(move |_, _| {
                    runs.fetch_add(n, Ordering::Relaxed);
                    true
                }),
            )]
        })
    };
    // A later extension binds before an earlier one of its priority.
    let manager =
        ExtensionManager::with_core(vec![kit::starter_kit(), bind("one", 1), bind("two", 10)])
            .unwrap();
    press(&state(&manager, "a", 1, 1), "k", false, false).unwrap();
    assert_eq!(runs.swap(0, Ordering::Relaxed), 10);
    // A higher priority binds first wherever it is.
    let manager = ExtensionManager::with_core(vec![
        kit::starter_kit(),
        bind("one", 1).with_priority(1000),
        bind("two", 10),
    ])
    .unwrap();
    press(&state(&manager, "a", 1, 1), "k", false, false).unwrap();
    assert_eq!(runs.swap(0, Ordering::Relaxed), 1);
}

#[test]
fn extend_replaces_parts() {
    let bold = kit::bold().extend().add_keyboard_shortcuts(|cx| {
        let ty = cx.schema.mark_type("bold").unwrap();
        vec![(
            "Mod-Alt-b".into(),
            tiptap::toggle_mark(ty, Default::default(), false),
        )]
    });
    let manager = ExtensionManager::with_core(vec![
        kit::starter_kit().configure(json!({ "bold": false })),
        bold,
    ])
    .unwrap();
    let start = state(&manager, "Hello", 1, 6);
    assert!(press(&start, "b", false, false).is_none());
    let bold = press(&start, "b", false, true).unwrap();
    assert_eq!(bold.doc().child(0).child(0).marks()[0].ty().name(), "bold");
    // Its commands stay.
    assert!(manager.commands().contains("toggleBold"));
}

#[test]
fn duplicate_extensions_are_refused() {
    assert!(ExtensionManager::with_core(vec![kit::starter_kit(), kit::bold()]).is_err());
}

/// The starter kit, whose images are blocks.
fn block_images() -> ExtensionManager {
    ExtensionManager::with_core(vec![kit::starter_kit()]).unwrap()
}

/// The starter kit with images in the text.
fn inline_images() -> ExtensionManager {
    ExtensionManager::with_core(vec![
        kit::starter_kit().configure(json!({ "image": { "inline": true } })),
    ])
    .unwrap()
}

fn read_html(manager: &ExtensionManager, html: &str) -> Node {
    let doc = DomParser::from_schema(manager.schema()).parse(html, &ParseOptions::default());
    doc.check().unwrap();
    doc
}

#[test]
fn images_are_blocks_unless_configured_inline() {
    let html = r#"<p>a</p><img src="a.png"><p>b</p>"#;
    assert_eq!(doc_to_html(&read_html(&block_images(), html)), html);
    assert_eq!(
        doc_to_html(&read_html(&inline_images(), html)),
        r#"<p>a</p><p><img src="a.png"></p><p>b</p>"#
    );
}

/// Documents saved while images were inline, as JSON and as HTML, read with
/// images that are blocks.
#[test]
fn documents_saved_with_inline_images_read_as_blocks() {
    let (inline, block) = (inline_images(), block_images());
    let img = r#"<img src="a.png">"#;
    for (saved, expected) in [
        (
            format!("<p>a {img} b</p>"),
            format!("<p>a</p>{img}<p>b</p>"),
        ),
        (format!("<p>{img}</p>"), img.to_owned()),
        (format!("<p>{img}{img}</p>"), format!("{img}{img}")),
        (format!("<h2>{img}</h2>"), img.to_owned()),
        (format!("<p></p><p>{img}</p>"), format!("<p></p>{img}")),
        (
            format!("<p><a href=\"https://a.com\">{img}</a></p>"),
            img.to_owned(),
        ),
        (
            format!("<blockquote><p>{img}</p></blockquote>"),
            format!("<blockquote>{img}</blockquote>"),
        ),
        // The line breaks beside an image go.
        (
            format!("<p>a<br>{img}<br>b</p>"),
            format!("<p>a</p>{img}<p>b</p>"),
        ),
        (format!("<p>{img}<br>{img}</p>"), format!("{img}{img}")),
        // An item starts with a paragraph.
        (
            format!("<ul><li><p>{img}</p></li><li><p>b</p><p>{img}</p></li></ul>"),
            format!("<ul><li><p></p>{img}</li><li><p>b</p>{img}</li></ul>"),
        ),
    ] {
        let old = read_html(&inline, &saved);
        assert_eq!(doc_to_html(&old), saved);
        assert_eq!(doc_to_html(&read_html(&block, &saved)), expected, "HTML");
        let json = old.to_json();
        let doc = block.schema().node_from_json(&json).unwrap();
        doc.check().unwrap();
        assert_eq!(doc_to_html(&doc), expected, "JSON of {saved}");
        let doc = JsonFormat::default()
            .parse(block.schema(), &json.to_string())
            .unwrap();
        assert_eq!(doc_to_html(&doc), expected);
        // Where images are in the text it reads as it is.
        assert_eq!(inline.schema().node_from_json(&json).unwrap(), old);
    }
    // The pieces keep the paragraph's attributes.
    let json = json!({"type": "doc", "content": [
        {"type": "paragraph", "attrs": {"textAlign": "center"}, "content": [
            {"type": "text", "text": "a"},
            {"type": "image", "attrs": {"src": "a.png"}},
            {"type": "text", "text": "b"},
        ]},
    ]});
    let doc = block.schema().node_from_json(&json).unwrap();
    for i in [0, 2] {
        assert_eq!(
            doc.child(i).attrs().get("textAlign"),
            Some(&json!("center"))
        );
    }
}

/// A `details` has one summary, so an image in it cannot split it: it
/// starts what the `details` hides.
#[test]
fn an_image_saved_in_a_details_summary_starts_its_content() {
    let with_details = |inline: bool| {
        ExtensionManager::with_core(vec![
            kit::starter_kit().configure(json!({ "image": { "inline": inline } })),
            kit::details_kit(),
        ])
        .unwrap()
    };
    let (inline, block) = (with_details(true), with_details(false));
    let img = r#"<img src="a.png">"#;
    let saved = |summary: &str, content: &str| {
        format!("<details><summary>{summary}</summary><div>{content}</div></details><p>z</p>")
    };
    for (old, new) in [
        (
            saved(&format!("a{img}"), "<p>b</p>"),
            saved("a", &format!("{img}<p>b</p>")),
        ),
        (
            saved(&format!("{img}a{img}"), &format!("<p>{img}b</p>")),
            saved("a", &format!("{img}{img}{img}<p>b</p>")),
        ),
        // A fold in a fold.
        (
            saved("a", &saved(&format!("{img}b"), "<p></p>")),
            saved("a", &saved("b", &format!("{img}<p></p>"))),
        ),
    ] {
        let doc = read_html(&inline, &old);
        assert_eq!(doc_to_html(&doc), old);
        let json = doc.to_json().to_string();
        let doc = JsonFormat::default().parse(block.schema(), &json).unwrap();
        assert_eq!(doc_to_html(&doc), new);
    }
}

/// Only the title is kept whole where a document has one title: the images of
/// its paragraphs stay where they are.
#[test]
fn an_image_saved_in_a_title_goes_after_it() {
    let mut spec = ExtensionManager::schema_spec(block_images().extensions());
    for (name, node) in &mut spec.nodes {
        if name == "doc" {
            node.content = Some("title block*".into());
        }
    }
    let mut title = NodeSpec::default();
    title.content = Some("inline*".into());
    spec.nodes.push(("title".into(), title));
    let schema = Schema::new(spec).unwrap();
    let image = json!({"type": "image", "attrs": {"src": "a.png"}});
    let text = |text: &str| json!({"type": "text", "text": text});
    let doc = schema
        .node_from_json(&json!({"type": "doc", "content": [
            {"type": "title", "content": [text("a"), image, text("b")]},
            {"type": "paragraph", "content": [text("c"), image, text("d")]},
        ]}))
        .unwrap();
    doc.check().unwrap();
    let names: Vec<_> = doc.content().iter().map(|n| n.ty().name()).collect();
    assert_eq!(names, ["title", "image", "paragraph", "image", "paragraph"]);
    assert_eq!(doc.child(0).text_content(), "ab");
}

/// JSON or HTML with an image in the text is inserted as the blocks it reads
/// as; JSON alone, in an array or as a document.
#[test]
fn content_with_an_image_in_the_text_is_inserted_split() {
    let paragraph = json!({"type": "paragraph", "content": [
        {"type": "text", "text": "x "},
        {"type": "image", "attrs": {"src": "a.png"}},
        {"type": "text", "text": " y"},
    ]});
    let kept = r#"<p>x <img src="a.png"> y</p>"#;
    for (content, kept) in [
        (paragraph.clone(), kept),
        (json!([paragraph]), kept),
        (json!({"type": "doc", "content": [paragraph]}), kept),
        (
            json!(r#"<div>x<img src="a.png"><br>y</div>"#),
            r#"<p>x<img src="a.png"><br>y</p>"#,
        ),
    ] {
        for (manager, expected) in [
            (block_images(), r#"<p>x</p><img src="a.png"><p>y</p>"#),
            (inline_images(), kept),
        ] {
            let state = state(&manager, "ab", 1, 1);
            let args = json!({ "position": 4, "content": content });
            let insert = (manager.commands())
                .make("insertContentAt", &args, manager.schema())
                .unwrap();
            let mut out = None;
            assert!(insert(&state, Some(&mut |tr| out = Some(tr))), "{content}");
            let doc = state.apply(out.unwrap()).unwrap().doc().clone();
            assert_eq!(doc_to_html(&doc), format!("<p>ab</p>{expected}"));
        }
    }
}

/// A saved state's positions are those of its document as it was: once that
/// is split, the state starts anew.
#[test]
fn a_state_saved_with_inline_images_starts_with_its_document() {
    let old = state(&inline_images(), "ab", 3, 3);
    let mut tr = old.tr();
    let image = old
        .schema()
        .node(
            "image",
            Some([("src".into(), json!("a.png"))].into()),
            Fragment::empty(),
            vec![],
        )
        .unwrap();
    tr.replace_with(2, 2, Fragment::from(image)).unwrap();
    let json = old.apply(tr).unwrap().to_json();
    let config = EditorStateConfig::new(block_images().schema().clone());
    let new = EditorState::from_json(config, &json).unwrap();
    new.doc().check().unwrap();
    assert_eq!(
        doc_to_html(new.doc()),
        r#"<p>a</p><img src="a.png"><p>b</p>"#
    );
    assert_eq!(new.selection().from(), 1);
}

#[test]
fn a_block_image_is_inserted_between_the_blocks() {
    let manager = block_images();
    let state = state(&manager, "ab", 2, 2);
    let set_image = manager
        .commands()
        .make("setImage", &json!({ "src": "a.png" }), manager.schema())
        .unwrap();
    let mut out = None;
    assert!(set_image(&state, Some(&mut |tr| out = Some(tr))));
    let state = state.apply(out.unwrap()).unwrap();
    state.doc().check().unwrap();
    assert_eq!(
        doc_to_html(state.doc()),
        r#"<p>a</p><img src="a.png"><p>b</p>"#
    );
}

#[test]
fn markdown_reads_and_writes_block_images() {
    let manager = block_images();
    let format = MarkdownFormat::default();
    let read = |text: &str| {
        let doc = format.parse(manager.schema(), text).unwrap();
        doc.check().unwrap();
        doc
    };
    let doc = read("one ![x](a.png) two\n\n![y](b.png \"t\")");
    assert_eq!(
        doc_to_html(&doc),
        concat!(
            r#"<p>one</p><img src="a.png" alt="x"><p>two</p>"#,
            r#"<img src="b.png" alt="y" title="t">"#
        )
    );
    let written = format.serialize(&doc).unwrap();
    assert_eq!(
        written.trim_end(),
        "one\n\n![x](a.png)\n\ntwo\n\n![y](b.png \"t\")"
    );
    assert_eq!(read(&written), doc);
    // In a heading, a list item (which starts with a paragraph), a quote
    // and a link, whose mark a block does not take.
    for text in [
        "# Title ![x](a.png)",
        "- ![x](a.png)",
        "> ![x](a.png)",
        "[![x](a.png)](https://a.com)",
    ] {
        assert!(doc_to_html(&read(text)).contains(r#"<img src="a.png" alt="x">"#));
    }
}

/// What splitting a textblock at an image leaves reads back as it was
/// written: no piece ends in a hard break, and a task keeps its checkbox.
#[test]
fn markdown_beside_a_block_image_reads_back() {
    let manager = block_images();
    let format = MarkdownFormat::default();
    let read = |text: &str| {
        let doc = format.parse(manager.schema(), text).unwrap();
        doc.check().unwrap();
        doc
    };
    let x = r#"<img src="a.png" alt="x">"#;
    let y = r#"<img src="b.png" alt="y">"#;
    for (text, html, markdown) in [
        (
            "Caption:  \n![x](a.png)",
            format!("<p>Caption:</p>{x}"),
            "Caption:\n\n![x](a.png)",
        ),
        (
            "![x](a.png)\\\nafter",
            format!("{x}<p>after</p>"),
            "![x](a.png)\n\nafter",
        ),
        (
            "**bold  \n![x](a.png)**",
            format!("<p><strong>bold</strong></p>{x}"),
            "**bold**\n\n![x](a.png)",
        ),
        (
            "![x](a.png)  \n![y](b.png)",
            format!("{x}{y}"),
            "![x](a.png)\n\n![y](b.png)",
        ),
    ] {
        let doc = read(text);
        assert_eq!(doc_to_html(&doc), html, "{text:?}");
        let written = format.serialize(&doc).unwrap();
        assert_eq!(written.trim_end(), markdown, "{text:?}");
        assert_eq!(read(&written), doc, "{text:?}");
    }
    for (text, checked) in [
        ("- [ ] ![x](a.png)", false),
        ("- [x] ![x](a.png) after", true),
        ("- [x] ![x](a.png)\n- [ ] next", true),
        ("- [ ] ![x](a.png)  \n  ![y](b.png)", false),
    ] {
        let doc = read(text);
        let written = format.serialize(&doc).unwrap();
        let again = read(&written);
        assert_eq!(again, doc, "{text:?} written as {written:?}");
        let list = again.child(0);
        assert_eq!(list.ty().name(), "taskList", "{text:?}");
        assert_eq!(
            list.child(0).attrs().get("checked"),
            Some(&json!(checked)),
            "{text:?}"
        );
    }
    // A plain item keeps the image on the line under its marker.
    let doc = read("- ![x](a.png)\n- next");
    assert_eq!(read(&format.serialize(&doc).unwrap()), doc);
}

#[test]
fn markdown_reads_a_block_image_in_a_table_cell() {
    let manager = ExtensionManager::with_core(vec![kit::starter_kit(), kit::table_kit()]).unwrap();
    let doc = MarkdownFormat::default()
        .parse(manager.schema(), "| h |\n| --- |\n| ![x](a.png) |")
        .unwrap();
    doc.check().unwrap();
    assert!(doc_to_html(&doc).contains(r#"<img src="a.png" alt="x">"#));
}

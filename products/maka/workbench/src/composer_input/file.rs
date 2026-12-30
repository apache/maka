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

//! File text uses the same Markdown presentation as the composer, with ordinary document keys.
use nsh_base::text_view::{
    MarkdownOptions, PartStyle, TextViewLinkPressEvent, TextViewStyles, text_view,
};
use nsh_core::{PropertyValue, StyleKey, element::Style};
use serde_json::Value;

use super::*;

#[derive(Clone, Copy, Debug, PartialEq, Props)]
pub(crate) struct MarkdownFileEditorProps {
    pub initial_value: Prop<String>,
    #[prop(default)]
    pub initial_scroll_y: Prop<f64>,
    pub link_color: Prop<Color>,
    pub accessibility_label: Prop<String>,
    pub styles: Prop<RichEditorStyles>,
    #[prop(default)]
    pub preview_styles: Prop<TextViewStyles>,
    pub render_diagram: Prop<Option<Renderer<String>>>,
}

#[derive(Clone, Debug, PartialEq, Event)]
pub(crate) enum MarkdownFileEditorEvent {
    #[args(value)]
    Change(String),
    #[args(y)]
    Scroll(f64),
    Save,
    Find,
}

struct FileText(Scope<MarkdownFileEditorEvent>);
impl PluginSpec for FileText {
    fn handle_key_down(
        &self,
        state: &EditorState,
        event: &KeyEvent,
        dispatch: &mut dyn FnMut(Transaction),
    ) -> bool {
        if event.mod_key && !event.alt && !event.shift {
            let command = match event.key.as_str() {
                "s" => Some(MarkdownFileEditorEvent::Save),
                "f" => Some(MarkdownFileEditorEvent::Find),
                _ => None,
            };
            if let Some(command) = command {
                self.0.emit(command);
                return true;
            }
        }
        history_key(state, event, dispatch)
    }
    fn clipboard_text_parser(
        &self,
        state: &EditorState,
        text: &str,
        _: &ResolvedPos,
        _: bool,
    ) -> Option<Slice> {
        let doc = model::file_document(state.schema(), text);
        Some(Slice::new(doc.content().clone(), 1, 1))
    }
    fn clipboard_text_serializer(&self, _: &EditorState, slice: &Slice) -> Option<String> {
        Some(model::fragment_source(&slice.content))
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum BlockPreview {
    Diagram(String),
    Table(String),
    Rule,
}

fn focus_paragraph(session: &EditorSession, position: &(impl Fn() -> Option<usize> + ?Sized)) {
    if let Some(at) = position() {
        let state = session.state();
        let mut tr = state.tr();
        tr.set_selection(nsh_base::rich_editor::state::TextSelection::create(
            state.doc(),
            at + 1,
            None,
        ));
        session.dispatch(tr).expect("current paragraph selection");
        session.focus();
    }
}

fn resolved_table_styles(mut styles: TextViewStyles, link_color: Color) -> TextViewStyles {
    if styles.link.is_none() {
        styles.link = Some(PartStyle(
            Style::default().with(StyleKey::Color, PropertyValue::Color(Some(link_color))),
        ));
    }
    styles
}

struct FileParagraph {
    render_diagram: Prop<Option<Renderer<String>>>,
    preview_styles: Prop<TextViewStyles>,
    link_color: Prop<Color>,
}

impl NodeView for FileParagraph {
    fn editable_content_slot(&self) -> bool {
        true
    }
    fn update(&self, _: &Node, _: &[nsh_base::rich_editor::state::Decoration]) -> bool {
        true
    }
    fn create(&self, cx: &NodeViewCx, _: &Node) -> AnyElement {
        let decorations = cx.decorations();
        let get_pos = cx.get_pos();
        let key = format!("diagram:{}", cx.pos().expect("mounted paragraph"));
        let preview = computed(move || {
            let pos = get_pos()?;
            decorations.with(|items| {
                items.iter().find_map(|d| {
                    if d.from != pos {
                        return None;
                    }
                    if let Some(code) = d.spec.get("diagram").and_then(Value::as_str) {
                        return Some(BlockPreview::Diagram(code.to_owned()));
                    }
                    if let Some(table) = d.spec.get("table").and_then(Value::as_str) {
                        return Some(BlockPreview::Table(table.to_owned()));
                    }
                    if d.spec.get("rule").and_then(Value::as_bool) == Some(true) {
                        return Some(BlockPreview::Rule);
                    }
                    None
                })
            })
        });
        let renderer = self.render_diagram;
        let preview_styles = self.preview_styles;
        let link_color = self.link_color;
        let position = cx.get_pos();
        let session = cx.session.clone();
        view()
            .child(
                view()
                    .app_class(move || {
                        let hide = match preview.get() {
                            Some(BlockPreview::Diagram(_)) => renderer.get().is_some(),
                            Some(BlockPreview::Table(_) | BlockPreview::Rule) => true,
                            None => false,
                        };
                        hide.then(|| SharedString::from("hidden"))
                    })
                    .child(cx.take_content().expect("editable paragraph")),
            )
            .child(dynamic(move || match preview.get() {
                Some(BlockPreview::Diagram(source)) => {
                    if let Some(renderer) = renderer.get() {
                        let (session, position) = (session.clone(), position.clone());
                        view()
                            .cursor(Cursor::Pointer)
                            .on_press(move |_: &()| focus_paragraph(&session, position.as_ref()))
                            .child(renderer.render(key.clone(), source))
                            .into_element()
                    } else {
                        view().into_element()
                    }
                }
                Some(BlockPreview::Table(source)) => {
                    let (press_session, press_position) = (session.clone(), position.clone());
                    let (link_session, link_position) = (session.clone(), position.clone());
                    view()
                        .w_full()
                        .py(px(6.0))
                        .cursor(Cursor::Pointer)
                        .on_press(move |_: &()| {
                            focus_paragraph(&press_session, press_position.as_ref())
                        })
                        .child(
                            text_view()
                                .markdown(move || Some(SharedString::from(source.clone())))
                                .options(MarkdownOptions {
                                    math: false,
                                    html: false,
                                    ..MarkdownOptions::default()
                                })
                                .virtualized(Some(false))
                                .styles(move || {
                                    resolved_table_styles(preview_styles.get(), link_color.get())
                                })
                                .on_link_press(move |event: &TextViewLinkPressEvent| {
                                    if (event.modifiers.cmd || event.modifiers.ctrl)
                                        && let Some(url) = markdown::safe_external_url(&event.url)
                                    {
                                        drop(nsh_core::element::open_url(url));
                                    } else {
                                        focus_paragraph(&link_session, link_position.as_ref());
                                    }
                                }),
                        )
                        .into_element()
                }
                Some(BlockPreview::Rule) => {
                    let (session, position) = (session.clone(), position.clone());
                    view()
                        .w_full()
                        .cursor(Cursor::Pointer)
                        .on_press(move |_: &()| focus_paragraph(&session, position.as_ref()))
                        .child(
                            view()
                                .w_full()
                                .border_t_1()
                                .border_color(move || nsh_base::theme().border)
                                .my(px(6.0))
                                .inline_style(move || {
                                    preview_styles
                                        .get()
                                        .rule
                                        .map(|style| style.0)
                                        .unwrap_or_default()
                                }),
                        )
                        .into_element()
                }
                None => view().into_element(),
            }))
            .into_element()
    }
}

#[component]
pub(crate) fn MarkdownFileEditor(
    props: MarkdownFileEditorProps,
    cx: Scope<MarkdownFileEditorEvent>,
) -> impl IntoElement {
    let focused = signal(false);
    let schema = model::schema();
    let doc = model::file_document(&schema, &props.initial_value.get_untracked());
    let state = EditorState::create(EditorStateConfig::new(schema).doc(doc).plugins(vec![
        Arc::new(FileText(cx)),
        Arc::new(markdown::Formatting::file(
            props.link_color,
            focused.read_only(),
        )),
        history(Default::default()),
    ]))
    .expect("a file document contains text paragraphs");
    let session = EditorSession::new(
        state,
        NodeViews::new().with(
            "paragraph",
            Arc::new(FileParagraph {
                render_diagram: props.render_diagram,
                preview_styles: props.preview_styles,
                link_color: props.link_color,
            }),
        ),
    );
    let changed = session.clone();
    let set_focus = {
        let session = session.clone();
        move |value| {
            focused.set(value);
            let _ = session.dispatch(session.state().tr());
        }
    };
    let blur = set_focus.clone();
    let editor = component_ref::<RichEditor>();
    let start = props.initial_scroll_y.get_untracked();
    if start > 0.0 {
        let editor = editor.clone();
        effect(move || {
            if let Some(api) = editor.api::<RichEditorApi>() {
                api.set_scroll_offset(point(px(0.0), px(start as f32)));
            }
        });
    }
    rich_editor()
        .component_ref(&editor)
        .editor(session)
        .flex_1()
        .on_focus(move || set_focus(true))
        .on_blur(move || {
            blur(false);
            cx.emit(MarkdownFileEditorEvent::Save);
        })
        .accessibility_label(move || Some(props.accessibility_label.get().into()))
        .styles(move || props.styles.get())
        .on_scroll(move |event: &RichEditorEvent| {
            if let RichEditorEvent::Scroll(offset, ..) = event {
                cx.emit(MarkdownFileEditorEvent::Scroll(offset.y.0 as f64));
            }
        })
        .on_change(move |_: &_| {
            cx.emit(MarkdownFileEditorEvent::Change(model::source(
                changed.state().doc(),
            )))
        })
}

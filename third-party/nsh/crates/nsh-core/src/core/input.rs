//! Native input text changes and composition.

use super::*;

impl<M: TextEngine> Core<M> {
    /// A paste into input `id` (`onPaste`): its files larger than the
    /// input's `pasteMaxSize` go to [`crate::PasteEvent::too_large`],
    /// whichever platform read them, so every platform gives the app the
    /// same files.
    pub fn limit_paste(&self, id: NodeId, payload: &mut EventPayload) {
        let EventPayload::Paste(paste) = payload else {
            return;
        };
        let max = self
            .key(id)
            .ok()
            .and_then(|key| self.nodes[key as usize].input.as_ref())
            .and_then(|input| input.config.paste_max_size);
        if let Some(max) = max {
            paste.limit_files(max);
        }
    }

    /// The user edited input `id` (before JS sees the edit): keeps the text
    /// for layout and for stale-value detection.
    pub fn input_changed(&mut self, id: NodeId, text: &str, count: u32) {
        let Ok(key) = self.key(id) else { return };
        let Some(input) = self.nodes[key as usize].input.as_mut() else {
            return;
        };
        input.count = count;
        if input.value != text {
            input.value.clear();
            input.value.push_str(text);
            self.measure_input(key);
        }
        self.typed_over(id);
    }

    /// An input method composes in input `id`: `shown` is what the input
    /// shows meanwhile (its text with the composition at the caret), `None`
    /// once the composition ends. The input is measured with it, so it
    /// grows as the composition wraps; its value and edit count stay as
    /// they are (the platform reports the committed text as an edit).
    pub fn input_composing(&mut self, id: NodeId, shown: Option<&str>) {
        let Ok(key) = self.key(id) else { return };
        let Some(input) = self.nodes[key as usize].input.as_mut() else {
            return;
        };
        if input.composing.as_deref() == shown {
            return;
        }
        // The size a composition ends with is reported again, even when
        // its text measures as the composition did (no new layout).
        let settle = shown.is_none() && input.composed_size;
        input.composing = shown.map(str::to_owned);
        self.measure_input(key);
        if settle && self.nodes[key as usize].created {
            self.queue_input_content_size(key);
        }
    }
}

#[cfg(test)]
mod perf {
    use std::{
        hint::black_box,
        sync::Arc,
        time::{Duration, Instant},
    };

    use super::*;
    use crate::{
        AttributedText, StyleValue, TextLayout,
        geometry::{Points, Size, px},
        ops::{NodeId, Op, Prop, Tag},
        style::{Style, StylePatch},
    };

    struct BenchInputText {
        uniform: bool,
    }

    impl TextEngine for BenchInputText {
        type Prepared = (String, u32);

        fn uniform_input_line_height(&self) -> bool {
            self.uniform
        }

        fn prepare(&self, text: &AttributedText) -> (String, u32) {
            (text.text.clone(), text.max_lines)
        }

        fn measure(
            &self,
            (text, max_lines): &(String, u32),
            max_width: Option<Points>,
        ) -> Size<Points> {
            const CHAR_W: f32 = 8.0;
            const LINE_H: f32 = 20.0;
            if *max_lines == 1 {
                let chars = text.chars().count().max(1) as f32;
                return Size::new(px(chars * CHAR_W), px(LINE_H));
            }
            let mut max_line_w = 0.0f32;
            let mut lines = 0u32;
            for para in text.split('\n') {
                let chars = para.chars().count().max(1) as f32;
                let w = chars * CHAR_W;
                match max_width {
                    Some(max) if max.0 > 0.0 && w > max.0 => {
                        let per_line = (max.0 / CHAR_W).floor().max(1.0);
                        let wrapped = (chars / per_line).ceil().max(1.0) as u32;
                        lines += wrapped;
                        max_line_w = max_line_w.max(max.0);
                    }
                    _ => {
                        lines += 1;
                        max_line_w = max_line_w.max(w);
                    }
                }
            }
            if *max_lines > 0 {
                lines = lines.min(*max_lines);
            }
            Size::new(px(max_line_w), px(lines as f32 * LINE_H))
        }

        fn layout(&self, _: &(String, u32), _: Size<Points>) -> TextLayout {
            TextLayout(Arc::new(()))
        }
    }

    fn style_op(id: NodeId, pairs: &[(&str, StyleValue<'_>)]) -> Op {
        let mut style = Box::<Style>::default();
        let mut patch = StylePatch::default();
        for &(k, v) in pairs {
            patch.set(&mut style, k, v).unwrap();
        }
        Op::SetStyle { id, style, patch }
    }

    fn build_app_tree(
        rows: u32,
        uniform: bool,
        multiline: bool,
        input_style: &[(&str, StyleValue<'_>)],
    ) -> (Core<BenchInputText>, NodeId) {
        let mut c = Core::new(BenchInputText { uniform }, Size::new(px(1280.0), px(800.0)));
        let mut next_id: NodeId = 2;
        let mut alloc = || {
            let id = next_id;
            next_id += 1;
            id
        };

        let shell = alloc();
        let sidebar = alloc();
        let main = alloc();
        let toolbar = alloc();
        let scroll = alloc();
        let content = alloc();
        let footer = alloc();
        let input_id = alloc();
        let send_btn = alloc();

        let mut ops = vec![
            Op::Create {
                id: shell,
                tag: Tag::View,
            },
            style_op(
                shell,
                &[
                    ("flexDirection", StyleValue::Str("row")),
                    ("width", StyleValue::Number(1280.0)),
                    ("height", StyleValue::Number(800.0)),
                ],
            ),
            Op::Insert {
                parent: ROOT_ID,
                child: shell,
                before: None,
            },
            Op::Create {
                id: sidebar,
                tag: Tag::View,
            },
            style_op(
                sidebar,
                &[
                    ("width", StyleValue::Number(240.0)),
                    ("height", StyleValue::Number(800.0)),
                ],
            ),
            Op::Insert {
                parent: shell,
                child: sidebar,
                before: None,
            },
        ];

        for i in 0..40u32 {
            let item = alloc();
            let label = alloc();
            let raw = alloc();
            ops.extend([
                Op::Create {
                    id: item,
                    tag: Tag::View,
                },
                style_op(item, &[("height", StyleValue::Number(32.0))]),
                Op::Create {
                    id: label,
                    tag: Tag::Text,
                },
                Op::CreateText {
                    id: raw,
                    text: format!("Channel #{i}"),
                },
                Op::Insert {
                    parent: label,
                    child: raw,
                    before: None,
                },
                Op::Insert {
                    parent: item,
                    child: label,
                    before: None,
                },
                Op::Insert {
                    parent: sidebar,
                    child: item,
                    before: None,
                },
            ]);
        }

        ops.extend([
            Op::Create {
                id: main,
                tag: Tag::View,
            },
            style_op(
                main,
                &[
                    ("flexGrow", StyleValue::Number(1.0)),
                    ("height", StyleValue::Number(800.0)),
                ],
            ),
            Op::Insert {
                parent: shell,
                child: main,
                before: None,
            },
            Op::Create {
                id: toolbar,
                tag: Tag::View,
            },
            style_op(
                toolbar,
                &[
                    ("flexDirection", StyleValue::Str("row")),
                    ("height", StyleValue::Number(48.0)),
                ],
            ),
            Op::Insert {
                parent: main,
                child: toolbar,
                before: None,
            },
        ]);

        for i in 0..8u32 {
            let btn = alloc();
            let label = alloc();
            let raw = alloc();
            ops.extend([
                Op::Create {
                    id: btn,
                    tag: Tag::View,
                },
                style_op(
                    btn,
                    &[
                        ("width", StyleValue::Number(80.0)),
                        ("height", StyleValue::Number(32.0)),
                    ],
                ),
                Op::Create {
                    id: label,
                    tag: Tag::Text,
                },
                Op::CreateText {
                    id: raw,
                    text: format!("Action {i}"),
                },
                Op::Insert {
                    parent: label,
                    child: raw,
                    before: None,
                },
                Op::Insert {
                    parent: btn,
                    child: label,
                    before: None,
                },
                Op::Insert {
                    parent: toolbar,
                    child: btn,
                    before: None,
                },
            ]);
        }

        ops.extend([
            Op::Create {
                id: scroll,
                tag: Tag::Scroll,
            },
            style_op(scroll, &[("flexGrow", StyleValue::Number(1.0))]),
            Op::Insert {
                parent: main,
                child: scroll,
                before: None,
            },
            Op::Create {
                id: content,
                tag: Tag::View,
            },
            style_op(
                content,
                &[
                    ("width", StyleValue::Number(1040.0)),
                    ("height", StyleValue::Number(rows as f32 * 44.0)),
                ],
            ),
            Op::Insert {
                parent: scroll,
                child: content,
                before: None,
            },
        ]);

        for i in 0..rows {
            let row = alloc();
            let title = alloc();
            let raw = alloc();
            ops.extend([
                Op::Create {
                    id: row,
                    tag: Tag::View,
                },
                style_op(
                    row,
                    &[
                        ("width", StyleValue::Number(1040.0)),
                        ("height", StyleValue::Number(44.0)),
                    ],
                ),
                Op::Create {
                    id: title,
                    tag: Tag::Text,
                },
                Op::CreateText {
                    id: raw,
                    text: format!("Message row {i}"),
                },
                Op::Insert {
                    parent: title,
                    child: raw,
                    before: None,
                },
                Op::Insert {
                    parent: row,
                    child: title,
                    before: None,
                },
                Op::Insert {
                    parent: content,
                    child: row,
                    before: None,
                },
            ]);
        }

        ops.extend([
            Op::Create {
                id: footer,
                tag: Tag::View,
            },
            style_op(
                footer,
                &[
                    ("flexDirection", StyleValue::Str("row")),
                    ("padding", StyleValue::Number(8.0)),
                ],
            ),
            Op::Insert {
                parent: main,
                child: footer,
                before: None,
            },
            Op::Create {
                id: input_id,
                tag: Tag::Input,
            },
            Op::SetProp {
                id: input_id,
                prop: Prop::Multiline(multiline),
            },
            style_op(input_id, input_style),
            Op::Insert {
                parent: footer,
                child: input_id,
                before: None,
            },
            Op::Create {
                id: send_btn,
                tag: Tag::View,
            },
            style_op(
                send_btn,
                &[
                    ("width", StyleValue::Number(72.0)),
                    ("height", StyleValue::Number(36.0)),
                ],
            ),
            Op::Insert {
                parent: footer,
                child: send_btn,
                before: None,
            },
        ]);

        for op in ops {
            c.apply(op).unwrap();
        }
        let _ = c.commit();
        (c, input_id)
    }

    fn bench_case(name: &str, iters: u32, mut f: impl FnMut(u32) -> (Duration, u64)) {
        for i in 0..16 {
            let _ = f(i);
        }
        let mut samples = [Duration::ZERO; 7];
        let mut layouts_total = 0u64;
        for sample in &mut samples {
            let mut total = Duration::ZERO;
            for i in 0..iters {
                let (dt, layouts) = f(i);
                total += dt;
                layouts_total += layouts;
            }
            *sample = total / iters;
        }
        samples.sort_unstable();
        let layouts_per_iter = layouts_total as f64 / (7 * iters) as f64;
        eprintln!(
            "{name}: min / median {} / {} ns (layouts/iter={layouts_per_iter:.2})",
            samples[0].as_nanos(),
            samples[3].as_nanos(),
        );
    }

    /// `cargo test --release -p nsh-core --lib bench_input_typing_relayout -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn bench_input_typing_relayout() {
        let rows = 2_000u32;
        eprintln!();

        // 1. Single-line fixed-height input (non-uniform engine).
        {
            let (mut c, input_id) = build_app_tree(
                rows,
                false,
                false,
                &[
                    ("flexGrow", StyleValue::Number(1.0)),
                    ("height", StyleValue::Number(36.0)),
                    ("padding", StyleValue::Number(8.0)),
                ],
            );
            let texts: Vec<String> = (1..=32).map(|n| "a".repeat(n)).collect();
            let mut count = 0u32;
            bench_case("single_line_fixed_height", 200, |i| {
                count += 1;
                let text = &texts[(i as usize) % texts.len()];
                let before_layouts = c.work_counts().layouts;
                let start = Instant::now();
                c.input_changed(input_id, text, count);
                black_box(c.commit());
                let dt = start.elapsed();
                (dt, c.work_counts().layouts - before_layouts)
            });
        }

        // 2. Single-line auto-height input (non-uniform engine, e.g. CoreText).
        {
            let (mut c, input_id) = build_app_tree(
                rows,
                false,
                false,
                &[
                    ("flexGrow", StyleValue::Number(1.0)),
                    ("padding", StyleValue::Number(8.0)),
                ],
            );
            let texts: Vec<String> = (1..=32).map(|n| "a".repeat(n)).collect();
            let mut count = 0u32;
            bench_case("single_line_auto_non_uniform", 200, |i| {
                count += 1;
                let text = &texts[(i as usize) % texts.len()];
                let before_layouts = c.work_counts().layouts;
                let start = Instant::now();
                c.input_changed(input_id, text, count);
                black_box(c.commit());
                let dt = start.elapsed();
                (dt, c.work_counts().layouts - before_layouts)
            });
        }

        // 3. Single-line auto-height input (uniform engine, e.g. GPUI).
        {
            let (mut c, input_id) = build_app_tree(
                rows,
                true,
                false,
                &[
                    ("flexGrow", StyleValue::Number(1.0)),
                    ("padding", StyleValue::Number(8.0)),
                ],
            );
            let texts: Vec<String> = (1..=32).map(|n| "a".repeat(n)).collect();
            let mut count = 0u32;
            bench_case("single_line_auto_uniform", 200, |i| {
                count += 1;
                let text = &texts[(i as usize) % texts.len()];
                let before_layouts = c.work_counts().layouts;
                let start = Instant::now();
                c.input_changed(input_id, text, count);
                black_box(c.commit());
                let dt = start.elapsed();
                (dt, c.work_counts().layouts - before_layouts)
            });
        }

        // 4. Multiline input typing on the same line (no wrap, flex-1 min-w-0).
        {
            let (mut c, input_id) = build_app_tree(
                rows,
                false,
                true,
                &[
                    ("flexGrow", StyleValue::Number(1.0)),
                    ("flexBasis", StyleValue::Number(0.0)),
                    ("minWidth", StyleValue::Number(0.0)),
                    ("padding", StyleValue::Number(8.0)),
                ],
            );
            let texts: Vec<String> = (1..=40).map(|n| "a".repeat(n)).collect();
            let mut count = 0u32;
            bench_case("multiline_same_line", 200, |i| {
                count += 1;
                let text = &texts[(i as usize) % texts.len()];
                let before_layouts = c.work_counts().layouts;
                let start = Instant::now();
                c.input_changed(input_id, text, count);
                black_box(c.commit());
                let dt = start.elapsed();
                (dt, c.work_counts().layouts - before_layouts)
            });
        }

        // 5. Multiline input clamped at maxHeight continuing to type.
        {
            let (mut c, input_id) = build_app_tree(
                rows,
                false,
                true,
                &[
                    ("flexGrow", StyleValue::Number(1.0)),
                    ("padding", StyleValue::Number(8.0)),
                    ("maxHeight", StyleValue::Number(96.0)),
                ],
            );
            let base = "line1\nline2\nline3\nline4\nline5\nline6 ";
            let texts: Vec<String> = (1..=32)
                .map(|n| format!("{base}{}", "a".repeat(n)))
                .collect();
            c.input_changed(input_id, &texts[0], 1);
            let _ = c.commit();
            let mut count = 1u32;
            bench_case("multiline_at_max_height", 200, |i| {
                count += 1;
                let text = &texts[(i as usize) % texts.len()];
                let before_layouts = c.work_counts().layouts;
                let start = Instant::now();
                c.input_changed(input_id, text, count);
                black_box(c.commit());
                let dt = start.elapsed();
                (dt, c.work_counts().layouts - before_layouts)
            });
        }

        // 6. Control: multiline input wrapping between 1 and 2 lines (real relayout).
        {
            let (mut c, input_id) = build_app_tree(
                rows,
                false,
                true,
                &[
                    ("flexGrow", StyleValue::Number(1.0)),
                    ("padding", StyleValue::Number(8.0)),
                ],
            );
            let one = "short line".to_string();
            let two = "first line\nsecond line".to_string();
            let mut count = 0u32;
            bench_case("multiline_wrap_control", 200, |i| {
                count += 1;
                let text = if i % 2 == 0 { &one } else { &two };
                let before_layouts = c.work_counts().layouts;
                let start = Instant::now();
                c.input_changed(input_id, text, count);
                black_box(c.commit());
                let dt = start.elapsed();
                (dt, c.work_counts().layouts - before_layouts)
            });
        }
    }
}

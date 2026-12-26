//! `StaticLayout` text engine, driven through JNI on the engine thread:
//! `TextLayouts.prepare` builds the styled text once per content,
//! `measure` lays it out at any width, `layout` makes the final
//! `StaticLayout` that the UI thread only draws. Hit testing (`hitTest`,
//! `caretRect`, `rangeRects`) asks that `StaticLayout` too, with the code
//! the UI thread's selection, links and test agent call directly.

use std::{
    ops::Range,
    sync::{
        Arc,
        atomic::{AtomicU32, Ordering},
        mpsc,
    },
};

use jni::{
    objects::{GlobalRef, JObject, JStaticMethodID, JValue},
    signature::{Primitive, ReturnType},
    sys::jvalue,
};
use nsh_core::{
    Affinity, AttributedText, Bounds, EllipsizeMode, Point, Points, Size, TextAlign, TextEngine,
    TextLayout, TextPosition,
    geometry::{point, px},
};
use rustc_hash::FxHashMap;

use crate::java::{java, with_env};

/// Ints per span: start, end, weight, flags, color, decoration color,
/// family index, feature settings index, decoration style, background color,
/// background node.
const SPAN_INTS: usize = 12;
/// Floats per span: size, line height, letter spacing, decoration
/// thickness (0: the font's), underline offset (NaN: the font's),
/// background radius, background room above and below the font.
const SPAN_FLOATS: usize = 8;
const ITALIC: i32 = 1;
const UNDERLINE: i32 = 2;
const STRIKE: i32 = 4;
const DECORATION_COLOR: i32 = 8;
const BACKGROUND: i32 = 16;
const HIDDEN: i32 = 32;

/// `0xRRGGBBAA` -> Android's `0xAARRGGBB`.
#[inline]
pub(crate) fn argb(c: nsh_core::Color) -> i32 {
    (c.0.rotate_right(8)) as i32
}

/// Alignment code shared with `TextLayouts.java` (`ALIGN_*`).
#[inline]
pub(crate) fn encode_align(align: TextAlign) -> i32 {
    match align {
        TextAlign::Auto => 0,
        TextAlign::Left => 1,
        TextAlign::Center => 2,
        TextAlign::Right => 3,
        TextAlign::Justify => 4,
    }
}

/// A `TextLayouts.Prepared` object.
#[derive(Default)]
pub(crate) struct Prepared(Option<GlobalRef>);

/// A finished `StaticLayout`, drawn by `NshText.java`.
pub(crate) struct AndroidLayout(pub(crate) GlobalRef);

/// The display density (pixels per dp), shared by the host and its text
/// engine: `wm density` and display changes change it while the app runs.
#[derive(Clone)]
pub(crate) struct Density(Arc<AtomicU32>);

impl Density {
    pub(crate) fn new(density: f32) -> Self {
        Self(Arc::new(AtomicU32::new(density.to_bits())))
    }

    pub(crate) fn get(&self) -> f32 {
        f32::from_bits(self.0.load(Ordering::Relaxed))
    }

    /// Whether `density` is new (a positive, finite value that differs).
    pub(crate) fn set(&self, density: f32) -> bool {
        if !(density.is_finite() && density > 0.0) {
            return false;
        }
        self.0.swap(density.to_bits(), Ordering::Relaxed) != density.to_bits()
    }
}

/// [`TextEngine`] backed by Android's `StaticLayout`.
pub(crate) struct AndroidTextEngine {
    pub(crate) density: Density,
    /// The threads that prepare a batch's texts beside this one
    /// ([`TextEngine::prepare_batch`]); empty on those threads themselves.
    workers: Vec<mpsc::Sender<Job>>,
}

/// Work for a text worker, given the worker's own engine.
type Job = Box<dyn FnOnce(&AndroidTextEngine) + Send>;

impl AndroidTextEngine {
    /// An engine with its text workers: up to [`BATCH_THREADS`] − 1
    /// threads, started now and attached to the VM for good, so that a
    /// batch pays neither a thread start nor an attach. (Starting and
    /// attaching three threads per batch made a page's first, cold batch
    /// slower than preparing it on one thread.) They end with the engine.
    pub(crate) fn new(density: Density) -> Self {
        let threads = std::thread::available_parallelism()
            .map_or(1, |n| n.get())
            .min(BATCH_THREADS);
        let workers = (1..threads)
            .filter_map(|i| {
                let (jobs, inbox) = mpsc::channel::<Job>();
                let engine = Self {
                    density: density.clone(),
                    workers: Vec::new(),
                };
                std::thread::Builder::new()
                    .name(format!("nsh-text-{i}"))
                    .spawn(move || {
                        with_env(|_| Ok(()));
                        for job in inbox {
                            job(&engine);
                        }
                    })
                    .ok()
                    .map(|_| jobs)
            })
            .collect();
        Self { density, workers }
    }
}

/// Android Paint feature syntax, with explicit settings overriding variants.
pub(crate) fn font_features(style: &nsh_core::ResolvedTextStyle) -> Option<String> {
    use std::fmt::Write;
    if (style.font_variant, style.font_feature_settings) == Default::default() {
        return None;
    }
    let mut settings = String::new();
    for (tag, value) in style.font_feature_settings.effective(style.font_variant) {
        if !settings.is_empty() {
            settings.push_str(", ");
        }
        let tag = std::str::from_utf8(&tag).expect("validated ASCII tag");
        let _ = write!(settings, "'{tag}' {value}");
    }
    (!settings.is_empty()).then_some(settings)
}

/// The variable font axes of `style` in Android's syntax.
pub(crate) fn font_axes(style: &nsh_core::ResolvedTextStyle) -> Option<String> {
    let axes: Vec<_> = style
        .font_variation_settings
        .axes()
        .iter()
        .map(|(tag, value)| format!("'{}' {value}", tag.escape_ascii()))
        .collect();
    (!axes.is_empty()).then(|| axes.join(", "))
}

fn string_index(strings: &mut Vec<Arc<str>>, value: Arc<str>) -> i32 {
    if let Some(i) = strings.iter().position(|s| *s == value) {
        return i as i32;
    }
    strings.push(value);
    strings.len() as i32 - 1
}

/// `TextLayouts.prepare` for `text`: the styled text, laid out at any width
/// (see [`TextEngine::prepare`]).
fn prepare_options(
    engine: &AndroidTextEngine,
    text: &AttributedText,
    alignments: &nsh_core::AttachmentAlignments,
    indent: Option<Points>,
) -> Prepared {
    let mut ints = Vec::with_capacity(text.spans.len() * SPAN_INTS);
    let mut floats = Vec::with_capacity(text.spans.len() * SPAN_FLOATS);
    let mut strings: Vec<Arc<str>> = Vec::new();
    // Look up the typed settings before formatting: spans that differ only
    // in color, size, etc. can share the same Paint feature string.
    let mut feature_indices = FxHashMap::default();
    for span in &text.spans {
        let s = &span.style;
        let family = s.font_family.map_or(-1, |f| {
            let name = f.name();
            string_index(&mut strings, name)
        });
        let key = (s.font_variant, s.font_feature_settings);
        let features = if key == Default::default() {
            -1
        } else {
            *feature_indices.entry(key).or_insert_with(|| {
                font_features(s).map_or(-1, |features| string_index(&mut strings, features.into()))
            })
        };
        let mut flags = 0;
        if s.italic {
            flags |= ITALIC;
        }
        if s.decoration.underline {
            flags |= UNDERLINE;
        }
        if s.decoration.line_through {
            flags |= STRIKE;
        }
        if s.decoration_color.is_some() {
            flags |= DECORATION_COLOR;
        }
        if s.background.is_some() {
            flags |= BACKGROUND;
        }
        if s.hidden {
            flags |= HIDDEN;
        }
        ints.extend_from_slice(&[
            span.start as i32,
            span.end as i32,
            s.font_weight as i32,
            flags,
            argb(s.color),
            argb(s.decoration_color.unwrap_or(s.color)),
            family,
            features,
            match s.decoration_style {
                nsh_core::DecorationStyle::Solid => 0,
                nsh_core::DecorationStyle::Double => 1,
                nsh_core::DecorationStyle::Dotted => 2,
                nsh_core::DecorationStyle::Dashed => 3,
                nsh_core::DecorationStyle::Wavy => 4,
            },
            s.background.map_or(0, |b| argb(b.color)),
            s.background.map_or(0, |b| b.node as i32),
            font_axes(s).map_or(-1, |axes| string_index(&mut strings, axes.into())),
        ]);
        floats.extend_from_slice(&[
            s.font_size.0,
            s.line_height.0,
            s.letter_spacing.0,
            s.decoration_thickness.map_or(0.0, |t| t.0),
            s.underline_offset.map_or(f32::NAN, |o| o.0),
            s.background.map_or(0.0, |b| b.radius.0),
            s.background.map_or(0.0, |b| b.top.0),
            s.background.map_or(0.0, |b| b.bottom.0),
            // `verticalAlign` of the spans it is in (`TextLayouts.Shift`).
            s.baseline_shift.0,
        ]);
    }
    // Alignment, writing direction (0 from the content, 1 left to
    // right, 2 right to left) << 4, layout right to left << 8.
    let align = encode_align(text.align)
        | match text.writing_direction {
            None => 0,
            Some(false) => 1,
            Some(true) => 2,
        } << 4
        | (text.rtl as i32) << 8;
    let ellipsize = match text.ellipsize {
        EllipsizeMode::Tail => 0,
        EllipsizeMode::Head => 1,
        EllipsizeMode::Middle => 2,
        EllipsizeMode::Clip => 3,
    };
    let density = engine.density.get();
    let shadow = text.shadow;
    let strut = text.paragraph_strut_or_first();
    // Offset, width, height, `verticalAlign` (0 baseline, 1 text top,
    // 2 text bottom, 3 middle), how far below its top its own
    // baseline is (the first baseline of the text in it; negative: it has none)
    // and how far the baseline it stands on is raised (`AttachmentAlignments::shift`):
    // `TextLayouts.Attachment` places it as
    // `AttachmentAlignments::ascent` does, with the run's font metrics.
    let attachments: Vec<f32> = text
        .attachments
        .iter()
        .flat_map(|a| {
            let align = match alignments.get(a.index) {
                nsh_core::VerticalAlign::TextTop => 1.0,
                nsh_core::VerticalAlign::TextBottom => 2.0,
                nsh_core::VerticalAlign::Middle => 3.0,
                // The core stores the baseline shifts as the baseline with
                // a shift (`AttachmentAlignments::shift`).
                nsh_core::VerticalAlign::Baseline
                | nsh_core::VerticalAlign::Sub
                | nsh_core::VerticalAlign::Super
                | nsh_core::VerticalAlign::Length(_)
                | nsh_core::VerticalAlign::Percent(_) => 0.0,
            };
            let baseline = alignments.baseline(a.index).map_or(-1.0, |b| b.0.max(0.0));
            let shift = alignments.shift(a.index).0;
            [
                a.index as f32,
                a.width.0,
                a.height.0,
                align,
                baseline,
                shift,
            ]
        })
        .collect();
    Prepared(with_env(|env| {
        let j = java();
        let string = env.new_string(&text.text)?;
        let int_array = env.new_int_array(ints.len() as i32)?;
        env.set_int_array_region(&int_array, 0, &ints)?;
        let float_array = env.new_float_array(floats.len() as i32)?;
        env.set_float_array_region(&float_array, 0, &floats)?;
        let string_array =
            env.new_object_array(strings.len() as i32, "java/lang/String", JObject::null())?;
        for (i, name) in strings.iter().enumerate() {
            let name = env.new_string(&**name)?;
            env.set_object_array_element(&string_array, i as i32, name)?;
        }
        let attachment_array = env.new_float_array(attachments.len() as i32)?;
        env.set_float_array_region(&attachment_array, 0, &attachments)?;
        let strut_family = match strut.font_family {
            Some(f) => env.new_string(&*f.name())?,
            None => JObject::null().into(),
        };
        let args = [
            JValue::Object(&string).as_jni(),
            JValue::Object(&int_array).as_jni(),
            JValue::Object(&float_array).as_jni(),
            JValue::Object(&string_array).as_jni(),
            JValue::Int(align).as_jni(),
            JValue::Int(text.max_lines as i32).as_jni(),
            JValue::Int(ellipsize).as_jni(),
            JValue::Float(density).as_jni(),
            // The first line's indent (`textIndent`) in points.
            JValue::Float(indent.map_or(0.0, |indent| indent.0)).as_jni(),
            // Shadow behind the block: color 0 means none.
            JValue::Int(shadow.map_or(0, |s| argb(s.color))).as_jni(),
            JValue::Float(shadow.map_or(0.0, |s| s.offset_x.0)).as_jni(),
            JValue::Float(shadow.map_or(0.0, |s| s.offset_y.0)).as_jni(),
            JValue::Float(shadow.map_or(0.0, |s| s.radius.0)).as_jni(),
            JValue::Object(&attachment_array).as_jni(),
            // The paragraph's strut: a line of runs no larger than it takes
            // its line box (`TextLayouts.Strut`).
            JValue::Object(&strut_family).as_jni(),
            JValue::Int(strut.font_weight as i32).as_jni(),
            JValue::Bool(strut.italic.into()).as_jni(),
            JValue::Float(strut.font_size.0).as_jni(),
            JValue::Float(strut.line_height.0).as_jni(),
        ];
        // SAFETY: the method id and argument types match the signature
        // checked in `java::init`.
        let prepared = unsafe {
            env.call_static_method_unchecked(
                <&jni::objects::JClass<'_>>::from(j.text.as_obj()),
                j.text_prepare,
                ReturnType::Object,
                &args,
            )
        }?
        .l()?;
        env.new_global_ref(prepared).map(Some)
    }))
}

/// How many threads prepare a batch of texts ([`TextEngine::prepare_batch`]).
const BATCH_THREADS: usize = 4;
/// Below this many texts a batch is prepared on the engine thread alone:
/// handing chunks to the workers would cost more than it saves.
const MIN_PARALLEL_BATCH: usize = 24;

impl TextEngine for AndroidTextEngine {
    type Prepared = Prepared;

    fn prepare(&self, text: &AttributedText) -> Prepared {
        prepare_options(self, text, &nsh_core::AttachmentAlignments::default(), None)
    }

    fn prepare_aligned(
        &self,
        text: &AttributedText,
        alignments: &nsh_core::AttachmentAlignments,
    ) -> Prepared {
        prepare_options(self, text, alignments, None)
    }

    fn prepare_with(
        &self,
        text: &AttributedText,
        alignments: &nsh_core::AttachmentAlignments,
        options: &nsh_core::TextOptions,
    ) -> Prepared {
        prepare_options(self, text, alignments, options.indent)
    }

    /// Prepares on up to [`BATCH_THREADS`] threads: the engine thread and
    /// its text workers. Preparing (span objects, `PrecomputedText`, i.e.
    /// shaping) is most of a text's cost on Android, and texts do not
    /// depend on each other. Each is measured at its natural width there
    /// too, which builds the `StaticLayout` a text that fits keeps, so the
    /// layout's own measurements of it find it built.
    fn prepare_batch(&self, texts: &[nsh_core::PrepareRequest<'_>]) -> Vec<Prepared> {
        fn warm(
            engine: &AndroidTextEngine,
            text: &AttributedText,
            alignments: &nsh_core::AttachmentAlignments,
            indent: Option<Points>,
        ) -> Prepared {
            let prepared = prepare_options(engine, text, alignments, indent);
            engine.measure(&prepared, None);
            prepared
        }
        let here =
            |t: &nsh_core::PrepareRequest<'_>| warm(self, t.text, t.alignments, t.options.indent);
        if self.workers.is_empty() || texts.len() < MIN_PARALLEL_BATCH {
            return texts.iter().map(here).collect();
        }
        let chunk = texts.len().div_ceil(self.workers.len() + 1);
        let mut chunks = texts.chunks(chunk);
        let first = chunks.next().unwrap_or_default();
        let (done, results) = mpsc::channel::<(usize, Vec<Prepared>)>();
        // The workers' chunks, copied: a job outlives this borrow as far as
        // the compiler can tell.
        let others: Vec<_> = chunks
            .zip(&self.workers)
            .enumerate()
            .map(|(i, (c, worker))| {
                let owned: Vec<_> = c
                    .iter()
                    .map(|t| (t.text.clone(), t.alignments.clone(), t.options.indent))
                    .collect();
                let done = done.clone();
                let _ = worker.send(Box::new(move |engine: &AndroidTextEngine| {
                    let prepared = owned
                        .iter()
                        .map(|(text, alignments, indent)| warm(engine, text, alignments, *indent))
                        .collect();
                    let _ = done.send((i, prepared));
                }));
                c
            })
            .collect();
        drop(done);
        let mut out: Vec<Prepared> = first.iter().map(here).collect();
        let mut parts: Vec<Option<Vec<Prepared>>> = others.iter().map(|_| None).collect();
        // Ends once every job has answered or was dropped unrun.
        for (i, prepared) in results {
            parts[i] = Some(prepared);
        }
        for (c, part) in others.into_iter().zip(parts) {
            // A worker that is gone: its chunk on this thread.
            out.extend(part.unwrap_or_else(|| c.iter().map(here).collect()));
        }
        out
    }

    fn prepares_in_batches(&self) -> bool {
        true
    }

    fn measure(&self, prepared: &Prepared, max_width: Option<Points>) -> Size<Points> {
        let Some(obj) = &prepared.0 else {
            return Size::new(px(0.0), px(0.0));
        };
        let packed = with_env(|env| {
            let j = java();
            let args: [jvalue; 2] = [
                JValue::Object(obj.as_obj()).as_jni(),
                JValue::Float(max_width.map_or(f32::NAN, |m| m.0)).as_jni(),
            ];
            // SAFETY: matches the signature checked in `java::init`.
            unsafe {
                env.call_static_method_unchecked(
                    <&jni::objects::JClass<'_>>::from(j.text.as_obj()),
                    j.text_measure,
                    ReturnType::Primitive(Primitive::Long),
                    &args,
                )
            }?
            .j()
        });
        // Two f32 bit patterns: width high, height low.
        let width = f32::from_bits((packed as u64 >> 32) as u32);
        let height = f32::from_bits(packed as u64 as u32);
        Size::new(Points(width), Points(height))
    }

    fn first_baseline(&self, prepared: &Prepared, width: Points) -> Option<Points> {
        // Typeset at the size it measures `width` wide, as the text is laid
        // out: a `Layout`'s line ascent is what is between the line's top
        // and its baseline (`getLineBaseline`).
        let layout = self.layout(prepared, self.measure(prepared, Some(width)));
        let first = self.lines(&layout).into_iter().next()?;
        Some(first.y + first.ascender)
    }

    fn layout(&self, prepared: &Prepared, size: Size<Points>) -> TextLayout {
        let layout = prepared.0.as_ref().and_then(|obj| {
            with_env(|env| {
                let j = java();
                let args: [jvalue; 3] = [
                    JValue::Object(obj.as_obj()).as_jni(),
                    JValue::Float(size.width.0).as_jni(),
                    JValue::Float(size.height.0).as_jni(),
                ];
                // SAFETY: matches the signature checked in `java::init`.
                let layout = unsafe {
                    env.call_static_method_unchecked(
                        <&jni::objects::JClass<'_>>::from(j.text.as_obj()),
                        j.text_layout,
                        ReturnType::Object,
                        &args,
                    )
                }?
                .l()?;
                env.new_global_ref(layout).map(Some)
            })
        });
        match layout {
            Some(layout) => TextLayout(Arc::new(AndroidLayout(layout))),
            None => TextLayout(Arc::new(())),
        }
    }

    fn lines(&self, layout: &TextLayout) -> Vec<nsh_core::TextLine> {
        let Some(AndroidLayout(obj)) = layout.downcast::<AndroidLayout>() else {
            return Vec::new();
        };
        let floats = with_env(|env| {
            let j = java();
            let args: [jvalue; 2] = [
                JValue::Object(obj.as_obj()).as_jni(),
                JValue::Float(self.density.get()).as_jni(),
            ];
            // SAFETY: matches the signature checked in `java::init`.
            let array = unsafe {
                env.call_static_method_unchecked(
                    <&jni::objects::JClass<'_>>::from(j.text.as_obj()),
                    j.text_lines,
                    ReturnType::Array,
                    &args,
                )
            }?
            .l()?;
            let array = jni::objects::JFloatArray::from(array);
            let len = env.get_array_length(&array)? as usize;
            let mut out = vec![0f32; len];
            env.get_float_array_region(&array, 0, &mut out)?;
            Ok(out)
        });
        floats
            .as_chunks::<10>()
            .0
            .iter()
            .map(|v| nsh_core::TextLine {
                text: String::new(),
                start: v[0] as u32,
                end: v[1] as u32,
                x: px(v[2]),
                y: px(v[3]),
                width: px(v[4]),
                height: px(v[5]),
                ascender: px(v[6]),
                descender: px(v[7]),
                cap_height: px(v[8]),
                x_height: px(v[9]),
            })
            .collect()
    }

    fn attachments(&self, layout: &TextLayout) -> Vec<Option<nsh_core::Point<Points>>> {
        let Some(AndroidLayout(obj)) = layout.downcast::<AndroidLayout>() else {
            return Vec::new();
        };
        let floats = with_env(|env| {
            let j = java();
            let args: [jvalue; 2] = [
                JValue::Object(obj.as_obj()).as_jni(),
                JValue::Float(self.density.get()).as_jni(),
            ];
            // SAFETY: matches the signature checked in `java::init`.
            let array = unsafe {
                env.call_static_method_unchecked(
                    <&jni::objects::JClass<'_>>::from(j.text.as_obj()),
                    j.text_attachments,
                    ReturnType::Array,
                    &args,
                )
            }?
            .l()?;
            let array = jni::objects::JFloatArray::from(array);
            let len = env.get_array_length(&array)? as usize;
            let mut out = vec![0f32; len];
            env.get_float_array_region(&array, 0, &mut out)?;
            Ok(out)
        });
        floats
            .as_chunks::<2>()
            .0
            .iter()
            .map(|&[x, y]| (!x.is_nan()).then_some(nsh_core::geometry::point(px(x), px(y))))
            .collect()
    }

    fn hit_test(&self, layout: &TextLayout, at: Point<Points>) -> TextPosition {
        let Some(AndroidLayout(obj)) = layout.downcast::<AndroidLayout>() else {
            return TextPosition::default();
        };
        let packed = with_env(|env| {
            let j = java();
            let args: [jvalue; 4] = [
                JValue::Object(obj.as_obj()).as_jni(),
                JValue::Float(at.x.0).as_jni(),
                JValue::Float(at.y.0).as_jni(),
                JValue::Float(self.density.get()).as_jni(),
            ];
            // SAFETY: matches the signature checked in `java::init`.
            unsafe {
                env.call_static_method_unchecked(
                    <&jni::objects::JClass<'_>>::from(j.text.as_obj()),
                    j.text_hit_test,
                    ReturnType::Primitive(Primitive::Long),
                    &args,
                )
            }?
            .j()
        });
        // The offset in the low 32 bits, bit 32 set at the end of a wrapped
        // line (`TextLayouts.hitTest`).
        let offset = u32::try_from(packed & 0xffff_ffff).unwrap_or_default();
        let affinity = if (packed >> 32) & 1 != 0 {
            Affinity::Upstream
        } else {
            Affinity::Downstream
        };
        TextPosition::new(offset, affinity)
    }

    fn caret_rect(&self, layout: &TextLayout, position: TextPosition) -> Option<Bounds<Points>> {
        let AndroidLayout(obj) = layout.downcast::<AndroidLayout>()?;
        let j = java();
        let args: [jvalue; 4] = [
            JValue::Object(obj.as_obj()).as_jni(),
            JValue::Int(i32::try_from(position.offset).unwrap_or(i32::MAX)).as_jni(),
            JValue::Bool((position.affinity == Affinity::Upstream).into()).as_jni(),
            JValue::Float(self.density.get()).as_jni(),
        ];
        // SAFETY: `text_caret_rect` takes these arguments (checked in
        // `java::init`) and returns `float[]`.
        let floats = unsafe { call_floats(j.text_caret_rect, &args) };
        // x, y and the height of the line, in dp; nothing without lines.
        let &[x, y, height] = floats.as_chunks::<3>().0.first()?;
        Some(Bounds::new(
            point(px(x), px(y)),
            Size::new(px(0.0), px(height)),
        ))
    }

    fn range_rects(&self, layout: &TextLayout, range: Range<u32>, out: &mut Vec<Bounds<Points>>) {
        let Some(AndroidLayout(obj)) = layout.downcast::<AndroidLayout>() else {
            return;
        };
        if range.start >= range.end {
            return;
        }
        let j = java();
        let offset = |o: u32| i32::try_from(o).unwrap_or(i32::MAX);
        let args: [jvalue; 4] = [
            JValue::Object(obj.as_obj()).as_jni(),
            JValue::Int(offset(range.start)).as_jni(),
            JValue::Int(offset(range.end)).as_jni(),
            JValue::Float(self.density.get()).as_jni(),
        ];
        // SAFETY: `text_range_rects` takes these arguments (checked in
        // `java::init`) and returns `float[]`.
        let floats = unsafe { call_floats(j.text_range_rects, &args) };
        // x, y, width and height of each box, in dp.
        for &[x, y, width, height] in floats.as_chunks::<4>().0 {
            out.push(Bounds::new(
                point(px(x), px(y)),
                Size::new(px(width), px(height)),
            ));
        }
    }

    fn register_font(&self, data: &[u8]) -> Result<(), String> {
        let font = parse_font(data)?;
        let family = font_name(&font, skrifa::raw::types::NameId::TYPOGRAPHIC_FAMILY_NAME)
            .or_else(|| font_name(&font, skrifa::raw::types::NameId::FAMILY_NAME))
            .ok_or("the font has no family name")?;
        let (min_weight, max_weight) = weight_range(&font);
        let italic = font_is_italic(&font);
        let error: Option<String> = with_env(|env| {
            let j = java();
            let family = env.new_string(&family)?;
            let bytes = env.byte_array_from_slice(data)?;
            let args: [jvalue; 5] = [
                JValue::Object(&family).as_jni(),
                JValue::Object(&bytes).as_jni(),
                JValue::Int(min_weight.into()).as_jni(),
                JValue::Int(max_weight.into()).as_jni(),
                JValue::Bool(italic.into()).as_jni(),
            ];
            // SAFETY: matches the signature checked in `java::init`.
            let error = unsafe {
                env.call_static_method_unchecked(
                    <&jni::objects::JClass<'_>>::from(j.text.as_obj()),
                    j.text_register_font,
                    ReturnType::Object,
                    &args,
                )
            }?
            .l()?;
            if error.is_null() {
                return Ok(None);
            }
            Ok(Some(env.get_string(&error.into())?.into()))
        });
        match error {
            Some(error) => Err(error),
            None => Ok(()),
        }
    }
}

/// Calls a `TextLayouts` method that returns `float[]` and copies the array
/// out; empty when the call fails.
///
/// # Safety
///
/// `method` is one of the `text_*` ids of [`crate::java::Java`] that returns
/// `float[]` and `args` are its arguments: their number and types are those
/// of the signature checked in `java::init`.
unsafe fn call_floats(method: JStaticMethodID, args: &[jvalue]) -> Vec<f32> {
    with_env(|env| {
        let j = java();
        // SAFETY: the caller's contract.
        let array = unsafe {
            env.call_static_method_unchecked(
                <&jni::objects::JClass<'_>>::from(j.text.as_obj()),
                method,
                ReturnType::Array,
                args,
            )
        }?
        .l()?;
        let array = jni::objects::JFloatArray::from(array);
        let len = usize::try_from(env.get_array_length(&array)?).unwrap_or_default();
        let mut out = vec![0f32; len];
        env.get_float_array_region(&array, 0, &mut out)?;
        Ok(out)
    })
}

/// `data`'s first font, if it has the tables every font does.
fn parse_font(data: &[u8]) -> Result<skrifa::FontRef<'_>, String> {
    use skrifa::raw::TableProvider as _;
    let font = skrifa::FontRef::from_index(data, 0).map_err(|e| e.to_string())?;
    font.head().map_err(|e| e.to_string())?;
    Ok(font)
}

/// A font's first name `id` in a Unicode encoding (the Unicode platform, or
/// Windows' symbol or BMP encoding), the ones a family name is read from.
fn font_name(font: &skrifa::FontRef<'_>, id: skrifa::raw::types::NameId) -> Option<String> {
    use skrifa::raw::TableProvider as _;
    let name = font.name().ok()?;
    name.name_record()
        .iter()
        .filter(|r| {
            r.name_id() == id && matches!((r.platform_id(), r.encoding_id()), (0, _) | (3, 0 | 1))
        })
        .find_map(|r| r.string(name.string_data()).ok())
        .map(|s| s.chars().collect())
}

/// A font's OS/2 weight class (400 without the table).
fn font_weight(font: &skrifa::FontRef<'_>) -> u16 {
    use skrifa::raw::TableProvider as _;
    font.os2().map_or(400, |os2| os2.us_weight_class())
}

/// The weights a font covers: its `wght` axis for a variable font, else its
/// one OS/2 weight.
fn weight_range(font: &skrifa::FontRef<'_>) -> (u16, u16) {
    use skrifa::MetadataProvider as _;
    let weight = font_weight(font);
    font.axes()
        .iter()
        .find(|a| a.tag() == skrifa::Tag::new(b"wght"))
        .map(|a| {
            let (lo, hi) = (
                a.min_value().round().clamp(1.0, 1000.0),
                a.max_value().round().clamp(1.0, 1000.0),
            );
            (lo as u16, hi as u16)
        })
        .filter(|(lo, hi)| lo < hi)
        .unwrap_or((weight, weight))
}

/// Whether a font is italic: OS/2 says so, or its `post` italic angle is
/// not 0.
fn font_is_italic(font: &skrifa::FontRef<'_>) -> bool {
    use skrifa::raw::{TableProvider as _, tables::os2::SelectionFlags};
    font.os2()
        .is_ok_and(|os2| os2.fs_selection().contains(SelectionFlags::ITALIC))
        || font
            .post()
            .is_ok_and(|post| post.italic_angle() != skrifa::raw::types::Fixed::ZERO)
}

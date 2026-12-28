//! Text inheritance, rebuilding and attachments.

use super::*;

impl<M: TextEngine> Core<M> {
    #[inline]
    pub(super) fn merge_paint_spans(&self) -> bool {
        self.text_engine.shapes_across_paint_spans()
    }

    pub(super) fn text_cx(&mut self, layout: LayoutId) -> &mut TextContext<M::Prepared> {
        match self.layout.get_node_context_mut(layout) {
            Some(LeafContext::Text(cx)) => cx,
            _ => unreachable!("text block without text context"),
        }
    }

    /// The text style `key` inherits from the views around it, as CSS
    /// does: `color` / `text-white` on a container styles the text in it
    /// (React Native views ignore text styles).
    /// The style text inherits at the root: React Native's defaults with
    /// the app's font.
    pub(super) fn base_text_style(&self) -> ResolvedTextStyle {
        ResolvedTextStyle {
            font_family: self.default_font,
            ..ResolvedTextStyle::default()
        }
    }

    /// A native component's `accentColor` style, passed to it as its
    /// `accentColor` prop (`#RRGGBBAA`; removed when unset): the system
    /// control shows its state in it, over the color its props give.
    pub(super) fn sync_accent(&mut self, key: Key) {
        let node = &mut self.nodes[key as usize];
        let accent = node.view_style.accent_color;
        let Some(component) = node.rare.as_deref_mut().and_then(|r| r.component.as_mut()) else {
            return;
        };
        let value = accent.map(|Color(c)| crate::JsonValue::from(format!("#{c:08X}")));
        let at = component
            .props
            .iter()
            .position(|(k, _)| &**k == ACCENT_PROP);
        if at.map(|i| &component.props[i].1) == value.as_ref() {
            return;
        }
        let name: Arc<str> = Arc::from(ACCENT_PROP);
        match (at, value) {
            (Some(i), Some(v)) => component.props[i].1 = v,
            (None, Some(v)) => component.props.push((name.clone(), v)),
            (Some(i), None) => {
                component.props.swap_remove(i);
            }
            (None, None) => return,
        }
        if !component.changed.contains(&name) {
            component.changed.push(name);
        }
        self.mark(key, dirty::COMPONENT);
    }

    /// What `key` passes on to its children when it takes `inherited`: its
    /// text style over it (a text, and a span, passes on its color only, as
    /// `currentColor` reaches an attachment's view: the attachment's font
    /// and line height stay its own, which size the box its line makes room
    /// for), and its wrapping and selection, alignment, indent and paint
    /// properties where it sets them.
    pub(super) fn passed_on(&self, key: Key, inherited: &Inherited) -> Inherited {
        let node = &self.nodes[key as usize];
        let style = if node.kind == Kind::Text {
            ResolvedTextStyle {
                color: node.text_style.color.unwrap_or(inherited.style.color),
                ..inherited.style
            }
        } else if node.text_style == TextStyle::default() {
            inherited.style
        } else {
            inherited.style.inherit(&node.text_style)
        };
        let align = node
            .text_style
            .text_align
            .map(|a| (a, node.text_style.text_align_physical));
        Inherited {
            color: node.text_style.color.or(inherited.color),
            style,
            wrap: wrap_over(node, inherited.wrap),
            align: align.or(inherited.align),
            indent: self.own_indent(key).or(inherited.indent),
            paint: match node.rare().paint.as_deref() {
                Some(own) => own.inherit(&inherited.paint),
                None => inherited.paint.clone(),
            },
            color_transition: if node.text_style.color.is_some() {
                color_transition(&node.view_style)
            } else {
                inherited.color_transition
            },
        }
    }

    /// Whether `key` sets something of what its children inherit: if not,
    /// it passes on what it takes ([`Core::passed_on`]).
    pub(super) fn passes_own(&self, key: Key) -> bool {
        let node = &self.nodes[key as usize];
        if node.rare().paint.is_some()
            || node.class_props.as_deref().is_some_and(|c| {
                c.no_wrap.is_some() || c.selectable.is_some() || c.selection_color.is_some()
            })
            || (!matches!(node.kind, Kind::Text | Kind::Input)
                && node.rare().paragraph.selection_color.is_some())
        {
            return true;
        }
        let style = &node.text_style;
        if style.is_default() {
            return false;
        }
        // A text passes on its color, alignment and indent.
        node.kind != Kind::Text
            || style.color.is_some()
            || style.text_align.is_some()
            || style.text_indent.is_some()
            || style.text_indent_em.is_some()
    }

    /// `key` takes what `parent` passes on ([`Core::inherit`]).
    pub(super) fn take_from(&mut self, key: Key, parent: Key) {
        let node = &self.nodes[key as usize];
        if node.kind == Kind::RawText {
            return;
        }
        let had = &node.inherits;
        let taken = &self.nodes[parent as usize].inherits;
        let shared = self
            .shared_passes
            .as_ref()
            .filter(|(k, t, _)| *k == parent && Rc::ptr_eq(t, taken));
        let inherited = if let Some((_, _, passes)) = shared {
            if Rc::ptr_eq(passes, had) {
                return;
            }
            passes.clone()
        } else if !self.passes_own(parent) {
            if Rc::ptr_eq(taken, had) {
                return;
            }
            taken.clone()
        } else {
            let passes = self.passed_on(parent, taken);
            let passes = if passes == **had {
                had.clone()
            } else {
                Rc::new(passes)
            };
            self.shared_passes = Some((parent, taken.clone(), passes.clone()));
            passes
        };
        self.inherit(key, inherited);
    }

    /// `key` takes `inherited` from its parent ([`Inherited`]). Where it
    /// differs from what it took, its text or input is built again if the
    /// text style, wrapping, alignment or indent changed, its drawing drawn
    /// again if the paint or the color did, and its classes styled again if
    /// they read the color (`currentColor`); and what it passes on goes to
    /// its children, as far as it changes what they take.
    pub(super) fn inherit(&mut self, key: Key, inherited: Rc<Inherited>) {
        let node = &mut self.nodes[key as usize];
        if Rc::ptr_eq(&node.inherits, &inherited) {
            return;
        }
        if *node.inherits == *inherited {
            node.inherits = inherited;
            return;
        }
        let mut stack = std::mem::take(&mut self.inheriting);
        stack.push((key, inherited));
        self.pass_down(stack);
    }

    /// Has the nodes in `stack` take what is queued for them, and passes
    /// what changes on below them ([`Core::inherit`]).
    pub(super) fn pass_down(&mut self, mut stack: Vec<(Key, Rc<Inherited>)>) {
        while let Some((k, inherited)) = stack.pop() {
            let node = &mut self.nodes[k as usize];
            if Rc::ptr_eq(&node.inherits, &inherited) {
                continue;
            }
            if *node.inherits == *inherited {
                // What it passes on is the same too.
                node.inherits = inherited;
                continue;
            }
            let old = std::mem::replace(&mut node.inherits, inherited);
            let new = &node.inherits;
            let text = old.style != new.style
                || old.wrap != new.wrap
                || old.align != new.align
                || old.indent != new.indent;
            // A drawing reads the paint and the text color
            // ([`Core::resolved_paint`]), not the font or the wrapping.
            let paint = old.paint != new.paint || old.style.color != new.style.color;
            let eases = old.color_transition != new.color_transition;
            // Styled again as the commit starts, where the color it was
            // styled with is not the one it inherits then (a subtree built
            // from the inside out passes through several).
            if old.color != new.color
                && !node.color_queued
                && (node.rare().inline_style.reads_current_color()
                    || node
                        .classes
                        .as_ref()
                        .is_some_and(|c| c.deps() & crate::tailwind::deps::CURRENT_COLOR != 0))
            {
                node.color_queued = true;
                self.color_changed.push((k, node.id));
            }
            let node = &self.nodes[k as usize];
            if eases && node.kind == Kind::Text && node.created {
                self.mark(k, dirty::VIEW);
            }
            let node = &self.nodes[k as usize];
            match node.kind {
                Kind::Text if text && !node.inline => self.mark_text_block(k),
                Kind::Input if text => {
                    self.measure_input(k);
                    self.mark(k, dirty::INPUT);
                }
                _ if paint => self.mark_painted(k),
                _ => {}
            }
            self.pass_on(k, &mut stack);
        }
        self.inheriting = stack;
    }

    /// What `key` sets itself, of what its children inherit, changed: they
    /// take what it passes on now ([`Core::inherit`]).
    pub(super) fn repass(&mut self, key: Key) {
        if self.shared_passes.as_ref().is_some_and(|(k, ..)| *k == key) {
            self.shared_passes = None;
        }
        let mut stack = std::mem::take(&mut self.inheriting);
        self.pass_on(key, &mut stack);
        self.pass_down(stack);
    }

    /// Queues `key`'s children in `stack` to take what it passes on. A raw
    /// text takes nothing: its block builds it, with its own style.
    pub(super) fn pass_on(&mut self, key: Key, stack: &mut Vec<(Key, Rc<Inherited>)>) {
        let node = &self.nodes[key as usize];
        if node.children.is_empty() {
            return;
        }
        let passes = if self.passes_own(key) {
            Rc::new(self.passed_on(key, &node.inherits))
        } else {
            node.inherits.clone()
        };
        let children = &self.nodes[key as usize].children;
        stack.extend(
            children
                .iter()
                // Not one released, still listed after a deferred detach.
                .filter(|&&c| {
                    self.nodes
                        .get(c as usize)
                        .is_some_and(|n| n.kind != Kind::RawText)
                })
                .map(|&c| (c, passes.clone())),
        );
    }

    /// The text style the views around `key` pass on to it
    /// ([`Core::passed_on`]).
    pub(super) fn inherited_text_style(&self, key: Key) -> ResolvedTextStyle {
        self.nodes[key as usize].inherits.style
    }

    /// What the classes of `key`, else of the nearest view around it that
    /// says, set for its lines' wrapping, its selection and the
    /// selection's highlight: `whitespace-*` and `select-*` inherit, as
    /// CSS's `white-space` and `user-select: auto` do, and `selection:bg-*`
    /// reaches the texts inside (Tailwind's `& *::selection`), as a view's
    /// own color does (Rust's `Element::selection_color`, over its
    /// classes').
    pub(super) fn inherited_text_props(
        &self,
        key: Key,
    ) -> (Option<bool>, Option<bool>, Option<Color>) {
        let (no_wrap, selectable, highlight, _) = self.inherited_text_wrap(key);
        (no_wrap, selectable, highlight)
    }

    /// [`Core::inherited_text_props`] and whether its lines wrap
    /// `text-pretty`, which inherits with `white-space` (the same classes
    /// set both).
    pub(super) fn inherited_text_wrap(
        &self,
        key: Key,
    ) -> (Option<bool>, Option<bool>, Option<Color>, bool) {
        let node = &self.nodes[key as usize];
        let (no_wrap, selectable, highlight, pretty) = wrap_over(node, node.inherits.wrap);
        (no_wrap, selectable, highlight, pretty.unwrap_or(false))
    }

    /// The nearest `textAlign` set on a view around `key`.
    pub(super) fn inherited_text_align(&self, key: Key) -> Option<(TextAlign, bool)> {
        self.nodes[key as usize].inherits.align
    }

    /// `textIndent` in effect for `key`: its own, else the one it inherits.
    pub(super) fn inherited_text_indent(&self, key: Key) -> Option<Points> {
        self.own_indent(key)
            .or(self.nodes[key as usize].inherits.indent)
    }

    /// The `textIndent` `key` sets, an `em` value resolved against its font
    /// size (an inherited length does not grow with a child's font, as in
    /// CSS).
    pub(super) fn own_indent(&self, key: Key) -> Option<Points> {
        let style = &self.nodes[key as usize].text_style;
        // A node sets one of the two (`textIndent` clears the other).
        match style.text_indent_em {
            Some(em) => Some(Points(self.font_size_at(key) * em)),
            None => style.text_indent,
        }
    }

    /// The font size `key` resolves to: its own (`fontSize`, an `em` or a
    /// percentage of the inherited one), else the one it inherits.
    pub(super) fn font_size_at(&self, key: Key) -> f32 {
        let mut em = 1.0f32;
        let mut k = key;
        loop {
            let style = &self.nodes[k as usize].text_style;
            if let Some(scale) = style.font_size_em {
                em *= scale;
            } else if let Some(size) = style.font_size {
                return size.0 * em;
            }
            let parent = self.nodes[k as usize].parent;
            if parent == NO_KEY {
                return self.base_text_style().font_size.0 * em;
            }
            k = parent;
        }
    }

    /// Text blocks and inputs inside `key` inherit its new text style.
    pub(super) fn mark_inheriting_text(&mut self, key: Key) {
        self.ch_changed(key);
        self.repass(key);
    }

    /// Rebuilds the attributed text of a block. Returns true if it changed.
    ///
    /// Only layout-relevant changes invalidate measurement and layout; a
    /// color change keeps both and just needs a new final layout.
    pub(super) fn rebuild_text(&mut self, key: Key) -> bool {
        // Far down a scroll view's content, with no view yet: estimated
        // until it comes near (`cull.rs`).
        let deferred = !self.nodes[key as usize].created && self.cull_scope(key).is_some();
        let node = &self.nodes[key as usize];
        // Its own style's and classes' (`numberOfLines`, `textOverflow`).
        let class = node.class_props.as_deref();
        let explicit_ellipsize = class.and_then(|c| c.ellipsize);
        let ellipsize = explicit_ellipsize.unwrap_or_default();
        let inherited = self.inherited_text_style(key);
        let (no_wrap, selectable, highlight, pretty) = self.inherited_text_wrap(key);
        // As in CSS, a nowrap line that clips and sets an ellipsis is cut
        // at its box, as `truncate` does; `textOverflow` defaults to `clip`.
        let clamps_nowrap = no_wrap == Some(true)
            && node.view_style.overflow_hidden
            && explicit_ellipsize.is_some_and(|mode| mode != crate::EllipsizeMode::Clip);
        let max_lines = match class.and_then(|c| c.number_of_lines) {
            Some(lines) if lines > 0 => lines,
            _ if clamps_nowrap => 1,
            _ => 0,
        };
        let (align, physical) = node
            .text_style
            .text_align
            .map(|align| (align, node.text_style.text_align_physical))
            .or_else(|| self.inherited_text_align(key))
            .unwrap_or_default();
        let base = inherited.inherit(&node.text_style);
        let mut text = AttributedText {
            paragraph_strut: Some(base),
            align: directed_align(align, node.rtl && !physical),
            writing_direction: node.text_style.writing_direction,
            rtl: node.rtl,
            locale: Some(self.components.shaping_locale),
            max_lines,
            ellipsize,
            // A line clamp already keeps lines from wrapping past it, and
            // must ellipsize at the box (`truncate`).
            no_wrap: max_lines == 0 && no_wrap.unwrap_or(false),
            shadow: node.text_style.shadow(),
            selectable,
            selection_color: node
                .rare()
                .paragraph
                .selection_color
                .or(node.text_style.selection_color)
                .or(highlight),
            ..AttributedText::default()
        };
        let multiplier = node.rare().paragraph.font_multiplier(self.font_scale);
        let options = crate::TextOptions::default().indent(
            self.inherited_text_indent(key)
                .map(|indent| indent * multiplier),
        );
        let inserted = self.update_attachments(key);
        let baselines = self.attachment_baselines(key);
        let mut parts = TextAttachments {
            alignments: crate::AttachmentAlignments::default(),
            spacers: Vec::new(),
            baselines: &baselines,
            next_baseline: 0,
        };
        let mut sources = SourceCollector::default();
        let mut acc = TextCollectAcc {
            out: &mut text,
            parts: &mut parts,
            sources: &mut sources,
        };
        self.collect_text(key, base, &mut acc, None, false);
        let sources = sources.finish(&text.text);
        text.spans.shrink_to_fit();
        let TextAttachments {
            alignments,
            spacers,
            ..
        } = parts;
        self.hide_attachments(key, false);
        if multiplier != 1.0 || self.font_weight_offset != 0 {
            if let Some(strut) = &mut text.paragraph_strut {
                *strut = scaled(*strut, multiplier, self.font_weight_offset);
            }
            for span in &mut text.spans {
                span.style = scaled(span.style, multiplier, self.font_weight_offset);
            }
        }
        self.watch_cut(key, &text);
        let layout = self.nodes[key as usize]
            .layout
            .expect("text block has layout");
        let (had_sources, sources_changed) = match self.layout.get_node_context(layout) {
            Some(LeafContext::Text(cx)) => (!cx.sources.is_empty(), cx.sources != sources),
            _ => (false, false),
        };
        if sources_changed {
            let has_sources = !sources.is_empty();
            if !had_sources && has_sources {
                self.source_texts.push(key);
            } else if had_sources
                && !has_sources
                && let Some(pos) = self.source_texts.iter().position(|&k| k == key)
            {
                self.source_texts.swap_remove(pos);
            }
            self.mark_enclosing_reader_dirty(key, false);
        }
        let colors_at_draw = self.text_engine.draws_colors_from_text();
        let merge_paint_spans = self.text_engine.shapes_across_paint_spans();
        let cx = self.text_cx(layout);
        cx.deferred = deferred;
        if sources_changed {
            cx.sources = sources;
            cx.source_geometry = None;
        }
        cx.spacers = spacers;
        let pretty_changed = cx.pretty.is_some() != pretty;
        if pretty_changed {
            cx.pretty = pretty.then(|| Box::new(Pretty::new()));
            cx.laid_out = None;
        }
        if *cx.text == text && cx.alignments == alignments && cx.options == options {
            if inserted {
                // New attachment views: placed with the next final layout.
                cx.laid_out = None;
            }
            return inserted || pretty_changed;
        }
        if !cx.text.metadata_eq(&text)
            && !inserted
            && cx.alignments == alignments
            && cx.options == options
            && cx.text.rendering_eq(&text)
        {
            cx.text = Arc::new(text);
            cx.metadata_changed = true;
            return true;
        }
        // Only colors or hidden runs changed, and the platform draws them
        // from the text: its typesetting, measurements and final layout all
        // stand; the new text is mounted with the layout drawn (a fitted
        // text has a layout of its own text, made again).
        if !inserted
            && cx.alignments == alignments
            && cx.options == options
            && colors_at_draw
            && cx
                .laid_out
                .as_ref()
                .is_none_or(|l| Arc::ptr_eq(&l.text, &cx.text))
            && cx.text.same_but_colors(&text)
        {
            let text = Arc::new(text);
            if let Some(laid) = &mut cx.laid_out {
                laid.text = text.clone();
            }
            cx.text = text;
            cx.metadata_changed = true;
            return true;
        }
        cx.metadata_changed = false;
        let can_overflow = cx.text.no_wrap || text.no_wrap;
        let same_layout = cx.text.layout_eq_for(&text, merge_paint_spans)
            && cx.alignments == alignments
            && cx.options == options;
        let old_options = cx.options;
        cx.alignments = alignments;
        cx.options = options;
        cx.text = Arc::new(text);
        // Platform typesetting state embeds colors too (unless it draws
        // them from the text, above): rebuild it.
        cx.prepared = None;
        cx.min_content = None;
        cx.source_geometry = None;
        // The layout going out may be what another slot asks for in this
        // commit (rows moving by one): it is kept below, newest, with its
        // size, under the hash it was made for.
        let outgoing = match cx.laid_out.take() {
            Some(LaidText {
                layout,
                text,
                shared: Some((hash, box_size)),
                ..
            }) => Some((hash, box_size, text, layout, cx.cache)),
            _ => None,
        };
        if let Some(p) = &mut cx.pretty {
            p.reset();
        }
        if !same_layout {
            cx.layout_hash =
                text_layout_hash(&cx.alignments, &cx.text, &cx.options, merge_paint_spans);
            let measured_in = cx.cache.take().map(|(width, _)| width);
            cx.baseline = None;
            cx.estimated_at = 0;
            cx.same_lines = None;
            cx.no_ahead = false;
            // A text that measures as before leaves every layout standing:
            // only the text is mounted again. Attachments are placed by its
            // final layout, laid out again with the rest.
            let attachments =
                !cx.alignments.is_empty() || !self.nodes[key as usize].rare().attached.is_empty();
            // A text sized by its style never resizes its box, unless
            // `no_wrap` changes (or stays set) and alters its scrollable
            // overflow past the box.
            if attachments {
                self.layout.mark_dirty(layout);
                self.needs_layout = true;
            } else if can_overflow || !self.layout.sized_by_style(layout) {
                self.remeasure.push((layout, measured_in));
            }
        }
        if let Some((hash, box_size, text, layout, measured)) = outgoing {
            self.measure_cache
                .insert_laid(hash, box_size, &text, &old_options, layout);
            if let Some((max_width, size)) = measured {
                self.measure_cache.insert(hash, max_width.map(Points), size);
            }
        }
        true
    }

    /// Lays out again the texts [`Self::rebuild_text`] changed whose boxes
    /// their new text resizes. They are measured once all of them are
    /// built, so that those to typeset are prepared together
    /// ([`Self::prepare_texts`]): the rows of a list that take other items
    /// change every text on screen at once.
    pub(super) fn remeasure_changed_texts(&mut self) {
        let changed = std::mem::take(&mut self.remeasure);
        if self.text_engine.prepares_in_batches() {
            let mut unknown = Vec::new();
            for &(layout, measured_in) in &changed {
                let Some(LeafContext::Text(cx)) = self.layout.get_node_context_mut(layout) else {
                    continue;
                };
                // A size known for the text (a row moved by one) needs no
                // typesetting; a text far from the screen is estimated.
                let known = measured_in.is_none_or(|width| {
                    self.measure_cache
                        .get(cx.layout_hash, width.map(Points))
                        .is_some()
                });
                if !known && !cx.deferred && cx.prepared.is_none() && !cx.text.text.is_empty() {
                    unknown.push(layout);
                }
            }
            self.prepare_texts(unknown);
        }
        for (layout, _) in changed {
            let measure = leaf_measure(&self.text_engine, &mut self.measure_cache);
            if !self.layout.measures_as_before(layout, measure) {
                self.layout.mark_dirty(layout);
                self.needs_layout = true;
            }
        }
    }

    /// The text of `key`'s children into `acc.out`, what it learns of their
    /// attachments into `acc.parts`; `in_press`: inside a span taking presses.
    pub(super) fn collect_text(
        &self,
        key: Key,
        style: ResolvedTextStyle,
        acc: &mut TextCollectAcc<'_, '_>,
        inherited_source: Option<usize>,
        in_press: bool,
    ) {
        let out = &mut *acc.out;
        let parts = &mut *acc.parts;
        let sources = &mut *acc.sources;
        let own_source = self
            .text_sources
            .get(&key)
            .map(|source| sources.begin(source.clone(), out.len_utf16()));
        let source = own_source.or(inherited_source);
        if let Some(text) = self.folded_text(key) {
            let start = out.len_utf16();
            out.push(text, style);
            sources.text(source, start, out.len_utf16());
        }
        for &c in &self.nodes[key as usize].children {
            let child = &self.nodes[c as usize];
            if child.is_overlay() {
                continue;
            }
            match child.kind {
                Kind::RawText => {
                    let start = out.len_utf16();
                    out.push(&child.text, style);
                    sources.text(source, start, out.len_utf16());
                }
                Kind::Text => {
                    let start = out.len_utf16();
                    let mut inner = style.inherit(&child.text_style);
                    // `verticalAlign` (`sub`, `super`, a length) moves
                    // its baseline from its parent's, and the spans inside
                    // it with it, as CSS shifts an inline box.
                    if let Some(shift) = child
                        .rare()
                        .vertical_align
                        .baseline_shift(style.font_size, inner.approx_line_height())
                    {
                        inner.baseline_shift += shift;
                    }
                    if let Some(mut b) = span_background(&child.view_style, child.id) {
                        (b.top, b.bottom) = span_vertical_padding(child);
                        inner.background = Some(b);
                    }
                    // `visibility: "hidden"` on a span hides its characters,
                    // and those of the spans inside it, where they stand.
                    if inner.hidden || child.view_style.hidden {
                        inner = inner.hide();
                    }
                    let press = pressable(child.events);
                    let hinted = child.overlay_watched & overlay::watch::HINT != 0;
                    // Read from the classes, not `tracked`, which may be
                    // updated after this merge in the same commit.
                    let tracked = child.classes.as_ref().map_or(0, |c| c.tracked_states());
                    let hovers = tracked & crate::tailwind::state::HOVERED != 0;
                    // Horizontal padding takes room in the line, as a CSS
                    // inline box's does: an empty attachment at each end in
                    // the span's style, so its background spans it too,
                    // glued to the span's characters by a word joiner on
                    // its inner side, so a line breaks around the padded
                    // span as around its characters, never between them and
                    // their padding (`crate::text::PADDING_GLUE`). Both are
                    // synthetic: offsets for the app skip them.
                    let (first, last) = span_padding(child, out.rtl);
                    let pad =
                        |out: &mut AttributedText, spacers: &mut Vec<u32>, w: f32, start: bool| {
                            if w <= 0.0 {
                                return;
                            }
                            let glue = |out: &mut AttributedText, spacers: &mut Vec<u32>| {
                                spacers.push(out.len_utf16());
                                let mut buf = [0; 4];
                                out.push(crate::text::PADDING_GLUE.encode_utf8(&mut buf), inner);
                            };
                            if !start {
                                glue(out, spacers);
                            }
                            spacers.push(out.len_utf16());
                            out.push_attachment(crate::geometry::size_pt(w, 0.0), inner);
                            if start {
                                glue(out, spacers);
                            }
                        };
                    pad(out, &mut parts.spacers, first, true);
                    self.collect_text(
                        c,
                        inner,
                        &mut TextCollectAcc {
                            out,
                            parts,
                            sources,
                        },
                        source,
                        in_press || press,
                    );
                    pad(out, &mut parts.spacers, last, false);
                    // A link with a hint (its URL) hears the pointer come
                    // over its characters and leave them. A span that takes
                    // no presses (a `RichEditor`'s link mark: the editor's
                    // touches place the caret and open it) is one only for
                    // its hint: no press, no stop of Tab. Inside a span that
                    // takes presses it is none, so that span, the innermost
                    // link there, keeps the press of those characters.
                    // Hidden characters take no presses, as CSS's hidden
                    // elements take no pointer events. A span with
                    // `hover:` / `active:` styles hears the pointer and
                    // its presses the same way: it has no view to report
                    // its states, `Self::span_state` takes them from these.
                    if !inner.hidden && (press || ((hinted || hovers) && !in_press)) {
                        let mut events = child.events;
                        if hinted || hovers {
                            events.set(EventKind::MouseEnter, true);
                            events.set(EventKind::MouseLeave, true);
                        }
                        if press && tracked & crate::tailwind::state::PRESSED != 0 {
                            events.set(EventKind::PressDown, true);
                            events.set(EventKind::PressUp, true);
                        }
                        // Where it goes (`TextView`'s links), for platforms
                        // that make it a hyperlink (the web's `<a href>`).
                        if let Some(href) = child.props.as_ref().and_then(|p| p.href.clone()) {
                            out.link_hrefs
                                .push(crate::text::LinkHref::new(out.links.len() as u32, href));
                        }
                        out.links.push(crate::text::TextLink {
                            start,
                            end: out.len_utf16(),
                            node: child.id,
                            events,
                            focus_stop: press
                                && child.props.as_ref().is_none_or(|p| p.focus_stop(true)),
                        });
                    }
                    if let Some(test_id) = child.props.as_ref().and_then(|p| p.test_id.clone()) {
                        out.test_ids.push(crate::text::SpanTestId {
                            start,
                            end: out.len_utf16(),
                            test_id,
                        });
                    }
                }
                // Placed in its root view, not in the text.
                Kind::Overlay => {}
                // An attachment, laid out by `update_attachments`.
                _ => {
                    if let Some(l) = child.layout {
                        let size = self.rounded_layout(l).size;
                        let start = out.len_utf16();
                        // The baselines are in the attachments' order: the
                        // next one is this attachment's, or a later one's.
                        if let Some(&(_, baseline)) = parts
                            .baselines
                            .get(parts.next_baseline)
                            .filter(|b| b.0 == c)
                        {
                            parts.next_baseline += 1;
                            parts
                                .alignments
                                .set_baseline(out.len_utf16(), Some(baseline));
                        }
                        if let Some(copy) = self.attachment_copy_text(c) {
                            out.copy_texts.push(crate::text::AttachmentCopyText::new(
                                out.len_utf16(),
                                copy.clone(),
                            ));
                        }
                        // A baseline shift (`sub`, `super`, a length) is
                        // resolved here, where the font around it is known,
                        // and added to the shift of the spans it is in.
                        let align = self.attachment_align(c);
                        let shift = align
                            .baseline_shift(style.font_size, style.approx_line_height())
                            .map(|own| own + style.baseline_shift)
                            .unwrap_or(style.baseline_shift);
                        let align = if is_baseline_shift(align) {
                            crate::style::VerticalAlign::Baseline
                        } else {
                            align
                        };
                        parts.alignments.set_shift(out.len_utf16(), shift);
                        // Engines shift it by its alignments' shift alone:
                        // its placeholder's run is not shifted again.
                        let style = ResolvedTextStyle {
                            baseline_shift: Points::ZERO,
                            ..style
                        };
                        parts.alignments.push(
                            out,
                            crate::geometry::size_pt(size.width, size.height),
                            align,
                            style,
                        );
                        sources.text(source, start, out.len_utf16());
                    }
                }
            }
        }
        if let Some(scope) = own_source {
            sources.end(scope, out.len_utf16());
        }
    }

    /// Where attachment `key` sits in its line (`verticalAlign`). A
    /// placeholder of a render (`renderCustom`, ...) that sets none takes
    /// what its content sets: the placeholder and JS's holder around the
    /// content are not the app's views, so the app styles only the content
    /// (`<View style={{ verticalAlign: "middle" }}>` in `renderCustom`).
    pub(super) fn attachment_align(&self, key: Key) -> crate::style::VerticalAlign {
        use crate::style::VerticalAlign;
        let node = &self.nodes[key as usize];
        let align = node.rare().vertical_align;
        if align != VerticalAlign::Baseline || !self.components.renders.is_place(node.id) {
            return align;
        }
        self.render_content(key)
            .map_or(VerticalAlign::Baseline, |content| {
                self.nodes[content as usize].rare().vertical_align
            })
    }

    /// What a copy gives in place of attachment `key` (`copyText`): its
    /// own, or for a placeholder of a render (`renderCustom`, ...) that
    /// sets none its content's, as [`Self::attachment_align`] reads the
    /// content's alignment. An empty one copies as nothing, as unset.
    pub(super) fn attachment_copy_text(&self, key: Key) -> Option<&Arc<str>> {
        let node = &self.nodes[key as usize];
        let copy = match &node.rare().copy_text {
            Some(copy) => Some(copy),
            None if self.components.renders.is_place(node.id) => self
                .render_content(key)
                .and_then(|content| self.nodes[content as usize].rare().copy_text.as_ref()),
            None => None,
        };
        copy.filter(|c| !c.is_empty())
    }

    /// The content of render placeholder `key`: the placeholder's only
    /// child is the holder; the holder's, the content.
    pub(super) fn render_content(&self, key: Key) -> Option<Key> {
        let mut key = key;
        for _ in 0..2 {
            let mut children = self.nodes[key as usize]
                .children
                .iter()
                .filter(|&&c| !self.nodes[c as usize].is_overlay());
            match (children.next(), children.next()) {
                (Some(&only), None) => key = only,
                _ => return None,
            }
        }
        Some(key)
    }

    /// The attachments of text block `key` that stand on the baseline by
    /// a baseline of their own, with how far below their top it is: the
    /// first line's of the first text in each, laid out by
    /// [`Core::update_attachments`], as CSS stands an `inline-block` or
    /// `inline-flex` box on the baseline of its first line box. One with
    /// no text in it (an image, a box), or whose engine knows no
    /// baselines, stands on its bottom edge, as a replaced box.
    pub(super) fn attachment_baselines(&mut self, key: Key) -> Vec<(Key, Points)> {
        let mut keys = Vec::new();
        self.attachments_of(key, &mut keys);
        keys.retain(|&a| {
            let align = self.attachment_align(a);
            align == crate::style::VerticalAlign::Baseline || is_baseline_shift(align)
        });
        keys.into_iter()
            .filter_map(|a| Some((a, self.first_text_baseline(a, true)?)))
            .collect()
    }

    /// How far below `key`'s top the baseline of the first line of text
    /// in it is (`root`: `key` is the box asked about, else its place in
    /// its parent counts too); none without a text.
    pub(super) fn first_text_baseline(&mut self, key: Key, root: bool) -> Option<Points> {
        let node = &self.nodes[key as usize];
        if node.is_overlay() {
            return None;
        }
        let layout = node.layout?;
        // Only what takes part in the box's flow has its baseline: not a
        // `display: none` subtree, which has no box (CSS Display), nor an
        // absolutely positioned one, out of the flow.
        if !root
            && (self.layout.displays_none(layout)
                || self.layout.style(layout).position == Position::Absolute)
        {
            return None;
        }
        let text = node.kind == Kind::Text;
        let l = *self.layout.unrounded_layout(layout);
        let top = if root { 0.0 } else { l.location.y };
        if text {
            let width =
                l.size.width - l.padding.left - l.padding.right - l.border.left - l.border.right;
            let engine = &self.text_engine;
            let Some(LeafContext::Text(cx)) = self.layout.get_node_context_mut(layout) else {
                return None;
            };
            let had_prepared = cx.prepared.is_some();
            let baseline = text_baseline(engine, &mut self.measure_cache, cx, width.max(0.0));
            if !had_prepared && cx.prepared.is_some() {
                self.measure_cache.record_prepared(layout);
            }
            let baseline = baseline?;
            return Some(Points(top + l.border.top + l.padding.top) + baseline);
        }
        let children = self.nodes[key as usize].children.clone();
        children
            .into_iter()
            .find_map(|c| self.first_text_baseline(c, false))
            .map(|inner| Points(top) + inner)
    }

    /// The render placeholder in a text that view `key` is the content of
    /// (see [`Core::attachment_align`]), if it is one.
    pub(super) fn placed_in_text(&self, key: Key) -> Option<Key> {
        let holder = self.nodes[key as usize].parent;
        if holder == NO_KEY || !self.is_render_holder(self.nodes[holder as usize].id) {
            return None;
        }
        let place = self.nodes[holder as usize].parent;
        (place != NO_KEY && self.nodes[place as usize].inline).then_some(place)
    }

    /// The attachments of text block `key` (views and images inside it,
    /// also inside its spans), in text order.
    pub(super) fn attachments_of(&self, key: Key, out: &mut Vec<Key>) {
        for &c in &self.nodes[key as usize].children {
            let child = &self.nodes[c as usize];
            if child.is_overlay() {
                continue;
            }
            match child.kind {
                Kind::RawText | Kind::Overlay => {}
                Kind::Text => self.attachments_of(c, out),
                _ if child.layout.is_some() => out.push(c),
                _ => {}
            }
        }
    }

    /// The text block an attachment is in, if it is one.
    pub(super) fn attachment_block(&self, key: Key) -> Option<Key> {
        let node = &self.nodes[key as usize];
        if !node.inline || node.layout.is_none() || node.kind == Kind::Text {
            return None;
        }
        let mut k = node.parent;
        while k != NO_KEY {
            let n = &self.nodes[k as usize];
            if !n.inline {
                return (n.kind == Kind::Text).then_some(k);
            }
            k = n.parent;
        }
        None
    }

    /// Lays out the attachments of text block `key` (each a layout root
    /// in the block's width, [`attachment_space`]) and keeps their native
    /// views inside the block's. Returns true if views were inserted (they
    /// need placing).
    pub(super) fn update_attachments(&mut self, key: Key) -> bool {
        let mut keys = Vec::new();
        self.attachments_of(key, &mut keys);
        let block = &self.nodes[key as usize];
        if keys.is_empty() && block.rare().attached.is_empty() {
            return false;
        }
        let (block_id, created, block_layout) = (block.id, block.created, block.layout);
        let hidden = created && self.displays_none(key);
        let width = block_layout.and_then(|l| self.text_cx(l).attachment_width);
        let old = self.nodes[key as usize]
            .rare
            .as_deref_mut()
            .map(|r| std::mem::take(&mut r.attached))
            .unwrap_or_default();
        let mut inserted = false;
        for &a in &keys {
            let id = self.nodes[a as usize].id;
            let new = !old.contains(&id);
            if created && new {
                self.ensure_created(a);
                self.mount.push(MountItem::Insert {
                    parent: block_id,
                    child: id,
                    before: None,
                });
                inserted = true;
            }
            let layout = self.nodes[a as usize].layout.expect("attachment layout");
            let dirty = self.layout.dirty(layout);
            if dirty {
                self.layout_attachment(layout, width);
            }
            if created && (dirty || new) {
                // Its own frame follows the text; its subtree's now.
                self.emit_attachment_frames(a, hidden);
            }
        }
        // Views that left the block and were not moved natively elsewhere.
        for id in old {
            let Ok(k) = self.key(id) else { continue };
            let n = &self.nodes[k as usize];
            let moved = n.parent != NO_KEY && !n.inline && self.nodes[n.parent as usize].created;
            if n.created && !moved && self.attachment_block(k).is_none() {
                self.mount.push(MountItem::Remove { id });
            }
        }
        let ids: Vec<NodeId> = keys.iter().map(|&a| self.nodes[a as usize].id).collect();
        let has = !ids.is_empty();
        self.nodes[key as usize]
            .set_rare(if created { ids } else { Vec::new() }, |r| &mut r.attached);
        match (has, self.attachment_blocks.contains(&key)) {
            (true, false) => self.attachment_blocks.push(key),
            (false, true) => self.attachment_blocks.retain(|&k| k != key),
            _ => {}
        }
        inserted
    }

    /// Lays out the attachments of text block `key` again in `width`, its
    /// content box's in its final layout, if they were laid out in another
    /// (or none yet). Returns true if one of them changed size: the block
    /// is built again and makes its final layout with them, in another
    /// round of this commit.
    pub(super) fn fit_attachments(&mut self, key: Key, width: f32) -> bool {
        let Some(l) = self.nodes[key as usize].layout else {
            return false;
        };
        let fitted = self.attachments_fitted.contains(&key);
        let cx = self.text_cx(l);
        if fitted {
            // Fitted once in this commit, the text took another width from
            // them: sized by its content, its attachments by its width (a
            // cyclic percentage). That width is the one they settle in, or
            // each later layout of the text would fit them again and widen
            // it again.
            cx.attachment_width = Some(width);
            return false;
        }
        if cx.attachment_width == Some(width) {
            return false;
        }
        cx.attachment_width = Some(width);
        self.attachments_fitted.push(key);
        let attached = self.nodes[key as usize]
            .rare
            .as_deref_mut()
            .map(|r| std::mem::take(&mut r.attached))
            .unwrap_or_default();
        let mut resized = false;
        for &id in &attached {
            let Ok(a) = self.key(id) else { continue };
            let Some(layout) = self.nodes[a as usize].layout else {
                continue;
            };
            let before = self.rounded_layout(layout).size;
            self.layout_attachment(layout, Some(width));
            if self.rounded_layout(layout).size == before {
                // The same size lays its content out as before.
                continue;
            }
            resized = true;
            if self.nodes[a as usize].created {
                self.emit_attachment_frames(a, false);
            }
        }
        self.nodes[key as usize].set_rare(attached, |r| &mut r.attached);
        if resized {
            self.mark(key, dirty::TEXT_BUILD);
            self.attachments_resized = true;
        }
        resized
    }

    /// Lays out attachment `layout` in its text's content width `width`
    /// ([`attachment_space`]). One whose own width is auto shrinks to fit,
    /// as an `inline-block` does: its max-content width when that fits in
    /// `width`, else `width` (its content wraps). A layout root with an auto
    /// width would otherwise fill all of `width`.
    pub(super) fn layout_attachment(&mut self, layout: LayoutId, width: Option<f32>) {
        use taffy::{MaybeResolve, ResolveOrZero};

        let style = self.layout.style(layout);
        let max_w = style
            .max_size
            .width
            .maybe_resolve(width, |_, _| 0.0)
            .map(|w| w.max(0.0));
        if style.size.width.is_auto() && (width.is_some() || max_w.is_some()) {
            self.layout_root(layout, attachment_space(None));
            let laid_width = self.layout.unrounded_layout(layout).size.width;
            let style = self.layout.style(layout);
            let available_w = width.map(|w| {
                let margin_x = style
                    .margin
                    .resolve_or_zero(width, |_, _| 0.0)
                    .horizontal_axis_sum();
                (w - margin_x).max(0.0)
            });
            if let Some(max_w) = max_w {
                let content_inset = if style.box_sizing == taffy::BoxSizing::ContentBox {
                    (style.padding.resolve_or_zero(width, |_, _| 0.0)
                        + style.border.resolve_or_zero(width, |_, _| 0.0))
                    .horizontal_axis_sum()
                } else {
                    0.0
                };
                let min_w = style
                    .min_size
                    .width
                    .maybe_resolve(width, |_, _| 0.0)
                    .map(|w| w.max(0.0));
                let upper = available_w.map_or(max_w, |w| max_w.min((w - content_inset).max(0.0)));
                let cap = min_w.map_or(upper, |min| upper.max(min));
                if laid_width >= cap + content_inset {
                    self.layout_root_with_width(layout, cap, attachment_space(width));
                    return;
                }
            }
            if available_w.is_none_or(|w| laid_width <= w) {
                return;
            }
        }
        self.layout_root(layout, attachment_space(width));
    }

    /// Text blocks whose attachments' content changed are built again.
    pub(super) fn check_attachments(&mut self) {
        let mut i = 0;
        while i < self.attachment_blocks.len() {
            let key = self.attachment_blocks[i];
            i += 1;
            let Some(node) = self.nodes.get(key as usize) else {
                continue;
            };
            let dirty = node.rare().attached.iter().any(|&id| {
                self.key(id).is_ok_and(|k| {
                    self.nodes[k as usize]
                        .layout
                        .is_some_and(|l| self.layout.dirty(l))
                })
            });
            if dirty {
                if let Some(layout) = self.nodes[key as usize].layout {
                    self.text_cx(layout).attachment_width = None;
                }
                self.mark(key, dirty::TEXT_BUILD);
            }
        }
    }
}

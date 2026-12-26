//! Font registration, waiting fonts and remounting after font changes.

use super::*;

impl<M: TextEngine> Core<M> {
    /// Registers a custom font (TrueType, OpenType, WOFF or WOFF2 data) with
    /// the text engine. Text measured before is measured again.
    ///
    /// A web runtime may load its WOFF decoder when a font first needs it:
    /// such a font, and any registered after it until then, is registered
    /// once the decoder is there ([`Core::fonts_changed`]), and its error is
    /// logged then. A caller that reports the error uses
    /// [`Core::register_font_or_report`].
    pub fn register_font(&mut self, data: &[u8]) -> Result<(), String> {
        self.register_font_or_report(data, |err| log::error!("font failed: {err}"))
    }

    /// [`Core::register_font`] for a caller that reports its error. `Ok`
    /// means registered, or queued for the WOFF decoder: a queued font that
    /// then fails is not returned an error but gives `report` the one it
    /// would have been returned, later, so that the caller reports it as
    /// one that fails at once. `report` is never called for a font that
    /// registers now or returns `Err`.
    #[doc(hidden)]
    pub fn register_font_or_report(
        &mut self,
        data: &[u8],
        report: impl FnOnce(String) + 'static,
    ) -> Result<(), String> {
        if self.queue_for_woff(data, move || ThenFont::Report(Box::new(report))) {
            return Ok(());
        }
        self.register_font_now(data)
    }

    /// Registers a font directly from its file on disk when the text engine
    /// supports file-backed loading and no earlier fonts are waiting on the
    /// WOFF decoder.
    ///
    /// `resolve` is only invoked if no fonts are queued and the text engine
    /// supports file-backed loading.
    ///
    /// Returns `Ok(true)` when registered (calling [`Core::fonts_changed`]),
    /// `Ok(false)` when the caller should fall back to reading bytes and
    /// calling [`Core::register_font_or_report`], or `Err` on failure.
    #[doc(hidden)]
    pub fn register_font_file(
        &mut self,
        mut resolve: impl FnMut() -> Option<std::path::PathBuf>,
    ) -> Result<bool, String> {
        if !self.waiting_fonts.is_empty() {
            return Ok(false);
        }
        if self.text_engine.register_font_file(&mut resolve)? {
            self.fonts_changed();
            return Ok(true);
        }
        Ok(false)
    }

    /// Queues font file `data` until the WOFF decoder is there, with what
    /// `then` makes, when it needs the decoder (asking the platform for it)
    /// or fonts queued before it wait: fonts register in the order they
    /// came. Whether it queued it; otherwise the font registers now.
    pub(super) fn queue_for_woff(&mut self, data: &[u8], then: impl FnOnce() -> ThenFont) -> bool {
        if !crate::text::woff::request_if_missing(data) && self.waiting_fonts.is_empty() {
            return false;
        }
        self.waiting_fonts.push(WaitingFont {
            data: data.to_vec(),
            then: then(),
        });
        true
    }

    /// Registers font file `data` with the text engine as it is.
    pub(super) fn register_font_now(&mut self, data: &[u8]) -> Result<(), String> {
        self.text_engine
            .register_font(&crate::text::font_data(data)?)?;
        self.fonts_changed();
        Ok(())
    }

    /// Registers font file `data` for `registerFont`, which `answer` answers
    /// with its family name (a font without one is refused): now, or once
    /// the WOFF decoder is there ([`Core::queue_for_woff`]).
    pub(crate) fn register_font_answering(
        &mut self,
        data: &[u8],
        answer: crate::element::AnswerSlot<Result<String, String>>,
    ) {
        if self.queue_for_woff(data, || ThenFont::Answer(answer.clone())) {
            return;
        }
        let family = self.register_font_family(data);
        answer.borrow_mut().deliver(family);
    }

    /// Registers font file `data` and gives its family name: a font without
    /// one is refused.
    pub(super) fn register_font_family(&mut self, data: &[u8]) -> Result<String, String> {
        crate::text::font_family(data)
            .and_then(|family| self.register_font_now(data).map(|()| family))
    }

    /// Registers the fonts that waited for the WOFF decoder, in order, once
    /// the platform answered for it: with the decoder, or refused when it
    /// did not load. A font queued again meanwhile asked for it anew: they
    /// all wait for that answer.
    pub(super) fn register_waiting_fonts(&mut self) {
        if self.waiting_fonts.is_empty() || crate::text::woff::loading() {
            return;
        }
        for font in std::mem::take(&mut self.waiting_fonts) {
            match font.then {
                ThenFont::Answer(answer) => {
                    let family = self.register_font_family(&font.data);
                    answer.borrow_mut().deliver(family);
                }
                ThenFont::Report(report) => {
                    if let Err(err) = self.register_font_now(&font.data) {
                        report(err);
                    }
                }
            }
        }
    }

    /// The text engine's fonts changed (a font the platform loads
    /// asynchronously became usable, or the WOFF decoder fonts waited for):
    /// text measured before is measured again.
    pub fn fonts_changed(&mut self) {
        self.register_waiting_fonts();
        self.zero_advances.clear();
        self.ch_changed(self.root);
        self.measure_cache.clear();
        let blocks: Vec<Key> = self
            .nodes
            .iter()
            .filter(|(_, n)| {
                matches!(n.kind, Kind::Text | Kind::Input) && !n.inline && n.layout.is_some()
            })
            .map(|(k, _)| k as Key)
            .collect();
        for key in blocks {
            let layout = self.nodes[key as usize].layout.expect("text layout");
            let cx = self.text_cx(layout);
            cx.prepared = None;
            cx.min_content = None;
            cx.min_content_walk = None;
            cx.cache = None;
            cx.baseline = None;
            cx.same_lines = None;
            cx.no_ahead = false;
            cx.laid_out = None;
            cx.source_geometry = None;
            if let Some(p) = &mut cx.pretty {
                p.reset();
            }
            if let Some(field) = &mut cx.field {
                field.prepared = None;
                field.cache = None;
            }
            self.layout.mark_dirty(layout);
            self.needs_layout = true;
            if self.nodes[key as usize].kind == Kind::Text {
                self.queue_text(key);
            } else {
                // The platform resolves the input's font again.
                self.mark(key, dirty::INPUT);
            }
        }
    }

    /// The platform's views must get everything again, as new views do, and
    /// text is measured again: the unit the platform converted the values
    /// with changed (Android's density). The views stay, scrolled where they
    /// are.
    pub fn remount(&mut self) {
        self.fonts_changed();
        let keys: Vec<Key> = self
            .nodes
            .iter()
            .filter(|(_, n)| n.created)
            .map(|(k, _)| k as Key)
            .collect();
        for key in keys {
            let flags = self.mount_state(key);
            self.mark(key, flags);
            let node = &mut self.nodes[key as usize];
            if let Some(root) = node.root.as_mut() {
                root.laid_out = None;
            }
            // A scroll view keeps where it is scrolled to: its content size
            // goes again as it is, not as a first one (which would put a
            // right to left one at its right end). A new size from the
            // layout below replaces it ([`Self::set_scroll_content`]).
            let id = node.id;
            if let Some(scroll) = node.scroll.as_mut()
                && let Some(size) = scroll.content
            {
                scroll.content_item = Some((self.batches, self.mount.len()));
                self.mount.push(MountItem::ScrollContent { id, size });
            }
            if let Some(layout) = node.layout {
                // Every frame is sent again.
                self.layout.mark_dirty(layout);
            }
            // Replay pixel-based sticky state without clearing the lists'
            // bookkeeping (which would restack their existing cells).
            // If layout changes the logical ranges, its later item wins.
            let ranges = self.sticky_ranges(key);
            if !ranges.is_empty() {
                self.mount.push(MountItem::StickyCells {
                    id,
                    cells: ranges
                        .into_iter()
                        .map(|r| StickyCell {
                            cell: r.cell,
                            start: Points(r.start),
                            end: Points(r.end),
                            offset: r.offset,
                            pinned: r.pinned,
                        })
                        .collect(),
                });
            }
        }
        self.needs_layout = true;
    }
}

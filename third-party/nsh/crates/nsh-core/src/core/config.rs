//! Construction, configuration and service injection.

use super::*;

impl<M: TextEngine> Core<M> {
    pub(super) fn with_engine(text_engine: M, viewport: Size<Points>) -> Self {
        let mut layout = LayoutTree::with_capacity(256);
        layout.set_replaced(LeafContext::is_image);
        let root_layout = layout.new_leaf(root_style(viewport));
        let mut nodes = Slab::with_capacity(256);
        let base_inherited = Rc::new(Inherited::default());
        let mut root = Node::new(ROOT_ID, Kind::View, &base_inherited);
        root.layout = Some(root_layout);
        // The platform owns the root view.
        root.created = true;
        let root = nodes.insert(root) as Key;
        layout.set_tag(root_layout, root);
        // The root's size is the viewport's, in a terminal too.
        layout.set_role(
            root_layout,
            terminal_layout::Role {
                root: true,
                ..terminal_layout::Role::default()
            },
        );
        let mut slots = crate::id_table::IdTable::new();
        slots.insert(ROOT_ID as usize, root);
        Self {
            nodes: measure::Nodes::new(nodes),
            admitted_id_extent: slots.extent(),
            slots,
            layout,
            text_engine: Rc::new(crate::text::UiScaled::new(text_engine)),
            geometry_engine: None,
            geometries: Default::default(),
            measure_cache: MeasureCache::default(),
            resizing_commit: 0,
            resize_settling: false,
            work: WorkCounts::default(),
            phase_clock: PhaseClock::default(),
            pending_text: Vec::new(),
            source_texts: Vec::new(),
            text_sources: rustc_hash::FxHashMap::default(),
            source_providers: Vec::new(),
            #[cfg(test)]
            source_geometry_walks: 0,
            attachment_blocks: Vec::new(),
            max_nodes: usize::MAX,
            fold_runs: true,
            access: Arc::default(),
            base_url: None,
            media_files: Arc::default(),
            canvas_images: Default::default(),
            denied: Default::default(),
            unparented_nodes: 0,
            unparented_seq: 0,
            newly_unparented: Vec::new(),
            windows: Default::default(),
            window_ids: Default::default(),
            runs: Default::default(),
            folded: Default::default(),
            // Until the host or app sets one: a bare core keeps running
            // (the engine sets the default `"platform"` and any explicit
            // `application.quitMode` before the app runs).
            quit_mode: None,
            default_quit_mode: crate::desktop::QuitMode::Explicit,
            main_window_options: None,
            launch_defaults_applied: false,
            launch_window: None,
            first_window_size: None,
            keep_main_placement: false,
            main_shown: false,
            clipboard: None,
            picker: None,
            window_backend: None,
            audio: None,
            login_item: None,
            components: components::Components::for_viewport(viewport),
            lists: Vec::new(),
            parent_lists: Vec::new(),
            outer_moved: false,
            outer_geometry_changed: false,
            extent_changed: false,
            culls_content: true,
            culling: Vec::new(),
            cull_dirty: false,
            reach: crate::animation::Reach::default(),
            cull_made: false,
            cells_framed: false,
            cull_scratch: Vec::new(),
            cull_reclaim_stack: Vec::new(),
            cull_reclaim_order: Vec::new(),
            overlay_scratch: Vec::new(),
            cull_epoch: 0,
            reclaim_epoch: 0,
            cull_settled: Default::default(),
            cull_settled_epoch: u64::MAX,
            cull_settled_reclaim_epoch: u64::MAX,
            cull_settled_holders: Vec::new(),
            cull_walking: false,
            columns: rustc_hash::FxHashMap::default(),
            hit_epoch: 0,
            hit_columns: std::cell::RefCell::new(measure::HitColumns::default()),
            pace: pace::Pace::default(),
            list_motion: list_motion::ListMotion::default(),
            placeholders: Vec::new(),
            placeholder_born: rustc_hash::FxHashMap::default(),
            asked_rows: Vec::new(),
            rust_rows: rustc_hash::FxHashMap::default(),
            rust_asked: Vec::new(),
            placeholders_resized: false,
            attachments_resized: false,
            attachments_fitted: Vec::new(),
            containers: Vec::new(),
            left_containers: 0,
            outer_asked: Vec::new(),
            retracted_list_scroll: false,
            edge_pinned: Vec::new(),
            sticky_views: Vec::new(),
            sticky_nodes: Vec::new(),
            sticky_scrollers: Vec::new(),
            builtin_scrollbars: None,
            scrollbars_pending: Vec::new(),
            watched_inputs: Vec::new(),
            measure_seen: Vec::new(),
            measure_ran: Vec::new(),
            measure_runs: Vec::new(),
            fitted_pending: Vec::new(),
            font_sized_pending: Vec::new(),
            font_sized_readers: 0,
            decorated: Vec::new(),
            sticky_changed: false,
            followers: Vec::new(),
            shared: shared::SharedElements::default(),
            relators: relations::Relators::default(),
            follow_changed: false,
            sticky_warned: false,
            inset_warned: false,
            text_outside_warned: Default::default(),
            shaders: Default::default(),
            detached_shader_refusals: Vec::new(),
            web_unchecked: Default::default(),
            transition_starts: Vec::new(),
            pictured: Default::default(),
            unlinked_from: Vec::new(),
            roots: Vec::new(),
            modal_count: 0,
            modals_dirty: false,
            accessories: Default::default(),
            header_heights: std::cell::Cell::new((Points(44.0), Points(96.0))),
            header_heights_source: std::cell::RefCell::new(None),
            safe_area: EdgeInsets::default(),
            overlay_bounds: Vec::new(),
            snap_to_window_margin: crate::overlay::DEFAULT_SNAP_TO_WINDOW_MARGIN,
            list_binds: Vec::new(),
            kept_lists: Vec::new(),
            selection_kept: Vec::new(),
            kept_scratch: Vec::new(),
            paced_lists: Vec::new(),
            paced_scratch: Vec::new(),
            events: Vec::new(),
            list_content_changed: Vec::new(),
            input_content_changed: Vec::new(),
            cells_scratch: Vec::new(),
            awaiting_renders: Vec::new(),
            root,
            viewport,
            mount: Vec::new(),
            reorder_batch: None,
            track_tree_order: false,
            tree_order_changed: false,
            tree_order_on_restack: false,
            z_restacked: false,
            tab_places_stale: false,
            key_ancestry_dirty: false,
            mount_projected: false,
            batches: 0,
            retags: None,
            detached_parents: Vec::new(),
            commands: Vec::new(),
            focus_back: None,
            focus_origins: Vec::new(),
            hot_updates: false,
            hot_focus: None,
            pointer_focus_back: None,
            layout_animation: None,
            scoped_layout: Vec::new(),
            resized: Vec::new(),
            restructured: Vec::new(),
            env_styled: Default::default(),
            parent_cornered: Default::default(),
            env_scratch: Vec::new(),
            keyboard_moved: false,
            status_bar_nodes: Vec::new(),
            status_bars_moved: false,
            orientation_pages: Vec::new(),
            orientations_shown: 0,
            pointer_none_classes: 0,
            pointer_pending: Vec::new(),
            pending_overflow: BinaryHeap::new(),
            focus: None,
            focus_chain: Vec::new(),
            focus_scratch: Vec::new(),
            focus_moved: false,
            blur_held: false,
            disabled_focus: false,
            blur_told: None,
            focus_within_changed: false,
            modality: None,
            focus_visible: false,
            focus_by_keyboard: false,
            focus_by_pointer: false,
            pointer_keymap: None,
            restoring_modal_focus: false,
            modals_opened: Vec::new(),
            modals_awaiting_content: Vec::new(),
            modal_focus_given: None,
            focus_visible_on: None,
            focus_visible_moved: false,
            projected_focus: Vec::new(),
            pressed_impulses: Vec::new(),
            passed_hovers: Default::default(),
            fixed_changed: Vec::new(),
            zero_advances: Default::default(),
            waiting_fonts: Vec::new(),
            ch_styled: Vec::new(),
            ch_readers: 0,
            color_changed: Vec::new(),
            font_scale: 1.0,
            font_weight_offset: 0,
            ui_scale: 1.0,
            ui_scaled: Default::default(),
            default_font: None,
            base_inherited,
            shared_passes: None,
            inheriting: Vec::new(),
            queue: Vec::new(),
            remeasure: Vec::new(),
            position_parents: Vec::new(),
            positional_parents: Default::default(),
            spacing_moved: Vec::new(),
            context_menu_fallbacks: Default::default(),
            needs_layout: true,
            tailwind: Tailwind::new(),
            resolved_styles: rustc_hash::FxHashMap::default(),
            restyling_bound: false,
            #[cfg(test)]
            resolve_uncached: false,
            class_env: ClassEnvironment::default(),
            window_class_readers: Default::default(),
            appearance: crate::platform::Appearance::System,
            system_dark: false,
            overlays: Vec::new(),
            overlay_state: overlay::Overlays::default(),
            drag: drag::DragState::default(),
            #[cfg(not(target_arch = "wasm32"))]
            videos: Default::default(),
            #[cfg(not(target_arch = "wasm32"))]
            audio_players: Default::default(),
            #[cfg(not(target_arch = "wasm32"))]
            temp_session: None,
        }
    }

    /// Sets the height of the platform's screen header bar, normal and with
    /// a large title (status bar excluded).
    pub fn set_header_heights(&mut self, normal: Points, large: Points) {
        self.header_heights_source.get_mut().take();
        if self.header_heights.replace((normal, large)) != (normal, large) {
            // Whether a screen's header slot is a root view of its own.
            self.nodes.invalidate_pages();
            self.needs_layout = true;
        }
    }

    /// Measures the header bar's heights with `source` once, when a layout
    /// first places content below a native header, in place of the heights
    /// set so far. For a platform where measuring is slow: an app whose
    /// first screen shows no native header starts without waiting for it.
    /// The heights set so far still say whether the platform has a header
    /// ([`crate::NO_NATIVE_HEADER`]). Platform plumbing, not app API.
    #[doc(hidden)]
    pub fn __set_header_heights_source(&mut self, source: crate::HeaderHeightsSource) {
        *self.header_heights_source.get_mut() = Some(source);
    }

    /// The header bar's heights, measured now if they are not known yet.
    pub(super) fn header_heights(&self) -> (Points, Points) {
        if let Some(source) = self.header_heights_source.take() {
            self.header_heights.set(source());
        }
        self.header_heights.get()
    }

    /// Sets the surface's safe-area insets.
    pub fn set_safe_area(&mut self, insets: EdgeInsets) {
        if self.safe_area != insets {
            self.safe_area = insets;
            self.needs_layout = true;
        }
    }

    /// Where the root view's anchored overlays may be placed, in its
    /// coordinates, when the platform shows them beyond the root view: the
    /// web's `overlays: "viewport"` draws them over the browser window, so
    /// this is the window's rectangle (less its safe area) relative to the
    /// container. They are placed and flipped within it, less their
    /// `margin`, rather than within the root view's safe area. `None` (the
    /// default) keeps them to the root view. Overlays without an anchor
    /// and those of modals are laid out as before.
    pub fn set_overlay_area(&mut self, area: Option<crate::geometry::Bounds<Points>>) {
        self.set_root_overlay_area(ROOT_ID, area);
    }

    /// Where root view `root`'s anchored overlays may be placed, in its
    /// coordinates, when the platform shows them beyond that root view, as
    /// [`Core::set_overlay_area`] for the surface's root view: a desktop
    /// that shows a window's overlays in popup windows of their own gives
    /// the work area of the window's display. `root` is the surface's root
    /// view or a modal's (a window of the app's own). `None` keeps them to
    /// the root view.
    #[doc(hidden)]
    pub fn set_root_overlay_area(
        &mut self,
        root: NodeId,
        area: Option<crate::geometry::Bounds<Points>>,
    ) {
        self.set_overlay_room(root, area.map(overlay::OverlayRoom::Area));
    }

    /// Root view `root`'s platform shows its anchored overlays beyond it
    /// and places them itself, where only it knows the screen: a Wayland
    /// compositor keeps a window's position to itself and places a popup
    /// against a box in the window, flipping or sliding it to keep it on
    /// screen. The core lays each out in `room` (the size of the display,
    /// less the overlay's `margin`), places it on its side of its anchor as
    /// if nothing were in the way and gives the platform that anchor and
    /// side ([`crate::ViewProps::overlay_anchor`], with
    /// [`crate::ViewProps::beyond_root`]); the platform tells where it went
    /// ([`Core::set_overlay_placed`]). `None` keeps them to the root view.
    #[doc(hidden)]
    pub fn set_root_overlay_room(&mut self, root: NodeId, room: Option<Size<Points>>) {
        self.set_overlay_room(root, room.map(overlay::OverlayRoom::PlacedByPlatform));
    }

    pub(super) fn set_overlay_room(&mut self, root: NodeId, room: Option<overlay::OverlayRoom>) {
        let at = self.overlay_bounds.iter().position(|(r, _)| *r == root);
        match (at, room) {
            (Some(i), Some(room)) if self.overlay_bounds[i].1 == room => return,
            (Some(i), Some(room)) => self.overlay_bounds[i].1 = room,
            (Some(i), None) => {
                self.overlay_bounds.swap_remove(i);
            }
            (None, Some(room)) => self.overlay_bounds.push((root, room)),
            (None, None) => return,
        }
        // Their room changed: laid out and placed again. With none shown
        // the next one is placed in it as it shows.
        if self.anchored_overlay_shown_in(root) {
            self.needs_layout = true;
        }
    }

    /// The distance the overlays without a `margin` of their own (menus,
    /// popovers, tooltips, popups) keep from the edges of the window's
    /// safe area ([`crate::element::set_snap_to_window_margin`]): they are placed,
    /// flipped and shrunk within it, so none touches the window's edge.
    pub fn set_snap_to_window_margin(&mut self, margin: Points) {
        let margin = Points(margin.0.max(0.0));
        if self.snap_to_window_margin == margin {
            return;
        }
        self.snap_to_window_margin = margin;
        for (_, node) in self.nodes.iter_mut() {
            if let Some(root) = node.root.as_mut()
                && let Some(overlay) = root.overlay.as_mut()
                && !overlay.margin_set
            {
                overlay.placed = None;
                root.laid_out = None;
            }
        }
        self.needs_layout = true;
    }

    /// The platform presents root `id` (a modal) at `size`, with `insets`
    /// of it covered by system UI.
    pub fn set_root_size(&mut self, id: NodeId, size: Size<Points>, insets: EdgeInsets) {
        let Ok(key) = self.key(id) else { return };
        if let Some(root) = self.nodes[key as usize].root.as_mut()
            && (root.reported != Some(size) || root.insets != insets)
        {
            root.reported = Some(size);
            root.insets = insets;
            self.needs_layout = true;
        }
    }

    /// The platform measured where the content of screen `id` starts below
    /// the header it shows (`None`: estimate it from the bar's height and
    /// the safe area). Used for screens that lay their content out below
    /// the header (not large titles or transparent headers).
    pub fn set_screen_header(&mut self, id: NodeId, height: Option<Points>) {
        let Ok(key) = self.key(id) else { return };
        let height = height.map(|h| h.0).filter(|h| h.is_finite() && *h >= 0.0);
        if let Some(root) = self.nodes[key as usize].root.as_mut()
            && root.header != height
        {
            root.header = height;
            self.needs_layout = true;
        }
    }

    /// Sets the user's preferred text size (1.0 is the default): text that
    /// allows font scaling is laid out again.
    pub fn set_font_scale(&mut self, scale: f32) {
        let scale = if scale.is_finite() && scale > 0.0 {
            scale
        } else {
            1.0
        };
        if scale == self.font_scale {
            return;
        }
        self.font_scale = scale;
        self.ch_changed(self.root);
        self.font_sized_changed(self.root);
        self.relayout_text();
    }

    /// Sets the user's preferred text weight offset (-200..=200; 0 is the
    /// default): every text and input is laid out again with each span's
    /// weight shifted and clamped to 100..=900.
    pub fn set_font_weight_offset(&mut self, offset: i16) {
        let offset = offset.clamp(-200, 200);
        if offset == self.font_weight_offset {
            return;
        }
        self.font_weight_offset = offset;
        self.ch_changed(self.root);
        self.relayout_text();
    }

    /// Sets the font text is drawn with unless it sets its own (the
    /// tokens' `font-sans`): text is laid out again.
    pub(crate) fn set_default_font(&mut self, family: Option<crate::style::FontFamily>) {
        if family == self.default_font {
            return;
        }
        self.default_font = family;
        self.base_inherited = Rc::new(Inherited {
            style: self.base_text_style(),
            ..Inherited::default()
        });
        self.inherit(self.root, self.base_inherited.clone());
        self.ch_changed(self.root);
        self.relayout_text();
    }

    /// Lays every text and input out again.
    pub(super) fn relayout_text(&mut self) {
        let blocks: Vec<(Key, Kind)> = self
            .nodes
            .iter()
            .filter(|(_, n)| matches!(n.kind, Kind::Text | Kind::Input) && !n.inline)
            .map(|(k, n)| (k as Key, n.kind))
            .collect();
        for (key, kind) in blocks {
            if kind == Kind::Text {
                self.mark(key, dirty::TEXT_BUILD);
            } else {
                self.measure_input(key);
                self.mark(key, dirty::INPUT);
            }
        }
    }

    /// The pixel ratio went from `old` to `new`: the images whose variant
    /// changes are sent again (their layout does not change).
    pub(super) fn repick_images(&mut self, old: f32, new: f32) {
        let changes = |s: &Option<ImageSource>| {
            s.as_ref()
                .is_some_and(|s| !s.scales.is_empty() && s.variant(old) != s.variant(new))
        };
        let images: Vec<Key> = self
            .nodes
            .iter()
            .filter(|(_, n)| {
                n.rare()
                    .image
                    .as_ref()
                    .is_some_and(|i| changes(&i.source) || changes(&i.options.placeholder))
            })
            .map(|(k, _)| k as Key)
            .collect();
        for key in images {
            self.mark(key, dirty::IMAGE);
        }
    }

    /// Number of live nodes, including the root.
    pub fn node_count(&self) -> usize {
        self.nodes.len()
    }

    /// How many node ids the core's id table has room for: far above
    /// [`Self::node_count`] when the ids of nodes that are gone still take
    /// room (diagnostics).
    pub fn node_id_room(&self) -> usize {
        self.slots.len()
    }

    /// Sets what the app may reach: remote images, canvas images, video
    /// sources, web views and the status bar are checked against it.
    pub fn set_access(&mut self, access: Arc<crate::access::Access>) {
        // `open_window` checks windows as `Window.open` does.
        {
            let _entered = self.components.runtime.enter();
            crate::element::global::<crate::element::desktop::WindowAccess>()
                .set(crate::element::desktop::WindowAccess(Some(access.clone())));
        }
        self.components.runtime.set_access(access.clone());
        self.access = access;
        self.canvas_images.clear();
    }

    /// Sets the URL media sources starting with `//` resolve against, whose
    /// scheme they take (the page's on the web, as `fetch`'s relative
    /// URLs). Without one such a source names no URL, and only an app
    /// without capabilities loads it ([`crate::access::Access::media_url`]).
    /// A base marks a page: with one, `/x` and relative paths are the
    /// page's, not local files, so only pages set one.
    pub fn set_base_url(&mut self, url: Option<Arc<str>>) {
        self.base_url = url;
        self.canvas_images.clear();
    }

    /// Sets the `capabilities.fs.read` roots the app's local media files
    /// (absolute paths, `file:` URLs) are read under; without them such a
    /// source of an app with capabilities loads nothing
    /// ([`crate::access::Access::media_url`]).
    pub fn set_media_files(&mut self, files: Arc<crate::access::MediaFiles>) {
        self.media_files = files;
        self.canvas_images.clear();
    }

    /// Sets what the core's own image loads (an [`crate::element::svg`]'s
    /// bytes) go through: the app's bundled files, access policy and disk
    /// cache. Without it they read inline bytes, files and `asset:/` URIs
    /// of no base only.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn set_image_context(&mut self, context: crate::image::loader::Context) {
        crate::image::loader::set_context(context);
    }

    /// Serves the app's clipboard calls from `backend` instead of the
    /// platform's clipboard (`None`: the platform's, the default).
    pub fn set_clipboard(&mut self, backend: Option<Arc<dyn crate::clipboard::ClipboardBackend>>) {
        self.clipboard = backend;
    }

    /// Answers the app's picks (`Picker.pickImages`) with `backend`, an
    /// embedding app's own picker or a test's files, instead of showing the
    /// platform's picker (`None`: the platform's, the default).
    pub fn set_picker(&mut self, backend: Option<Arc<dyn crate::picker::PickerBackend>>) {
        self.picker = backend;
    }

    /// Sets an explicit quit mode when the app's last window closes
    /// (`nsh.json` `application.quitMode`, `Application.setQuitMode`).
    /// Overrides the implicit main window's default quit-on-close behavior.
    pub fn set_quit_mode(&mut self, mode: crate::desktop::QuitMode) {
        self.quit_mode = Some(mode);
    }

    /// Sets the host's default quit mode when the app has not explicitly
    /// configured one: explicit `<Window>` scenes follow this mode, while a
    /// plain root's implicit main window still quits on close. Engine
    /// plumbing, not app API.
    #[doc(hidden)]
    pub fn __set_default_quit_mode(&mut self, mode: crate::desktop::QuitMode) {
        self.default_quit_mode = mode;
    }

    /// Overrides the content size of the first `WindowKind::Normal` app
    /// window opened this run (unless it restores kept bounds), so
    /// `nsh test --target` honors `open(entry, { width, height })` over
    /// `<Window defaultSize>` and `nsh.json`'s `window.defaultSize`.
    /// Test-harness plumbing, not app API.
    #[doc(hidden)]
    pub fn __set_first_window_size(&mut self, size: Size<Points>) {
        self.first_window_size = (size.width.0.is_finite()
            && size.height.0.is_finite()
            && size.width.0 > 0.0
            && size.height.0 > 0.0)
            .then_some(size);
    }

    /// The main window's launch-time options (nsh.json `"window"`): its
    /// attributes go to the main window with the next commit, as
    /// `currentWindow().set()` sends them (capabilities apply); with
    /// `restoreBounds` its placement is kept from then on as the platform
    /// reports it (the environment's window state), for the next launch
    /// to open it there ([`crate::desktop::MainWindowOptions::kept_placement`]).
    /// Set it after the environment ([`Core::set_environment`]): a surface
    /// without a window, a phone's, takes no attributes.
    pub fn set_main_window(&mut self, options: &crate::desktop::MainWindowOptions) {
        self.main_window_options = Some(options.clone());
        self.keep_main_placement = options.restore_bounds;
        self.main_shown |= options.visible_at_launch();
        if let Some(state) = self.components.environment.window_state {
            self.keep_window_placement(crate::ROOT_ID, &state);
        }
        if options.attributes.is_empty() {
            return;
        }
        // The launch defaults are the host's, read before the app runs:
        // they are not the sandboxed app acting on the main window.
        if self.key(crate::ROOT_ID).is_ok() {
            self.window_command(
                crate::ROOT_ID,
                crate::desktop::DesktopCommand::SetAttributes(Box::new(options.attributes.clone())),
                true,
            );
        }
    }

    /// Opens and applies the app's windows of its own with `backend`, an
    /// embedding host's windows or a test's fake, instead of the platform
    /// (`None`: the platform's, the default). The main window's commands
    /// stay with the platform.
    pub fn set_window_backend(&mut self, backend: Option<Arc<dyn crate::desktop::WindowBackend>>) {
        self.window_backend = backend;
    }

    /// Plays the app's sound (`Sound`, `AudioPlayer`) with `backend`, an
    /// embedding app's own audio stack or a test's fake, instead of the
    /// platform's (`None`: the platform's, the default).
    pub fn set_audio(&mut self, backend: Option<Arc<dyn crate::audio::AudioBackend>>) {
        self.audio = backend;
    }

    /// Reads and changes the app's login item (`Application.launchAtLogin`)
    /// with `backend`: the platform's, which a standalone app's runner gives,
    /// or a test's fake. `None` (the default): the app has no login item,
    /// it does not launch at login ([`crate::desktop::LoginItemBackend`]).
    pub fn set_login_item(&mut self, backend: Option<Arc<dyn crate::desktop::LoginItemBackend>>) {
        self.login_item = backend.map(crate::desktop::LoginItems::new);
    }

    /// Keeps the app's storage (`nsh/storage`) in `backend`; `None`: in
    /// memory, for the core's life.
    pub fn set_storage(&mut self, backend: Option<Arc<dyn crate::storage::StorageBackend>>) {
        self.components
            .runtime
            .set_storage(crate::storage::Store::new(backend));
    }

    /// The app's data directory used by core services such as updates and
    /// WebView downloads. Use `None` when the core has no data directory.
    pub fn set_data_dir(&mut self, dir: Option<std::path::PathBuf>) {
        self.components.runtime.set_data_dir(dir);
    }

    /// The app as it was built, what [`crate::element::app_info`] answers
    /// (a Rust app's root's, [`crate::element::Root::app_info`]); `None`:
    /// the runner has none (a TSX app's is JS's `appInfo()`).
    pub fn set_app_info(&mut self, info: Option<crate::platform::AppInfo>) {
        self.components.runtime.set_app_info(info);
    }

    /// What Rust code checks for updates with
    /// ([`crate::runtime::prompt_for_update`]); `None`: the app does not
    /// update. A JS app's VM gets its own ([`crate::element::System`]).
    pub fn set_updater(
        &mut self,
        updater: Option<std::sync::Arc<dyn crate::runtime::UpdaterHost>>,
    ) {
        self.components.runtime.set_updater(updater);
    }

    /// Warns (once per page) of a `NavPage` put anywhere but in a
    /// `NavStack`: only a stack shows its pages, so it would be blank.
    pub(super) fn warn_misplaced_page(&mut self, parent: NodeId, child: NodeId) {
        let (Ok(p), Ok(c)) = (self.key(parent), self.key(child)) else {
            return;
        };
        if self.nodes[c as usize].kind == Kind::Screen && self.nodes[p as usize].kind != Kind::Stack
        {
            self.deny(format!(
                "a `NavPage` (node {child}) is rendered outside a `NavStack`: it is not shown; \
                 render it from a `NavStack`'s route, or use a `View`"
            ));
        }
    }

    /// Logs (once) that the app was refused `what`.
    pub(super) fn deny(&mut self, what: String) {
        if self.denied.len() < 256 && self.denied.insert(what.clone()) {
            log::warn!(target: "js", "{what}");
        }
    }

    /// Caps the number of nodes (each may hold a native view, whose memory
    /// no JS heap limit covers): creating more is a fatal [`ApplyError`].
    pub fn set_max_nodes(&mut self, max: usize) {
        self.max_nodes = max.max(1);
    }
}

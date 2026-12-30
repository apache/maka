//! Window commands, placement and sizing.

use super::*;

impl<M: TextEngine> Core<M> {
    /// A command about window `id` (its root node): attributes join its
    /// record ([`Core::flush_windows`] sends what changed), opening one is
    /// checked against the capabilities and resolved, a placement is fitted
    /// on the displays there are.
    pub(super) fn window_command(
        &mut self,
        id: NodeId,
        command: crate::desktop::DesktopCommand,
        launch: bool,
    ) {
        use crate::desktop::{
            DesktopCommand, WindowLevel, WindowPlacement, WindowRequest,
            window::{WindowRecord, placement_key},
        };
        match command {
            // The quit mode reaches past the app's view, as quitting does:
            // a sandboxed app without `application` keeps the platform's.
            DesktopCommand::SetQuitMode(_) if !self.access.allows_application() => {
                self.deny(
                    "the application (its main window, menu, tray, global shortcuts, quitting and restarting) is not granted: add `\"application\": true` to capabilities in nsh.json".into(),
                );
            }
            // nsh.json's launch attributes are the host's, applied before
            // the app runs; the app's own sets still need `application`.
            DesktopCommand::SetAttributes(_)
                if id == crate::ROOT_ID && !launch && !self.access.allows_application() =>
            {
                self.deny(
                    "the application (its main window, menu, tray, global shortcuts, quitting and restarting) is not granted: add `\"application\": true` to capabilities in nsh.json".into(),
                );
            }
            DesktopCommand::Request(WindowRequest::SetPlacement(_))
                if id == crate::ROOT_ID && !self.access.allows_application() =>
            {
                self.deny(
                    "the application (its main window, menu, tray, global shortcuts, quitting and restarting) is not granted: add `\"application\": true` to capabilities in nsh.json".into(),
                );
            }
            DesktopCommand::SetAttributes(_) if !self.has_window() => {
                log::debug!("window attributes of view {id}: the surface has no window");
            }
            DesktopCommand::SetAttributes(mut attributes) => {
                attributes.sanitize();
                let denied = self.access.deny_window_attributes(&mut attributes);
                if !denied.is_empty() {
                    self.deny(format!(
                        "nsh/desktop: the window attributes {} are not granted by capabilities.windows: left as they are",
                        denied.join(", ")
                    ));
                }
                // Fitting the content or not lays the window's root out
                // again ([`Core::fit_window`]).
                if attributes.size_to_content.is_some()
                    && let Ok(key) = self.key(id)
                    && let Some(layout) = self.nodes[key as usize].layout
                {
                    self.layout.mark_dirty(layout);
                    self.needs_layout = true;
                }
                let window = self.windows.entry(id).or_default();
                let repaint = attributes
                    .background_color
                    .is_some_and(|color| color != window.background_color());
                window.pending.merge(&attributes);
                if repaint && let Ok(key) = self.key(id) {
                    self.mark(key, dirty::VIEW);
                }
            }
            DesktopCommand::SetQuitMode(mode) => {
                self.quit_mode = Some(mode);
            }
            DesktopCommand::OpenWindow(mut open) => {
                let options = &mut open.options;
                // `Window.open` checked it already and threw; this guards
                // every other way in.
                // NSH's own windows (the update prompt) are not the app's:
                // they neither need the grant nor count toward its `max`.
                let open_now = self
                    .window_ids
                    .values()
                    .filter(|(node, _)| {
                        *node != id
                            && self.key(*node).is_ok()
                            && !self.windows.get(node).is_some_and(|w| w.builtin)
                    })
                    .count();
                // The first app window of the run inherits nsh.json's
                // `"window"` launch defaults and the host's size: the host is
                // invisible, so those defaults describe the window the app
                // shows first. A later window after every one closed opens
                // as it asked, not as the launch defaults say. A window
                // taking that window's id in the commit that closes it (a
                // hot update of the entry) replaces it, so it inherits them
                // again. The closing one may still be in the tree here; the
                // end of the commit takes its id back (`flush_windows`).
                let replaces_launch_window = self.launch_window.is_some()
                    && self.window_ids.get(&options.id).map(|(node, _)| *node)
                        == self.launch_window;
                let launch = !self.launch_defaults_applied || replaces_launch_window;
                if launch {
                    if let Some(defaults) = self.main_window_options.clone() {
                        if options.default_size.is_none() {
                            options.default_size = defaults.default_size;
                        }
                        if options.default_position.is_none() {
                            options.default_position = defaults.default_position;
                        }
                        if options.display.is_none() {
                            options.display = defaults.display;
                        }
                        if options.default_mode.is_none() {
                            options.default_mode = defaults.default_mode;
                        }
                        if !options.restore_bounds {
                            options.restore_bounds = defaults.restore_bounds;
                        }
                        let mut attributes = defaults.attributes;
                        attributes.merge(&options.attributes);
                        options.attributes = attributes;
                    }
                    if let Some(state) = self.components.environment.window_state {
                        if options.default_size.is_none() {
                            options.default_size = Some(state.content_bounds.size);
                        }
                        if options.default_position.is_none() {
                            options.default_position =
                                Some(crate::desktop::WindowPosition::At(state.bounds.origin));
                        }
                    }
                }
                // The implicit first window and NSH's own windows can open
                // without a grant, but an inherited ScreenSaver level needs one.
                if open.implicit || options.builtin {
                    if let Some(level @ WindowLevel::ScreenSaver) = options.attributes.level
                        && !self.access.allows_window_level(level)
                    {
                        options.attributes.level = None;
                        self.deny(
                            "nsh/desktop: `screenSaver` requires a grant in capabilities.windows.levels".into(),
                        );
                    }
                } else if let Err(message) =
                    self.access
                        .check_window(options.kind, &options.attributes, open_now)
                {
                    self.deny(format!("nsh/desktop: {message}: the window does not open"));
                    return;
                }
                // A refused first window does not consume the launch
                // defaults: the next admitted window still gets them.
                self.launch_defaults_applied = true;
                if launch {
                    self.launch_window = Some(id);
                }
                options.attributes.sanitize();
                options.attributes =
                    crate::desktop::WindowAttributes::resolve(options.kind, &options.attributes);
                // `"main"` is a window id like any other: a parent is the
                // window the registry has open under that id.
                open.parent = options
                    .parent
                    .as_deref()
                    .and_then(|parent| self.window_ids.get(parent).map(|(node, _)| *node));
                if options.restore_bounds {
                    let _entered = self.components.runtime.enter();
                    open.placement = crate::storage::Storage::get_item(&placement_key(&options.id))
                        .and_then(|json| serde_json::from_str::<WindowPlacement>(&json).ok())
                        .map(|p| self.components.runtime.fit_window_placement(p));
                }
                // `nsh test --target`: when `open()` gave both `width` and
                // `height`, the first `Normal` app window opens at that size
                // instead of `<Window defaultSize>` or `nsh.json`'s
                // `window.defaultSize`, matching headless runs (#4425). A
                // non-`Normal` window opened before it (splash, palette)
                // keeps its own size without consuming the override; a window
                // restoring kept bounds keeps them and consumes the override
                // so later windows keep theirs.
                if options.kind == crate::desktop::WindowKind::Normal
                    && !options.builtin
                    && let Some(viewport) = self.first_window_size.take()
                    && open.placement.is_none()
                {
                    options.default_size = Some(viewport);
                }
                let size = open
                    .placement
                    .map(|p| p.bounds.size)
                    .or(options.default_size);
                self.windows.insert(
                    id,
                    WindowRecord::opened(
                        options.attributes.clone(),
                        size,
                        open.implicit,
                        options.builtin,
                    ),
                );
                if options.attributes.background_color.flatten().is_some()
                    && let Ok(key) = self.key(id)
                {
                    self.mark(key, dirty::VIEW);
                }
                self.window_ids
                    .insert(options.id.clone(), (id, options.restore_bounds));
                self.key_ancestry_dirty = true;
                self.commands.push((
                    id,
                    Command::Desktop(Box::new(DesktopCommand::OpenWindow(open))),
                ));
            }
            // Saved placements go onto the displays there are now, whichever
            // side (Rust or JS) restores them.
            DesktopCommand::Request(WindowRequest::SetPlacement(placement)) => {
                let placement = self.components.runtime.fit_window_placement(placement);
                self.commands.push((
                    id,
                    Command::Desktop(Box::new(DesktopCommand::Request(
                        WindowRequest::SetPlacement(placement),
                    ))),
                ));
            }
            other => self.commands.push((id, Command::Desktop(Box::new(other)))),
        }
    }

    /// Sends each window's attributes that changed since the last commit,
    /// one command per window; forgets the windows whose root is gone.
    pub(super) fn flush_windows(&mut self) {
        if self.windows.is_empty() {
            return;
        }
        let had_windows = !self.window_ids.is_empty();
        let gone: Vec<NodeId> = self
            .windows
            .keys()
            .copied()
            // Released, or out of the tree: a closed window's root that
            // something still holds (a development host keeps the mounted
            // app for hot updates) is not released yet, but it is gone.
            .filter(|&id| {
                !self
                    .key(id)
                    .is_ok_and(|k| id == crate::ROOT_ID || self.nodes[k as usize].parent != NO_KEY)
            })
            .collect();
        let mut closed_implicit = false;
        for id in gone {
            if let Some(record) = self.windows.remove(&id) {
                closed_implicit |= record.implicit;
            }
            self.window_ids.retain(|_, (node, _)| *node != id);
            if self.launch_window == Some(id) {
                self.launch_window = None;
            }
            // Its overlays' room goes with it: a node that takes its id
            // later is no window the platform told of.
            self.overlay_bounds.retain(|(root, _)| *root != id);
        }
        // The last window went: the quit mode decides whether that ends the
        // app. The app's own close path has run by now (its root is gone),
        // and the core's listeners had their turn (a Rust listener turning
        // the mode to `"explicit"` keeps the app running). A JS listener
        // runs in a later commit, after this decision: an app that keeps
        // running with no windows sets `quitMode: "explicit"` before the
        // last close, not from `lastWindowClosed`. A listener that opens a
        // window again does so in the next commit, which by then is not the
        // last window (with the mode `"explicit"`).
        //
        // A plain root's implicit main window has no `<Window>` scenes or
        // reopen flow of its own: unless the app explicitly chose a quit
        // mode, closing it quits on every platform instead of leaving a
        // windowless Dock process on macOS.
        if had_windows && self.window_ids.is_empty() {
            self.last_window_closed();
            let mode = self.quit_mode.unwrap_or(if closed_implicit {
                crate::desktop::QuitMode::LastWindowClosed
            } else {
                self.default_quit_mode
            });
            if mode.quits(self.components.environment.os) {
                self.commands.push((
                    ROOT_ID,
                    Command::Desktop(Box::new(crate::desktop::DesktopCommand::Quit)),
                ));
            }
        }
        let mut ids: Vec<NodeId> = self.windows.keys().copied().collect();
        ids.sort_unstable();
        for id in ids {
            let Some(diff) = self.windows.get_mut(&id).and_then(|r| r.take_diff()) else {
                continue;
            };
            // Before the commit's first request to the window, so a window
            // shown in the commit that set `activate: false` is not activated.
            let at = self
                .commands
                .iter()
                .position(|(to, c)| {
                    *to == id
                        && matches!(c, Command::Desktop(d)
                            if matches!(**d, crate::desktop::DesktopCommand::Request(_)))
                })
                .unwrap_or(self.commands.len());
            self.commands.insert(
                at,
                (
                    id,
                    Command::Desktop(Box::new(crate::desktop::DesktopCommand::SetAttributes(
                        Box::new(diff),
                    ))),
                ),
            );
        }
    }

    /// A window that fits its content (`sizeToContent`), the main one or
    /// one of the app's own: its root was laid out at its content's size on
    /// those sides; the window is sized to it when it changes. The platforms do nothing for
    /// it but carry out the request.
    pub(super) fn fit_window(&mut self, key: Key, layout: LayoutId) {
        let id = self.nodes[key as usize].id;
        let Some(record) = self.windows.get_mut(&id) else {
            return;
        };
        let (width, height) = record.fits();
        if !width && !height {
            record.fitted = None;
            return;
        }
        let laid_out = self.layout.unrounded_layout(layout).size;
        let size = crate::geometry::size(
            Points(laid_out.width.ceil()),
            Points(laid_out.height.ceil()),
        );
        if record.fitted == Some(size) {
            return;
        }
        record.fitted = Some(size);
        self.commands.push((
            id,
            Command::Desktop(Box::new(crate::desktop::DesktopCommand::Request(
                crate::desktop::WindowRequest::SetContentSize {
                    width: width.then_some(size.width),
                    height: height.then_some(size.height),
                },
            ))),
        ));
    }

    /// The size of modal `key`'s root view: what the platform reported
    /// (`set_root_size`), else, for the root of a window of the app's own,
    /// the window's size as the core knows it (its content's with
    /// `sizeToContent`, the placement's or `defaultSize`), else a dialog's
    /// window's: that of the window of the app's own it shows in, or the
    /// main window's. `None`: a window whose size only its platform knows,
    /// laid out at its content's size until the platform reports it, never
    /// at the main window's.
    ///
    /// A dialog in a window of the app's own is first laid out before the
    /// platform reports its size: at the main window's (the surface's,
    /// which an app showing its content in `<Window>` never resizes), its
    /// first frame would show its content placed for that size, as a
    /// side sheet flashing away from its edge (#5124).
    pub(crate) fn root_view_size(&self, key: Key) -> Option<Size<Points>> {
        let node = &self.nodes[key as usize];
        if let Some(size) = node.root.as_ref().and_then(|r| r.reported) {
            return Some(size);
        }
        if self.window_ids.values().any(|(id, _)| *id == node.id) {
            return self.windows.get(&node.id).and_then(|r| r.fitted.or(r.size));
        }
        let window = self.window_of(key);
        if window != crate::ROOT_ID
            && let Ok(window) = self.key(window)
            && let Some(size) = self.root_view_size(window)
        {
            return Some(size);
        }
        Some(self.viewport)
    }

    /// The window node `key` shows in: the root of the nearest window of
    /// the app's own around it, else the main window ([`ROOT_ID`]).
    pub(crate) fn window_of(&self, key: Key) -> NodeId {
        if self.window_ids.is_empty() {
            return crate::ROOT_ID;
        }
        let mut k = self.nodes[key as usize].parent;
        while k != NO_KEY {
            let n = &self.nodes[k as usize];
            if n.kind == Kind::Modal && self.window_ids.values().any(|(node, _)| *node == n.id) {
                return n.id;
            }
            k = n.parent;
        }
        crate::ROOT_ID
    }

    /// The surface is in a window whose attributes its platform applies: a
    /// desktop's (the OSes `nsh/desktop`'s `isAvailable` answers for), or
    /// a browser's page, whose title is the main window's. A mobile surface
    /// is a view in its app's screen: window attributes have nothing to
    /// apply to there, so none are kept or sent.
    pub(super) fn has_window(&self) -> bool {
        let os = self.components.environment.os;
        os.is_desktop() || os == crate::platform::Os::Web
    }

    /// Keeps the placement of window `id` (its root node) a platform
    /// reported, when the app asked to restore its bounds. A main window
    /// hidden since launch (`defaultVisible: false`) is not where the user
    /// left it until it first shows: it has yet to take the mode it opens
    /// in, and GTK has yet to size it. Once it has shown, its reports are,
    /// hidden ones too: one hidden right after a move or resize reports
    /// where it was left only then. (A development host's reload starts a
    /// new core: there such a window shown before the reload counts as
    /// hidden since launch until it shows again.)
    pub(crate) fn keep_window_placement(
        &mut self,
        id: NodeId,
        state: &crate::desktop::WindowState,
    ) {
        if id == crate::ROOT_ID {
            self.main_shown |= state.visible;
            if !self.main_shown {
                return;
            }
        }
        let key = if id == crate::ROOT_ID {
            self.keep_main_placement
                .then(|| crate::desktop::window::placement_key("main"))
        } else {
            self.window_ids
                .iter()
                .find(|(_, (node, keep))| *node == id && *keep)
                .map(|(key, _)| crate::desktop::window::placement_key(key))
        };
        let Some(key) = key else {
            return;
        };
        if let Ok(json) = serde_json::to_string(&state.placement) {
            let _entered = self.components.runtime.enter();
            if crate::storage::Storage::get_item(&key).as_deref() != Some(json.as_str()) {
                let _ = crate::storage::Storage::set_item(key, json);
            }
        }
    }

    /// The bottom edge of the logical root's in-flow children, in surface points.
    ///
    /// Read after [`Self::commit`] for settled geometry, from the same frames
    /// reported to layout listeners. Detached layout roots (such as overlays
    /// and modals) and fixed or absolutely positioned children do not contribute.
    /// `None` means there is no laid-out in-flow content. This does not run an
    /// intrinsic-size pass or change the viewport.
    pub fn content_height(&self) -> Option<Points> {
        self.nodes[self.root as usize]
            .children
            .iter()
            .filter_map(|&key| {
                let node = self.nodes.get(key as usize)?;
                if node.parent != self.root {
                    return None;
                }
                let layout = node.layout?;
                if node.is_layout_root()
                    || self.layout.displays_none(layout)
                    || matches!(
                        self.layout.style(layout).position,
                        Position::Absolute | Position::Fixed
                    )
                    || node.frame.origin.y.0.is_nan()
                {
                    return None;
                }
                Some(node.frame.origin.y.0 + node.frame.size.height.0)
            })
            .reduce(f32::max)
            .map(Points)
    }
}

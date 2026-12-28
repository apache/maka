//! Modals, keymaps and focus.

use super::*;

impl<M: TextEngine> Core<M> {
    /// A page's `supportedOrientations` (0: none): changed in place, so it
    /// keeps its place among the others.
    pub(super) fn set_page_orientations(&mut self, key: Key, bits: u8) {
        match self.orientation_pages.iter_mut().find(|(k, _)| *k == key) {
            Some(page) if bits != 0 => page.1 = bits,
            Some(_) => self.orientation_pages.retain(|&(k, _)| k != key),
            None if bits != 0 => self.orientation_pages.push((key, bits)),
            None => {}
        }
    }

    /// Sends the orientations of the page that decides them when they
    /// changed (once per commit): the last to get its setting of those in
    /// the tree and displayed, so a page kept in a tab that is not shown
    /// (`display: none`) does not decide while another tab is. Pages with a
    /// setting are few, and the walk is up their ancestors only.
    pub(super) fn sync_orientations(&mut self) {
        if self.orientation_pages.is_empty() && self.orientations_shown == 0 {
            return;
        }
        let bits = self
            .orientation_pages
            .iter()
            .rev()
            .find(|&&(key, _)| self.displayed_in_tree(key))
            .map_or(0, |&(_, bits)| bits);
        if bits != self.orientations_shown {
            self.orientations_shown = bits;
            self.commands
                .push((crate::ROOT_ID, Command::Orientations(bits)));
        }
    }

    /// Whether `key` is in the tree with no `display: none` on it or on any
    /// view above it, across layout roots (a page under a hidden tab).
    pub(super) fn displayed_in_tree(&self, mut key: Key) -> bool {
        while key != NO_KEY {
            if key == self.root {
                return true;
            }
            let node = &self.nodes[key as usize];
            if node.layout.is_some_and(|l| self.layout.displays_none(l)) {
                return false;
            }
            key = node.parent;
        }
        false
    }

    /// Takes the native view of each dialog that is `display: none`, or is
    /// in a view that is, off its parent, and puts it back once it shows
    /// again (#4815). A modal is a layout root of its own that the
    /// platforms present over the whole window as it is inserted (a
    /// presented controller, a full-screen layer), so `display: none`
    /// around it hides nothing of it: it would stay presented, empty once
    /// its overlays leave, and take every touch and the screen reader's
    /// focus. Taken off it is closed as far as the platform knows, the
    /// state in it kept, as an overlay in a hidden view is
    /// ([`Self::sync_overlays`]). Runs when what decides that changed
    /// (`overlay_state.hosts_dirty`); the walk is over the live roots.
    pub(super) fn sync_hidden_modals(&mut self) {
        for i in 0..self.roots.len() {
            let key = self.roots[i];
            let node = &self.nodes[key as usize];
            let parent = node.parent;
            if node.kind != Kind::Modal
                || !node.created
                || parent == NO_KEY
                || !self.nodes[parent as usize].created
                // A window of the app's own is no dialog in a view.
                || self.window_ids.values().any(|(root, _)| *root == node.id)
            {
                continue;
            }
            let id = node.id;
            let held = node.root.as_ref().is_some_and(|r| r.held);
            let shown = self.displayed_in_tree(key);
            if held == !shown {
                continue;
            }
            if shown {
                let pos = self.nodes[parent as usize]
                    .children
                    .iter()
                    .position(|&c| c == key)
                    .expect("child of parent");
                let before = self.native_before_at(parent, key, pos);
                self.mount.push(MountItem::Insert {
                    parent: self.nodes[parent as usize].id,
                    child: id,
                    before,
                });
                // Shown again, it takes the keyboard focus as it did
                // opening.
                self.modals_opened.push((key, id));
            } else {
                self.mount.push(MountItem::Remove { id });
                self.restoring_modal_focus = true;
            }
            if let Some(root) = self.nodes[key as usize].root.as_mut() {
                root.held = !shown;
            }
            self.dirty_overlay_watch();
            self.queue_overlays_in(key, true);
            self.note_restructured(parent);
        }
    }

    /// Whether `key`, made and about to be inserted natively, is a dialog
    /// that is `display: none` or in a view that is: it waits, held, to be
    /// presented until it shows (`sync_hidden_modals`), instead of being
    /// presented and taken off again in one batch.
    pub(super) fn hold_hidden_modal(&mut self, key: Key) -> bool {
        let node = &self.nodes[key as usize];
        if node.kind != Kind::Modal
            || self.window_ids.values().any(|(root, _)| *root == node.id)
            || self.displayed_in_tree(key)
        {
            return false;
        }
        if let Some(root) = self.nodes[key as usize].root.as_mut() {
            root.held = true;
        }
        true
    }

    /// How many views are above `key` and `key` itself (1 for a view with
    /// no parent), or `None` when `ancestor` is one of them.
    pub(super) fn depth_outside(&self, ancestor: Key, mut key: Key) -> Option<u32> {
        let mut depth = 0;
        while key != NO_KEY {
            if key == ancestor {
                return None;
            }
            depth += 1;
            key = self.nodes[key as usize].parent;
        }
        Some(depth)
    }

    /// Counts how many levels of views are under each view of `key`'s
    /// subtree, keeps each count as that view's [`Node::height`] and returns
    /// `key`'s. Every view of it, not only `key`: [`Self::raise_heights`] stops at the first
    /// view already as high as what came under it, so a view left higher
    /// than it is would keep the views above it from hearing of what grows
    /// under it later.
    pub(super) fn count_heights(&mut self, key: Key) -> u32 {
        self.flush_detached_all();
        // Each view after its parent: from the end, its children are
        // counted before it.
        let mut order = vec![key];
        let mut next = 0;
        while let Some(&at) = order.get(next) {
            next += 1;
            order.extend_from_slice(&self.nodes[at as usize].children);
        }
        for &at in order.iter().rev() {
            let height = self.nodes[at as usize]
                .children
                .iter()
                .map(|&c| self.nodes[c as usize].height + 1)
                .max()
                .unwrap_or(0);
            self.nodes[at as usize].height = height;
        }
        self.nodes[key as usize].height
    }

    /// The app's keymap as mounted: with how the focus came
    /// (`Keymap::pointer_focus`) when a binding asks for
    /// it, kept to mount again as the focus moves (`sync_pointer_keymap`).
    pub(super) fn keymap_with_focus(
        &mut self,
        keymap: Arc<crate::keymap::Keymap>,
    ) -> Arc<crate::keymap::Keymap> {
        if !keymap.takes_over_pointer_focus() {
            self.pointer_keymap = None;
            return keymap;
        }
        let pointer = self.focus.is_some() && self.focus_by_pointer;
        let mounted = Arc::new((*keymap).clone().with_pointer_focus(pointer));
        self.pointer_keymap = Some((keymap, pointer));
        mounted
    }

    /// A batch carries one keymap: each item holds the whole table, so
    /// the last replaces the ones before it, and a platform rebuilds its
    /// shortcuts once however many bindings changed in the commit.
    pub(super) fn drop_superseded_keymaps(&mut self) {
        let Some(last) = self
            .mount
            .iter()
            .rposition(|m| matches!(m, MountItem::Keymap(_)))
        else {
            return;
        };
        let mut at = 0;
        self.mount.retain(|m| {
            let i = at;
            at += 1;
            i == last || !matches!(m, MountItem::Keymap(_))
        });
    }

    /// The focus a pointer gave came or went: the keymap whose bindings
    /// ask for it is mounted again, so the platform matches the next keys
    /// with it. One item per move, only for an app that asks.
    pub(super) fn sync_pointer_keymap(&mut self) {
        let pointer = self.focus.is_some() && self.focus_by_pointer;
        let Some((keymap, sent)) = &self.pointer_keymap else {
            return;
        };
        if *sent == pointer {
            return;
        }
        let keymap = keymap.clone();
        let mounted = self.keymap_with_focus(keymap);
        self.mount.push(MountItem::Keymap(mounted));
    }

    /// `key` came under its parent: the views above it are as high as it
    /// makes them. Stops at the first that was already: a view is always at
    /// least one higher than each of its children.
    pub(super) fn raise_heights(&mut self, key: Key) {
        let mut height = self.nodes[key as usize].height + 1;
        let mut at = self.nodes[key as usize].parent;
        while at != NO_KEY {
            let node = &mut self.nodes[at as usize];
            if node.height >= height {
                break;
            }
            node.height = height;
            height += 1;
            at = node.parent;
        }
    }

    /// A popup that gives the keyboard focus back to `to` opens
    /// ([`crate::element::ElementRef::focus_back_origin`]): on macOS and
    /// iOS, opened by a pointer, the focus it opened with is where the focus goes back to
    /// (the pointer's press left it there, off the trigger); elsewhere the
    /// trigger takes it back as the pointer's (`pointer_focus_back`);
    /// opened by the keyboard, the trigger takes it back, as before.
    pub(super) fn note_focus_origin(&mut self, to: NodeId) {
        let mut origins = std::mem::take(&mut self.focus_origins);
        // Triggers that are gone leave no note behind (a popup closed by a
        // press outside gives nothing back, so its note stays until then).
        origins.retain(|&(id, _)| id != to && self.key(id).is_ok());
        if self.modality == Some(crate::platform::InputModality::Pointer) {
            origins.push((to, self.focus));
        }
        self.focus_origins = origins;
    }

    /// Whether a press leaves the keyboard focus where it is (macOS and
    /// iOS, as AppKit and UIKit do), so a popup a pointer opened gives it
    /// back where it was. Elsewhere a press focuses the trigger, as native
    /// buttons there do, and closing gives the trigger the focus.
    pub(super) fn press_leaves_focus(&self) -> bool {
        matches!(
            self.components.environment.os,
            crate::platform::Os::MacOs | crate::platform::Os::Ios
        )
    }

    /// The keyboard focus back from the popup `from` (its node, when it is
    /// still there) to `before`, the focus a pointer opened it with: there
    /// when that view is still in the tree and outside the popup, else off
    /// the popup, so its keys go to the app's shortcuts as they did before
    /// it opened.
    pub(super) fn focus_back_to_origin(
        &mut self,
        before: Option<(Key, NodeId)>,
        from: Option<Key>,
    ) {
        let outside = |this: &Self, key: Key| from.is_none_or(|from| !this.is_ancestor(from, key));
        let alive = |this: &Self, (key, id): (Key, NodeId)| {
            this.key(id).is_ok_and(|k| k == key) && this.is_ancestor(this.root, key)
        };
        if let Some((_, id)) = before.filter(|&b| alive(self, b) && outside(self, b.0)) {
            self.commands.push((id, Command::Focus));
        } else if let Some((_, id)) = self.focus.filter(|&(key, _)| !outside(self, key)) {
            self.commands.push((id, Command::Blur));
        }
    }

    /// Repeats before each focus the last props a later round gave its view:
    /// the platforms take the items in order and refuse a focus to a view that
    /// is not focusable yet (a group's next stop, until the group hears that
    /// the one before left). The commands keep their order, and the later
    /// props stay: the views they name (`Accessibility::controls`) may be made
    /// only after the focus. The copy names such a view too early, so a
    /// platform looks it up when the batch is done or when asked, and skips
    /// one that is not there. A focus to an input that is disabled as the
    /// commit ends is dropped, as on the web: AppKit, UIKit and Android
    /// would let it be typed in ([`Self::blur_disabled_input`]).
    pub(super) fn ready_focused(&mut self) {
        let mut at = 0;
        while let Some(item) = self.mount.get(at) {
            if self
                .focused_by(item)
                .is_some_and(|to| self.refuses_focus(to))
            {
                self.mount.remove(at);
                continue;
            }
            if let MountItem::Command {
                id,
                command: Command::Focus | Command::FocusInPlace,
            } = *item
                && let Some(props) = self.mount[at..]
                    .iter()
                    .rfind(|i| matches!(i, MountItem::ViewProps { id: to, .. } if *to == id))
                    .cloned()
            {
                self.mount.insert(at, props);
                at += 1;
            }
            at += 1;
        }
    }

    /// A dialog opening gives the keyboard focus to its first control, as
    /// the web's `<dialog>` and the desktops' dialogs do, unless the focus
    /// is already inside it or goes there in this commit (`autoFocus`, the
    /// app's `focus()`), or the dialog says not to (its `autoFocus={false}`).
    /// Desktops and the web only: a phone would raise its keyboard for a
    /// field.
    pub(super) fn focus_opened_modals(&mut self) {
        // Waiting ones go first; one that opened again starts over.
        let fresh = std::mem::take(&mut self.modals_opened);
        let focus = self.focus;
        let mut opened: Vec<_> = std::mem::take(&mut self.modals_awaiting_content)
            .into_iter()
            .filter(|&(modal, id, was, _)| was == focus && !fresh.contains(&(modal, id)))
            .map(|(modal, id, _, left)| (modal, id, left))
            .collect();
        opened.extend(
            fresh
                .into_iter()
                .map(|(modal, id)| (modal, id, MODAL_CONTENT_COMMITS)),
        );
        if !self.has_window() {
            return;
        }
        for (modal, id, left) in opened {
            // Opened and removed again in the same commit.
            let Some(node) = self.nodes.get(modal as usize).filter(|n| n.id == id) else {
                continue;
            };
            if node.kind != Kind::Modal
                || !node.created
                || node.parent == NO_KEY
                || !self.displayed_in_tree(modal)
                // A window of the app's own is no dialog.
                || self.window_ids.values().any(|(root, _)| *root == node.id)
                || node.root.as_ref().is_some_and(|r| r.keeps_focus)
            {
                continue;
            }
            if self
                .focus
                .is_some_and(|(key, _)| self.is_ancestor(modal, key))
            {
                continue;
            }
            // One to a disabled input goes nowhere (`ready_focused`).
            let inside = |this: &Self, id: NodeId| {
                this.key(id)
                    .is_ok_and(|key| this.is_ancestor(modal, key) && !this.refuses_focus(key))
            };
            let asked = self.commands.iter().any(|(to, c)| {
                matches!(c, Command::Focus | Command::FocusInPlace) && inside(self, *to)
            }) || self.mount.iter().any(|m| {
                matches!(
                    m,
                    MountItem::Command {
                        id: to,
                        command: Command::Focus | Command::FocusInPlace,
                    } if inside(self, *to)
                )
            });
            if asked {
                continue;
            }
            // A field that focuses itself (`autoFocus`) is `Err`.
            match self.first_control(modal) {
                Ok(Some(id)) => {
                    self.commands.push((id, Command::Focus));
                    self.modal_focus_given = Some(id);
                }
                // Nothing to focus yet: its content may come in a later
                // commit, while the focus stays where it was.
                Ok(None) if left > 0 => {
                    self.modals_awaiting_content
                        .push((modal, id, self.focus, left - 1));
                }
                _ => {}
            }
        }
    }

    /// Whether node `key` or a view around it is disabled.
    pub(super) fn disabled_in_tree(&self, mut key: Key) -> bool {
        while key != NO_KEY {
            let node = &self.nodes[key as usize];
            if node.states & crate::tailwind::state::DISABLED != 0 {
                return true;
            }
            // A modal is a focus scope of its own: what disables the view
            // it came from does not disable its controls.
            if node.kind == Kind::Modal {
                break;
            }
            key = node.parent;
        }
        false
    }

    /// The view `item` of the batch gives the keyboard focus to.
    fn focused_by(&self, item: &MountItem) -> Option<Key> {
        match item {
            MountItem::Command {
                id,
                command: Command::Focus | Command::FocusInPlace,
            } => self.key(*id).ok(),
            _ => None,
        }
    }

    /// Blurs the input with the keyboard focus when it, or a view around
    /// it, is disabled: a disabled input takes no text (#7828). AppKit,
    /// UIKit and Android leave the native field focused and editing,
    /// whatever its view says. Asked as a view is disabled and as the focus
    /// comes, which may be after that (a dialog closing gives it back).
    /// Before the commit's own focuses, so those stay; one to an input that
    /// takes it needs no blur, and a phone's keyboard stays up between the
    /// two. One in another window does: AppKit has a first responder in
    /// each.
    pub(super) fn blur_disabled_input(&mut self) {
        let Some(key) = self.focused_input().filter(|&k| self.input_disabled(k)) else {
            return;
        };
        let mut first = None;
        for (at, item) in self.mount.iter().enumerate() {
            let to = self
                .focused_by(item)
                .or_else(|| self.auto_focused_by(item, &self.mount[..at]));
            let Some(to) = to else {
                continue;
            };
            if self.window_of(to) == self.window_of(key) && self.takes_text_now(to) {
                return;
            }
            first.get_or_insert(at);
        }
        let blur = MountItem::Command {
            id: self.nodes[key as usize].id,
            command: Command::Blur,
        };
        self.mount.insert(first.unwrap_or(self.mount.len()), blur);
    }

    /// The input `item` of the batch makes with `autoFocus`: it takes the
    /// focus as it appears, with no command. Later configs repeat the prop,
    /// so one made in `before`, the items ahead of it.
    pub(super) fn auto_focused_by(&self, item: &MountItem, before: &[MountItem]) -> Option<Key> {
        let MountItem::Input { id, config } = item else {
            return None;
        };
        let made = |m: &MountItem| matches!(m, MountItem::Create { id: made, .. } if made == id);
        (config.auto_focus && before.iter().any(made))
            .then(|| self.key(*id).ok())
            .flatten()
    }

    /// Whether `key` is an input that takes the focus and text at once.
    pub(super) fn takes_text_now(&self, key: Key) -> bool {
        let input = self.nodes[key as usize].input.as_ref();
        input.is_some_and(|input| input.config.editable) && self.shows_now(key)
    }

    /// Whether `key` can take the focus at once, as far as it shows. One
    /// hidden or out of the tree does not: Android keeps the focus where it
    /// is until the view shows, and it may never.
    pub(super) fn shows_now(&self, mut key: Key) -> bool {
        if self.out_of_window(key) {
            return false;
        }
        // A popup or a dialog is not in the view the app put it in, so
        // `visibility: hidden` there leaves it shown.
        let mut inside = true;
        while key != NO_KEY {
            let node = &self.nodes[key as usize];
            if (inside && node.view_style.hidden)
                || node.layout.is_some_and(|l| self.layout.displays_none(l))
            {
                return false;
            }
            inside &= !matches!(node.kind, Kind::Modal | Kind::Overlay);
            key = node.parent;
        }
        true
    }

    /// Whether `key` is an input that takes no focus, as it is disabled.
    pub(super) fn refuses_focus(&self, key: Key) -> bool {
        self.nodes[key as usize].kind == Kind::Input && self.input_disabled(key)
    }

    /// Whether `key` or a view around it is disabled. A popup or a dialog
    /// is not in the view the app put it in, as on the platforms: its
    /// search field keeps the focus while the page under it is disabled.
    fn input_disabled(&self, mut key: Key) -> bool {
        while key != NO_KEY {
            let node = &self.nodes[key as usize];
            if node.states & crate::tailwind::state::DISABLED != 0 {
                return true;
            }
            if matches!(node.kind, Kind::Modal | Kind::Overlay) {
                break;
            }
            key = node.parent;
        }
        false
    }

    /// The first view under modal `key` (depth first) the keyboard focus
    /// can go to: an enabled input, or an enabled view that takes presses
    /// or is `focusable`, with no disabled view around it. Not in a hidden
    /// subtree, another modal or an overlay shown elsewhere (or not at
    /// all). An overlay shown in this modal's own root view counts where
    /// the app put it, as in the Tab order: a dialog may draw its panel in
    /// one.
    /// `Err` when an input under it that can take the focus focuses itself
    /// (`autoFocus`). Inline text spans are no target: they have no native
    /// view of their own, as in [`Self::tab_neighbor`].
    pub(super) fn first_control(&self, key: Key) -> Result<Option<NodeId>, ()> {
        let modal = &self.nodes[key as usize];
        let host = modal.id;
        let modal_disabled = modal.states & crate::tailwind::state::DISABLED != 0;
        let mut found = None;
        let mut stack: Vec<(Key, bool)> = modal
            .children
            .iter()
            .rev()
            .map(|&c| (c, modal_disabled))
            .collect();
        while let Some((k, ancestor_disabled)) = stack.pop() {
            let node = &self.nodes[k as usize];
            let shown_elsewhere =
                node.kind == Kind::Overlay && self.overlay(k).is_none_or(|s| s.host != Some(host));
            if node.kind == Kind::Modal
                || shown_elsewhere
                || node.layout.is_some_and(|l| self.layout.displays_none(l))
            {
                continue;
            }
            let disabled = ancestor_disabled || node.states & crate::tailwind::state::DISABLED != 0;
            let focusable = node.props.as_ref().and_then(|p| p.focusable);
            if let Some(input) = node.input.as_ref() {
                let stop = !disabled && focusable != Some(false);
                if input.config.auto_focus && stop {
                    return Err(());
                }
                if found.is_none() && stop {
                    found = Some(node.id);
                }
            } else if found.is_none()
                && !disabled
                && !(node.inline && node.kind == Kind::Text)
                && (focusable == Some(true)
                    || (focusable.is_none() && node.mounted_events().contains(EventKind::Press)))
            {
                found = Some(node.id);
            }
            stack.extend(node.children.iter().rev().map(|&c| (c, disabled)));
        }
        Ok(found)
    }

    /// The stop after `key` in the Tab order (`forward`) or before it, as
    /// the keyboard focus would move from it: of the dialog `key` is in, or
    /// else its window's root view, depth first in the app's tree (an
    /// overlay where the app put it), wrapping around at the ends. The
    /// stops are those of [`Self::first_control`]; not under `skip` (the
    /// popup closing), another modal, an overlay not shown or a hidden
    /// subtree. `None` when no other view is a stop.
    pub(super) fn tab_neighbor(
        &self,
        key: Key,
        forward: bool,
        skip: Option<Key>,
    ) -> Option<NodeId> {
        let mut scope = key;
        while self.nodes[scope as usize].parent != NO_KEY
            && self.nodes[scope as usize].kind != Kind::Modal
        {
            scope = self.nodes[scope as usize].parent;
        }
        let terminal = self.components.environment.idiom == crate::platform::Idiom::Terminal;
        let mut stops = Vec::new();
        let mut at = None;
        let mut stack = vec![(scope, false)];
        while let Some((k, ancestor_disabled)) = stack.pop() {
            let node = &self.nodes[k as usize];
            let hidden = (k != scope && node.kind == Kind::Modal)
                || Some(k) == skip
                || (node.kind == Kind::Overlay && self.overlay(k).is_none_or(|s| s.host.is_none()))
                || node.layout.is_some_and(|l| self.layout.displays_none(l));
            if hidden {
                continue;
            }
            let disabled = ancestor_disabled || node.states & crate::tailwind::state::DISABLED != 0;
            let focusable = node.props.as_ref().and_then(|p| p.focusable);
            // Inline text spans have no native view of their own (Command::Focus
            // would be dropped as uncreated), so skip them as targets while
            // still walking any inline-block attachments beneath them.
            let stop = !disabled
                && !(node.inline && node.kind == Kind::Text)
                && match node.input {
                    Some(ref input) if terminal => focusable.unwrap_or(input.config.editable),
                    Some(_) => focusable != Some(false),
                    None => {
                        focusable == Some(true)
                            || (focusable.is_none()
                                && node.mounted_events().contains(EventKind::Press))
                    }
                };
            if k == key {
                at = Some(stops.len());
                stops.push(node.id);
            } else if stop {
                stops.push(node.id);
            }
            stack.extend(node.children.iter().rev().map(|&c| (c, disabled)));
        }
        let at = at?;
        let n = stops.len();
        if n < 2 {
            return None;
        }
        let next = if forward {
            (at + 1) % n
        } else {
            (at + n - 1) % n
        };
        Some(stops[next])
    }
}

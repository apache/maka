//! Props: set_prop, canvas images, menus, web permissions and shaders.

use super::*;

impl<M: TextEngine> Core<M> {
    /// Media source `uri` as the app may load it ([`crate::access::Access::media_url`]
    /// against [`Core::set_base_url`]'s URL): `Some(None)` as written,
    /// `Some(Some(url))` the URL to load in its place, `None` refused.
    pub(super) fn media_source(&self, uri: &str) -> Option<Option<Arc<str>>> {
        match self
            .access
            .media_url(uri, self.base_url.as_deref(), Some(&self.media_files))?
        {
            std::borrow::Cow::Borrowed(_) => Some(None),
            std::borrow::Cow::Owned(url) => Some(Some(url.into())),
        }
    }

    /// `drawing` for canvas `id` with its images checked
    /// ([`Self::check_canvas_images_shared`]), or `None` when the canvas
    /// shows it already. Compared once, and the whole drawing only when it
    /// is not the very one the canvas keeps: `Drawing` holds floats, so
    /// `Arc`'s `==` never takes that shortcut by itself. Anything but a
    /// canvas's node is left to [`Op::Draw`]'s own handling.
    pub(super) fn changed_drawing(
        &mut self,
        id: NodeId,
        mut drawing: Arc<crate::canvas::Drawing>,
    ) -> Option<Arc<crate::canvas::Drawing>> {
        let Ok(key) = self.key(id) else {
            return Some(drawing);
        };
        if self.nodes[key as usize].kind != Kind::Canvas {
            return Some(drawing);
        }
        self.check_canvas_images_shared(&mut drawing);
        let shown = self.nodes[key as usize].rare().drawing.as_ref();
        if shown.is_some_and(|d| Arc::ptr_eq(d, &drawing) || **d == *drawing) {
            return None;
        }
        Some(drawing)
    }

    /// The images `drawing` draws as the app may load them
    /// ([`crate::access::Access::media_url`] against [`Core::set_base_url`]'s
    /// URL and the `capabilities.fs.read` roots): one the check grants is
    /// rewritten to what it granted (a file's canonical path, a URL's
    /// serialization); one it refuses is dropped and reported. A network
    /// answer is remembered for the session; a file's changes with the
    /// disk and is never remembered. On-screen canvases check every
    /// drawing (`Op::Draw`); offscreen renders check the same way before
    /// the platform draws (`canvas_render.rs`).
    pub(super) fn check_canvas_images(&mut self, drawing: &mut crate::canvas::Drawing) {
        if let Some(answers) = self.canvas_image_answers(drawing) {
            self.apply_canvas_image_answers(drawing, &answers);
        }
    }

    /// [`Self::check_canvas_images`] for a drawing shared with whoever
    /// recorded it: copied only when the check changes an image of it.
    pub(super) fn check_canvas_images_shared(&mut self, drawing: &mut Arc<crate::canvas::Drawing>) {
        if let Some(answers) = self.canvas_image_answers(drawing) {
            self.apply_canvas_image_answers(Arc::make_mut(drawing), &answers);
        }
    }

    /// What the check of [`Self::check_canvas_images`] answers for each
    /// image `drawing` draws (granted as what URL, or refused); `None`
    /// when it grants every one as written, so the drawing stays as it is.
    pub(super) fn canvas_image_answers(
        &mut self,
        drawing: &crate::canvas::Drawing,
    ) -> Option<rustc_hash::FxHashMap<Arc<str>, Option<Arc<str>>>> {
        if self.access.is_unrestricted() {
            return None;
        }
        let base = self.base_url.as_deref();
        let checked = &mut self.canvas_images;
        // Each image's answer for this drawing: a drawing names the same
        // image many times (a game's map draws thousands of tiles from a
        // few sheets), and resolving a file is disk work, once per image.
        let mut answers: rustc_hash::FxHashMap<Arc<str>, Option<Arc<str>>> =
            rustc_hash::FxHashMap::default();
        let mut changes = false;
        for image in drawing.images() {
            if answers.contains_key(&image.uri) {
                continue;
            }
            let granted = match checked.get(&image.uri) {
                Some(granted) => granted.clone(),
                None => {
                    let granted = self
                        .access
                        .media_url(&image.uri, base, Some(&self.media_files))
                        .map(|url| match url {
                            std::borrow::Cow::Owned(url) => Arc::from(url),
                            std::borrow::Cow::Borrowed(_) => image.uri.clone(),
                        });
                    if crate::access::media_capability(&image.uri, base) == "network" {
                        if checked.len() >= CANVAS_IMAGES {
                            checked.clear();
                        }
                        checked.insert(image.uri.clone(), granted.clone());
                    }
                    granted
                }
            };
            changes |= granted.as_ref() != Some(&image.uri);
            answers.insert(image.uri.clone(), granted);
        }
        changes.then_some(answers)
    }

    /// Rewrites the images of `drawing` to what [`Self::canvas_image_answers`]
    /// granted and drops the ones it refused, reporting those.
    pub(super) fn apply_canvas_image_answers(
        &mut self,
        drawing: &mut crate::canvas::Drawing,
        answers: &rustc_hash::FxHashMap<Arc<str>, Option<Arc<str>>>,
    ) {
        let mut refused = Vec::new();
        drawing.ops.retain_mut(|op| match op {
            crate::canvas::CanvasOp::DrawImage { image, .. } => {
                match answers.get(&image.uri).cloned().flatten() {
                    Some(url) => {
                        image.uri = url;
                        true
                    }
                    None => {
                        refused.push(image.uri.clone());
                        false
                    }
                }
            }
            _ => true,
        });
        // Reported once per drawing, not per draw.
        refused.sort_unstable();
        refused.dedup();
        for uri in refused {
            self.deny(media_not_granted(
                "a canvas image",
                &uri,
                self.base_url.as_deref(),
            ));
        }
    }

    /// `desktop`'s menu and tray icons as the app may load them
    /// ([`Self::media_source`]): a refused icon is dropped (the item shows
    /// none) and reported.
    /// Keeps the application menu and its labels where `MenuBar` reads them
    /// ([`crate::element::desktop::application_menu`]).
    pub(super) fn remember_app_menu(&mut self, desktop: &crate::desktop::DesktopCommand) {
        use crate::desktop::DesktopCommand;
        let change: Box<dyn FnOnce(&mut crate::element::menus::AppMenu)> = match desktop {
            DesktopCommand::SetMenu(items) => {
                let items = items.clone();
                Box::new(move |m| m.items = items)
            }
            DesktopCommand::SetMenuLabels(labels) => {
                let labels = (**labels).clone();
                Box::new(move |m| m.labels = labels)
            }
            _ => return,
        };
        let _entered = self.components.runtime.enter();
        let signal = crate::element::menus::app_menu(&self.components.executor.menus);
        signal.update(change);
    }

    /// `icon` as the app may load it; one it may not is dropped.
    fn check_menu_icon(&mut self, icon: &mut Option<crate::ImageSource>) {
        self.check_icon("the menu icon", icon);
    }

    /// `icon`, which messages call `what`, as the app may load it; one it
    /// may not is dropped.
    fn check_icon(&mut self, what: &str, icon: &mut Option<crate::ImageSource>) {
        let Some(source) = icon else { return };
        match self.media_source(&source.uri) {
            Some(Some(url)) => source.uri = url,
            Some(None) => {}
            None => {
                let message = media_not_granted(what, &source.uri, self.base_url.as_deref());
                *icon = None;
                self.deny(message);
            }
        }
    }

    /// `notification`'s icon as the platform loads it: what the check
    /// granted, the file for the screen's density. One the app may not load
    /// is dropped, and the notification shows without it.
    pub(super) fn resolve_notification_icon(
        &mut self,
        notification: &mut crate::notifications::Notification,
    ) {
        if !self.access.is_unrestricted() {
            self.check_icon("the notification's icon", &mut notification.icon);
        }
        let ratio = self.pixel_ratio();
        if let Some(icon) = &mut notification.icon {
            *icon = icon.resolved(ratio);
        }
    }

    /// [`Self::check_menu_icon`] for every item of a menu and its submenus.
    fn check_item_icons(&mut self, items: &mut [crate::desktop::MenuItem]) {
        use crate::desktop::MenuItem;
        for item in items {
            match item {
                MenuItem::Action(action) => self.check_menu_icon(&mut action.icon),
                MenuItem::Submenu { items, icon, .. } => {
                    self.check_menu_icon(icon);
                    self.check_item_icons(items);
                }
                MenuItem::Separator => {}
            }
        }
    }

    pub(super) fn check_menu_icons(&mut self, desktop: &mut crate::desktop::DesktopCommand) {
        use crate::desktop::{DesktopCommand, MenuItem};
        if self.access.is_unrestricted() {
            return;
        }
        let mut checked = |items: &Arc<[MenuItem]>| {
            let mut items = items.to_vec();
            self.check_item_icons(&mut items);
            Arc::<[MenuItem]>::from(items)
        };
        match desktop {
            DesktopCommand::SetMenu(Some(items))
            | DesktopCommand::SetDockMenu(Some(items))
            | DesktopCommand::PopupMenu { items, .. } => {
                *items = checked(items);
            }
            DesktopCommand::SetTray(Some(tray)) => {
                tray.menu = checked(&tray.menu);
                self.check_menu_icon(&mut tray.icon);
            }
            _ => {}
        }
    }

    /// `prop` with what the app may not reach removed: a refused image,
    /// video or web view source shows nothing and fails (`onError` with
    /// `code` `ERR_ACCESS_DENIED`).
    pub(super) fn check_prop(&mut self, key: Key, prop: Prop) -> Prop {
        let prop = match prop {
            Prop::Native(NativeProp::AllowOrigin(Some(origin))) => {
                Prop::Native(NativeProp::AllowOrigin(self.check_allow_origin(&origin)))
            }
            Prop::Native(NativeProp::AllowNavigation(Some(hosts))) => {
                match crate::access::WebHosts::parse(&hosts) {
                    Ok(_) => Prop::Native(NativeProp::AllowNavigation(Some(hosts))),
                    Err(e) => {
                        self.deny(format!("`allowNavigation`: {e}"));
                        Prop::Native(NativeProp::AllowNavigation(None))
                    }
                }
            }
            prop => prop,
        };
        if self.access.is_unrestricted() {
            return prop;
        }
        let node = &self.nodes[key as usize];
        let (id, kind) = (node.id, node.kind);
        // With `webview.runtimeOrigin`, a URL `webview.hosts` does not
        // grant waits for the web view's `allowOrigin`, which may come
        // after it in this render: it is checked when the props go out. So
        // does one of an app's own scheme, for the web view's `url_scheme`.
        if kind == Kind::WebView
            && let Some(url) = web_url(&prop)
            && !url.is_empty()
            && (self.access.allows_runtime_origin()
                || (self.access.allows_webviews() && self.serves_url_schemes() && app_scheme(url)))
            && !self.access.allows_webview_with(url, self.web_origin(key))
        {
            self.web_unchecked.insert((key, id));
            return prop;
        }
        // Always reported: the `onError` listener may be set after the
        // source (JS finds the handler when the event is delivered).
        let report = |core: &mut Self, message: String| core.report_access_denied(id, message);
        let refuse = |core: &mut Self, what: &str, uri: &str, capability: &str| {
            report(core, not_granted(what, uri, capability));
        };
        let refuse_media = |core: &mut Self, what: &str, uri: &str| {
            let message = media_not_granted(what, uri, core.base_url.as_deref());
            report(core, message);
        };
        let no_webviews = |core: &mut Self| {
            report(
                core,
                "web views are not granted: add `webview` to capabilities in nsh.json".into(),
            );
        };
        match prop {
            // A loader loads what the check granted (`Access::media_url`).
            Prop::Source(Some(mut source)) => match self.media_source(&source.uri) {
                Some(granted) => {
                    source.uri = granted.unwrap_or(source.uri);
                    Prop::Source(Some(source))
                }
                None => {
                    let what = if kind == Kind::Video {
                        "the video"
                    } else {
                        "the image"
                    };
                    refuse_media(self, what, &source.uri);
                    Prop::Source(None)
                }
            },
            Prop::ContextMenu(Some(mut items)) => {
                self.check_item_icons(&mut items);
                Prop::ContextMenu(Some(items))
            }
            Prop::Image(ImageProp::Placeholder(Some(mut source))) => {
                match self.media_source(&source.uri) {
                    Some(granted) => {
                        source.uri = granted.unwrap_or(source.uri);
                        Prop::Image(ImageProp::Placeholder(Some(source)))
                    }
                    None => {
                        refuse_media(self, "the placeholder", &source.uri);
                        Prop::Image(ImageProp::Placeholder(None))
                    }
                }
            }
            Prop::Native(NativeProp::Src(Some(url))) if kind == Kind::Video => {
                match self.media_source(&url) {
                    Some(granted) => Prop::Native(NativeProp::Src(Some(granted.unwrap_or(url)))),
                    None => {
                        refuse_media(self, "the video", &url);
                        Prop::Native(NativeProp::Src(None))
                    }
                }
            }
            Prop::Native(NativeProp::Poster(Some(url))) if kind == Kind::Video => {
                match self.media_source(&url) {
                    Some(granted) => Prop::Native(NativeProp::Poster(Some(granted.unwrap_or(url)))),
                    None => {
                        refuse_media(self, "the poster", &url);
                        Prop::Native(NativeProp::Poster(None))
                    }
                }
            }
            Prop::Native(NativeProp::Src(Some(url)))
                if kind == Kind::WebView
                    && !self.access.allows_webview_with(&url, self.web_origin(key)) =>
            {
                refuse(self, "the web page", &url, "webview.hosts");
                Prop::Native(NativeProp::Src(None))
            }
            Prop::Native(NativeProp::Html(Some(_)))
                if kind == Kind::WebView && !self.access.allows_webviews() =>
            {
                no_webviews(self);
                Prop::Native(NativeProp::Html(None))
            }
            Prop::Native(NativeProp::Source(crate::WebSource::Uri(uri))) if kind == Kind::Video => {
                match self.media_source(&uri) {
                    Some(granted) => Prop::Native(NativeProp::Source(crate::WebSource::Uri(
                        granted.unwrap_or(uri),
                    ))),
                    None => {
                        refuse_media(self, "the video", &uri);
                        Prop::Native(NativeProp::Source(crate::WebSource::None))
                    }
                }
            }
            Prop::Native(NativeProp::Source(crate::WebSource::Uri(uri)))
                if kind == Kind::WebView
                    && !self.access.allows_webview_with(&uri, self.web_origin(key)) =>
            {
                refuse(self, "the web page", &uri, "webview.hosts");
                Prop::Native(NativeProp::Source(crate::WebSource::None))
            }
            Prop::Native(NativeProp::Source(crate::WebSource::Html { .. }))
                if kind == Kind::WebView && !self.access.allows_webviews() =>
            {
                no_webviews(self);
                Prop::Native(NativeProp::Source(crate::WebSource::None))
            }
            // Inline HTML with a base URL runs at that URL's origin (WebKit's
            // `loadHTMLString:baseURL:`, Android's `loadDataWithBaseURL`,
            // Windows answering the base URL's request with it): the base
            // URL takes the grant a page there would, and without it the
            // HTML loads with no base. Without web views at all, the arms
            // above refuse the HTML itself, and that is the one error.
            Prop::Native(NativeProp::BaseUrl(Some(url)))
                if kind == Kind::WebView
                    && !url.is_empty()
                    && self.access.allows_webviews()
                    && !self.access.allows_webview_with(&url, self.web_origin(key)) =>
            {
                refuse(self, "the base URL", &url, "webview.hosts");
                Prop::Native(NativeProp::BaseUrl(None))
            }
            Prop::Native(NativeProp::Source(crate::WebSource::Html {
                html,
                base_url: Some(url),
            })) if kind == Kind::WebView
                && !url.is_empty()
                && !self.access.allows_webview_with(&url, self.web_origin(key)) =>
            {
                refuse(self, "the base URL", &url, "webview.hosts");
                Prop::Native(NativeProp::Source(crate::WebSource::Html {
                    html,
                    base_url: None,
                }))
            }
            prop => prop,
        }
    }

    /// `allowOrigin` as the web view keeps it: the origin in its one
    /// written form, or none (with a message) when it is not an origin or
    /// the app may not add one (`webview.runtimeOrigin`).
    pub(super) fn check_allow_origin(&mut self, origin: &str) -> Option<Arc<str>> {
        match crate::access::WebOrigin::parse(origin) {
            Err(e) => {
                self.deny(format!("`allowOrigin`: {e}"));
                None
            }
            Ok(_) if !self.access.is_unrestricted() && !self.access.allows_runtime_origin() => {
                self.deny(
                    "`allowOrigin` is not granted: add `\"runtimeOrigin\": true` to capabilities.webview in nsh.json"
                        .into(),
                );
                None
            }
            Ok(o) => Some(o.to_string().into()),
        }
    }

    /// The `allowOrigin` of the web view `key`, when it has one.
    pub(super) fn web_origin(&self, key: Key) -> Option<&crate::access::WebOrigin> {
        match self.nodes[key as usize].rare().control.as_deref() {
            Some(NativeProps::WebView(p)) => p.allow_origin.as_ref(),
            _ => None,
        }
    }

    /// Whether the web view `key` serves the scheme of `url`
    /// (`WebView::url_scheme`): the app may open its pages without a
    /// `webview.hosts` entry.
    pub(super) fn serves_web_url(&self, key: Key, url: &str) -> bool {
        match self.nodes[key as usize].rare().control.as_deref() {
            Some(NativeProps::WebView(p)) => {
                self.serves_url_schemes() && serves(&self.access, &p.url_schemes, url)
            }
            _ => false,
        }
    }

    /// Whether the platform's web views serve URL schemes: Android's and
    /// the browser's do not, so a page of one is refused here rather than
    /// handed to an engine that cannot load it.
    fn serves_url_schemes(&self) -> bool {
        !matches!(
            self.components.environment.os,
            crate::platform::Os::Android | crate::platform::Os::Web
        )
    }

    /// Checks the URLs of web view `key` that waited for its `allowOrigin`
    /// and URL schemes ([`Self::web_unchecked`]) as its props go out: what
    /// none of `webview.hosts`, its origin and its schemes grants is
    /// refused as a prop would be (`onError` with `ERR_ACCESS_DENIED`, and
    /// nothing loaded).
    pub(super) fn settle_web_urls(&mut self, key: Key) {
        let id = self.nodes[key as usize].id;
        if !self.web_unchecked.remove(&(key, id)) {
            return;
        }
        let served = self.serves_url_schemes();
        let access = &self.access;
        let Some(NativeProps::WebView(p)) = self.nodes[key as usize]
            .rare
            .as_deref_mut()
            .and_then(|r| r.control.as_deref_mut())
        else {
            return;
        };
        let origin = p.allow_origin.clone();
        let schemes = p.url_schemes.clone();
        let refuses = |url: &str| {
            !url.is_empty()
                && !access.allows_webview_with(url, origin.as_ref())
                && !(served && serves(access, &schemes, url))
        };
        let mut messages = Vec::new();
        // `src`, also while `html` shows instead: clearing `html` loads it.
        let src = p.src.take_if(|url| refuses(url));
        if let Some(url) = &src {
            messages.push(not_granted("the web page", url, "webview.hosts"));
        }
        // What loads: `src`, or a URL Rust set as the source.
        if let crate::WebSource::Uri(url) = &p.source
            && refuses(url)
        {
            if src.as_ref() != Some(url) {
                messages.push(not_granted("the web page", url, "webview.hosts"));
            }
            p.source = crate::WebSource::None;
        }
        let base = p.base_url.take_if(|url| refuses(url));
        if let Some(url) = &base {
            messages.push(not_granted("the base URL", url, "webview.hosts"));
        }
        if let crate::WebSource::Html { base_url, .. } = &mut p.source
            && let Some(url) = base_url.take_if(|url| refuses(url))
            && base.as_ref() != Some(&url)
        {
            messages.push(not_granted("the base URL", &url, "webview.hosts"));
        }
        for message in messages {
            self.report_access_denied(id, message);
        }
    }

    /// A refused source of node `id`: its `onError` (`ERR_ACCESS_DENIED`)
    /// and the app's console.
    pub(super) fn report_access_denied(&mut self, id: NodeId, message: String) {
        self.events.push(crate::element::JsEvent::Event(
            id,
            EventKind::Error,
            EventPayload::Map(vec![
                ("message", PayloadValue::Str(message.clone())),
                (
                    "code",
                    PayloadValue::Str(crate::element::codes::ACCESS_DENIED.into()),
                ),
            ]),
        ));
        self.deny(message);
    }

    /// `source` compiled, once per source while the cache keeps it (its
    /// error too): views that share a source, a source set again and the
    /// pages and dialogs that come through it use the compiled shader.
    pub(super) fn compile(
        &mut self,
        source: &str,
    ) -> Result<crate::shader::Shader, crate::shader::ShaderError> {
        let hash = crate::shader::source_hash(source);
        let cached = self.shaders.get(&hash).filter(|c| match c {
            Ok(shader) => shader.source() == source,
            Err(_) => true,
        });
        if let Some(compiled) = cached {
            return compiled.clone();
        }
        let compiled = crate::shader::compile_source(source);
        // Bounded: an app making sources on the fly does not keep them all.
        if self.shaders.len() >= 64 {
            self.shaders.clear();
        }
        self.shaders.insert(hash, compiled.clone());
        compiled
    }

    /// A page's or a dialog's `transitionShader`: compiled (once per source)
    /// into the layer the platform draws its coming and going through.
    pub(super) fn set_nav_shader(&mut self, key: Key, spec: Option<crate::shader::NavShaderSpec>) {
        let id = self.nodes[key as usize].id;
        if self.nodes[key as usize].root.is_none() {
            log::warn!(target: "js", "`transitionShader` is a page's or a dialog's; node {id} is neither");
            return;
        }
        let shader = spec.and_then(|spec| {
            let shader = self
                .compile(&spec.source)
                .map_err(|e| log::warn!(target: "js", "the transitionShader of node {id}: {e}"))
                .ok()?;
            let mut warnings = Vec::new();
            let layer = crate::shader::ShaderLayer::new(shader, &spec.uniforms.0, &mut warnings)
                .with_role(crate::shader::ShaderRole::Transition);
            for warning in warnings {
                log::warn!(target: "js", "the transitionShader of node {id}: {warning}");
            }
            let ms = spec.duration.unwrap_or(DEFAULT_NAV_SHADER_MS).max(0.0);
            Some(crate::NavShader {
                layer: Arc::new(layer),
                duration: std::time::Duration::from_micros((f64::from(ms) * 1000.0).round() as u64),
            })
        });
        let root = self.nodes[key as usize]
            .root
            .as_mut()
            .expect("checked above");
        if root.nav_shader != shader {
            root.nav_shader = shader;
            self.mark(key, dirty::NAV_SHADER);
        }
    }

    /// Tells the platform which shaders' pictures this commit changed
    /// ([`MountItem::ShaderInput`]): the effects and transitions with a
    /// changed view in their subtree (themselves included) or one that left
    /// it; every shader that reads what is behind it once a view drawn
    /// before it changed ([`Core::mark_backdrop_readers`]: not the view, what it holds
    /// or what draws over it), or anything that shows everywhere (the
    /// appearance, the tree's order); and every screen effect or
    /// transition, once anything changed.
    pub(super) fn mark_shader_inputs(&mut self) {
        let unlinked_from = std::mem::take(&mut self.unlinked_from);
        // A batch that is only a layout animation is dropped (`commit`):
        // nothing in it changed what the pictures show.
        if self.pictured.is_empty()
            || self
                .mount
                .iter()
                .all(|item| matches!(item, MountItem::LayoutAnimation(_)))
        {
            return;
        }
        use crate::shader::{ShaderInput as I, ShaderRole as R};
        let ids: Vec<NodeId> = self.pictured.iter().copied().collect();
        let mut marked: Vec<NodeId> = Vec::new();
        let mut subtrees: Vec<(NodeId, Key)> = Vec::new();
        let mut backdrops: Vec<(NodeId, Key)> = Vec::new();
        for id in ids {
            let Ok(key) = self.key(id) else {
                self.pictured.remove(&id);
                continue;
            };
            let Some(layer) = self.nodes[key as usize]
                .rare()
                .shader
                .as_ref()
                .and_then(|s| s.layer.as_ref())
            else {
                continue;
            };
            let inputs = layer.shader.inputs();
            if matches!(layer.role, R::Screen | R::ScreenTransition) {
                marked.push(id);
                continue;
            }
            if inputs.contains(I::Backdrop) {
                backdrops.push((id, key));
            }
            if matches!(layer.role, R::Effect | R::Transition) {
                subtrees.push((id, key));
            }
        }
        if !backdrops.is_empty() {
            // What changed: the views of the items, and the parents of the
            // views that left (`Remove`, `Delete`), which stand in for them.
            let mut everywhere = false;
            let mut changed: Vec<Key> = Vec::new();
            let mut seen = rustc_hash::FxHashSet::default();
            for item in &self.mount {
                match shown_by(item) {
                    Shown::Nothing => {}
                    Shown::Everywhere => {
                        everywhere = true;
                        break;
                    }
                    Shown::View(id) => {
                        if seen.insert(id)
                            && let Ok(key) = self.key(id)
                        {
                            changed.push(key);
                        }
                    }
                }
            }
            if !everywhere {
                for &id in &unlinked_from {
                    if seen.insert(id)
                        && let Ok(key) = self.key(id)
                    {
                        changed.push(key);
                    }
                }
            }
            if everywhere {
                for &(id, _) in &backdrops {
                    marked.push(id);
                }
            } else if !changed.is_empty() {
                self.mark_backdrop_readers(&changed, &backdrops, &mut marked);
            }
        }
        if !subtrees.is_empty() {
            let mut marked_set: rustc_hash::FxHashSet<NodeId> = marked.iter().copied().collect();
            let mut subtree_by_key: rustc_hash::FxHashMap<Key, NodeId> =
                rustc_hash::FxHashMap::default();
            subtree_by_key.reserve(subtrees.len());
            for &(id, key) in &subtrees {
                if !marked_set.contains(&id) {
                    subtree_by_key.insert(key, id);
                }
            }
            if !subtree_by_key.is_empty() {
                let mut remaining = subtree_by_key.len();
                let mut visited = rustc_hash::FxHashSet::default();
                // A view that left (`Remove`, `Delete`) has no parent to walk
                // up from any more: its old parent stands in for it.
                let views = self.mount.iter().filter_map(MountItem::view);
                'views: for view in views.chain(unlinked_from) {
                    let Ok(mut key) = self.key(view) else {
                        continue;
                    };
                    while visited.insert(key) {
                        if let Some(&id) = subtree_by_key.get(&key)
                            && marked_set.insert(id)
                        {
                            marked.push(id);
                            remaining -= 1;
                            if remaining == 0 {
                                break 'views;
                            }
                        }
                        let parent = self.nodes[key as usize].parent;
                        if parent == NO_KEY {
                            break;
                        }
                        key = parent;
                    }
                }
            }
        }
        for id in marked {
            self.mount.push(MountItem::ShaderInput { id });
        }
    }

    /// Marks every backdrop shader in `backdrops` that has at least one view
    /// in `changed` drawing before (under) it: an ancestor of it, a view
    /// earlier in pre-order draw order (siblings by [`Node::stack_rank`] then
    /// in tree order), or a view under a different root. The reader, what it
    /// holds and what draws over it do not count.
    ///
    /// In any single tree, pre-order draw order is a strict total order, so
    /// `∃ c ∈ changed : draws_before(c, reader)` holds iff the single earliest
    /// drawn `c* ∈ changed` draws before `reader`. If `changed` spans two or
    /// more roots, every reader sees a view from another root and is marked.
    pub(super) fn mark_backdrop_readers(
        &self,
        changed: &[Key],
        backdrops: &[(NodeId, Key)],
        marked: &mut Vec<NodeId>,
    ) {
        let Some(earliest) = self.earliest_drawn(changed) else {
            for &(id, _) in backdrops {
                marked.push(id);
            }
            return;
        };

        // Ancestor chain of `earliest`: `path[0] == earliest`, last is its root.
        let mut path = Vec::new();
        let mut k = earliest;
        while k != NO_KEY {
            path.push(k);
            k = self.nodes[k as usize].parent;
        }

        // Fast path for a single backdrop reader: no hash maps needed.
        if backdrops.len() == 1 {
            let (id, reader) = backdrops[0];
            if self.single_draws_before(&path, reader) {
                marked.push(id);
            }
            return;
        }

        #[derive(Clone, Copy)]
        enum BackdropStatus {
            Marked,
            Unmarked,
            Tied { level: usize, branch: Key },
        }

        let mut at: rustc_hash::FxHashMap<Key, usize> = rustc_hash::FxHashMap::default();
        at.reserve(path.len());
        for (i, &p) in path.iter().enumerate() {
            at.insert(p, i);
        }

        let mut resolved: rustc_hash::FxHashMap<Key, BackdropStatus> =
            rustc_hash::FxHashMap::default();
        let mut tied_levels: rustc_hash::FxHashMap<usize, rustc_hash::FxHashMap<Key, bool>> =
            rustc_hash::FxHashMap::default();
        let mut statuses = Vec::with_capacity(backdrops.len());
        let mut walk = Vec::new();

        for &(_, reader) in backdrops {
            if at.contains_key(&reader) {
                // `reader` is `earliest` or a strict ancestor of `earliest`:
                // `earliest` is inside `reader`, not in its backdrop.
                statuses.push(BackdropStatus::Unmarked);
                continue;
            }
            walk.clear();
            let mut cur = reader;
            let status = loop {
                if let Some(&cached) = resolved.get(&cur) {
                    break cached;
                }
                let parent = self.nodes[cur as usize].parent;
                if parent == NO_KEY {
                    // Different root from `earliest`.
                    break BackdropStatus::Marked;
                }
                if let Some(&i) = at.get(&parent) {
                    if i == 0 {
                        // `earliest` is a strict ancestor of `reader`.
                        break BackdropStatus::Marked;
                    }
                    let a = path[i - 1];
                    match self.nodes[a as usize]
                        .stack_rank()
                        .cmp(&self.nodes[cur as usize].stack_rank())
                    {
                        std::cmp::Ordering::Less => break BackdropStatus::Marked,
                        std::cmp::Ordering::Greater => break BackdropStatus::Unmarked,
                        std::cmp::Ordering::Equal => {
                            break BackdropStatus::Tied {
                                level: i,
                                branch: cur,
                            };
                        }
                    }
                }
                walk.push(cur);
                cur = parent;
            };
            resolved.insert(cur, status);
            for &w in &walk {
                resolved.insert(w, status);
            }
            if let BackdropStatus::Tied { level, branch } = status {
                tied_levels.entry(level).or_default().insert(branch, false);
            }
            statuses.push(status);
        }

        // Resolve each LCA level where backdrops tied `stack_rank` with
        // `earliest`'s branch in a single linear pass over that LCA's children.
        for (&level, branches) in &mut tied_levels {
            let parent = path[level];
            let a = path[level - 1];
            let pnode = &self.nodes[parent as usize];
            let slice =
                if self.nodes[a as usize].stack_rank() != (0, false) && pnode.ranked_ordered() {
                    pnode.ranked_children()
                } else {
                    &pnode.children
                };
            let mut seen_a = false;
            let mut remaining = branches.len();
            for &c in slice {
                if c == a {
                    seen_a = true;
                } else if let Some(after) = branches.get_mut(&c) {
                    *after = seen_a;
                    remaining -= 1;
                    if remaining == 0 {
                        break;
                    }
                }
            }
        }

        for (&(id, _), status) in backdrops.iter().zip(statuses) {
            let hit = match status {
                BackdropStatus::Marked => true,
                BackdropStatus::Unmarked => false,
                BackdropStatus::Tied { level, branch } => {
                    tied_levels[&level].get(&branch).copied().unwrap_or(false)
                }
            };
            if hit {
                marked.push(id);
            }
        }
    }

    /// The single view in `changed` (non-empty) that draws earliest in
    /// pre-order draw order, or `None` if `changed` spans two or more roots.
    fn earliest_drawn(&self, changed: &[Key]) -> Option<Key> {
        debug_assert!(!changed.is_empty());
        if changed.len() == 1 {
            return Some(changed[0]);
        }

        enum Branch {
            One(Key),
            Many(Vec<Key>),
        }
        impl Branch {
            fn push(&mut self, key: Key) {
                match self {
                    Branch::One(first) => *self = Branch::Many(vec![*first, key]),
                    Branch::Many(list) => list.push(key),
                }
            }
        }

        let mut is_changed = rustc_hash::FxHashSet::default();
        is_changed.reserve(changed.len());
        for &c in changed {
            is_changed.insert(c);
        }

        let mut visited = rustc_hash::FxHashSet::default();
        let mut branches: rustc_hash::FxHashMap<Key, Branch> = rustc_hash::FxHashMap::default();
        let mut root = NO_KEY;

        for &start in changed {
            let mut cur = start;
            if !visited.insert(cur) {
                continue;
            }
            loop {
                let parent = self.nodes[cur as usize].parent;
                if parent == NO_KEY {
                    if root == NO_KEY {
                        root = cur;
                    } else if root != cur {
                        return None;
                    }
                    break;
                }
                branches
                    .entry(parent)
                    .and_modify(|b| b.push(cur))
                    .or_insert(Branch::One(cur));
                if !visited.insert(parent) {
                    break;
                }
                cur = parent;
            }
        }

        let mut cur = root;
        while !is_changed.contains(&cur) {
            cur = match branches.get(&cur) {
                Some(Branch::One(only)) => *only,
                Some(Branch::Many(kids)) => self.earliest_child(cur, kids),
                None => break,
            };
        }
        Some(cur)
    }

    /// The child of `parent` among `candidates` (non-empty) that draws first:
    /// lowest [`Node::stack_rank`], breaking ties by earliest index in
    /// `parent`'s children.
    fn earliest_child(&self, parent: Key, candidates: &[Key]) -> Key {
        let mut min_rank = self.nodes[candidates[0] as usize].stack_rank();
        let mut winner = candidates[0];
        let mut tied = 1usize;
        for &c in &candidates[1..] {
            let r = self.nodes[c as usize].stack_rank();
            match r.cmp(&min_rank) {
                std::cmp::Ordering::Less => {
                    min_rank = r;
                    winner = c;
                    tied = 1;
                }
                std::cmp::Ordering::Equal => tied += 1,
                std::cmp::Ordering::Greater => {}
            }
        }
        if tied == 1 {
            return winner;
        }
        let pnode = &self.nodes[parent as usize];
        let slice = if min_rank != (0, false) && pnode.ranked_ordered() {
            pnode.ranked_children()
        } else {
            &pnode.children
        };
        if tied <= 8 {
            let mut small = [0 as Key; 8];
            let mut len = 0usize;
            for &c in candidates {
                if self.nodes[c as usize].stack_rank() == min_rank {
                    small[len] = c;
                    len += 1;
                }
            }
            for &c in slice {
                if small[..len].contains(&c) {
                    return c;
                }
            }
        } else {
            let mut set = rustc_hash::FxHashSet::default();
            set.reserve(tied);
            for &c in candidates {
                if self.nodes[c as usize].stack_rank() == min_rank {
                    set.insert(c);
                }
            }
            for &c in slice {
                if set.contains(&c) {
                    return c;
                }
            }
        }
        winner
    }

    /// Whether `path[0]` (whose ancestor chain to its root is `path`) draws
    /// before `reader`.
    fn single_draws_before(&self, path: &[Key], reader: Key) -> bool {
        let mut below = NO_KEY;
        let mut cur = reader;
        while cur != NO_KEY {
            if let Some(i) = path.iter().position(|&p| p == cur) {
                if below == NO_KEY {
                    return false;
                }
                if i == 0 {
                    return true;
                }
                return self.stacks_before(cur, path[i - 1], below);
            }
            below = cur;
            cur = self.nodes[cur as usize].parent;
        }
        true
    }

    /// Whether `parent`'s child `a` draws before (under) its child `b`.
    pub(super) fn stacks_before(&self, parent: Key, a: Key, b: Key) -> bool {
        let rank_a = self.nodes[a as usize].stack_rank();
        let rank_b = self.nodes[b as usize].stack_rank();
        match rank_a.cmp(&rank_b) {
            std::cmp::Ordering::Less => return true,
            std::cmp::Ordering::Greater => return false,
            std::cmp::Ordering::Equal => {}
        }
        let pnode = &self.nodes[parent as usize];
        let slice = if rank_a != (0, false) && pnode.ranked_ordered() {
            pnode.ranked_children()
        } else {
            &pnode.children
        };
        for &c in slice {
            if c == a {
                return true;
            }
            if c == b {
                return false;
            }
        }
        false
    }

    /// Takes the error of the mounted fill that the device refused. The
    /// revision belongs to one assignment, even when a view goes A → B → A.
    #[doc(hidden)]
    pub fn shader_pipeline_refused(&mut self, id: NodeId, revision: u64) -> Option<EventPayload> {
        let key = self.key(id).ok()?;
        let node = &self.nodes[key as usize];
        let state = node.rare().shader.as_ref()?;
        if state.refused_revision == revision || state.layer.as_ref()?.source_revision != revision {
            return None;
        }
        if !node.created || !self.in_tree(key) {
            if !self.detached_shader_refusals.contains(&(id, revision)) {
                self.detached_shader_refusals.push((id, revision));
            }
            return None;
        }
        if !node.mounted_events().contains(EventKind::Error) {
            return None;
        }
        self.nodes[key as usize]
            .rare
            .as_deref_mut()
            .and_then(|r| r.shader.as_mut())?
            .refused_revision = revision;
        Some(EventPayload::Error {
            message: "Shader pipeline refused".into(),
        })
    }

    /// Takes the `onReady` of a mounted fill or effect whose first frame
    /// for `revision` was drawn: once per source assignment, never for a
    /// replaced source or a view off the tree.
    #[doc(hidden)]
    pub fn shader_first_frame(&mut self, id: NodeId, revision: u64) -> Option<EventPayload> {
        let key = self.key(id).ok()?;
        let node = &self.nodes[key as usize];
        let state = node.rare().shader.as_ref()?;
        if revision == 0
            || state.ready_revision == revision
            || state.layer.as_ref()?.source_revision != revision
        {
            return None;
        }
        if !node.created || !self.in_tree(key) || !node.mounted_events().contains(EventKind::Ready)
        {
            return None;
        }
        self.nodes[key as usize]
            .rare
            .as_deref_mut()
            .and_then(|r| r.shader.as_mut())?
            .ready_revision = revision;
        Some(EventPayload::None)
    }

    /// Resubmits retained fills' results after a commit reattaches them.
    /// Delivery rechecks the revision and tree after earlier queued input.
    #[doc(hidden)]
    pub fn reattach_shader_refusals(&mut self, mut report: impl FnMut(NodeId, u64)) {
        if self.detached_shader_refusals.is_empty() {
            return;
        }
        let mut pending = std::mem::take(&mut self.detached_shader_refusals);
        pending.retain(|&(id, revision)| {
            let Ok(key) = self.key(id) else { return false };
            let node = &self.nodes[key as usize];
            let layer = node
                .rare()
                .shader
                .as_ref()
                .and_then(|state| state.layer.as_ref());
            if layer.is_none_or(|layer| layer.source_revision != revision) {
                return false;
            }
            if node.created && self.in_tree(key) {
                report(id, revision);
                return false;
            }
            true
        });
        self.detached_shader_refusals = pending;
    }

    /// A shader's `source`, program, `uniforms` or `paused`, or an effect's
    /// or transition's props: the layer is made again, and sent when it
    /// changed; a transition whose `value` changed starts.
    pub(super) fn set_shader_prop(&mut self, key: Key, prop: Prop) {
        let id = self.nodes[key as usize].id;
        let Some(state) = self.nodes[key as usize]
            .rare
            .as_deref_mut()
            .and_then(|r| r.shader.as_mut())
        else {
            log::warn!(target: "js", "shader props are a `<Shader>`'s; node {id} is not one");
            return;
        };
        match prop {
            Prop::ShaderSource(source) => {
                if state.source == source {
                    return;
                }
                state.source = source.clone();
                state.shader = None;
                if let Some(source) = source {
                    let compiled = self.compile(&source);
                    let state = self.nodes[key as usize]
                        .rare
                        .as_deref_mut()
                        .and_then(|r| r.shader.as_mut())
                        .expect("shader node");
                    match compiled {
                        Ok(shader) => state.shader = Some(shader),
                        Err(error) => log::warn!(target: "js", "the shader of node {id}: {error}"),
                    }
                }
            }
            Prop::Shader(shader) => {
                state.source = None;
                state.shader = shader;
            }
            Prop::Uniforms(uniforms) => state.uniforms = uniforms,
            Prop::ShaderPaused(paused) => state.paused = paused,
            Prop::ShaderProgress(progress) => state.progress = progress,
            Prop::MaxSampleOffset(overflow) => state.overflow = overflow.max(Points::ZERO),
            Prop::ShaderRenderScale(scale) => state.render_scale = Some(scale),
            Prop::ShaderFrameRate(hz) => state.frame_rate = hz,
            Prop::TransitionValue(value) => state.value = value,
            Prop::TransitionDuration(duration) => state.duration = duration,
            Prop::TransitionFallback(fallback) => state.fallback = fallback,
            _ => return,
        }
        let state = self.nodes[key as usize]
            .rare
            .as_deref_mut()
            .and_then(|r| r.shader.as_mut())
            .expect("shader node");
        use crate::shader::ShaderRole as R;
        let transition = matches!(state.role, R::Transition | R::ScreenTransition);
        // A transition without a shader of its own runs its fallback.
        let program = state.shader.clone().or_else(|| {
            (transition && state.fallback == crate::TransitionFallback::Fade)
                .then(crate::shader::crossfade)
                .flatten()
        });
        let layer = program.map(|shader| {
            let mut warnings = Vec::new();
            let (progress, animated) = match state.progress {
                crate::shader::ShaderProgress::Number(n) => (n, None),
                crate::shader::ShaderProgress::Animated(node) => (Percentage(0.0), Some(node)),
            };
            let mut layer =
                crate::shader::ShaderLayer::new(shader, &state.uniforms.0, &mut warnings)
                    .with_paused(state.paused)
                    .with_role(state.role)
                    .with_overflow(state.overflow)
                    .with_progress(progress, animated);
            if matches!(state.role, R::Fill | R::Effect) {
                layer.source_revision = match &state.layer {
                    Some(old) if old.shader == layer.shader => old.source_revision,
                    _ => {
                        use std::sync::atomic::{AtomicU64, Ordering};
                        // A host can replace its entire engine while a refusal is in flight.
                        static NEXT: AtomicU64 = AtomicU64::new(1);
                        NEXT.fetch_add(1, Ordering::Relaxed)
                    }
                };
            }
            // Effects and transitions picture their children at full
            // resolution and follow their display clock.
            if state.role == R::Fill {
                layer = layer.with_frame_rate(state.frame_rate);
                if let Some(scale) = state.render_scale {
                    layer = layer.with_render_scale(scale);
                }
            }
            for warning in warnings {
                log::warn!(target: "js", "the shader of node {id}: {warning}");
            }
            Arc::new(layer)
        });
        if transition && state.value != state.shown {
            let before = std::mem::replace(&mut state.shown, state.value.clone());
            let ms = state.duration.unwrap_or(DEFAULT_TRANSITION_MS).max(0.0);
            let now = crate::time::Instant::now();
            let running = state
                .run
                .take()
                .filter(|(_, since, d)| now.saturating_duration_since(*since) < *d);
            if let (Some(before), true, true) = (before, layer.is_some(), ms > 0.0) {
                let duration =
                    std::time::Duration::from_micros((f64::from(ms) * 1000.0).round() as u64);
                match running {
                    // Back to the value the run left: it turns around from
                    // where it is, over the time it has run so far.
                    Some((left, since, d)) if state.value.as_ref() == Some(&left) => {
                        let elapsed = now.saturating_duration_since(since);
                        // A clock may not reach back past the computer's
                        // start (Windows): a longer run starts over.
                        let since = now.checked_sub(d - elapsed).unwrap_or(now);
                        state.run = Some((before, since, d));
                        self.transition_starts.push(MountItem::ShaderTransition {
                            id,
                            duration,
                            reverse: true,
                        });
                    }
                    _ => {
                        state.run = Some((before, now, duration));
                        self.transition_starts.push(MountItem::ShaderTransition {
                            id,
                            duration,
                            reverse: false,
                        });
                    }
                }
            }
        }
        let state = self.nodes[key as usize]
            .rare
            .as_deref_mut()
            .and_then(|r| r.shader.as_mut())
            .expect("shader node");
        if layer.as_ref().is_some_and(|l| {
            !l.shader.inputs().is_empty() || matches!(l.role, R::Screen | R::ScreenTransition)
        }) {
            self.pictured.insert(id);
        } else {
            self.pictured.remove(&id);
        }
        let slots_changed = match (&layer, &state.layer) {
            (None, None) => return,
            (Some(next), Some(old)) => {
                if next.source_revision == old.source_revision && next == old {
                    return;
                }
                // Replay settled values when a node moves to a different
                // word, slot kind or program.
                next.nodes != old.nodes
                    || next.slots != old.slots
                    || (!next.slots.is_empty() && next.shader != old.shader)
            }
            (Some(l), None) | (None, Some(l)) => !l.nodes.is_empty(),
        };
        state.layer = layer;
        self.mark(
            key,
            dirty::SHADER | if slots_changed { dirty::ANIMATION } else { 0 },
        );
    }

    pub(super) fn set_prop(&mut self, id: NodeId, prop: Prop) -> Result<(), ApplyError> {
        let key = self.key(id)?;
        // Rust components: `component` makes a view a host, its props
        // arrive decoded (`RustProp`; platform components keep JSON).
        let prop = match prop {
            Prop::Component(name) if self.nodes[key as usize].kind == Kind::View => {
                self.create_instance(id, name);
                return Ok(());
            }
            // A GPU view names a renderer a UI set registered.
            Prop::Component(name) if self.nodes[key as usize].kind == Kind::GpuView => {
                let source = self.components.gpu_renderer(&name);
                if source.is_none() {
                    log::warn!(target: "js", "no GPU renderer is registered as `{name}`; the view draws nothing");
                }
                self.set_gpu_source(key, source);
                return Ok(());
            }
            Prop::GpuRenderer(source) => {
                if self.nodes[key as usize].kind == Kind::GpuView {
                    self.set_gpu_source(key, source);
                } else {
                    log::warn!("a GPU renderer on node {id}, which is no GPU view");
                }
                return Ok(());
            }
            Prop::ComponentSlot(name) => {
                self.set_slot_name(id, name);
                self.lay_out_through(key);
                return Ok(());
            }
            Prop::ComponentRender(slot) => {
                self.set_render_holder(id, slot);
                self.lay_out_through(key);
                return Ok(());
            }
            Prop::RustProp(name, value) => {
                if !self.set_component_prop(id, name, value) {
                    log::warn!(target: "js", "a Rust component's prop on node {id}, which hosts none");
                }
                return Ok(());
            }
            Prop::Follow(target) => {
                self.set_follow_target(key, target);
                return Ok(());
            }
            Prop::PassPosition(pass) => {
                self.set_pass_position(key, pass);
                return Ok(());
            }
            Prop::ContextMenuFallback(fallback) => {
                let id = self.nodes[key as usize].id;
                if fallback {
                    self.context_menu_fallbacks.insert(id);
                } else {
                    self.context_menu_fallbacks.remove(&id);
                }
                return Ok(());
            }
            Prop::FollowTransition(transition) => {
                self.set_follow_transition(key, transition);
                return Ok(());
            }
            Prop::SharedElement(shared) => {
                self.set_shared_element(key, shared, false);
                return Ok(());
            }
            Prop::SharedBounds(shared) => {
                self.set_shared_element(key, shared, true);
                return Ok(());
            }
            Prop::SharedTransition(transition) => {
                self.set_shared_transition(key, transition);
                return Ok(());
            }
            Prop::SharedResize(resize) => {
                self.set_shared_resize(key, resize);
                return Ok(());
            }
            Prop::SharedScope(scope) => {
                self.set_shared_scope(key, scope);
                return Ok(());
            }
            Prop::Accessibility(AccessibilityProp::ActiveDescendant(target)) => {
                self.set_relation(key, relations::Relation::ActiveDescendant, target);
                return Ok(());
            }
            Prop::Accessibility(AccessibilityProp::Controls(targets)) => {
                self.set_controls(key, targets);
                return Ok(());
            }
            Prop::Accessibility(AccessibilityProp::DescribedBy(target)) => {
                self.set_relation(key, relations::Relation::DescribedBy, target);
                return Ok(());
            }
            Prop::ScrollEdgeElement(target) => {
                self.set_scroll_edge(key, target);
                return Ok(());
            }
            // A described view's own description waits for the element
            // describing it to go.
            Prop::Accessibility(AccessibilityProp::Description(description))
                if !self.relators.is_empty() && self.set_own_description(key, &description) =>
            {
                return Ok(());
            }
            // The own label of a view with a `tooltip` waits for the
            // tooltip to name it or not.
            Prop::Accessibility(AccessibilityProp::Label(label))
                if !self.relators.is_empty() && self.set_own_label(key, &label) =>
            {
                return Ok(());
            }
            prop => prop,
        };
        let prop = self.check_prop(key, prop);
        // After the check: a refused source never reaches a file.
        #[cfg(not(target_arch = "wasm32"))]
        let prop = if self.nodes[key as usize].kind == Kind::Video {
            match self.video_source(key, prop) {
                Some(prop) => prop,
                None => return Ok(()),
            }
        } else {
            prop
        };
        if let Prop::ShaderSource(_)
        | Prop::Shader(_)
        | Prop::Uniforms(_)
        | Prop::ShaderPaused(_)
        | Prop::ShaderProgress(_)
        | Prop::MaxSampleOffset(_)
        | Prop::ShaderRenderScale(_)
        | Prop::ShaderFrameRate(_)
        | Prop::TransitionValue(_)
        | Prop::TransitionDuration(_)
        | Prop::TransitionFallback(_) = prop
        {
            self.set_shader_prop(key, prop);
            return Ok(());
        }
        if let Prop::TransitionShader(spec) = prop {
            self.set_nav_shader(key, spec);
            return Ok(());
        }
        if let Prop::Screen(ScreenProp::StatusBar(setting)) = prop {
            self.set_status_bar(key, setting);
            return Ok(());
        }
        if let Prop::Screen(ScreenProp::Orientations(bits)) = prop {
            self.set_page_orientations(key, bits);
            return Ok(());
        }
        if let Prop::ListViewport(mode) = prop {
            self.set_list_viewport(key, mode);
            return Ok(());
        }
        // How a list in its parent's viewport scrolls is the scroll view's
        // around it.
        if matches!(
            prop,
            Prop::Scroll(_)
                | Prop::KeyboardDismissMode(_)
                | Prop::Scrollbar(_)
                | Prop::Refreshing(_)
                | Prop::ScrollValue(_)
                | Prop::PullValue(_)
                | Prop::Native(NativeProp::Scrollable(_))
        ) && let Some(list) = self.nodes[key as usize].list.as_mut().filter(|l| l.parent)
        {
            list.ignored |= match prop {
                Prop::Scroll(ScrollProp::RefreshIndicator(None)) => 0,
                Prop::Scroll(ScrollProp::RefreshIndicator(Some(_))) | Prop::PullValue(Some(_)) => {
                    list::ignored::REFRESH
                }
                Prop::Scroll(_)
                | Prop::KeyboardDismissMode(
                    KeyboardDismissMode::OnDrag | KeyboardDismissMode::Interactive,
                )
                | Prop::Native(NativeProp::Scrollable(false)) => list::ignored::BEHAVIOR,
                Prop::Scrollbar(
                    crate::ScrollbarSetting::Hidden
                    | crate::ScrollbarSetting::Themed(_)
                    | crate::ScrollbarSetting::ThemeValue(_),
                ) => list::ignored::SCROLLBAR,
                Prop::Refreshing(true) => list::ignored::REFRESH,
                Prop::ScrollValue(Some(_)) => list::ignored::SCROLL_VALUE,
                _ => 0,
            };
            self.warn_ignored(key);
            return Ok(());
        }
        let node = &mut self.nodes[key as usize];
        let mut flags = 0;
        let mut key_ancestry = false;
        let mut rebuild_span = false;
        let mut copy_text_changed = false;
        let mut slop_moved = false;
        match prop {
            Prop::Source(source) => {
                if let Some(image) = node.rare.as_deref_mut().and_then(|r| r.image.as_mut()) {
                    // A `data:` URI is decoded here, once, not by every
                    // platform at every load.
                    let source = source.map(ImageSource::inline);
                    let size = source.as_ref().and_then(ImageSource::natural_size);
                    image.source = source;
                    flags |= dirty::IMAGE;
                    let layout = node.layout.expect("image layout");
                    if let Some(LeafContext::Image(natural)) =
                        self.layout.get_node_context_mut(layout)
                        && *natural != size
                    {
                        *natural = size;
                        self.layout.mark_dirty(layout);
                        self.needs_layout = true;
                    }
                }
            }
            Prop::Image(option) => {
                if let Some(image) = node.rare.as_deref_mut().and_then(|r| r.image.as_mut()) {
                    match option {
                        ImageProp::Placeholder(source) => {
                            image.options.placeholder = source.map(ImageSource::inline)
                        }
                        ImageProp::BlurRadius(r) => image.options.blur_radius = r.max(Points::ZERO),
                        ImageProp::FadeDuration(ms) => image.options.fade_ms = ms,
                        ImageProp::SvgCurrentColor(on) => image.svg_current_color = on,
                    }
                    flags |= dirty::IMAGE;
                }
            }
            Prop::Horizontal(horizontal) => {
                if self.nodes[key as usize]
                    .scroll
                    .as_ref()
                    .is_some_and(|scroll| scroll.horizontal != horizontal)
                {
                    let has_sources =
                        !self.source_texts.is_empty() || !self.source_providers.is_empty();
                    if has_sources {
                        self.mark_enclosing_reader_dirty(key, false);
                    }
                    self.columns.clear();
                    let node = &mut self.nodes[key as usize];
                    node.scroll.as_mut().expect("scroll").horizontal = horizontal;
                    flags |= dirty::SCROLL;
                    let rtl = node.rtl;
                    if let Some(list) = node.list.as_mut() {
                        list.set_mirrored(horizontal && rtl);
                        list.set_horizontal(horizontal);
                    }
                    let children = node.children.clone();
                    self.sync_layout_style(key);
                    for child in children {
                        self.sync_layout_style(child);
                    }
                    if has_sources {
                        self.mark_enclosing_reader_dirty(key, false);
                    }
                    if self.nodes[key as usize]
                        .list
                        .as_ref()
                        .is_some_and(|l| l.parent)
                    {
                        self.sync_spacer(key, true);
                        self.outer_moved = true;
                        // Its children are read along the new axis.
                        flags |= dirty::VIEW_PROPS;
                    }
                }
            }
            Prop::Scrollbar(setting) => {
                if let Some(scroll) = node.scroll.as_mut() {
                    scroll.scrollbar = setting;
                    flags |= dirty::SCROLL;
                    self.scrollbars_pending.push(key);
                } else if let Some(input) = node.input.as_mut() {
                    input.scrollbar = setting;
                    flags |= dirty::INPUT;
                    self.scrollbars_pending.push(key);
                }
            }
            Prop::Scroll(prop) => {
                if let Some(scroll) = node.scroll.as_mut() {
                    let centered = centers_content(&scroll.behavior);
                    let zoomed = scroll.behavior.zooms();
                    let b = &mut scroll.behavior;
                    match prop {
                        ScrollProp::Paging(on) => b.paging = on,
                        ScrollProp::SnapInterval(v) => b.snap_interval = v.max(Points::ZERO),
                        ScrollProp::SnapOffsets(v) => b.snap_offsets = v,
                        ScrollProp::SnapAlignment(a) => b.snap_alignment = a,
                        ScrollProp::Deceleration(r) => b.deceleration = r,
                        ScrollProp::Bounces(on) => b.bounces = on,
                        ScrollProp::ScrollsToTop(on) => b.scrolls_to_top = on,
                        ScrollProp::SmoothWheel(on) => b.smooth_wheel = on,
                        ScrollProp::WheelMomentum(on) => b.wheel_momentum = on,
                        ScrollProp::WheelLineHeight(h) => b.wheel_line_height = h.max(Points::ZERO),
                        ScrollProp::ContentInset(i) => {
                            self.outer_geometry_changed |=
                                !scroll.dependents.is_empty() && b.content_inset != i;
                            b.content_inset = i;
                        }
                        ScrollProp::ScrollbarInset(i) => {
                            // Negative insets count as none.
                            b.scrollbar_inset = i.map(|v| Points(v.0.max(0.0)));
                            // A built-in bar is laid out within the insets.
                            if scroll.bar.is_some() {
                                self.needs_layout = true;
                            }
                        }
                        ScrollProp::FadingEdge(f) => b.fading_edge = f,
                        ScrollProp::KeyboardTaps(t) => b.keyboard_taps = t,
                        ScrollProp::DisableIntervalMomentum(on) => b.one_step = on,
                        ScrollProp::MinZoom(v) => b.min_zoom = v.max(0.01),
                        ScrollProp::MaxZoom(v) => b.max_zoom = v.max(0.01),
                        ScrollProp::BouncesZoom(on) => b.bounces_zoom = on,
                        ScrollProp::Pinch(on) => b.pinch = on,
                        ScrollProp::CenterContent(on) => b.center_content = on,
                        ScrollProp::RefreshIndicator(h) => {
                            // No height, no indicator: every release would refresh.
                            b.refresh_indicator = h.filter(|h| h.0 > 0.0);
                        }
                        ScrollProp::Zoom(scale) => {
                            // After the limits (sent with this commit's
                            // behavior) are applied.
                            let id = node.id;
                            self.commands.push((
                                id,
                                Command::ZoomTo {
                                    scale,
                                    center: None,
                                    animated: false,
                                },
                            ));
                        }
                        ScrollProp::EventThrottle(ms) => {
                            // A throttle is a length of time: NaN, an
                            // infinity and a negative one count as none.
                            scroll.event_throttle_ms =
                                if ms.is_finite() { ms.max(0.0) } else { 0.0 };
                        }
                        ScrollProp::ContentOffset(offset) => {
                            // Where it starts: scrolled there after layout.
                            let id = node.id;
                            self.commands.push((
                                id,
                                Command::ScrollTo {
                                    x: offset.x,
                                    y: offset.y,
                                    animated: false,
                                },
                            ));
                        }
                    }
                    if scroll.behavior.zooms() != zoomed {
                        self.scrollbars_pending.push(key);
                        self.sticky_changed = true;
                        if node.list.is_some() || !scroll.dependents.is_empty() {
                            self.sticky_views.push(key);
                        }
                    }
                    // Its content extent is measured another way
                    // (`scroll_extent`): laid out again to report it. Right
                    // to left, short content of a view that can zoom lies
                    // elsewhere (`Core::frame_geometry`).
                    let moved = scroll.behavior.zooms() != zoomed && scroll.horizontal && node.rtl;
                    if (centers_content(&scroll.behavior) != centered || moved)
                        && let Some(layout) = node.layout
                    {
                        self.layout.mark_dirty(layout);
                        self.needs_layout = true;
                    }
                    flags |= dirty::SCROLL_BEHAVIOR;
                }
            }
            Prop::Refreshing(refreshing) => {
                if let Some(scroll) = node.scroll.as_mut() {
                    scroll.refreshing = refreshing;
                    flags |= dirty::REFRESHING;
                }
            }
            Prop::ScrollValue(value) => {
                if let Some(value) = value {
                    self.reach.drive(value);
                }
                if let Some(scroll) = node.scroll.as_mut() {
                    scroll.scroll_value = value;
                    flags |= dirty::SCROLL;
                }
            }
            Prop::PullValue(value) => {
                if let Some(value) = value {
                    self.reach.drive(value);
                }
                if let Some(scroll) = node.scroll.as_mut() {
                    scroll.pull_value = value;
                    flags |= dirty::SCROLL;
                }
            }
            Prop::Count(count) => {
                if let Some(list) = node.list.as_mut()
                    && list.count != count
                {
                    list.unrequest(&take_queued_binds(&mut self.list_binds, node.id));
                    list.set_count(count);
                }
            }
            Prop::EstimatedItemSize(size) => {
                if let Some(list) = node.list.as_mut() {
                    list.set_estimated(size.0);
                }
            }
            Prop::Slot(slot) => {
                node.slot = Some(slot);
                let parent = node.parent;
                if let Some(list) = self
                    .nodes
                    .get_mut(parent as usize)
                    .and_then(|p| p.list.as_mut())
                {
                    list.add_slot_cell(slot, key);
                }
            }
            Prop::Splice(at, removed, inserted) => {
                let loads_at_start = node.events.contains(EventKind::LoadMoreAtStart);
                if let Some(list) = node.list.as_mut() {
                    list.loads_at_start = loads_at_start;
                    list.unrequest(&take_queued_binds(&mut self.list_binds, node.id));
                    list.splice(at, removed, inserted);
                }
            }
            Prop::ListDiff(diff) => {
                let loads_at_start = node.events.contains(EventKind::LoadMoreAtStart);
                if let Some(list) = node.list.as_mut() {
                    list.loads_at_start = loads_at_start;
                    list.unrequest(&take_queued_binds(&mut self.list_binds, node.id));
                    list.reorder(&diff);
                }
            }
            Prop::Columns(columns) => {
                if let Some(list) = node.list.as_mut()
                    && list.set_columns(columns)
                {
                    // Its cells are laid out again at the new width, even
                    // when nothing else in the turn lays anything out.
                    self.needs_layout = true;
                }
            }
            Prop::Inverted(inverted) => {
                if let Some(list) = node.list.as_mut() {
                    let watched = list.watches_scroll_ownership();
                    list.set_inverted(inverted);
                    if watched != list.watches_scroll_ownership() {
                        flags |= dirty::EVENTS;
                    }
                    if list.parent {
                        self.warn_ignored(key);
                    }
                }
            }
            Prop::FollowEnd(threshold, animated) => {
                if let Some(list) = node.list.as_mut() {
                    let watched = list.watches_scroll_ownership();
                    list.set_follow_end(threshold.map(|t| t.0), animated);
                    if watched != list.watches_scroll_ownership() {
                        flags |= dirty::EVENTS;
                    }
                    if list.parent {
                        self.warn_ignored(key);
                    }
                }
            }
            Prop::ListAlignment(alignment) => {
                if let Some(list) = node.list.as_mut() {
                    let watched = list.watches_scroll_ownership();
                    list.set_alignment(alignment);
                    if watched != list.watches_scroll_ownership() {
                        flags |= dirty::EVENTS;
                    }
                    if list.parent {
                        self.warn_ignored(key);
                    }
                }
            }
            Prop::StickyIndices(indices) => {
                if let Some(list) = node.list.as_mut() {
                    list.set_sticky(indices);
                    if list.parent {
                        self.warn_ignored(key);
                    }
                }
            }
            Prop::StickyOffset(offset) => {
                if let Some(list) = node.list.as_mut() {
                    list.set_sticky_node(None);
                    list.set_sticky_offset(offset.0);
                    if list.parent {
                        self.warn_ignored(key);
                    }
                }
            }
            Prop::StickyOffsetNode(node_id) => {
                if let Some(list) = node.list.as_mut() {
                    list.set_sticky_offset(0.0);
                    list.set_sticky_node(node_id);
                }
            }
            Prop::ListSourceRows(source) => {
                if let Some(list) = node.list.as_mut() {
                    let had = list.source_rows.is_some();
                    let has = source.is_some();
                    list.source_rows = source;
                    list.dirty = true;
                    if !had && has {
                        self.source_providers.push(key);
                    } else if had
                        && !has
                        && let Some(pos) = self.source_providers.iter().position(|&k| k == key)
                    {
                        self.source_providers.swap_remove(pos);
                    }
                    self.mark_enclosing_reader_dirty(key, false);
                }
            }
            Prop::ListContent(content) => {
                if let Some(list) = node.list.as_mut()
                    && list.set_content(content)
                {
                    self.needs_layout = true;
                }
            }
            Prop::Viewability(config) => {
                if let Some(list) = node.list.as_mut()
                    && list.viewability != config
                {
                    list.viewability = config;
                    list.dirty = true;
                }
            }
            Prop::LoadMoreThreshold(threshold) => {
                if let Some(list) = node.list.as_mut() {
                    list.end_threshold = threshold.max(0.0);
                }
            }
            Prop::LoadMoreAtStartThreshold(threshold) => {
                if let Some(list) = node.list.as_mut() {
                    list.start_threshold = threshold.max(0.0);
                }
            }
            Prop::CellIndex(index) => {
                let parent = node.parent;
                if let Some(list) = self
                    .nodes
                    .get_mut(parent as usize)
                    .and_then(|p| p.list.as_mut())
                {
                    list.rendered(key, index);
                }
                // A drag's destinations in it show another row now.
                self.drag_cell_rebound(key);
            }
            Prop::PanValues(x, y) => {
                // A gesture drives them: no bound on where they take a view.
                for value in [x, y].into_iter().flatten() {
                    self.reach.drive(value);
                }
                node.set_rare(x, |r| &mut r.gestures.pan_x);
                node.set_rare(y, |r| &mut r.gestures.pan_y);
                flags |= dirty::PAN;
            }
            Prop::PanEnabled(enabled) => {
                if node.pan_enabled != enabled {
                    node.pan_enabled = enabled;
                    flags |= dirty::PAN | dirty::EVENTS;
                }
            }
            Prop::PanScrollHandoff(value) => {
                let props = node.props.get_or_insert_default();
                if props.pan_scroll_handoff != value {
                    props.pan_scroll_handoff = value;
                    flags |= dirty::VIEW_PROPS;
                }
            }
            Prop::SheetScrollHandoff(value) => {
                let props = node.props.get_or_insert_default();
                if props.sheet_scroll_handoff != value {
                    props.sheet_scroll_handoff = value;
                    flags |= dirty::VIEW_PROPS;
                }
            }
            Prop::ContextMenuTrigger(value) => {
                let props = node.props.get_or_insert_default();
                if props.context_menu_trigger != value {
                    props.context_menu_trigger = value;
                    flags |= dirty::VIEW_PROPS;
                }
            }
            Prop::CanvasFontSize(base) => {
                if node.kind == Kind::Canvas {
                    let next = (base.0.is_finite() && base.0 > 0.0).then_some(base);
                    let was = node.rare().canvas_font_size;
                    if was != next {
                        node.set_rare(next, |r| &mut r.canvas_font_size);
                        if next.is_some() && was.is_none() {
                            self.font_sized_readers += 1;
                        } else if next.is_none() && was.is_some() {
                            self.font_sized_readers -= 1;
                        }
                        if next.is_some() {
                            self.font_sized_pending.push(key);
                        }
                        if let Some(drawing) = self.nodes[key as usize].rare().drawing.clone()
                            && self.sync_canvas_natural_size(key, &drawing)
                        {
                            flags |= dirty::CANVAS;
                        }
                    }
                }
            }
            Prop::PinchValue(value) => {
                if let Some(value) = value {
                    self.reach.drive(value);
                }
                node.set_rare(value, |r| &mut r.gestures.pinch);
                flags |= dirty::PAN;
            }
            Prop::RotationValue(value) => {
                if let Some(value) = value {
                    self.reach.drive(value);
                }
                node.set_rare(value, |r| &mut r.gestures.rotation);
                flags |= dirty::PAN;
            }
            Prop::TextSource(source) => {
                if node.kind == Kind::Text && self.text_sources.get(&key).cloned() != source {
                    match source {
                        Some(s) => {
                            self.text_sources.insert(key, s);
                        }
                        None => {
                            self.text_sources.remove(&key);
                        }
                    }
                    self.mark_text_block(key);
                }
            }
            Prop::AllowFontScaling(allow) => {
                if node.rare().paragraph.allow_font_scaling != allow {
                    node.rare_mut().paragraph.allow_font_scaling = allow;
                    self.font_settings_changed(key);
                }
            }
            Prop::SelectionColor(color) if node.input.is_none() => {
                if node.rare().paragraph.selection_color != color {
                    node.rare_mut().paragraph.selection_color = color;
                    if node.kind == Kind::Text {
                        self.mark_text_block(key);
                    } else {
                        // A view's: the texts and inputs inside take it
                        // (`inherited_text_props`).
                        self.mark_inheriting_text(key);
                    }
                }
            }
            Prop::AdjustsFontSizeToFit(_) | Prop::MinimumFontScale(_) => {
                let before = node.rare().paragraph;
                let mut after = before;
                match prop {
                    Prop::AdjustsFontSizeToFit(on) => after.fit = on,
                    Prop::MinimumFontScale(min) => after.min_font_scale = min,
                    _ => {}
                }
                if (after.fit, after.min_font_scale) != (before.fit, before.min_font_scale) {
                    node.rare_mut().paragraph = after;
                    self.queue_text(key);
                    if let Some(layout) = self.nodes[key as usize].layout
                        && let Some(LeafContext::Text(cx)) =
                            self.layout.get_node_context_mut(layout)
                    {
                        cx.laid_out = None;
                        cx.source_geometry = None;
                    }
                }
            }
            Prop::MaxFontSizeMultiplier(max) => {
                if node.rare().paragraph.max_font_multiplier != max {
                    node.rare_mut().paragraph.max_font_multiplier = max;
                    self.font_settings_changed(key);
                }
            }
            Prop::PointerEvents(value) => {
                let props = node.props.get_or_insert_default();
                if props.pointer_events != value {
                    props.pointer_events = value;
                    flags |= dirty::VIEW_PROPS;
                }
            }
            Prop::HitSlop(value) => {
                let props = node.props.get_or_insert_default();
                if props.hit_slop != value {
                    props.hit_slop = value;
                    flags |= dirty::VIEW_PROPS;
                    slop_moved = true;
                }
            }
            Prop::Href(value) => {
                let value = value.filter(|href| !href.is_empty());
                let props = node.props.get_or_insert_default();
                if props.href != value {
                    props.href = value;
                    flags |= dirty::VIEW_PROPS;
                    // A span's is recorded in its block's text (`link_hrefs`).
                    if node.kind == Kind::Text && node.inline {
                        rebuild_span = true;
                    }
                }
            }
            Prop::PanActivation(value) => {
                let props = node.props.get_or_insert_default();
                if props.pan_activation != value {
                    props.pan_activation = value;
                    flags |= dirty::VIEW_PROPS;
                }
            }
            Prop::InsetPadding(insets) | Prop::InsetMargin(insets) => {
                let slot = usize::from(matches!(prop, Prop::InsetMargin(_)));
                let mut all = node.rare().insets.as_deref().copied().unwrap_or_default();
                if all[slot] != insets {
                    all[slot] = insets;
                    node.set_rare(
                        (all != <[EdgeInsets; 2]>::default()).then(|| Box::new(all)),
                        |r| &mut r.insets,
                    );
                    self.restyle(key);
                }
                return Ok(());
            }
            Prop::Class(names) => {
                self.set_classes(key, Some(names), None);
                return Ok(());
            }
            Prop::ClassList(list) => {
                self.set_classes(key, None, Some(list));
                return Ok(());
            }
            Prop::TailwindTheme(json) => {
                self.set_tailwind_theme(&json);
                return Ok(());
            }
            Prop::UiTheme(json) => {
                self.set_ui_theme(&json);
                return Ok(());
            }
            Prop::SnapToWindowMargin(margin) => {
                self.set_snap_to_window_margin(margin);
                return Ok(());
            }
            Prop::LayoutDirection(rtl) => {
                // The surface's direction (the root's): the user's language, as
                // JS or the policy sets it.
                if key == self.root && node.direction != Some(rtl) {
                    node.direction = Some(rtl);
                    self.mount.push(MountItem::LayoutDirection { rtl });
                    self.update_direction(key);
                    self.root_direction_changed(rtl);
                }
                return Ok(());
            }
            Prop::Appearance(appearance) => {
                // The app's appearance (the root's): `nsh.json`,
                // `setColorScheme`.
                if key == self.root {
                    self.set_appearance(appearance);
                }
                return Ok(());
            }
            Prop::Keymap(keymap) => {
                // The surface's shortcuts (the root's): `nsh/keymap`.
                if key == self.root {
                    let keymap = self.keymap_with_focus(keymap);
                    self.mount.push(MountItem::Keymap(keymap));
                }
                return Ok(());
            }
            Prop::LongPressDelay(value) => {
                let props = node.props.get_or_insert_default();
                if props.long_press_delay != value {
                    props.long_press_delay = value;
                    flags |= dirty::VIEW_PROPS;
                }
            }
            Prop::Ripple(value) => {
                let props = node.props.get_or_insert_default();
                if props.ripple != value {
                    props.ripple = value;
                    flags |= dirty::VIEW_PROPS;
                }
            }
            Prop::Elevation(value) => {
                let value = value.max(Points::ZERO);
                if node.rare().elevation != value {
                    node.set_rare(value, |r| &mut r.elevation);
                    flags |= dirty::VIEW;
                }
            }
            Prop::ParentCorners(value) => {
                if node.rare().parent_corners != value {
                    node.set_rare(value, |r| &mut r.parent_corners);
                    flags |= dirty::VIEW;
                    if value {
                        self.parent_cornered.insert(id);
                    } else {
                        self.parent_cornered.remove(&id);
                    }
                }
            }
            Prop::OwnBox(value) => {
                if let Some(layout) = node.layout
                    && self.layout.set_boxed(layout, value)
                {
                    self.needs_layout = true;
                }
            }
            Prop::BackdropMaterial(value) => {
                if node.rare().backdrop_material != value {
                    node.set_rare(value, |r| &mut r.backdrop_material);
                    flags |= dirty::VIEW;
                }
            }
            Prop::MacOsBackdrop(value) => {
                if node.rare().macos_backdrop != value {
                    node.set_rare(value, |r| &mut r.macos_backdrop);
                    flags |= dirty::VIEW;
                }
            }
            Prop::WindowsBackdrop(value) => {
                if node.rare().windows_backdrop != value {
                    node.set_rare(value, |r| &mut r.windows_backdrop);
                    flags |= dirty::VIEW;
                }
            }
            Prop::ActiveStyle(patch) => {
                self.set_part_style(key, classes::Part::Active, patch);
                return Ok(());
            }
            Prop::HoverStyle(patch) => {
                self.set_part_style(key, classes::Part::Hover, patch);
                return Ok(());
            }
            Prop::FocusStyle(patch) => {
                self.set_part_style(key, classes::Part::Focus, patch);
                return Ok(());
            }
            Prop::DisabledStyle(patch) => {
                self.set_part_style(key, classes::Part::Disabled, patch);
                return Ok(());
            }
            Prop::SelectedStyle(patch) => {
                self.set_part_style(key, classes::Part::Selected, patch);
                return Ok(());
            }
            Prop::CheckedStyle(patch) => {
                self.set_part_style(key, classes::Part::Checked, patch);
                return Ok(());
            }
            Prop::IndeterminateStyle(patch) => {
                self.set_part_style(key, classes::Part::Indeterminate, patch);
                return Ok(());
            }
            Prop::PressedStyle(patch) => {
                self.set_part_style(key, classes::Part::Pressed, patch);
                return Ok(());
            }
            Prop::ExpandedStyle(patch) => {
                self.set_part_style(key, classes::Part::Expanded, patch);
                return Ok(());
            }
            Prop::FocusWithinStyle(patch) => {
                self.set_part_style(key, classes::Part::FocusWithin, patch);
                return Ok(());
            }
            Prop::FocusVisibleStyle(patch) => {
                self.set_part_style(key, classes::Part::FocusVisible, patch);
                return Ok(());
            }
            Prop::ProjectedStates(states) => {
                self.set_projected_states(key, states);
                return Ok(());
            }
            Prop::ProjectedData(data) => {
                let data = self.with_drag_flags(key, data);
                self.set_projected_data(key, data);
                return Ok(());
            }
            Prop::ProjectedActive(group) => {
                self.set_projected_active(key, group);
                return Ok(());
            }
            Prop::HeaderStyle(patch) => {
                self.set_part_style(key, classes::Part::Header, patch);
                return Ok(());
            }
            Prop::HeaderClass(names) => {
                self.set_part_class(key, classes::Part::Header, &names);
                return Ok(());
            }
            Prop::HeaderClassList(list) => {
                self.set_part_class_list(key, classes::Part::Header, list);
                return Ok(());
            }
            Prop::ListContentClass(names) => {
                self.set_part_class(key, classes::Part::Content, &names);
                return Ok(());
            }
            Prop::LargeContentSymbol(value) => {
                let props = node.props.get_or_insert_default();
                if props.large_content_symbol != value {
                    props.large_content_symbol = value;
                    flags |= dirty::VIEW_PROPS;
                }
            }
            Prop::TestId(value) => {
                let props = node.props.get_or_insert_default();
                if props.test_id != value {
                    props.test_id = value;
                    flags |= dirty::VIEW_PROPS;
                    // A span's id is recorded in its block's text.
                    if node.kind == Kind::Text && node.inline {
                        rebuild_span = true;
                    }
                }
            }
            Prop::ClearsKeyboard(value) => {
                if node.rare().clears_keyboard != value {
                    // The `env()` terms in its subtree may come to
                    // something else: `sync_env` compares them all at the
                    // end of the commit and restyles the ones that did.
                    node.set_rare(value, |r| &mut r.clears_keyboard);
                }
            }
            Prop::CopyText(value) => {
                if node.rare().copy_text != value {
                    node.set_rare(value, |r| &mut r.copy_text);
                    // Its block's text holds it; a render's content's is
                    // its placeholder's (`Core::attachment_copy_text`).
                    copy_text_changed = true;
                }
            }
            Prop::WebElement(value) => {
                let props = node.props.get_or_insert_default();
                if props.web_element != value {
                    props.web_element = value;
                    flags |= dirty::VIEW_PROPS;
                }
            }
            Prop::WindowDrag(value) => {
                let props = node.props.get_or_insert_default();
                if props.window_drag != value {
                    props.window_drag = value;
                    flags |= dirty::VIEW_PROPS;
                }
            }
            Prop::WindowControl(value) => {
                let props = node.props.get_or_insert_default();
                if props.window_control != value {
                    props.window_control = value;
                    flags |= dirty::VIEW_PROPS;
                }
            }
            Prop::WindowResize(value) => {
                let props = node.props.get_or_insert_default();
                if props.window_resize != value {
                    props.window_resize = value;
                    flags |= dirty::VIEW_PROPS;
                }
            }
            Prop::Focusable(value) => {
                let props = node.props.get_or_insert_default();
                if props.focusable != value {
                    props.focusable = value;
                    flags |= dirty::VIEW_PROPS;
                }
            }
            Prop::PointerLock(locked) => {
                self.commands
                    .push((id, crate::Command::SetPointerLock(locked)));
            }
            Prop::KeyCapture(value) => {
                let props = node.props.get_or_insert_default();
                if props.key_capture != value {
                    props.key_capture = value;
                    flags |= dirty::VIEW_PROPS;
                    key_ancestry = true;
                }
            }
            Prop::DetectSelectionData(value) => {
                let props = node.props.get_or_insert_default();
                if props.detect_selection_data != value {
                    props.detect_selection_data = value;
                    flags |= dirty::VIEW_PROPS;
                }
            }
            Prop::SelectableView(value) => {
                let props = node.props.get_or_insert_default();
                if props.selectable_view != value {
                    props.selectable_view = value;
                    flags |= dirty::VIEW_PROPS;
                }
            }
            Prop::ContextMenu(menu) => {
                let menu = menu.map(|items| crate::desktop::MenuItem::context_menu(&items).into());
                let props = node.props.get_or_insert_default();
                if props.context_menu != menu {
                    props.context_menu = menu;
                    flags |= dirty::VIEW_PROPS;
                }
            }
            Prop::SelectionDocument(document) => {
                let props = node.props.get_or_insert_default();
                if props.selection_document != document {
                    props.selection_document = document;
                    flags |= dirty::VIEW_PROPS;
                }
            }
            Prop::DocumentLine(line) => {
                let props = node.props.get_or_insert_default();
                if props.document_line != line {
                    props.document_line = line;
                    flags |= dirty::VIEW_PROPS;
                }
            }
            Prop::ContinuesText(value) => {
                let props = node.props.get_or_insert_default();
                if props.continues_text != value {
                    props.continues_text = value;
                    flags |= dirty::VIEW_PROPS;
                }
            }
            Prop::Accessibility(prop) => {
                // A label changing on mounted props goes alone: it is
                // the one that follows app state (a count, a value).
                let label_only =
                    node.props.is_some() && matches!(prop, AccessibilityProp::Label(_));
                let props = node.props.get_or_insert_default();
                let a = &mut props.accessibility;
                let before = a.clone();
                match prop {
                    AccessibilityProp::Accessible(v) => a.accessible = v,
                    AccessibilityProp::Label(v) => a.label = v,
                    AccessibilityProp::Hint(v) => a.hint = v,
                    AccessibilityProp::Description(v) => a.description = v,
                    AccessibilityProp::Role(v) => {
                        let summary = crate::AccessibilityRole::Summary;
                        if (a.role == summary) != (v == summary)
                            && self.layout.grid().is_some()
                            && let Some(layout) = node.layout
                        {
                            self.layout.mark_dirty(layout);
                            self.needs_layout = true;
                        }
                        a.role = v;
                    }
                    AccessibilityProp::State(v) => a.state = v,
                    AccessibilityProp::Value(v) => a.value = v,
                    AccessibilityProp::Hidden(v) => a.hidden = v,
                    AccessibilityProp::Important(accessible, hidden) => {
                        a.accessible = accessible;
                        a.hidden = hidden;
                    }
                    AccessibilityProp::LiveRegion(v) => a.live_region = v,
                    AccessibilityProp::Actions(v) => a.actions = v,
                    AccessibilityProp::Level(v) => a.level = v,
                    AccessibilityProp::Orientation(v) => a.orientation = v,
                    // Set as relations, above.
                    AccessibilityProp::ActiveDescendant(_)
                    | AccessibilityProp::Controls(_)
                    | AccessibilityProp::DescribedBy(_) => {}
                }
                let states = classes::accessibility_states(&a.state);
                let states_changed = states != classes::accessibility_states(&before.state);
                if *a != before {
                    flags |= if label_only {
                        dirty::LABEL
                    } else {
                        dirty::VIEW_PROPS
                    };
                }
                if states_changed {
                    if flags != 0 {
                        self.mark(key, flags);
                        if self.nodes[key as usize].kind == Kind::Text {
                            self.mark_text_block(key);
                        }
                    }
                    self.set_accessibility_states(key, states);
                    return Ok(());
                }
            }
            Prop::KeyboardDismissMode(mode) => {
                if let Some(scroll) = node.scroll.as_mut() {
                    scroll.keyboard_dismiss = mode;
                    flags |= dirty::SCROLL;
                }
            }
            // `animation` on a dialog: the value pages and dialogs share.
            Prop::Screen(ScreenProp::Animation(a)) if node.kind == Kind::Modal => {
                if let Some(root) = node.root.as_mut() {
                    root.modal.animation = match a {
                        ScreenAnimation::Default | ScreenAnimation::Slide => ModalAnimation::Slide,
                        ScreenAnimation::Fade | ScreenAnimation::Shared => ModalAnimation::Fade,
                        ScreenAnimation::None => ModalAnimation::None,
                    };
                    flags |= dirty::MODAL;
                }
            }
            Prop::Screen(prop) => {
                if let Some(root) = node.root.as_mut() {
                    let c = &mut root.screen;
                    match prop {
                        ScreenProp::Title(v) => c.title = v,
                        ScreenProp::HeaderVisible(v) => c.header_visible = v,
                        ScreenProp::HeaderLargeTitle(v) => c.large_title = v,
                        ScreenProp::HeaderTransparent(v) => c.header_transparent = v,
                        ScreenProp::HeaderShadowVisible(v) => c.header_shadow_visible = v,
                        ScreenProp::HeaderTitleAlign(v) => c.title_align = v,
                        ScreenProp::HeaderBackgroundOnScroll(v) => {
                            c.header_background_on_scroll = v
                        }
                        ScreenProp::HidesBottomBarWhenPushed(v) => {
                            c.hides_bottom_bar_when_pushed = v
                        }
                        ScreenProp::ContentBackground(v) => c.content_background = v,
                        ScreenProp::HeaderBackTitle(v) => c.back_title = v,
                        ScreenProp::HeaderBackVisible(v) => c.back_visible = v,
                        ScreenProp::HeaderRightSystemItem(v) => c.right_system_item = v,
                        ScreenProp::HeaderRightSymbol(v) => c.right_symbol = v,
                        ScreenProp::HeaderLeftSystemItem(v) => c.left_system_item = v,
                        ScreenProp::HeaderLeftSymbol(v) => c.left_symbol = v,
                        ScreenProp::HeaderRightItems(v) => c.right_items = v,
                        ScreenProp::HeaderLeftItems(v) => c.left_items = v,
                        ScreenProp::PopOnSwipe(v) => c.gesture_enabled = v,
                        ScreenProp::PopOnBack(v) => c.prevent_back = !v,
                        ScreenProp::Animation(v) => {
                            if c.animation == v {
                                return Ok(());
                            }
                            c.animation = v;
                            let heroes = &mut self.shared.heroes;
                            heroes.retain(|&k| k != key);
                            if v == ScreenAnimation::Shared {
                                heroes.push(key);
                                // Its links are looked for once the commit is laid out.
                                if !self.shared.hero_changed.contains(&key) {
                                    self.shared.hero_changed.push(key);
                                }
                            } else {
                                c.hero_links.clear();
                                root.hero_names.clear();
                            }
                            // The transition leaves the header's measured height intact,
                            // even when the page goes away before the next layout.
                            self.mark(key, dirty::SCREEN | dirty::SCREEN_ANIMATION);
                            return Ok(());
                        }
                        ScreenProp::ZoomTransition(v) => {
                            let on = v.is_some();
                            root.zoom_transition = v;
                            let zooming = &mut self.shared.zooming;
                            zooming.retain(|&k| k != key);
                            if on {
                                zooming.push(key);
                            }
                        }
                        // Taken by `set_prop`.
                        ScreenProp::StatusBar(_) | ScreenProp::Orientations(_) => {}
                    }
                    if node.kind == Kind::Modal {
                        flags |= dirty::MODAL;
                    } else {
                        // Header changes move the content.
                        root.laid_out = None;
                        self.needs_layout = true;
                        flags |= dirty::SCREEN;
                    }
                }
            }
            Prop::NativeId(name) => {
                if node.kind == Kind::InputAccessory {
                    let attached = node.parent != NO_KEY;
                    if attached {
                        self.accessory_attached(key, false);
                    }
                    if let Some(root) = self.nodes[key as usize].root.as_mut() {
                        root.native_id = name;
                    }
                    if attached {
                        self.accessory_attached(key, true);
                    }
                    return Ok(());
                }
                // Other views: the embedding app finds them by it
                // (`watchScroll`).
                let value: Option<Arc<str>> = name.as_deref().map(Into::into);
                let props = node.props.get_or_insert_default();
                if props.native_id != value {
                    props.native_id = value;
                    flags |= dirty::VIEW_PROPS;
                }
            }
            Prop::Modal(prop) => {
                if let Some(root) = node.root.as_mut() {
                    let c = &mut root.modal;
                    match prop {
                        ModalProp::Animation(v) => c.animation = v,
                        ModalProp::Presentation(v) => c.presentation = v,
                        ModalProp::StatusBarTranslucent(v) => c.status_bar_translucent = v,
                        ModalProp::Orientations(v) => c.orientations = v,
                        ModalProp::CloseOnEscape(v) => c.close_on_escape = v,
                        ModalProp::CloseOnBackdropPress(v) => c.close_on_backdrop_press = v,
                        ModalProp::CloseOnSwipe(v) => c.close_on_swipe = v,
                        ModalProp::Detents(v) => c.detents = v,
                        ModalProp::Detent(v) => c.detent = v,
                        ModalProp::DefaultDetent(v) => c.default_detent = v,
                        ModalProp::Grabber(v) => c.grabber = v,
                        ModalProp::LargestUndimmedDetent(v) => c.largest_undimmed_detent = v,
                        ModalProp::Closing(v) => c.closing = v,
                        // The core's alone: no platform reads it.
                        ModalProp::AutoFocus(v) => {
                            root.keeps_focus = !v;
                            return Ok(());
                        }
                    }
                    flags |= dirty::MODAL;
                }
            }
            Prop::Overlay(crate::OverlayProp::Trigger(trigger)) => {
                self.set_overlay_trigger(key, trigger);
                return Ok(());
            }
            Prop::Overlay(crate::OverlayProp::PassSecondaryPress(pass)) => {
                if let Some(state) = self.overlay_mut(key)
                    && state.pass_secondary_press != pass
                {
                    state.pass_secondary_press = pass;
                    self.dirty_overlay_watch();
                }
                return Ok(());
            }
            Prop::Overlay(crate::OverlayProp::Closing(closing)) => {
                if let Some(state) = self.overlay_mut(key)
                    && state.closing != closing
                {
                    state.closing = closing;
                    if self.nodes[key as usize]
                        .events
                        .contains(EventKind::PressOutside)
                    {
                        self.mark(key, dirty::EVENTS);
                    }
                    self.dirty_overlay_watch();
                }
                return Ok(());
            }
            Prop::Overlay(crate::OverlayProp::DragPreview(mark)) => {
                self.set_drag_preview_mark(key, mark);
                return Ok(());
            }
            Prop::Overlay(crate::OverlayProp::EscapeOnly(escape_only)) => {
                if let Some(state) = self.overlay_mut(key)
                    && state.escape_only != escape_only
                {
                    state.escape_only = escape_only;
                    self.dirty_overlay_watch();
                }
                return Ok(());
            }
            Prop::Overlay(prop) => {
                use crate::OverlayProp;
                // A hint makes an overlay a tooltip's, which counts among no
                // siblings (`is_element_child`): theirs move.
                let parent = node.parent;
                if matches!(prop, OverlayProp::Hint(_)) && parent != NO_KEY {
                    if self.nodes[parent as usize]
                        .positional
                        .has(Positional::CHILDREN)
                    {
                        self.positional_parents.remove(&parent);
                        self.queue_positions(parent);
                    }
                    self.queue_spacing(parent, NO_KEY, None);
                }
                self.set_overlay_config(key, |c| match prop {
                    OverlayProp::Anchor(v) => c.anchor = v,
                    OverlayProp::Placement(v) => c.placement = v,
                    OverlayProp::Align(v) => c.align = v,
                    OverlayProp::Offset(v) => c.offset = v,
                    OverlayProp::Margin(v) => c.margin = v,
                    OverlayProp::Hint(v) => c.hint = v,
                    OverlayProp::Open(v) => c.open = v,
                    OverlayProp::Cover(v) => c.cover = v,
                    OverlayProp::Trigger(_)
                    | OverlayProp::PassSecondaryPress(_)
                    | OverlayProp::Closing(_)
                    | OverlayProp::EscapeOnly(_)
                    | OverlayProp::DragPreview(_) => {
                        unreachable!()
                    }
                });
                if matches!(prop, OverlayProp::Margin(_))
                    && let Some(state) = self.overlay_mut(key)
                    && !state.margin_set
                {
                    state.margin_set = true;
                    state.placed = None;
                    self.needs_layout = true;
                }
                return Ok(());
            }
            Prop::Tooltip(content) => {
                self.set_tooltip(key, content);
                return Ok(());
            }
            Prop::DragValue(value) => {
                self.set_drag_value(key, value);
                return Ok(());
            }
            Prop::DragPreview(content) => {
                self.set_drag_preview(key, content);
                return Ok(());
            }
            Prop::CanDrop(can_drop) => {
                let id = node.id;
                self.set_can_drop(id, can_drop);
                return Ok(());
            }
            Prop::HeaderSlot(slot) => {
                if let Some(root) = node.root.as_mut()
                    && root.slot != slot
                {
                    root.slot = slot;
                    let parent = node.parent;
                    if parent != NO_KEY {
                        self.mark(parent, dirty::SCREEN);
                    }
                }
            }
            // `scrollable` of scroll views and lists.
            Prop::Native(NativeProp::Scrollable(on)) if node.scroll.is_some() => {
                let changed = self.nodes[key as usize]
                    .scroll
                    .as_ref()
                    .is_some_and(|scroll| scroll.behavior.enabled != on);
                let has_sources =
                    !self.source_texts.is_empty() || !self.source_providers.is_empty();
                if changed && has_sources {
                    self.mark_enclosing_reader_dirty(key, false);
                }
                if let Some(scroll) = self.nodes[key as usize].scroll.as_mut() {
                    scroll.behavior.enabled = on;
                    flags |= dirty::SCROLL_BEHAVIOR;
                }
                if changed && has_sources {
                    self.mark_enclosing_reader_dirty(key, false);
                }
            }
            Prop::Component(name) => {
                // `id` may be another name of the node (a nested
                // component's host): the platform knows it by its own.
                let id = node.id;
                let created = node.created;
                if let Some(component) = node.rare.as_deref_mut().and_then(|r| r.component.as_mut())
                {
                    match &component.name {
                        // Named after its native view was made (a Rust
                        // component whose root is `native()` takes its
                        // host's place, which is made first): the platform
                        // is told now, and gets every prop again after it.
                        None if created => {
                            component.name = Some(name.clone());
                            component.changed =
                                component.props.iter().map(|(k, _)| k.clone()).collect();
                            self.mount.push(MountItem::Component { id, name });
                            flags |= dirty::COMPONENT;
                            if !component.slots.is_empty() {
                                component.slots_changed.set(true);
                                flags |= dirty::ANIMATION;
                            }
                        }
                        None => component.name = Some(name),
                        Some(old) if *old != name => log::warn!(
                            target: "js",
                            "a native component cannot change from `{old}` to `{name}`; render a new element"
                        ),
                        Some(_) => {}
                    }
                }
            }
            Prop::ComponentPropBinding(name, value) => {
                if let Some(component) = node.rare.as_deref_mut().and_then(|r| r.component.as_mut())
                {
                    let slot = match component.slots.iter().position(|k| *k == name) {
                        Some(s) => Some(s as u16),
                        None if value.is_none() => None,
                        None => {
                            component.slots.push(name.clone());
                            component.slots_changed.set(true);
                            Some((component.slots.len() - 1) as u16)
                        }
                    };
                    if let Some(slot) = slot {
                        let at = component.bound.iter().position(|(s, _)| *s == slot);
                        match (at, value) {
                            (Some(i), Some(n)) => component.bound[i].1 = n,
                            (None, Some(n)) => component.bound.push((slot, n)),
                            (Some(i), None) => {
                                component.bound.remove(i);
                                // Its static value (or its removal) is sent again.
                                if !component.changed.contains(&name) {
                                    component.changed.push(name);
                                }
                                flags |= dirty::COMPONENT;
                            }
                            (None, None) => {}
                        }
                        flags |= dirty::ANIMATION;
                    }
                }
            }
            Prop::ComponentProp(name, value) => {
                if let Some(component) = node.rare.as_deref_mut().and_then(|r| r.component.as_mut())
                {
                    let at = component.props.iter().position(|(k, _)| *k == name);
                    match (at, value) {
                        (Some(i), Some(v)) => component.props[i].1 = v,
                        (None, Some(v)) => component.props.push((name.clone(), v)),
                        (Some(i), None) => {
                            component.props.swap_remove(i);
                        }
                        (None, None) => {}
                    }
                    if !component.changed.contains(&name) {
                        component.changed.push(name);
                    }
                    flags |= dirty::COMPONENT;
                }
            }
            Prop::Native(prop) => {
                if let NativeProp::Disabled(d) = prop {
                    // `disabled:` classes, on any element.
                    self.set_disabled(key, d);
                }
                // The platforms make a web view with its website data store
                // and the URL schemes it serves, from its first props: once
                // they have, those cannot change. A view whose `Create` is
                // still in this batch (a component's root, its host made
                // before its view's props are applied: #6734) still takes
                // them, in the props the platform makes it from.
                let node = &self.nodes[key as usize];
                let id = node.id;
                let read_at_make = node.created
                    && node.kind == Kind::WebView
                    && matches!(
                        prop,
                        NativeProp::Incognito(_)
                            | NativeProp::Zoomable(_)
                            | NativeProp::UrlSchemes(_)
                    );
                // Sent: the platform made it in an earlier batch.
                let sent = read_at_make
                    && !self
                        .mount
                        .iter()
                        .any(|m| matches!(m, MountItem::Create { id: n, .. } if *n == id));
                let node = &mut self.nodes[key as usize];
                if sent && let Some(NativeProps::WebView(p)) = node.rare().control.as_deref() {
                    let changed = match &prop {
                        NativeProp::Incognito(on) => Some(("`incognito` is", *on != p.incognito)),
                        NativeProp::Zoomable(on) => Some(("`zoomable` is", *on != p.zoomable)),
                        // A re-render builds new handlers: only a change
                        // of the schemes served is worth a warning.
                        NativeProp::UrlSchemes(schemes) => Some((
                            "URL schemes are",
                            !schemes
                                .iter()
                                .map(|s| s.scheme())
                                .eq(p.url_schemes.iter().map(|s| s.scheme())),
                        )),
                        _ => None,
                    };
                    if let Some((what, changed)) = changed {
                        if changed {
                            log::warn!(
                                target: "js",
                                "a web view's {what} read when it is made; render a new element to change it"
                            );
                        }
                        return Ok(());
                    }
                }
                if let Some(control) = node.rare.as_deref_mut().and_then(|r| r.control.as_mut()) {
                    apply_native(control, prop);
                    flags |= dirty::NATIVE;
                    // Props already queued for the view in this batch are the
                    // first it is made from: they take these too (only these:
                    // their URLs were checked as they were queued; in place,
                    // as `Core::drop_retagged` counts the items by position).
                    if read_at_make && let NativeProps::WebView(now) = &**control {
                        for item in &mut self.mount {
                            if let MountItem::NativeProps {
                                id: n,
                                props: NativeProps::WebView(queued),
                            } = item
                                && *n == id
                            {
                                queued.incognito = now.incognito;
                                queued.zoomable = now.zoomable;
                                queued.url_schemes = now.url_schemes.clone();
                            }
                        }
                    }
                }
            }
            Prop::Value(value) => {
                if let Some(input) = node.input.as_mut() {
                    input.value_set = true;
                    if input.value != value {
                        input.value = value;
                        flags |= dirty::INPUT_VALUE;
                        self.measure_input(key);
                    }
                }
            }
            Prop::DefaultValue(value) => {
                if let Some(input) = node.input.as_mut()
                    && !input.value_set
                {
                    input.value_set = true;
                    input.value = value;
                    flags |= dirty::INPUT_VALUE;
                    self.measure_input(key);
                }
            }
            prop => {
                let Some(input) = node.input.as_mut() else {
                    return Ok(());
                };
                let c = &mut input.config;
                let (changed, remeasure) = match prop {
                    Prop::Placeholder(text) => {
                        let changed = c.placeholder != text;
                        if changed {
                            c.placeholder = text;
                        }
                        (changed, true)
                    }
                    Prop::Multiline(multiline) => {
                        let changed = c.multiline != multiline;
                        if changed {
                            c.multiline = multiline;
                            // Only a multiline input shows a built-in bar.
                            self.scrollbars_pending.push(key);
                        }
                        (changed, true)
                    }
                    Prop::PlaceholderColor(color) => {
                        let changed = c.placeholder_color != color;
                        if changed {
                            c.placeholder_color = color;
                        }
                        (changed, false)
                    }
                    Prop::Secure(secure) => {
                        let changed = c.secure != secure;
                        if changed {
                            c.secure = secure;
                        }
                        (changed, false)
                    }
                    Prop::KeyboardType(keyboard) => {
                        let changed = c.keyboard != keyboard;
                        if changed {
                            c.keyboard = keyboard;
                        }
                        (changed, false)
                    }
                    Prop::KeyboardAppearance(appearance) => {
                        let changed = c.keyboard_appearance != appearance;
                        if changed {
                            c.keyboard_appearance = appearance;
                        }
                        (changed, false)
                    }
                    Prop::ReturnKeyType(return_key) => {
                        let changed = c.return_key != return_key;
                        if changed {
                            c.return_key = return_key;
                        }
                        (changed, false)
                    }
                    Prop::AutoCapitalize(mode) => {
                        let changed = c.auto_capitalize != mode;
                        if changed {
                            c.auto_capitalize = mode;
                        }
                        (changed, false)
                    }
                    Prop::AutoCorrect(on) => {
                        let changed = c.auto_correct != on;
                        if changed {
                            c.auto_correct = on;
                        }
                        (changed, false)
                    }
                    Prop::MaxLength(len) => {
                        let changed = c.max_length != len;
                        if changed {
                            c.max_length = len;
                        }
                        (changed, false)
                    }
                    Prop::Readonly(on) => {
                        let editable = !on;
                        let changed = c.editable != editable;
                        if changed {
                            c.editable = editable;
                        }
                        (changed, false)
                    }
                    Prop::SubmitBehavior(behavior) => {
                        let changed = c.submit_behavior != behavior;
                        if changed {
                            c.submit_behavior = behavior;
                        }
                        (changed, false)
                    }
                    Prop::PasteBehavior(behavior) => {
                        let changed = c.paste_behavior != behavior;
                        if changed {
                            c.paste_behavior = behavior;
                        }
                        (changed, false)
                    }
                    Prop::PasteMaxSize(max) => {
                        let changed = c.paste_max_size != max;
                        if changed {
                            c.paste_max_size = max;
                        }
                        (changed, false)
                    }
                    Prop::AutoFocus(on) => {
                        let changed = c.auto_focus != on;
                        if changed {
                            c.auto_focus = on;
                        }
                        (changed, false)
                    }
                    Prop::SelectTextOnFocus(on) => {
                        let changed = c.select_text_on_focus != on;
                        if changed {
                            c.select_text_on_focus = on;
                        }
                        (changed, false)
                    }
                    Prop::Caret(on) => {
                        let caret_hidden = !on;
                        let changed = c.caret_hidden != caret_hidden;
                        if changed {
                            c.caret_hidden = caret_hidden;
                        }
                        (changed, false)
                    }
                    Prop::InputAccessoryViewId(name) => {
                        let changed = c.accessory_id != name;
                        if changed {
                            c.accessory_id = name;
                        }
                        (changed, false)
                    }
                    Prop::SelectionColor(color) => {
                        let changed = c.selection_color != color;
                        if changed {
                            c.selection_color = color;
                        }
                        (changed, false)
                    }
                    Prop::CaretColor(color) => {
                        let changed = c.caret_color != color;
                        if changed {
                            c.caret_color = color;
                        }
                        (changed, false)
                    }
                    Prop::AutoFill(fill) => {
                        let changed = c.auto_fill != fill;
                        if changed {
                            c.auto_fill = fill;
                        }
                        (changed, false)
                    }
                    Prop::Selection(start, end) => {
                        // Applied after the batch's value.
                        let id = node.id;
                        self.commands
                            .push((id, Command::SetSelection { start, end }));
                        return Ok(());
                    }
                    _ => return Ok(()),
                };
                if changed {
                    flags |= dirty::INPUT;
                    if remeasure {
                        self.measure_input(key);
                    }
                }
            }
        }
        if flags != 0 {
            self.mark(key, flags);
            if self.nodes[key as usize].kind == Kind::Text {
                // Inline texts have no native view: their interaction props
                // must travel in the containing block's TextLink metadata.
                self.mark_text_block(key);
            }
        }
        if slop_moved {
            self.queue_parent_overflow(key);
        }
        if rebuild_span {
            self.mark_text_block(key);
        }
        if copy_text_changed {
            if self.nodes[key as usize].inline {
                self.mark_text_block(key);
            } else if let Some(place) = self.placed_in_text(key) {
                self.mark_text_block(place);
            }
        }
        if key_ancestry {
            self.key_ancestry_dirty = true;
        }
        Ok(())
    }
}

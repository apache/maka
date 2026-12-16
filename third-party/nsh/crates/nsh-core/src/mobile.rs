//! Capabilities specific to iOS and Android (TS
//! `nsh/mobile`): the system's tab bar ([`TabBar`]), a native component the
//! two backends register themselves ([`TAB_BAR_COMPONENT`]). Elsewhere, and
//! on a platform built outside NSH without a tab bar
//! ([`crate::platform::Environment::tab_bar`]), it takes no room and shows
//! nothing. Common controls belong to `nsh/base`, with one cross-platform
//! API; the tab bar is here because it is the app's top-level navigation,
//! not a form control. System-styled form controls are not part of the
//! runtime: an app that wants them adds them as an nshm.
//!
//! On iOS, [`TabView`] instead hosts navigation stacks in the system tab
//! controller, including its bottom accessory.
//!
//! It also opens the app's own page in the system's settings
//! ([`open_app_settings`], TS `AppSettings.open`), where the user turns
//! back on a permission they denied: iOS's Settings app at the app,
//! Android's App info. The core sends [`crate::Command::OpenAppSettings`]
//! to a platform whose [`crate::platform::Environment::app_settings`] is
//! set, which reports whether the system opened the page as
//! [`crate::EventKind::OpenAppSettings`]. Elsewhere (the desktops, the web,
//! a terminal, and an iPhone or iPad app running on a Mac, which has no
//! page of the app's own) it fails at once with
//! [`AppSettingsError::Unavailable`]. It acts on the application as a whole
//! (the embedding app's page, for an embedded view), so an app that
//! declares capabilities needs `application`.

pub use crate::element::has_liquid_glass;
use crate::{
    JsonValue,
    element::{
        JsHost, JsIn, JsKind, JsOwned, JsValue, NativeEvent, PropEnum as _, PropError, TsTypes,
        native,
    },
    platform::{TAB_BAR_COMPONENT, TAB_VIEW_COMPONENT},
    prelude::*,
};

/// The icon of a [`TabBarItem`]: a platform symbol by name, or an SVG
/// document the bar draws as a template image (tinted for the tab's
/// selection and appearance). TS writes a symbol as a plain string and
/// either kind as `<Icon symbol="house" />` / `<Icon svg={markup} />`
/// (`nsh/mobile`'s `Icon`).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum TabIcon {
    /// The platform's name for it: an SF Symbol on iOS (`"house"`), a
    /// drawable of the app on Android (`res/drawable/home.xml` is
    /// `"home"`, `"android:ic_menu_search"` the system's); TS's
    /// `platform.select` picks one per platform.
    Symbol(SharedString),
    /// An SVG document, fitted into the icon slot at the display scale
    /// (24 pt on iOS, 24 dp on Android) and tinted through its alpha.
    Svg(SharedString),
    /// An SVG with a platform symbol while it loads or if it cannot be drawn.
    SvgWithFallback {
        /// The SVG document.
        markup: SharedString,
        /// The platform symbol or drawable name.
        symbol: SharedString,
    },
}

impl TabIcon {
    /// A platform symbol by name ([`TabIcon::Symbol`]).
    pub fn symbol(name: impl Into<SharedString>) -> Self {
        Self::Symbol(name.into())
    }

    /// An SVG document ([`TabIcon::Svg`]), e.g.
    /// `TabIcon::svg(include_str!("library.svg"))`.
    pub fn svg(markup: impl Into<SharedString>) -> Self {
        Self::Svg(markup.into())
    }
    /// An SVG with a named fallback shown before or instead of a decoded image.
    pub fn svg_with_fallback(
        markup: impl Into<SharedString>,
        symbol: impl Into<SharedString>,
    ) -> Self {
        Self::SvgWithFallback {
            markup: markup.into(),
            symbol: symbol.into(),
        }
    }
}

/// A name is a platform symbol, so `.icon("house")` stays a symbol.
impl<T: Into<SharedString>> From<T> for TabIcon {
    fn from(name: T) -> Self {
        Self::Symbol(name.into())
    }
}

impl JsValue for TabIcon {
    fn ts_type(types: &mut TsTypes) -> String {
        types.declare("TabIcon", |_| {
            "/** A tab's icon as `<Icon symbol=\"house\" />` or `<Icon svg={markup} />` makes it\n \
             * (a JSX element, so any element type-checks; the bar takes only these). */\n\
             export type TabIcon = JSX.Element;"
                .into()
        });
        "string | TabIcon".into()
    }

    fn from_js(value: JsIn<'_>) -> Result<Self, PropError> {
        if let Some(name) = value.as_string() {
            return Ok(Self::Symbol(name.into()));
        }
        if value.kind() == JsKind::Object {
            let symbol = Option::<SharedString>::from_js(value.field("symbol")?.get())?;
            if let Some(markup) = Option::<SharedString>::from_js(value.field("svg")?.get())? {
                return Ok(match symbol {
                    Some(symbol) => Self::svg_with_fallback(markup, symbol),
                    None => Self::svg(markup),
                });
            }
            if let Some(name) = symbol {
                return Ok(Self::Symbol(name));
            }
        }
        Err(value.expected("a symbol name or an <Icon symbol={…} /> / <Icon svg={…} />"))
    }

    fn to_js<'a>(&self, host: &'a dyn JsHost) -> Result<JsOwned<'a>, PropError> {
        let owned = JsOwned::new(host, host.new_object()?);
        let raw = owned.get().raw();
        let set = |key, text: &SharedString| host.set_field(raw, key, host.new_string(text)?);
        match self {
            Self::Symbol(name) => set("symbol", name)?,
            Self::Svg(markup) => set("svg", markup)?,
            Self::SvgWithFallback { markup, symbol } => {
                set("svg", markup)?;
                set("symbol", symbol)?;
            }
        }
        Ok(owned)
    }
}

/// One tab of a [`TabBar`].
#[derive(Debug, Clone, Default, PartialEq, JsObject)]
#[non_exhaustive]
pub struct TabBarItem {
    /// Its title.
    pub title: SharedString,
    /// Its icon ([`TabIcon`]): a platform symbol by name, or an SVG
    /// document.
    #[prop(skip_none)]
    pub icon: Option<TabIcon>,
    /// Its icon while it is the selected tab ([`TabIcon`], any kind `icon`
    /// takes), e.g. a filled form of an outlined `icon`: iOS's
    /// `selectedImage`, an Android drawable for the selected state. The bar
    /// swaps the two as the selection moves, with no new `items`. `None`
    /// (the default) keeps `icon` for both states; while its SVG is being
    /// drawn, or if it cannot be drawn and has no named fallback, the
    /// selected tab shows `icon`. Without an `icon` the tab shows no icon
    /// while it is not selected.
    #[prop(skip_none)]
    pub selected_icon: Option<TabIcon>,
    /// Its badge: a text (`"3"`, `"New"`), or `""` for a badge with no
    /// text, a small dot by the icon on both platforms (Material 3's small
    /// badge on Android).
    /// `None` (the default) shows none. The badge is the system's
    /// (`badgeValue` on iOS, Material 3's on Android), and screen readers
    /// say its text with the title.
    #[prop(skip_none)]
    pub badge: Option<SharedString>,
}

impl TabBarItem {
    /// A tab titled `title`, with no icon.
    pub fn new(title: impl Into<SharedString>) -> Self {
        Self {
            title: title.into(),
            ..Self::default()
        }
    }

    /// Its icon ([`TabBarItem::icon`]): a name is a platform symbol
    /// (`.icon("house")`), [`TabIcon::svg`] an SVG document.
    pub fn icon(mut self, icon: impl Into<TabIcon>) -> Self {
        self.icon = Some(icon.into());
        self
    }

    /// Its icon while selected ([`TabBarItem::selected_icon`]), taking what
    /// [`TabBarItem::icon`] takes: `.icon("house").selected_icon("house.fill")`.
    pub fn selected_icon(mut self, icon: impl Into<TabIcon>) -> Self {
        self.selected_icon = Some(icon.into());
        self
    }

    /// Its badge ([`TabBarItem::badge`]): a text, or `""` for a badge with
    /// no text.
    pub fn badge(mut self, text: impl Into<SharedString>) -> Self {
        self.badge = Some(text.into());
        self
    }
}

/// Whether a [`TabBar`]'s tabs show their labels, each tab's title under its
/// icon (`labelVisibility`, Material's label visibility mode).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, crate::element::PropEnum)]
#[non_exhaustive]
pub enum TabLabelVisibility {
    /// Each tab's label, its title, under its icon (default), as the
    /// systems' bars show them.
    #[default]
    Visible,
    /// The icons alone, each centered in its tab, for a bar whose icons say
    /// enough on their own. A tab's title is still what VoiceOver and
    /// TalkBack say for it.
    Hidden,
}

/// When UIKit minimizes the tab bar.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, crate::element::PropEnum)]
#[non_exhaustive]
pub enum TabBarMinimizeBehavior {
    /// Use the system default.
    #[default]
    Automatic,
    /// Always keep the bar expanded.
    Never,
    /// Minimize while scrolling down.
    OnScrollDown,
    /// Minimize while scrolling up.
    OnScrollUp,
}

/// Where UIKit is displaying the tab accessory.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, crate::element::PropEnum)]
#[non_exhaustive]
pub enum TabAccessoryPlacement {
    /// No active accessory.
    #[default]
    None,
    /// Above the full bar.
    Regular,
    /// Beside the minimized bar.
    Inline,
}

/// The props of [`TabView`].
#[derive(Debug, Clone, PartialEq, Props)]
pub struct TabViewProps {
    /// One item per navigation stack, in order.
    #[prop(default)]
    pub items: Prop<Vec<TabBarItem>>,
    /// The selected stack, starting at zero.
    #[prop(default)]
    pub selected_index: Prop<u32>,
    /// Hide the tab bar and its accessory together (for example while selecting rows).
    #[prop(default)]
    pub tab_bar_hidden: Prop<bool>,
    /// When to minimize the bar on iOS 26 and later.
    #[prop(default)]
    pub minimize_behavior: Prop<TabBarMinimizeBehavior>,
    /// Content hosted by the system above or beside the bar.
    pub accessory: Prop<Option<Slot>>,
    /// One NavStack per tab.
    pub children: Prop<Children>,
}

/// The events of [`TabView`].
#[derive(Debug, Clone, PartialEq, Event)]
pub enum TabViewEvent {
    /// The user selected another tab.
    #[args(index)]
    Change(u32),
    /// The user tapped the current tab.
    #[args(index)]
    Reselect(u32),
    /// UIKit changed the accessory's presentation.
    #[args(placement)]
    AccessoryPlacementChange(TabAccessoryPlacement),
}

/// An iOS tab controller. UIKit owns the stacks' visibility and transitions.
#[component]
pub fn TabView(props: TabViewProps, cx: Scope<TabViewEvent>) -> impl IntoElement {
    let page = signal(Size::<Points>::default());
    let accessory = signal(Size::<Points>::default());
    // The last wrapper always reserves the accessory slot. UIKit reparents
    // its content and each stack's controller, not these layout boxes.
    let wrapper = |size: Signal<Size<Points>>| {
        view()
            .absolute()
            .top(px(0.0))
            .left(px(0.0))
            .w(move || size.get().width)
            .h(move || size.get().height)
            .opacity(0.0)
            .pointer_events(PointerEvents::None)
            .grid()
            .grid_cols(1)
            .grid_rows(1)
    };
    view()
        .relative()
        .min_w(px(0.0))
        .min_h(px(0.0))
        .children_each(props.children, move |child, _| wrapper(page).child(child))
        .child(wrapper(accessory).child(props.accessory.place(|slot| slot)))
        .child(
            native(TAB_VIEW_COMPONENT)
                .absolute()
                .inset_0()
                .prop("items", move || props.items.with(|items| tabs_json(items)))
                .prop("selectedIndex", move || {
                    JsonValue::from(props.selected_index.get())
                })
                .prop("tabBarHidden", move || {
                    JsonValue::Bool(props.tab_bar_hidden.get())
                })
                .prop("minimizeBehavior", move || {
                    JsonValue::from(props.minimize_behavior.get().js_name())
                })
                .prop("accessory", move || {
                    JsonValue::Bool(props.accessory.with(Option::is_some))
                })
                .prop("tint", tab_tint)
                .on_native_event(move |event: &NativeEvent| {
                    let data = &event.data;
                    match &*event.name {
                        "layout" | "accessoryLayout" => {
                            let (Some(w), Some(h)) =
                                (data["width"].as_f64(), data["height"].as_f64())
                            else {
                                return;
                            };
                            let size = Size::new(px(w as f32), px(h as f32));
                            if &*event.name == "layout" {
                                page.set(size);
                            } else {
                                accessory.set(size);
                            }
                        }
                        "change" | "reselect" => {
                            let Some(index) = data.as_u64() else { return };
                            cx.emit(if &*event.name == "change" {
                                TabViewEvent::Change(index as u32)
                            } else {
                                TabViewEvent::Reselect(index as u32)
                            });
                        }
                        "accessoryPlacement" => {
                            let placement = match data.as_str() {
                                Some("inline") => TabAccessoryPlacement::Inline,
                                Some("regular") => TabAccessoryPlacement::Regular,
                                Some("none") => TabAccessoryPlacement::None,
                                _ => return,
                            };
                            cx.emit(TabViewEvent::AccessoryPlacementChange(placement));
                        }
                        _ => {}
                    }
                }),
        )
}

fn tab_tint() -> JsonValue {
    tokens()
        .color("primary")
        .map_or(JsonValue::Null, |primary| color(primary).to_hex().into())
}

/// The props of [`TabBar`].
#[derive(Debug, Clone, PartialEq, Props)]
pub struct TabBarProps {
    /// The tabs, in order.
    #[prop(default)]
    pub items: Prop<Vec<TabBarItem>>,
    /// The selected tab, by index (default 0; one past the tabs selects
    /// none). The app owns it: the user's choice is reported with
    /// `onChange`.
    #[prop(default)]
    pub selected_index: Prop<u32>,
    /// Out of sight, without a transition (default false): the app sets it when
    /// it switches tabs, whose pages are kept and shown again as they were.
    #[prop(default)]
    pub hidden: Prop<bool>,
    /// Whether the tabs show their labels, their titles, under their icons
    /// (default [`TabLabelVisibility::Visible`]). Hidden, iOS gives each
    /// title to VoiceOver alone and Android to TalkBack alone, and the bar
    /// keeps its height.
    #[prop(default)]
    pub label_visibility: Prop<TabLabelVisibility>,
}

/// The events of a [`TabBar`].
#[derive(Debug, Clone, PartialEq, Event)]
pub enum TabBarEvent {
    /// The user chose a tab: its index. The bar shows the choice at once,
    /// as the system's does; the app shows the tab's content and sets
    /// `selectedIndex`.
    #[args(index)]
    Change(u32),
}

/// The system's tab bar: `UITabBar` on iOS (Liquid Glass on iOS 26), a
/// Material 3 Expressive navigation bar on Android, each in the system's
/// look. The app gives the tabs (`items`), says which is selected
/// (`selectedIndex`), hears the user's choice (`onChange`), places the bar
/// with its `class` and `style` and shows the selected tab's content; the
/// bar's height is the system's where the style leaves it open. The
/// selected tab takes the theme's `primary` (the other tabs keep the
/// system's). On Android the bar's color is the element's background color
/// (`class`, `style`, which an app sets to the page shown), else the theme's
/// `background`; iOS keeps the system's material, with the element's
/// background behind it as any element's. The desktops and the web have no
/// system tab bar: there it takes no room and shows nothing, and the app
/// shows its tabs with `nsh/base`'s `Tabs`.
#[component]
pub fn TabBar(props: TabBarProps, cx: Scope<TabBarEvent>) -> impl IntoElement {
    if !crate::element::has_tab_bar() {
        return view().hidden().into_element();
    }
    let items = props.items;
    let bar = native(TAB_BAR_COMPONENT)
        // The bar's own view fills the element and takes every press it
        // wants; the element must not take the strip it leaves once it is
        // out of sight (`hidden`, or the navigation stack's
        // `hidesBottomBarWhenPushed`), where an app draws controls of its
        // own.
        .pointer_events(PointerEvents::BoxNone)
        .prop("items", move || items.with(|items| tabs_json(items)))
        .prop("selectedIndex", move || {
            JsonValue::from(props.selected_index.get())
        })
        .prop("hidden", move || JsonValue::Bool(props.hidden.get()))
        .prop("labelVisibility", move || {
            JsonValue::from(props.label_visibility.get().js_name())
        })
        // One color, for the appearance shown: sent again when either changes.
        .prop("tint", tab_tint)
        .on_native_event(move |event: &NativeEvent| {
            if &*event.name == "change"
                && let Some(index) = event.data.as_u64()
            {
                cx.emit(TabBarEvent::Change(index as u32));
            }
        });
    // Android draws the bar's own background: the element's background
    // color, which the platform reads from the element's style, else the
    // theme's `background`, the pages' own (one color, for the appearance
    // shown, as `tint`). iOS keeps the system's material.
    if os() == crate::platform::Os::Android {
        bar.prop("background", || {
            tokens()
                .color("background")
                .map_or(JsonValue::Null, |background| {
                    color(background).to_hex().into()
                })
        })
        .into_element()
    } else {
        bar.into_element()
    }
}

/// The tabs as the platforms read them:
/// `[{ title, icon?, svg?, selectedIcon?, selectedSvg?, badge? }]` (`icon` a
/// symbol's name, `svg` an SVG document with an optional named fallback;
/// `selectedIcon` / `selectedSvg` the same for the selected state).
fn tabs_json(items: &[TabBarItem]) -> JsonValue {
    fn insert_icon(
        tab: &mut serde_json::Map<String, JsonValue>,
        icon: Option<&TabIcon>,
        (symbol_key, svg_key): (&str, &str),
    ) {
        match icon {
            Some(TabIcon::Symbol(name)) => {
                tab.insert(symbol_key.into(), name.as_ref().into());
            }
            Some(TabIcon::Svg(markup)) => {
                tab.insert(svg_key.into(), markup.as_ref().into());
            }
            Some(TabIcon::SvgWithFallback { markup, symbol }) => {
                tab.insert(svg_key.into(), markup.as_ref().into());
                tab.insert(symbol_key.into(), symbol.as_ref().into());
            }
            None => {}
        }
    }

    items
        .iter()
        .map(|item| {
            let mut tab = serde_json::Map::new();
            tab.insert("title".into(), item.title.as_ref().into());
            insert_icon(&mut tab, item.icon.as_ref(), ("icon", "svg"));
            insert_icon(
                &mut tab,
                item.selected_icon.as_ref(),
                ("selectedIcon", "selectedSvg"),
            );
            if let Some(badge) = &item.badge {
                tab.insert("badge".into(), badge.as_ref().into());
            }
            JsonValue::Object(tab)
        })
        .collect()
}

// --- The app's page in the system's settings ---------------------------------

/// Why [`open_app_settings`] failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum AppSettingsError {
    /// The platform has no settings page of the app's own (TS:
    /// `ERR_FEATURE_UNAVAILABLE_ON_PLATFORM`): only iOS and Android have
    /// one ([`app_settings_available`]).
    Unavailable,
    /// The app declares capabilities without `application` (TS:
    /// `ERR_ACCESS_DENIED`, `permission` `"application"`).
    Denied,
}

impl std::fmt::Display for AppSettingsError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unavailable => f.write_str(
                "AppSettings.open: this platform has no settings page of the app's own (iOS and \
                 Android have one)",
            ),
            Self::Denied => f.write_str(
                "AppSettings.open: the application is not granted: add `\"application\": true` to \
                 capabilities in nsh.json",
            ),
        }
    }
}

impl std::error::Error for AppSettingsError {}

impl AppSettingsError {
    /// The error JS gets: an `Error` with the code to branch on.
    pub(crate) fn js(self) -> crate::element::JsError {
        match self {
            Self::Unavailable => crate::element::JsError::Error(self.to_string())
                .with_code(crate::element::codes::UNAVAILABLE),
            Self::Denied => {
                crate::element::JsError::access_denied(self.to_string(), "application", "")
            }
        }
    }
}

/// Opens the app's own page in the system's settings (TS:
/// `AppSettings.open` of `nsh/mobile`): where the user turns back on a
/// permission they denied, as an "Open Settings" button beside the app's
/// explanation does. To await in a task: whether the system opened the
/// page; it fails with [`AppSettingsError::Unavailable`] where the platform
/// has no such page (all but iOS and Android; [`app_settings_available`])
/// and with [`AppSettingsError::Denied`] for an app that declares
/// capabilities without `application`. Drop it when the answer does not
/// matter.
pub fn open_app_settings() -> crate::element::Answer<Result<bool, AppSettingsError>> {
    let (answer, slot) = crate::element::Answer::new();
    crate::element::act(crate::element::Action::OpenAppSettings(slot));
    answer
}

/// Whether [`open_app_settings`] opens the app's page in the system's
/// settings here (TS: `AppSettings.available()` of `nsh/mobile`): on iOS
/// and Android, when the app's capabilities grant `application`. To await
/// in a task, before showing an "Open Settings" button.
pub fn app_settings_available() -> crate::element::Answer<bool> {
    let (answer, slot) = crate::element::Answer::new();
    crate::element::act(crate::element::Action::AppSettingsAvailable(slot));
    answer
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{AppSettingsError, TabBarItem, TabIcon, tabs_json};

    #[test]
    fn app_settings_errors_carry_their_codes() {
        let unavailable = AppSettingsError::Unavailable.js();
        assert_eq!(
            unavailable.code(),
            Some("ERR_FEATURE_UNAVAILABLE_ON_PLATFORM")
        );
        assert!(
            unavailable.message().contains("AppSettings.open"),
            "{unavailable:?}"
        );
        let denied = AppSettingsError::Denied.js();
        assert_eq!(denied.code(), Some("ERR_ACCESS_DENIED"));
        assert!(
            denied.message().contains("\"application\": true"),
            "{denied:?}"
        );
    }

    #[test]
    fn tabs_reach_the_platform_as_titles_and_icons() {
        let tabs = [
            TabBarItem::new("Records").icon("list.bullet"),
            TabBarItem::new("Stats"),
        ];
        assert_eq!(
            tabs_json(&tabs),
            json!([{ "title": "Records", "icon": "list.bullet" }, { "title": "Stats" }])
        );
    }

    #[test]
    fn tab_icons_reach_the_platform_as_symbols_or_svgs() {
        let svg = "<svg viewBox='0 0 24 24'><path d='M4 4h16v16H4z'/></svg>";
        let tabs = [
            TabBarItem::new("Records").icon("list.bullet"),
            TabBarItem::new("Stats").icon(TabIcon::svg(svg)),
            TabBarItem::new("Brain").icon(TabIcon::symbol("brain")),
            TabBarItem::new("Search").icon(TabIcon::svg_with_fallback(svg, "magnifyingglass")),
        ];
        assert_eq!(
            tabs_json(&tabs),
            json!([
                { "title": "Records", "icon": "list.bullet" },
                { "title": "Stats", "svg": svg },
                { "title": "Brain", "icon": "brain" },
                { "title": "Search", "icon": "magnifyingglass", "svg": svg },
            ])
        );
    }

    #[test]
    fn selected_icons_reach_the_platform_beside_the_icons() {
        let svg = "<svg viewBox='0 0 24 24'><path d='M4 4h16v16H4z'/></svg>";
        let tabs = [
            TabBarItem::new("Home")
                .icon("house")
                .selected_icon("house.fill"),
            TabBarItem::new("Stats")
                .icon(TabIcon::svg(svg))
                .selected_icon(TabIcon::svg_with_fallback(svg, "chart.bar.fill")),
            TabBarItem::new("Search").selected_icon(TabIcon::svg(svg)),
            TabBarItem::new("Brain").icon("brain"),
        ];
        assert_eq!(
            tabs_json(&tabs),
            json!([
                { "title": "Home", "icon": "house", "selectedIcon": "house.fill" },
                { "title": "Stats", "svg": svg, "selectedSvg": svg, "selectedIcon": "chart.bar.fill" },
                { "title": "Search", "selectedSvg": svg },
                { "title": "Brain", "icon": "brain" },
            ])
        );
    }

    #[test]
    fn badges_reach_the_platform_as_texts_and_empty_ones() {
        let tabs = [
            TabBarItem::new("Inbox").badge("3"),
            TabBarItem::new("Brain").badge(""),
            TabBarItem::new("Stats"),
        ];
        assert_eq!(
            tabs_json(&tabs),
            json!([
                { "title": "Inbox", "badge": "3" },
                { "title": "Brain", "badge": "" },
                { "title": "Stats" },
            ])
        );
    }
}

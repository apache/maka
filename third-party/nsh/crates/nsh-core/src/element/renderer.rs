//! Render functions a component takes (an `Option<Renderer<T>>` prop): in
//! JS a function `(value: T) => JSX.Element` the app passes (of an
//! `InContext<A, B>`: `(value: A, context: B) => JSX.Element`), in Rust a
//! closure. The component asks it for content where it places it, with a
//! key and a value: `props.render_code.get().map(|r| r.render(key, code))`.
//!
//! A Rust closure is called on the spot. The app's JS function is called by
//! JS: [`Renderer::render`] makes a view of the core's (a placeholder, its
//! [`Attrs::render`](super::Attrs) naming the component's host, the prop,
//! the key and the value), and after each commit the core asks JS for the
//! content of each (prop, key) placed with a value JS did not render yet
//! ([`super::JsEvent::Render`]), and tells it when none is placed any more
//! ([`super::JsEvent::Unrender`]). JS renders into a holder view of its own
//! (`componentRender`), which it inserts into the host; the core places the
//! holder as the placeholder's only child (`core/components.rs`).

use std::{
    any::Any,
    cell::{Cell, RefCell},
    fmt,
    rc::Rc,
};

use rustc_hash::FxHashMap;

use super::{
    AnyElement, Attrs, CallbackHandle, ElNode, Element, Interactive, IntoElement, JsHost, JsIn,
    JsOwned, JsValue, PropError, SharedString, TsTypes, builder::BoundAttrs,
};
use crate::{NodeId, Tag};

/// A function of the app's that renders values of `T` (an
/// `Option<Renderer<T>>` prop; in TypeScript `(value: T) => JSX.Element`).
///
/// [`Renderer::render`] places what it renders for a value, under a key:
/// content rendered for a key stays while an element of that key is placed
/// with an equal value, and is rendered again when the value changes.
pub struct Renderer<T> {
    kind: Kind<T>,
}

enum Kind<T> {
    /// The app's JS function: the prop of this name of the component on
    /// node `host`.
    Js { prop: &'static str, host: NodeId },
    /// A JS function a Rust component holds itself (not a prop's), for
    /// the component on node `host`: called once per key with props that
    /// read the latest value, which later values update in place.
    JsFn {
        prop: &'static str,
        host: NodeId,
        func: Rc<dyn CallbackHandle>,
    },
    /// The app's JS function given in a prop's data (a table column's
    /// `renderCell`), for the component on node `host`: called as a prop's
    /// function is, again for each value that differs.
    JsData {
        host: NodeId,
        func: Rc<dyn CallbackHandle>,
    },
    /// A Rust view's closure, with what it rendered per key.
    Rust(Rc<RustFn<T>>),
}

/// The name JS's holders of [`Kind::JsData`] renders go by, in place of a
/// prop's (no prop has a `$`).
const DATA_PROP: &str = "$data";

/// A Rust renderer's closure and the content it made, by key: content
/// stays while a placeholder of its key is placed with an equal value, and
/// moves with the key to another placeholder (a dock's panel going to
/// another group) instead of being made again (#4771).
struct RustFn<T> {
    f: Rc<dyn Fn(&T) -> AnyElement>,
    made: RefCell<FxHashMap<SharedString, Made<T>>>,
}

/// The content a Rust closure made for a key.
struct Made<T> {
    value: T,
    /// The root its content was made in: signals and effects of the
    /// content, disposed when the key is released.
    root: super::Owner,
    /// The content, made again in the root when what the closure read
    /// changes.
    content: super::Memo<Fresh>,
    /// The placements holding it now.
    uses: usize,
}

/// Content just made: never equal to another, so each run notifies.
#[derive(Clone)]
struct Fresh(ElNode);

impl PartialEq for Fresh {
    fn eq(&self, _: &Self) -> bool {
        false
    }
}

/// Releases what a Rust renderer made for a key no placement holds.
trait Release {
    fn release(&self, key: &SharedString);
}

impl<T: 'static> Release for RustFn<T> {
    fn release(&self, key: &SharedString) {
        let mut made = self.made.borrow_mut();
        if made.get(key).is_some_and(|m| m.uses == 0) {
            let m = made.remove(key).expect("made");
            drop(made);
            m.root.dispose();
        }
    }
}

crate::pooled_thread_local! {
    /// Keys whose last placement went: released after the commit unless
    /// placed again by then ([`release_unplaced`]). Held strongly: the
    /// renderer often goes with its last placement (a list's prop), and
    /// what it made must still be released then.
    static UNPLACED: RefCell<Vec<(Rc<dyn Release>, SharedString)>> =
        const { RefCell::new(Vec::new()) };
}

/// After a commit: releases the content of Rust renderers' keys no
/// placement holds any more (a key placed by a new placeholder in the same
/// commit as its old one went keeps its content). Whether one was
/// released.
pub(crate) fn release_unplaced() -> bool {
    let unplaced = UNPLACED.with(|u| std::mem::take(&mut *u.borrow_mut()));
    let any = !unplaced.is_empty();
    for (renderer, key) in unplaced {
        renderer.release(&key);
    }
    any
}

impl<T> Clone for Renderer<T> {
    fn clone(&self) -> Self {
        Self {
            kind: match &self.kind {
                Kind::Js { prop, host } => Kind::Js { prop, host: *host },
                Kind::JsFn { prop, host, func } => Kind::JsFn {
                    prop,
                    host: *host,
                    func: func.clone(),
                },
                Kind::JsData { host, func } => Kind::JsData {
                    host: *host,
                    func: func.clone(),
                },
                Kind::Rust(f) => Kind::Rust(f.clone()),
            },
        }
    }
}

impl<T> PartialEq for Renderer<T> {
    fn eq(&self, other: &Self) -> bool {
        match (&self.kind, &other.kind) {
            (Kind::Js { prop: a, host: h }, Kind::Js { prop: b, host: k }) => a == b && h == k,
            (
                Kind::JsFn {
                    prop: a,
                    host: h,
                    func: f,
                },
                Kind::JsFn {
                    prop: b,
                    host: k,
                    func: g,
                },
            ) => a == b && h == k && Rc::ptr_eq(f, g),
            (Kind::JsData { host: h, func: f }, Kind::JsData { host: k, func: g }) => {
                h == k && Rc::ptr_eq(f, g)
            }
            (Kind::Rust(a), Kind::Rust(b)) => Rc::ptr_eq(a, b),
            _ => false,
        }
    }
}

impl<T> fmt::Debug for Renderer<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.kind {
            Kind::Js { prop, host } | Kind::JsFn { prop, host, .. } => {
                write!(f, "Renderer({prop} of {host})")
            }
            Kind::JsData { host, .. } => write!(f, "Renderer(<function> of {host})"),
            Kind::Rust(_) => write!(f, "Renderer(<closure>)"),
        }
    }
}

crate::pooled_thread_local! {
    /// The host whose props JS is decoding ([`__decoding_props_of`]).
    static DECODING: Cell<NodeId> = const { Cell::new(0) };
}

/// Runs `f` (the decoding of a prop JS set) for the component on node
/// `host`: a renderer it makes is that component's.
#[doc(hidden)]
pub fn __decoding_props_of<R>(host: NodeId, f: impl FnOnce() -> R) -> R {
    struct Restore(NodeId);
    impl Drop for Restore {
        fn drop(&mut self) {
            DECODING.with(|d| d.set(self.0));
        }
    }
    let _restore = Restore(DECODING.with(|d| d.replace(host)));
    f()
}

impl<T: JsValue + Clone + PartialEq + 'static> Renderer<T> {
    /// A renderer of a Rust view: `f` makes the content for a value.
    pub fn new<E: IntoElement>(f: impl Fn(&T) -> E + 'static) -> Self {
        Self {
            kind: Kind::Rust(Rc::new(RustFn {
                f: Rc::new(move |value| f(value).into_element()),
                made: RefCell::default(),
            })),
        }
    }

    /// The app's function in prop `prop` of the component whose props are
    /// being decoded ([`__decoding_props_of`]).
    #[doc(hidden)]
    pub fn __js(prop: &'static str) -> Self {
        Self::__js_of(prop, DECODING.with(Cell::get))
    }

    /// The app's function in prop `prop` of the component on node `host`.
    #[doc(hidden)]
    pub fn __js_of(prop: &'static str, host: NodeId) -> Self {
        Self {
            kind: Kind::Js { prop, host },
        }
    }

    /// JS function `func`, which the component on node `host` holds
    /// itself (an extension's node view), rendering under `prop` (a name
    /// of its own among its renders). Unlike a prop's function it is
    /// called once per key, with props reading the latest value: a placed
    /// value that differs updates them in place, nothing is made again.
    #[doc(hidden)]
    pub fn __js_fn(prop: &'static str, host: NodeId, func: Rc<dyn CallbackHandle>) -> Self {
        Self {
            kind: Kind::JsFn { prop, host, func },
        }
    }

    /// The content rendered for `value`, under `key` (unique among the
    /// component's renders of this renderer), in a view of its own to
    /// style and place as any view (in a text: an inline view).
    ///
    /// The app's JS function renders it after the commit that places it,
    /// and again only when it is placed with a value that differs; it is
    /// released once no element of the key is placed. A Rust closure's
    /// content is the same: made when its key is placed with a value that
    /// differs (or what the closure read changed), kept while a placeholder
    /// of the key is placed, and moved to a placeholder of the key placed
    /// in the same commit as the last one went.
    pub fn render(&self, key: impl Into<SharedString>, value: T) -> Rendered {
        self.render_with_tag(Tag::View, false, key, value)
    }

    /// The content rendered for `value`, under `key` (unique among the
    /// component's renders of this renderer), inside an inline text span
    /// (`Tag::Text`) rather than a view: when the app renders `<Text>`, its
    /// characters flow and wrap seamlessly inside an enclosing `<Text>` block;
    /// a `<View>` or `<Image>` inside still sits as an inline attachment.
    #[doc(hidden)]
    pub fn __render_inline(&self, key: impl Into<SharedString>, value: T) -> Rendered {
        self.render_with_tag(Tag::Text, true, key, value)
    }

    fn render_with_tag(
        &self,
        tag: Tag,
        inline: bool,
        key: impl Into<SharedString>,
        value: T,
    ) -> Rendered {
        let mut node = ElNode::new(tag);
        match &self.kind {
            Kind::Rust(r) => node
                .children
                .push(Self::rust_content(r, key.into(), value).0),
            Kind::Js { prop, host } => {
                node.attrs.rare_mut().render = Some(RenderAt(Rc::new(RenderPlace {
                    host: *host,
                    prop,
                    key: key.into(),
                    value: Rc::new(value),
                    inline,
                    func: None,
                    call: true,
                })));
            }
            Kind::JsFn { prop, host, func } => {
                node.attrs.rare_mut().render = Some(RenderAt(Rc::new(RenderPlace {
                    host: *host,
                    prop,
                    key: key.into(),
                    value: Rc::new(value),
                    inline,
                    func: Some(func.clone()),
                    call: false,
                })));
            }
            Kind::JsData { host, func } => {
                node.attrs.rare_mut().render = Some(RenderAt(Rc::new(RenderPlace {
                    host: *host,
                    prop: DATA_PROP,
                    key: key.into(),
                    value: Rc::new(value),
                    inline,
                    func: Some(func.clone()),
                    call: true,
                })));
            }
        }
        Rendered(node)
    }

    /// The content of Rust renderer `r` for `key` and `value`, held by the
    /// current owner (the placement) until it is disposed.
    fn rust_content(r: &Rc<RustFn<T>>, key: SharedString, value: T) -> AnyElement {
        // No placement to hold it (a call outside any owner): made on the
        // spot, nothing kept.
        if !super::Owner::current_or_detached().is_live() {
            return (r.f)(&value);
        }
        let (content, root) = {
            let mut made = r.made.borrow_mut();
            match made.get_mut(&key) {
                Some(m) if m.value == value && m.root.is_live() => {
                    m.uses += 1;
                    (m.content, m.root)
                }
                _ => {
                    // Made outside the borrow: the closure may render
                    // with this renderer again.
                    let old = made.remove(&key);
                    drop(made);
                    let uses = old.as_ref().map_or(0, |m| m.uses) + 1;
                    if let Some(old) = old {
                        old.root.dispose();
                    }
                    let f = r.f.clone();
                    let v = value.clone();
                    let (root, content) =
                        super::create_root(move || super::computed(move || Fresh(f(&v).0)));
                    let replaced = r.made.borrow_mut().insert(
                        key.clone(),
                        Made {
                            value,
                            root,
                            content,
                            uses,
                        },
                    );
                    // The closure rendered this key itself while it ran.
                    if let Some(replaced) = replaced {
                        replaced.root.dispose();
                    }
                    (content, root)
                }
            }
        };
        // Strong, as in `UNPLACED`: the placement may go after the
        // renderer's other holders (the props of the list placing it).
        let r = r.clone();
        super::cleanup(move || {
            let mut made = r.made.borrow_mut();
            let Some(m) = made.get_mut(&key) else { return };
            m.uses = m.uses.saturating_sub(1);
            if m.uses == 0 {
                drop(made);
                let r: Rc<dyn Release> = r;
                UNPLACED.with(|u| u.borrow_mut().push((r, key)));
            }
        });
        let el = content.get().0;
        // The content's components and regions are made under the
        // placement, after the closure ran: they see what it provided only
        // if the placement does, as when the closure ran under it.
        super::reactive::provide_context_of(&content, root);
        AnyElement(el)
    }

    /// `el` (a view with no children of its own) holding what the renderer
    /// `place` gives renders for its key and value, without a view of the
    /// render's own: the app's JS function's content goes into `el` itself,
    /// a Rust closure's is its child. `place` is bound: when the key, the
    /// value or the revision it gives changes, the content is rendered
    /// again, as [`Renderer::render`]'s would; `None` holds nothing. The
    /// revision renders an equal value again, for a function that reads
    /// more than its value (a table cell's function reads its row in the
    /// app's own data).
    ///
    /// For a view a component makes many of, a list's or a table's cells:
    /// each is one view fewer than with [`Renderer::render`] placed in it.
    /// Hidden while `nsh-base`'s DataTable is its only user.
    #[doc(hidden)]
    pub fn render_into<E: Element>(
        mut el: E,
        place: impl Fn() -> Option<(Self, SharedString, T, u64)> + 'static,
    ) -> E {
        let place = crate::element::computed(place);
        let set = Rc::new(move |attrs: &mut Attrs| {
            let at = place.with(|place| {
                let (renderer, key, value, rev) = place.as_ref()?;
                let (prop, host, func, call) = match &renderer.kind {
                    Kind::Rust(_) => return None,
                    Kind::Js { prop, host } => (*prop, *host, None, true),
                    Kind::JsFn { prop, host, func } => (*prop, *host, Some(func.clone()), false),
                    Kind::JsData { host, func } => (DATA_PROP, *host, Some(func.clone()), true),
                };
                Some(RenderAt(Rc::new(RenderPlace {
                    host,
                    prop,
                    key: key.clone(),
                    value: Rc::new(Revised {
                        value: value.clone(),
                        rev: *rev,
                    }),
                    inline: false,
                    func,
                    call,
                })))
            });
            if at.is_some() || attrs.rare.is_some() {
                attrs.rare_mut().render = at;
            }
        });
        el.node().bound_attrs.push(BoundAttrs::Set(set));
        let content = super::dynamic(move || {
            place.with(|place| match place {
                Some((
                    Renderer {
                        kind: Kind::Rust(r),
                    },
                    _,
                    value,
                    _,
                )) => Some((r.f)(value)),
                _ => None,
            })
        });
        el.node().children.push(content.0);
        el
    }
}

/// A renderer in a prop's data (a field of an object a prop holds, as a
/// table column's `renderCell`): in JS the app's function, made for the
/// component whose props are being decoded. It is called as a prop's
/// function is; a function decoded again is a renderer that differs, so
/// what it placed renders again.
impl<T: JsValue + Clone + PartialEq + 'static> JsValue for Renderer<T> {
    fn ts_type(types: &mut TsTypes) -> String {
        format!("({}) => JSX.Element", T::render_params(types))
    }

    fn from_js(value: JsIn<'_>) -> Result<Self, PropError> {
        let func = value
            .host()
            .callback(value.raw())
            .ok_or_else(|| value.expected("a function"))?;
        // Only a component's props have a host to render into.
        let host = DECODING.with(Cell::get);
        if host == 0 {
            return Err(value.expected("a function in a component's props"));
        }
        Ok(Self {
            kind: Kind::JsData { host, func },
        })
    }

    fn to_js<'a>(&self, host: &'a dyn JsHost) -> Result<JsOwned<'a>, PropError> {
        let func = match &self.kind {
            Kind::JsFn { func, .. } | Kind::JsData { func, .. } => func.value(host),
            Kind::Js { .. } | Kind::Rust(_) => None,
        };
        Ok(JsOwned::new(host, func.unwrap_or_else(|| host.undefined())))
    }
}

/// What a [`Renderer`] rendered, placed as a view: style it like one (its
/// child is the content).
#[derive(Clone)]
pub struct Rendered(ElNode);

impl Element for Rendered {
    fn node(&mut self) -> &mut ElNode {
        &mut self.0
    }
}

impl IntoElement for Rendered {
    fn into_element(self) -> AnyElement {
        AnyElement(self.0)
    }
}

impl super::Accessible for Rendered {}
impl Interactive for Rendered {}

/// A value JS renders: converted when the core asks JS for its content,
/// and compared with the one rendered last.
#[doc(hidden)]
pub trait RenderValue: 'static {
    /// The value as a JS value of `host`.
    fn render_js<'a>(&self, host: &'a dyn JsHost) -> Result<JsOwned<'a>, PropError>;
    /// Whether `other` is an equal value of the same type.
    fn same(&self, other: &dyn RenderValue) -> bool;
    /// Whether JS passes the value (an array) to the function as its
    /// arguments ([`JsValue::RENDER_SPREAD`]: an [`super::InContext`]'s).
    fn spread(&self) -> bool;
    /// The value, to downcast.
    fn as_any(&self) -> &dyn Any;
}

impl<T: JsValue + PartialEq + 'static> RenderValue for T {
    fn render_js<'a>(&self, host: &'a dyn JsHost) -> Result<JsOwned<'a>, PropError> {
        JsValue::to_js(self, host)
    }

    fn same(&self, other: &dyn RenderValue) -> bool {
        other.as_any().downcast_ref::<T>() == Some(self)
    }

    fn spread(&self) -> bool {
        T::RENDER_SPREAD
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

/// A value placed with a revision ([`Renderer::render_into`]): JS is
/// given the value alone, and renders it again when either changes.
struct Revised<T> {
    value: T,
    rev: u64,
}

impl<T: JsValue + PartialEq + 'static> RenderValue for Revised<T> {
    fn render_js<'a>(&self, host: &'a dyn JsHost) -> Result<JsOwned<'a>, PropError> {
        JsValue::to_js(&self.value, host)
    }

    fn same(&self, other: &dyn RenderValue) -> bool {
        other
            .as_any()
            .downcast_ref::<Self>()
            .is_some_and(|o| o.rev == self.rev && o.value == self.value)
    }

    fn spread(&self) -> bool {
        T::RENDER_SPREAD
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

/// Where a JS renderer's content goes: the component, the prop and the
/// key, and the value to render.
pub(crate) struct RenderPlace {
    pub(crate) host: NodeId,
    pub(crate) prop: &'static str,
    pub(crate) key: SharedString,
    pub(crate) value: Rc<dyn RenderValue>,
    /// Whether the placeholder and JS's holder are inline `Tag::Text` spans
    /// (`Renderer::__render_inline`) rather than `Tag::View` containers.
    pub(crate) inline: bool,
    /// The function to render with, held by the component
    /// ([`Renderer::__js_fn`]) or given in data; `None`: the prop's.
    pub(crate) func: Option<Rc<dyn CallbackHandle>>,
    /// Whether JS calls the function again for each value that differs,
    /// as a prop's; else once per key, with props reading the latest value
    /// ([`Renderer::__js_fn`]).
    pub(crate) call: bool,
}

impl RenderPlace {
    /// The (prop, key) as JS names its holder (`componentRender`): the
    /// prop, U+001F, the key.
    pub(crate) fn slot(&self) -> std::sync::Arc<str> {
        format!("{}\u{1f}{}", self.prop, self.key).into()
    }
}

/// An element's [`RenderPlace`] (an attribute the core diffs: equal when
/// the place and the value are).
#[derive(Clone)]
pub(crate) struct RenderAt(pub(crate) Rc<RenderPlace>);

impl PartialEq for RenderAt {
    fn eq(&self, other: &Self) -> bool {
        let (a, b) = (&*self.0, &*other.0);
        Rc::ptr_eq(&self.0, &other.0)
            || (a.host == b.host
                && a.prop == b.prop
                && a.key == b.key
                && a.inline == b.inline
                && a.call == b.call
                && (!a.call
                    || match (&a.func, &b.func) {
                        (Some(f), Some(g)) => Rc::ptr_eq(f, g),
                        (None, None) => true,
                        _ => false,
                    })
                && a.value.same(&*b.value))
    }
}

impl fmt::Debug for RenderAt {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "RenderAt({} {}:{})",
            self.0.host, self.0.prop, self.0.key
        )
    }
}

//! [`AppView`]: a view that runs an app, for Rust code that embeds one in
//! views of its own (a [`crate::NativeComponent`] showing a mini app), as the
//! other platforms' `AppView`s do. Java apps embed `NshView`, which it wraps.

use std::{marker::PhantomData, path::PathBuf, rc::Rc, sync::Arc};

use jni::{
    JNIEnv,
    errors::{Error, Result},
    objects::{GlobalRef, JClass, JObject, JValue},
    sys::jlong,
};
use nsh_core::geometry::{Edges, Points};
use nsh_engine::{App, Bundle, Root};

use crate::{component::Components, host::Host, java::java};

/// What an [`AppView`] runs its apps with.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct SurfaceOptions {
    /// Log per-commit timings.
    pub trace: bool,
    /// Where `asset:/…` files (images, fonts) are read from; `None`: the
    /// app has none.
    pub asset_base: Option<nsh_core::image::AssetBase>,
    /// The VM limits of the apps it runs.
    pub limits: nsh_engine::Limits,
    /// The runtime for async tasks; `None` uses NSH's shared runtime.
    /// The embedding app owns it and must keep it running until the view
    /// stops. Dropping the view does not shut the runtime down.
    pub runtime: Option<tokio::runtime::Handle>,
    /// What the embedding app grants the apps it runs at most (`None`: what
    /// each app declares).
    pub granted: Option<nsh_engine::Capabilities>,
    /// Where the apps keep their data: each app in `<support_dir>/<app id>`.
    /// `None` (the default): `nsh` in the files directory of the context the
    /// view is made with.
    pub support_dir: Option<PathBuf>,
    /// The directory the apps' storage (`nsh/storage`) is kept in
    /// (`storage.json` in it), overriding their own in
    /// [`SurfaceOptions::support_dir`]; `None`: theirs.
    pub storage: Option<PathBuf>,
    /// Where the apps keep their caches (the images they downloaded) and
    /// how much each keeps: by default `nsh` in the context's cache
    /// directory ([`nsh_engine::CacheLocation::System`]).
    pub cache: nsh_engine::CacheOptions,
    /// The native components the apps can use (`nsh/native`), over those of
    /// the app's Rust crate (`#[native_components(android)]`).
    pub components: Components,
    /// The embedding app's channel with the apps (`nsh/host`): launch
    /// parameters, events and handlers of their calls and posts, one for
    /// every app the view runs.
    pub host: nsh_engine::HostChannel,
    /// Scroll views make the views of their content only near their
    /// viewport (true, the default), or all of it.
    pub content_culling: bool,
}

impl Default for SurfaceOptions {
    fn default() -> Self {
        Self {
            trace: false,
            asset_base: None,
            limits: nsh_engine::Limits::default(),
            runtime: None,
            granted: None,
            support_dir: None,
            storage: None,
            cache: nsh_engine::CacheOptions::default(),
            components: Components::default(),
            host: nsh_engine::HostChannel::default(),
            content_culling: true,
        }
    }
}

/// An Android view running an app, in an engine of its own.
///
/// Add [`AppView::view`] to any `ViewGroup` (or return it from
/// [`crate::NativeComponent::view`]), then [`AppView::load`] a JS bundle or
/// [`AppView::run`] a Rust app's root component. Loading again replaces the
/// running app. Dropping the `AppView` stops the app and destroys its native
/// components; the view shows nothing from then on.
///
/// Made, used and dropped on the UI thread.
pub struct AppView {
    view: GlobalRef,
    host: Arc<Host>,
    /// Not `Send`: a view belongs to the UI thread.
    ui_thread: PhantomData<Rc<()>>,
}

impl std::fmt::Debug for AppView {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AppView").finish_non_exhaustive()
    }
}

/// What `Native.create` takes from the [`AppView::new`] that makes the
/// `NshView`, and the host it gives back.
pub(crate) struct Making {
    pub(crate) options: Option<SurfaceOptions>,
    pub(crate) host: Option<Arc<Host>>,
}

impl AppView {
    /// Creates an empty view. `context`: the activity it shows in
    /// ([`crate::ComponentContext::android_context`] in a component). Fails
    /// off a thread with a `Looper`, as any view made there does.
    pub fn new(
        env: &mut JNIEnv<'_>,
        context: &JObject<'_>,
        options: SurfaceOptions,
    ) -> Result<AppView> {
        let base = options.asset_base.clone();
        let mut making = Making {
            options: Some(options),
            host: None,
        };
        let making_ptr: *mut Making = &mut making;
        // The class and constructor `java::init` found: `FindClass` on a
        // thread Rust attached would not see the app's classes.
        let class: &JClass<'_> = java().view.as_obj().into();
        // SAFETY: the constructor of that class, `(Context, long)`; `making`
        // outlives the call, the only time Java hands its address back.
        let view = unsafe {
            env.new_object_unchecked(
                class,
                java().view_new,
                &[
                    JValue::Object(context).as_jni(),
                    JValue::Long(making_ptr as jlong).as_jni(),
                ],
            )
        }?;
        let view = env.auto_local(view);
        let view = env.new_global_ref(&view)?;
        let host = making.host.take().ok_or(Error::NullPtr("NshView"))?;
        let app = AppView {
            view,
            host,
            ui_thread: PhantomData,
        };
        app.set_asset_base(env, base.as_ref())?;
        Ok(app)
    }

    /// The view (an `NshView`, a `FrameLayout`) to add to a hierarchy.
    pub fn view(&self) -> &GlobalRef {
        &self.view
    }

    /// Runs `bundle` (its chunks, policy and capabilities with it),
    /// replacing the running app (its state is reset). The app starts once
    /// the view has a size.
    pub fn load(&self, bundle: Bundle) {
        self.host.load(App::Js(bundle));
    }

    /// Runs a Rust app: its root component (`Root::of::<App>()`), replacing
    /// the running app.
    pub fn run(&self, root: Root) {
        self.host.load(App::Rust(root));
    }

    /// The channel with the apps this view runs (`nsh/host`): their launch
    /// parameters, events to them and handlers of their calls and posts,
    /// run on the engine thread. [`SurfaceOptions::host`]'s.
    pub fn host(&self) -> nsh_engine::HostChannel {
        self.host.channel()
    }

    /// The embedding app's theme overrides: a theme file of shadcn/ui's
    /// (`cssVars`, as `nsh.json`'s `"theme"`), whose tokens win over the
    /// app's of the same names, at once and for every app loaded later.
    /// `None` gives the app its own theme back. Fails, changing nothing, on
    /// a file that does not parse.
    pub fn set_theme_overrides(
        &self,
        json: Option<&str>,
    ) -> std::result::Result<(), nsh_base::ThemeError> {
        self.host
            .set_host_tokens(json.map(nsh_base::theme_overrides).transpose()?);
        Ok(())
    }

    /// The embedding app's locale, which stands in for the user's: what
    /// `Intl` formats for by default and what `locale()` reads, at once and
    /// for every app loaded later. `None` follows the system's again.
    pub fn set_locale(
        &self,
        env: &mut JNIEnv<'_>,
        locale: Option<nsh_engine::Locale>,
    ) -> Result<()> {
        env.with_local_frame(4, |env| {
            let locale = match locale {
                Some(locale) => {
                    let tag = env.new_string(locale.as_str())?;
                    env.call_static_method(
                        "java/util/Locale",
                        "forLanguageTag",
                        "(Ljava/lang/String;)Ljava/util/Locale;",
                        &[JValue::Object(&tag)],
                    )?
                    .l()?
                }
                None => JObject::null(),
            };
            self.call(
                env,
                "setLocale",
                "(Ljava/util/Locale;)V",
                &[JValue::Object(&locale)],
            )
        })
    }

    /// The embedding app's text size relative to the default (1.0), which
    /// stands in for the system's: every text that allows font scaling is
    /// laid out again at it, and `fontScale()` reads it, at once and for
    /// every app loaded later. `None` follows the system's again.
    pub fn set_font_scale(&self, env: &mut JNIEnv<'_>, scale: Option<f32>) -> Result<()> {
        self.call(
            env,
            "setFontScale",
            "(F)V",
            &[JValue::Float(scale.unwrap_or(0.0))],
        )
    }

    /// Insets the embedding app adds to the safe area, for its own views
    /// that float over this one (UIKit's `additionalSafeAreaInsets`): they
    /// add to the parts of the system bars the view sits under, which it
    /// finds itself.
    pub fn set_additional_safe_area_insets(
        &self,
        env: &mut JNIEnv<'_>,
        insets: Edges<Points>,
    ) -> Result<()> {
        let px = |v: Points| JValue::Int((v.0 * self.host.density()).round() as i32);
        self.call(
            env,
            "setAdditionalSafeAreaInsets",
            "(IIII)V",
            &[
                px(insets.left),
                px(insets.top),
                px(insets.right),
                px(insets.bottom),
            ],
        )
    }

    fn set_asset_base(
        &self,
        env: &mut JNIEnv<'_>,
        base: Option<&nsh_core::image::AssetBase>,
    ) -> Result<()> {
        use nsh_core::image::AssetBase;
        env.with_local_frame(8, |env| {
            let (mut http, mut dirs) = (JObject::null(), JObject::null());
            let list = match base {
                Some(AssetBase::Http(url)) => {
                    http = env.new_string(url)?.into();
                    &[][..]
                }
                Some(AssetBase::Directory(dir)) => std::slice::from_ref(dir),
                Some(AssetBase::Directories(dirs)) => dirs,
                None => &[],
            };
            if !list.is_empty() {
                let array =
                    env.new_object_array(list.len() as i32, "java/lang/String", JObject::null())?;
                for (i, dir) in list.iter().enumerate() {
                    let dir = env.new_string(dir.to_string_lossy())?;
                    env.set_object_array_element(&array, i as i32, &dir)?;
                    env.delete_local_ref(dir)?;
                }
                dirs = array.into();
            }
            self.call(
                env,
                "useAssets",
                "(Ljava/lang/String;[Ljava/lang/String;)V",
                &[JValue::Object(&http), JValue::Object(&dirs)],
            )
        })
    }

    fn call(
        &self,
        env: &mut JNIEnv<'_>,
        name: &str,
        signature: &str,
        args: &[JValue<'_, '_>],
    ) -> Result<()> {
        env.call_method(self.view.as_obj(), name, signature, args)
            .map(drop)
    }
}

impl Drop for AppView {
    fn drop(&mut self) {
        // Stops the engine and destroys the app's native components.
        let stopped = java()
            .vm
            .attach_current_thread()
            .and_then(|mut env| self.call(&mut env, "destroy", "()V", &[]));
        if let Err(err) = stopped {
            log::error!("cannot stop the app of an AppView: {err}");
        }
    }
}

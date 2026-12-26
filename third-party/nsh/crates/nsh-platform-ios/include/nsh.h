// The C ABI under the NativeShell Swift module (`src/embed.rs`). Internal:
// apps use `import NativeShell` (`swift/NativeShell.swift`), which imports
// this module (`NativeShellC`) privately.
//
// Errors are returned as strings owned by the caller (NULL when there is
// none); free them with `nsh_string_free`. App functions must be called on the
// main thread; trust and package functions on any thread.

#pragma once

#import <UIKit/UIKit.h>
#include <stdbool.h>
#include <stdint.h>

NS_ASSUME_NONNULL_BEGIN

#ifdef __cplusplus
extern "C" {
#endif

/// Frees a string returned by these functions.
void nsh_string_free(char *_Nullable s);

/// An embedded nsh app.
typedef struct NshApp NshApp;

/// Creates an app view with `frame`; it then follows its superview's size.
/// `trace` logs per-commit timings. Free with `nsh_app_destroy`.
NshApp *nsh_app_create(CGRect frame, bool trace);

/// The view to add to a hierarchy. Owned by `app`.
UIView *nsh_app_view(NshApp *app);

/// Stops the app, removes its view and frees `app`.
void nsh_app_destroy(NshApp *_Nullable app);

/// Runs a bundle written by `nsh build`, replacing the running app; assets
/// are read from `assets` next to it. Bytecode (`bundle.nshc`) only loads from
/// inside the app's own bundle; elsewhere only JS source does. Returns why it
/// cannot, or NULL.
char *_Nullable nsh_app_load_bundle(NshApp *app, const char *path);

/// What the apps `app` loads are granted at most: JSON in the form of
/// `nsh.json`'s `capabilities` (NULL: what each app declares). Applies from
/// the next load. Returns why the grant is invalid, or NULL.
char *_Nullable nsh_app_set_granted_capabilities(NshApp *app, const char *_Nullable json);

/// The VM limits of the apps `app` loads next: JS heap (MB), stack (KB),
/// the time budgets (ms) of loading and of every other call into JS, and the
/// node quota; 0 keeps a default.
void nsh_app_set_limits(NshApp *app, uint32_t memory_mb, uint32_t stack_kb, uint32_t load_ms,
                        uint32_t call_ms, uint32_t max_nodes);

/// Whether scroll views make the views of their content only near their
/// viewport (true, the default), or all of it (false), in the running app
/// and the apps `app` loads next.
void nsh_app_set_content_culling(NshApp *app, bool enabled);

/// Gives the address of the apps `app` loads (`UrlScheme.setUrl`) to the
/// system as the current `NSUserActivity`, for Handoff. An address that
/// is no web page needs `<bundle id>.url` in the app's Info.plist
/// `NSUserActivityTypes`. Off by default; applies from the next load.
void nsh_app_set_handoff(NshApp *app, bool handoff);

/// The directory the storage (`nsh/storage`) of the apps `app` loads is kept
/// in (`storage.json` in it); NULL: each app's own, `nsh/<app id>` in the
/// embedding app's Application Support (the id of `nsh.json`, `nsh/default`
/// without one). Applies from the next load. Returns why the path is invalid,
/// or NULL.
char *_Nullable nsh_app_set_storage_directory(NshApp *app, const char *_Nullable path);

/// Where an app's caches are kept (`NshCacheOptions.location`).
enum {
    /// The system's cache directory: `nsh` in the app's Caches.
    NSH_CACHE_LOCATION_SYSTEM = 0,
    /// `NshCacheOptions.directory`.
    NSH_CACHE_LOCATION_DIRECTORY = 1,
    /// Nothing on disk.
    NSH_CACHE_LOCATION_OFF = 2,
};

/// How much one cache keeps (`NshCacheOptions.images`).
enum {
    /// Its default size (images: 256 MiB).
    NSH_CACHE_POLICY_DEFAULT = 0,
    /// At most its `_max_mb` megabytes (MiB).
    NSH_CACHE_POLICY_MAX_SIZE = 1,
    /// Not kept on disk.
    NSH_CACHE_POLICY_OFF = 2,
};

/// Where the apps keep their caches and how much each keeps. Zeroed, it is
/// the default (the system's directory, default sizes). Set `size` to
/// `sizeof(NshCacheOptions)`: fields added later read as zero for callers
/// built against this header.
typedef struct {
    uint32_t size;
    /// `NSH_CACHE_LOCATION_*`.
    uint32_t location;
    /// For `NSH_CACHE_LOCATION_DIRECTORY`: each app's caches in
    /// `<directory>/<app id>`.
    const char *_Nullable directory;
    /// `NSH_CACHE_POLICY_*` of the images the apps download.
    uint32_t images;
    /// For `NSH_CACHE_POLICY_MAX_SIZE`.
    uint32_t images_max_mb;
} NshCacheOptions;

/// Where the apps `app` loads keep their caches and how much each keeps.
/// Applies from the next load. Returns why `options` are invalid, or NULL.
char *_Nullable nsh_app_set_cache(NshApp *app, const NshCacheOptions *options);

/// The embedding app's locale, standing in for the user's: a BCP 47 tag or a
/// platform identifier (`zh-Hans-CN`, `en_US`); NULL follows the system's
/// again. Applies at once and to every app loaded later. Returns why `tag` is
/// no locale, or NULL.
char *_Nullable nsh_app_set_locale(NshApp *app, const char *_Nullable tag);

/// The embedding app's appearance, standing in for the system's: 1 light,
/// 2 dark, anything else follows the system's again (`UIUserInterfaceStyle`'s
/// values). An appearance the app sets itself still wins. Applies at once and
/// to every app loaded later.
void nsh_app_set_appearance(NshApp *app, uint32_t appearance);

/// The embedding app's text size relative to the default (1.0), standing in
/// for Dynamic Type's; 0 follows the system's again.
void nsh_app_set_font_scale(NshApp *app, float scale);

/// Draws the app `scale` times as large as the platform's points (1.0, the
/// default), as an app's interface zoom does: lengths and text grow together
/// and the app lays out in a window `scale` times smaller. Held to 0.5–3; a
/// value that is not finite and positive is 1.0. Applies at once and to every
/// app loaded later.
void nsh_app_set_ui_scale(NshApp *app, float scale);

/// Registers a font file (TrueType, OpenType, WOFF or WOFF2) the host ships,
/// so every app `app` loads can name its family without bundling the file.
/// A font registered before a load is in that app's first frame; one
/// registered while an app runs is used from the next layout. Returns why
/// `bytes` is not a font, or NULL.
char *_Nullable nsh_app_register_font(NshApp *app, const uint8_t *_Nullable bytes, size_t len);

/// The embedding app's theme overrides: a theme file of shadcn/ui's
/// (`{ "cssVars": { "theme": {...}, "light": {...}, "dark": {...} } }`, as
/// `nsh.json`'s `"theme"`), whose tokens win over the app's of the same
/// names, light and dark; NULL gives the app its own theme back. Applies at
/// once and to every app loaded later. Returns why the file does not parse,
/// or NULL.
char *_Nullable nsh_app_set_theme_overrides(NshApp *app, const char *_Nullable json);

/// Development: loads from a `nsh dev` server (`ws://host:port/ws`) and
/// reloads on every change. Returns an error without development support,
/// or NULL.
char *_Nullable nsh_app_connect_dev_server(NshApp *app, const char *url);

/// Receives the app's errors as text on the main thread, replacing the
/// previous handler: load failures, uncaught JS exceptions (the app goes on)
/// and a stopped VM. `release` (optional) is called with `context` when the
/// handler is replaced or the app destroyed.
void nsh_app_set_error_handler(NshApp *app,
                               void (*_Nullable handler)(void *_Nullable context, const char *message),
                               void *_Nullable context,
                               void (*_Nullable release)(void *_Nullable context));

/// What went wrong (`nsh_app_set_app_error_handler`).
enum {
    /// The app did not start.
    NSH_APP_ERROR_LOAD = 0,
    /// An exception escaped a callback; the app goes on.
    NSH_APP_ERROR_UNCAUGHT = 1,
    /// The VM was stopped (a limit); no JS of the app runs again.
    NSH_APP_ERROR_STOPPED = 2,
    /// A development update could not be evaluated; the app goes on.
    NSH_APP_ERROR_HOT_UPDATE = 3,
    /// A file the app needs (a font) could not be loaded.
    NSH_APP_ERROR_ASSET = 4,
};

/// Receives the app's errors with their parts on the main thread, replacing
/// the previous handler: `kind` (`NSH_APP_ERROR_*`), `message` and `stack`
/// (NULL without one), valid during the call. The handler of
/// `nsh_app_set_error_handler` hears the same errors; `context` and
/// `release` are as there.
void nsh_app_set_app_error_handler(NshApp *app,
                                   void (*_Nullable handler)(void *_Nullable context, uint32_t kind,
                                                             const char *message,
                                                             const char *_Nullable stack),
                                   void *_Nullable context,
                                   void (*_Nullable release)(void *_Nullable context));

/// The status bar the running apps asked for, for a host view controller.
UIStatusBarStyle nsh_status_bar_style(void);
bool nsh_status_bar_hidden(void);
UIStatusBarAnimation nsh_status_bar_animation(void);

/// Internal: the bridge behind `NshAppView.supportedInterfaceOrientations`
/// (`NativeShell.swift`), which host apps use; 0 when no page asks.
UIInterfaceOrientationMask nsh_supported_orientations(void);

/// The keys, revocations and accepted builds that signed packages are
/// verified against.
typedef struct NshTrust NshTrust;

/// A trust store kept in `state_dir` (created if needed). On failure
/// returns NULL and sets `*error`. Free with `nsh_trust_destroy`.
NshTrust *_Nullable nsh_trust_create(const char *state_dir, char *_Nullable *_Nonnull error);

/// Trusts a root public key (base64, `<name>.pub` of `nsh keygen`).
/// Returns why the key is invalid, or NULL.
char *_Nullable nsh_trust_add_root(const NshTrust *trust, const char *public_key);

/// Applies a revocation list (`nsh revoke`) signed by a trusted root and
/// newer than the one the store has. Returns why it is refused, or NULL.
char *_Nullable nsh_trust_update_revocations(const NshTrust *trust, const char *json);

void nsh_trust_destroy(NshTrust *_Nullable trust);

/// What this build offers signed packages, the profile
/// `nsh_trust_open_package` checks them against, as JSON (runtime version,
/// linked nshm, runtime parts). Free it with `nsh_string_free`.
char *nsh_host_profile(void);

/// A verified package, ready to run.
typedef struct NshPackage NshPackage;

/// Verifies the signed package at `path`, extracts its assets and accepts
/// its build. Slow for large packages: call it off the main thread. On
/// refusal returns NULL and sets `*error`.
NshPackage *_Nullable nsh_trust_open_package(const NshTrust *trust, const char *path,
                                             char *_Nullable *_Nonnull error);

/// The package's app. Strings are owned by `package`.
const char *nsh_package_app_id(const NshPackage *package);
const char *nsh_package_app_name(const NshPackage *package);
const char *nsh_package_app_version(const NshPackage *package);
uint64_t nsh_package_app_build(const NshPackage *package);

/// Runs `package`, replacing the running app. Takes `package`.
void nsh_app_run_package(NshApp *app, NshPackage *package);

/// Frees a package that will not run.
void nsh_package_free(NshPackage *_Nullable package);

/// What a component tells its app (owned by the component).
typedef struct NshComponentContext NshComponentContext;

/// What nsh calls on a component the app made; every function gets the
/// handle `create` returned. Main thread.
typedef struct {
    /// Makes a component for an element; takes `context`. Returns its handle.
    void *_Nonnull (*_Nonnull create)(void *_Nullable factory, NshComponentContext *context);
    /// The component's view (owned by the component).
    UIView *_Nonnull (*_Nonnull view)(void *component);
    /// Prop `name` changed: its JSON, or NULL when removed.
    void (*_Nonnull set_prop)(void *component, const char *name, const char *_Nullable json);
    /// JS called `ref.command(name, args)`; `json` is the arguments.
    void (*_Nonnull command)(void *component, const char *name, const char *json);
    /// The element is gone: release the component.
    void (*_Nonnull destroy)(void *component);
    /// The registration is replaced or the app destroyed: release `factory`.
    void (*_Nullable release_factory)(void *_Nullable factory);
} NshComponentCallbacks;

/// Registers native component `name` (`nativeComponent(name, ...)` in JS)
/// for the elements created from now on.
void nsh_app_register_component(NshApp *app, const char *name, void *_Nullable factory,
                                const NshComponentCallbacks *callbacks);

/// What nsh calls on a component when a prop bound to an animated value
/// moves; every function gets the handle `create` returned. Main thread.
typedef struct {
    /// Prop `name` moved to number `value`.
    void (*_Nonnull set_number)(void *component, const char *name, double value);
    /// Prop `name` moved to color `argb` (0xAARRGGBB).
    void (*_Nonnull set_color)(void *component, const char *name, uint32_t argb);
} NshComponentAnimationCallbacks;

/// `nsh_app_register_component`, with what nsh calls when a prop bound to an
/// animated value moves (NULL: those values come as `set_prop` JSON).
void nsh_app_register_component_with_animation(NshApp *app, const char *name, void *_Nullable factory,
                                                const NshComponentCallbacks *callbacks,
                                                const NshComponentAnimationCallbacks *_Nullable animated);

/// Emits event `name` with `json` data (NULL: none). Any thread.
void nsh_component_emit(const NshComponentContext *context, const char *name, const char *_Nullable json);

/// The component's own size (points), used where its style leaves a
/// dimension open. Any thread.
void nsh_component_set_size(const NshComponentContext *context, double width, double height);

/// Frees a component's context.
void nsh_component_context_free(NshComponentContext *_Nullable context);

/// A scroll view of the app the host watches (`nsh_app_watch_scroll`).
typedef struct NshScrollHandle NshScrollHandle;

/// What nsh calls on a scroll watcher, with its context. Main thread.
typedef struct {
    /// The scroll view is there (again: a new handle). Free the handle with
    /// `nsh_scroll_handle_free`.
    void (*_Nonnull on_attached)(void *_Nullable context, NshScrollHandle *handle);
    /// The scroll view is gone (deleted, `nativeID` changed or the app
    /// stopped): its handle is dead.
    void (*_Nonnull on_detached)(void *_Nullable context);
    /// The watcher is replaced, removed or the app destroyed: release `context`.
    void (*_Nullable release)(void *_Nullable context);
} NshScrollWatcherCallbacks;

/// Watches the app's `<Scroll>` whose `nativeID` is `native_id`, for native
/// UI that follows or drives its scrolling in the frame of the scroll,
/// without JS: `on_attached` gets a handle when it is there (at once when it
/// already is). One watcher per `nativeID`; NULL `callbacks` stops watching.
void nsh_app_watch_scroll(NshApp *app, const char *native_id, void *_Nullable context,
                          const NshScrollWatcherCallbacks *_Nullable callbacks);

/// Whether the scroll view is still the app's, with that `nativeID`. Once it
/// is not, reads give 0 and the rest does nothing.
bool nsh_scroll_handle_is_alive(const NshScrollHandle *handle);
/// The offset (points, from the start of the content).
double nsh_scroll_handle_scroll_x(const NshScrollHandle *handle);
double nsh_scroll_handle_scroll_y(const NshScrollHandle *handle);
/// The content's size (points, at least the viewport's).
double nsh_scroll_handle_content_width(const NshScrollHandle *handle);
double nsh_scroll_handle_content_height(const NshScrollHandle *handle);
/// The visible size (points).
double nsh_scroll_handle_viewport_width(const NshScrollHandle *handle);
double nsh_scroll_handle_viewport_height(const NshScrollHandle *handle);
/// The view the app's content is laid out in (not retained: valid while alive).
UIView *_Nullable nsh_scroll_handle_content_view(const NshScrollHandle *handle);
/// Scrolls by `dx`, `dy` points, clamped, as the user's scroll would.
void nsh_scroll_handle_scroll_by(const NshScrollHandle *handle, double dx, double dy, bool animated);
/// Ends a fling or an animated scroll where it is; nothing at rest.
void nsh_scroll_handle_stop_scrolling(const NshScrollHandle *handle);
/// Calls `on_scroll` on every offset change (`dx` / `dy` positive: the
/// content moved left / up). Returns an id (0: the handle is dead and
/// `release` was called); `release` runs when the listener is removed or the
/// handle dies.
uint64_t nsh_scroll_handle_on_scroll(
    const NshScrollHandle *handle,
    void (*_Nonnull on_scroll)(void *_Nullable context, double scroll_x, double scroll_y, double dx, double dy),
    void *_Nullable context, void (*_Nullable release)(void *_Nullable context));
/// Calls `on_change` when the content gets larger or smaller without a
/// scroll. As `nsh_scroll_handle_on_scroll`.
uint64_t nsh_scroll_handle_on_content_size_change(
    const NshScrollHandle *handle,
    void (*_Nonnull on_change)(void *_Nullable context, double content_width, double content_height),
    void *_Nullable context, void (*_Nullable release)(void *_Nullable context));
/// Removes a listener (its `release` runs).
void nsh_scroll_handle_remove_listener(const NshScrollHandle *handle, uint64_t id);
/// Frees a handle.
void nsh_scroll_handle_free(NshScrollHandle *_Nullable handle);

/// The launch parameters of the apps `app` loads from now on (`host.params`,
/// read when an app starts): a JSON object, or NULL for none. Returns why
/// `json` is not a JSON object, or NULL.
char *_Nullable nsh_app_set_host_params(NshApp *app, const char *_Nullable json);

/// Sends event `name` with `json` data (NULL: null) to the running app
/// (`host.on(name, ...)`); kept until it listens to `name`, or for the next
/// app while none runs. Returns why it cannot, or NULL.
char *_Nullable nsh_app_send_host_event(NshApp *app, const char *name, const char *_Nullable json);

/// Hands `url`, one the embedding app was opened with, to the running app
/// (`UrlScheme.on("open")`); before an app runs, the next one loaded gets it.
/// Returns why it cannot, or NULL.
char *_Nullable nsh_app_open_url(NshApp *app, const char *url);

/// A call of the app (`host.call`), answered once from any thread with
/// `nsh_host_call_resolve` or `nsh_host_call_reject`, which free it.
typedef struct NshHostCall NshHostCall;

/// Handles the app's calls (`host.call`) and posts (`host.post`) of `name`,
/// replacing the handler it had; a NULL `handler` removes it. `handler` runs on
/// the main thread with the JSON data and, for a call, the call to answer
/// (NULL for a post). `release` (optional) is called with `context`, on any
/// thread, when the handler is replaced or removed or the app destroyed.
void nsh_app_set_host_handler(NshApp *app, const char *name,
                              void (*_Nullable handler)(void *_Nullable context, const char *json,
                                                        NshHostCall *_Nullable call),
                              void *_Nullable context,
                              void (*_Nullable release)(void *_Nullable context));

/// Answers `call` with `json` (NULL: null) and frees it. Any thread.
void nsh_host_call_resolve(NshHostCall *call, const char *_Nullable json);

/// Fails `call` with `message` and frees it. Any thread.
void nsh_host_call_reject(NshHostCall *call, const char *message);

/// Frees `call` unanswered: the app's call fails. Any thread.
void nsh_host_call_free(NshHostCall *_Nullable call);

/// Takes the URLs the app opens (`openUrl` of `nsh/device`) before the system
/// does, replacing the handler it had; a NULL `handler` removes it. `handler`
/// runs on the main thread with the URL and returns true when the embedding
/// app took it, false for the system to open it. `release` (optional) is called
/// with `context`, on any thread, when the handler is replaced or removed or
/// the app destroyed.
void nsh_app_set_open_url_handler(NshApp *app,
                                  bool (*_Nullable handler)(void *_Nullable context, const char *url),
                                  void *_Nullable context,
                                  void (*_Nullable release)(void *_Nullable context));

#ifdef __cplusplus
}
#endif

NS_ASSUME_NONNULL_END

//! System UI driven from JS: the status bar and alerts / action sheets.
//! Also the process's memory: when the app goes to the background and under
//! memory warnings it lets go of every surface's image caches, then of those
//! the surfaces share (`observe_memory`).

use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    ptr::NonNull,
    rc::{Rc, Weak},
    sync::Once,
    time::{Duration, Instant},
};

use block2::RcBlock;
use nsh_core::{
    AlertDialogRequest, DialogButtonStyle, EventKind, EventPayload, PayloadValue, StatusBarConfig,
    StatusBarStyle,
    platform::{Appearance, clipboard},
};
use nsh_engine::EngineControl;
use objc2::{
    AllocAnyThread, ClassType, MainThreadMarker, MainThreadOnly, msg_send,
    rc::Retained,
    runtime::{AnyObject, Bool, ProtocolObject},
};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_foundation::{
    NSArray, NSAttributedString, NSData, NSDictionary, NSError, NSNotification,
    NSNotificationCenter, NSObjectProtocol, NSOperationQueue, NSPropertyListReadOptions,
    NSPropertyListSerialization, NSRange, NSString, NSURL,
};
use objc2_ui_kit::{
    NSAttributedStringDocumentFormats, NSDocumentTypeDocumentAttribute,
    NSDocumentTypeDocumentOption, NSHTMLTextDocumentType, NSRTFDTextDocumentType,
    NSRTFTextDocumentType, UIAlertAction, UIAlertActionStyle, UIAlertController,
    UIAlertControllerStyle, UIApplication, UIApplicationDidEnterBackgroundNotification,
    UIApplicationDidReceiveMemoryWarningNotification, UIDevice, UIDeviceOrientation,
    UIInterfaceOrientation, UIInterfaceOrientationMask, UIPopoverArrowDirection,
    UIStatusBarAnimation, UIStatusBarStyle, UITextField, UITextFieldTextDidChangeNotification,
    UITextInput, UIUserInterfaceIdiom, UIUserInterfaceStyle, UIView, UIViewController,
    UIWindowSceneGeometryPreferencesIOS,
};

use crate::image::{ImageCaches, Trim};

/// A surface's image caches while its app runs, which the process's memory
/// observer trims ([`observe_memory`]).
pub(crate) type SurfaceImages = Rc<RefCell<Option<ImageCaches>>>;

thread_local! {
    /// The image caches of the surfaces made on this thread (the main
    /// thread's), as [`observe_memory`] registered them.
    static SURFACE_IMAGES: RefCell<Vec<Weak<RefCell<Option<ImageCaches>>>>> = const { RefCell::new(Vec::new()) };
    /// The mounters of the apps running on this thread, whose shaders the
    /// background trims ([`observe_shaders`]).
    static SURFACE_MOUNTERS: RefCell<Vec<std::sync::Weak<crate::mount::MounterCell>>> = const { RefCell::new(Vec::new()) };
    /// The status bar the app asked for (one per process, like the bar).
    static STATUS_BAR: Cell<StatusBarConfig> = Cell::new(StatusBarConfig::default());
    /// The appearance the app asked for last (`setColorScheme`), for what
    /// is not a subview of a surface: the standalone window, status bar, alerts and modals.
    static APPEARANCE: Cell<UIUserInterfaceStyle> = const { Cell::new(UIUserInterfaceStyle::Unspecified) };
    /// The embedding app's appearance (`AppView::set_appearance`), which
    /// stands in for the system's under [`APPEARANCE`]'s `Unspecified`.
    static HOST_APPEARANCE: Cell<UIUserInterfaceStyle> = const { Cell::new(UIUserInterfaceStyle::Unspecified) };
    /// The orientations the page shown asked for (`supportedOrientations`;
    /// empty: the app's), one per process like the status bar.
    static ORIENTATIONS: Cell<UIInterfaceOrientationMask> = const { Cell::new(UIInterfaceOrientationMask(0)) };
    /// How the app's own pages (no page's setting) showed the screen when
    /// a page's setting came, to turn back to when it goes and the device
    /// says nothing (lying flat). Like `ORIENTATIONS` and `TURNING`, one
    /// per process, not per scene: right for a phone's single window; on
    /// an iPad with several scenes, one scene's turn can be recorded for
    /// another.
    static APP_ORIENTATION: Cell<UIInterfaceOrientation> = const { Cell::new(UIInterfaceOrientation::Unknown) };
    /// A turn asked for on the app's own pages, and when: the scene shows
    /// the old orientation until it is done.
    static TURNING: Cell<Option<(UIInterfaceOrientation, Instant)>> = const { Cell::new(None) };
    /// Whether NSH has the device report its orientation: from a page's
    /// setting until the app's own orientations apply again.
    static WATCHING: Cell<bool> = const { Cell::new(false) };
}

/// How long a turn asked for may take before the scene shows it.
const TURN_TIME: Duration = Duration::from_secs(2);

/// Lets go of the image caches of every surface, then of those they share,
/// when the app goes to the background (`UIApplicationDidEnterBackgroundNotification`:
/// it is in the background once all its scenes are, so every surface is)
/// and under memory pressure (`UIApplicationDidReceiveMemoryWarningNotification`).
/// Registers `images`, a new surface's; observes once per process, with
/// its first surface.
pub(crate) fn observe_memory(images: &SurfaceImages) {
    SURFACE_IMAGES.with(|surfaces| {
        let mut surfaces = surfaces.borrow_mut();
        surfaces.retain(|s| s.strong_count() > 0);
        surfaces.push(Rc::downgrade(images));
    });
    static OBSERVED: Once = Once::new();
    OBSERVED.call_once(|| {
        let center = NSNotificationCenter::defaultCenter();
        let background = RcBlock::new(|_: NonNull<NSNotification>| trim_background_caches());
        let pressure = RcBlock::new(|_: NonNull<NSNotification>| trim_on_memory_pressure());
        // SAFETY: immutable UIKit constants.
        let names = unsafe {
            [
                (UIApplicationDidEnterBackgroundNotification, &background),
                (UIApplicationDidReceiveMemoryWarningNotification, &pressure),
            ]
        };
        for (name, block) in names {
            // No queue: the block runs where UIKit posts, the main thread,
            // so the memory is free before the system looks again; the
            // caches it clears lock for themselves. The center holds the
            // registration for the process's life.
            // SAFETY: the blocks capture nothing; they touch thread-safe
            // caches and the surfaces registered on the thread they run on.
            let _ = unsafe {
                center.addObserverForName_object_queue_usingBlock(Some(name), None, None, block)
            };
        }
    });
}

/// Lets go of what is kept only to draw faster once the app is in the
/// background: each surface's decoded images and shader picture canvases,
/// cached canvas shadows, then the decoded images and drawings no view
/// holds (L4). Clearing the budget
/// last hands the freed memory back to the system (`Budget::clear`) with
/// the surfaces' included.
fn trim_background_caches() {
    trim_surface_images(Trim::Background);
    if let Some(mtm) = MainThreadMarker::new() {
        trim_shaders(mtm);
    }
    nsh_platform_apple::canvas_shadow::trim();
    nsh_core::image::budget().clear();
}

/// Lets go of every rebuildable image cache under memory pressure: each
/// surface's decoded images and fetched bytes, the encoded bytes and
/// remembered failures (L3), cached canvas shadows, then the decoded
/// images and drawings no view holds (L4). The budget clears last, as in
/// the background, so the memory it hands back includes everything freed
/// before it.
fn trim_on_memory_pressure() {
    trim_surface_images(Trim::Pressure);
    nsh_core::image::loader::loader().clear();
    nsh_platform_apple::canvas_shadow::trim();
    nsh_core::image::budget().clear();
}

/// Registers the mounter of an app that starts, whose shaders let go of
/// their picture canvases when the app goes to the background
/// ([`trim_background_caches`]).
pub(crate) fn observe_shaders(mounter: &crate::mount::SharedMounter) {
    SURFACE_MOUNTERS.with(|mounters| {
        let mut mounters = mounters.borrow_mut();
        mounters.retain(|m| m.strong_count() > 0);
        mounters.push(std::sync::Arc::downgrade(mounter));
    });
}

/// Lets the shaders of this thread's apps go of their picture canvases. A
/// mounter that is borrowed (mounting while UIKit posts) keeps them this
/// time.
pub(crate) fn trim_shaders(mtm: MainThreadMarker) {
    let mounters: Vec<_> = SURFACE_MOUNTERS.with(|mounters| {
        let mut mounters = mounters.borrow_mut();
        mounters.retain(|m| m.strong_count() > 0);
        mounters
            .iter()
            .filter_map(std::sync::Weak::upgrade)
            .collect()
    });
    for mounter in mounters {
        if let Ok(mut mounter) = mounter.get(mtm).try_borrow_mut()
            && let Some(mounter) = mounter.as_mut()
        {
            mounter.trim_shaders();
        }
    }
}

/// Trims the image caches of this thread's surfaces: UIKit posts the
/// memory and background notifications on the main thread, where the
/// surfaces register their caches.
fn trim_surface_images(trim: Trim) {
    let caches: Vec<_> = SURFACE_IMAGES.with(|surfaces| {
        let mut surfaces = surfaces.borrow_mut();
        surfaces.retain(|s| s.strong_count() > 0);
        surfaces
            .iter()
            .filter_map(|s| s.upgrade()?.borrow().clone())
            .collect()
    });
    for caches in caches {
        caches.trim(trim);
    }
}

/// The tint of a surface's alerts and action sheets for its design tokens
/// ([`nsh_core::Command::Tokens`]): the theme's `primary` when the app has
/// a theme of its own (tokens other than the default theme's), else `None`
/// (the system's).
pub(crate) fn alert_tint(
    tokens: &nsh_core::element::Tokens,
) -> Option<nsh_core::element::AdaptiveColor> {
    let themed = nsh_base::tokens_of(None).is_ok_and(|d| *tokens != d);
    tokens.color("primary").filter(|_| themed)
}

/// The color an alert tinted with `tint` ([`alert_tint`]) is given in the
/// appearance it shows in, or `None` to keep the system's tint.
///
/// From iOS 26 UIKit draws an alert's preferred action (`filled`: there is
/// one) as a capsule filled with the tint under a white title, whatever the
/// tint: a tint white does not read on (WCAG's 3:1 for bold text) is left
/// to the system's, as a theme's near-white dark `primary`, made to carry a
/// dark `primary-foreground`, would show a white title on a white capsule.
/// Otherwise the tint colors titles on the alert's own background (before
/// iOS 26), or nothing.
pub(crate) fn alert_tint_color(
    tint: nsh_core::element::AdaptiveColor,
    dark: bool,
    filled: bool,
) -> Option<nsh_core::color::Hsla> {
    let color = if dark { tint.dark } else { tint.light };
    (!filled || color.contrast_ratio(nsh_core::color::white()) >= 3.0).then_some(color)
}

/// The appearance the app asked for, else the embedding app's
/// (`Unspecified`: the system's).
pub(crate) fn appearance() -> UIUserInterfaceStyle {
    match APPEARANCE.get() {
        UIUserInterfaceStyle::Unspecified => HOST_APPEARANCE.get(),
        style => style,
    }
}

/// The style UIKit is given for `appearance`.
fn style_of(appearance: Appearance) -> UIUserInterfaceStyle {
    match appearance {
        Appearance::System => UIUserInterfaceStyle::Unspecified,
        Appearance::Light => UIUserInterfaceStyle::Light,
        Appearance::Dark => UIUserInterfaceStyle::Dark,
    }
}

/// The embedding app's appearance (`AppView::set_appearance`): its
/// `container` (whose style the surfaces in it inherit, unless the app set
/// its own) and, when the app follows the system, the modals it shows.
pub(crate) fn set_host_appearance(appearance: Appearance, container: &UIView) {
    let style = style_of(appearance);
    HOST_APPEARANCE.set(style);
    container.setOverrideUserInterfaceStyle(style);
    if APPEARANCE.get() == UIUserInterfaceStyle::Unspecified {
        style_presented_by(container, style);
    }
}

/// Gives the modals shown over `view`'s controller `style`.
fn style_presented_by(view: &UIView, style: UIUserInterfaceStyle) {
    if let Some(owner) = crate::navigation::controller_of(view) {
        owner.setNeedsStatusBarAppearanceUpdate();
        let mut presented = owner.presentedViewController();
        while let Some(c) = presented {
            style_presented(&c, style);
            c.setNeedsStatusBarAppearanceUpdate();
            presented = c.presentedViewController();
        }
    }
}

/// Applies the app's appearance to the surface `root` and to what is
/// shown outside of it (the standalone window, status bar, alerts and modals).
pub(crate) fn set_appearance(appearance: Appearance, root: &UIView) {
    let style = style_of(appearance);
    APPEARANCE.set(style);
    // The root inherits the embedding app's style when the app has none.
    root.setOverrideUserInterfaceStyle(style);
    if let Some((standalone, window)) = crate::app::RootController::for_surface(root) {
        standalone.apply_appearance(&window, style);
    }
    style_presented_by(root, self::appearance());
}

/// Gives a modal the app's appearance, and its presentation's container
/// too: a sheet's background (iOS 26's glass) is drawn there, which takes
/// the window's appearance, not the modal's.
pub(crate) fn style_presented(c: &UIViewController, style: UIUserInterfaceStyle) {
    c.setOverrideUserInterfaceStyle(style);
    if let Some(p) = c.presentationController() {
        if let Some(container) = p.containerView() {
            container.setOverrideUserInterfaceStyle(style);
        }
        // The view UIKit wraps a sheet in (its background, iOS 26's glass).
        let mut view = p.presentedView();
        while let Some(v) = view {
            if p.containerView().is_some_and(|c| *c == *v) {
                break;
            }
            v.setOverrideUserInterfaceStyle(style);
            view = v.superview();
        }
    }
}

/// The status bar style the app asked for, for view controllers'
/// `preferredStatusBarStyle` (embedders forward theirs here too).
pub fn preferred_status_bar_style() -> UIStatusBarStyle {
    match STATUS_BAR.get().style {
        // The default follows the app's appearance when it has one.
        StatusBarStyle::Default => match APPEARANCE.get() {
            UIUserInterfaceStyle::Dark => UIStatusBarStyle::LightContent,
            UIUserInterfaceStyle::Light => UIStatusBarStyle::DarkContent,
            _ => UIStatusBarStyle::Default,
        },
        StatusBarStyle::Light => UIStatusBarStyle::LightContent,
        StatusBarStyle::Dark => UIStatusBarStyle::DarkContent,
    }
}

/// Whether the app hid the status bar, for `prefersStatusBarHidden`.
pub fn prefers_status_bar_hidden() -> bool {
    STATUS_BAR.get().hidden
}

/// How status bar changes animate, for `preferredStatusBarUpdateAnimation`.
pub fn status_bar_animation() -> UIStatusBarAnimation {
    if STATUS_BAR.get().animated {
        UIStatusBarAnimation::Fade
    } else {
        UIStatusBarAnimation::None
    }
}

/// Applies `config`: asks the controllers of `view`'s window to update.
pub(crate) fn set_status_bar(config: StatusBarConfig, view: &UIView) {
    STATUS_BAR.set(config);
    let Some(window) = view.window() else { return };
    let update = move || {
        let mut controller = window.rootViewController();
        while let Some(c) = controller {
            c.setNeedsStatusBarAppearanceUpdate();
            controller = c.presentedViewController();
        }
    };
    if config.animated {
        let block = RcBlock::new(update);
        UIView::animateWithDuration_animations(0.25, &block, view.mtm());
    } else {
        update();
    }
}

/// The orientations of [`nsh_core::ModalConfig::PORTRAIT`] bits.
pub(crate) fn orientation_mask(bits: u8) -> UIInterfaceOrientationMask {
    use nsh_core::ModalConfig as M;
    let mut mask = UIInterfaceOrientationMask::empty();
    for (bit, m) in [
        (M::PORTRAIT, UIInterfaceOrientationMask::Portrait),
        (
            M::PORTRAIT_UPSIDE_DOWN,
            UIInterfaceOrientationMask::PortraitUpsideDown,
        ),
        (M::LANDSCAPE_LEFT, UIInterfaceOrientationMask::LandscapeLeft),
        (
            M::LANDSCAPE_RIGHT,
            UIInterfaceOrientationMask::LandscapeRight,
        ),
    ] {
        if bits & bit != 0 {
            mask |= m;
        }
    }
    mask
}

/// The orientations the page shown asked for, for view controllers'
/// `supportedInterfaceOrientations` (`None`: the controller's own).
pub(crate) fn page_orientations() -> Option<UIInterfaceOrientationMask> {
    let mask = ORIENTATIONS.get();
    (!mask.is_empty()).then_some(mask)
}

/// Applies the page's `supportedOrientations` ([`nsh_core::Command::Orientations`]):
/// asks the controllers of `view`'s window to rotate to them.
pub(crate) fn set_orientations(bits: u8, view: &UIView) {
    let mask = orientation_mask(bits);
    let was_own = ORIENTATIONS.get().is_empty();
    ORIENTATIONS.set(mask);
    // How the device is held, to turn back to when the orientations widen
    // again: reported while a page's setting applies, read before the
    // reports stop.
    let device = UIDevice::currentDevice(view.mtm());
    if !mask.is_empty() && !WATCHING.replace(true) {
        device.beginGeneratingDeviceOrientationNotifications();
    }
    let held = device.orientation();
    if mask.is_empty() && WATCHING.replace(false) {
        device.endGeneratingDeviceOrientationNotifications();
    }
    let Some(window) = view.window() else { return };
    let mut controller = window.rootViewController();
    // iOS 16 asks each controller again; before, one call for the window.
    if !controller.as_ref().is_some_and(|c| {
        c.respondsToSelector(objc2::sel!(setNeedsUpdateOfSupportedInterfaceOrientations))
    }) {
        #[allow(deprecated)]
        UIViewController::attemptRotationToDeviceOrientation(view.mtm());
        return;
    }
    // iOS 16 only turns the screen when its orientation is no longer
    // allowed: when the orientations widen again (back from a landscape
    // page), the screen would stay as the page turned it. NSH turns it
    // itself, only in its own window (a host app's turns as its
    // controllers say).
    let own = controller
        .as_ref()
        .is_some_and(|c| c.isKindOfClass(crate::app::RootController::class()));
    let scene = window.windowScene().filter(|_| own);
    if let Some(scene) = &scene
        && was_own
        && !mask.is_empty()
    {
        // A page's setting comes: remember how the app's pages show the
        // screen, unless a turn back to it is not done yet.
        let shown = scene.effectiveGeometry().interfaceOrientation();
        let turning = TURNING
            .take()
            .is_some_and(|(to, at)| shown != to && at.elapsed() < TURN_TIME);
        if !turning {
            APP_ORIENTATION.set(shown);
        }
    }
    let mut top = None;
    while let Some(c) = controller {
        c.setNeedsUpdateOfSupportedInterfaceOrientations();
        controller = c.presentedViewController();
        top = Some(c);
    }
    let (Some(top), Some(scene)) = (top, scene) else {
        return;
    };
    // The way the device is held, as iOS did before 16 (a device turned
    // left shows the interface turned right, and back); a device lying
    // flat says nothing, so back on the app's own pages the screen turns
    // as they showed it.
    let wanted = match held {
        UIDeviceOrientation::Portrait => UIInterfaceOrientation::Portrait,
        UIDeviceOrientation::PortraitUpsideDown => UIInterfaceOrientation::PortraitUpsideDown,
        UIDeviceOrientation::LandscapeLeft => UIInterfaceOrientation::LandscapeRight,
        UIDeviceOrientation::LandscapeRight => UIInterfaceOrientation::LandscapeLeft,
        _ if mask.is_empty() => APP_ORIENTATION.get(),
        _ => return,
    };
    if wanted == UIInterfaceOrientation::Unknown {
        return;
    }
    let wanted_mask = UIInterfaceOrientationMask(1 << wanted.0);
    if scene.effectiveGeometry().interfaceOrientation() == wanted
        || !top.supportedInterfaceOrientations().contains(wanted_mask)
    {
        return;
    }
    if mask.is_empty() {
        APP_ORIENTATION.set(wanted);
        TURNING.set(Some((wanted, Instant::now())));
    }
    let preferences = UIWindowSceneGeometryPreferencesIOS::initWithInterfaceOrientations(
        UIWindowSceneGeometryPreferencesIOS::alloc(),
        wanted_mask,
    );
    let failed = RcBlock::new(|error: NonNull<NSError>| {
        // SAFETY: UIKit passes a valid NSError for the call.
        let error = unsafe { error.as_ref() };
        log::warn!(
            "the screen did not turn back: {}",
            error.localizedDescription()
        );
    });
    scene.requestGeometryUpdateWithPreferences_errorHandler(&preferences, Some(&failed));
}

/// The controller to present over: the top one of `view`'s window.
pub(crate) fn top_controller(view: &UIView) -> Option<Retained<UIViewController>> {
    let mut top = view.window()?.rootViewController()?;
    while let Some(next) = top.presentedViewController() {
        if next.isBeingDismissed() {
            break;
        }
        top = next;
    }
    Some(top)
}

/// Reports one dialog's answer, once.
struct DialogAnswer {
    id: u32,
    control: EngineControl,
    answered: Cell<bool>,
    /// Its presentation finished: it can be dismissed.
    presented: Cell<bool>,
    /// The app closed it ([`close_dialog`]); dismissed as soon as it can be.
    closed: Cell<bool>,
    /// Its surface's alerts, which it leaves once answered.
    dialogs: std::rc::Weak<RefCell<HashMap<u32, ShownDialog>>>,
    /// The alert's text field (`Dialog::input`), whose text goes with the
    /// answer.
    field: RefCell<Option<objc2::rc::Weak<UITextField>>>,
    /// Follows the field's text to enable the actions while it is required.
    observer: RefCell<Option<Retained<ProtocolObject<dyn NSObjectProtocol>>>>,
}

/// A surface's alerts shown and not answered yet, by dialog id: what
/// [`close_dialog`] takes back.
pub(crate) type Dialogs = Rc<RefCell<HashMap<u32, ShownDialog>>>;

/// An alert on the screen, for [`close_dialog`].
pub(crate) struct ShownDialog {
    alert: objc2::rc::Weak<UIAlertController>,
    answer: Rc<DialogAnswer>,
}

impl DialogAnswer {
    fn answer(&self, index: i32) {
        if self.answered.replace(true) {
            return;
        }
        self.stop_following();
        if let Some(dialogs) = self.dialogs.upgrade()
            && let Ok(mut dialogs) = dialogs.try_borrow_mut()
        {
            dialogs.remove(&self.id);
        }
        let mut payload = vec![
            ("id", PayloadValue::Number(self.id as f64)),
            ("index", PayloadValue::Number(index as f64)),
        ];
        if let Some(field) = self.field.borrow().as_ref() {
            let text = field.load().and_then(|f| f.text());
            let text = text.map(|t| t.to_string()).unwrap_or_default();
            payload.push(("value", PayloadValue::Str(text)));
        }
        self.control.dispatch_event(
            nsh_core::ROOT_ID,
            EventKind::Dialog,
            EventPayload::Map(payload),
        );
    }

    /// Stops following the field's text, once the alert is answered.
    fn stop_following(&self) {
        if let Some(observer) = self.observer.take() {
            // SAFETY: the observer `addObserverForName…` returned.
            unsafe { NSNotificationCenter::defaultCenter().removeObserver(observer.as_ref()) };
        }
    }
}

/// Adds the text field of `dialog`'s input to `alert`, which has its
/// actions already: return chooses its default action (UIKit's preferred
/// one, drawn bold), and while a required field is empty only its cancel
/// actions are enabled.
fn add_text_field(
    alert: &UIAlertController,
    dialog: &AlertDialogRequest,
    answer: &Rc<DialogAnswer>,
) {
    let Some(input) = dialog.input.as_ref().filter(|_| !dialog.sheet) else {
        return;
    };
    alert.addTextFieldWithConfigurationHandler(None);
    let Some(field) = alert.textFields().and_then(|f| f.firstObject()) else {
        return;
    };
    field.setText(Some(&NSString::from_str(&input.text)));
    field.setPlaceholder(
        input
            .placeholder
            .as_deref()
            .map(NSString::from_str)
            .as_deref(),
    );
    *answer.field.borrow_mut() = Some(objc2::rc::Weak::from_retained(&field));
    let actions = alert.actions();
    if let Some(default) = nsh_core::dialog_default_button(&dialog.buttons)
        && default < actions.count()
    {
        alert.setPreferredAction(Some(&actions.objectAtIndex(default)));
    }
    if !input.required {
        return;
    }
    let enable = {
        let alert = objc2::rc::Weak::new(alert);
        let buttons = dialog.buttons.clone();
        let input = input.clone();
        move |text: &str| {
            let Some(alert) = alert.load() else { return };
            for (action, button) in alert.actions().iter().zip(&buttons) {
                action.setEnabled(input.enables(button, text));
            }
        }
    };
    enable(&input.text);
    let watched = objc2::rc::Weak::from_retained(&field);
    let block = RcBlock::new(move |_: NonNull<NSNotification>| {
        let text = watched.load().and_then(|f| f.text());
        enable(&text.map(|t| t.to_string()).unwrap_or_default());
    });
    // SAFETY: the block touches the alert on the main queue it is
    // delivered on, and `stop_following` removes the observer.
    let observer = unsafe {
        NSNotificationCenter::defaultCenter().addObserverForName_object_queue_usingBlock(
            Some(UITextFieldTextDidChangeNotification),
            Some(&field),
            Some(&NSOperationQueue::mainQueue()),
            &block,
        )
    };
    *answer.observer.borrow_mut() = Some(observer);
}

/// Shows `dialog` over `view`'s window (a `UIAlertController`), tinted
/// with `tint` ([`alert_tint`]).
pub(crate) fn show_dialog(
    dialog: &AlertDialogRequest,
    tint: Option<nsh_core::element::AdaptiveColor>,
    view: &UIView,
    control: &EngineControl,
    dialogs: &Dialogs,
) {
    let mtm = view.mtm();
    let answer = Rc::new(DialogAnswer {
        id: dialog.id,
        control: control.clone(),
        answered: Cell::new(false),
        presented: Cell::new(false),
        closed: Cell::new(false),
        dialogs: Rc::downgrade(dialogs),
        field: RefCell::new(None),
        observer: RefCell::new(None),
    });
    let Some(top) = top_controller(view) else {
        log::warn!("no window to show a dialog in");
        return answer.answer(-1);
    };
    let style = if dialog.sheet {
        UIAlertControllerStyle::ActionSheet
    } else {
        UIAlertControllerStyle::Alert
    };
    let title = dialog.title.as_deref().map(NSString::from_str);
    let message = dialog.message.as_deref().map(NSString::from_str);
    let alert = UIAlertController::alertControllerWithTitle_message_preferredStyle(
        title.as_deref(),
        message.as_deref(),
        style,
        mtm,
    );
    alert.setOverrideUserInterfaceStyle(appearance());
    for (index, button) in dialog.buttons.iter().enumerate() {
        let style = match button.style {
            DialogButtonStyle::Default => UIAlertActionStyle::Default,
            DialogButtonStyle::Cancel => UIAlertActionStyle::Cancel,
            DialogButtonStyle::Destructive => UIAlertActionStyle::Destructive,
        };
        let answer = answer.clone();
        let handler = RcBlock::new(move |_| answer.answer(index as i32));
        let action = UIAlertAction::actionWithTitle_style_handler(
            Some(&NSString::from_str(&button.text)),
            style,
            Some(&handler),
            mtm,
        );
        alert.addAction(&action);
    }
    add_text_field(&alert, dialog, &answer);
    if let (Some(tint), Some(shown)) = (tint, alert.view()) {
        // UIKit draws the regular and cancel actions in the tint and
        // destructive ones red (iOS 17); iOS 26's alerts keep their own
        // colors but fill the preferred action (`add_text_field`'s) with
        // the tint.
        let dark = match appearance() {
            UIUserInterfaceStyle::Unspecified => {
                let traits = objc2_ui_kit::UITraitEnvironment::traitCollection(view);
                (unsafe { traits.userInterfaceStyle() }) == UIUserInterfaceStyle::Dark
            }
            style => style == UIUserInterfaceStyle::Dark,
        };
        let filled = crate::surface::os_version(mtm).0 >= 26 && alert.preferredAction().is_some();
        if let Some(tint) = alert_tint_color(tint, dark, filled) {
            let (r, g, b, a) = nsh_core::Color::from(tint).to_f64();
            let color = objc2_ui_kit::UIColor::colorWithRed_green_blue_alpha(r, g, b, a);
            unsafe { shown.setTintColor(Some(&color)) };
        }
    }
    let select_all = dialog
        .input
        .as_ref()
        .is_some_and(|i| i.select_all && !dialog.sheet);
    let phone = UIDevice::currentDevice(mtm).userInterfaceIdiom() == UIUserInterfaceIdiom::Phone;
    if dialog.sheet
        && !phone
        && !dialog
            .buttons
            .iter()
            .any(|b| b.style == DialogButtonStyle::Cancel)
    {
        // A popover hides its cancel action and runs it on a tap outside:
        // one that answers "dismissed". It is never shown, so it has no
        // title (labels all come from the app).
        let answer = answer.clone();
        let handler = RcBlock::new(move |_| answer.answer(-1));
        let action = UIAlertAction::actionWithTitle_style_handler(
            None,
            UIAlertActionStyle::Cancel,
            Some(&handler),
            mtm,
        );
        alert.addAction(&action);
    }
    // iPad and Mac: an action sheet is a popover; anchor it at the bottom
    // center of the surface, without an arrow. Not on iPhone: since iOS 26
    // an iPhone sheet has a popover controller too, and once it has a source
    // it is drawn as a popover from it, without its cancel action.
    if !phone && let Some(popover) = alert.popoverPresentationController() {
        let bounds = view.bounds();
        popover.setSourceView(Some(view));
        popover.setSourceRect(CGRect::new(
            CGPoint::new(bounds.size.width / 2.0, bounds.size.height),
            CGSize::ZERO,
        ));
        popover.setPermittedArrowDirections(UIPopoverArrowDirection::empty());
    }
    let weak = objc2::rc::Weak::from_retained(&alert);
    dialogs.borrow_mut().insert(
        dialog.id,
        ShownDialog {
            alert: weak.clone(),
            answer: answer.clone(),
        },
    );
    // Closed while it was still coming up: UIKit cannot dismiss it before
    // its presentation ends, so it goes then.
    let presented = RcBlock::new(move || {
        answer.presented.set(true);
        // The field has the keyboard now: select its text without the
        // edit menu `selectAll:` brings up.
        if select_all && let Some(field) = answer.field.borrow().as_ref().and_then(|f| f.load()) {
            let range = field.textRangeFromPosition_toPosition(
                &field.beginningOfDocument(),
                &field.endOfDocument(),
            );
            field.setSelectedTextRange(range.as_deref());
        }
        if answer.closed.get()
            && let Some(alert) = weak.load()
        {
            alert.dismissViewControllerAnimated_completion(true, None);
        }
    });
    top.presentViewController_animated_completion(&alert, true, Some(&presented));
}

/// Takes back the alert [`show_dialog`] showed as `id` (`Command::CloseDialog`):
/// the core answered it already, so it reports nothing.
pub(crate) fn close_dialog(dialogs: &Dialogs, id: u32) {
    let Some(shown) = dialogs.borrow_mut().remove(&id) else {
        return;
    };
    shown.answer.answered.set(true);
    shown.answer.stop_following();
    shown.answer.closed.set(true);
    if shown.answer.presented.get()
        && let Some(alert) = shown.alert.load()
        && !alert.isBeingDismissed()
    {
        alert.dismissViewControllerAnimated_completion(true, None);
    }
}

/// Where a user taps to answer the alert shown over `window`: the middle
/// of its button titled `button` (window points), or `None`'s: an action
/// sheet's popover closes with a tap outside it.
#[cfg(feature = "dev")]
pub(crate) fn dialog_point(
    window: &objc2_ui_kit::UIWindow,
    button: Option<&str>,
) -> Result<(f64, f64), String> {
    let mut top = window.rootViewController().ok_or("no dialog is shown")?;
    while let Some(next) = top.presentedViewController() {
        top = next;
    }
    let alert = top
        .downcast::<UIAlertController>()
        .map_err(|_| "no dialog is shown")?;
    let Some(text) = button else {
        // Only an anchored sheet is a popover (`show_dialog`).
        if alert
            .popoverPresentationController()
            .is_some_and(|popover| popover.sourceView().is_some())
        {
            return Ok((2.0, 2.0));
        }
        return Err("the dialog can only be answered with a button".into());
    };
    let view = alert.view().ok_or("the dialog shows nothing")?;
    let label =
        find_label(&view, text).ok_or_else(|| format!("the dialog has no button {text:?}"))?;
    let r = label.convertRect_toView(label.bounds(), Some(window));
    Ok((
        r.origin.x + r.size.width / 2.0,
        r.origin.y + r.size.height / 2.0,
    ))
}

/// The label showing `text` in `view`'s subtree.
#[cfg(feature = "dev")]
fn find_label(view: &UIView, text: &str) -> Option<Retained<objc2_ui_kit::UILabel>> {
    if let Some(label) = view.downcast_ref::<objc2_ui_kit::UILabel>()
        && label.text().is_some_and(|t| t.to_string() == text)
    {
        return Some(objc2::Message::retain(label));
    }
    view.subviews().iter().find_map(|v| find_label(&v, text))
}

/// `openUrl`: opens `url` with `UIApplication.open` (the app's own
/// application, the embedding app's when NSH is embedded) and reports
/// whether the system opened it ([`EventKind::OpenUrl`] `id`). A scheme no
/// app handles reports `false`.
pub(crate) fn open_url(id: u32, url: &str, control: &EngineControl) {
    let control = control.clone();
    let answer = move |opened: bool| {
        control.dispatch_event(
            nsh_core::ROOT_ID,
            EventKind::OpenUrl,
            EventPayload::Map(vec![
                ("id", PayloadValue::Number(id as f64)),
                ("opened", PayloadValue::Bool(opened)),
            ]),
        );
    };
    let (Some(mtm), Some(url)) = (
        MainThreadMarker::new(),
        NSURL::URLWithString(&NSString::from_str(url)),
    ) else {
        return answer(false);
    };
    let completion = RcBlock::new(move |opened: Bool| answer(opened.as_bool()));
    // SAFETY: an empty dictionary is valid options; UIKit calls the
    // completion on the main thread.
    unsafe {
        UIApplication::sharedApplication(mtm).openURL_options_completionHandler(
            &url,
            &NSDictionary::new(),
            Some(&completion),
        )
    };
}

/// `AppSettings.open`: opens the app's page in the Settings app
/// (`UIApplication.openSettingsURLString`; the embedding app's page when
/// NSH is embedded) and reports whether the system opened it
/// ([`EventKind::OpenAppSettings`] `id`). Commands are applied on the main
/// thread, as UIKit needs.
pub(crate) fn open_app_settings(id: u32, control: &EngineControl) {
    let control = control.clone();
    let answer = move |opened: bool| {
        control.dispatch_event(
            nsh_core::ROOT_ID,
            EventKind::OpenAppSettings,
            EventPayload::Map(vec![
                ("id", PayloadValue::Number(id as f64)),
                ("opened", PayloadValue::Bool(opened)),
            ]),
        );
    };
    // SAFETY: a constant UIKit exports, valid for the process's life.
    let settings = unsafe { objc2_ui_kit::UIApplicationOpenSettingsURLString };
    let (Some(mtm), Some(url)) = (MainThreadMarker::new(), NSURL::URLWithString(settings)) else {
        return answer(false);
    };
    let completion = RcBlock::new(move |opened: Bool| answer(opened.as_bool()));
    // SAFETY: an empty dictionary is valid options; UIKit calls the
    // completion on the main thread.
    unsafe {
        UIApplication::sharedApplication(mtm).openURL_options_completionHandler(
            &url,
            &NSDictionary::new(),
            Some(&completion),
        )
    };
}

/// `Clipboard.writeText`: puts `text` on the general pasteboard.
pub(crate) fn set_clipboard(text: &str) {
    // SAFETY: a plain setter of the general pasteboard.
    unsafe {
        objc2_ui_kit::UIPasteboard::generalPasteboard().setString(Some(&NSString::from_str(text)))
    };
}

/// `Clipboard.write`: puts `text` and `html` on the general pasteboard as
/// one item (plain text and `public.html`), as a browser copies them.
pub(crate) fn set_clipboard_html(text: &str, html: &str) {
    let kinds = [
        NSString::from_str("public.utf8-plain-text"),
        NSString::from_str("public.html"),
    ];
    let values = [NSString::from_str(text), NSString::from_str(html)];
    let kinds: Vec<&NSString> = kinds.iter().map(|k| &**k).collect();
    let values: Vec<&AnyObject> = values.iter().map(|v| v.as_ref()).collect();
    let item = NSDictionary::from_slices(&kinds, &values);
    let board = objc2_ui_kit::UIPasteboard::generalPasteboard();
    // SAFETY: UIPasteboard's setter of items (type to value).
    let _: () = unsafe {
        objc2::msg_send![&board, setItems: &*objc2_foundation::NSArray::from_retained_slice(&[item])]
    };
}

/// `Clipboard.readText` / `hasText`: whether the general pasteboard
/// holds text and, unless `has_only`, the text. `hasStrings` does not read
/// it, so it shows no paste notice.
///
/// The third value says the person refused the read: iOS's paste prompt
/// answered with Don't Allow Paste (or pasting from other apps denied in
/// Settings) leaves `string` `nil` while `hasStrings` still says the
/// board holds text.
pub(crate) fn read_clipboard(has_only: bool) -> (bool, Option<String>, bool) {
    let board = objc2_ui_kit::UIPasteboard::generalPasteboard();
    if has_only {
        // SAFETY: a plain getter.
        return (unsafe { board.hasStrings() }, None, false);
    }
    // SAFETY: a plain getter.
    let text = unsafe { board.string() }.map(|s| s.to_string());
    // SAFETY: a plain getter, which shows no paste prompt.
    let denied = text.is_none() && unsafe { board.hasStrings() };
    (text.is_some(), text, denied)
}

/// Pasteboard types of images read as they are (others become PNG through
/// `UIImage`), by MIME type.
const IMAGE_TYPES: [(&str, &str); 3] = [
    ("image/png", "public.png"),
    ("image/jpeg", "public.jpeg"),
    ("image/gif", "com.compuserve.gif"),
];

/// `Clipboard.writeImage`: the image of a `data:` URI on the general
/// pasteboard, under its own type.
pub(crate) fn set_clipboard_image(uri: &str) {
    let Some((mime, bytes)) = clipboard::decode_data_uri(uri) else {
        log::warn!("Clipboard.writeImage: not a base64 data: URI");
        return;
    };
    let kind = match IMAGE_TYPES.iter().find(|(m, _)| *m == mime) {
        Some((_, kind)) => *kind,
        None if mime.starts_with("image/") => "public.image",
        None => {
            log::warn!("Clipboard.writeImage: unsupported image type {mime}");
            return;
        }
    };
    let board = objc2_ui_kit::UIPasteboard::generalPasteboard();
    board.setData_forPasteboardType(&NSData::with_bytes(&bytes), &NSString::from_str(kind));
}

/// `Clipboard.readImage` / `hasImage`: the answer to read `id`. `hasImages`
/// does not read the pasteboard, so it shows no paste notice.
pub(crate) fn read_clipboard_image(id: u32, has_only: bool) -> EventPayload {
    let board = objc2_ui_kit::UIPasteboard::generalPasteboard();
    // SAFETY: a plain getter.
    let has = unsafe { board.hasImages() };
    if has_only || !has {
        return clipboard::image_answer(id, has, None);
    }
    let data = IMAGE_TYPES
        .iter()
        .find_map(|(_, kind)| board.dataForPasteboardType(&NSString::from_str(kind)))
        // SAFETY: a plain getter.
        .or_else(|| unsafe { board.image() }.and_then(|image| image.png_representation()));
    let bytes = data.map(|d| d.to_vec()).unwrap_or_default();
    clipboard::image_answer(id, true, clipboard::Image::sniff(&bytes))
}

/// What `board` holds, read as the user pastes into an input (`onPaste`):
/// its text ([`pasted_text`]), the same content as HTML ([`pasted_html`]),
/// its images ([`pasted_images`]), its local files'
/// `file:` URLs (Mac Catalyst) and the other files it holds as data
/// ([`pasted_files`]).
/// A file larger than `max_size` (`pasteMaxSize`) is not copied out of the
/// pasteboard's data: only its name, type and size are reported.
pub(crate) fn pasted(
    board: &objc2_ui_kit::UIPasteboard,
    max_size: Option<u64>,
) -> nsh_core::PasteEvent {
    // SAFETY: plain getters of the pasteboard, read on the user's paste.
    unsafe {
        let mut paste = nsh_core::PasteEvent::new(
            pasted_text(board)
                .map(|s| s.to_string())
                .unwrap_or_default(),
        );
        paste.html = pasted_html(board).unwrap_or_default();
        let mut remaining = crate::file_budget::CAPACITY as u64;
        let mut add = |file: Pasted| match file {
            Pasted::Read(file) => paste.files.push(file),
            Pasted::TooLarge(file) => paste.too_large.push(file),
        };
        if board.hasImages() {
            let images = pasted_images(board, max_size, &mut remaining);
            if images.is_empty() {
                // Images held only as objects, with no data of an image
                // type: as PNG.
                for image in board.images().map(|i| i.to_vec()).unwrap_or_default() {
                    if let Some(png) = image.png_representation() {
                        add(pasted_data(
                            &png,
                            max_size,
                            &mut remaining,
                            nsh_core::PastedFile::image,
                        ));
                    }
                }
            }
            for image in images {
                add(image);
            }
        }
        for file in pasted_files(board, max_size, &mut remaining) {
            add(file);
        }
        if let Some(urls) = board.hasURLs().then(|| board.URLs()).flatten() {
            paste.uris = urls
                .iter()
                .filter(|url| url.isFileURL())
                .filter_map(|url| url.absoluteString())
                .map(|s| s.to_string())
                .collect();
        }
        paste
    }
}

/// A pasted file, read or too large to read ([`pasted_data`]).
enum Pasted {
    Read(nsh_core::PastedFile),
    TooLarge(nsh_core::PastedFile),
}

/// `data` as the pasted file `make` names and types from its bytes; when
/// it is larger than `max_size`, the same file unread, typed from its first
/// bytes only (its bytes stay in the pasteboard's `NSData`).
fn pasted_data(
    data: &NSData,
    max_size: Option<u64>,
    remaining: &mut u64,
    make: impl FnOnce(Vec<u8>) -> nsh_core::PastedFile,
) -> Pasted {
    let len = data.length() as u64;
    if len <= *remaining && max_size.is_none_or(|max| len <= max) {
        *remaining -= len;
        return Pasted::Read(make(data.to_vec()));
    }
    // Enough for every signature `PastedFile::image` sniffs.
    let mut head = vec![0u8; data.length().min(32)];
    // SAFETY: `head` holds `head.len()` bytes, at most `data`'s length.
    unsafe {
        data.getBytes_length(
            std::ptr::NonNull::new_unchecked(head.as_mut_ptr().cast()),
            head.len(),
        );
    }
    let file = make(head);
    Pasted::TooLarge(nsh_core::PastedFile::too_large(file.name, file.mime, len))
}

/// `board`'s images, one per item that holds one, in its order, named as
/// their item providers suggest ([`pasted_data`] with `max_size`). An image
/// of a type in [`IMAGE_TYPES`] is its item's bytes as copied: one that does
/// not decode still reaches the app, which can tell the person it cannot
/// open it, and a JPEG or an animated GIF is not re-encoded. Other image
/// types (HEIC, TIFF) become PNG through `UIImage`; one that does not
/// decode is left out.
fn pasted_images(
    board: &objc2_ui_kit::UIPasteboard,
    max_size: Option<u64>,
    remaining: &mut u64,
) -> Vec<Pasted> {
    use crate::file_drop::conforms;
    items(board)
        .into_iter()
        .filter_map(|item| {
            objc2::rc::autoreleasepool(|_| {
                let raw = IMAGE_TYPES.iter().find_map(|(_, kind)| {
                    item.types
                        .iter()
                        .find(|offered| offered.to_string() == *kind)
                });
                let kind = raw.clone().or_else(|| {
                    item.types
                        .iter()
                        .find(|kind| conforms(kind, "public.image"))
                })?;
                // SAFETY: UIPasteboard's documented getter (iOS 3), read on the
                // user's paste.
                let data: Option<Retained<NSArray<NSData>>> = unsafe {
                    msg_send![board, dataForPasteboardType: &*kind, inItemSet: &*item.set]
                };
                let data = data?.firstObject()?;
                let data = match raw {
                    Some(_) => data,
                    None if data.length() as u64 > *remaining => data,
                    None => objc2_ui_kit::UIImage::imageWithData(&data)?.png_representation()?,
                };
                let suggested = item.suggested;
                Some(pasted_data(&data, max_size, remaining, |bytes| {
                    let mut file = nsh_core::PastedFile::image(bytes);
                    if let Some(suggested) = suggested {
                        // The suggested name, with the extension of the bytes
                        // when it has none or they were re-encoded.
                        let extension = file.name.rsplit_once('.').map(|(_, e)| e.to_owned());
                        let name = match (&raw, extension) {
                            (None, Some(extension)) => std::path::Path::new(&suggested)
                                .with_extension(extension)
                                .to_string_lossy()
                                .into_owned(),
                            (_, extension) => crate::file_drop::pasted_name(
                                Some(&suggested),
                                extension.as_deref(),
                            ),
                        };
                        file.name = name;
                    }
                    file
                }))
            })
        })
        .collect()
}

/// One item of a pasteboard.
struct Item {
    /// The index set that selects it, for the pasteboard's `…inItemSet:` getters.
    set: Retained<AnyObject>,
    /// The types it offers, in its order.
    types: Retained<NSArray<NSString>>,
    /// The name its item provider suggests (a file copied in Files).
    suggested: Option<String>,
}

/// `board`'s items, in its order.
fn items(board: &objc2_ui_kit::UIPasteboard) -> Vec<Item> {
    // SAFETY: UIPasteboard's documented getters (iOS 3, 11) and
    // NSItemProvider's `suggestedName` (iOS 11), read on the user's paste.
    unsafe {
        let count = board.numberOfItems().max(0) as usize;
        let providers: Option<Retained<NSArray<AnyObject>>> = msg_send![board, itemProviders];
        let Some(index_set) = objc2::runtime::AnyClass::get(c"NSIndexSet") else {
            return Vec::new();
        };
        (0..count)
            .filter_map(|index| {
                let set: Retained<AnyObject> = msg_send![index_set, indexSetWithIndex: index];
                let types: Option<Retained<NSArray<NSArray<NSString>>>> =
                    msg_send![board, pasteboardTypesForItemSet: &*set];
                let types = types?.firstObject()?;
                let suggested: Option<Retained<NSString>> = providers
                    .as_ref()
                    .filter(|providers| index < providers.count())
                    .and_then(|providers| {
                        msg_send![&providers.objectAtIndex(index), suggestedName]
                    });
                let suggested = suggested
                    .map(|s| s.to_string())
                    .filter(|s| !s.trim().is_empty());
                Some(Item {
                    set,
                    types,
                    suggested,
                })
            })
            .collect()
    }
}

impl Item {
    /// The type of the file this item is, if it is one: an item that is no
    /// text, link or image gives its first file type (a document copied in
    /// Files offers `com.adobe.pdf` or `org.openxmlformats.spreadsheetml.sheet`,
    /// no file URL); one whose provider suggests a name is a file even when
    /// its type is text (a `.csv` or `.txt` copied in Files offers
    /// `public.comma-separated-values-text` or `public.plain-text`), and
    /// gives its first type that is data but no link. Images are read apart.
    fn file_type(&self) -> Option<Retained<NSString>> {
        use crate::file_drop::conforms;
        let link_or_image =
            |kind: &NSString| conforms(kind, "public.url") || conforms(kind, "public.image");
        if self.types.iter().any(|kind| link_or_image(&kind)) {
            return None;
        }
        if self.suggested.is_some() {
            return self.types.iter().find(|kind| conforms(kind, "public.data"));
        }
        if self.types.iter().any(|kind| conforms(&kind, "public.text")) {
            return None;
        }
        self.types
            .iter()
            .find(|kind| crate::file_drop::is_file_type(kind))
    }

    /// Whether this item is a text file ([`Item::file_type`]).
    fn is_text_file(&self) -> bool {
        self.file_type()
            .is_some_and(|kind| crate::file_drop::conforms(&kind, "public.text"))
    }
}

/// The files `board` holds as data ([`Item::file_type`]), named as their
/// item providers suggest and typed by their uniform types' MIME types
/// ([`pasted_data`] with `max_size`). Text, links and images are read above.
fn pasted_files(
    board: &objc2_ui_kit::UIPasteboard,
    max_size: Option<u64>,
    remaining: &mut u64,
) -> Vec<Pasted> {
    items(board)
        .into_iter()
        .filter_map(|item| {
            objc2::rc::autoreleasepool(|_| {
                let kind = item.file_type()?;
                // SAFETY: UIPasteboard's documented getter (iOS 3), read on the
                // user's paste.
                let data: Option<Retained<NSArray<NSData>>> = unsafe {
                    msg_send![board, dataForPasteboardType: &*kind, inItemSet: &*item.set]
                };
                let data = data?.firstObject()?;
                let (mime, extension) = crate::file_drop::mime_and_extension(&kind);
                let name =
                    crate::file_drop::pasted_name(item.suggested.as_deref(), extension.as_deref());
                Some(pasted_data(&data, max_size, remaining, |bytes| {
                    nsh_core::PastedFile::new(name, mime, bytes)
                }))
            })
        })
        .collect()
}

/// Whether `board` holds a text file ([`Item::file_type`]), whose text is
/// no text of the paste ([`pasted_text`]).
pub(crate) fn holds_text_files(board: &objc2_ui_kit::UIPasteboard) -> bool {
    items(board).iter().any(Item::is_text_file)
}

/// The text of a paste from `board`, as `string` reads it, without the text
/// files' ([`Item::file_type`]): those are files, never text to insert.
/// When `board` holds such a file, the text is the first other item's plain
/// text.
pub(crate) fn pasted_text(board: &objc2_ui_kit::UIPasteboard) -> Option<Retained<NSString>> {
    let items = items(board);
    if !items.iter().any(Item::is_text_file) {
        // SAFETY: plain getters, read on the user's paste.
        return unsafe { board.hasStrings().then(|| board.string()).flatten() };
    }
    items
        .iter()
        .filter(|item| item.file_type().is_none())
        .find_map(|item| {
            let kind = item
                .types
                .iter()
                .find(|kind| crate::file_drop::conforms(kind, "public.plain-text"))?;
            // SAFETY: UIPasteboard's documented getter (iOS 3), read on the
            // user's paste.
            let data: Option<Retained<NSArray<NSData>>> =
                unsafe { msg_send![board, dataForPasteboardType: &*kind, inItemSet: &*item.set] };
            let bytes = data?.firstObject()?.to_vec();
            Some(
                archived_string(&bytes)
                    .unwrap_or_else(|| NSString::from_str(&decode_text(&bytes, None))),
            )
        })
}

/// The string a keyed archive holds: a string put on the pasteboard as an
/// object (`NSItemProvider initWithItem:typeIdentifier:`) is stored
/// archived, so its data is not the text. `None` for any other data.
fn archived_string(bytes: &[u8]) -> Option<Retained<NSString>> {
    if !bytes.starts_with(b"bplist") {
        return None;
    }
    let class = objc2::runtime::AnyClass::get(c"NSKeyedUnarchiver")?;
    let data = NSData::with_bytes(bytes);
    // SAFETY: NSKeyedUnarchiver's documented secure decoder (iOS 11), asked
    // for a string only; a failure returns nil and sets no exception.
    unsafe {
        msg_send![
            class,
            unarchivedObjectOfClass: NSString::class(),
            fromData: &*data,
            error: std::ptr::null_mut::<*mut AnyObject>()
        ]
    }
}

/// The pasteboard's formatted content as HTML: `public.html` as browsers,
/// office suites and most editors copy it; else the main resource of a web
/// archive (Safari, Mail); else RTF (Notes, Pages, TextEdit on Mac
/// Catalyst), written as HTML by UIKit.
fn pasted_html(board: &objc2_ui_kit::UIPasteboard) -> Option<String> {
    let data = |kind: &str| board.dataForPasteboardType(&NSString::from_str(kind));
    if let Some(html) = data("public.html") {
        return Some(decode_text(&html.to_vec(), None));
    }
    if let Some(archive) = data("com.apple.webarchive")
        && let Some(html) = web_archive_html(&archive)
    {
        return Some(html);
    }
    // SAFETY: immutable UIKit constants.
    let (rtfd, rtf) = unsafe { (NSRTFDTextDocumentType, NSRTFTextDocumentType) };
    let (bytes, kind) = data("com.apple.flat-rtfd")
        .map(|d| (d, rtfd))
        .or_else(|| data("public.rtf").map(|d| (d, rtf)))?;
    // SAFETY: immutable UIKit constants.
    let (kind_option, kind_attribute, html) = unsafe {
        (
            NSDocumentTypeDocumentOption,
            NSDocumentTypeDocumentAttribute,
            NSHTMLTextDocumentType,
        )
    };
    let options =
        NSDictionary::<NSString, AnyObject>::from_slices(&[kind_option], &[kind.as_ref()]);
    // SAFETY: the options name the data's document type, as UIKit takes
    // them; no document attributes are asked for.
    let text = unsafe {
        NSAttributedString::initWithData_options_documentAttributes_error(
            NSAttributedString::alloc(),
            &bytes,
            &options,
            None,
        )
    }
    .ok()?;
    let attributes =
        NSDictionary::<NSString, AnyObject>::from_slices(&[kind_attribute], &[html.as_ref()]);
    // SAFETY: the attributes are the document type, as UIKit takes them.
    let data = unsafe {
        text.dataFromRange_documentAttributes_error(NSRange::new(0, text.length()), &attributes)
    }
    .ok()?;
    Some(String::from_utf8_lossy(&data.to_vec()).into_owned())
}

/// The HTML of a web archive's main resource (`WebMainResource`'s
/// `WebResourceData`), decoded as its `WebResourceTextEncodingName` says.
fn web_archive_html(archive: &NSData) -> Option<String> {
    // SAFETY: `archive` is plist data; a null format is allowed.
    let plist = unsafe {
        NSPropertyListSerialization::propertyListWithData_options_format_error(
            archive,
            NSPropertyListReadOptions::Immutable,
            std::ptr::null_mut(),
        )
    }
    .ok()?;
    let main = plist
        .downcast_ref::<NSDictionary>()?
        .objectForKey(&NSString::from_str("WebMainResource"))?;
    let main = main.downcast_ref::<NSDictionary>()?;
    let data = main.objectForKey(&NSString::from_str("WebResourceData"))?;
    let encoding = main
        .objectForKey(&NSString::from_str("WebResourceTextEncodingName"))
        .and_then(|e| e.downcast_ref::<NSString>().map(|e| e.to_string()));
    Some(decode_text(
        &data.downcast_ref::<NSData>()?.to_vec(),
        encoding.as_deref(),
    ))
}

/// Text `bytes` in `encoding` (an IANA name): UTF-16 as it names it or as
/// a byte order mark says, else UTF-8.
fn decode_text(bytes: &[u8], encoding: Option<&str>) -> String {
    let encoding = encoding.map(str::to_ascii_lowercase);
    let big_endian = match (encoding.as_deref(), bytes) {
        (Some("utf-16be"), _) | (_, [0xfe, 0xff, ..]) => true,
        (Some("utf-16" | "utf-16le"), _) | (_, [0xff, 0xfe, ..]) => false,
        _ => return String::from_utf8_lossy(bytes).into_owned(),
    };
    let units: Vec<u16> = bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|c| {
            if big_endian {
                u16::from_be_bytes(*c)
            } else {
                u16::from_le_bytes(*c)
            }
        })
        .collect();
    String::from_utf16_lossy(&units)
        .trim_start_matches('\u{feff}')
        .to_owned()
}

/// `Clipboard.readFiles`: the `file:` URLs on the general pasteboard
/// (files copied in the Finder, on Mac Catalyst).
pub(crate) fn read_clipboard_files(id: u32) -> EventPayload {
    let board = objc2_ui_kit::UIPasteboard::generalPasteboard();
    // SAFETY: plain getters.
    let urls = unsafe { board.hasURLs().then(|| board.URLs()).flatten() };
    let files: Vec<String> = urls
        .map(|urls| {
            urls.iter()
                .filter(|url| url.isFileURL())
                .filter_map(|url| url.absoluteString())
                .map(|s| s.to_string())
                .collect()
        })
        .unwrap_or_default();
    clipboard::files_answer(id, &files)
}

/// `announce`: VoiceOver reads `text`.
pub(crate) fn announce(text: &str) {
    let text = NSString::from_str(text);
    // SAFETY: announcements take the message as an NSString.
    unsafe {
        objc2_ui_kit::UIAccessibilityPostNotification(
            objc2_ui_kit::UIAccessibilityAnnouncementNotification,
            Some(&text),
        )
    };
}

/// `setAccessibilityFocus`: VoiceOver moves to `view`.
pub(crate) fn accessibility_focus(view: &UIView) {
    // SAFETY: layout changes take the element to focus.
    unsafe {
        objc2_ui_kit::UIAccessibilityPostNotification(
            objc2_ui_kit::UIAccessibilityLayoutChangedNotification,
            Some(view),
        )
    };
}

#[cfg(test)]
mod tests {
    use nsh_core::element::AdaptiveColor;

    use super::{alert_tint, alert_tint_color, observe_memory};

    /// A surface's alert tint comes from its own tokens alone (each
    /// `Mounter` keeps its own): a themed surface tints with its `primary`,
    /// one without a theme keeps the system's.
    #[test]
    fn a_surfaces_alert_tint_comes_from_its_own_tokens() {
        let plain = nsh_base::tokens_of(None).unwrap();
        let mut themed = plain.clone();
        let ink = plain.color("foreground").unwrap();
        themed.set_color("primary", ink);

        let a = alert_tint(&themed);
        let b = alert_tint(&plain);

        assert_eq!(a, Some(ink));
        assert_eq!(b, None);
    }

    /// From iOS 26 an alert's preferred action is a capsule filled with the
    /// tint under a white title: a theme's near-white dark `primary` (made
    /// for a dark `primary-foreground`) leaves it to the system's tint, and
    /// the light appearance's dark `primary` still tints. Without a filled
    /// action the tint colors titles on the alert's background, so it is
    /// kept.
    #[test]
    fn an_alert_keeps_the_systems_tint_where_white_does_not_read_on_the_theme_s() {
        let tint = AdaptiveColor::rgb(0x18181b, 0xfafafa);
        let blue = AdaptiveColor::rgb(0x2563eb, 0x3b82f6);

        assert_eq!(alert_tint_color(tint, false, true), Some(tint.light));
        assert_eq!(alert_tint_color(tint, true, true), None);
        assert_eq!(alert_tint_color(blue, true, true), Some(blue.dark));
        assert_eq!(alert_tint_color(tint, true, false), Some(tint.dark));
    }

    /// Posted as UIKit posts them, the background lets go of each surface's
    /// decoded images and of the shared decoded images no view holds, and
    /// keeps fetched and encoded bytes; a memory warning lets go of those
    /// too. What a view holds (leased) stays through both.
    #[test]
    fn background_and_memory_warnings_reclaim_unleased_images_and_keep_leased_ones() {
        use std::{cell::RefCell, rc::Rc, sync::mpsc};

        use nsh_core::image::{
            MemoryCache, budget,
            loader::{Context, Location, Priority, loader},
        };
        use objc2_foundation::NSNotificationCenter;
        use objc2_ui_kit::{
            UIApplicationDidEnterBackgroundNotification,
            UIApplicationDidReceiveMemoryWarningNotification,
        };

        let post = |name| {
            // SAFETY: an immutable UIKit constant, posted with no object.
            unsafe { NSNotificationCenter::defaultCenter().postNotificationName_object(name, None) }
        };
        // A surface's own caches, registered as `Surface::new` does.
        let surface = crate::image::ImageLoader::new(
            None,
            std::sync::Arc::new(|_| {}),
            std::sync::Arc::new(nsh_engine::Access::default()),
            Default::default(),
            None,
        )
        .caches();
        surface.fill("ios-system-surface");
        let images = Rc::new(RefCell::new(Some(surface.clone())));
        observe_memory(&images);

        let cache = MemoryCache::new(budget());
        let shown = cache.insert("ios-system-shown", 1_u8, 4096);
        drop(cache.insert("ios-system-unshown-bg", 2_u8, 4096));
        assert!(cache.contains(&"ios-system-unshown-bg"));

        let path =
            std::env::temp_dir().join(format!("nsh-ios-pressure-l3-{}.bin", std::process::id()));
        std::fs::write(&path, b"encoded-image-bytes").unwrap();
        let location = Location::File(path.clone());
        let key = location.key();
        let (tx, rx) = mpsc::channel();
        let ticket = loader().read(
            location,
            &Context::default(),
            Priority::Visible,
            None,
            Box::new(move |result| {
                let _ = tx.send(result);
            }),
        );
        let bytes = rx
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("loader read completed")
            .expect("file read succeeded");
        drop(ticket);
        assert_eq!(bytes.bytes(), b"encoded-image-bytes");
        assert!(loader().encoded(&key).is_some());

        // The observers have no queue: they run where the notification is
        // posted, before it returns.
        // SAFETY: an immutable UIKit constant.
        post(unsafe { UIApplicationDidEnterBackgroundNotification });
        assert_eq!(
            surface.holds("ios-system-surface"),
            (false, true),
            "the background lets go of a surface's decoded images and keeps its fetched bytes"
        );
        assert!(cache.contains(&"ios-system-shown"));
        assert!(!cache.contains(&"ios-system-unshown-bg"));
        assert!(loader().encoded(&key).is_some(), "the background keeps L3");

        surface.fill("ios-system-surface");
        drop(cache.insert("ios-system-unshown-warning", 3_u8, 4096));
        // SAFETY: as above.
        post(unsafe { UIApplicationDidReceiveMemoryWarningNotification });
        assert_eq!(
            surface.holds("ios-system-surface"),
            (false, false),
            "a warning lets go of a surface's decoded images and fetched bytes"
        );
        assert!(cache.contains(&"ios-system-shown"));
        assert!(!cache.contains(&"ios-system-unshown-warning"));
        assert!(loader().encoded(&key).is_none(), "a warning lets go of L3");

        // A surface whose app stopped is not trimmed any more.
        images.borrow_mut().take();
        surface.fill("ios-system-surface");
        // SAFETY: as above.
        post(unsafe { UIApplicationDidReceiveMemoryWarningNotification });
        assert_eq!(surface.holds("ios-system-surface"), (true, true));

        drop(shown);
        cache.clear();
        let _ = std::fs::remove_file(path);
    }
}

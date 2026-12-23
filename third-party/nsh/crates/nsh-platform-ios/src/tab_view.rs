/*
 * Licensed to the Apache Software Foundation (ASF) under one
 * or more contributor license agreements.  See the NOTICE file
 * distributed with this work for additional information
 * regarding copyright ownership.  The ASF licenses this file
 * to you under the Apache License, Version 2.0 (the
 * "License"); you may not use this file except in compliance
 * with the License.  You may obtain a copy of the License at
 *
 *     http://www.apache.org/licenses/LICENSE-2.0
 *
 * Unless required by applicable law or agreed to in writing,
 * software distributed under the License is distributed on an
 * "AS IS" BASIS, WITHOUT WARRANTIES OR CONDITIONS OF ANY
 * KIND, either express or implied.  See the License for the
 * specific language governing permissions and limitations
 * under the License.
 */

//! UIKit owns navigation, scroll minimization and the accessory's presentation.
//! The layout wrappers stay in NSH's tree; only their content moves into UIKit.

use std::{
    cell::{Cell, RefCell},
    ptr::NonNull,
    rc::Rc,
};

use block2::RcBlock;
use nsh_core::{JsonValue, NodeId};
use objc2::{
    DefinedClass, MainThreadMarker, MainThreadOnly, Message, define_class, msg_send,
    rc::{Allocated, Retained},
    runtime::{AnyClass, AnyObject, NSObject, NSObjectProtocol, ProtocolObject},
    sel,
};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_foundation::{NSArray, NSString};
use objc2_ui_kit::{
    UIColor, UINavigationController, UIResponder, UITabBarController, UITabBarControllerDelegate,
    UITraitCollection, UITraitEnvironment, UIView, UIViewAutoresizing, UIViewController,
    UIViewControllerTransitionCoordinator, UIViewControllerTransitionCoordinatorContext,
};
use serde_json::json;

use crate::{
    bottom_bar::Update as BottomBarUpdate,
    component::ComponentContext,
    mount::SharedMounter,
    navigation::{bottom_bar_hidden, controller_of},
    system_tab_bar::{TabItems, set_tint},
};

const CLASSIC_HEIGHT: f64 = 52.0;
const CLASSIC_CLEARANCE: f64 = CLASSIC_HEIGHT + 8.0;

#[derive(Clone)]
enum Accessory {
    Native {
        item: Retained<AnyObject>,
        view: Retained<NshTabAccessoryView>,
    },
    Classic(Retained<NshTabAccessoryView>),
}

impl Accessory {
    fn view(&self) -> &NshTabAccessoryView {
        match self {
            Self::Native { view, .. } | Self::Classic(view) => view,
        }
    }
}

struct TabIvars {
    id: NodeId,
    mounter: SharedMounter,
    context: ComponentContext,
    applying: Cell<bool>,
    tab_bar_hidden: Cell<bool>,
    // UIKit keeps the accessory onscreen when a push hides just the tab bar.
    // Keep the mounted item alive while it is detached from the controller.
    accessory: RefCell<Option<Accessory>>,
}

define_class!(
    #[unsafe(super(UITabBarController, UIViewController, UIResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = TabIvars]
    struct TabController;

    unsafe impl NSObjectProtocol for TabController {}

    unsafe impl UITabBarControllerDelegate for TabController {
        #[unsafe(method(tabBarController:shouldSelectViewController:))]
        fn should_select(&self, tabs: &UITabBarController, target: &UIViewController) -> bool {
            if self.ivars().applying.get() {
                true
            } else if unsafe {
                // SAFETY: read the nullable selection on the main thread.
                tabs.selectedViewController()
            }
            .is_some_and(|vc| std::ptr::eq(&*vc, target))
            {
                self.ivars().context.emit("reselect", json!(tabs.selectedIndex()));
                // The controlled stack handles pop-to-root, not both it and UIKit.
                false
            } else {
                true
            }
        }

        #[unsafe(method(tabBarController:didSelectViewController:))]
        fn did_select(&self, tabs: &UITabBarController, _target: &UIViewController) {
            if !self.ivars().applying.get() {
                self.sync_accessory(false);
                self.ivars().context.emit("change", json!(tabs.selectedIndex()));
            }
        }
    }

    impl TabController {
        #[unsafe(method(viewDidLayoutSubviews))]
        fn did_layout(&self) {
            // SAFETY: calling the superclass implementation.
            let _: () = unsafe { msg_send![super(self), viewDidLayoutSubviews] };
            let ivars = self.ivars();
            // During a mount batch finish_navigation reports the final size.
            if let Ok(mut m) = ivars.mounter.get(self.mtm()).try_borrow_mut()
                && let Some(m) = m.as_mut()
            {
                m.report_tab_view_sizes(ivars.id);
            }
        }
    }
);

impl TabController {
    fn sync_accessory(&self, animated: bool) {
        let Some(accessory) = self.ivars().accessory.borrow().clone() else {
            return;
        };
        // SAFETY: main-thread read of the selected child.
        let selected = unsafe { self.selectedViewController() };
        let hidden = self.ivars().tab_bar_hidden.get()
            || selected
                .as_deref()
                .and_then(|vc| vc.downcast_ref::<UINavigationController>())
                .is_some_and(bottom_bar_hidden);
        match accessory {
            Accessory::Native { item, .. } => {
                self.set_bottom_accessory((!hidden).then_some(&*item), animated);
            }
            Accessory::Classic(view) => {
                // A navigation coordinator animates the alpha and settles hidden on completion.
                view.setHidden(hidden && !animated);
                view.setAlpha(if hidden { 0.0 } else { 1.0 });
                self.set_classic_inset(if hidden { 0.0 } else { CLASSIC_CLEARANCE });
            }
        }
    }

    // Before iOS 26 UIKit only reserves space for the tab bar itself.
    fn set_classic_inset(&self, clearance: f64) {
        // Hiding UITabBar directly on iOS 15–17 can leave its old safe area.
        // Subtract only UIKit's excess, excluding our own previous adjustment.
        let hidden_bottom = if self.ivars().tab_bar_hidden.get()
            && !self.respondsToSelector(sel!(setTabBarHidden:animated:))
        {
            self.viewIfLoaded().map(|v| v.safeAreaInsets().bottom)
        } else {
            None
        };
        self.update_root_insets(clearance, hidden_bottom);
    }

    fn clear_classic_insets(&self) {
        self.update_root_insets(0.0, None);
    }

    fn update_root_insets(&self, clearance: f64, hidden_bottom: Option<f64>) {
        if let Some(controllers) = self.viewControllers() {
            for vc in controllers.iter() {
                if let Some(nav) = vc.downcast_ref::<UINavigationController>()
                    && let Some(root) = nav.viewControllers().firstObject()
                {
                    let mut inset = root.additionalSafeAreaInsets();
                    let bottom = match (hidden_bottom, root.viewIfLoaded()) {
                        (Some(safe), Some(view)) if view.window().is_some() => {
                            (safe - (view.safeAreaInsets().bottom - inset.bottom)).min(0.0)
                        }
                        _ => clearance,
                    };
                    if inset.bottom != bottom {
                        inset.bottom = bottom;
                        root.setAdditionalSafeAreaInsets(inset);
                    }
                }
            }
        }
    }

    fn set_bar_hidden(&self, hidden: bool) {
        if self.ivars().tab_bar_hidden.replace(hidden) == hidden {
            return;
        }
        let animated = self.viewIfLoaded().and_then(|view| view.window()).is_some()
            && !objc2_ui_kit::UIAccessibilityIsReduceMotionEnabled();
        if self.respondsToSelector(sel!(setTabBarHidden:animated:)) {
            self.setTabBarHidden_animated(hidden, animated);
        } else {
            self.tabBar().setHidden(hidden);
            if let Some(root) = self.viewIfLoaded() {
                root.setNeedsLayout();
            }
        }
        if animated
            && matches!(
                *self.ivars().accessory.borrow(),
                Some(Accessory::Classic(_))
            )
        {
            let tabs = self.retain();
            let changes = RcBlock::new(move || tabs.sync_accessory(true));
            let tabs = self.retain();
            let done = RcBlock::new(move |_: objc2::runtime::Bool| tabs.sync_accessory(false));
            UIView::animateWithDuration_animations_completion(
                0.25,
                &changes,
                Some(&done),
                self.mtm(),
            );
        } else {
            self.sync_accessory(animated);
        }
    }

    fn set_bottom_accessory(&self, accessory: Option<&AnyObject>, animated: bool) {
        // SAFETY: only a mounted iOS 26 UITabAccessory uses this getter/setter pair.
        let current: Option<Retained<AnyObject>> = unsafe { msg_send![self, bottomAccessory] };
        if current.as_deref().map(std::ptr::from_ref) == accessory.map(std::ptr::from_ref) {
            return;
        }
        let animated = animated && self.viewIfLoaded().and_then(|view| view.window()).is_some();
        // SAFETY: the retained item is a UITabAccessory, or nil to detach it.
        let _: () = unsafe { msg_send![self, setBottomAccessory: accessory, animated: animated] };
    }
}

pub(crate) fn is_ours(tabs: &UITabBarController) -> bool {
    tabs.downcast_ref::<TabController>().is_some()
}

pub(crate) fn update_navigation(
    tabs: Retained<UITabBarController>,
    nav: &UINavigationController,
    update: BottomBarUpdate,
) {
    let Ok(tabs) = tabs.downcast::<TabController>() else {
        return;
    };
    let target: &UIViewController = nav;
    // SAFETY: main-thread read; background stacks must not move the accessory.
    let selected = unsafe { tabs.selectedViewController() };
    if tabs.ivars().accessory.borrow().is_none()
        || !selected.is_some_and(|vc| std::ptr::eq(&*vc, target))
    {
        return;
    }
    update.apply(
        || {
            let Some(coordinator) = nav.transitionCoordinator() else {
                return false;
            };
            type Context =
                NonNull<ProtocolObject<dyn UIViewControllerTransitionCoordinatorContext>>;
            let moving = tabs.clone();
            let animation = RcBlock::new(move |_: Context| moving.sync_accessory(true));
            // An interactive cancellation can restore the old stack without didShow.
            let settled = tabs.clone();
            let completion = RcBlock::new(move |_: Context| settled.sync_accessory(false));
            // The accessory lives outside the navigation transition's container.
            coordinator.animateAlongsideTransitionInView_animation_completion(
                tabs.viewIfLoaded().as_deref(),
                Some(&animation),
                Some(&completion),
            )
        },
        || tabs.sync_accessory(false),
    );
}

struct AccessoryIvars {
    context: ComponentContext,
    size: Cell<CGSize>,
    // UIKit may finish animating an old accessory after its replacement arrived.
    placement: Cell<Option<&'static str>>,
}

define_class!(
    #[unsafe(super(UIView, UIResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = AccessoryIvars]
    struct NshTabAccessoryView;

    impl NshTabAccessoryView {
        #[unsafe(method(layoutSubviews))]
        fn layout_subviews(&self) {
            // SAFETY: calling the superclass implementation.
            let _: () = unsafe { msg_send![super(self), layoutSubviews] };
            if self.ivars().placement.get().is_none() { return; }
            let bounds = self.bounds();
            for view in self.subviews().iter() {
                if view.frame() != bounds {
                    view.setFrame(bounds);
                }
            }
            let last = self.ivars().size.get();
            let CGSize { width, height } = bounds.size;
            if (width - last.width).abs() > 0.5 || (height - last.height).abs() > 0.5 {
                self.ivars().size.set(bounds.size);
                self.ivars().context.emit("accessoryLayout", json!({ "width": width, "height": height }));
            }
        }

        #[unsafe(method(didMoveToWindow))]
        fn did_move(&self) {
            // SAFETY: calling the superclass implementation.
            let _: () = unsafe { msg_send![super(self), didMoveToWindow] };
            self.read_placement();
        }

        #[unsafe(method(traitCollectionDidChange:))]
        fn traits_changed(&self, previous: Option<&UITraitCollection>) {
            // SAFETY: calling the superclass implementation.
            let _: () = unsafe { msg_send![super(self), traitCollectionDidChange: previous] };
            self.read_placement();
        }

        #[unsafe(method(nshPlacementChanged))]
        fn placement_changed(&self) {
            self.read_placement();
        }
    }
);

impl NshTabAccessoryView {
    fn new(mtm: MainThreadMarker, context: ComponentContext) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(AccessoryIvars {
            context,
            size: Cell::new(CGSize::new(0.0, 0.0)),
            placement: Cell::new(Some("none")),
        });
        // SAFETY: UIView's designated initializer.
        let view: Retained<Self> = unsafe { msg_send![super(this), initWithFrame: CGRect::ZERO] };
        view.setBackgroundColor(Some(&UIColor::clearColor()));
        if let Some(environment) = AnyClass::get(c"UITraitTabAccessoryEnvironment")
            && view.respondsToSelector(sel!(registerForTraitChanges:withTarget:action:))
        {
            let traits = NSArray::from_slice(&[environment]);
            // SAFETY: the iOS 26 class is a trait definition; the registered
            // action takes zero arguments and lives on the observing view.
            let _: *mut AnyObject = unsafe {
                msg_send![&*view,
                    registerForTraitChanges: &*traits, withTarget: &*view, action: sel!(nshPlacementChanged)
                ]
            };
        }
        view
    }

    fn read_placement(&self) {
        let Some(environment) = AnyClass::get(c"UITraitTabAccessoryEnvironment") else {
            return;
        };
        // SAFETY: this NSInteger trait and its reader are available together.
        let value: isize =
            unsafe { msg_send![&*self.traitCollection(), valueForNSIntegerTrait: environment] };
        self.report_placement(match value {
            2 => "regular",
            3 => "inline",
            _ => "none",
        });
    }

    fn report_placement(&self, placement: &'static str) {
        let state = &self.ivars().placement;
        if state.get().is_some() && state.replace(Some(placement)) != Some(placement) {
            self.ivars()
                .context
                .emit("accessoryPlacement", json!(placement));
        }
    }
}

pub(crate) struct TabHost {
    pub(crate) holder: Retained<UIView>,
    pub(crate) stacks: Vec<NodeId>,
    controller: Retained<TabController>,
    items: Rc<TabItems>,
    items_changed: bool,
    selection: Option<usize>,
    wants_accessory: bool,
    size: CGSize,
}

impl TabHost {
    pub(crate) fn new(
        mtm: MainThreadMarker,
        id: NodeId,
        mounter: SharedMounter,
        context: ComponentContext,
    ) -> Self {
        let this = TabController::alloc(mtm).set_ivars(TabIvars {
            id,
            mounter,
            context,
            applying: Cell::new(false),
            tab_bar_hidden: Cell::new(false),
            accessory: RefCell::new(None),
        });
        // SAFETY: UIViewController's designated initializer, without a nib.
        let controller: Retained<TabController> = unsafe {
            msg_send![super(this), initWithNibName: Option::<&NSString>::None, bundle: Option::<&NSObject>::None]
        };
        controller.setDelegate(Some(ProtocolObject::from_ref(&*controller)));
        let holder = UIView::new(mtm);
        let flexible = UIViewAutoresizing::FlexibleWidth | UIViewAutoresizing::FlexibleHeight;
        holder.setAutoresizingMask(flexible);
        if let Some(view) = controller.view() {
            view.setAutoresizingMask(flexible);
            view.setFrame(holder.bounds());
            holder.addSubview(&view);
        }
        Self {
            holder,
            controller,
            stacks: Vec::new(),
            items: Rc::default(),
            items_changed: false,
            selection: None,
            wants_accessory: false,
            size: CGSize::new(0.0, 0.0),
        }
    }

    pub(crate) fn contain(&self) {
        if self.controller.parentViewController().is_some() || self.holder.window().is_none() {
            return;
        }
        if let Some(parent) = controller_of(&self.holder) {
            parent.addChildViewController(&self.controller);
            self.controller.didMoveToParentViewController(Some(&parent));
        }
    }

    pub(crate) fn set_prop(&mut self, name: &str, value: Option<&JsonValue>) {
        let tabs = &self.controller;
        match name.strip_prefix('$').unwrap_or(name) {
            "items" => {
                self.items.rebuild(&tabs.tabBar(), value, false);
                self.items_changed = true;
            }
            "tint" => set_tint(&tabs.tabBar(), value),
            "selectedIndex" => {
                self.selection = Some(value.and_then(JsonValue::as_u64).unwrap_or(0) as usize)
            }
            "accessory" => self.wants_accessory = value.and_then(JsonValue::as_bool) == Some(true),
            "tabBarHidden" => tabs.set_bar_hidden(value.and_then(JsonValue::as_bool) == Some(true)),
            "minimizeBehavior" if tabs.respondsToSelector(sel!(setTabBarMinimizeBehavior:)) => {
                let behavior: isize = match value.and_then(JsonValue::as_str) {
                    Some("never") => 1,
                    Some("onScrollDown") => 2,
                    Some("onScrollUp") => 3,
                    _ => 0,
                };
                // SAFETY: checked the iOS 26 setter; UITabBarMinimizeBehavior is NSInteger.
                let _: () = unsafe { msg_send![&**tabs, setTabBarMinimizeBehavior: behavior] };
            }
            _ => {}
        }
    }

    pub(crate) fn set_stacks(&mut self, controllers: &[Retained<UIViewController>]) {
        if self.native_accessory().is_none() {
            self.controller.clear_classic_insets();
        }
        let controllers = NSArray::from_retained_slice(controllers);
        self.apply_items(&controllers);
        let tabs = &self.controller;
        tabs.ivars().applying.set(true);
        tabs.setViewControllers(Some(&controllers));
        tabs.ivars().applying.set(false);
        tabs.sync_accessory(false);
    }

    fn apply_items(&mut self, controllers: &NSArray<UIViewController>) {
        for (controller, item) in controllers.iter().zip(self.items.values.borrow().iter()) {
            // SAFETY: an actual, non-null item on the main thread.
            unsafe { controller.setTabBarItem(Some(item)) };
        }
        self.items_changed = false;
    }

    pub(crate) fn sync_props(&mut self) {
        if !self.wants_accessory {
            self.remove_accessory(true);
        }
        if self.items_changed
            && let Some(controllers) = self.controller.viewControllers()
        {
            self.apply_items(&controllers);
        }
        if let Some(index) = self.selection.filter(|&index| index < self.stacks.len()) {
            self.selection = None;
            if self.controller.selectedIndex() != index {
                self.controller.ivars().applying.set(true);
                self.controller.setSelectedIndex(index);
                self.controller.ivars().applying.set(false);
                self.controller.sync_accessory(false);
            }
        }
    }

    fn native_accessory(&self) -> Option<&'static AnyClass> {
        AnyClass::get(c"UITabAccessory").filter(|_| {
            self.controller
                .respondsToSelector(sel!(setBottomAccessory:animated:))
        })
    }

    pub(crate) fn needs_accessory(&self) -> bool {
        self.wants_accessory && self.controller.ivars().accessory.borrow().is_none()
    }

    pub(crate) fn sync_accessory(&mut self, wrapper: &UIView) {
        if !self.wants_accessory {
            return;
        }
        let Some(content) = wrapper.subviews().firstObject() else {
            return;
        };
        // The layout wrapper has alpha zero. Zoom resolves its source through
        // the visible UIKit ancestry, so move only the slot's content.
        let mount = |view: &NshTabAccessoryView| {
            content.setAlpha(1.0);
            content.setFrame(view.bounds());
            view.addSubview(&content);
            view.setNeedsLayout();
        };
        if let Some(accessory) = self.controller.ivars().accessory.borrow().clone() {
            mount(accessory.view());
            return;
        }
        let view = NshTabAccessoryView::new(
            self.controller.mtm(),
            self.controller.ivars().context.clone(),
        );
        mount(&view);
        let mounted = if let Some(class) = self.native_accessory() {
            // SAFETY: dynamically found UITabAccessory, initialized with its content view.
            let accessory: Retained<AnyObject> = unsafe {
                let alloc: Allocated<AnyObject> = msg_send![class, alloc];
                msg_send![alloc, initWithContentView: &*view]
            };
            Accessory::Native {
                item: accessory,
                view,
            }
        } else {
            self.controller
                .view()
                .expect("loaded tab controller")
                .addSubview(&view);
            view.report_placement("regular");
            Accessory::Classic(view)
        };
        self.controller.ivars().accessory.replace(Some(mounted));
        self.controller
            .sync_accessory(self.native_accessory().is_some());
    }

    fn remove_accessory(&mut self, animated: bool) {
        let Some(accessory) = self.controller.ivars().accessory.take() else {
            return;
        };
        let view = accessory.view();
        match &accessory {
            Accessory::Native { .. } => self.controller.set_bottom_accessory(None, animated),
            Accessory::Classic(_) => {
                view.removeFromSuperview();
                self.controller.set_classic_inset(0.0);
            }
        }
        view.report_placement("none");
        view.ivars().placement.set(None);
    }

    pub(crate) fn report_sizes(&mut self) {
        let Some(root) = self.controller.viewIfLoaded() else {
            return;
        };
        let size = root.bounds().size;
        if size != self.size && size.width > 0.0 && size.height > 0.0 {
            self.size = size;
            self.controller.ivars().context.emit(
                "layout",
                json!({ "width": size.width, "height": size.height }),
            );
        }
        let mounted = self.controller.ivars().accessory.borrow().clone();
        if !self
            .controller
            .respondsToSelector(sel!(setTabBarHidden:animated:))
            && (self.controller.ivars().tab_bar_hidden.get() || mounted.is_none())
        {
            self.controller.set_classic_inset(0.0);
        }
        if let Some(Accessory::Classic(view)) = mounted {
            let bar = self.controller.tabBar();
            let frame = bar.convertRect_toView(bar.bounds(), Some(&root));
            let safe = root.safeAreaInsets();
            // On iPadOS the tab bar can be at the top, or replaced by a sidebar.
            let top = if !bar.isHidden()
                && bar.superview().is_some()
                && frame.size.height > 0.0
                && frame.origin.y >= size.height / 2.0
                && frame.origin.y < size.height
            {
                frame.origin.y
            } else {
                size.height - safe.bottom
            };
            let left = safe.left + 16.0;
            let frame = CGRect::new(
                CGPoint::new(left, top - CLASSIC_CLEARANCE),
                CGSize::new(
                    (size.width - left - safe.right - 16.0).max(0.0),
                    CLASSIC_HEIGHT,
                ),
            );
            if view.frame() != frame {
                view.setFrame(frame);
            }
            let accessory: &UIView = &view;
            if root
                .subviews()
                .lastObject()
                .is_some_and(|last| !std::ptr::eq(&*last, accessory))
            {
                root.bringSubviewToFront(&view);
            }
            if view.alpha() > 0.0 {
                self.controller.set_classic_inset(CLASSIC_CLEARANCE);
            }
        }
    }

    pub(crate) fn release(&mut self) {
        self.remove_accessory(false);
        if self.controller.ivars().tab_bar_hidden.get() && self.native_accessory().is_none() {
            self.controller.clear_classic_insets();
        }
        let tabs = &self.controller;
        tabs.setDelegate(None);
        tabs.setViewControllers(None);
        tabs.willMoveToParentViewController(None);
        if let Some(view) = tabs.viewIfLoaded() {
            view.removeFromSuperview();
        }
        tabs.removeFromParentViewController();
    }
}

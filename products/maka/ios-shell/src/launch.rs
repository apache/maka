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

use std::{cell::Cell, rc::Rc};

use nsh_platform_ios::{Components, NativeComponent};
use objc2::{MainThreadMarker, MainThreadOnly, rc::Retained};
use objc2_foundation::ns_string;
use objc2_ui_kit::{
    UIApplication, UIImage, UIImageView, UIView, UIViewAutoresizing, UIViewContentMode,
    UIWindowScene,
};

struct LaunchMark(Retained<UIImageView>);

impl NativeComponent for LaunchMark {
    fn view(&self) -> &UIView {
        &self.0
    }

    fn set_prop(&mut self, _: &str, _: Option<&serde_json::Value>) {}
}

pub(crate) fn register(components: &Components) {
    let mtm = MainThreadMarker::new().expect("NSH creates the iOS surface on main");
    let image = UIImage::imageNamed(ns_string!("LaunchMark"));
    let mark = UIImageView::initWithImage(UIImageView::alloc(mtm), image.as_deref());
    mark.setContentMode(UIViewContentMode::Center);

    // NSH installs its window before creating AppView, but mounts JS asynchronously.
    // UIKit reparents this same view into the first frame when NSH attaches it.
    if let Some(root) = UIApplication::sharedApplication(mtm)
        .connectedScenes()
        .iter()
        .find_map(|scene| {
            scene
                .downcast_ref::<UIWindowScene>()?
                .keyWindow()?
                .rootViewController()?
                .viewIfLoaded()
        })
    {
        mark.setFrame(root.bounds());
        mark.setAutoresizingMask(
            UIViewAutoresizing::FlexibleWidth | UIViewAutoresizing::FlexibleHeight,
        );
        root.addSubview(&mark);
    }

    let launch = Cell::new(Some(LaunchMark(mark)));
    components.register(
        "MakaLaunchMark",
        Rc::new(move |_| Box::new(launch.take().expect("one launch mark per app root"))),
    );
}

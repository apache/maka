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

use block2::{DynBlock, RcBlock};
use nsh_platform_ios::{Components, NativeComponent};
use objc2::rc::Retained;
use objc2::runtime::Bool;
use objc2_foundation::NSString;
use objc2_ui_kit::UIView;
use serde_json::{Value, json};
use std::rc::Rc;

unsafe extern "C" {
    fn maka_catalog_search_new(changed: &DynBlock<dyn Fn(*const NSString, Bool)>) -> *mut UIView;
    fn maka_catalog_search_set(view: &UIView, name: &NSString, value: &NSString);
    fn maka_catalog_search_focus(view: &UIView);
    fn maka_catalog_search_detach(view: &UIView);
}

pub(crate) fn register(components: &Components) {
    components.register(
        "MakaCatalogSearch",
        Rc::new(|context| {
            let changed = RcBlock::new(move |query: *const NSString, composing: Bool| {
                // SAFETY: UIKit passes a non-null string borrowed for this synchronous callback.
                let query = unsafe { &*query };
                context.emit(
                    "query",
                    json!({"value": query.to_string(), "composing": composing.as_bool()}),
                );
            });
            // SAFETY: NSH creates components on main. UIKit copies the block and
            // returns a retained view, transferring its ownership to this component.
            let view = unsafe { Retained::from_raw(maka_catalog_search_new(&changed)) }.unwrap();
            Box::new(CatalogSearch(view))
        }),
    );
}

struct CatalogSearch(Retained<UIView>);

impl NativeComponent for CatalogSearch {
    fn view(&self) -> &UIView {
        &self.0
    }

    fn set_prop(&mut self, name: &str, value: Option<&Value>) {
        if !matches!(name, "initialQuery" | "placeholder") {
            return;
        }
        let Some(value) = value.and_then(Value::as_str) else {
            return;
        };
        // SAFETY: The component owns the view; the setter copies both strings as needed.
        unsafe {
            maka_catalog_search_set(
                &self.0,
                &NSString::from_str(name),
                &NSString::from_str(value),
            );
        }
    }

    fn command(&mut self, name: &str, _: &Value) {
        if name == "focusSearch" {
            // SAFETY: NSH dispatches commands on main while the component owns the view.
            unsafe { maka_catalog_search_focus(&self.0) }
        } else if name == "detach" {
            // SAFETY: NSH dispatches commands on main while the component owns the view.
            unsafe { maka_catalog_search_detach(&self.0) }
        }
    }
}

impl Drop for CatalogSearch {
    fn drop(&mut self) {
        // SAFETY: NSH drops the component on main before releasing its retained view.
        unsafe { maka_catalog_search_detach(&self.0) }
    }
}

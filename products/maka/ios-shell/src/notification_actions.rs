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

use std::num::NonZeroU32;

use nsh_platform_apple::notifications::{LocalNotifications, set_local_notifications};
use objc2::{class, msg_send, rc::Retained, runtime::AnyObject};
use objc2_foundation::{NSArray, NSString};

const CATEGORY: &str = "maka.request";
const VIEW: &str = "maka.view";
const REMIND: &str = "maka.remind";

pub(crate) fn install() {
    set_local_notifications(LocalNotifications {
        options: |id| {
            if !id.starts_with("maka:approvals:") && !id.starts_with("maka:questions:") {
                return None;
            }
            let delay = if id.split(':').nth(5) == Some("later") {
                NonZeroU32::new(600)
            } else {
                None
            };
            Some((CATEGORY, delay))
        },
        action: |id, action| match action {
            VIEW => Some(format!("{id}:action:view")),
            REMIND => Some(format!("{id}:action:remind")),
            _ => None,
        },
    });
}

pub(crate) fn register(view: &str, remind: &str) {
    // Both actions unlock and foreground the app for a fresh Host read.
    const AUTHENTICATION_REQUIRED: usize = 1;
    const FOREGROUND: usize = 1 << 2;
    // SAFETY: UserNotifications is linked on iOS. These documented factories
    // and the thread-safe center retain the objects they need after this call.
    objc2::rc::autoreleasepool(|_| unsafe {
        let action = |id: &str, title: &str| -> Retained<AnyObject> {
            msg_send![class!(UNNotificationAction),
                actionWithIdentifier: &*NSString::from_str(id),
                title: &*NSString::from_str(title),
                options: (AUTHENTICATION_REQUIRED | FOREGROUND)]
        };
        let actions = NSArray::from_retained_slice(&[action(VIEW, view), action(REMIND, remind)]);
        let intents = NSArray::<NSString>::new();
        let category: Retained<AnyObject> = msg_send![class!(UNNotificationCategory),
            categoryWithIdentifier: &*NSString::from_str(CATEGORY),
            actions: &*actions, intentIdentifiers: &*intents, options: 0usize];
        let categories: Retained<AnyObject> = msg_send![class!(NSSet), setWithObject: &*category];
        let center: Retained<AnyObject> =
            msg_send![class!(UNUserNotificationCenter), currentNotificationCenter];
        let () = msg_send![&*center, setNotificationCategories: &*categories];
    });
}

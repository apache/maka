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

use super::*;
use block2::{DynBlock, RcBlock};
use dispatch2::DispatchQueue;
use nsh_platform_ios::{ApplicationEvent, on_application_event};
use std::cell::{OnceCell, RefCell};

thread_local! {
    static HOST: OnceCell<HostBridge> = const { OnceCell::new() };
    static JOB: RefCell<Option<CancellationToken>> = const { RefCell::new(None) };
}

unsafe extern "C" {
    fn maka_refresh_install(attach: &DynBlock<dyn Fn() -> i32>);
    fn maka_refresh_submit(eligible: bool);
    fn maka_refresh_finish(ticket: u64, success: bool);
}

pub(crate) fn install(host: HostChannel, support_dir: PathBuf, runtime: Handle) {
    on_application_event(move |event| {
        if !matches!(event, ApplicationEvent::Launched { .. }) {
            return;
        }
        let host = host.clone();
        let support_dir = support_dir.clone();
        let runtime = runtime.clone();
        let attach = RcBlock::new(move || {
            let result = runtime.block_on(HostBridge::attach(
                host.clone(),
                support_dir.clone(),
                runtime.clone(),
            ));
            let bridge = match result {
                Ok(bridge) => bridge,
                Err(cause) => {
                    nsh_platform_ios::set_ui_sets(crate::ui_sets(None));
                    host.handle("ios.bootstrap", move |call| call.reject(cause.clone()));
                    log::error!("iOS Host bridge unavailable at launch");
                    return 0;
                }
            };
            if let Ok(uri) = std::env::var("MAKA_IOS_PAIR_URI") {
                bridge.queue_onboarding_uri(uri);
            }
            nsh_platform_ios::set_ui_sets(crate::ui_sets(Some(&bridge)));
            super::super::preview::install(&bridge);
            HOST.with(|slot| assert!(slot.set(bridge).is_ok()));
            1
        });
        // SAFETY: UIKit launch runs once on main; ARC copies the block if
        // protected storage is unavailable until first unlock.
        unsafe { maka_refresh_install(&attach) };
    });
}

#[unsafe(no_mangle)]
extern "C" fn maka_refresh_schedule() {
    HOST.with(|slot| {
        let Some(host) = slot.get() else {
            // SAFETY: the registered launch handler is on main. Preserve the next
            // opportunity when a pending request woke us before first unlock.
            unsafe { maka_refresh_submit(true) };
            return;
        };
        let bridge = host.bridge.clone();
        host.bridge.runtime.spawn(async move {
            let eligible = bridge.state.lock().await.refresh_target().is_some();
            // SAFETY: the scheduler is registered and only accessed on main.
            DispatchQueue::main().exec_async(move || unsafe { maka_refresh_submit(eligible) });
        });
    });
}

#[unsafe(no_mangle)]
extern "C" fn maka_refresh_start(ticket: u64) {
    HOST.with(|slot| {
        let Some(host) = slot.get() else {
            // SAFETY: the launch handler owns this ticket on main.
            unsafe { maka_refresh_finish(ticket, false) };
            return;
        };
        let bridge = host.bridge.clone();
        let cancel = CancellationToken::new();
        JOB.replace(Some(cancel.clone()));
        host.bridge.runtime.spawn(async move {
            let success = matches!(
                tokio::time::timeout(
                    Duration::from_secs(20),
                    cancel.run_until_cancelled(bridge.refresh_head(&cancel))
                )
                .await,
                Ok(Some(Ok(())))
            );
            // SAFETY: completion checks the ticket on main, including after expiration.
            DispatchQueue::main()
                .exec_async(move || unsafe { maka_refresh_finish(ticket, success) });
        });
    });
}

#[unsafe(no_mangle)]
extern "C" fn maka_refresh_cancel() {
    if let Some(job) = JOB.take() {
        job.cancel();
    }
}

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

use super::{error, file_url, presenter};
use block2::RcBlock;
use dispatch2::{DispatchQueue, MainThreadBound};
use nsh_core::element::JsError;
use objc2::{
    DefinedClass, MainThreadMarker, MainThreadOnly, class, define_class, msg_send,
    rc::{Retained, Weak},
    runtime::{AnyObject, ProtocolObject},
};
use objc2_foundation::{NSObject, NSObjectProtocol, NSURL};
use objc2_ui_kit::{
    UIViewController, UIViewControllerTransitionCoordinator,
    UIViewControllerTransitionCoordinatorContext,
};
use std::{cell::Cell, path::Path, ptr::NonNull};
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;

#[link(name = "QuickLook", kind = "framework")]
unsafe extern "C" {}

struct Item {
    url: Retained<NSURL>,
    closed: Cell<Option<oneshot::Sender<()>>>,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[name = "MakaDocumentPreviewSource"]
    #[thread_kind = MainThreadOnly]
    #[ivars = Item]
    struct Source;

    // SAFETY: NSObject implements the inherited protocol methods.
    unsafe impl NSObjectProtocol for Source {}

    impl Source {
        #[unsafe(method(numberOfPreviewItemsInPreviewController:))]
        fn count(&self, _: &UIViewController) -> isize {
            1
        }

        #[unsafe(method_id(previewController:previewItemAtIndex:))]
        fn item(&self, _: &UIViewController, _: isize) -> Retained<NSURL> {
            self.ivars().url.clone()
        }

        #[unsafe(method(previewController:shouldOpenURL:forPreviewItem:))]
        fn open_link(&self, _: &UIViewController, _: &NSURL, _: &AnyObject) -> bool {
            false
        }

        #[unsafe(method(previewControllerDidDismiss:))]
        fn closed(&self, _: &UIViewController) {
            self.finish();
        }

        #[unsafe(method(presentationControllerDidDismiss:))]
        fn dismissed(&self, _: &AnyObject) {
            self.finish();
        }
    }
);

impl Source {
    fn finish(&self) {
        if let Some(done) = self.ivars().closed.take() {
            let _ = done.send(());
        }
    }
}

struct Presentation {
    controller: Retained<UIViewController>,
    source: Retained<Source>,
}

impl Presentation {
    fn dismiss(&self) {
        if self.controller.isBeingDismissed()
            && let Some(coordinator) = self.controller.transitionCoordinator()
        {
            let controller = Weak::from_retained(&self.controller);
            let source = self.source.clone();
            let done = RcBlock::new(
                move |context: NonNull<
                    ProtocolObject<dyn UIViewControllerTransitionCoordinatorContext>,
                >| {
                    // SAFETY: UIKit supplies a live context for this callback.
                    if unsafe { context.as_ref() }.isCancelled() {
                        if let Some(controller) = controller.load() {
                            let mtm = MainThreadMarker::new().expect("main queue");
                            let pending = MainThreadBound::new(
                                Presentation {
                                    controller,
                                    source: source.clone(),
                                },
                                mtm,
                            );
                            DispatchQueue::main().exec_async(move || {
                                pending
                                    .get(MainThreadMarker::new().expect("main queue"))
                                    .dismiss();
                            });
                        } else {
                            source.finish();
                        }
                    } else {
                        source.finish();
                    }
                },
            );
            if coordinator.animateAlongsideTransition_completion(None, Some(&done)) {
                return;
            }
        }
        let Some(parent) = self.controller.presentingViewController() else {
            self.source.finish();
            return;
        };
        let source = self.source.clone();
        let done = RcBlock::new(move || source.finish());
        parent.dismissViewControllerAnimated_completion(false, Some(&done));
    }
}

fn present(
    mtm: MainThreadMarker,
    path: &Path,
    closed: oneshot::Sender<()>,
    shown: oneshot::Sender<()>,
) -> Result<MainThreadBound<Presentation>, JsError> {
    let top = presenter(mtm)?;
    let url = file_url(path);
    let class = class!(QLPreviewController);
    // SAFETY: NSURL conforms to QLPreviewItem; this class is a UIViewController subclass.
    let controller: Retained<UIViewController> = unsafe {
        let supported: bool = msg_send![class, canPreviewItem: &*url];
        if !supported {
            return Err(error("Unsupported Quick Look document"));
        }
        msg_send![class, new]
    };
    let source = Source::alloc(mtm).set_ivars(Item {
        url,
        closed: Cell::new(Some(closed)),
    });
    // SAFETY: Source implements the required Quick Look selectors and lives through dismissal.
    let source = unsafe {
        let source: Retained<Source> = msg_send![super(source), init];
        let _: () = msg_send![&controller, setDelegate: &*source];
        let _: () = msg_send![&controller, setDataSource: &*source];
        if let Some(sheet) = controller.presentationController() {
            let _: () = msg_send![&sheet, setDelegate: &*source];
        }
        source
    };
    // UIKit may attach the presenter asynchronously. A rejected presentation drops
    // its completion without calling it, closing the channel instead.
    let shown = Cell::new(Some(shown));
    let completion = RcBlock::new(move || {
        if let Some(done) = shown.take() {
            let _ = done.send(());
        }
    });
    top.presentViewController_animated_completion(&controller, true, Some(&completion));
    Ok(MainThreadBound::new(
        Presentation { controller, source },
        mtm,
    ))
}

pub(in crate::media) async fn show(path: &Path, cancel: CancellationToken) -> Result<(), JsError> {
    let (tx, rx) = oneshot::channel();
    let (shown, presented) = oneshot::channel();
    let (closed, mut dismissed) = oneshot::channel();
    let path = path.to_owned();
    let pending = cancel.clone();
    DispatchQueue::main().exec_async(move || {
        if tx.is_closed() {
            return;
        }
        if pending.is_cancelled() {
            let _ = tx.send(Ok(None));
        } else {
            let mtm = MainThreadMarker::new().expect("main queue");
            let _ = tx.send(present(mtm, &path, closed, shown).map(Some));
        }
    });
    let Some(presentation) = rx.await.map_err(error)?? else {
        return Ok(());
    };
    // Even on cancellation, wait for UIKit to accept dismissal before releasing the file.
    presented
        .await
        .map_err(|_| error("Could not present Quick Look"))?;
    // Keep the weak UIKit data source and the staged file alive until either
    // UIKit's delegate or our programmatic dismissal signals completion.
    let presentation = std::sync::Arc::new(presentation);
    let result = match cancel.run_until_cancelled(&mut dismissed).await {
        Some(result) => result,
        None => {
            let pending = presentation.clone();
            DispatchQueue::main().exec_async(move || {
                pending
                    .get(MainThreadMarker::new().expect("main queue"))
                    .dismiss();
            });
            dismissed.await
        }
    };
    let (released, release) = oneshot::channel();
    DispatchQueue::main().exec_async(move || {
        drop(presentation);
        let _ = released.send(());
    });
    release.await.map_err(error)?;
    result.map_err(error)
}

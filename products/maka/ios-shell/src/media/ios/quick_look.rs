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
use std::{cell::Cell, fs::File, path::Path, ptr::NonNull};
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;

#[link(name = "QuickLook", kind = "framework")]
unsafe extern "C" {}

type EditedCopy = Result<Option<File>, JsError>;

struct Item {
    url: Retained<NSURL>,
    editable: bool,
    saved: Cell<EditedCopy>,
    closed: Cell<Option<oneshot::Sender<EditedCopy>>>,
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

        #[unsafe(method(previewController:editingModeForPreviewItem:))]
        fn editing_mode(&self, _: &UIViewController, _: &AnyObject) -> isize {
            // QLPreviewItemEditingModeCreateCopy; never update the input.
            if self.ivars().editable { 2 } else { 0 }
        }

        #[unsafe(method(previewController:didSaveEditedCopyOfPreviewItem:atURL:))]
        fn saved(&self, _: &UIViewController, _: &AnyObject, url: &NSURL) {
            // Quick Look owns the temporary URL. Pin only the latest file before
            // returning; the worker can read it even after UIKit unlinks it.
            let result = url.path().ok_or_else(|| error("Missing Markup image"))
                .and_then(|path| File::open(path.to_string()).map_err(error));
            self.ivars().saved.set(result.map(Some));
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
            let _ = done.send(self.ivars().saved.replace(Ok(None)));
        }
    }
}

struct Presentation {
    controller: Retained<UIViewController>,
    source: Retained<Source>,
}

impl Presentation {
    fn dismiss(&self) {
        if self.controller.isBeingPresented() {
            // The presentation completion will dismiss it.
            return;
        }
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
    editable: bool,
    closed: oneshot::Sender<EditedCopy>,
    cancel: CancellationToken,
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
        editable,
        saved: Cell::new(Ok(None)),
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
    let weak = Weak::from_retained(&controller);
    let shown_source = source.clone();
    let shown = RcBlock::new(move || {
        if cancel.is_cancelled()
            && let Some(controller) = weak.load()
        {
            Presentation {
                controller,
                source: shown_source.clone(),
            }
            .dismiss();
        }
    });
    top.presentViewController_animated_completion(&controller, true, Some(&shown));
    if controller.presentingViewController().is_none() {
        return Err(error("Could not present Quick Look"));
    }
    Ok(MainThreadBound::new(
        Presentation { controller, source },
        mtm,
    ))
}

pub(in crate::media) async fn show(
    path: &Path,
    editable: bool,
    cancel: CancellationToken,
) -> EditedCopy {
    let (tx, rx) = oneshot::channel();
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
            let _ = tx.send(present(mtm, &path, editable, closed, pending).map(Some));
        }
    });
    let Some(presentation) = rx.await.map_err(error)?? else {
        return Ok(None);
    };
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
    result.map_err(error)?
}

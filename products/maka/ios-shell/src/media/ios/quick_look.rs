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

use super::{error, file_url, root_presenter};
use block2::RcBlock;
use dispatch2::{DispatchQueue, MainThreadBound};
use maka_mobile_core::media::{DocumentGallery, StagedFile};
use nsh_core::element::{JsError, blocking};
use objc2::{
    DefinedClass, MainThreadMarker, MainThreadOnly, class, define_class, msg_send,
    rc::{Retained, Weak},
    runtime::{AnyObject, ProtocolObject},
};
use objc2_foundation::{NSObject, NSObjectProtocol, NSString, NSURL};
use objc2_ui_kit::{
    UIViewController, UIViewControllerTransitionCoordinator,
    UIViewControllerTransitionCoordinatorContext,
};
use std::{
    cell::{Cell, RefCell},
    collections::{BTreeMap, VecDeque},
    ffi::c_void,
    fs::File,
    path::Path,
    ptr::NonNull,
    sync::Arc,
};
use tokio::{
    sync::{oneshot, watch},
    time::{Duration, Instant, sleep_until},
};
use tokio_util::sync::CancellationToken;

#[link(name = "QuickLook", kind = "framework")]
unsafe extern "C" {}

type EditedCopy = Result<Option<File>, JsError>;

struct Items {
    loading: Option<Retained<NSURL>>,
    count: u32,
    selected: watch::Sender<u32>,
    urls: RefCell<BTreeMap<u32, Retained<NSURL>>>,
    editable: bool,
    saved: Cell<EditedCopy>,
    closed: Cell<Option<oneshot::Sender<EditedCopy>>>,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[name = "MakaDocumentPreviewSource"]
    #[thread_kind = MainThreadOnly]
    #[ivars = Items]
    struct Source;

    // SAFETY: NSObject implements the inherited protocol methods.
    unsafe impl NSObjectProtocol for Source {}

    impl Source {
        #[unsafe(method(numberOfPreviewItemsInPreviewController:))]
        fn count(&self, _: &UIViewController) -> isize {
            self.ivars().count as isize
        }

        #[unsafe(method_id(previewController:previewItemAtIndex:))]
        fn item(&self, _: &UIViewController, index: isize) -> Retained<NSObject> {
            // Quick Look requests thumbnails eagerly and treats a nil URL as a format error.
            let items = self.ivars();
            items.urls.borrow().get(&(index as u32))
                .or(items.loading.as_ref())
                .expect("a single preview always has its URL")
                .clone().into_super()
        }

        #[unsafe(method(observeValueForKeyPath:ofObject:change:context:))]
        fn changed(&self, _: &NSString, controller: &UIViewController, _: &AnyObject, _: *mut c_void) {
            // SAFETY: Only our QLPreviewController registers this observer.
            let index: isize = unsafe { msg_send![controller, currentPreviewItemIndex] };
            if (0..self.ivars().count as isize).contains(&index) {
                self.ivars().selected.send_replace(index as u32);
            }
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
    top: &UIViewController,
    path: &Path,
    editable: bool,
    gallery: Option<(u32, std::path::PathBuf)>,
    selected: watch::Sender<u32>,
    closed: oneshot::Sender<EditedCopy>,
    shown: oneshot::Sender<()>,
) -> Result<MainThreadBound<Presentation>, JsError> {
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
    let index = *selected.borrow();
    let count = gallery.as_ref().map_or(1, |(count, _)| *count);
    let source = Source::alloc(mtm).set_ivars(Items {
        count,
        loading: gallery.map(|(_, path)| file_url(&path)),
        selected,
        urls: RefCell::new(BTreeMap::from([(index, url)])),
        editable,
        saved: Cell::new(Ok(None)),
        closed: Cell::new(Some(closed)),
    });
    // SAFETY: Source implements the required Quick Look selectors and lives through dismissal.
    let source = unsafe {
        let source: Retained<Source> = msg_send![super(source), init];
        let _: () = msg_send![&controller, setDelegate: &*source];
        let _: () = msg_send![&controller, setDataSource: &*source];
        let _: () = msg_send![&controller, setCurrentPreviewItemIndex: index as isize];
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
    if count > 1 {
        let key = NSString::from_str("currentPreviewItemIndex");
        // SAFETY: Source implements the KVO callback and release removes it before either object drops.
        unsafe {
            let _: () = msg_send![&controller, addObserver: &*source, forKeyPath: &*key, options: 0usize, context: std::ptr::null_mut::<c_void>()];
        }
    }
    Ok(MainThreadBound::new(
        Presentation { controller, source },
        mtm,
    ))
}

enum Start {
    Presented(MainThreadBound<Presentation>),
    Waiting {
        transition: oneshot::Receiver<()>,
        closed: oneshot::Sender<EditedCopy>,
        shown: oneshot::Sender<()>,
    },
    Cancelled,
}

fn start(
    mtm: MainThreadMarker,
    path: &Path,
    editable: bool,
    gallery: Option<(u32, std::path::PathBuf)>,
    selected: watch::Sender<u32>,
    closed: oneshot::Sender<EditedCopy>,
    shown: oneshot::Sender<()>,
) -> Result<Start, JsError> {
    let mut top = root_presenter(mtm)?;
    while let Some(next) = top.presentedViewController() {
        top = next;
        if top.isBeingDismissed() || top.isBeingPresented() {
            break;
        }
    }
    if top.isBeingDismissed() || top.isBeingPresented() {
        let coordinator = top
            .transitionCoordinator()
            .ok_or_else(|| error("Presentation in transition"))?;
        let (done, transition) = oneshot::channel();
        let done = Cell::new(Some(done));
        let completion = RcBlock::new(
            move |_: NonNull<ProtocolObject<dyn UIViewControllerTransitionCoordinatorContext>>| {
                if let Some(done) = done.take() {
                    let _ = done.send(());
                }
            },
        );
        if !coordinator.animateAlongsideTransition_completion(None, Some(&completion)) {
            return Err(error("Could not observe presentation transition"));
        }
        return Ok(Start::Waiting {
            transition,
            closed,
            shown,
        });
    }
    present(mtm, &top, path, editable, gallery, selected, closed, shown).map(Start::Presented)
}

pub(crate) async fn stage_document(
    name: String,
    blob: nsh_core::ImageData,
) -> Result<StagedFile, JsError> {
    if !(1..=32 * 1024 * 1024).contains(&blob.bytes().len()) {
        return Err(error("Invalid document size"));
    }
    StagedFile::write(name, blob).await
}

pub(crate) async fn show(
    path: &Path,
    editable: bool,
    cancel: CancellationToken,
    mut gallery: Option<(
        &mut DocumentGallery,
        &mut VecDeque<(u32, StagedFile)>,
        &Path,
    )>,
) -> EditedCopy {
    let (mut shown, presented) = oneshot::channel();
    let (mut closed, mut dismissed) = oneshot::channel();
    let (selected, mut selection) = watch::channel(gallery.as_ref().map_or(0, |(g, ..)| g.index));

    let presentation = loop {
        let (tx, rx) = oneshot::channel();
        let path = path.to_owned();
        let pages = gallery
            .as_ref()
            .map(|(g, _, loading)| (g.count, loading.to_path_buf()));
        let pending = cancel.clone();
        let selected = selected.clone();
        DispatchQueue::main().exec_async(move || {
            if tx.is_closed() {
                return;
            }
            if pending.is_cancelled() {
                let _ = tx.send(Ok(Start::Cancelled));
            } else {
                let mtm = MainThreadMarker::new().expect("main queue");
                let _ = tx.send(start(mtm, &path, editable, pages, selected, closed, shown));
            }
        });
        match rx.await.map_err(error)?? {
            Start::Cancelled => return Ok(None),
            Start::Presented(presentation) => break presentation,
            Start::Waiting {
                transition,
                closed: next_closed,
                shown: next_shown,
            } => {
                match cancel.run_until_cancelled(transition).await {
                    Some(result) => result.map_err(error)?,
                    None => return Ok(None),
                }
                closed = next_closed;
                shown = next_shown;
            }
        }
    };
    // Even on cancellation, wait for UIKit to accept dismissal before releasing the file.
    if presented.await.is_err() {
        release(Arc::new(presentation)).await?;
        if cancel.is_cancelled() {
            return Ok(None);
        }
        return Err(error("Could not present Quick Look"));
    }
    // Keep the weak UIKit data source and the staged file alive until either
    // UIKit's delegate or our programmatic dismissal signals completion.
    let presentation = Arc::new(presentation);
    let mut reload_after = Instant::now();
    let result = loop {
        tokio::select! {
            biased;
            result = &mut dismissed => break result,
            _ = cancel.cancelled() => {
                let pending = presentation.clone();
                DispatchQueue::main().exec_async(move || {
                    pending.get(MainThreadMarker::new().expect("main queue")).dismiss();
                });
                break dismissed.await;
            }
            changed = selection.changed(), if gallery.is_some() => {
                changed.expect("presentation owns the sender");
                let index = *selection.borrow_and_update();
                let (gallery, files, _) = gallery.as_ref().unwrap();
                let cached = files.iter().any(|(i, _)| *i == index);
                // Quick Look reports the index before the swipe settles. Reloading during
                // that transition can change the title but leave the old page visible.
                // Fetch immediately; only defer installation, never dismissal.
                reload_after = Instant::now() + Duration::from_millis(350);
                gallery.request.post((!cached).then_some(index));
            }
            Some(page) = async {
                if reload_after > Instant::now() {
                    sleep_until(reload_after).await;
                }
                gallery.as_mut().unwrap().0.pages.recv().await
            }, if gallery.is_some() => {
                let (_, files, _) = gallery.as_mut().unwrap();
                let result = install(&presentation, files, &selection, page.index, page.name, page.blob).await;
                let _ = page.done.send(result);
            }
        }
    };
    release(presentation).await?;
    result.map_err(error)?
}

async fn install(
    presentation: &Arc<MainThreadBound<Presentation>>,
    files: &mut VecDeque<(u32, StagedFile)>,
    selection: &watch::Receiver<u32>,
    index: u32,
    name: String,
    blob: nsh_core::ImageData,
) -> Result<(), JsError> {
    if index != *selection.borrow() || files.iter().any(|(i, _)| *i == index) {
        return Ok(());
    }
    let file = stage_document(name, blob).await?;
    let path = file.path().to_owned();
    // Keep at most three staged files. Never evict a page the user swiped back to during staging.
    let remove = (files.len() == 3).then(|| files[0].0);
    let pending = presentation.clone();
    let (tx, rx) = oneshot::channel();
    DispatchQueue::main().exec_async(move || {
        let preview = pending.get(MainThreadMarker::new().expect("main queue"));
        let items = preview.source.ivars();
        if index != *items.selected.borrow() {
            let _ = tx.send(false);
            return;
        }
        if let Some(i) = remove {
            items.urls.borrow_mut().remove(&i);
        }
        items.urls.borrow_mut().insert(index, file_url(&path));
        // SAFETY: The source is updated before Quick Look synchronously re-queries it.
        unsafe {
            let _: () = msg_send![&preview.controller, reloadData];
        }
        let _ = tx.send(true);
    });
    let retired = if rx.await.map_err(error)? {
        let old = remove.map(|_| files.pop_front().unwrap().1);
        files.push_back((index, file));
        old
    } else {
        Some(file)
    };
    if let Some(file) = retired {
        blocking(move || file.close())
            .await
            .map_err(error)?
            .map_err(error)?;
    }
    Ok(())
}

async fn release(presentation: Arc<MainThreadBound<Presentation>>) -> Result<(), JsError> {
    let (released, release) = oneshot::channel();
    DispatchQueue::main().exec_async(move || {
        let preview = presentation.get(MainThreadMarker::new().expect("main queue"));
        if preview.source.ivars().count > 1 {
            let key = NSString::from_str("currentPreviewItemIndex");
            // SAFETY: The same controller, source and key were registered in present.
            unsafe {
                let _: () = msg_send![&preview.controller, removeObserver: &*preview.source, forKeyPath: &*key];
            }
        }
        drop(presentation);
        let _ = released.send(());
    });
    release.await.map_err(error)
}

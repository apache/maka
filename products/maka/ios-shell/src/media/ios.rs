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

pub(crate) mod quick_look;

use block2::RcBlock;
use dispatch2::{DispatchQueue, DispatchRetained};
use maka_mobile_core::media::{
    MediaBlob, MediaLoaded as Loaded, MediaSelection as Selection, MediaSource as Source,
    StagedFile, UploadFile, check_size, error, exported_video,
};
use nsh_core::{element::JsError, geometry::DevicePixels, picker::PickRequest};
use objc2::{
    ClassType, DefinedClass, Encode, Encoding, MainThreadMarker, MainThreadOnly, RefEncode,
    define_class, msg_send,
    rc::{Allocated, Retained, autoreleasepool},
    runtime::{AnyClass, AnyObject, Bool, ProtocolObject},
};
use objc2_av_foundation::{
    AVAsset, AVAssetExportPresetMediumQuality, AVAssetExportSession, AVAssetExportSessionStatus,
    AVAssetImageGenerator, AVAuthorizationStatus, AVCaptureDevice, AVFileTypeMPEG4,
    AVMediaTypeVideo, AVMetadataItemFilter,
};
use objc2_core_foundation::{CGRect, CGSize};
use objc2_foundation::{
    NSArray, NSDictionary, NSError, NSItemProvider, NSObject, NSObjectProtocol, NSString, NSURL,
};
use objc2_ui_kit::{
    UIActivityType, UIActivityViewController, UIApplication, UIImage, UIImagePickerController,
    UIImagePickerControllerMediaURL, UIImagePickerControllerOriginalImage,
    UIImagePickerControllerSourceType, UISceneActivationState, UIViewController,
    UIViewControllerTransitionCoordinator, UIViewControllerTransitionCoordinatorContext,
    UIWindowScene,
};
use serde_json::json;
use std::{
    cell::RefCell,
    path::Path,
    ptr::NonNull,
    rc::Rc,
    sync::{Arc, Mutex, OnceLock, mpsc},
    time::Duration,
};
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;

#[link(name = "PhotosUI", kind = "framework")]
unsafe extern "C" {}

fn root_presenter(mtm: MainThreadMarker) -> Result<Retained<UIViewController>, JsError> {
    let app = UIApplication::sharedApplication(mtm);
    app.connectedScenes()
        .iter()
        .find_map(|scene| {
            if scene.activationState() != UISceneActivationState::ForegroundActive {
                return None;
            }
            scene
                .downcast_ref::<UIWindowScene>()?
                .keyWindow()?
                .rootViewController()
        })
        .ok_or_else(|| error("No active window"))
}

enum Presenter {
    Ready(Retained<UIViewController>),
    Dismissing {
        top: Retained<UIViewController>,
        leaving: Retained<UIViewController>,
    },
}

fn find_presenter(mtm: MainThreadMarker) -> Result<Presenter, JsError> {
    let mut top = root_presenter(mtm)?;
    while let Some(next) = top.presentedViewController() {
        if next.isBeingDismissed() {
            return Ok(Presenter::Dismissing { top, leaving: next });
        }
        top = next;
    }
    Ok(Presenter::Ready(top))
}

fn presenter(mtm: MainThreadMarker) -> Result<Retained<UIViewController>, JsError> {
    match find_presenter(mtm)? {
        Presenter::Ready(top) => Ok(top),
        Presenter::Dismissing { .. } => Err(error("Presentation in transition")),
    }
}

type PickReply = oneshot::Sender<Result<Vec<Selection>, JsError>>;

thread_local! {
    // Both picker delegates are weak. Keep just the presented picker’s delegate on main.
    static SHOWN: RefCell<Option<Retained<PickerDelegate>>> = const { RefCell::new(None) };
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = RefCell<Option<PickReply>>]
    struct PickerDelegate;

    // SAFETY: NSObject provides the inherited protocol methods.
    unsafe impl NSObjectProtocol for PickerDelegate {}

    impl PickerDelegate {
        #[unsafe(method(picker:didFinishPicking:))]
        fn photos(&self, picker: &UIViewController, results: &NSArray<AnyObject>) {
            let selections = results.iter().map(|result| {
                // SAFETY: the PHPicker delegate receives only PHPickerResult objects.
                let provider: Retained<NSItemProvider> = unsafe { msg_send![&result, itemProvider] };
                library_item(&provider)
            }).collect();
            self.finish(Some(picker), Ok(selections));
        }

        #[unsafe(method(imagePickerController:didFinishPickingMediaWithInfo:))]
        fn camera(&self, picker: &UIImagePickerController, info: &NSDictionary<NSString, AnyObject>) {
            self.finish(Some(picker), capture(info).map(|item| vec![item]));
        }

        #[unsafe(method(imagePickerControllerDidCancel:))]
        fn cancel(&self, picker: &UIImagePickerController) {
            self.finish(Some(picker), Ok(Vec::new()));
        }

        #[unsafe(method(presentationControllerDidDismiss:))]
        fn dismissed(&self, _: &AnyObject) {
            self.finish(None, Ok(Vec::new()));
        }
    }
);

impl PickerDelegate {
    fn finish(&self, picker: Option<&UIViewController>, result: Result<Vec<Selection>, JsError>) {
        let Some(reply) = self.ivars().borrow_mut().take() else {
            return;
        };
        if let Some(picker) = picker {
            picker.dismissViewControllerAnimated_completion(true, None);
        }
        let _ = reply.send(result);
        SHOWN.with_borrow_mut(Option::take);
    }
}

fn camera(mtm: MainThreadMarker) -> Result<Retained<UIViewController>, JsError> {
    let camera = UIImagePickerControllerSourceType::Camera;
    if !UIImagePickerController::isSourceTypeAvailable(camera, mtm) {
        return Err(error("Camera unavailable").with_code("camera_unavailable"));
    }
    // SAFETY: video is a supported capture authorization media type.
    let status = unsafe {
        AVCaptureDevice::authorizationStatusForMediaType(
            AVMediaTypeVideo.ok_or_else(|| error("Missing video type"))?,
        )
    };
    if matches!(
        status,
        AVAuthorizationStatus::Denied | AVAuthorizationStatus::Restricted
    ) {
        return Err(error("Camera access denied").with_code("camera_denied"));
    }
    let available = UIImagePickerController::availableMediaTypesForSourceType(camera, mtm)
        .ok_or_else(|| error("Camera unavailable").with_code("camera_unavailable"))?;
    let types: Vec<_> = available
        .iter()
        .filter(|uti| matches!(uti.to_string().as_str(), "public.image" | "public.movie"))
        .collect();
    if types.is_empty() {
        return Err(error("Camera unavailable").with_code("camera_unavailable"));
    }
    let picker = UIImagePickerController::new(mtm);
    picker.setSourceType(camera);
    picker.setMediaTypes(&NSArray::from_retained_slice(&types));
    Ok(picker.into_super().into_super())
}

fn library(_: MainThreadMarker, limit: u32) -> Result<Retained<UIViewController>, JsError> {
    let class = |name| AnyClass::get(name).ok_or_else(|| error("PhotosUI unavailable"));
    // SAFETY: iOS 15+ PhotosUI class selectors; PHPickerViewController is a UIViewController.
    unsafe {
        let config: Retained<AnyObject> = msg_send![class(c"PHPickerConfiguration")?, new];
        let filter = class(c"PHPickerFilter")?;
        let images: Retained<AnyObject> = msg_send![filter, imagesFilter];
        let videos: Retained<AnyObject> = msg_send![filter, videosFilter];
        let filters = NSArray::from_retained_slice(&[images, videos]);
        let combined: Retained<AnyObject> =
            msg_send![filter, anyFilterMatchingSubfilters: &*filters];
        let _: () = msg_send![&config, setFilter: &*combined];
        let _: () = msg_send![&config, setSelectionLimit: limit as isize];
        let _: () = msg_send![&config, setPreferredAssetRepresentationMode: 1isize];
        if limit > 1 {
            let _: () = msg_send![&config, setSelection: 1isize];
        }
        let alloc: Allocated<AnyObject> = msg_send![class(c"PHPickerViewController")?, alloc];
        let picker: Retained<AnyObject> = msg_send![alloc, initWithConfiguration: &*config];
        Ok(Retained::cast_unchecked(picker))
    }
}

pub(crate) async fn pick(use_camera: bool, limit: u32) -> Result<Vec<Selection>, JsError> {
    let (tx, rx) = oneshot::channel();
    DispatchQueue::main().exec_async(move || {
        let mtm = MainThreadMarker::new().expect("main queue");
        let result = presenter(mtm).and_then(|top| {
            if SHOWN.with_borrow(Option::is_some) {
                return Err(error("Picker already open"));
            }
            Ok((
                top,
                if use_camera {
                    camera(mtm)?
                } else {
                    library(mtm, limit)?
                },
            ))
        });
        match result {
            Err(err) => {
                let _ = tx.send(Err(err));
            }
            Ok((top, picker)) => {
                let delegate = PickerDelegate::alloc(mtm).set_ivars(RefCell::new(Some(tx)));
                // SAFETY: these controllers accept the above delegate selectors and only
                // access their weak delegate on main, where SHOWN keeps it alive.
                unsafe {
                    let delegate: Retained<PickerDelegate> = msg_send![super(delegate), init];
                    let _: () = msg_send![&picker, setDelegate: &*delegate];
                    if let Some(sheet) = picker.presentationController() {
                        let _: () = msg_send![&sheet, setDelegate: &*delegate];
                    }
                    SHOWN.set(Some(delegate));
                }
                top.presentViewController_animated_completion(&picker, true, None);
            }
        }
    });
    rx.await.map_err(error)?
}

type LoadReply = oneshot::Sender<Result<Loaded, JsError>>;

fn selection(video: bool, name: &str) -> (Selection, LoadReply) {
    let stem = Path::new(name)
        .file_stem()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty() && !s.contains(['\\', ':']) && !s.chars().any(char::is_control))
        .unwrap_or(if video { "Video" } else { "Photo" });
    let name = format!("{stem}.{}", if video { "mp4" } else { "jpg" });
    let (tx, loaded) = oneshot::channel();
    (
        Selection {
            name,
            video,
            loaded: Some(loaded),
            on_drop: None,
            original: None,
        },
        tx,
    )
}

fn prepare(tx: LoadReply, work: impl FnOnce() -> Result<Loaded, JsError> + Send + 'static) {
    static QUEUE: OnceLock<DispatchRetained<DispatchQueue>> = OnceLock::new();
    QUEUE
        .get_or_init(|| DispatchQueue::new("org.apache.maka.media", None))
        .exec_async(move || {
            if !tx.is_closed() {
                let _ = tx.send(autoreleasepool(|_| work()));
            }
        });
}

fn library_item(provider: &NSItemProvider) -> Selection {
    let movie = NSString::from_str("public.movie");
    let video = provider.hasItemConformingToTypeIdentifier(&movie);
    let name = provider
        .suggestedName()
        .map(|s| s.to_string())
        .unwrap_or_default();
    let (mut item, tx) = selection(video, &name);
    let tx = Mutex::new(Some((tx, name)));
    let handler = RcBlock::new(move |url: *mut NSURL, err: *mut NSError| {
        let Some((tx, name)) = tx.lock().unwrap().take() else {
            return;
        };
        if tx.is_closed() {
            return;
        }
        // SAFETY: NSItemProvider lends both pointers only through this callback.
        let result = unsafe { url.as_ref() }
            .ok_or_else(|| {
                unsafe { err.as_ref() }.map_or_else(
                    || error("Missing media"),
                    |e| error(e.localizedDescription()),
                )
            })
            .and_then(|url| {
                let path = url
                    .path()
                    .ok_or_else(|| error("Missing media path"))?
                    .to_string();
                StagedFile::copy_from_provider(Path::new(&path))
            });
        prepare(tx, move || {
            let file = result?;
            if video {
                inspect(Arc::new(file))
            } else {
                if file.path().metadata().map_err(error)?.len()
                    > nsh_platform_ios::file_budget::CAPACITY as u64
                {
                    return Err(error("Not enough photo memory").with_code("memory"));
                }
                photo(std::fs::read(file.path()).map_err(error)?, &name)
            }
        });
    });
    let uti = if video {
        movie
    } else {
        NSString::from_str("public.image")
    };
    // SAFETY: the provider copies the block; its captures are Send + Sync.
    let progress = unsafe {
        provider.loadFileRepresentationForTypeIdentifier_completionHandler(&uti, &handler)
    };
    let progress = dispatch2::MainThreadBound::new(
        progress,
        MainThreadMarker::new().expect("PHPicker callback runs on main thread"),
    );
    item.on_drop = Some(Box::new(move || {
        DispatchQueue::main().exec_async(move || {
            let mtm = MainThreadMarker::new().expect("main queue");
            progress.get(mtm).cancel();
        });
    }));
    item
}

fn capture(info: &NSDictionary<NSString, AnyObject>) -> Result<Selection, JsError> {
    // SAFETY: UIKit supplies these immutable keys for camera results.
    let (movie, image) = unsafe {
        (
            UIImagePickerControllerMediaURL,
            UIImagePickerControllerOriginalImage,
        )
    };
    if let Some(url) = info.objectForKey(movie) {
        let url = url
            .downcast::<NSURL>()
            .map_err(|_| error("Invalid camera URL"))?;
        let path = url
            .path()
            .ok_or_else(|| error("Missing recording"))?
            .to_string();
        let (mut item, tx) = selection(true, "Video");
        // Take ownership before dismissing the picker. Both paths are in the
        // app's temporary directory, so this moves a directory entry, not video bytes.
        let file = Arc::new(StagedFile::new("Video.mov")?);
        std::fs::rename(path, file.path()).map_err(error)?;
        item.original = Some(file.clone());
        prepare(tx, move || inspect(file));
        Ok(item)
    } else {
        let image = info
            .objectForKey(image)
            .ok_or_else(|| error("Missing photo"))?
            .downcast::<UIImage>()
            .map_err(|_| error("Invalid photo"))?;
        let (item, tx) = selection(false, "Photo");
        prepare(tx, move || {
            let bytes = image
                .jpeg_representation(0.92)
                .ok_or_else(|| error("JPEG encoding failed"))?;
            photo(bytes.to_vec(), "Photo.jpg")
        });
        Ok(item)
    }
}

fn photo(bytes: Vec<u8>, name: &str) -> Result<Loaded, JsError> {
    let mut request = PickRequest::default();
    request.max_dimension = Some(DevicePixels(2048));
    let file = nsh_platform_ios::prepare_image(bytes, name, &request)
        .ok_or_else(|| error("Invalid photo"))?;
    check_size(file.data.bytes().len() as u64)?;
    Ok(Loaded {
        metadata: json!({"name": file.name}),
        source: Source::Photo(MediaBlob {
            data: super::retain_media(file.data)?,
            mime: file.mime,
        }),
    })
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Time {
    value: i64,
    scale: i32,
    flags: u32,
    epoch: i64,
}

// SAFETY: CoreMedia CMTime is a C struct of these four scalars in order.
unsafe impl Encode for Time {
    const ENCODING: Encoding = Encoding::Struct(
        "?",
        &[i64::ENCODING, i32::ENCODING, u32::ENCODING, i64::ENCODING],
    );
}
// SAFETY: pointer to the same CMTime layout.
unsafe impl RefEncode for Time {
    const ENCODING_REF: Encoding = Encoding::Pointer(&Self::ENCODING);
}

enum Frame {}
// SAFETY: opaque CGImageRef, never dereferenced by Rust.
unsafe impl RefEncode for Frame {
    const ENCODING_REF: Encoding = Encoding::Pointer(&Encoding::Struct("CGImage", &[]));
}

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGImageRelease(image: *mut Frame);
}

fn file_url(path: &Path) -> Retained<NSURL> {
    NSURL::fileURLWithPath(&NSString::from_str(&path.to_string_lossy()))
}

fn inspect(file: Arc<StagedFile>) -> Result<Loaded, JsError> {
    // SAFETY: the local asset is immutable and confined to the media worker.
    let asset = unsafe { AVAsset::assetWithURL(&file_url(file.path())) };
    // SAFETY: AVAsset.duration returns the CMTime layout defined above.
    let time: Time = unsafe { msg_send![&asset, duration] };
    if time.flags & 0x1d != 1 || time.scale <= 0 || time.value <= 0 {
        return Err(error("Invalid movie duration"));
    }
    let duration = time.value as f64 / f64::from(time.scale);
    let thumbnail = match thumbnail(&asset) {
        Ok(image) => Some(image),
        Err(err) => {
            // A still at time zero isn't required for export. Don't admit audio-only files.
            // SAFETY: synchronous track lookup on the same worker, not the UI thread.
            #[allow(deprecated)]
            let tracks = unsafe {
                let video = AVMediaTypeVideo.ok_or_else(|| error("Missing video type"))?;
                asset.tracksWithMediaType(video)
            };
            if tracks.count() == 0 {
                return Err(err);
            }
            log::warn!("Video thumbnail unavailable: {err:?}");
            None
        }
    };
    Ok(Loaded {
        source: Source::Video(file),
        metadata: json!({ "duration": duration, "thumbnail": thumbnail }),
    })
}

fn thumbnail(asset: &AVAsset) -> Result<String, JsError> {
    // SAFETY: the generator is confined to this worker and borrows a live asset.
    let image = unsafe {
        let generator = AVAssetImageGenerator::assetImageGeneratorWithAsset(asset);
        generator.setAppliesPreferredTrackTransform(true);
        let _: () = msg_send![&generator, setMaximumSize: CGSize::new(240.0, 240.0)];
        let start = Time {
            value: 0,
            scale: 1,
            flags: 1,
            epoch: 0,
        };
        let mut err: *mut NSError = std::ptr::null_mut();
        let frame: *mut Frame = msg_send![&generator, copyCGImageAtTime: start,
            actualTime: std::ptr::null_mut::<Time>(), error: &mut err];
        if frame.is_null() {
            return Err(err.as_ref().map_or_else(
                || error("Missing video frame"),
                |e| error(e.localizedDescription()),
            ));
        }
        // copyCGImage returns +1; UIImage retains its own reference.
        let image: Retained<UIImage> = msg_send![UIImage::class(), imageWithCGImage: frame];
        CGImageRelease(frame);
        image
    };
    let jpeg = image
        .jpeg_representation(0.8)
        .ok_or_else(|| error("Thumbnail encoding failed"))?;
    Ok(format!(
        "data:image/jpeg;base64,{}",
        jpeg.base64EncodedStringWithOptions(objc2_foundation::NSDataBase64EncodingOptions::empty())
    ))
}

pub(crate) fn export(path: &Path, cancel: CancellationToken) -> Result<UploadFile, JsError> {
    let file = StagedFile::new("clip.mp4")?;
    let (tx, rx) = mpsc::channel();
    // SAFETY: immutable local asset, fresh output URL, and a copied Send completion.
    // Keep both files alive until AVFoundation acknowledges completion or cancellation.
    autoreleasepool(|_| unsafe {
        let asset = AVAsset::assetWithURL(&file_url(path));
        let session = AVAssetExportSession::exportSessionWithAsset_presetName(
            &asset,
            AVAssetExportPresetMediumQuality,
        )
        .ok_or_else(|| error("Cannot encode video"))?;
        let mp4 = AVFileTypeMPEG4.ok_or_else(|| error("Missing MP4 type"))?;
        if !session.supportedFileTypes().containsObject(mp4) {
            return Err(error("MP4 export unsupported"));
        }
        session.setOutputFileType(Some(mp4));
        session.setOutputURL(Some(&file_url(file.path())));
        session.setShouldOptimizeForNetworkUse(true);
        session.setMetadataItemFilter(Some(&AVMetadataItemFilter::metadataItemFilterForSharing()));
        session.exportAsynchronouslyWithCompletionHandler(&RcBlock::new(move || {
            let _ = tx.send(());
        }));
        loop {
            match rx.recv_timeout(Duration::from_millis(250)) {
                Ok(()) => break,
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    return Err(error("Export completion lost"));
                }
                Err(mpsc::RecvTimeoutError::Timeout) if cancel.is_cancelled() => {
                    session.cancelExport();
                    rx.recv().map_err(error)?;
                    break;
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {}
            }
        }
        if session.status() != AVAssetExportSessionStatus::Completed {
            return Err(session.error().map_or_else(
                || error("Export cancelled"),
                |e| error(e.localizedDescription()),
            ));
        }
        Ok(())
    })?;
    exported_video(file)
}

fn present_share(
    mtm: MainThreadMarker,
    file: Arc<StagedFile>,
    tx: oneshot::Sender<Result<(), JsError>>,
    allow_wait: bool,
) {
    let top = match find_presenter(mtm) {
        Ok(Presenter::Ready(top)) => top,
        Ok(Presenter::Dismissing { top, leaving }) => {
            if allow_wait
                && let Some(coordinator) = leaving
                    .transitionCoordinator()
                    .or_else(|| top.transitionCoordinator())
            {
                let pending = Rc::new(RefCell::new(Some((file, tx))));
                let next = pending.clone();
                let done = RcBlock::new(
                    move |_: NonNull<
                        ProtocolObject<dyn UIViewControllerTransitionCoordinatorContext>,
                    >| {
                        let Some((file, tx)) = next.borrow_mut().take() else {
                            return;
                        };
                        DispatchQueue::main().exec_async(move || {
                            let mtm = MainThreadMarker::new().expect("main queue");
                            present_share(mtm, file, tx, false);
                        });
                    },
                );
                if coordinator.animateAlongsideTransition_completion(None, Some(&done)) {
                    return;
                }
                if let Some((_, tx)) = pending.borrow_mut().take() {
                    let _ = tx.send(Err(error("Presentation in transition")));
                }
                return;
            }
            let _ = tx.send(Err(error("Presentation in transition")));
            return;
        }
        Err(err) => {
            let _ = tx.send(Err(err));
            return;
        }
    };
    let Some(view) = top.view() else {
        let _ = tx.send(Err(error("No view for sharing")));
        return;
    };
    let url = file_url(file.path());
    let items = NSArray::<AnyObject>::from_slice(&[&url]);
    let tx = RefCell::new(Some(tx));
    let done = RcBlock::new(
        move |_: *mut UIActivityType, _: Bool, _: *mut NSArray, err: *mut NSError| {
            let _keep_alive = &file;
            // SAFETY: UIKit lends the optional NSError for the duration of the callback.
            let result = unsafe { err.as_ref() }
                .map_or(Ok(()), |err| Err(error(err.localizedDescription())));
            if let Some(tx) = tx.take() {
                let _ = tx.send(result);
            }
        },
    );
    // SAFETY: a local NSURL is a valid activity item; UIKit copies this completion block.
    let activity = unsafe {
        let activity = UIActivityViewController::initWithActivityItems_applicationActivities(
            UIActivityViewController::alloc(mtm),
            &items,
            None,
        );
        activity.setCompletionWithItemsHandler(RcBlock::as_ptr(&done));
        activity
    };
    if let Some(popover) = activity.popoverPresentationController() {
        popover.setSourceView(Some(&view));
        let bounds = view.bounds();
        popover.setSourceRect(CGRect::new(bounds.mid(), CGSize::new(1.0, 1.0)));
    }
    top.presentViewController_animated_completion(&activity, true, None);
}

pub(crate) async fn share(file: Arc<StagedFile>) -> Result<(), JsError> {
    let (tx, rx) = oneshot::channel();
    DispatchQueue::main().exec_async(move || {
        let mtm = MainThreadMarker::new().expect("main queue");
        present_share(mtm, file, tx, true);
    });
    rx.await.map_err(error)?
}

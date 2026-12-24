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

use super::{
    Bridge, HostBridge, RemoteCallHandle, RemoteSubscription, RootId,
    preview_stream::{
        Target,
        frames::{Result, Update, refresh},
    },
};
use block2::RcBlock;
use dispatch2::{DispatchQueue, MainThreadBound};
use nsh_core::image::Natural;
use nsh_platform_ios::{ComponentContext, Components, NativeComponent};
use objc2::{
    AnyThread, MainThreadMarker,
    rc::{Retained, autoreleasepool},
    runtime::ProtocolObject,
};
use objc2_foundation::{
    NSData, NSDataBase64DecodingOptions, NSNotification, NSNotificationCenter, NSObjectProtocol,
    NSOperationQueue,
};
use objc2_ui_kit::{
    UIApplication, UIApplicationState, UIApplicationWillResignActiveNotification, UIImage,
    UIImageView, UISceneWillDeactivateNotification, UIView, UIViewContentMode,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    cell::RefCell,
    collections::HashMap,
    rc::Rc,
    sync::{Arc, OnceLock, Weak},
    time::Duration,
};
use tokio::time::{Instant, sleep_until};
use tokio_util::sync::CancellationToken;

// NSH's standalone iOS component installer is a process-wide function pointer.
static HOST: OnceLock<Weak<Bridge>> = OnceLock::new();

pub(crate) fn install(host: &HostBridge) {
    HOST.set(Arc::downgrade(&host.bridge))
        .expect("single iOS app");
}

pub(crate) fn register(components: &Components) {
    let viewers = Viewers::default();
    let sources = viewers.clone();
    components.register(
        "MakaComputerFrame",
        Rc::new(move |cx| Box::new(Viewer::new(cx, sources.clone()))),
    );
    components.register(
        "MakaComputerMirror",
        Rc::new(move |_| {
            Box::new(Mirror {
                image: image_view(),
                source: Default::default(),
                viewers: viewers.clone(),
            })
        }),
    );
}

fn image_view() -> Retained<UIImageView> {
    let image = UIImageView::new(MainThreadMarker::new().expect("NSH iOS main thread"));
    image.setContentMode(UIViewContentMode::ScaleAspectFit);
    image
}

type Viewers = Rc<RefCell<HashMap<u64, Rc<FrameViews>>>>;

struct FrameViews {
    preview: Retained<UIImageView>,
    mirror: RefCell<objc2::rc::Weak<UIImageView>>,
}

impl FrameViews {
    // All clears, including the synchronous app-switcher clear, must reach both views.
    fn display(&self, image: Option<&UIImage>) {
        self.preview.setImage(image);
        if let Some(mirror) = self.mirror.borrow().load() {
            mirror.setImage(image);
        }
    }
}

struct Mirror {
    source: std::rc::Weak<FrameViews>,
    image: Retained<UIImageView>,
    viewers: Viewers,
}

impl Mirror {
    fn detach(&mut self) {
        // A replacement mirror may already own the slot during dismissal.
        if let Some(views) = std::mem::take(&mut self.source).upgrade() {
            let mut slot = views.mirror.borrow_mut();
            if slot
                .load()
                .is_some_and(|current| std::ptr::eq(&*current, &*self.image))
            {
                *slot = Default::default();
            }
        }
        self.image.setImage(None);
    }
}

impl Drop for Mirror {
    fn drop(&mut self) {
        self.detach();
    }
}

impl NativeComponent for Mirror {
    fn view(&self) -> &UIView {
        &self.image
    }

    fn set_prop(&mut self, _: &str, value: Option<&Value>) {
        self.detach();
        let Some(id) = value.and_then(Value::as_u64) else {
            return;
        };
        let viewers = self.viewers.borrow();
        let Some(views) = viewers.get(&id) else {
            return;
        };
        self.source = Rc::downgrade(views);
        if let Some(old) = views.mirror.replace((&self.image).into()).load() {
            old.setImage(None);
        }
        self.image.setImage(views.preview.image().as_deref());
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Source {
    viewer_id: u64,
    root_id: RootId,
    generation: u64,
    stage_id: String,
    #[serde(flatten)]
    target: Target,
}

struct Viewer {
    views: Rc<FrameViews>,
    viewers: Viewers,
    viewer_id: Option<u64>,
    context: ComponentContext,
    stop: CancellationToken,
    observers: Vec<Retained<ProtocolObject<dyn NSObjectProtocol>>>,
}

impl Viewer {
    fn new(context: ComponentContext, viewers: Viewers) -> Self {
        Self {
            views: Rc::new(FrameViews {
                preview: image_view(),
                mirror: RefCell::default(),
            }),
            viewers,
            viewer_id: None,
            context,
            stop: CancellationToken::new(),
            observers: vec![],
        }
    }

    fn clear(&mut self) {
        self.stop.cancel();
        self.views.display(None);
        self.views.mirror.take();
        if let Some(id) = self.viewer_id.take() {
            self.viewers.borrow_mut().remove(&id);
        }
        let center = NSNotificationCenter::defaultCenter();
        for observer in self.observers.drain(..) {
            // SAFETY: each token is owned by this view and registered on the default center.
            unsafe { center.removeObserver(observer.as_ref()) };
        }
    }
}

impl Drop for Viewer {
    fn drop(&mut self) {
        self.clear();
    }
}

impl NativeComponent for Viewer {
    fn view(&self) -> &UIView {
        &self.views.preview
    }

    fn set_prop(&mut self, _: &str, value: Option<&Value>) {
        self.clear();
        let Some(value) = value else { return };
        let mtm = MainThreadMarker::new().expect("NSH iOS main thread");
        let (Ok(source), Some(host), UIApplicationState::Active) = (
            serde_json::from_value::<Source>(value.clone()),
            HOST.get().and_then(Weak::upgrade),
            UIApplication::sharedApplication(mtm).applicationState(),
        ) else {
            self.context.emit("unavailable", json!({}));
            return;
        };
        self.viewer_id = Some(source.viewer_id);
        self.viewers
            .borrow_mut()
            .insert(source.viewer_id, self.views.clone());
        self.stop = CancellationToken::new();
        let view = Arc::new(MainThreadBound::new(self.views.clone(), mtm));
        let clear = {
            let cx = self.context.clone();
            let stop = self.stop.clone();
            let view = view.clone();
            RcBlock::new(move |_: std::ptr::NonNull<NSNotification>| {
                if stop.is_cancelled() {
                    return;
                }
                stop.cancel();
                view.get(MainThreadMarker::new().expect("main queue"))
                    .display(None);
                cx.emit("unavailable", json!({}));
            })
        };
        let center = NSNotificationCenter::defaultCenter();
        // SAFETY: UIKit may take the switcher snapshot before JS receives lifecycle().
        // Clear synchronously on the main queue; the block owns only thread-safe handles.
        unsafe {
            for name in [
                UIApplicationWillResignActiveNotification,
                UISceneWillDeactivateNotification,
            ] {
                self.observers
                    .push(center.addObserverForName_object_queue_usingBlock(
                        Some(name),
                        None,
                        Some(&NSOperationQueue::mainQueue()),
                        &clear,
                    ));
            }
        }
        let stop = self.stop.clone();
        let cx = self.context.clone();
        host.runtime.clone().spawn(async move {
            let watch = source.watch(&host, &view, &cx, &stop);
            if let Some(Err(_)) = stop.run_until_cancelled(watch).await {
                // Transport diagnostics can contain Host content. Send only the terminal state.
                let view = view.clone();
                DispatchQueue::main().exec_async(move || {
                    if !stop.is_cancelled() {
                        view.get(MainThreadMarker::new().expect("main queue"))
                            .display(None);
                        cx.emit("unavailable", json!({}));
                    }
                });
            }
            DispatchQueue::main().exec_async(move || drop(view));
        });
    }
}

const INTERVAL: Duration = Duration::from_secs(1);
const MAX_BYTES: usize = 2 * 1024 * 1024;
type ImageView = Arc<MainThreadBound<Rc<FrameViews>>>;

impl Target {
    fn owns(&self, value: &Value) -> bool {
        value["sessionId"] == self.session_id
            && value["bindingId"] == self.binding_id
            && value["targetId"] == self.target_id
    }
}

impl Source {
    async fn watch(
        &self,
        host: &Bridge,
        view: &ImageView,
        cx: &ComponentContext,
        stop: &CancellationToken,
    ) -> Result<()> {
        let (calls, grant) = {
            let state = host.state.lock().await;
            let active = state
                .current(self.root_id.as_str(), self.generation)
                .ok_or("Host retired")?;
            let grant = active
                .subscriptions
                .get(&self.stage_id)
                .and_then(|sub| sub.stage.as_ref())
                .and_then(|stage| stage.lock().unwrap().grant(&self.target))
                .ok_or("Preview target retired")?;
            (host.fleet.remote_calls(&self.root_id)?, grant)
        };
        let stream = async {
            let input = json!({
                "sessionId": self.target.session_id, "bindingId": self.target.binding_id,
                "targetIds": [&self.target.target_id], "selectedTargetId": null,
            });
            let mut frames = calls.subscribe("computer", "watchFrames", input).await?;
            let mut cursor = Cursor::default();
            let mut next = Instant::now();
            loop {
                sleep_until(next).await;
                let visible = cursor.after != 0;
                let read = async {
                    let frame = cursor.read(&self.target, &calls, &mut frames).await?;
                    next = Instant::now() + INTERVAL;
                    tokio::task::spawn_blocking(move || autoreleasepool(|_| decode(&frame)))
                        .await?
                        .ok_or_else(|| "Invalid preview JPEG".into())
                };
                refresh(&grant, visible, read, |update| {
                    show(
                        view.clone(),
                        update,
                        cx.clone(),
                        stop.clone(),
                        grant.clone(),
                    )
                })
                .await?;
            }
        };
        tokio::select! {
            biased;
            _ = grant.cancelled() => Err("Preview target retired".into()),
            result = stream => result,
        }
    }
}

#[derive(Default)]
struct Cursor {
    feed: Option<String>,
    after: u64,
}

impl Cursor {
    async fn read(
        &mut self,
        source: &Target,
        calls: &RemoteCallHandle,
        frames: &mut RemoteSubscription,
    ) -> Result<Value> {
        loop {
            let notice = frames.next().await?.ok_or("Preview ended")?;
            let id = notice["feedId"].as_str().ok_or("Missing feed")?;
            if !source.owns(&notice)
                || self.feed.get_or_insert_with(|| id.to_owned()).as_str() != id
            {
                return Err("Preview feed changed".into());
            }
            let sequence = notice["sequence"].as_u64().ok_or("Missing sequence")?;
            if sequence <= self.after {
                continue;
            }
            let mut result = calls.query("computer", "readFrame", json!({
                "sessionId": source.session_id, "bindingId": source.binding_id, "targetId": source.target_id,
                "feedId": self.feed, "after": self.after,
            })).await?;
            if result["kind"] == "pending" {
                continue;
            }
            if result["kind"] != "frame" {
                return Err("Preview unavailable".into());
            }
            let frame = result["frame"].take();
            let received = frame["sequence"].as_u64().ok_or("Missing frame sequence")?;
            if !source.owns(&frame) || frame["revision"] != source.revision || received < sequence {
                return Err("Stale preview frame".into());
            }
            self.after = received;
            return Ok(frame);
        }
    }
}

async fn show(
    view: ImageView,
    update: Update<Retained<UIImage>>,
    cx: ComponentContext,
    stop: CancellationToken,
    grant: CancellationToken,
) -> Result<()> {
    let (done, shown) = tokio::sync::oneshot::channel();
    DispatchQueue::main().exec_async(move || {
        if stop.is_cancelled() || grant.is_cancelled() || done.is_closed() {
            return;
        }
        let view = view.get(MainThreadMarker::new().expect("main queue"));
        match update {
            Update::Stale => {
                view.display(None);
                cx.emit("stale", json!({}));
            }
            Update::Frame { image, ready } => {
                view.display(Some(&image));
                if ready {
                    cx.emit("ready", json!({}));
                }
            }
        }
        let _ = done.send(());
    });
    shown.await?;
    Ok(())
}

fn decode(frame: &Value) -> Option<Retained<UIImage>> {
    let encoded = frame["dataBase64"].as_str()?;
    if frame["mimeType"] != "image/jpeg" || encoded.len() > MAX_BYTES.div_ceil(3) * 4 {
        return None;
    }
    let data = NSData::initWithBase64EncodedData_options(
        NSData::alloc(),
        &NSData::with_bytes(encoded.as_bytes()),
        NSDataBase64DecodingOptions::empty(),
    )?;
    // SAFETY: immutable local NSData, retained for the entire header check.
    let bytes = unsafe { data.as_bytes_unchecked() };
    if bytes.len() > MAX_BYTES || !bytes.starts_with(&[0xff, 0xd8, 0xff]) {
        return None;
    }
    let Natural::Pixels(w, h) = Natural::of(bytes)? else {
        return None;
    };
    if w.max(h) > 1600 || frame["width"] != w || frame["height"] != h {
        return None;
    }
    UIImage::imageWithData(&data)?.imageByPreparingForDisplay()
}

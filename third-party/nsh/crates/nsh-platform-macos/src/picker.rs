//! `Picker.pickImages`: an open panel filtered to images, as a sheet of the
//! surface's window while the user sees it, else in a window of its own
//! ([`crate::window::panel_window`], as the panels of `file_requests.rs`).
//! The picked files are read and prepared as the request says
//! ([`nsh_core::picker`]: ImageIO scales and encodes them, their
//! orientation applied, HEIC as JPEG) on a thread of their own, and go to
//! the engine in one root `Pick` event, in the order the panel lists them.
//! The panel closes with the app ([`crate::panels`]).

use std::rc::Rc;

use nsh_core::{
    EventKind, EventPayload, ROOT_ID,
    picker::{PickRequest, PickedFile},
};
use nsh_engine::EngineControl;
use nsh_platform_apple::picked_image;
use objc2::{
    msg_send,
    rc::Retained,
    runtime::{AnyClass, AnyObject},
};
use objc2_foundation::{NSArray, NSString, NSURL};

use crate::surface::Surface;

/// The extensions the panel offers.
const EXTENSIONS: [&str; 12] = [
    "jpg", "jpeg", "png", "gif", "webp", "heic", "heif", "avif", "tif", "tiff", "bmp", "jpe",
];

fn answer(control: &EngineControl, id: u32, files: Vec<PickedFile>) {
    control.dispatch_event(ROOT_ID, EventKind::Pick, EventPayload::Picked { id, files });
}

/// Shows the panel for pick `id`.
pub(crate) fn pick_images(surface: &Rc<Surface>, id: u32, request: PickRequest) {
    let mut control = None;
    surface.control(|c| control = Some(c.clone()));
    let Some(control) = control else { return };
    let Some(class) = AnyClass::get(c"NSOpenPanel") else {
        answer(&control, id, Vec::new());
        return;
    };
    // SAFETY: AppKit's documented NSOpenPanel API, on the main thread.
    unsafe {
        let panel: Retained<AnyObject> = msg_send![class, openPanel];
        let _: () = msg_send![&panel, setCanChooseFiles: true];
        let _: () = msg_send![&panel, setCanChooseDirectories: false];
        let _: () = msg_send![&panel, setAllowsMultipleSelection: request.multiple()];
        let types: Vec<Retained<NSString>> =
            EXTENSIONS.iter().map(|e| NSString::from_str(e)).collect();
        let types = NSArray::from_retained_slice(&types);
        // `allowedContentTypes` needs UniformTypeIdentifiers; the
        // extensions say the same.
        let _: () = msg_send![&panel, setAllowedFileTypes: &*types];
        let chosen = panel.clone();
        crate::file_requests::begin(surface, &panel, move |response: isize| {
            // NSModalResponseOK = 1.
            let urls: Vec<String> = if response == 1 {
                let urls: Retained<NSArray<NSURL>> = msg_send![&chosen, URLs];
                urls.iter()
                    .filter_map(|u| u.path().map(|p| p.to_string()))
                    .collect()
            } else {
                Vec::new()
            };
            let control = control.clone();
            std::thread::Builder::new()
                .name("nsh-picker".into())
                .spawn(move || {
                    let files = urls
                        .iter()
                        .take(request.limit as usize)
                        .filter_map(|path| {
                            let bytes = std::fs::read(path).ok()?;
                            let name = path.rsplit('/').next().unwrap_or_default();
                            let mut file = picked_image::prepare(bytes, name, &request)?;
                            file.last_modified =
                                std::fs::metadata(path).and_then(|m| m.modified()).ok();
                            Some(file)
                        })
                        .collect();
                    answer(&control, id, files);
                })
                .ok();
        });
    }
}

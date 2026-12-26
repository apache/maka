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
    annotate::{self, Ink, Mark, Marks, Shape, Size, Tool},
    area::{self, Edges, Pixel},
    *,
};
use nsh_platform_windows::{
    ComponentContext, Components, NativeComponent,
    windows::Win32::Graphics::{
        Direct2D::{Common::*, *},
        Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM,
    },
};
use serde_json::json;
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    sync::OnceLock,
};

pub(crate) fn register(components: &Components) {
    components.register("maka.screenshot", Rc::new(|ctx| Box::new(Stage::new(ctx))));
}

enum Drag {
    Select(Pixel),
    Move(Pixel, area::Area),
    Resize(Edges, area::Area),
    Mark(Pixel, Mark),
}

struct Frame {
    picture: Arc<Picture>,
    scale: f64,
    windows: Vec<area::Area>,
    boxes: Arc<OnceLock<Vec<area::Area>>>,
}

enum Scene {
    Waiting,
    Selecting(Frame),
    Pinned(Arc<Picture>),
}

impl Frame {
    fn rect(&self, area: area::Area) -> JsonValue {
        json!({
            "x": area.x as f64 / self.scale, "y": area.y as f64 / self.scale,
            "width": area.width as f64 / self.scale, "height": area.height as f64 / self.scale,
        })
    }

    fn target(&self, at: Pixel) -> Option<area::Area> {
        snapping::target(
            &self.windows,
            self.boxes.get().map(Vec::as_slice).unwrap_or_default(),
            at,
        )
    }
}

struct Stage {
    ctx: ComponentContext,
    scene: Scene,
    bitmap: RefCell<Option<ID2D1Bitmap1>>,
    selection: Option<area::Area>,
    hover: Option<area::Area>,
    drag: Option<Drag>,
    tool: Option<Tool>,
    ink: Ink,
    marks: Marks,
    overlay: Option<AnnotationLayer>,
    text_at: Option<Pixel>,
    folder: Option<std::path::PathBuf>,
}

struct AnnotationLayer {
    committed: Picture,
    preview: surface::Surface,
    bitmap: RefCell<Option<ID2D1Bitmap1>>,
    dirty: Cell<bool>,
}

impl From<area::Area> for Area {
    fn from(rect: area::Area) -> Self {
        Self {
            left: rect.x as i32,
            top: rect.y as i32,
            right: (rect.right() + 1) as i32,
            bottom: (rect.bottom() + 1) as i32,
        }
    }
}

impl Stage {
    fn new(ctx: ComponentContext) -> Self {
        Self {
            ctx,
            scene: Scene::Waiting,
            bitmap: RefCell::default(),
            selection: None,
            hover: None,
            drag: None,
            tool: None,
            ink: Ink {
                size: Size::Medium,
                color: [255, 64, 64],
                scale: 1.,
            },
            marks: Marks::default(),
            overlay: None,
            text_at: None,
            folder: None,
        }
    }

    fn open(&mut self, value: &JsonValue) -> Result<(), String> {
        let desktop = FROZEN
            .lock()
            .unwrap()
            .clone()
            .ok_or("The screenshot is no longer available")?;
        if value["id"].as_str() != Some(&desktop.id.to_string()) {
            return Err("The screenshot was replaced".into());
        }
        let number = |key: &str| {
            value["bounds"][key]
                .as_f64()
                .map(|value| value.round() as i64)
                .ok_or("Missing display bounds")
        };
        let scale = value["scale"]
            .as_f64()
            .filter(|scale| scale.is_finite() && *scale > 0.)
            .ok_or("Missing display scale")?;
        let display = area::Area {
            x: number("x")?,
            y: number("y")?,
            width: number("width")?,
            height: number("height")?,
        };
        let rect = area::Area {
            x: display.x - i64::from(desktop.left),
            y: display.y - i64::from(desktop.top),
            ..display
        };
        let whole = area::Area {
            x: 0,
            y: 0,
            width: desktop.picture.width.into(),
            height: desktop.picture.height.into(),
        };
        if rect.width <= 0 || rect.height <= 0 || rect.intersection(whole) != Some(rect) {
            return Err("Screenshot display bounds have changed".into());
        }
        let picture = Arc::new(desktop.picture.crop(rect.into()));
        let boxes = Arc::new(OnceLock::new());
        if value["pictureBoxes"].as_bool() == Some(true) {
            let result = Arc::clone(&boxes);
            let image = Arc::clone(&picture);
            std::thread::Builder::new()
                .name("screenshot-boxes".into())
                .spawn(move || {
                    let pixels = shapes::Pixels {
                        data: &image.pixels,
                        width: image.width as usize,
                        height: image.height as usize,
                        stride: image.width as usize * 4,
                    };
                    let mut found = shapes::rectangles(&pixels, (16. * scale).round() as i64);
                    found.retain(|area| pixels.visible_border(*area));
                    found.sort_by_key(|area| area.size());
                    result.get_or_init(|| found);
                })
                .map_err(|error| error.to_string())?;
        }
        self.ink.scale = scale;
        self.scene = Scene::Selecting(Frame {
            picture,
            windows: snapping::on_display(&desktop.windows, display, (8.0 * scale).round() as i64),
            scale,
            boxes,
        });
        self.ctx.emit("ready", json!({"elements":true}));
        self.ctx.redraw();
        Ok(())
    }

    fn selected(&self) {
        if let Scene::Selecting(frame) = &self.scene {
            self.ctx.emit(
                "selection",
                self.selection
                    .map_or(JsonValue::Null, |area| frame.rect(area)),
            );
        }
    }

    fn composed(&self) -> Result<Picture, String> {
        let region = self.selection.ok_or("Select a region first")?;
        if let Some(layer) = &self.overlay {
            return Ok(layer.preview.picture(layer.preview.bounds()));
        }
        let Scene::Selecting(frame) = &self.scene else {
            return Err("No frozen picture".into());
        };
        Ok(frame.picture.crop(region.into()))
    }

    fn refresh_marks(&mut self) -> Result<(), String> {
        self.overlay = None;
        if self.marks.made().is_empty() && !matches!(self.drag, Some(Drag::Mark(..))) {
            return Ok(());
        }
        let region = self.selection.ok_or("Select a region first")?;
        let mut committed = self.composed()?;
        let mut preview = surface::Surface::new(&committed)?;
        let bounds = preview.bounds();
        if !self.marks.made().is_empty() {
            for mark in self.marks.made() {
                preview.paint_mark(mark, region, bounds);
            }
            committed = preview.picture(bounds);
        }
        self.overlay = Some(AnnotationLayer {
            committed,
            preview,
            bitmap: RefCell::default(),
            dirty: Cell::new(true),
        });
        Ok(())
    }

    fn action(&mut self, name: &str, args: &JsonValue) -> Result<(), String> {
        if matches!(name, "save" | "copy") {
            let picture = match &self.scene {
                Scene::Pinned(picture) => Arc::clone(picture),
                Scene::Selecting(_) if self.selection.is_some() => Arc::new(self.composed()?),
                _ => return Ok(()),
            };
            if name == "copy" {
                picture.copy()?;
                self.ctx.emit("done", JsonValue::Null);
            } else {
                let folder = self.folder.clone();
                let ctx = self.ctx.clone();
                let pinned = matches!(self.scene, Scene::Pinned(_));
                nsh_platform_windows::with_running_view(move |view| {
                    let owner = if pinned {
                        // SAFETY: GetActiveWindow queries this UI thread. The main HWND is behind the topmost pin.
                        unsafe {
                            windows_sys::Win32::UI::Input::KeyboardAndMouse::GetActiveWindow()
                                as isize
                        }
                    } else {
                        view.hwnd().0 as isize
                    };
                    let worker = ctx.clone();
                    let task = std::thread::Builder::new()
                        .name("screenshot-save".into())
                        .spawn(move || {
                            let result = save_picture(owner as HWND, &picture, folder.as_deref());
                            match result {
                                Ok(true) => worker.emit("done", JsonValue::Null),
                                Ok(false) => worker.emit("saveCancelled", JsonValue::Null),
                                Err(error) => worker
                                    .emit("failed", json!({"message":error,"permission":false})),
                            }
                        });
                    if let Err(error) = task {
                        ctx.emit(
                            "failed",
                            json!({"message":error.to_string(),"permission":false}),
                        );
                    }
                });
            }
            return Ok(());
        }
        let Scene::Selecting(frame) = &self.scene else {
            return Ok(());
        };
        let whole = area::Area {
            x: 0,
            y: 0,
            width: frame.picture.width.into(),
            height: frame.picture.height.into(),
        };
        if matches!(name, "begin" | "move" | "end" | "hover") {
            let coordinate = |key: &str, max: i64| -> Result<i64, String> {
                let points = args[key].as_f64().ok_or("Missing pointer coordinate")?;
                Ok(((points * frame.scale).round() as i64).clamp(0, max))
            };
            let at = (
                coordinate("x", whole.right())?,
                coordinate("y", whole.bottom())?,
            );
            match name {
                "hover" if self.selection.is_none() && self.drag.is_none() => {
                    let next = frame.target(at);
                    if self.hover == next {
                        return Ok(());
                    }
                    self.hover = next;
                }
                "begin" => {
                    let mut gesture = Drag::Select(at);
                    if let Some(area) = self.selection {
                        if let Some(tool) = self.tool {
                            if !area.contains(at) {
                                return Ok(());
                            }
                            if tool == Tool::Text {
                                self.text_at = Some(at);
                                self.ctx.emit("text",json!({"x":at.0 as f64/frame.scale,"y":at.1 as f64/frame.scale}));
                                return Ok(());
                            }
                            if tool == Tool::Number {
                                self.marks.add(Mark {
                                    shape: Shape::Number {
                                        at,
                                        number: self.marks.next_number(),
                                    },
                                    ink: self.ink,
                                });
                                self.refresh_marks()?;
                                self.ctx.redraw();
                                return Ok(());
                            }
                            gesture = Drag::Mark(
                                at,
                                Mark::dragged(tool, at, self.ink).ok_or("Unknown drawing tool")?,
                            );
                        } else if self.marks.made().is_empty() {
                            let edges = area.edges_at(at, (6. * frame.scale) as i64);
                            if edges.any() {
                                gesture = Drag::Resize(edges, area);
                            } else if area.contains(at) {
                                gesture = Drag::Move(at, area);
                            }
                        } else {
                            return Ok(());
                        }
                    }
                    self.drag = Some(gesture);
                    if matches!(self.drag, Some(Drag::Mark(..))) && self.overlay.is_none() {
                        self.refresh_marks()?;
                    }
                    self.ctx.emit("selection", JsonValue::Null);
                }
                "move" | "end" => {
                    let Some(gesture) = &mut self.drag else {
                        return Ok(());
                    };
                    match gesture {
                        Drag::Select(start) => {
                            self.selection = if name == "end"
                                && start.0.abs_diff(at.0) <= 2
                                && start.1.abs_diff(at.1) <= 2
                            {
                                self.hover = frame.target(at);
                                self.hover
                            } else {
                                Some(area::Area::spanning(*start, at))
                            };
                        }
                        Drag::Move(start, area) => {
                            self.selection =
                                Some(area.moved((at.0 - start.0, at.1 - start.1), whole))
                        }
                        Drag::Resize(edges, area) => {
                            self.selection = Some(area.resized(*edges, at))
                        }
                        Drag::Mark(start, mark) => {
                            mark.extend(*start, at);
                            if name == "move" {
                                let layer =
                                    self.overlay.as_mut().ok_or("Missing annotation layer")?;
                                layer.preview.load(&layer.committed);
                                if mark.drawn() {
                                    layer.preview.paint_mark(
                                        mark,
                                        self.selection.ok_or("Select a region first")?,
                                        layer.preview.bounds(),
                                    );
                                }
                                layer.dirty.set(true);
                            }
                        }
                    }
                    if name == "end" {
                        if let Some(Drag::Mark(_, mark)) = self.drag.take() {
                            if mark.drawn() {
                                self.marks.add(mark);
                            }
                            self.refresh_marks()?;
                        }
                        self.selected();
                    }
                }
                _ => return Ok(()),
            }
        } else {
            match name {
                "interrupt" => {
                    self.drag = None;
                    self.refresh_marks()?;
                    self.selected();
                }
                "ink" => {
                    if let Some(color) = args["color"].as_str().and_then(annotate::color) {
                        self.ink.color = color;
                    }
                    if let Some(size) = args["size"].as_str().and_then(Size::named) {
                        self.ink.size = size;
                    }
                }
                "tool" => {
                    self.text_at = None;
                    self.tool = args["tool"].as_str().and_then(Tool::named);
                }
                "discardText" => self.text_at = None,
                "text" => {
                    if let Some(at) = self.text_at.take()
                        && let Some(text) = args["value"]
                            .as_str()
                            .filter(|text| !text.trim().is_empty())
                    {
                        self.marks.add(Mark {
                            shape: Shape::Text {
                                at,
                                text: text.to_owned(),
                            },
                            ink: self.ink,
                        });
                        self.refresh_marks()?;
                    }
                }
                "undo" | "redo" => {
                    if name == "undo" {
                        self.marks.undo()
                    } else {
                        self.marks.redo()
                    }
                    self.refresh_marks()?;
                }
                "pin" => {
                    let Some(area) = self.selection else {
                        return Ok(());
                    };
                    let rect = frame.rect(area);
                    self.scene = Scene::Pinned(Arc::new(self.composed()?));
                    self.bitmap.get_mut().take();
                    self.overlay = None;
                    self.marks.clear();
                    self.ctx.emit("pin", rect);
                }
                "cancel" => self.ctx.emit("cancel", JsonValue::Null),
                _ => return Ok(()),
            }
        }
        self.ctx.redraw();
        Ok(())
    }
}

fn display(
    dc: &ID2D1DeviceContext,
    size: (i32, i32),
    pixels: &[u8],
    dirty: bool,
    cache: &RefCell<Option<ID2D1Bitmap1>>,
    rect: D2D_RECT_F,
) {
    let mut slot = cache.borrow_mut();
    // SAFETY: both pixel sources contain four bytes per pixel for the entire bitmap.
    unsafe {
        if dirty
            && let Some(bitmap) = slot.as_ref()
            && bitmap
                .CopyFromMemory(None, pixels.as_ptr().cast(), size.0 as u32 * 4)
                .is_err()
        {
            *slot = None;
        }
        if slot.is_none() {
            let props = D2D1_BITMAP_PROPERTIES1 {
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    alphaMode: D2D1_ALPHA_MODE_IGNORE,
                },
                dpiX: 96.,
                dpiY: 96.,
                ..Default::default()
            };
            *slot = dc
                .CreateBitmap(
                    D2D_SIZE_U {
                        width: size.0 as u32,
                        height: size.1 as u32,
                    },
                    Some(pixels.as_ptr().cast()),
                    size.0 as u32 * 4,
                    &props,
                )
                .ok();
        }
        if let Some(bitmap) = slot.as_ref() {
            dc.DrawBitmap(
                bitmap,
                Some(&rect),
                1.,
                D2D1_INTERPOLATION_MODE_LINEAR,
                None,
                None,
            );
        }
    }
}

impl NativeComponent for Stage {
    fn set_prop(&mut self, name: &str, value: Option<&JsonValue>) {
        let value = value.unwrap_or(&JsonValue::Null);
        match name {
            "viewport" if value.is_object() && matches!(self.scene, Scene::Waiting) => {
                if let Err(error) = self.open(value) {
                    self.ctx
                        .emit("failed", json!({"message":error,"permission":false}));
                }
            }
            "folder" => self.folder = value.as_str().map(Into::into),
            _ => {}
        }
    }
    fn command(&mut self, name: &str, args: &JsonValue) {
        if let Err(error) = self.action(name, args) {
            self.ctx
                .emit("failed", json!({"message":error,"permission":false}));
        }
    }
    fn draw(&self, dc: &ID2D1DeviceContext, size: (f32, f32)) {
        let picture = match &self.scene {
            Scene::Waiting => return,
            Scene::Selecting(frame) => &frame.picture,
            Scene::Pinned(picture) => picture,
        };
        let screen = D2D_RECT_F {
            left: 0.,
            top: 0.,
            right: size.0,
            bottom: size.1,
        };
        display(
            dc,
            (picture.width, picture.height),
            &picture.pixels,
            false,
            &self.bitmap,
            screen,
        );
        let Scene::Selecting(frame) = &self.scene else {
            return;
        };
        let region = self.selection.or(self.hover).map(|area| D2D_RECT_F {
            left: (area.x as f64 / frame.scale) as f32,
            top: (area.y as f64 / frame.scale) as f32,
            right: ((area.right() + 1) as f64 / frame.scale) as f32,
            bottom: ((area.bottom() + 1) as f64 / frame.scale) as f32,
        });
        // SAFETY: rectangles are in the current drawing context and the brush lives through each fill.
        unsafe {
            if let Ok(shade) = dc.CreateSolidColorBrush(
                &D2D1_COLOR_F {
                    a: 0.38,
                    ..Default::default()
                },
                None,
            ) {
                if let Some(rect) = region {
                    for band in [
                        D2D_RECT_F {
                            bottom: rect.top,
                            ..screen
                        },
                        D2D_RECT_F {
                            top: rect.bottom,
                            ..screen
                        },
                        D2D_RECT_F {
                            left: 0.,
                            right: rect.left,
                            ..rect
                        },
                        D2D_RECT_F {
                            left: rect.right,
                            right: screen.right,
                            ..rect
                        },
                    ] {
                        dc.FillRectangle(&band, &shade);
                    }
                } else {
                    dc.FillRectangle(&screen, &shade);
                }
            }
        }
        if let Some(rect) = region {
            if let Some(layer) = &self.overlay {
                display(
                    dc,
                    (layer.preview.width, layer.preview.height),
                    layer.preview.pixels(),
                    layer.dirty.replace(false),
                    &layer.bitmap,
                    rect,
                );
            }
            unsafe {
                if let Ok(brush) = dc.CreateSolidColorBrush(
                    &D2D1_COLOR_F {
                        r: 0.1,
                        g: 0.7,
                        b: 1.,
                        a: 1.,
                    },
                    None,
                ) {
                    dc.DrawRectangle(&rect, &brush, 2., None);
                }
            }
        }
    }
}

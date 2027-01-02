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

//! Native intake snapshots files and images; upload observations contain only metadata.

use super::{Owner, Scope, ScopedHost, execute};
use image::{ImageFormat, codecs::png::PngEncoder};
use maka_agent_facts::attachment::sniff_mime;
use maka_app_client::Client;
use maka_capabilities::call::ReadResource;
use maka_ui_support::file::{FileSnapshot, FileSnapshotWriter, read_selected};
use nsh_base::{Button, ButtonEvent, ButtonProps, input, rich_editor::view::RichEditorFile};
use nsh_core::prelude::*;
use nsh_core::{
    JsonValue,
    element::{self, Arg, JsHost, JsIn, JsOwned, JsValue, PropError, Ret, TsTypes},
    image::loader::MAX_BYTES,
    platform::Idiom,
};
use std::{io::Write, path::PathBuf, rc::Rc, sync::Arc};
use tokio::sync::{Mutex, mpsc, watch};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

/// Native boundary decoder for `@maka-agent/plugin-sdk` `ComposerIntake`.
pub enum IntakeInput {
    Clipboard,
    Paste {
        uris: Vec<String>,
        files: Vec<RichEditorFile>,
        fallback_text: Option<String>,
    },
    Files {
        paths: Vec<String>,
    },
}

#[derive(PropEnum)]
enum IntakeKind {
    Clipboard,
    Paste,
    Files,
}

impl Arg for IntakeInput {
    fn ts_type(types: &mut TsTypes) -> String {
        types.declare("ComposerIntake", |types| {
            let file = <RichEditorFile as JsValue>::ts_type(types);
            format!(
                "export type ComposerIntake = {{ kind: 'clipboard' }} | \
                 {{ kind: 'paste'; uris: string[]; files: {file}[]; fallbackText?: string | null; tooLarge?: {{ name: string }}[] }} | \
                 {{ kind: 'files'; paths: string[] }};"
            )
        })
    }

    fn from_js(value: JsIn<'_>) -> Result<Self, PropError> {
        let kind = value.field("kind")?;
        let kind = <IntakeKind as JsValue>::from_js(kind.get())?;
        let fields: &[&str] = match kind {
            IntakeKind::Clipboard => &["kind"],
            IntakeKind::Paste => &["kind", "uris", "files", "fallbackText", "tooLarge"],
            IntakeKind::Files => &["kind", "paths"],
        };
        for key in value.keys()? {
            if !fields.contains(&key.as_str()) {
                return Err(PropError(format!("unknown field `{key}`")));
            }
        }
        match kind {
            IntakeKind::Clipboard => Ok(Self::Clipboard),
            IntakeKind::Paste => Ok(Self::Paste {
                uris: <Vec<String> as JsValue>::from_js(value.field("uris")?.get())?,
                files: <Vec<RichEditorFile> as JsValue>::from_js(value.field("files")?.get())?,
                fallback_text: <Option<String> as JsValue>::from_js(
                    value.field("fallbackText")?.get(),
                )?,
            }),
            IntakeKind::Files => Ok(Self::Files {
                paths: <Vec<String> as JsValue>::from_js(value.field("paths")?.get())?,
            }),
        }
    }
}

/// An immutable local selection that has not been uploaded to a session yet.
#[class]
pub struct StagedFile {
    id: Uuid,
    owner: Arc<Owner>,
    snapshot: Arc<FileSnapshot>,
}

/// Captured pre-session intake: either inserted path text or immutable staged files.
pub type StagedIntake = Selection<Instance<StagedFile>>;

impl Ret for StagedIntake {
    fn ts_type(types: &mut TsTypes) -> String {
        types.declare("StagedIntake", |types| {
            let files = <Vec<Instance<StagedFile>> as Ret>::ts_type(types);
            format!(
                "export type StagedIntake = {{ kind: 'text'; text: string }} | \
                 {{ kind: 'files'; files: {files} }};"
            )
        })
    }

    fn into_js<'a>(self, host: &'a dyn JsHost) -> Result<JsOwned<'a>, PropError> {
        let owned = JsOwned::new(host, host.new_object()?);
        let object = owned.get().raw();
        match self {
            Self::Text(text) => {
                host.set_field(object, "kind", host.new_string("text")?)?;
                host.set_field(object, "text", host.new_string(&text)?)?;
            }
            Self::Files(files) => {
                host.set_field(object, "kind", host.new_string("files")?)?;
                host.set_field(object, "files", files.into_js(host)?.into_raw())?;
            }
        }
        Ok(owned)
    }

    fn classes(out: &mut Vec<&'static element::ClassDef>) {
        <Vec<Instance<StagedFile>> as Ret>::classes(out);
    }
}

/// Result of opening the native OS file picker for an active session upload.
pub enum DialogUpload {
    Unsupported,
    Cancelled,
    Intake(Instance<UploadIntake>),
}

impl Ret for DialogUpload {
    fn ts_type(types: &mut TsTypes) -> String {
        types.declare("AttachmentDialogUpload", |types| {
            let intake = <Instance<UploadIntake> as Ret>::ts_type(types);
            format!(
                "export type AttachmentDialogUpload = {{ kind: 'unsupported' }} | \
                 {{ kind: 'cancelled' }} | \
                 {{ kind: 'intake'; intake: {intake} }};"
            )
        })
    }

    fn into_js<'a>(self, host: &'a dyn JsHost) -> Result<JsOwned<'a>, PropError> {
        let owned = JsOwned::new(host, host.new_object()?);
        let object = owned.get().raw();
        match self {
            Self::Unsupported => {
                host.set_field(object, "kind", host.new_string("unsupported")?)?;
            }
            Self::Cancelled => {
                host.set_field(object, "kind", host.new_string("cancelled")?)?;
            }
            Self::Intake(intake) => {
                host.set_field(object, "kind", host.new_string("intake")?)?;
                host.set_field(object, "intake", intake.into_js(host)?.into_raw())?;
            }
        }
        Ok(owned)
    }

    fn classes(out: &mut Vec<&'static element::ClassDef>) {
        <Instance<UploadIntake> as Ret>::classes(out);
    }
}

/// Result of opening the native OS file picker for pre-session staged attachments.
pub enum DialogStaged {
    Unsupported,
    Cancelled,
    Files(Vec<Instance<StagedFile>>),
}

impl Ret for DialogStaged {
    fn ts_type(types: &mut TsTypes) -> String {
        types.declare("AttachmentDialogStaged", |types| {
            let files = <Vec<Instance<StagedFile>> as Ret>::ts_type(types);
            format!(
                "export type AttachmentDialogStaged = {{ kind: 'unsupported' }} | \
                 {{ kind: 'cancelled' }} | \
                 {{ kind: 'files'; files: {files} }};"
            )
        })
    }

    fn into_js<'a>(self, host: &'a dyn JsHost) -> Result<JsOwned<'a>, PropError> {
        let owned = JsOwned::new(host, host.new_object()?);
        let object = owned.get().raw();
        match self {
            Self::Unsupported => {
                host.set_field(object, "kind", host.new_string("unsupported")?)?;
            }
            Self::Cancelled => {
                host.set_field(object, "kind", host.new_string("cancelled")?)?;
            }
            Self::Files(files) => {
                host.set_field(object, "kind", host.new_string("files")?)?;
                host.set_field(object, "files", files.into_js(host)?.into_raw())?;
            }
        }
        Ok(owned)
    }

    fn classes(out: &mut Vec<&'static element::ClassDef>) {
        <Vec<Instance<StagedFile>> as Ret>::classes(out);
    }
}

// Matches the `!file_requests` error returned by `nsh-core/src/core/components.rs`;
// if NSH changes this wording, unsupported-platform fallback detection will break.
const NO_FILE_DIALOGS_ERROR: &str = "this platform has no file dialogs, file manager or trash";

#[derive(Debug, PartialEq, Eq)]
enum DialogSelection {
    Unsupported,
    Cancelled,
    Files(Vec<PathBuf>),
}

fn classify_dialog_result(result: Result<Vec<PathBuf>, String>) -> Result<DialogSelection, String> {
    match result {
        Ok(paths) if paths.is_empty() => Ok(DialogSelection::Cancelled),
        Ok(paths) => Ok(DialogSelection::Files(paths)),
        Err(error) if error == NO_FILE_DIALOGS_ERROR => Ok(DialogSelection::Unsupported),
        Err(error) => Err(error),
    }
}

async fn open_attachment_dialog() -> Result<DialogSelection, String> {
    if nsh_core::element::engine_context::<crate::TerminalPastePaths>().is_some() {
        return Ok(DialogSelection::Unsupported);
    }
    use nsh_core::file_dialog::FileDialog;
    classify_dialog_result(FileDialog::new().open_files().await)
}

pub(super) async fn pick_upload(scope: Arc<Scope>) -> Result<DialogUpload, String> {
    match open_attachment_dialog().await? {
        DialogSelection::Unsupported => Ok(DialogUpload::Unsupported),
        DialogSelection::Cancelled => Ok(DialogUpload::Cancelled),
        DialogSelection::Files(paths) => Ok(DialogUpload::Intake(Instance::new(
            UploadIntake::begin_paths(scope, paths),
        ))),
    }
}

pub(super) async fn pick_staged(owner: Arc<Owner>) -> Result<DialogStaged, String> {
    match open_attachment_dialog().await? {
        DialogSelection::Unsupported => Ok(DialogStaged::Unsupported),
        DialogSelection::Cancelled => Ok(DialogStaged::Cancelled),
        DialogSelection::Files(paths) => {
            let snapshots = execute(owner.clone(), async move {
                tokio::task::spawn_blocking(move || {
                    paths
                        .into_iter()
                        .map(|path| SelectedFile::Resolved(path).capture())
                        .collect::<Result<Vec<_>, _>>()
                })
                .await
                .map_err(|error| format!("Selected file worker failed: {error}"))?
            })
            .await?;
            Ok(DialogStaged::Files(
                snapshots
                    .into_iter()
                    .map(|snapshot| staged_file(owner.clone(), snapshot))
                    .collect(),
            ))
        }
    }
}

#[class]
impl StagedFile {
    #[getter]
    pub fn id(&self) -> String {
        self.id.to_string()
    }

    pub fn metadata(&self) -> JsonValue {
        self.snapshot.metadata()
    }

    /// Selects this snapshot's bytes for the renderer, so they stay out of the JS heap.
    pub fn image_uri(&self) -> Option<String> {
        has_preview(&self.snapshot).then(|| {
            format!(
                "{STAGED_IMAGE_PREFIX}{}/{}",
                self.owner.client().source().state_domain,
                self.id
            )
        })
    }
}

impl Drop for StagedFile {
    fn drop(&mut self) {
        self.owner
            .staged_images
            .lock()
            .expect("staged images")
            .remove(&self.id);
    }
}

pub(super) const STAGED_IMAGE_PREFIX: &str = "asset:/staged-image/";

/// Selection accepts any size, but reading a preview copies the whole snapshot.
fn has_preview(snapshot: &FileSnapshot) -> bool {
    let contents = snapshot.contents();
    contents.len() as u64 <= MAX_BYTES
        && sniff_mime(contents).is_some_and(|mime| mime.starts_with("image/"))
}

pub(super) fn staged_image(owner: &Owner, id: &str) -> Result<Vec<u8>, String> {
    let id = Uuid::parse_str(id).map_err(|_| "Invalid staged image selector")?;
    let snapshot = owner
        .staged_images
        .lock()
        .expect("staged images")
        .get(&id)
        .cloned()
        .ok_or("The staged image was removed")?;
    Ok(snapshot.contents().to_vec())
}

pub(super) async fn stage_intake(
    owner: Arc<Owner>,
    input: IntakeInput,
) -> Result<StagedIntake, String> {
    let selection = execute(owner.clone(), async move {
        tokio::task::spawn_blocking(move || stage_selection(input))
            .await
            .map_err(|error| format!("Selected file worker failed: {error}"))?
    })
    .await?;
    Ok(match selection {
        Selection::Text(text) => Selection::Text(text),
        Selection::Files(files) => Selection::Files(
            files
                .into_iter()
                .map(|file| staged_file(owner.clone(), file))
                .collect(),
        ),
    })
}

fn stage_selection(input: IntakeInput) -> Result<Selection<Arc<FileSnapshot>>, String> {
    match select(input)? {
        Selection::Text(text) => Ok(Selection::Text(text)),
        Selection::Files(files) => files
            .into_iter()
            .map(SelectedFile::capture)
            .collect::<Result<Vec<_>, _>>()
            .map(Selection::Files),
    }
}

pub(super) fn staged_file(owner: Arc<Owner>, snapshot: Arc<FileSnapshot>) -> Instance<StagedFile> {
    let id = Uuid::new_v4();
    if has_preview(&snapshot) {
        owner
            .staged_images
            .lock()
            .expect("staged images")
            .insert(id, snapshot.clone());
    }
    Instance::new(StagedFile {
        id,
        owner,
        snapshot,
    })
}

/// A subscription to this Client's journal invalidations, not another Host call.
#[class]
pub struct UploadSubscription {
    scope: Arc<Scope>,
    updates: Arc<Mutex<UploadWatch>>,
    closed: CancellationToken,
}

struct UploadWatch {
    receiver: watch::Receiver<()>,
    initial: bool,
}

impl UploadSubscription {
    pub(super) fn new(scope: Arc<Scope>) -> Self {
        let receiver = scope.owner.client().watch_uploads();
        Self {
            scope,
            updates: Arc::new(Mutex::new(UploadWatch {
                receiver,
                initial: true,
            })),
            closed: CancellationToken::new(),
        }
    }
}

impl Drop for UploadSubscription {
    fn drop(&mut self) {
        self.closed.cancel();
    }
}

#[class]
impl UploadSubscription {
    /// Read the original journal initially and after each invalidation.
    pub async fn next(this: Instance<Self>) -> Result<JsonValue, String> {
        let (scope, updates, closed) = this.with(|watch| {
            (
                watch.scope.clone(),
                watch.updates.clone(),
                watch.closed.clone(),
            )
        });
        drop(this);
        // Waiting observes no native IO and owns no launcher task. An idle UI
        // subscription must not keep Bindings::close waiting for another upload.
        let mut updates = updates.lock().await;
        if !updates.initial {
            tokio::select! {
                biased;
                () = closed.cancelled() => return Ok(JsonValue::Null),
                changed = updates.receiver.changed() => {
                    if changed.is_err() { return Ok(JsonValue::Null); }
                }
            }
        }
        if closed.is_cancelled() {
            return Ok(JsonValue::Null);
        }
        updates.initial = false;
        // Mark before reading. A journal write during the query wakes the next call.
        updates.receiver.borrow_and_update();
        drop(updates);
        execute(scope.owner.clone(), async move {
            let client = scope.client.local(&scope.owner).await?;
            let operations = client
                .pending_uploads(&scope.session, scope.draft_slot)
                .await?;
            serde_json::to_value(operations).map_err(|error| error.to_string())
        })
        .await
    }

    /// Closing observation never cancels the original upload or waits for next().
    pub fn close(&self) {
        self.closed.cancel();
    }
}

/// Props carry the actual native instance, rather than an ID resolved in a table.
#[derive(Clone, Debug)]
pub(super) struct AttachmentScope(Instance<ScopedHost>);

impl PartialEq for AttachmentScope {
    fn eq(&self, other: &Self) -> bool {
        self.0.ptr_eq(&other.0)
    }
}

impl JsValue for AttachmentScope {
    fn ts_type(types: &mut TsTypes) -> String {
        <Instance<ScopedHost> as Arg>::ts_type(types)
    }
    fn from_js(value: JsIn<'_>) -> Result<Self, PropError> {
        <Instance<ScopedHost> as Arg>::from_js(value).map(Self)
    }
    fn to_js<'a>(&self, host: &'a dyn JsHost) -> Result<JsOwned<'a>, PropError> {
        <Instance<ScopedHost> as Ret>::into_js(self.0.clone(), host)
    }
}

#[derive(Clone, Debug, PartialEq, Props)]
pub(super) struct AttachmentPickerProps {
    pub client: Prop<Option<AttachmentScope>>,
    pub path_label: Prop<String>,
    pub path_placeholder: Prop<String>,
    pub upload_label: Prop<String>,
    pub uploading_label: Prop<String>,
    pub text_style: Prop<element::TextPartStyle>,
    pub border_color: Prop<Hsla>,
    #[prop(default)]
    pub button_radius: Prop<Option<f32>>,
    #[prop(default)]
    pub visible: Prop<bool>,
    #[prop(default)]
    pub disabled: Prop<bool>,
}

#[derive(Clone, Debug, PartialEq, Event)]
pub(super) enum AttachmentPickerEvent {
    #[args(event)]
    Status(JsonValue),
}

/// A native private-path input; only an actual press or Enter admits a file read.
/// Keep the component mounted per session; visible only controls its inner views.
#[component]
pub(super) fn AttachmentPicker(
    props: AttachmentPickerProps,
    cx: element::Scope<AttachmentPickerEvent>,
) -> impl IntoElement {
    let path = signal(String::new());
    let busy = signal(false);
    let observer_owner = element::Owner::current();
    let begin: Rc<dyn Fn()> = Rc::new(move || {
        if busy.get_untracked() || props.disabled.get_untracked() || !props.visible.get_untracked()
        {
            return;
        }
        let Some(client) = props.client.get_untracked() else {
            return;
        };
        let scope = client.0.with(|client| client.scope.clone());
        let selected = path.get_untracked();
        let selected = selected.trim();
        if selected.is_empty() {
            return;
        }
        let files = nsh_core::platform::clipboard::files_from_text(selected)
            .unwrap_or_else(|| vec![selected.to_owned()]);
        busy.set(true);
        let intake = UploadIntake::begin(scope, IntakeInput::Files { paths: files });
        // Inner views may hide while IO continues. Observe under the component root.
        observer_owner.run(|| {
            element::spawn(async move {
                while let Some(update) = intake.next_update().await {
                    cx.emit(AttachmentPickerEvent::Status(update));
                }
                busy.set(false);
            });
        });
    });
    let idiom = element::idiom();
    let is_terminal = matches!(idiom, Idiom::Terminal);
    let is_touch = matches!(idiom, Idiom::Phone | Idiom::Pad);
    let control_height = if is_terminal {
        16.0
    } else if is_touch {
        32.0
    } else {
        26.0
    };
    view()
        .inline_style(move || element::Style::from(props.text_style.get()))
        .child(when(props.visible, move || {
            let submit = begin.clone();
            let click = begin.clone();
            view()
                .flex_row()
                .flex_wrap()
                .items_center()
                .w_full()
                .min_w_0()
                .gap(px(6.0))
                .child(
                    input()
                        .value(path)
                        .placeholder(move || props.path_placeholder.get())
                        .label(move || props.path_label.get())
                        .auto_focus(!is_touch)
                        .readonly(move || busy.get() || props.disabled.get())
                        .on_change(move |value: &str| path.set(value.to_owned()))
                        .on_submit(move |value: &str| {
                            path.set(value.to_owned());
                            submit();
                        })
                        .flex_1()
                        .min_w(px(if is_terminal { 96.0 } else { 110.0 }))
                        .h(px(control_height))
                        .px_1(),
                )
                .child(
                    Button::element(ButtonProps {
                        disabled: Prop::bind(move || {
                            busy.get() || props.disabled.get() || path.get().trim().is_empty()
                        }),
                        accessibility_label: Prop::bind(move || {
                            Some(props.upload_label.get().into())
                        }),
                        ..Default::default()
                    })
                    .on_event(move |event: &ButtonEvent| {
                        if matches!(event, ButtonEvent::Press) {
                            click();
                        }
                    })
                    .child(
                        text(move || {
                            if busy.get() {
                                props.uploading_label.get()
                            } else {
                                props.upload_label.get()
                            }
                        })
                        .truncate(),
                    )
                    .flex_shrink(1.0)
                    .max_w_full()
                    .min_w_0()
                    .overflow_hidden()
                    .h(px(control_height))
                    .px(px(if is_terminal { 8.0 } else { 10.0 }))
                    .items_center()
                    .justify_center()
                    .border_1()
                    .border_color(move || AdaptiveColor::from(props.border_color.get()))
                    .rounded(px(props
                        .button_radius
                        .get()
                        .unwrap_or(if is_terminal { 4.0 } else { 8.0 }))),
                )
        }))
}

fn status(id: Uuid, kind: &str, name: &str, error: Option<&str>) -> JsonValue {
    let mut value = serde_json::json!({"operationId": id, "kind": kind, "name": name});
    if let Some(error) = error {
        value["error"] = error.into();
    }
    value
}

#[class]
pub struct UploadIntake {
    updates: Arc<Mutex<mpsc::UnboundedReceiver<JsonValue>>>,
    closed: CancellationToken,
}

#[derive(Clone)]
struct Updates {
    sender: mpsc::UnboundedSender<JsonValue>,
    closed: CancellationToken,
}
impl Updates {
    fn emit(&self, value: JsonValue) {
        if !self.closed.is_cancelled() {
            let _ = self.sender.send(value);
        }
    }
}

pub enum Selection<T> {
    Text(String),
    Files(Vec<T>),
}

enum SelectedFile {
    Path(String),
    Resolved(PathBuf),
    Bytes(RichEditorFile),
    Snapshot(Arc<FileSnapshot>),
}

impl SelectedFile {
    fn name(&self) -> String {
        match self {
            Self::Path(path) => display_name(path),
            Self::Resolved(path) => path
                .file_name()
                .map(|name| clean_name(&name.to_string_lossy()))
                .unwrap_or_else(|| "Selected file".into()),
            Self::Bytes(file) => clean_name(&file.name),
            Self::Snapshot(snapshot) => snapshot.metadata()["name"]
                .as_str()
                .map(clean_name)
                .expect("snapshot name"),
        }
    }

    /// Called only on an admitted blocking worker.
    fn capture(self) -> Result<Arc<FileSnapshot>, String> {
        match self {
            Self::Path(selected) => {
                let path = crate::attachment_paths::resolve(&[selected])?
                    .into_iter()
                    .next()
                    .expect("one selected path");
                read_selected(&path).map_err(|error| error.to_string())
            }
            Self::Resolved(path) => read_selected(&path).map_err(|error| error.to_string()),
            Self::Bytes(file) => {
                let mut name = clean_name(&file.name);
                let bitmap = file.mime == "image/bmp";
                if bitmap {
                    let stem = name
                        .rsplit_once('.')
                        .map_or(name.as_str(), |(stem, _)| stem);
                    name = format!("{stem}.png");
                }
                let mut writer = FileSnapshotWriter::new(&name)
                    .map_err(|error| format!("Capture pasted file: {error}"))?;
                if bitmap {
                    image::load_from_memory_with_format(&file.data, ImageFormat::Bmp)
                        .map_err(|error| format!("Decode pasted bitmap: {error}"))?
                        .write_with_encoder(PngEncoder::new(&mut writer))
                        .map_err(|error| format!("Encode pasted bitmap: {error}"))?;
                } else {
                    writer
                        .write_all(&file.data)
                        .map_err(|error| format!("Capture pasted file: {error}"))?;
                }
                writer
                    .finish()
                    .map_err(|error| format!("Capture pasted file: {error}"))
            }
            Self::Snapshot(snapshot) => Ok(snapshot),
        }
    }
}

enum PathProbe {
    Missing,
    File,
    Dir,
}

fn probe_path(path: &std::path::Path) -> PathProbe {
    match std::fs::metadata(path) {
        Ok(meta) if meta.is_dir() => PathProbe::Dir,
        Ok(_) => PathProbe::File,
        Err(error)
            if matches!(
                error.kind(),
                std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
            ) =>
        {
            PathProbe::Missing
        }
        Err(_) => PathProbe::File,
    }
}

fn pasted_text_paths(
    paths: Vec<String>,
    fallback_text: String,
) -> Result<Selection<SelectedFile>, String> {
    let Ok(resolved) = crate::attachment_paths::resolve(&paths) else {
        return Ok(Selection::Text(fallback_text));
    };
    let mut has_dir = false;
    for path in &resolved {
        match probe_path(path) {
            PathProbe::Missing => return Ok(Selection::Text(fallback_text)),
            PathProbe::Dir => has_dir = true,
            PathProbe::File => {}
        }
    }
    if has_dir {
        return resolved
            .iter()
            .map(|path| {
                path.to_str()
                    .ok_or_else(|| "The pasted path is not valid Unicode".to_owned())
            })
            .collect::<Result<Vec<_>, _>>()
            .map(|joined| Selection::Text(joined.join("\n")));
    }
    Ok(Selection::Files(
        paths.into_iter().map(SelectedFile::Path).collect(),
    ))
}

/// Interpret the source once, before either staging or uploading its files.
/// All path checks and system clipboard reads run on a blocking worker.
fn select(input: IntakeInput) -> Result<Selection<SelectedFile>, String> {
    let pasted_paths = |paths: Vec<String>| {
        if let Some(text) = crate::attachment_paths::pasted_directories(&paths)? {
            Ok(Selection::Text(text))
        } else {
            Ok(Selection::Files(
                paths.into_iter().map(SelectedFile::Path).collect(),
            ))
        }
    };
    match input {
        IntakeInput::Files { paths } => Ok(Selection::Files(
            paths.into_iter().map(SelectedFile::Path).collect(),
        )),
        IntakeInput::Paste {
            uris,
            files,
            fallback_text,
        } => {
            if uris.is_empty() {
                Ok(Selection::Files(
                    files.into_iter().map(SelectedFile::Bytes).collect(),
                ))
            } else if files.is_empty() {
                if let Some(fallback) = fallback_text {
                    pasted_text_paths(uris, fallback)
                } else {
                    pasted_paths(uris)
                }
            } else if let Some(text) = crate::attachment_paths::pasted_directories(&uris)? {
                Ok(Selection::Text(text))
            } else {
                Ok(Selection::Files(
                    uris.into_iter()
                        .map(SelectedFile::Path)
                        .chain(files.into_iter().map(SelectedFile::Bytes))
                        .collect(),
                ))
            }
        }
        IntakeInput::Clipboard => match crate::clipboard::read()? {
            crate::clipboard::Selection::Files(paths) => pasted_paths(paths),
            crate::clipboard::Selection::Image(snapshot) => {
                Ok(Selection::Files(vec![SelectedFile::Snapshot(snapshot)]))
            }
            crate::clipboard::Selection::Text(text) => {
                if let Some(paths) = nsh_core::platform::clipboard::files_from_text(&text) {
                    pasted_text_paths(paths, text)
                } else {
                    Ok(Selection::Text(text))
                }
            }
            crate::clipboard::Selection::Empty => Ok(Selection::Files(vec![])),
        },
    }
}

impl UploadIntake {
    pub(super) fn staged(scope: Arc<Scope>, file: Instance<StagedFile>) -> Result<Self, String> {
        let snapshot = file
            .with(|file| Arc::ptr_eq(&file.owner, &scope.owner).then(|| file.snapshot.clone()))
            .ok_or("Selected file belongs to a different client")?;
        let (sender, receiver) = mpsc::unbounded_channel();
        let closed = CancellationToken::new();
        let updates = Updates {
            sender,
            closed: closed.clone(),
        };
        let failed = updates.clone();
        let id = Uuid::new_v4();
        let name = snapshot.metadata()["name"]
            .as_str()
            .map(clean_name)
            .unwrap_or_else(|| "Selected file".into());
        let worker_name = name.clone();
        let owner = scope.owner.clone();
        let admitted = owner.spawn(async move {
            match scope.client.local(&scope.owner).await {
                Ok(client) => settle(scope, client, snapshot, id, &worker_name, &updates).await,
                Err(error) => updates.emit(status(id, "failed", &worker_name, Some(&error))),
            }
        });
        if let Err(error) = admitted {
            failed.emit(status(id, "failed", &name, Some(&error)));
        }
        Ok(Self {
            updates: Arc::new(Mutex::new(receiver)),
            closed,
        })
    }
    pub(super) fn begin(scope: Arc<Scope>, input: IntakeInput) -> Self {
        let (sender, receiver) = mpsc::unbounded_channel();
        let closed = CancellationToken::new();
        let updates = Updates {
            sender,
            closed: closed.clone(),
        };
        let failed = updates.clone();
        let id = Uuid::new_v4();
        let failed_name = match &input {
            IntakeInput::Files { paths } => Some(
                paths
                    .first()
                    .map(|path| display_name(path))
                    .unwrap_or_else(|| "Selected file".into()),
            ),
            IntakeInput::Clipboard | IntakeInput::Paste { .. } => None,
        };
        let worker_failed_name = failed_name.clone();
        let owner = scope.owner.clone();
        let admitted = owner.spawn(async move {
            if let Err(error) = intake(scope, input, &updates).await {
                updates.emit(match &worker_failed_name {
                    Some(name) => status(id, "failed", name, Some(&error)),
                    None => serde_json::json!({"kind": "notice", "error": error}),
                });
            }
        });
        if let Err(error) = admitted {
            failed.emit(match &failed_name {
                Some(name) => status(id, "failed", name, Some(&error)),
                None => serde_json::json!({"kind": "notice", "error": error}),
            });
        }
        Self {
            updates: Arc::new(Mutex::new(receiver)),
            closed,
        }
    }
    pub(super) fn begin_paths(scope: Arc<Scope>, paths: Vec<PathBuf>) -> Self {
        let (sender, receiver) = mpsc::unbounded_channel();
        let closed = CancellationToken::new();
        let updates = Updates {
            sender,
            closed: closed.clone(),
        };
        let failed = updates.clone();
        let id = Uuid::new_v4();
        let failed_name = paths
            .first()
            .and_then(|path| path.file_name())
            .map(|name| clean_name(&name.to_string_lossy()))
            .unwrap_or_else(|| "Selected file".into());
        let worker_failed_name = failed_name.clone();
        let files: Vec<SelectedFile> = paths.into_iter().map(SelectedFile::Resolved).collect();
        let owner = scope.owner.clone();
        let admitted = owner.spawn(async move {
            match scope.client.local(&scope.owner).await {
                Ok(client) => upload_files(scope, client, files, &updates).await,
                Err(error) => updates.emit(status(id, "failed", &worker_failed_name, Some(&error))),
            }
        });
        if let Err(error) = admitted {
            failed.emit(status(id, "failed", &failed_name, Some(&error)));
        }
        Self {
            updates: Arc::new(Mutex::new(receiver)),
            closed,
        }
    }
    async fn next_update(&self) -> Option<JsonValue> {
        next_update(self.updates.clone(), self.closed.clone()).await
    }
}
impl Drop for UploadIntake {
    fn drop(&mut self) {
        self.closed.cancel();
    }
}
#[class]
impl UploadIntake {
    /// Observe metadata for the already admitted original selection and upload.
    pub async fn next(this: Instance<Self>) -> Result<JsonValue, String> {
        let (updates, closed) = this.with(|intake| (intake.updates.clone(), intake.closed.clone()));
        drop(this);
        Ok(next_update(updates, closed)
            .await
            .unwrap_or(JsonValue::Null))
    }
    /// End observation. The original owner continues reading and settling uploads.
    pub fn close(&self) {
        self.closed.cancel();
    }
}
async fn next_update(
    updates: Arc<Mutex<mpsc::UnboundedReceiver<JsonValue>>>,
    closed: CancellationToken,
) -> Option<JsonValue> {
    let mut updates = tokio::select! {
        biased;
        () = closed.cancelled() => return None,
        updates = updates.lock() => updates,
    };
    tokio::select! {
        biased;
        () = closed.cancelled() => None,
        update = updates.recv() => update,
    }
}

async fn intake(scope: Arc<Scope>, input: IntakeInput, updates: &Updates) -> Result<(), String> {
    let client = scope.client.local(&scope.owner).await?;
    let selected = tokio::task::spawn_blocking(move || select(input))
        .await
        .map_err(|error| format!("Attachment input worker failed: {error}"))??;
    match selected {
        Selection::Text(text) => {
            updates.emit(serde_json::json!({"kind": "text", "text": text}));
        }
        Selection::Files(files) => upload_files(scope, client, files, updates).await,
    }
    Ok(())
}

async fn upload_files(
    scope: Arc<Scope>,
    client: Client,
    files: Vec<SelectedFile>,
    updates: &Updates,
) {
    for selected in files {
        let id = Uuid::new_v4();
        let name = selected.name();
        updates.emit(status(id, "reading", &name, None));
        let captured = tokio::task::spawn_blocking(move || selected.capture())
            .await
            .map_err(|error| format!("Selected file worker failed: {error}"))
            .and_then(|result| result);
        match captured {
            Ok(snapshot) => {
                let name = snapshot.metadata()["name"]
                    .as_str()
                    .map(clean_name)
                    .unwrap_or(name);
                settle(scope.clone(), client.clone(), snapshot, id, &name, updates).await;
            }
            Err(error) => updates.emit(status(id, "failed", &name, Some(&error))),
        }
    }
}

async fn settle(
    scope: Arc<Scope>,
    client: Client,
    snapshot: Arc<FileSnapshot>,
    id: Uuid,
    name: &str,
    updates: &Updates,
) {
    let result = upload(scope, client, snapshot, id, name, updates).await;
    match result {
        Ok(()) => updates.emit(status(id, "complete", name, None)),
        Err(error) => updates.emit(status(id, "failed", name, Some(&error))),
    }
}
async fn upload(
    scope: Arc<Scope>,
    client: Client,
    snapshot: Arc<FileSnapshot>,
    id: Uuid,
    name: &str,
    updates: &Updates,
) -> Result<(), String> {
    updates.emit(status(id, "uploading", name, None));
    let mutation = client
        .upload_attachment(id, &scope.session, scope.draft_slot, snapshot)
        .await?;
    mutation.prepare().await?;
    mutation.confirm().await?;
    Ok(())
}
fn display_name(path: &str) -> String {
    if let Ok(uri) = url::Url::parse(path)
        && uri.scheme() == "file"
    {
        let name = uri
            .path()
            .trim_end_matches('/')
            .rsplit('/')
            .next()
            .unwrap_or_default();
        return clean_name(&percent_encoding::percent_decode_str(name).decode_utf8_lossy());
    }
    let bytes = path.as_bytes();
    if let Some(unc) = path.strip_prefix("\\\\") {
        let mut parts = unc
            .trim_end_matches(['/', '\\'])
            .split(['/', '\\'])
            .filter(|part| !part.is_empty());
        let _ = (parts.next(), parts.next());
        return clean_name(parts.next_back().unwrap_or_default());
    }
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        return clean_name(
            path[2..]
                .trim_end_matches(['/', '\\'])
                .rsplit(['/', '\\'])
                .next()
                .unwrap_or_default(),
        );
    }
    std::path::Path::new(path)
        .file_name()
        .map(|name| clean_name(&name.to_string_lossy()))
        .unwrap_or_else(|| "Selected file".into())
}
fn clean_name(name: &str) -> String {
    let name: String = name.chars().filter(|ch| !ch.is_control()).collect();
    if name.is_empty() {
        "Selected file".into()
    } else {
        name
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn terminal_text_paste_falls_back_to_original_text_when_paths_are_missing_or_invalid() {
        let missing = select(IntakeInput::Paste {
            uris: vec!["file:///definitely-missing-maka-path/api/v1/users".into()],
            files: vec![],
            fallback_text: Some("/definitely-missing-maka-path/api/v1/users".into()),
        })
        .unwrap();
        assert!(matches!(
            missing,
            Selection::Text(ref text) if text == "/definitely-missing-maka-path/api/v1/users"
        ));

        let invalid = select(IntakeInput::Paste {
            uris: vec!["file://88x45h=EY:507Zr4=Tkpw26xm6TQ9@/".into()],
            files: vec![],
            fallback_text: Some("//88x45h=EY:507Zr4=Tkpw26xm6TQ9@".into()),
        })
        .unwrap();
        assert!(matches!(
            invalid,
            Selection::Text(ref text) if text == "//88x45h=EY:507Zr4=Tkpw26xm6TQ9@"
        ));

        let native_invalid = select(IntakeInput::Paste {
            uris: vec!["file://88x45h=EY:507Zr4=Tkpw26xm6TQ9@/".into()],
            files: vec![],
            fallback_text: None,
        });
        assert!(matches!(native_invalid, Err(ref error) if error.starts_with("Invalid file URI:")));
    }

    #[test]
    fn terminal_text_paste_attaches_existing_files_and_unwraps_existing_directories() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("note.txt");
        std::fs::write(&file, b"hello").unwrap();

        let file_uri = nsh_core::platform::clipboard::file_url(file.to_str().unwrap());
        let selected_file = select(IntakeInput::Paste {
            uris: vec![file_uri],
            files: vec![],
            fallback_text: Some(format!("'{}'", file.display())),
        })
        .unwrap();
        assert!(matches!(selected_file, Selection::Files(ref items) if items.len() == 1));

        let dir_uri = nsh_core::platform::clipboard::file_url(dir.path().to_str().unwrap());
        let selected_dir = select(IntakeInput::Paste {
            uris: vec![dir_uri],
            files: vec![],
            fallback_text: Some(format!("'{}'", dir.path().display())),
        })
        .unwrap();
        assert!(matches!(
            selected_dir,
            Selection::Text(ref text) if text == &dir.path().display().to_string()
        ));
    }

    #[test]
    fn native_file_dialog_classification_distinguishes_cancel_unsupported_and_errors() {
        assert_eq!(
            classify_dialog_result(Ok(Vec::new())).unwrap(),
            DialogSelection::Cancelled
        );
        assert_eq!(
            classify_dialog_result(Err(NO_FILE_DIALOGS_ERROR.to_owned())).unwrap(),
            DialogSelection::Unsupported
        );
        let paths = vec![PathBuf::from("/tmp/a.png"), PathBuf::from("/tmp/b.txt")];
        assert_eq!(
            classify_dialog_result(Ok(paths.clone())).unwrap(),
            DialogSelection::Files(paths)
        );
        let err = classify_dialog_result(Err("dialog boom".to_owned())).unwrap_err();
        assert_eq!(err, "dialog boom");
    }

    #[test]
    fn resolved_dialog_file_captures_snapshot_and_cleans_display_name() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("report.txt");
        std::fs::write(&file, b"hello attachment").unwrap();

        let selected = SelectedFile::Resolved(file);
        assert_eq!(selected.name(), "report.txt");
        let snapshot = selected.capture().unwrap();
        assert_eq!(snapshot.contents(), b"hello attachment");
        assert_eq!(snapshot.metadata()["name"], "report.txt");
    }
}

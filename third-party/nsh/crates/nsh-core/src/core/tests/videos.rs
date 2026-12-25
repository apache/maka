//! A `<Video>` given a `data:` URI or a blob's bytes mounts the path of a
//! temporary file (`video_source.rs`, `temp_media.rs`).

use std::{
    fs,
    path::{Path, PathBuf},
    sync::atomic::{AtomicUsize, Ordering},
    time::{Duration, Instant},
};

use super::*;
use crate::{
    ImageSource, NativeProps, PayloadValue,
    core::temp_media::{self, Session},
    element::{AppDirs, EngineContext},
};

const A: &str = "data:video/mp4;base64,AAECAw==";
const B: &str = "data:video/webm;base64,BAUG";

/// An app cache directory of the test's own.
pub(super) struct Cache(pub(super) PathBuf);

impl Cache {
    pub(super) fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!(
            "nsh-videos-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    pub(super) fn context(&self) -> EngineContext {
        EngineContext::default().with(AppDirs {
            cache_dir: Some(self.0.clone()),
            ..Default::default()
        })
    }

    /// The media files of every session.
    pub(super) fn files(&self) -> Vec<PathBuf> {
        let entries = |dir: &Path| {
            fs::read_dir(dir)
                .into_iter()
                .flatten()
                .flatten()
                .map(|e| e.path())
                .collect::<Vec<_>>()
        };
        entries(&self.0.join("media"))
            .iter()
            .flat_map(|session| entries(session))
            .collect()
    }
}

impl Drop for Cache {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn video() -> Core<FakeEngine> {
    let mut c = core();
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 2,
                tag: Tag::Video,
            },
            Op::Listen {
                id: 2,
                event: EventKind::Error,
                enabled: true,
            },
            Op::Insert {
                parent: ROOT_ID,
                child: 2,
                before: None,
            },
        ],
    );
    c.commit().unwrap();
    c
}

fn src(uri: &str) -> Op {
    Op::SetProp {
        id: 2,
        prop: Prop::Native(NativeProp::Src(Some(uri.into()))),
    }
}

fn blob(uri: &str, bytes: Vec<u8>) -> Op {
    Op::SetProp {
        id: 2,
        prop: Prop::Source(Some(ImageSource {
            uri: uri.into(),
            data: Some(bytes.into()),
            ..Default::default()
        })),
    }
}

fn seek(time: f64) -> Op {
    Op::Command {
        id: 2,
        command: Command::Seek(time),
    }
}

fn items(c: &mut Core<FakeEngine>) -> Vec<MountItem> {
    c.commit().map_or_else(Vec::new, |batch| batch.items)
}

fn sources(items: &[MountItem]) -> Vec<Option<String>> {
    items
        .iter()
        .filter_map(|i| match i {
            MountItem::NativeProps {
                props: NativeProps::Video(p),
                ..
            } => Some(p.source.as_deref().map(str::to_owned)),
            _ => None,
        })
        .collect()
}

fn seeks(items: &[MountItem]) -> Vec<f64> {
    items
        .iter()
        .filter_map(|i| match i {
            MountItem::Command {
                command: Command::Seek(t),
                ..
            } => Some(*t),
            _ => None,
        })
        .collect()
}

/// Runs the core's tasks until `done`, collecting what it mounts.
fn run_until(
    c: &mut Core<FakeEngine>,
    mut done: impl FnMut(&[MountItem]) -> bool,
) -> Vec<MountItem> {
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut out = Vec::new();
    loop {
        c.run_component_tasks();
        out.extend(items(c));
        if done(&out) {
            return out;
        }
        assert!(Instant::now() < deadline, "timed out: {out:?}");
        std::thread::sleep(Duration::from_millis(2));
    }
}

/// Runs until the video has a source, and gives it.
fn ready(c: &mut Core<FakeEngine>) -> (String, Vec<MountItem>) {
    let items = run_until(c, |items| sources(items).iter().any(Option::is_some));
    let path = sources(&items).into_iter().flatten().next_back().unwrap();
    (path, items)
}

fn error_of(c: &mut Core<FakeEngine>) -> Vec<(&'static str, PayloadValue)> {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        c.run_component_tasks();
        let _ = c.commit();
        for event in js_events(c) {
            if let (2, EventKind::Error, EventPayload::Map(fields)) = event {
                return fields;
            }
        }
        assert!(Instant::now() < deadline, "no error");
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn message(fields: &[(&'static str, PayloadValue)]) -> String {
    match fields.iter().find(|(k, _)| *k == "message") {
        Some((_, PayloadValue::Str(message))) => message.to_string(),
        _ => panic!("no message: {fields:?}"),
    }
}

#[test]
fn a_data_uri_is_mounted_as_a_file_of_its_bytes() {
    let cache = Cache::new();
    let _entered = cache.context().enter();
    let mut c = video();
    apply(&mut c, vec![src(A)]);
    // Nothing to load while the file is written, and never the URI.
    let pending = items(&mut c);
    assert!(sources(&pending).iter().all(Option::is_none), "{pending:?}");
    let (path, _) = ready(&mut c);
    assert!(
        Path::new(&path).starts_with(cache.0.join("media")),
        "{path}"
    );
    assert!(path.ends_with(".mp4"), "{path}");
    assert_eq!(fs::read(&path).unwrap(), [0, 1, 2, 3]);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = |p: &Path| fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(Path::new(&path)), 0o600);
        assert_eq!(mode(Path::new(&path).parent().unwrap()), 0o700);
    }
}

#[test]
fn a_blobs_bytes_are_mounted_as_a_file_of_its_type() {
    let cache = Cache::new();
    let _entered = cache.context().enter();
    let mut c = video();
    apply(
        &mut c,
        vec![blob("blob:nsh://app/1#nsh-type=video/webm", vec![7, 8])],
    );
    let (path, _) = ready(&mut c);
    assert!(path.ends_with(".webm"), "{path}");
    assert_eq!(fs::read(&path).unwrap(), [7, 8]);
    // Revoked and set again, the URL arrives without bytes: nothing changes.
    apply(&mut c, vec![src("blob:nsh://app/1")]);
    assert_eq!(sources(&items(&mut c)), []);
    assert!(Path::new(&path).exists());
}

#[test]
fn the_last_seek_waits_for_the_file() {
    let cache = Cache::new();
    let _entered = cache.context().enter();
    let mut c = video();
    apply(&mut c, vec![src(A), seek(1.0), seek(2.0)]);
    assert_eq!(seeks(&items(&mut c)), Vec::<f64>::new());
    let (_, items) = ready(&mut c);
    assert_eq!(seeks(&items), [2.0_f64]);
    let at = |f: fn(&MountItem) -> bool| items.iter().position(f).unwrap();
    assert!(
        at(|i| matches!(i, MountItem::NativeProps { .. }))
            < at(|i| matches!(i, MountItem::Command { .. })),
        "{items:?}"
    );
}

#[test]
fn a_source_changed_while_pending_drops_the_earlier_file() {
    let cache = Cache::new();
    let _entered = cache.context().enter();
    let mut c = video();
    apply(&mut c, vec![src(A), seek(1.0), src(B)]);
    let (path, items) = ready(&mut c);
    assert!(path.ends_with(".webm"), "{path}");
    assert_eq!(sources(&items).into_iter().flatten().count(), 1);
    assert_eq!(seeks(&items), Vec::<f64>::new());
    run_until(&mut c, |_| cache.files() == [PathBuf::from(&path)]);
}

#[test]
fn the_same_source_again_writes_nothing() {
    let cache = Cache::new();
    let _entered = cache.context().enter();
    let mut c = video();
    apply(&mut c, vec![src(A), src(A)]);
    let (path, _) = ready(&mut c);
    apply(&mut c, vec![src(A)]);
    assert_eq!(sources(&items(&mut c)), []);
    assert_eq!(c.videos_written(), 1);
    assert_eq!(cache.files(), [PathBuf::from(path)]);
}

#[test]
fn a_file_goes_with_its_source_its_node_and_its_core() {
    let cache = Cache::new();
    let _entered = cache.context().enter();
    let mut c = video();
    apply(&mut c, vec![src(A)]);
    ready(&mut c);
    apply(&mut c, vec![src("https://example.com/a.mp4")]);
    assert_eq!(
        sources(&items(&mut c)),
        [Some("https://example.com/a.mp4".into())]
    );
    assert!(cache.files().is_empty());

    apply(&mut c, vec![src(A)]);
    ready(&mut c);
    apply(&mut c, vec![Op::Release { id: 2 }]);
    assert!(cache.files().is_empty());
    drop(c);

    let mut c = video();
    apply(&mut c, vec![src(A)]);
    ready(&mut c);
    assert_eq!(cache.files().len(), 1);
    drop(c);
    let left: Vec<_> = fs::read_dir(cache.0.join("media"))
        .unwrap()
        .flatten()
        .collect();
    // No session is left, of either core.
    assert!(left.is_empty(), "{left:?}");
}

#[test]
fn a_refused_source_writes_nothing() {
    let cache = Cache::new();
    let _entered = cache.context().enter();
    let mut c = video();
    c.set_access(Arc::new(crate::access::Access {
        declared: crate::access::Capabilities::from_json(&serde_json::json!({})).unwrap(),
        granted: None,
    }));
    apply(&mut c, vec![blob("https://bank.example/a.mp4", vec![1])]);
    let fields = error_of(&mut c);
    assert!(message(&fields).starts_with("the video "), "{fields:?}");
    assert_eq!(c.videos_written(), 0);
    assert!(!cache.0.join("media").exists());
}

#[test]
fn a_data_uri_that_does_not_decode_fails() {
    let cache = Cache::new();
    let _entered = cache.context().enter();
    let mut c = video();
    apply(&mut c, vec![src("data:video/mp4;base64,@secret@")]);
    let fields = error_of(&mut c);
    assert!(!message(&fields).contains("secret"), "{fields:?}");
    assert!(cache.files().is_empty());
}

#[test]
fn a_file_that_cannot_be_written_fails() {
    let cache = Cache::new();
    fs::write(cache.0.join("media"), "in the way").unwrap();
    let _entered = cache.context().enter();
    let mut c = video();
    apply(&mut c, vec![src(A)]);
    let fields = error_of(&mut c);
    assert!(
        message(&fields).starts_with("cannot write the video"),
        "{fields:?}"
    );
}

#[test]
fn a_sweep_removes_dead_sessions_and_keeps_live_ones() {
    let cache = Cache::new();
    let root = cache.0.join("media");
    let live = Session::new(root.clone());
    let _file = live.write("mp4", &[1]).unwrap();
    let dead = root.join("00000000deadbeef");
    fs::create_dir_all(&dead).unwrap();
    fs::write(dead.join("1.mp4"), [2]).unwrap();
    fs::write(dead.with_extension("lock"), "").unwrap();
    temp_media::sweep(&root);
    assert!(!dead.exists());
    assert!(!dead.with_extension("lock").exists());
    assert_eq!(cache.files().len(), 1);
}

/// The cache directory is the app's too (`process.cacheDir`).
#[test]
fn a_sweep_keeps_the_apps_own_folders() {
    let cache = Cache::new();
    let root = cache.0.join("media");
    for name in ["song", "00000000DEADBEEF", "00000000deadbeef0"] {
        let dir = root.join(name);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("1.mp3"), [1]).unwrap();
        fs::write(dir.with_extension("lock"), "").unwrap();
    }
    temp_media::sweep(&root);
    for name in ["song", "00000000DEADBEEF", "00000000deadbeef0"] {
        assert!(root.join(name).join("1.mp3").exists(), "{name}");
        assert!(root.join(name).with_extension("lock").exists(), "{name}");
    }
}

//! The loader's contract: one read per source, priorities, cancellation,
//! the queue's bound, failures remembered, L3, and decodes at display size
//! shared by key.

use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
        mpsc,
    },
    time::Duration,
};

use super::*;
use crate::{
    ResizeMode,
    geometry::{Points, size},
    image::{Budget, Frames, Images, Natural, Request, Target, Want},
};

/// A loader of the test's own (the process's is shared by every test).
fn own_loader() -> &'static Loader {
    Box::leak(Box::new(Loader::default()))
}

/// Assets that block until released, logging the order they are read in.
#[derive(Clone, Default)]
struct Gate {
    started: Arc<Mutex<Vec<String>>>,
    /// By URI: the release of a read started, or the result of one to come.
    gates: Arc<Mutex<HashMap<String, Opening>>>,
}

enum Opening {
    Started(mpsc::Sender<Result<Vec<u8>, String>>),
    Opened(mpsc::Receiver<Result<Vec<u8>, String>>),
}

impl Gate {
    fn context(&self) -> Context {
        let gate = self.clone();
        Context {
            read_asset: Some(Arc::new(move |uri: &str| {
                let rx = {
                    let mut gates = gate.gates.lock().unwrap();
                    match gates.remove(uri) {
                        Some(Opening::Opened(rx)) => rx,
                        _ => {
                            let (tx, rx) = mpsc::channel();
                            gates.insert(uri.to_owned(), Opening::Started(tx));
                            rx
                        }
                    }
                };
                gate.started.lock().unwrap().push(uri.to_owned());
                rx.recv_timeout(Duration::from_secs(10))
                    .unwrap_or_else(|_| Err("never released".into()))
            })),
            ..Context::default()
        }
    }

    /// Lets the read of `uri` end with `result` (when it starts).
    fn open(&self, uri: &str, result: Result<Vec<u8>, String>) {
        let mut gates = self.gates.lock().unwrap();
        match gates.remove(uri) {
            Some(Opening::Started(tx)) => tx.send(result).unwrap(),
            _ => {
                let (tx, rx) = mpsc::channel();
                tx.send(result).unwrap();
                gates.insert(uri.to_owned(), Opening::Opened(rx));
            }
        }
    }

    fn started(&self) -> Vec<String> {
        self.started.lock().unwrap().clone()
    }

    fn wait_started(&self, n: usize) {
        for _ in 0..1000 {
            if self.started().len() >= n {
                return;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        panic!("{} reads started, not {n}", self.started().len());
    }
}

fn asset(context: &Context, uri: &str) -> Location {
    context.resolve(uri).unwrap()
}

/// Waits for `rx`'s next value.
fn next<T>(rx: &mpsc::Receiver<T>) -> T {
    rx.recv_timeout(Duration::from_secs(10)).expect("no result")
}

#[test]
fn one_read_per_source_however_many_wait() {
    let loader = own_loader();
    let gate = Gate::default();
    let context = gate.context();
    let (tx, rx) = mpsc::channel();
    let tickets: Vec<Ticket> = (0..3)
        .map(|i| {
            let tx = tx.clone();
            loader.read(
                asset(&context, "asset:/a.png"),
                &context,
                Priority::Normal,
                None,
                Box::new(move |r| tx.send((i, r.map(|b| b.to_vec()))).unwrap()),
            )
        })
        .collect();
    gate.wait_started(1);
    gate.open("asset:/a.png", Ok(b"png".to_vec()));
    let mut got: Vec<_> = (0..3).map(|_| next(&rx)).collect();
    got.sort_by_key(|(i, _)| *i);
    assert_eq!(
        got,
        [
            (0, Ok(b"png".to_vec())),
            (1, Ok(b"png".to_vec())),
            (2, Ok(b"png".to_vec()))
        ]
    );
    assert_eq!(gate.started(), ["asset:/a.png"]);
    drop(tickets);
    // Kept in L3: read again from memory, here and now.
    let (tx, rx) = mpsc::channel();
    loader
        .read(
            asset(&context, "asset:/a.png"),
            &context,
            Priority::Normal,
            None,
            Box::new(move |r| tx.send(r.is_ok()).unwrap()),
        )
        .detach();
    assert_eq!(rx.try_recv(), Ok(true));
    assert_eq!(gate.started().len(), 1);
}

/// Fills every read thread with a read that waits for the gate.
fn occupy(loader: &'static Loader, gate: &Gate, context: &Context) -> Vec<Ticket> {
    let tickets = (0..DOWNLOADS)
        .map(|i| {
            loader.read(
                asset(context, &format!("asset:/busy{i}")),
                context,
                Priority::Visible,
                None,
                Box::new(|_| {}),
            )
        })
        .collect();
    gate.wait_started(DOWNLOADS);
    tickets
}

#[test]
fn reads_go_highest_priority_first() {
    let loader = own_loader();
    let gate = Gate::default();
    let context = gate.context();
    let _busy = occupy(loader, &gate, &context);
    let queue = |uri: &str, priority| {
        loader.read(
            asset(&context, uri),
            &context,
            priority,
            None,
            Box::new(|_| {}),
        )
    };
    let _prefetch = queue("asset:/prefetch", Priority::Prefetch);
    let _normal = queue("asset:/normal", Priority::Normal);
    let visible = queue("asset:/visible", Priority::Visible);
    let _later = queue("asset:/later", Priority::Normal);
    // A view scrolled away: its load waits behind the others.
    visible.set_priority(Priority::Prefetch);
    for (n, busy) in (0..4).map(|i| format!("asset:/busy{i}")).enumerate() {
        gate.open(&busy, Ok(Vec::new()));
        gate.wait_started(DOWNLOADS + n + 1);
    }
    assert_eq!(
        gate.started()[DOWNLOADS..],
        [
            "asset:/normal",
            "asset:/later",
            "asset:/prefetch",
            "asset:/visible"
        ]
    );
}

#[test]
fn a_read_nobody_waits_for_is_cancelled() {
    let loader = own_loader();
    let gate = Gate::default();
    let context = gate.context();
    let busy = occupy(loader, &gate, &context);
    let called = Arc::new(AtomicUsize::new(0));
    let ticket = {
        let called = called.clone();
        loader.read(
            asset(&context, "asset:/gone"),
            &context,
            Priority::Visible,
            None,
            Box::new(move |_| {
                called.fetch_add(1, Ordering::Relaxed);
            }),
        )
    };
    // Two wait; one gives up: the read stays for the other.
    let (tx, rx) = mpsc::channel();
    let kept = loader.read(
        asset(&context, "asset:/kept"),
        &context,
        Priority::Normal,
        None,
        Box::new(move |r| tx.send(r.is_ok()).unwrap()),
    );
    let gave_up = loader.read(
        asset(&context, "asset:/kept"),
        &context,
        Priority::Normal,
        None,
        Box::new(|_| panic!("gave up")),
    );
    drop(gave_up);
    drop(ticket);
    for i in 0..DOWNLOADS {
        gate.open(&format!("asset:/busy{i}"), Ok(Vec::new()));
    }
    gate.wait_started(DOWNLOADS + 1);
    gate.open("asset:/kept", Ok(b"x".to_vec()));
    assert!(next(&rx));
    drop((busy, kept));
    assert!(!gate.started().contains(&"asset:/gone".to_owned()));
    assert_eq!(called.load(Ordering::Relaxed), 0);
}

#[test]
fn failures_are_remembered_for_a_while() {
    let loader = own_loader();
    let gate = Gate::default();
    let context = gate.context();
    let (tx, rx) = mpsc::channel();
    let read = |tx: mpsc::Sender<Result<ImageData, String>>| {
        loader.read(
            asset(&context, "asset:/broken"),
            &context,
            Priority::Normal,
            None,
            Box::new(move |r| tx.send(r).unwrap()),
        )
    };
    let _first = read(tx.clone());
    gate.open("asset:/broken", Err("404".into()));
    assert_eq!(next(&rx).unwrap_err(), "404");
    // Answered from memory, not read again.
    read(tx).detach();
    assert_eq!(rx.try_recv().unwrap().unwrap_err(), "404");
    assert_eq!(gate.started().len(), 1);
}

#[test]
fn a_full_queue_turns_away_the_lowest_priority() {
    let loader = own_loader();
    let gate = Gate::default();
    let context = gate.context();
    let _busy = occupy(loader, &gate, &context);
    let (tx, rx) = mpsc::channel();
    let mut tickets: Vec<Ticket> = (0..MAX_QUEUED)
        .map(|i| {
            let tx = tx.clone();
            let priority = if i == 7 {
                Priority::Prefetch
            } else {
                Priority::Normal
            };
            loader.read(
                asset(&context, &format!("asset:/q{i}")),
                &context,
                priority,
                None,
                Box::new(move |r| tx.send((i, r.is_ok())).unwrap()),
            )
        })
        .collect();
    // A prefetch has no room.
    let tx2 = tx.clone();
    tickets.push(loader.read(
        asset(&context, "asset:/more"),
        &context,
        Priority::Prefetch,
        None,
        Box::new(move |r| tx2.send((usize::MAX, r.is_ok())).unwrap()),
    ));
    assert_eq!(rx.try_recv(), Ok((usize::MAX, false)));
    // A visible image turns the prefetch away.
    tickets.push(loader.read(
        asset(&context, "asset:/seen"),
        &context,
        Priority::Visible,
        None,
        Box::new(|_| {}),
    ));
    assert_eq!(rx.try_recv(), Ok((7, false)));
}

#[test]
fn reads_keep_to_the_per_host_limit() {
    let mut reads = Reads::default();
    let job = |host: &str, seq| ReadJob {
        location: Location::Url(format!("https://{host}/{seq}")),
        context: Context::default(),
        host: host.into(),
        priority: Priority::Normal,
        seq,
        running: false,
        cancelled: Arc::default(),
        waiters: Vec::new(),
    };
    reads.jobs.insert("a5".into(), job("a.org", 5));
    reads.jobs.insert("b9".into(), job("b.org", 9));
    reads.hosts.insert("a.org".into(), PER_HOST);
    reads.running = PER_HOST;
    assert_eq!(next_read(&reads).as_deref(), Some("b9"));
    reads.running = DOWNLOADS;
    assert_eq!(next_read(&reads), None);
}

/// A transport answering every GET with `body`, logging what it was asked.
struct Canned {
    body: Vec<u8>,
    asked: Mutex<Vec<(String, bool)>>,
}

impl Transport for Canned {
    fn get(&self, get: Get<'_>) -> Result<crate::image::Fetched, String> {
        self.asked
            .lock()
            .unwrap()
            .push((get.url.to_owned(), get.cached));
        (get.progress)(self.body.len() as u64, self.body.len() as u64);
        Ok(crate::image::Fetched::new(
            200,
            Default::default(),
            self.body.clone(),
        ))
    }
}

#[test]
fn a_backend_transport_downloads_within_the_loaders_limits() {
    let loader = own_loader();
    let canned = Arc::new(Canned {
        body: b"png".to_vec(),
        asked: Mutex::default(),
    });
    let context = Context {
        transport: Some(canned.clone()),
        ..Context::default()
    };
    let (tx, rx) = mpsc::channel();
    let url = "https://a.org/a.png";
    let read = |tx: mpsc::Sender<Result<Vec<u8>, String>>| {
        loader.read(
            context.resolve(url).unwrap(),
            &context,
            Priority::Normal,
            None,
            Box::new(move |r| tx.send(r.map(|b| b.to_vec())).unwrap()),
        )
    };
    let _first = read(tx.clone());
    assert_eq!(next(&rx), Ok(b"png".to_vec()));
    // Kept in L3: not asked again.
    let _again = read(tx.clone());
    assert_eq!(next(&rx), Ok(b"png".to_vec()));
    assert_eq!(*canned.asked.lock().unwrap(), [(url.to_owned(), false)]);
    // A body over the limit is refused whatever the transport did.
    let huge = Context {
        transport: Some(Arc::new(Canned {
            body: vec![0; MAX_BYTES as usize + 1],
            asked: Mutex::default(),
        })),
        ..Context::default()
    };
    let _huge = loader.read(
        huge.resolve("https://a.org/huge.png").unwrap(),
        &huge,
        Priority::Normal,
        None,
        Box::new(move |r| tx.send(r.map(|b| b.to_vec())).unwrap()),
    );
    assert!(next(&rx).unwrap_err().contains("larger than"));
}

/// A transport whose every GET ends at a redirect the app may not load.
struct Refusing;

impl Transport for Refusing {
    fn get(&self, _get: Get<'_>) -> Result<crate::image::Fetched, String> {
        Ok(crate::image::Fetched::refused(
            302,
            "redirect to `http://b.org/x.png` is not granted by capabilities.network",
        ))
    }
}

/// A fresh directory under the system's temporary one, removed on drop.
struct TempDir(std::path::PathBuf);

impl TempDir {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("nsh-loader-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        Self(dir)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// A redirect the transport refused fails the load with why: the copy the
/// disk cache held for the URL is neither served nor kept, so the network
/// failing later does not serve it either.
#[test]
fn a_refused_redirect_is_not_answered_from_the_disk_cache() {
    let dir = TempDir::new("refused");
    let disk = DiskCache::open(&dir.0, crate::ByteSize::from_bytes(1 << 20)).unwrap();
    let url = "https://a.org/a.png";
    // A copy from before, with nothing said about freshness: stale.
    disk.complete(
        url,
        &Access::all(),
        Ok(crate::image::Fetched::new(
            200,
            Default::default(),
            b"old".to_vec(),
        )),
    )
    .unwrap();
    let context = Context {
        transport: Some(Arc::new(Refusing)),
        disk: Some(disk.clone()),
        ..Context::default()
    };
    let error = fetch(url, &context, &AtomicBool::new(false), &mut |_, _| {}).unwrap_err();
    assert!(error.contains("is not granted"), "{error}");
    assert!(matches!(
        disk.lookup(url, &Access::all()),
        crate::image::Lookup::Miss
    ));
    // Without a disk cache, the refusal is the error too.
    let bare = Context {
        transport: Some(Arc::new(Refusing)),
        ..Context::default()
    };
    let error = fetch(url, &bare, &AtomicBool::new(false), &mut |_, _| {}).unwrap_err();
    assert!(error.contains("is not granted"), "{error}");
}

#[test]
fn redirects_never_go_from_https_to_http() {
    let access = Access::default();
    assert_eq!(
        redirect(&access, "https://a.org/x", "/y").as_deref(),
        Ok("https://a.org/y")
    );
    assert!(redirect(&access, "https://a.org/x", "http://a.org/y").is_err());
    assert!(redirect(&access, "http://a.org/x", "https://b.org/y").is_ok());
}

#[test]
fn a_new_engines_assets_do_not_find_the_bytes_of_one_that_ended() {
    let loader = own_loader();
    let engine = |bytes: &'static [u8]| Context {
        read_asset: Some(Arc::new(move |_: &str| Ok(bytes.to_vec()))),
        ..Context::default()
    };
    let read = |context: &Context| {
        let (tx, rx) = mpsc::channel();
        loader
            .read(
                asset(context, "asset:/logo.svg"),
                context,
                Priority::Normal,
                None,
                Box::new(move |r| tx.send(r.map(|b| b.to_vec())).unwrap()),
            )
            .detach();
        next(&rx)
    };
    let first = engine(b"first");
    assert_eq!(read(&first), Ok(b"first".to_vec()));
    // The loader's thread lets go of the reader a moment after it answers.
    while Arc::strong_count(first.read_asset.as_ref().unwrap()) > 1 {
        std::thread::sleep(Duration::from_millis(1));
    }
    drop(first);
    // Another engine's reader of the same size takes the freed address, which
    // names it no more than it named the first.
    let second = engine(b"second");
    assert_eq!(read(&second), Ok(b"second".to_vec()));
}

#[test]
fn encoded_bytes_are_kept_least_recently_used_out() {
    let mut l3 = Encoded::new(100);
    l3.insert("big", vec![0; 26].into());
    assert!(l3.get("big").is_none(), "over a quarter: not kept");
    l3.insert("a", vec![0; 25].into());
    l3.insert("b", vec![0; 25].into());
    l3.insert("c", vec![0; 25].into());
    l3.insert("d", vec![0; 25].into());
    assert!(l3.get("a").is_some());
    l3.insert("e", vec![0; 25].into());
    assert!(l3.get("b").is_none());
    assert!(l3.get("a").is_some() && l3.get("e").is_some());
}

#[test]
fn a_new_encoded_limit_drops_what_no_longer_fits() {
    let mut l3 = Encoded::new(100);
    for key in ["a", "b", "c", "d"] {
        l3.insert(key, vec![0; 20].into());
    }
    assert!(l3.get("a").is_some(), "a is now the most recently used");
    // 40 bytes: the two most recently used stay, and an entry over a
    // quarter of the new limit (10) goes however recent.
    l3.set_limit(40);
    assert!(
        l3.get("b").is_none()
            && l3.get("c").is_none()
            && l3.get("a").is_none()
            && l3.get("d").is_none()
    );
    assert_eq!(l3.used, 0);
    // Five of 10 bytes (each within a quarter of 40): one too many, and
    // the least recently used goes.
    l3.set_limit(100);
    for key in ["e", "f", "g", "h", "i"] {
        l3.insert(key, vec![0; 10].into());
    }
    assert!(l3.get("e").is_some(), "e is now the most recently used");
    l3.set_limit(40);
    assert!(l3.get("f").is_none(), "the least recently used went");
    assert!(
        l3.get("e").is_some()
            && l3.get("g").is_some()
            && l3.get("h").is_some()
            && l3.get("i").is_some()
    );
    assert_eq!(l3.used, 40);
    l3.set_limit(0);
    assert_eq!(l3.used, 0);
    l3.insert("j", vec![0; 1].into());
    assert!(l3.get("j").is_none(), "0 keeps none");
}

#[test]
fn asset_directories_take_the_first_that_has_the_file() {
    let root = std::env::temp_dir().join(format!("nsh-asset-dirs-{}", std::process::id()));
    let (app, host) = (root.join("app"), root.join("host"));
    std::fs::create_dir_all(&app).unwrap();
    std::fs::create_dir_all(&host).unwrap();
    std::fs::write(host.join("a.png"), b"host").unwrap();
    std::fs::write(app.join("b.png"), b"app").unwrap();
    std::fs::write(host.join("b.png"), b"host").unwrap();
    let base = AssetBase::Directories(vec![app.clone(), host.clone()]);
    let file = |uri| match resolve(uri, Some(&base)) {
        Some(Location::File(path)) => path,
        _ => panic!("{uri}: not a file"),
    };
    assert_eq!(file("asset:/a.png"), host.join("a.png"));
    assert_eq!(
        file("asset:/b.png"),
        app.join("b.png"),
        "the app's own first"
    );
    // In none: the first's, which fails to read naming it.
    assert_eq!(file("asset:/c.png"), app.join("c.png"));
    std::fs::remove_dir_all(&root).unwrap();
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn bundled_files_load_whatever_fs_read_roots_are_declared() {
    let root = std::env::temp_dir().join(format!("nsh-asset-fs-read-{}", std::process::id()));
    let (bundle, data) = (root.join("bundle"), root.join("data"));
    std::fs::create_dir_all(&bundle).unwrap();
    std::fs::create_dir_all(&data).unwrap();
    std::fs::write(bundle.join("logo.png"), b"logo").unwrap();
    std::fs::write(root.join("outside.png"), b"outside").unwrap();
    let declared = crate::access::Capabilities::from_json(&serde_json::json!({
        "fs": { "read": [data.to_str().unwrap()] }
    }))
    .unwrap();
    let access = Access {
        declared,
        granted: None,
    };
    let context = Context {
        asset_base: Some(AssetBase::Directory(bundle.clone())),
        media_files: Arc::new(crate::access::MediaFiles::new(
            &access,
            None,
            &Default::default(),
            true,
        )),
        ..Context::default()
    };
    let read = |uri: &str| read_now(&context.resolve(uri).unwrap(), &context);
    assert_eq!(&*read("asset:/logo.png").unwrap(), b"logo");
    let photo = data.join("photo.png");
    std::fs::write(&photo, b"photo").unwrap();
    assert_eq!(&*read(photo.to_str().unwrap()).unwrap(), b"photo");
    std::fs::File::create(&photo)
        .unwrap()
        .set_len(MAX_BYTES + 1)
        .unwrap();
    assert!(
        read(photo.to_str().unwrap())
            .unwrap_err()
            .contains(&format!("larger than {MAX_BYTES} bytes"))
    );
    // Out of the bundle by `..`: an `fs.read` read, outside the roots.
    assert!(read("asset:/../outside.png").is_err());
    let outside = root.join("outside.png");
    assert!(read(outside.to_str().unwrap()).is_err());
    std::fs::remove_dir_all(&root).unwrap();
}

#[test]
fn resolves_uris() {
    // Declared before `key`, which borrows it.
    #[cfg(unix)]
    let dir = AssetBase::Directory("/app/assets".into());
    #[cfg(windows)]
    let dir = AssetBase::Directory(r"C:\app\assets".into());
    let http = AssetBase::Http("http://10.0.0.2:8080/assets/".into());
    let key = |uri, base| resolve(uri, base).map(|l: Location| l.key());
    assert_eq!(
        key("asset:/a.png", Some(&http)).as_deref(),
        Some("http://10.0.0.2:8080/assets/a.png")
    );
    assert_eq!(key("asset:/a.png", None), None);
    assert_eq!(
        key("https://x.org/a.jpg", None).as_deref(),
        Some("https://x.org/a.jpg")
    );
    // The cache key keeps the platform's separators, so Windows checks the path.
    #[cfg(windows)]
    assert!(matches!(
        resolve("asset:/img/a.png", Some(&dir)),
        Some(Location::File(path)) if path == std::path::Path::new(r"C:\app\assets\img\a.png")
    ));
    #[cfg(unix)]
    {
        assert_eq!(
            key("asset:/img/a.png", Some(&dir)).as_deref(),
            Some("file:///app/assets/img/a.png")
        );
        assert_eq!(
            key("file:///home/a%20b.png", None).as_deref(),
            Some("file:///home/a b.png")
        );
        assert_eq!(
            key("/home/a.png", None).as_deref(),
            Some("file:///home/a.png")
        );
    }
    assert_eq!(key("relative.png", None), None);
    assert!(matches!(
        resolve("data:image/png;base64,AA==", None),
        Some(Location::Data(_))
    ));
    assert_eq!(density("asset:/logo@2x.png"), 2.0);
    assert_eq!(density("/a/b.png"), 1.0);
}

#[test]
fn an_asset_s_query_and_fragment_name_the_same_file() {
    let http = AssetBase::Http("http://10.0.0.2:8080/assets/".into());
    let key = |uri, base| resolve(uri, base).map(|l: Location| l.key());
    // Over HTTP the server is asked for the URI as it is.
    assert_eq!(
        key("asset:/img/a.png?v=1", Some(&http)).as_deref(),
        Some("http://10.0.0.2:8080/assets/img/a.png?v=1")
    );
    // In the app's files: the file of the path.
    let files = std::env::temp_dir().join(format!("nsh-asset-query-{}", std::process::id()));
    std::fs::create_dir_all(files.join("img")).unwrap();
    std::fs::write(files.join("img/a.png"), b"png").unwrap();
    let file = files.join("img").join("a.png");
    for base in [
        AssetBase::Directory(files.clone()),
        AssetBase::Directories(vec![files.join("missing"), files.clone()]),
    ] {
        for uri in [
            "asset:/img/a.png?v=1",
            "asset:/img/a.png#top",
            "asset:/img/a.png?v=1#top",
        ] {
            assert!(
                matches!(resolve(uri, Some(&base)), Some(Location::File(ref path)) if *path == file),
                "{uri} in {base:?}"
            );
        }
    }
    let _ = std::fs::remove_dir_all(&files);
    assert_eq!(density("asset:/logo@2x.png?v=1"), 2.0);
}

#[test]
fn asset_file_resolves_confined_files_and_rejects_everything_else() {
    let root = TempDir::new("asset-file");
    let app = root.0.join("app");
    let host = root.0.join("host");
    std::fs::create_dir_all(app.join("fonts")).unwrap();
    std::fs::create_dir_all(host.join("fonts")).unwrap();
    let app_font = app.join("fonts/Script.ttf");
    let host_only = host.join("fonts/HostOnly.ttf");
    std::fs::write(&app_font, b"app").unwrap();
    std::fs::write(host.join("fonts/Script.ttf"), b"host").unwrap();
    std::fs::write(&host_only, b"host-only").unwrap();
    std::fs::write(root.0.join("outside.ttf"), b"outside").unwrap();

    let single = AssetBase::Directory(app.clone());
    assert_eq!(
        single.asset_file("asset:/fonts/Script.ttf"),
        Some(app_font.clone())
    );
    assert_eq!(
        single.asset_file("asset:/fonts/Script.ttf?v=1"),
        Some(app_font.clone())
    );
    assert_eq!(
        single.asset_file("asset:///fonts/Script.ttf?v=1#frag"),
        Some(app_font.clone())
    );
    assert_eq!(single.asset_file("asset:/fonts/missing.ttf"), None);
    assert_eq!(single.asset_file("asset:/fonts"), None);
    assert_eq!(single.asset_file("asset:/../outside.ttf"), None);
    assert_eq!(
        single.asset_file("https://example.com/fonts/Script.ttf"),
        None
    );
    assert_eq!(single.asset_file("fonts/Script.ttf"), None);

    let multi = AssetBase::Directories(vec![app, host]);
    assert_eq!(multi.asset_file("asset:/fonts/Script.ttf"), Some(app_font));
    assert_eq!(
        multi.asset_file("asset:/fonts/HostOnly.ttf"),
        Some(host_only)
    );
    assert_eq!(multi.asset_file("asset:/../outside.ttf"), None);

    let http = AssetBase::Http("http://127.0.0.1:8080/assets/".into());
    assert_eq!(http.asset_file("asset:/fonts/Script.ttf"), None);
}

#[test]
fn density_ignores_remote_query_and_fragment() {
    assert_eq!(density("https://example.com/logo@2x.png?v=1.2"), 2.0);
    assert_eq!(
        density("https://example.com/logo@2x.png?from=/a/b.png"),
        2.0
    );
    assert_eq!(density("https://example.com/logo.png?src=x@3x.png"), 1.0);
    assert_eq!(density("http://example.com/logo@2x.png?v=1.2"), 2.0);
    assert_eq!(density("https://example.com/logo@2x.png#v=1.2"), 2.0);
    assert_eq!(
        density("https://example.com/logo@2x.png#from=/a/b.png"),
        2.0
    );
    assert_eq!(density("https://example.com/logo.png#src=x@3x.png"), 1.0);
    assert_eq!(density("http://example.com/logo@2x.png#a?b=1.2"), 2.0);
    // Local paths and asset URIs may contain `?` or `#` in file names.
    assert_eq!(density("/a/b#1@2x.png"), 2.0);
    assert_eq!(density("asset:/a/b?1@2x.png"), 2.0);
}

/// A PNG header of `w`×`h` (all `imagesize` reads).
fn png(w: u32, h: u32) -> Vec<u8> {
    let mut bytes = b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR".to_vec();
    bytes.extend(w.to_be_bytes());
    bytes.extend(h.to_be_bytes());
    bytes.extend([8, 6, 0, 0, 0, 0, 0, 0, 0]);
    bytes
}

/// Images whose "decode" records its target and costs 4 bytes a pixel.
fn images(budget: &Arc<Budget>, loader: &'static Loader) -> (Images<u32>, Arc<Mutex<Vec<Target>>>) {
    let decodes = Arc::new(Mutex::new(Vec::new()));
    let log = decodes.clone();
    let images = Images::new(budget, move |_: &ImageData, target: &Target| {
        log.lock().unwrap().push(*target);
        let natural = target.natural.ok_or("no size")?;
        let Natural::Pixels(w, h) = natural else {
            return Err("not a bitmap".into());
        };
        let scale = target.longest as f32 / w.max(h) as f32;
        let pixels = (w as f32 * scale) as usize * (h as f32 * scale) as usize;
        Ok((target.longest, natural, pixels * 4))
    })
    .on(loader);
    (images, decodes)
}

fn request(context: &Context, uri: &str, side: f32) -> Request {
    Request {
        location: asset(context, uri),
        context: context.clone(),
        declared: None,
        want: Want {
            size: size(Points(side), Points(side)),
            scale: 2.0,
            mode: ResizeMode::Cover,
        },
        frames: Frames::All,
        priority: Priority::Visible,
        progress: None,
    }
}

#[test]
fn images_decode_at_the_bucket_of_their_view_once_per_key() {
    let loader = own_loader();
    let gate = Gate::default();
    let context = gate.context();
    let budget = Budget::new(64 << 20);
    let (images, decodes) = images(&budget, loader);
    gate.open("asset:/photo.jpg", Ok(png(4000, 3000)));
    let (tx, rx) = mpsc::channel();
    let load = |side: f32| {
        let tx = tx.clone();
        images.load(
            request(&context, "asset:/photo.jpg", side),
            Box::new(move |r| tx.send(r.map(|(d, lease)| (d.value, lease))).unwrap()),
        )
    };
    // 100 points at 2× covering a 4:3 photo: 268 px → the 362 bucket.
    let first = load(100.0);
    let second = load(110.0);
    let (a, lease_a) = next(&rx).unwrap();
    let (b, lease_b) = next(&rx).unwrap();
    assert_eq!((a, b), (362, 362));
    assert_eq!(decodes.lock().unwrap().len(), 1, "one decode for the key");
    assert_eq!(budget.used(), 362 * 271 * 4);
    // Its size is known now: a hit is answered here and now.
    load(98.0).detach();
    assert_eq!(rx.try_recv().unwrap().unwrap().0, 362);
    // A bigger view asks for the next bucket; a huge one for the natural
    // size, never more.
    load(150.0).detach();
    assert_eq!(next(&rx).unwrap().0, 512);
    load(5000.0).detach();
    assert_eq!(next(&rx).unwrap().0, 4000);
    assert_eq!(gate.started().len(), 1, "the bytes were read once");
    drop((first, second, lease_a, lease_b));
}

#[test]
fn a_decode_nobody_waits_for_is_cancelled() {
    let loader = own_loader();
    let gate = Gate::default();
    let context = gate.context();
    let budget = Budget::new(64 << 20);
    let (images, decodes) = images(&budget, loader);
    let ticket = images.load(
        request(&context, "asset:/never.png", 100.0),
        Box::new(|_| panic!("given up")),
    );
    gate.wait_started(1);
    drop(ticket);
    gate.open("asset:/never.png", Ok(png(10, 10)));
    // The read ends; nothing is decoded.
    std::thread::sleep(Duration::from_millis(100));
    assert!(decodes.lock().unwrap().is_empty());
    assert!(images.memory().is_empty());
}

#[test]
fn wanted_sizes_pick_buckets_by_natural_size() {
    let want = Want {
        size: size(Points(100.0), Points(100.0)),
        scale: 2.0,
        mode: ResizeMode::Contain,
    };
    assert_eq!(want.longest(Natural::Pixels(4000, 3000), 1.0, None), 256);
    assert_eq!(want.longest(Natural::Pixels(120, 90), 1.0, None), 120);
    // An SVG in a box past the exact cap (100pt at 2x is 200 device
    // px here) rasterizes at the bucket (256), whatever its own
    // size; a large bitmap keeps the bucket above too. At or below
    // the cap an SVG rasterizes at the box's exact device size (see
    // decoded.rs tests).
    let icon = Natural::Vector(size(Points(24.0), Points(24.0)));
    assert_eq!(want.longest(icon, 1.0, None), 256);
    assert_eq!(Want::natural(2.0).longest(icon, 1.0, None), 64);
    assert_eq!(
        Want::natural(2.0).longest(Natural::Pixels(4000, 3000), 1.0, None),
        4000
    );
}

/// Occupy every real decode worker so jobs submitted next cannot start.
fn occupy_decoders(loader: &'static Loader) -> Vec<mpsc::Sender<()>> {
    let (started, ready) = mpsc::channel();
    let mut releases = Vec::new();
    for _ in 0..decoders() {
        let (release, opening) = mpsc::channel();
        let started = started.clone();
        loader
            .decode(Priority::Normal, move || {
                started.send(()).unwrap();
                opening.recv_timeout(Duration::from_secs(10)).unwrap();
            })
            .detach();
        releases.push(release);
    }
    for _ in 0..decoders() {
        ready.recv_timeout(Duration::from_secs(5)).unwrap();
    }
    releases
}

#[test]
fn cancelled_queued_decodes_release_bytes_and_queue_entries_immediately() {
    let loader = own_loader();
    let releases = occupy_decoders(loader);
    for _ in 0..512 {
        let bytes: Arc<[u8]> = vec![0_u8; 4096].into();
        let alive = Arc::downgrade(&bytes);
        let bytes = ImageData::new(bytes);
        let ticket = loader.decode(Priority::Visible, move || {
            // Capture the actual bytes, not just a cancellation flag.
            assert_eq!(bytes.bytes().len(), 4096);
            panic!("cancelled decode ran");
        });
        assert!(alive.upgrade().is_some());
        drop(ticket);
        assert!(
            alive.upgrade().is_none(),
            "bytes released before any worker is free"
        );
        assert!(
            lock(&loader.decodes).queue.is_empty(),
            "no cancelled queue entries accumulate"
        );
    }
    // Dropping a captured ticket re-enters cancellation on the same queue.
    // Run on a helper thread with a timeout so a lock-order regression fails
    // instead of deadlocking the test runner.
    let inner = loader.decode(Priority::Normal, || panic!("nested cancelled decode ran"));
    let outer = loader.decode(Priority::Normal, move || drop(inner));
    let (dropped_tx, dropped_rx) = mpsc::channel();
    std::thread::spawn(move || {
        drop(outer);
        let _ = dropped_tx.send(());
    });
    dropped_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("re-entrant decode cancellation must not deadlock");
    assert!(lock(&loader.decodes).queue.is_empty());
    for release in releases {
        release.send(()).unwrap();
    }
}

#[test]
fn cancelling_last_images_load_after_decode_is_queued_removes_queued_decode() {
    let loader = own_loader();
    let releases = occupy_decoders(loader);
    let gate = Gate::default();
    let context = gate.context();
    let budget = Budget::new(64 << 20);
    let (images, decodes) = images(&budget, loader);

    let (tx, rx) = mpsc::channel();
    let ticket = images.load(
        Request {
            location: asset(&context, "asset:/handoff-cancel"),
            context: context.clone(),
            declared: None,
            want: Want::natural(1.0),
            frames: Frames::First,
            priority: Priority::Visible,
            progress: None,
        },
        Box::new(move |r| {
            let _ = tx.send(r);
        }),
    );

    // Let the read finish so Images::decode queues the decode job while all
    // decode workers are occupied.
    gate.open("asset:/handoff-cancel", Ok(png(64, 64)));
    let deadline = Instant::now() + Duration::from_secs(5);
    while lock(&loader.decodes).queue.is_empty() {
        assert!(Instant::now() < deadline, "decode job was never queued");
        std::thread::sleep(Duration::from_millis(5));
    }

    // Cancel the sole waiter before any worker picks up the job: the queued
    // decode must be removed immediately and never run once workers free up.
    drop(ticket);
    assert!(
        lock(&loader.decodes).queue.is_empty(),
        "cancelled Images::load left its decode queued"
    );

    for release in releases {
        release.send(()).unwrap();
    }
    assert!(decodes.lock().unwrap().is_empty());
    assert!(rx.try_recv().is_err());
}

#[test]
fn decode_cancellation_preserves_other_jobs_priority_and_fifo_order() {
    let loader = own_loader();
    let mut releases = occupy_decoders(loader);
    let (ran, events) = mpsc::channel();
    let mut tickets = Vec::new();
    for (priority, name) in [
        (Priority::Prefetch, "prefetch"),
        (Priority::Visible, "first visible"),
        (Priority::Normal, "normal"),
        (Priority::Visible, "cancelled visible"),
        (Priority::Visible, "second visible"),
    ] {
        let ran = ran.clone();
        tickets.push(loader.decode(priority, move || {
            ran.send(name).unwrap();
        }));
    }
    drop(tickets.remove(3));
    // Free just one real worker so start order is observable without races.
    releases.remove(0).send(()).unwrap();
    for expected in ["first visible", "second visible", "normal", "prefetch"] {
        assert_eq!(
            events.recv_timeout(Duration::from_secs(5)).unwrap(),
            expected
        );
    }
    assert!(events.try_recv().is_err());
    for release in releases {
        release.send(()).unwrap();
    }
    drop(tickets);
}

#[test]
fn cancelling_a_running_decode_allows_it_to_finish() {
    let loader = own_loader();
    let (started, ready) = mpsc::channel();
    let (release, opening) = mpsc::channel();
    let (finished, completed) = mpsc::channel();
    let ticket = loader.decode(Priority::Normal, move || {
        started.send(()).unwrap();
        opening.recv_timeout(Duration::from_secs(5)).unwrap();
        finished.send(()).unwrap();
    });
    ready.recv_timeout(Duration::from_secs(5)).unwrap();
    drop(ticket);
    release.send(()).unwrap();
    completed.recv_timeout(Duration::from_secs(5)).unwrap();
}

#[cfg(feature = "loader")]
#[test]
fn loopback_urls_skip_the_environment_proxy() {
    use super::http::is_loopback;
    assert!(is_loopback("http://127.0.0.1:8790/assets/logo.svg"));
    assert!(is_loopback("http://localhost:8790/assets/a.ttf"));
    assert!(is_loopback("http://[::1]:8790/assets/a.png"));
    assert!(!is_loopback("http://10.0.0.2:8790/assets/a.png"));
    assert!(!is_loopback("https://pbs.twimg.com/media/a?format=jpg"));
}

/// The loader's own downloads (ureq) end at a redirect the app may not load
/// without requesting it, and the disk cache's copy of the URL goes: a
/// server on this machine redirects a granted URL to a host the app is not
/// granted, then goes away.
#[cfg(feature = "loader")]
#[test]
fn ureq_downloads_end_at_a_refused_redirect() {
    use std::{
        io::{BufRead, BufReader, Write},
        net::TcpListener,
    };
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let requested = Arc::new(Mutex::new(Vec::new()));
    let server = std::thread::spawn({
        let requested = requested.clone();
        move || {
            // One request: the granted URL's. The headers past the request
            // line are drained too: closing with them unread turns the
            // close into a reset on Windows (the client then fails with
            // 10054 before it reads the reply), rather than a graceful FIN.
            let (mut stream, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(&stream);
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            requested.lock().unwrap().push(line.trim().to_owned());
            let mut drained = String::new();
            loop {
                drained.clear();
                if reader.read_line(&mut drained).unwrap() == 0 || drained.trim().is_empty() {
                    break;
                }
            }
            let reply = format!(
                "HTTP/1.1 302 Found\r\nLocation: http://localhost:{port}/private/b.png\r\n\
                 Content-Length: 0\r\nConnection: close\r\n\r\n"
            );
            stream.write_all(reply.as_bytes()).unwrap();
        }
    });
    let access = Access {
        declared: crate::access::Capabilities::from_json(&serde_json::json!({
            "network": { "http": [{ "host": "127.0.0.1", "pathPrefix": "/public" }] }
        }))
        .unwrap(),
        granted: None,
    };
    let dir = TempDir::new("ureq-refused");
    let disk = DiskCache::open(&dir.0, crate::ByteSize::from_bytes(1 << 20)).unwrap();
    let url = format!("http://127.0.0.1:{port}/public/a.png");
    disk.complete(
        &url,
        &Access::all(),
        Ok(crate::image::Fetched::new(
            200,
            Default::default(),
            b"old".to_vec(),
        )),
    )
    .unwrap();
    let context = Context {
        access: Arc::new(access),
        disk: Some(disk.clone()),
        ..Context::default()
    };
    let error = fetch(&url, &context, &AtomicBool::new(false), &mut |_, _| {}).unwrap_err();
    server.join().unwrap();
    assert!(error.contains("is not granted"), "{error}");
    assert_eq!(*requested.lock().unwrap(), ["GET /public/a.png HTTP/1.1"]);
    assert!(matches!(
        disk.lookup(&url, &Access::all()),
        crate::image::Lookup::Miss
    ));
    // The server is gone: the network fails, and nothing stale is served.
    fetch(&url, &context, &AtomicBool::new(false), &mut |_, _| {}).unwrap_err();
    assert!(matches!(
        disk.lookup(&url, &Access::all()),
        crate::image::Lookup::Miss
    ));
}

/// A copy the disk cache holds fresh is served without a request, so the
/// cache checks the redirects it came through: a server on this machine
/// redirects a URL to a path the app is granted at first, then no longer.
#[cfg(feature = "loader")]
#[test]
fn a_cached_copy_is_not_served_past_a_redirect_no_longer_granted() {
    use std::{
        io::{BufRead, BufReader, Write},
        net::TcpListener,
    };
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let requested = Arc::new(Mutex::new(Vec::new()));
    let server = std::thread::spawn({
        let requested = requested.clone();
        move || {
            // The URL, where it redirects to, then the URL again. The
            // headers past the request line are drained before the close
            // (see the first server), which on Windows keeps the close a
            // graceful FIN instead of a reset the client fails on.
            for _ in 0..3 {
                let (mut stream, _) = listener.accept().unwrap();
                let mut reader = BufReader::new(&stream);
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                let line = line.trim().to_owned();
                let mut drained = String::new();
                loop {
                    drained.clear();
                    if reader.read_line(&mut drained).unwrap() == 0 || drained.trim().is_empty() {
                        break;
                    }
                }
                let reply: &[u8] = if line.starts_with("GET /public/") {
                    b"HTTP/1.1 302 Found\r\nLocation: /cdn/b.png\r\n\
                      Content-Length: 0\r\nConnection: close\r\n\r\n"
                } else {
                    b"HTTP/1.1 200 OK\r\nCache-Control: max-age=3600\r\n\
                      Content-Length: 3\r\nConnection: close\r\n\r\npng"
                };
                requested.lock().unwrap().push(line);
                stream.write_all(reply).unwrap();
            }
        }
    });
    let granted = |prefixes: &[&str]| {
        let http: Vec<_> = prefixes
            .iter()
            .map(|prefix| serde_json::json!({ "host": "127.0.0.1", "pathPrefix": prefix }))
            .collect();
        Arc::new(Access {
            declared: crate::access::Capabilities::from_json(
                &serde_json::json!({ "network": { "http": http } }),
            )
            .unwrap(),
            granted: None,
        })
    };
    let dir = TempDir::new("ureq-recheck");
    let disk = DiskCache::open(&dir.0, crate::ByteSize::from_bytes(1 << 20)).unwrap();
    let url = format!("http://127.0.0.1:{port}/public/a.png");
    let context = |access: Arc<Access>| Context {
        access,
        disk: Some(disk.clone()),
        ..Context::default()
    };
    let load = |context: &Context| {
        fetch(&url, context, &AtomicBool::new(false), &mut |_, _| {}).map(|bytes| bytes.to_vec())
    };
    let wide = context(granted(&["/public", "/cdn"]));
    assert_eq!(load(&wide), Ok(b"png".to_vec()));
    // Fresh: served again without a request.
    assert_eq!(load(&wide), Ok(b"png".to_vec()));
    assert_eq!(requested.lock().unwrap().len(), 2);
    // The app may no longer load where the copy came from: it is asked for
    // again, and the redirect is refused as a first request's is.
    let narrow = context(granted(&["/public"]));
    let error = load(&narrow).unwrap_err();
    server.join().unwrap();
    assert!(error.contains("is not granted"), "{error}");
    assert_eq!(
        *requested.lock().unwrap(),
        [
            "GET /public/a.png HTTP/1.1",
            "GET /cdn/b.png HTTP/1.1",
            "GET /public/a.png HTTP/1.1"
        ]
    );
    // Dropped: nothing for the app that may load it either.
    assert!(matches!(
        disk.lookup(&url, &wide.access),
        crate::image::Lookup::Miss
    ));
}

#[test]
fn in_memory_images_start_no_read_threads_and_decodes_start_threads_on_demand() {
    let loader = own_loader();
    let (tx, rx) = mpsc::channel();
    let memory = Location::Memory("rgba:1".into(), ImageData::new(vec![0_u8; 4]));
    loader
        .read(
            memory,
            &Context::default(),
            Priority::Normal,
            None,
            Box::new(move |r| tx.send(r.is_ok()).unwrap()),
        )
        .detach();
    assert!(next(&rx));
    assert!(loader.reads_started.get().is_none());

    // Decodes one after another keep to one thread.
    for _ in 0..8 {
        let (tx, rx) = mpsc::channel();
        loader
            .decode(Priority::Normal, move || tx.send(()).unwrap())
            .detach();
        next(&rx);
        // Let the thread count itself idle again.
        let deadline = Instant::now() + Duration::from_secs(5);
        while lock(&loader.decodes).idle == 0 && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(1));
        }
    }
    assert_eq!(lock(&loader.decodes).threads, 1);

    // Decodes at once grow to the limit and no further.
    let releases = occupy_decoders(loader);
    assert_eq!(lock(&loader.decodes).threads, decoders());
    drop(releases);
    assert!(loader.reads_started.get().is_none());
}

/// Writes `bytes` to `path` and sets its modification time deterministically
/// on the same writable handle (Windows `SetFileTime` requires write access).
fn write_file_at(path: &Path, bytes: &[u8], modified: std::time::SystemTime) {
    use std::io::Write;
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .truncate(true)
        .write(true)
        .open(path)
        .unwrap();
    file.write_all(bytes).unwrap();
    file.flush().unwrap();
    file.set_modified(modified).unwrap();
}

#[test]
fn replacing_an_unbundled_file_reloads_its_bytes_and_decoded_image() {
    let dir = TempDir::new("reload-file");
    std::fs::create_dir_all(&dir.0).unwrap();
    let path = dir.0.join("photo.png");
    let context = Context::default();
    let loader = own_loader();
    let budget = Budget::new(64 << 20);
    let decodes = Arc::new(AtomicUsize::new(0));
    let count = decodes.clone();
    let images = Images::new(&budget, move |bytes: &ImageData, target: &Target| {
        count.fetch_add(1, Ordering::Relaxed);
        let natural = target.natural.ok_or("no size")?;
        Ok((bytes.to_vec(), natural, 64))
    })
    .on(loader);

    let read_bytes = |path: &Path| {
        let (tx, rx) = mpsc::channel();
        loader
            .read(
                Location::File(path.to_path_buf()),
                &context,
                Priority::Visible,
                None,
                Box::new(move |r| tx.send(r.map(|b| b.to_vec())).unwrap()),
            )
            .detach();
        next(&rx)
    };
    let load_image = |path: &Path| {
        let req = Request {
            location: Location::File(path.to_path_buf()),
            context: context.clone(),
            declared: None,
            want: Want::natural(1.0),
            frames: Frames::All,
            priority: Priority::Visible,
            progress: None,
        };
        let (tx, rx) = mpsc::channel();
        images
            .load(req, Box::new(move |r| tx.send(r).unwrap()))
            .detach();
        next(&rx)
    };

    // A missing unbundled file is not pinned by `FAILURE_TTL`: creating it
    // next loads immediately.
    assert!(read_bytes(&path).is_err());

    let t1 = UNIX_EPOCH + Duration::from_secs(1_700_000_000);
    let first = crate::image::rgba_png(2, 2, &[10; 2 * 2 * 4]);
    let second = crate::image::rgba_png(4, 3, &[200; 4 * 3 * 4]);
    let third = crate::image::rgba_png(3, 1, &[77; 3 * 4]);
    assert_ne!(first.len(), second.len());

    write_file_at(&path, &first, t1);
    assert_eq!(read_bytes(&path).unwrap(), first);
    let (decoded, lease) = load_image(&path).unwrap();
    assert_eq!(decoded.value, first);
    assert_eq!(decoded.natural, Natural::Pixels(2, 2));
    assert_eq!(decodes.load(Ordering::Relaxed), 1);
    drop(lease);

    // Overwritten with a differently sized image (even at the same timestamp):
    // both `Loader::read` and `Images::load` load the new file and retire the
    // stale L3 and unleased L4 entries.
    write_file_at(&path, &second, t1);
    assert_eq!(read_bytes(&path).unwrap(), second);
    assert_eq!(lock(&loader.encoded).entries.len(), 1);
    let (decoded, lease) = load_image(&path).unwrap();
    assert_eq!(decoded.value, second);
    assert_eq!(decoded.natural, Natural::Pixels(4, 3));
    assert_eq!(decodes.load(Ordering::Relaxed), 2);
    assert_eq!(images.memory().len(), 1);
    drop(lease);

    // `read_now` also checks unbundled files rather than returning stale L3.
    let (tx, rx) = mpsc::channel();
    super::loader()
        .read(
            Location::File(path.clone()),
            &context,
            Priority::Visible,
            None,
            Box::new(move |r| tx.send(r.map(|b| b.to_vec())).unwrap()),
        )
        .detach();
    assert_eq!(next(&rx).unwrap(), second);
    assert!(
        super::loader()
            .encoded(&Location::File(path.clone()).key())
            .is_some()
    );

    write_file_at(&path, &third, t1 + Duration::from_secs(2));
    assert_eq!(
        read_now(&Location::File(path.clone()), &context)
            .unwrap()
            .bytes(),
        &third[..]
    );
    assert!(
        super::loader()
            .encoded(&Location::File(path).key())
            .is_none()
    );
}

#[test]
fn same_size_file_replacement_with_newer_mtime_reloads_and_updates_key_of() {
    let dir = TempDir::new("reload-mtime");
    std::fs::create_dir_all(&dir.0).unwrap();
    let path = dir.0.join("swatch.png");
    let red = crate::image::rgba_png(1, 1, &[255, 0, 0, 255]);
    let blue = crate::image::rgba_png(1, 1, &[0, 0, 255, 255]);
    assert_eq!(red.len(), blue.len());

    let t1 = UNIX_EPOCH + Duration::from_secs(1_700_000_000);
    let t2 = t1 + Duration::from_secs(2);
    let loader = own_loader();
    let budget = Budget::new(64 << 20);
    let images = Images::new(&budget, move |bytes: &ImageData, target: &Target| {
        let natural = target.natural.ok_or("no size")?;
        Ok((bytes.to_vec(), natural, 16))
    })
    .on(loader);
    let req = Request {
        location: Location::File(path.clone()),
        context: Context::default(),
        declared: None,
        want: Want::natural(1.0),
        frames: Frames::All,
        priority: Priority::Visible,
        progress: None,
    };

    write_file_at(&path, &red, t1);
    let (tx, rx) = mpsc::channel();
    images
        .load(
            req.clone(),
            Box::new(move |r| {
                tx.send(r).unwrap();
            }),
        )
        .detach();
    let (first, lease) = next(&rx).unwrap();
    assert_eq!(first.value, red);
    let key1 = images.key_of(&req, first.natural);
    assert!(images.memory().contains(&key1));
    drop(lease);

    write_file_at(&path, &blue, t2);
    // Cached still answers synchronously with the last known version until
    // background revalidation sees the change on disk.
    let (stale, stale_key, stale_lease) = images
        .cached_keyed(&req)
        .expect("cached returns last known");
    assert_eq!(stale.value, red);
    assert_eq!(stale_key, key1);
    drop(stale_lease);

    let (tx, rx) = mpsc::channel();
    let _refresh = images
        .revalidate(
            &req,
            &stale_key.source,
            Some(Box::new(move |r| tx.send(r).unwrap())),
        )
        .expect("unbundled file revalidates");
    let (second, key2, _lease) = next(&rx).unwrap();
    assert_eq!(second.value, blue);
    assert_eq!(key2, images.key_of(&req, second.natural));
    assert_ne!(key1, key2);
    assert!(images.memory().contains(&key2));
    assert!(!images.memory().contains(&key1));
}

#[test]
fn unchanged_unbundled_file_hits_l4_without_l3_or_redecoding() {
    let dir = TempDir::new("unchanged-l4");
    std::fs::create_dir_all(&dir.0).unwrap();
    let path = dir.0.join("photo.png");
    let png_bytes = crate::image::rgba_png(2, 2, &[42; 2 * 2 * 4]);
    write_file_at(
        &path,
        &png_bytes,
        UNIX_EPOCH + Duration::from_secs(1_700_000_000),
    );

    let loader = own_loader();
    loader.set_encoded_limit(0);
    let budget = Budget::new(64 << 20);
    let decodes = Arc::new(AtomicUsize::new(0));
    let count = decodes.clone();
    let images = Images::new(&budget, move |bytes: &ImageData, target: &Target| {
        count.fetch_add(1, Ordering::Relaxed);
        let natural = target.natural.ok_or("no size")?;
        Ok((bytes.len(), natural, 64))
    })
    .on(loader);
    let req = Request {
        location: Location::File(path),
        context: Context::default(),
        declared: None,
        want: Want::natural(1.0),
        frames: Frames::All,
        priority: Priority::Visible,
        progress: None,
    };

    let (tx, rx) = mpsc::channel();
    images
        .load(req.clone(), Box::new(move |r| tx.send(r).unwrap()))
        .detach();
    let (first, lease) = next(&rx).unwrap();
    assert_eq!(first.value, png_bytes.len());
    assert_eq!(decodes.load(Ordering::Relaxed), 1);
    assert!(lock(&loader.encoded).entries.is_empty());
    drop(lease);

    // Unchanged unbundled files answer from L4 immediately without reading
    // bytes or re-running the decoder.
    let (cached, _lease) = images
        .cached(&req)
        .expect("unbundled hit stays synchronous");
    assert_eq!(cached.value, png_bytes.len());
    let (tx, rx) = mpsc::channel();
    images
        .load(req, Box::new(move |r| tx.send(r).unwrap()))
        .detach();
    assert_eq!(rx.try_recv().unwrap().unwrap().0.value, png_bytes.len());
    assert_eq!(decodes.load(Ordering::Relaxed), 1);
}

#[test]
fn unchanged_unbundled_file_hits_cached_synchronously_even_with_six_downloads_running() {
    let dir = TempDir::new("cached-under-load");
    std::fs::create_dir_all(&dir.0).unwrap();
    let path = dir.0.join("local.png");
    let png_bytes = crate::image::rgba_png(2, 2, &[9; 2 * 2 * 4]);
    write_file_at(
        &path,
        &png_bytes,
        UNIX_EPOCH + Duration::from_secs(1_700_000_000),
    );

    let loader = own_loader();
    let budget = Budget::new(64 << 20);
    let (images, _) = images_with_bytes(&budget, loader);
    let req = Request {
        location: Location::File(path),
        context: Context::default(),
        declared: None,
        want: Want::natural(1.0),
        frames: Frames::All,
        priority: Priority::Visible,
        progress: None,
    };

    let (tx, rx) = mpsc::channel();
    images
        .load_keyed(req.clone(), Box::new(move |r| tx.send(r).unwrap()))
        .detach();
    let (first, key, lease1) = next(&rx).unwrap();
    assert_eq!(first.value, png_bytes);
    drop(lease1);

    // Block all 6 download slots before requesting the cached unbundled file.
    let gate = Gate::default();
    let blocked_ctx = gate.context();
    let _busy = occupy(loader, &gate, &blocked_ctx);

    let (cached, cached_key, _lease) = images
        .cached_keyed(&req)
        .expect("cached hit must not wait for occupied download slots");
    assert_eq!(cached.value, png_bytes);
    assert_eq!(cached_key, key);
    let (tx, rx) = mpsc::channel();
    images
        .load_keyed(req, Box::new(move |r| tx.send(r).unwrap()))
        .detach();
    assert_eq!(rx.try_recv().unwrap().unwrap().0.value, png_bytes);

    for i in 0..DOWNLOADS {
        gate.open(&format!("asset:/busy{i}"), Ok(Vec::new()));
    }
}

fn images_with_bytes(
    budget: &Arc<Budget>,
    loader: &'static Loader,
) -> (Images<Vec<u8>>, Arc<AtomicUsize>) {
    let decodes = Arc::new(AtomicUsize::new(0));
    let count = decodes.clone();
    let images = Images::new(budget, move |bytes: &ImageData, target: &Target| {
        count.fetch_add(1, Ordering::Relaxed);
        let natural = target.natural.ok_or("no size")?;
        Ok((bytes.to_vec(), natural, 32))
    })
    .on(loader);
    (images, decodes)
}

#[test]
fn revalidate_checks_and_reloads_changed_file_without_using_a_download_slot() {
    let dir = TempDir::new("revalidate-stat-thread");
    std::fs::create_dir_all(&dir.0).unwrap();
    let path = dir.0.join("swatch.png");
    let red = crate::image::rgba_png(1, 1, &[255, 0, 0, 255]);
    let blue = crate::image::rgba_png(1, 1, &[0, 0, 255, 255]);
    let t1 = UNIX_EPOCH + Duration::from_secs(1_700_000_000);
    let t2 = t1 + Duration::from_secs(2);
    write_file_at(&path, &red, t1);

    let loader = own_loader();
    let budget = Budget::new(64 << 20);
    let (images, _) = images_with_bytes(&budget, loader);
    let req = Request {
        location: Location::File(path.clone()),
        context: Context::default(),
        declared: None,
        want: Want::natural(1.0),
        frames: Frames::All,
        priority: Priority::Visible,
        progress: None,
    };

    let (tx, rx) = mpsc::channel();
    images
        .load_keyed(req.clone(), Box::new(move |r| tx.send(r).unwrap()))
        .detach();
    let (first, key1, lease1) = next(&rx).unwrap();
    assert_eq!(first.value, red);

    // Block every download slot before changing the file on disk.
    let gate = Gate::default();
    let blocked_ctx = gate.context();
    let _busy = occupy(loader, &gate, &blocked_ctx);

    write_file_at(&path, &blue, t2);
    let (tx, rx) = mpsc::channel();
    let _ticket = images
        .revalidate(
            &req,
            &key1.source,
            Some(Box::new(move |r| tx.send(r).unwrap())),
        )
        .expect("unbundled file revalidates");
    let (second, key2, _lease2) = next(&rx).unwrap();
    assert_eq!(second.value, blue);
    assert_ne!(key1, key2);
    drop(lease1);

    for i in 0..DOWNLOADS {
        gate.open(&format!("asset:/busy{i}"), Ok(Vec::new()));
    }
}

#[test]
fn revalidate_is_silent_when_unbundled_file_is_unchanged() {
    let dir = TempDir::new("revalidate-silent");
    std::fs::create_dir_all(&dir.0).unwrap();
    let path = dir.0.join("same.png");
    let bytes = crate::image::rgba_png(2, 2, &[7; 2 * 2 * 4]);
    write_file_at(
        &path,
        &bytes,
        UNIX_EPOCH + Duration::from_secs(1_700_000_000),
    );

    let loader = own_loader();
    let budget = Budget::new(64 << 20);
    let (images, decodes) = images_with_bytes(&budget, loader);
    let req = Request {
        location: Location::File(path),
        context: Context::default(),
        declared: None,
        want: Want::natural(1.0),
        frames: Frames::All,
        priority: Priority::Visible,
        progress: None,
    };

    let (tx, rx) = mpsc::channel();
    images
        .load_keyed(req.clone(), Box::new(move |r| tx.send(r).unwrap()))
        .detach();
    let (_, key1, _lease) = next(&rx).unwrap();
    assert_eq!(decodes.load(Ordering::Relaxed), 1);

    let (called_tx, called_rx) = mpsc::channel();
    let (dropped_tx, dropped_rx) = mpsc::channel();
    struct DropSignal(mpsc::Sender<()>);
    impl Drop for DropSignal {
        fn drop(&mut self) {
            let _ = self.0.send(());
        }
    }
    let signal = DropSignal(dropped_tx);
    let _ticket = images
        .revalidate(
            &req,
            &key1.source,
            Some(Box::new(move |_| {
                let _keep = signal;
                let _ = called_tx.send(());
            })),
        )
        .expect("unbundled file revalidates");
    dropped_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("unchanged revalidation drops callback");
    assert!(called_rx.try_recv().is_err());
    assert_eq!(decodes.load(Ordering::Relaxed), 1);
}

#[test]
fn mid_decode_file_replacement_preserves_old_key_for_old_picture() {
    let dir = TempDir::new("mid-decode-key");
    std::fs::create_dir_all(&dir.0).unwrap();
    let path = dir.0.join("race.png");
    let red = crate::image::rgba_png(1, 1, &[255, 0, 0, 255]);
    let blue = crate::image::rgba_png(1, 1, &[0, 0, 255, 255]);
    let t1 = UNIX_EPOCH + Duration::from_secs(1_700_000_000);
    let t2 = t1 + Duration::from_secs(2);
    write_file_at(&path, &red, t1);

    let loader = own_loader();
    let budget = Budget::new(64 << 20);
    let (decode_started_tx, decode_started_rx) = mpsc::channel();
    let (decode_release_tx, decode_release_rx) = mpsc::channel();
    let release = Arc::new(Mutex::new(Some(decode_release_rx)));
    let expected_red = red.clone();
    let images = Images::new(&budget, move |bytes: &ImageData, target: &Target| {
        if bytes.bytes() == expected_red.as_slice() {
            let _ = decode_started_tx.send(());
            if let Some(rx) = release.lock().unwrap().take() {
                let _ = rx.recv_timeout(Duration::from_secs(10));
            }
        }
        let natural = target.natural.ok_or("no size")?;
        Ok((bytes.to_vec(), natural, 32))
    })
    .on(loader);
    let req = Request {
        location: Location::File(path.clone()),
        context: Context::default(),
        declared: None,
        want: Want::natural(1.0),
        frames: Frames::All,
        priority: Priority::Visible,
        progress: None,
    };

    let (tx1, rx1) = mpsc::channel();
    let _t1 = images.load_keyed(req.clone(), Box::new(move |r| tx1.send(r).unwrap()));
    decode_started_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("first decode started");

    // Replace the file and complete a newer load while the first decode is
    // still paused inside the decoder.
    write_file_at(&path, &blue, t2);
    let (tx2, rx2) = mpsc::channel();
    let _t2 = images.load_keyed(req.clone(), Box::new(move |r| tx2.send(r).unwrap()));
    let (second, key2, lease2) = next(&rx2).unwrap();
    assert_eq!(second.value, blue);

    // Let the older decode finish: its waiter receives the exact old key
    // rather than `key2`, and once its lease drops it retires immediately
    // because it was marked transient.
    decode_release_tx.send(()).unwrap();
    let (first, key1, lease1) = next(&rx1).unwrap();
    assert_eq!(first.value, red);
    assert_ne!(key1, key2);
    assert_ne!(key1.source, key2.source);
    assert!(images.memory().contains(&key1));
    assert!(images.memory().contains(&key2));
    drop(lease1);
    assert!(!images.memory().contains(&key1));
    assert!(images.memory().contains(&key2));
    drop(lease2);
}

#[test]
fn a_decode_leaves_the_last_lease_to_its_waiter() {
    let loader = own_loader();
    let gate = Gate::default();
    let context = gate.context();
    // No room: a picture goes the moment its last lease does.
    let budget = Budget::new(0);
    let (images, _) = images(&budget, loader);
    gate.open("asset:/a.png", Ok(png(8, 8)));
    let (tx, rx) = mpsc::channel();
    let used = budget.clone();
    let _ticket = images.load(
        request(&context, "asset:/a.png", 8.0),
        Box::new(move |r| {
            let (_, lease) = r.unwrap();
            let shown = used.used();
            drop(lease);
            tx.send((shown, used.used())).unwrap();
        }),
    );
    let (shown, after) = next(&rx);
    assert!(shown > 0);
    assert_eq!(after, 0, "the decode still holds the picture");
}

#[test]
fn loader_files_map_shrinks_when_last_entry_is_evicted() {
    let dir = TempDir::new("files-map-shrink");
    std::fs::create_dir_all(&dir.0).unwrap();
    let p1 = dir.0.join("one.png");
    let p2 = dir.0.join("two.png");
    let bytes = crate::image::rgba_png(2, 2, &[5; 2 * 2 * 4]);
    let t = UNIX_EPOCH + Duration::from_secs(1_700_000_000);
    write_file_at(&p1, &bytes, t);
    write_file_at(&p2, &bytes, t);

    let loader = own_loader();
    loader.set_encoded_limit(0);
    let budget = Budget::new(32);
    let (images, _) = images_with_bytes(&budget, loader);

    let load = |path: &Path| {
        let req = Request {
            location: Location::File(path.to_path_buf()),
            context: Context::default(),
            declared: None,
            want: Want::natural(1.0),
            frames: Frames::All,
            priority: Priority::Visible,
            progress: None,
        };
        let (tx, rx) = mpsc::channel();
        images
            .load_keyed(req, Box::new(move |r| tx.send(r).unwrap()))
            .detach();
        next(&rx).unwrap()
    };

    let (_, _, lease1) = load(&p1);
    assert_eq!(loader.tracked_files(), 1);
    drop(lease1);
    // Loading `p2` evicts `p1` from L4 (budget fits only one 32-byte entry),
    // which drops `p1` from `Loader::files` as well.
    let (_, _, lease2) = load(&p2);
    assert_eq!(loader.tracked_files(), 1);
    assert!(loader.file_key(&p1).is_none());
    assert!(loader.file_key(&p2).is_some());
    drop(lease2);
}

#[test]
fn bundled_files_hit_cached_synchronously_without_read_threads() {
    let dir = TempDir::new("bundled-cached");
    std::fs::create_dir_all(&dir.0).unwrap();
    let path = dir.0.join("icon.png");
    let first = crate::image::rgba_png(2, 2, &[1; 2 * 2 * 4]);
    let second = crate::image::rgba_png(2, 2, &[2; 2 * 2 * 4]);
    std::fs::write(&path, &first).unwrap();

    let context = Context {
        asset_base: Some(AssetBase::Directory(dir.0.clone())),
        ..Context::default()
    };
    let location = context.resolve("asset:/icon.png").unwrap();

    // Seed a fresh loader's L3 and decode once into `images`: no read thread
    // ever starts for a bundled file already in memory.
    let loader = own_loader();
    loader.keep_encoded(&location.key(), &ImageData::new(first.clone()));
    let budget = Budget::new(64 << 20);
    let decodes = Arc::new(AtomicUsize::new(0));
    let count = decodes.clone();
    let images = Images::new(&budget, move |bytes: &ImageData, target: &Target| {
        count.fetch_add(1, Ordering::Relaxed);
        let natural = target.natural.ok_or("no size")?;
        Ok((bytes.to_vec(), natural, 64))
    })
    .on(loader);
    let req = Request {
        location,
        context,
        declared: None,
        want: Want::natural(1.0),
        frames: Frames::All,
        priority: Priority::Visible,
        progress: None,
    };

    let (tx, rx) = mpsc::channel();
    images
        .load(req.clone(), Box::new(move |r| tx.send(r).unwrap()))
        .detach();
    let (decoded, lease) = next(&rx).unwrap();
    assert_eq!(decoded.value, first);
    assert_eq!(decodes.load(Ordering::Relaxed), 1);
    assert!(loader.reads_started.get().is_none());
    drop(lease);

    // Even if the file on disk is overwritten, a bundled asset hits `cached`
    // and `load` synchronously on the caller's thread with no disk stat or
    // read thread.
    std::fs::write(&path, &second).unwrap();
    let (cached, _lease) = images.cached(&req).expect("bundled asset stays cached");
    assert_eq!(cached.value, first);

    let (tx, rx) = mpsc::channel();
    images
        .load(req, Box::new(move |r| tx.send(r).unwrap()))
        .detach();
    assert_eq!(rx.try_recv().unwrap().unwrap().0.value, first);
    assert_eq!(decodes.load(Ordering::Relaxed), 1);
    assert!(loader.reads_started.get().is_none());
}

#[test]
fn decoded_files_stay_cached_when_encoded_cache_evicts_them_mid_decode() {
    const COUNT: usize = 8;
    let dir = TempDir::new("evict-mid-decode");
    std::fs::create_dir_all(&dir.0).unwrap();
    let modified = UNIX_EPOCH + Duration::from_secs(1_700_000_000);
    let mut paths = Vec::with_capacity(COUNT);
    let mut max_len = 0usize;
    for i in 0..COUNT {
        let mut pixels = Vec::with_capacity(16 * 16 * 4);
        for p in 0..(16 * 16) {
            pixels.extend_from_slice(&[
                ((i * 37 + p * 13) & 0xFF) as u8,
                ((i * 53 + p * 7) & 0xFF) as u8,
                ((i * 97 + p * 29) & 0xFF) as u8,
                255,
            ]);
        }
        let png = crate::image::rgba_png(16, 16, &pixels);
        max_len = max_len.max(png.len());
        let path = dir.0.join(format!("photo-{i}.png"));
        write_file_at(&path, &png, modified);
        paths.push(path);
    }

    let loader = own_loader();
    // Allow files to enter L3 (`size <= limit / 4`) while holding at most 4 so
    // later reads actually evict file 0 and call `forget_if_unused` mid-decode.
    loader.set_encoded_limit(max_len * 4);
    let budget = Budget::new(64 << 20);
    let decodes = Arc::new(AtomicUsize::new(0));
    let count = decodes.clone();
    let (started_tx, started_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    let release_rx = Arc::new(Mutex::new(release_rx));
    let images = Images::new(&budget, move |bytes: &ImageData, target: &Target| {
        let idx = count.fetch_add(1, Ordering::Relaxed);
        if idx == 0 {
            let _ = started_tx.send(());
            let _ = release_rx
                .lock()
                .unwrap()
                .recv_timeout(Duration::from_secs(10));
        }
        let natural = target.natural.ok_or("no size")?;
        Ok((bytes.len(), natural, 64))
    })
    .on(loader);

    let reqs: Vec<Request> = paths
        .into_iter()
        .map(|path| Request {
            location: Location::File(path),
            context: Context::default(),
            declared: None,
            want: Want::natural(1.0),
            frames: Frames::All,
            priority: Priority::Visible,
            progress: None,
        })
        .collect();

    let (tx, rx) = mpsc::channel();
    let mut tickets = Vec::with_capacity(COUNT);
    let tx0 = tx.clone();
    tickets.push(images.load_keyed(
        reqs[0].clone(),
        Box::new(move |r| tx0.send((0, r)).unwrap()),
    ));
    started_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("first decode started");

    // Load the remaining files so L3 evicts file 0's encoded bytes (and calls
    // `forget_if_unused`) while file 0's decode is still paused.
    for (i, req) in reqs.iter().enumerate().skip(1) {
        let txi = tx.clone();
        tickets.push(images.load_keyed(req.clone(), Box::new(move |r| txi.send((i, r)).unwrap())));
    }
    drop(tx);

    // Wait for the later files to finish and evict file 0 from L3 before
    // releasing file 0's decode.
    let mut results = Vec::with_capacity(COUNT);
    for _ in 0..(COUNT - 1) {
        results.push(
            rx.recv_timeout(Duration::from_secs(5))
                .expect("later load finished"),
        );
    }
    assert!(
        !lock(&loader.encoded)
            .entries
            .keys()
            .any(|k| k.contains("photo-0.png")),
        "file 0 must be evicted from L3 before its decode finishes"
    );
    assert_eq!(
        loader.tracked_files(),
        COUNT - 1,
        "L3 eviction should have dropped file 0's stamp while decode was in flight"
    );
    let _ = release_tx.send(());
    results.push(
        rx.recv_timeout(Duration::from_secs(5))
            .expect("first load finished"),
    );
    drop(tickets);

    let mut keys = Vec::with_capacity(COUNT);
    for (i, res) in results {
        let (_decoded, key, lease) = res.unwrap();
        keys.push((i, key));
        drop(lease);
    }
    assert_eq!(decodes.load(Ordering::Relaxed), COUNT);
    for (i, key) in &keys {
        assert!(
            images.memory().contains(key),
            "file {i} must stay cached in L4 even after L3 eviction mid-decode"
        );
        assert!(
            images.cached_keyed(&reqs[*i]).is_some(),
            "file {i} must hit cached_keyed synchronously"
        );
    }
    assert_eq!(decodes.load(Ordering::Relaxed), COUNT);
}

#[test]
fn passive_revalidate_retires_changed_file_without_decoding() {
    let dir = TempDir::new("passive-revalidate");
    std::fs::create_dir_all(&dir.0).unwrap();
    let path = dir.0.join("swatch.png");
    let red = crate::image::rgba_png(2, 2, &[255, 0, 0, 255].repeat(4));
    let blue = crate::image::rgba_png(2, 2, &[0, 0, 255, 255].repeat(4));
    let t1 = UNIX_EPOCH + Duration::from_secs(1_700_000_000);
    let t2 = t1 + Duration::from_secs(2);
    write_file_at(&path, &red, t1);

    let loader = own_loader();
    let budget = Budget::new(64 << 20);
    let (images, decodes) = images_with_bytes(&budget, loader);
    let req = Request {
        location: Location::File(path.clone()),
        context: Context::default(),
        declared: None,
        want: Want::natural(1.0),
        frames: Frames::All,
        priority: Priority::Visible,
        progress: None,
    };

    let (tx, rx) = mpsc::channel();
    images
        .load_keyed(req.clone(), Box::new(move |r| tx.send(r).unwrap()))
        .detach();
    let (_, key1, lease1) = next(&rx).unwrap();
    drop(lease1);
    assert_eq!(decodes.load(Ordering::Relaxed), 1);

    write_file_at(&path, &blue, t2);
    images
        .revalidate(&req, &key1.source, None)
        .expect("unbundled file revalidates")
        .detach();

    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while images.memory().contains(&key1) {
        assert!(
            std::time::Instant::now() < deadline,
            "timed out waiting for passive revalidate to retire key1"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(images.cached_keyed(&req).is_none());
    assert_eq!(decodes.load(Ordering::Relaxed), 1);
}

#[test]
fn bytes_in_memory_decode_at_another_size_without_a_download_slot() {
    let dir = TempDir::new("l3-other-size");
    std::fs::create_dir_all(&dir.0).unwrap();
    let path = dir.0.join("photo.png");
    let time = UNIX_EPOCH + Duration::from_secs(1_700_000_000);
    write_file_at(&path, &png(400, 400), time);

    let loader = own_loader();
    let (images, decodes) = images(&Budget::new(64 << 20), loader);
    let load = |side: f32| {
        let (tx, rx) = mpsc::channel();
        let request = Request {
            location: Location::File(path.clone()),
            ..request(&Context::default(), "file:///unused.png", side)
        };
        images
            .load(request, Box::new(move |r| tx.send(r).unwrap()))
            .detach();
        rx
    };
    assert!(next(&load(20.0)).is_ok());

    let gate = Gate::default();
    let context = gate.context();
    let _busy = occupy(loader, &gate, &context);
    assert!(next(&load(100.0)).is_ok());
    assert_eq!(decodes.lock().unwrap().len(), 2);

    // The file went: the load still ends, with an error.
    std::fs::remove_file(&path).unwrap();
    assert!(next(&load(200.0)).is_err());
}

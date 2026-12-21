use std::{
    cell::Cell,
    fs,
    path::{Path, PathBuf},
    sync::Mutex,
    thread,
};

use syn::{
    Attribute, Meta, Token,
    punctuated::Punctuated,
    visit::{self, Visit},
};

use super::{AccessError, LocalKey};

#[test]
fn each_thread_has_its_own_value() {
    static COUNT: LocalKey<Cell<u32>> = LocalKey::new(|| Cell::new(7));
    COUNT.set(1);
    assert_eq!(thread::spawn(|| COUNT.get()).join().unwrap(), 7);
    assert_eq!(COUNT.replace(2), 1);
    assert_eq!(COUNT.take(), 2);
    assert_eq!(COUNT.get(), 0);
}

/// More statics than any system has keys (Android's 128, macOS's 512,
/// glibc's 1024): one key per static would run out.
#[test]
fn statics_share_one_key() {
    const N: usize = 4096;
    static KEYS: [LocalKey<Cell<usize>>; N] =
        [const { LocalKey::new(|| Cell::new(usize::MAX)) }; N];
    thread::spawn(|| {
        for (i, key) in KEYS.iter().enumerate() {
            key.set(i);
        }
        assert!(KEYS.iter().enumerate().all(|(i, key)| key.get() == i));
    })
    .join()
    .unwrap();
}

/// The forms NSH's statics are declared in, as Android expands them.
mod declared {
    use std::cell::{Cell, RefCell};

    crate::__pooled_statics! {
        /// A doc comment.
        #[allow(clippy::missing_const_for_thread_local, reason = "an attribute")]
        pub(crate) static CONST: Cell<u32> = const { Cell::new(1) };
        static LAZY: RefCell<Vec<u32>> = RefCell::new(vec![2]);
        #[cfg(test)]
        static LAST: Cell<u32> = Cell::new(3)
    }

    pub(super) fn read() -> (u32, Vec<u32>, u32) {
        crate::__pooled_statics!(static IN_FN: Cell<u32> = const { Cell::new(4) });
        (
            CONST.get() + IN_FN.get() - 4,
            LAZY.with_borrow(Clone::clone),
            LAST.get(),
        )
    }
}

#[test]
fn the_macro_takes_std_forms() {
    assert_eq!(declared::read(), (1, vec![2], 3));
    declared::CONST.set(5);
    assert_eq!(declared::CONST.get(), 5);
}

/// `set` gives a thread its value without `init`, as std's does.
#[test]
fn set_skips_init() {
    static MADE: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    static VALUE: LocalKey<Cell<u32>> = LocalKey::new(|| {
        MADE.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        Cell::new(0)
    });
    thread::spawn(|| {
        VALUE.set(9);
        assert_eq!(VALUE.get(), 9);
    })
    .join()
    .unwrap();
    assert_eq!(MADE.load(std::sync::atomic::Ordering::Relaxed), 0);
}

/// A value that logs its drop, with what `read` saw then.
struct Logs(&'static str, &'static Mutex<Vec<String>>, fn() -> String);

impl Drop for Logs {
    fn drop(&mut self) {
        let seen = (self.2)();
        self.1.lock().unwrap().push(format!("{} {seen}", self.0));
    }
}

#[test]
fn exiting_drops_last_made_first_and_the_rest_stay_readable() {
    static LOG: Mutex<Vec<String>> = Mutex::new(Vec::new());
    static NUMBER: LocalKey<Cell<u32>> = LocalKey::new(|| Cell::new(0));
    static FIRST: LocalKey<Logs> =
        LocalKey::new(|| Logs("first", &LOG, || NUMBER.get().to_string()));
    static SECOND: LocalKey<Logs> =
        LocalKey::new(|| Logs("second", &LOG, || NUMBER.get().to_string()));
    thread::spawn(|| {
        NUMBER.set(5);
        FIRST.with(|_| {});
        SECOND.with(|_| {});
    })
    .join()
    .unwrap();
    assert_eq!(*LOG.lock().unwrap(), ["second 5", "first 5"]);
}

#[test]
fn a_value_dropping_cannot_be_read() {
    static LOG: Mutex<Vec<String>> = Mutex::new(Vec::new());
    static SELF: LocalKey<Logs> = LocalKey::new(|| {
        Logs("self", &LOG, || {
            format!("{:?}", SELF.try_with(|_| ()).err())
        })
    });
    thread::spawn(|| SELF.with(|_| {})).join().unwrap();
    assert_eq!(
        *LOG.lock().unwrap(),
        [format!("self {:?}", Some(AccessError))]
    );
}

#[test]
fn a_value_made_again_as_the_thread_exits_is_dropped_too() {
    static LOG: Mutex<Vec<String>> = Mutex::new(Vec::new());
    static EARLY: LocalKey<Logs> = LocalKey::new(|| {
        Logs("early", &LOG, || {
            LATE.with(|_| {});
            String::new()
        })
    });
    static LATE: LocalKey<Logs> = LocalKey::new(|| Logs("late", &LOG, String::new));
    thread::spawn(|| {
        EARLY.with(|_| {});
        LATE.with(|_| {});
    })
    .join()
    .unwrap();
    // `late` went first, `early` made it again, and the next round dropped it.
    assert_eq!(*LOG.lock().unwrap(), ["late ", "early ", "late "]);
}

/// The crates an Android app links: their thread-locals must not take a
/// key each (`pooled_thread_local!`). Tests run on the host only.
const ANDROID_CRATES: &[&str] = &[
    "nsh-core",
    "nsh-base",
    "nsh-js",
    "nsh-engine",
    "nsh-extra",
    "nsh-platform-android",
];

#[test]
fn android_crates_pool_their_thread_locals() {
    let crates = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    let mut found = Vec::new();
    for name in ANDROID_CRATES {
        let mut files = Vec::new();
        sources(&crates.join(name).join("src"), &mut files);
        for file in files {
            let text = fs::read_to_string(&file).expect("read source");
            let parsed = syn::parse_file(&text).expect("parse source");
            let file = file.strip_prefix(&crates).unwrap_or(&file);
            let mut scan = StdThreadLocals {
                file,
                found: &mut found,
            };
            scan.visit_file(&parsed);
        }
    }
    assert!(
        found.is_empty(),
        "declare these with `nsh_core::pooled_thread_local!`, not std's `thread_local!` \
         (each takes one of Android's 128 thread-local keys):\n{}",
        found.join("\n")
    );
}

#[test]
fn the_scan_finds_std_thread_locals_outside_tests() {
    let text = "
        thread_local! { static A: u8 = 0; }
        fn f() { std::thread_local!(static B: u8 = 0); }
        #[cfg(not(test))]
        mod live { thread_local! { static C: u8 = 0; } }
        nsh_core::pooled_thread_local! { static POOLED: u8 = 0; }
        #[cfg(test)]
        mod tests { thread_local! { static T1: u8 = 0; } }
        #[cfg(all(test, unix))]
        fn t2() { thread_local! { static T2: u8 = 0; } }
        #[test]
        fn t3() { thread_local! { static T3: u8 = 0; } }
        #[cfg(test)]
        thread_local! { static T4: u8 = 0; }
    ";
    let mut found = Vec::new();
    StdThreadLocals {
        file: Path::new("x.rs"),
        found: &mut found,
    }
    .visit_file(&syn::parse_file(text).unwrap());
    assert_eq!(found, ["x.rs: A", "x.rs: B", "x.rs: C"]);
}

fn sources(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(dir).expect("read src") {
        let path = entry.expect("entry").path();
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or_default();
        // Test modules (`tests/`, `tests.rs`, `*_tests.rs`) run on the host only.
        if name == "tests" || name == "tests.rs" || name.ends_with("_tests.rs") {
            continue;
        }
        if path.is_dir() {
            sources(&path, out);
        } else if path.extension().is_some_and(|e| e == "rs") {
            out.push(path);
        }
    }
}

/// Finds std's `thread_local!` outside test code.
struct StdThreadLocals<'a> {
    file: &'a Path,
    found: &'a mut Vec<String>,
}

/// Whether `attrs` make an item test-only (`#[test]`, `#[cfg(test)]`,
/// `#[cfg(all(test, ...))]`).
fn is_test(attrs: &[Attribute]) -> bool {
    fn needs_test(meta: &Meta) -> bool {
        match meta {
            Meta::Path(path) => path.is_ident("test"),
            Meta::List(list) if list.path.is_ident("all") => list
                .parse_args_with(Punctuated::<Meta, Token![,]>::parse_terminated)
                .is_ok_and(|metas| metas.iter().any(needs_test)),
            _ => false,
        }
    }
    attrs.iter().any(|a| {
        a.path().is_ident("test")
            || (a.path().is_ident("cfg") && a.parse_args::<Meta>().is_ok_and(|m| needs_test(&m)))
    })
}

impl<'ast> Visit<'ast> for StdThreadLocals<'_> {
    fn visit_item_mod(&mut self, i: &'ast syn::ItemMod) {
        if !is_test(&i.attrs) {
            visit::visit_item_mod(self, i);
        }
    }

    fn visit_item_fn(&mut self, i: &'ast syn::ItemFn) {
        if !is_test(&i.attrs) {
            visit::visit_item_fn(self, i);
        }
    }

    fn visit_item_impl(&mut self, i: &'ast syn::ItemImpl) {
        if !is_test(&i.attrs) {
            visit::visit_item_impl(self, i);
        }
    }

    fn visit_item_macro(&mut self, i: &'ast syn::ItemMacro) {
        if !is_test(&i.attrs) {
            visit::visit_item_macro(self, i);
        }
    }

    fn visit_stmt_macro(&mut self, i: &'ast syn::StmtMacro) {
        if !is_test(&i.attrs) {
            visit::visit_stmt_macro(self, i);
        }
    }

    fn visit_expr_block(&mut self, i: &'ast syn::ExprBlock) {
        if !is_test(&i.attrs) {
            visit::visit_expr_block(self, i);
        }
    }

    fn visit_macro(&mut self, i: &'ast syn::Macro) {
        if i.path
            .segments
            .last()
            .is_some_and(|s| s.ident == "thread_local")
        {
            let tokens = i.tokens.to_string();
            let words: Vec<&str> = tokens.split_whitespace().collect();
            for pair in words.windows(2) {
                if pair[0] == "static" {
                    self.found
                        .push(format!("{}: {}", self.file.display(), pair[1]));
                }
            }
        }
        visit::visit_macro(self, i);
    }
}

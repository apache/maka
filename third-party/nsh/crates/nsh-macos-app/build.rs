//! Resolves the gates of `nsh/base`'s parts (`src/main.rs`) to the parts:
//! the runner built here has every part its features have. `nsh package`
//! links the same objects again, pointing the gates of the parts an app
//! does not import at `nsh_part_none` instead (#1644).

/// The parts with a gate, and the feature each needs (`None`: always built).
const PARTS: &[(&str, Option<&str>)] = &[
    ("menu", None),
    ("overlays", None),
    ("select", None),
    ("command", None),
    ("combobox", None),
    ("toast", None),
    ("pickers", None),
    ("color_picker", None),
    ("emoji_picker", Some("EMOJI_PICKER")),
    ("carousel", None),
    ("tree", None),
    ("fields", None),
    ("text_view", None),
    ("editor", Some("EDITOR")),
    ("diff", Some("EDITOR")),
    ("rich_editor", Some("RICH_EDITOR")),
    ("data_table", None),
    ("table", None),
    ("dock", None),
    ("resizable", None),
    ("plot", Some("PLOT")),
    ("term", Some("TERM")),
];

/// The parts of the feature `nshm`: each module of `nsh-extra`, and
/// `nsh-icon`.
const NSHM_PARTS: &[&str] = &[
    "extra_camera",
    "extra_location",
    "extra_photos",
    "extra_push",
    "extra_share",
    "extra_speech",
    "icon",
];

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("macos") {
        return;
    }
    for (part, feature) in PARTS {
        if feature.is_some_and(|f| std::env::var_os(format!("CARGO_FEATURE_{f}")).is_none()) {
            continue;
        }
        println!("cargo:rustc-link-arg-bins=-Wl,-alias,_nsh_have_{part},_nsh_part_{part}");
    }
    // The official nshm (`src/main.rs` `nshm`).
    if std::env::var_os("CARGO_FEATURE_NSHM").is_some() {
        for part in NSHM_PARTS {
            println!("cargo:rustc-link-arg-bins=-Wl,-alias,_nsh_have_{part},_nsh_part_{part}");
        }
    }
    // Not exported, as an executable's symbols are by default: a part whose
    // gate points elsewhere then has nothing that keeps it, and
    // `-dead_strip` drops it.
    for symbol in ["_nsh_have_*", "_nsh_part_*"] {
        println!("cargo:rustc-link-arg-bins=-Wl,-unexported_symbol,{symbol}");
    }
}

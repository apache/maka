//! `OtpInput`: typing, Backspace, paste and the length on the native field
//! over its cells, digits only, the code the app owns or its own, the
//! events, masked cells, the disabled state and the filled cells'
//! `data-filled`.

use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, Mutex},
    time::Duration,
};

use nsh_base::{
    OtpInput, OtpInputApi, OtpInputCompleteEvent, OtpInputValidationType, input, otp_input,
};
use nsh_core::{
    AutoFill, Color, Command, EventKind, EventPayload, MountItem, NodeId, PasteEvent, PayloadValue,
    Size,
    animation::{AnimationId, AnimationOp},
    platform::Os,
    prelude::*,
};
use nsh_engine::EngineConfig;
use nsh_testing::Headless;

/// The inputs made: their ids, whether each is secure, and whether it is
/// a one-time code's field.
type Inputs = Arc<Mutex<Vec<(NodeId, bool, bool)>>>;

fn start<C: Component<Props = ()>>() -> Headless {
    start_observing::<C>().0
}

/// [`start`], with the inputs made: whether each is secure, and whether
/// it is a one-time code's field.
fn start_observing<C: Component<Props = ()>>() -> (Headless, Inputs) {
    start_observing_with(EngineConfig {
        viewport: Size::new(px(390.0), px(844.0)),
        ..EngineConfig::new(nsh_testing::windowed_root::<C>())
    })
}

/// [`start_observing`] with `config`.
fn start_observing_with(config: EngineConfig) -> (Headless, Inputs) {
    let mut app = Headless::start(config).unwrap();
    let inputs: Inputs = Arc::new(Mutex::new(Vec::new()));
    let seen = inputs.clone();
    app.observe(move |_, batch| {
        let mut seen = seen.lock().unwrap();
        for item in &batch.items {
            if let MountItem::Input { id, config } = item {
                let code = config.auto_fill == AutoFill::OneTimeCode;
                match seen.iter_mut().find(|(i, ..)| i == id) {
                    Some(input) => (input.1, input.2) = (config.secure, code),
                    None => seen.push((*id, config.secure, code)),
                }
            }
        }
    });
    app.first_render().unwrap();
    (app, inputs)
}

/// The cells' size: an `OtpInput` has no look of its own, so without one
/// its cells, and the field over them, have no size, and the screen (as a
/// user) finds nothing to type into.
fn sized(input: nsh_base::OtpInputElement) -> nsh_base::OtpInputElement {
    input.cell_style(|s| s.w(px(30.0)).h(px(40.0)))
}

/// What the app heard, as texts on screen.
#[derive(Clone, Copy)]
struct Log {
    changes: Signal<Vec<String>>,
    completes: Signal<Vec<String>>,
    focus: Signal<(u32, u32)>,
}

impl Log {
    fn new() -> Self {
        Self {
            changes: signal(Vec::new()),
            completes: signal(Vec::new()),
            focus: signal((0, 0)),
        }
    }

    fn view(self) -> impl IntoElement {
        view()
            .child(text(move || {
                format!("Changes [{}]", self.changes.get().join(","))
            }))
            .child(text(move || {
                format!("Completes [{}]", self.completes.get().join(","))
            }))
            .child(text(move || {
                let (focus, blur) = self.focus.get();
                format!("Focus {focus} Blur {blur}")
            }))
    }

    fn change(self, value: &SharedString) {
        self.changes.update(|c| c.push(value.to_string()));
    }

    fn complete(self, event: &OtpInputCompleteEvent) {
        self.completes.update(|c| c.push(event.value.to_string()));
    }
}

/// Six digits of its own, a field to move the focus to.
#[component]
fn Uncontrolled() -> impl IntoElement {
    let log = Log::new();
    view()
        .child(
            view().test_id("otp").child(
                sized(otp_input())
                    .length(6u32)
                    .accessibility_label("Code")
                    .on_change(move |v: &SharedString| log.change(v))
                    .on_complete(move |e: &OtpInputCompleteEvent| log.complete(e))
                    .on_focus(move || log.focus.update(|f| f.0 += 1))
                    .on_blur(move || log.focus.update(|f| f.1 += 1)),
            ),
        )
        .child(view().test_id("other").child(input()))
        .child(log.view())
}

/// Eight letters and digits of its own, as a sign-in code.
#[component]
fn Alphanumeric() -> impl IntoElement {
    let log = Log::new();
    view()
        .child(
            view().test_id("otp").child(
                sized(otp_input())
                    .length(8u32)
                    .validation_type(OtpInputValidationType::Alphanumeric)
                    .accessibility_label("Code")
                    .on_change(move |v: &SharedString| log.change(v))
                    .on_complete(move |e: &OtpInputCompleteEvent| log.complete(e)),
            ),
        )
        .child(log.view())
}

/// The code the app owns, kept when `locked`; a default value.
#[component]
fn Controlled() -> impl IntoElement {
    let log = Log::new();
    let code = signal(SharedString::from("12"));
    let locked = signal(false);
    view()
        .child(
            view().test_id("otp").child(
                sized(otp_input())
                    .length(4u32)
                    .groups(2u32)
                    .value(move || Some(code.get()))
                    .on_change(move |v: &SharedString| {
                        log.change(v);
                        if !locked.get_untracked() {
                            code.set(v.clone());
                        }
                    }),
            ),
        )
        .child(
            view()
                .test_id("defaulted")
                .child(sized(otp_input()).length(4u32).default_value("98")),
        )
        .child(
            view()
                .test_id("clear")
                .on_press(move || code.set(SharedString::default()))
                .child(text("Clear")),
        )
        .child(
            view()
                .test_id("lock")
                .on_press(move || locked.set(true))
                .child(text("Lock")),
        )
        .child(text(move || format!("Code [{}]", code.get())))
        .child(log.view())
}

/// The code the app owns, set a turn after `onChange`, as a TSX app's
/// comes back.
#[component]
fn Late() -> impl IntoElement {
    let code = signal(SharedString::default());
    view()
        .child(
            view().test_id("otp").child(
                sized(otp_input())
                    .length(6u32)
                    .value(move || Some(code.get()))
                    .on_change(move |v: &SharedString| {
                        let v = v.clone();
                        set_timeout(Duration::from_millis(1), move || code.set(v));
                    }),
            ),
        )
        .child(text(move || format!("Code [{}]", code.get())))
}

/// Masked and disabled inputs.
#[component]
fn States() -> impl IntoElement {
    view()
        .child(
            view().test_id("masked").child(
                sized(otp_input())
                    .length(4u32)
                    .masked(true)
                    .accessibility_label("Masked"),
            ),
        )
        .child(
            view().test_id("disabled").child(
                sized(otp_input())
                    .length(4u32)
                    .disabled(true)
                    .default_value("12")
                    .accessibility_label("Disabled"),
            ),
        )
}

/// The color [`Filled`]'s `data-filled:` class gives a cell.
const FILLED: Color = Color(0x0101_01ff);

/// Codes whose filled cells take a background from `data-filled:`, one
/// masked.
#[component]
fn Filled() -> impl IntoElement {
    view()
        .child(
            view().test_id("otp").child(
                sized(otp_input())
                    .length(4u32)
                    .groups(2u32)
                    .default_value("1")
                    .cell_class("data-filled:bg-[#010101]")
                    .accessibility_label("Code"),
            ),
        )
        .child(
            view().test_id("masked").child(
                sized(otp_input())
                    .length(3u32)
                    .masked(true)
                    .default_value("12")
                    .cell_class("data-filled:bg-[#010101]")
                    .accessibility_label("Masked"),
            ),
        )
}

/// [`Filled`], and how many cells the latest styles fill.
fn start_filled() -> (Headless, Arc<Mutex<HashMap<NodeId, bool>>>) {
    let mut app = Headless::start(EngineConfig {
        viewport: Size::new(px(390.0), px(844.0)),
        ..EngineConfig::new(nsh_testing::windowed_root::<Filled>())
    })
    .unwrap();
    let styles = Arc::new(Mutex::new(HashMap::new()));
    let seen = styles.clone();
    app.observe(move |_, batch| {
        let mut seen = seen.lock().unwrap();
        for item in &batch.items {
            match item {
                MountItem::ViewStyle { id, style } => {
                    seen.insert(*id, style.background_color == FILLED);
                }
                MountItem::Delete { id } => {
                    seen.remove(id);
                }
                _ => {}
            }
        }
    });
    app.first_render().unwrap();
    (app, styles)
}

fn filled_cells(styles: &Mutex<HashMap<NodeId, bool>>) -> usize {
    styles.lock().unwrap().values().filter(|f| **f).count()
}

fn see(app: &mut Headless, text: &str) {
    app.wait_for_within(text, Duration::from_secs(2)).unwrap();
}

/// The field's text, once the input took back what it dropped.
fn field(app: &mut Headless, selector: &str) -> String {
    app.wait(Duration::from_millis(50)).unwrap();
    app.screen()
        .input_text(selector)
        .unwrap()
        .expect("a field")
        .to_owned()
}

#[test]
fn typing_digits_fills_the_cells_and_reports_each_change() {
    let mut app = start::<Uncontrolled>();
    app.type_text("id:otp", "123").unwrap();
    see(&mut app, "Changes [1,12,123]");
    for digit in ["1", "2", "3"] {
        assert!(app.shows(digit), "{digit}: {:?}", app.screen().texts());
    }
    assert_eq!(field(&mut app, "id:otp"), "123");
    see(&mut app, "Completes []");
}

#[test]
fn other_characters_are_dropped_and_the_field_keeps_the_code() {
    let mut app = start::<Uncontrolled>();
    app.type_text("id:otp", "1a2-").unwrap();
    see(&mut app, "Changes [1,12]");
    assert_eq!(field(&mut app, "id:otp"), "12");
    assert!(!app.shows("a"));
}

#[test]
fn full_width_digits_are_taken_as_ascii_digits() {
    let mut app = start::<Uncontrolled>();
    app.type_text("id:otp", "１２").unwrap();
    see(&mut app, "Changes [1,12]");
    assert_eq!(field(&mut app, "id:otp"), "12");
}

#[test]
fn backspace_removes_the_last_digit() {
    let mut app = start::<Uncontrolled>();
    app.type_text("id:otp", "123").unwrap();
    app.press_key("backspace").unwrap();
    see(&mut app, "Changes [1,12,123,12]");
    assert!(!app.shows("3"));
    assert_eq!(field(&mut app, "id:otp"), "12");
}

#[test]
fn the_length_caps_the_code_and_completes_it_once() {
    let mut app = start::<Uncontrolled>();
    app.type_text("id:otp", "1234567").unwrap();
    see(&mut app, "Changes [1,12,123,1234,12345,123456]");
    see(&mut app, "Completes [123456]");
    assert_eq!(field(&mut app, "id:otp"), "123456");
    // More keys change nothing and complete nothing.
    app.type_text("id:otp", "8").unwrap();
    see(&mut app, "Completes [123456]");
    assert_eq!(field(&mut app, "id:otp"), "123456");
}

#[test]
fn a_pasted_code_replaces_the_code_and_shorter_text_is_appended() {
    let mut app = start::<Uncontrolled>();
    app.type_text("id:otp", "1").unwrap();
    app.paste("id:otp", &PasteEvent::new("98-76-54-32"))
        .unwrap();
    see(&mut app, "Changes [1,987654]");
    see(&mut app, "Completes [987654]");
    assert_eq!(field(&mut app, "id:otp"), "987654");

    let mut app = start::<Uncontrolled>();
    app.type_text("id:otp", "12").unwrap();
    app.paste("id:otp", &PasteEvent::new(" 3 4")).unwrap();
    see(&mut app, "Changes [1,12,1234]");
    assert_eq!(field(&mut app, "id:otp"), "1234");
}

#[test]
fn the_focus_is_reported_as_it_comes_and_goes() {
    let mut app = start::<Uncontrolled>();
    app.type_text("id:otp", "").unwrap();
    see(&mut app, "Focus 1 Blur 0");
    app.type_text("id:other", "x").unwrap();
    see(&mut app, "Focus 1 Blur 1");
}

#[test]
fn the_caret_stays_at_the_end() {
    let (mut app, inputs) = start_observing::<Uncontrolled>();
    app.type_text("id:otp", "12").unwrap();
    see(&mut app, "Changes [1,12]");
    // A press into the middle of the field's text moves its caret there,
    // which goes back to the end.
    let field = inputs
        .lock()
        .unwrap()
        .iter()
        .find(|i| i.2)
        .expect("the field")
        .0;
    let at = PayloadValue::Number;
    app.engine().control().dispatch_event(
        field,
        EventKind::SelectionChange,
        EventPayload::Map(vec![("start", at(1.0)), ("end", at(1.0))]),
    );
    app.wait(Duration::from_millis(50)).unwrap();
    assert!(
        app.screen()
            .commands()
            .contains(&(field, Command::SetSelection { start: 2, end: 2 })),
        "{:?}",
        app.screen().commands()
    );
}

/// AppKit tells of the caret an edit leaves before the edit's text
/// (#3780): typing must not take the caret back to where the text the
/// input knows ends, or the next digit goes in before the last one.
#[test]
fn a_caret_reported_before_its_edit_is_not_moved_back() {
    let mut config = EngineConfig {
        viewport: Size::new(px(390.0), px(844.0)),
        ..EngineConfig::new(nsh_testing::windowed_root::<Uncontrolled>())
    };
    config.environment.os = Os::MacOs;
    let (mut app, inputs) = start_observing_with(config);
    app.type_text("id:otp", "123456").unwrap();
    see(&mut app, "Changes [1,12,123,1234,12345,123456]");
    let field = inputs
        .lock()
        .unwrap()
        .iter()
        .find(|i| i.2)
        .expect("the field")
        .0;
    app.wait(Duration::from_millis(50)).unwrap();
    let moved: Vec<_> = app
        .screen()
        .commands()
        .iter()
        .filter(|(id, c)| *id == field && matches!(c, Command::SetSelection { .. }))
        .cloned()
        .collect();
    assert!(moved.is_empty(), "the caret was moved: {moved:?}");
}

#[test]
fn the_apps_code_is_shown_and_only_its_changes_reported() {
    let mut app = start::<Controlled>();
    see(&mut app, "Code [12]");
    assert!(app.shows("1") && app.shows("2"));
    assert_eq!(field(&mut app, "id:otp"), "12");
    // The app takes the user's change.
    app.type_text("id:otp", "3").unwrap();
    see(&mut app, "Code [123]");
    see(&mut app, "Changes [123]");
    // A code the app sets is shown and put in the field, not reported.
    app.press("id:clear").unwrap();
    see(&mut app, "Code []");
    assert!(!app.shows("1"));
    assert_eq!(field(&mut app, "id:otp"), "");
    see(&mut app, "Changes [123]");
    // A change the app keeps out is reported, and the cells keep its code.
    app.press("id:lock").unwrap();
    app.type_text("id:otp", "7").unwrap();
    see(&mut app, "Changes [123,7]");
    see(&mut app, "Code []");
    assert!(!app.shows("7"));
}

#[test]
fn keys_typed_before_the_apps_code_comes_back_build_on_each_other() {
    let mut app = start::<Late>();
    app.type_text("id:otp", "135").unwrap();
    see(&mut app, "Code [135]");
    assert_eq!(field(&mut app, "id:otp"), "135");
    for digit in ["1", "3", "5"] {
        assert!(app.shows(digit), "{digit}: {:?}", app.screen().texts());
    }
    app.press_key("backspace").unwrap();
    see(&mut app, "Code [13]");
    assert_eq!(field(&mut app, "id:otp"), "13");
}

#[test]
fn a_default_value_is_the_first_code() {
    let mut app = start::<Controlled>();
    assert!(app.shows("9") && app.shows("8"));
    assert_eq!(field(&mut app, "id:defaulted"), "98");
    app.type_text("id:defaulted", "7").unwrap();
    app.wait(Duration::from_millis(50)).unwrap();
    assert!(app.shows("7"));
    assert_eq!(field(&mut app, "id:defaulted"), "987");
}

#[test]
fn masked_cells_show_bullets_and_the_field_is_secure() {
    let (mut app, inputs) = start_observing::<States>();
    // The masked field is secure (screen readers do not read it), the
    // other is not.
    let mut secure: Vec<bool> = inputs.lock().unwrap().iter().map(|i| i.1).collect();
    secure.sort();
    assert_eq!(secure, [false, true], "{:?}", inputs.lock().unwrap());
    app.type_text("id:masked", "34").unwrap();
    app.wait(Duration::from_millis(50)).unwrap();
    let bullets = app
        .screen()
        .texts()
        .iter()
        .filter(|t| t.trim() == "\u{2022}")
        .count();
    assert_eq!(bullets, 2, "{:?}", app.screen().texts());
    assert!(!app.shows("3") && !app.shows("4"));
    assert_eq!(field(&mut app, "id:masked"), "34");
    // The disabled input's code is not masked.
    assert!(app.shows("1") && app.shows("2"));
}

#[test]
fn a_disabled_input_takes_no_input() {
    let app = start::<States>();
    assert!(!app.screen().enabled("label:Disabled").unwrap());
    assert!(app.screen().enabled("label:Masked").unwrap());
}

#[test]
fn the_caret_blinks_without_mount_items() {
    let mut app = Headless::start(EngineConfig {
        viewport: Size::new(px(390.0), px(844.0)),
        clock: nsh_engine::Clock::manual(std::time::SystemTime::now()),
        ..EngineConfig::new(nsh_testing::windowed_root::<Uncontrolled>())
    })
    .unwrap();
    let items = Arc::new(Mutex::new(0usize));
    let seen = items.clone();
    app.observe(move |_, batch| *seen.lock().unwrap() += batch.items.len());
    app.first_render().unwrap();
    app.type_text("id:otp", "1").unwrap();
    see(&mut app, "Changes [1]");
    app.run_for(Duration::from_millis(100)).unwrap();
    *items.lock().unwrap() = 0;
    // Four blinks: the caret's opacity moves natively, the engine sends
    // nothing.
    app.run_for(Duration::from_secs(2)).unwrap();
    assert_eq!(
        *items.lock().unwrap(),
        0,
        "mount items while the caret blinks"
    );
}

#[test]
fn filled_cells_take_their_data_filled_classes() {
    let (mut app, styles) = start_filled();
    // The code's first digit and the masked code's two (bullets, filled
    // all the same).
    assert_eq!(filled_cells(&styles), 3);
    app.type_text("id:otp", "23").unwrap();
    app.wait(Duration::from_millis(50)).unwrap();
    assert_eq!(field(&mut app, "id:otp"), "123");
    assert_eq!(filled_cells(&styles), 5);
    // Backspace empties the last cell, which loses the class.
    app.press_key("backspace").unwrap();
    app.wait(Duration::from_millis(50)).unwrap();
    assert_eq!(field(&mut app, "id:otp"), "12");
    assert_eq!(filled_cells(&styles), 4);
}

#[test]
fn an_alphanumeric_code_takes_letters_upper_cased_and_digits() {
    let mut app = start::<Alphanumeric>();
    app.type_text("id:otp", "a1-b").unwrap();
    see(&mut app, "Changes [A,A1,A1B]");
    assert_eq!(field(&mut app, "id:otp"), "A1B");
    assert!(
        app.shows("A") && app.shows("B"),
        "{:?}",
        app.screen().texts()
    );
    assert!(!app.shows("a") && !app.shows("-"));
}

#[test]
fn an_alphanumeric_code_takes_full_width_letters_and_digits_as_ascii() {
    let mut app = start::<Alphanumeric>();
    app.type_text("id:otp", "ａＢ１").unwrap();
    see(&mut app, "Changes [A,AB,AB1]");
    assert_eq!(field(&mut app, "id:otp"), "AB1");
}

#[test]
fn backspace_removes_the_last_character_of_an_alphanumeric_code() {
    let mut app = start::<Alphanumeric>();
    app.type_text("id:otp", "ab").unwrap();
    app.press_key("backspace").unwrap();
    see(&mut app, "Changes [A,AB,A]");
    assert!(!app.shows("B"));
    assert_eq!(field(&mut app, "id:otp"), "A");
}

#[test]
fn a_pasted_alphanumeric_code_replaces_the_code() {
    let mut app = start::<Alphanumeric>();
    app.type_text("id:otp", "z").unwrap();
    app.paste("id:otp", &PasteEvent::new("ab12-cd34")).unwrap();
    see(&mut app, "Changes [Z,AB12CD34]");
    see(&mut app, "Completes [AB12CD34]");
    assert_eq!(field(&mut app, "id:otp"), "AB12CD34");
}

/// The keyboards `C`'s one-time code field asks for, as it is mounted.
fn keyboards<C: Component<Props = ()>>() -> Vec<KeyboardType> {
    let mut app = Headless::start(EngineConfig {
        viewport: Size::new(px(390.0), px(844.0)),
        ..EngineConfig::new(nsh_testing::windowed_root::<C>())
    })
    .unwrap();
    let keyboards = Arc::new(Mutex::new(Vec::new()));
    let seen = keyboards.clone();
    app.observe(move |_, batch| {
        for item in &batch.items {
            if let MountItem::Input { config, .. } = item
                && config.auto_fill == AutoFill::OneTimeCode
            {
                seen.lock().unwrap().push(config.keyboard);
            }
        }
    });
    app.first_render().unwrap();
    keyboards.lock().unwrap().clone()
}

#[test]
fn a_numeric_code_shows_the_number_pad_and_an_alphanumeric_one_the_keyboard() {
    assert_eq!(keyboards::<Uncontrolled>(), [KeyboardType::Number]);
    assert_eq!(keyboards::<Alphanumeric>(), [KeyboardType::Default]);
}

/// A code field the app describes by its help line.
#[component]
fn DescribedCode() -> impl IntoElement {
    let help = element_ref();
    view()
        .child(
            otp_input()
                .test_id("code")
                .accessibility_label("Code")
                .accessibility_described_by(help),
        )
        .child(text("Sent by text message.").element_ref(&help))
}

#[test]
fn its_help_line_is_read_on_the_field() {
    let app = start::<DescribedCode>();
    let screen = app.screen();
    assert_eq!(
        screen.accessibility_described_by("label:Code"),
        Ok(Some(screen.id("text:Sent by text message.").unwrap()))
    );
    assert_eq!(
        screen.accessibility_description("label:Code"),
        Ok(Some("Sent by text message.".to_owned()))
    );
    // The field under the cells takes the focus, not the cells' row.
    assert_eq!(screen.accessibility_described_by("id:code"), Ok(None));
}

/// The color disabled-guard tests give the caret view via `caretClass`.
const CARET: Color = Color(0x0202_02ff);

/// What [`start_tracking`] observes on a single `OtpInput`.
#[derive(Default)]
struct OtpState {
    field: Option<NodeId>,
    carets: HashMap<NodeId, bool>,
    active_blinks: HashSet<AnimationId>,
    focus_commands: usize,
    input_values: Vec<String>,
}

/// [`start`], observing the OTP field, its caret view, blink animation,
/// focus commands, and restored input values.
fn start_tracking<C: Component<Props = ()>>() -> (Headless, Arc<Mutex<OtpState>>) {
    let mut app = Headless::start(EngineConfig {
        viewport: Size::new(px(390.0), px(844.0)),
        ..EngineConfig::new(nsh_testing::windowed_root::<C>())
    })
    .unwrap();
    let state = Arc::new(Mutex::new(OtpState::default()));
    let seen = state.clone();
    app.observe(move |_, batch| {
        let mut seen = seen.lock().unwrap();
        for item in &batch.items {
            match item {
                MountItem::Input { id, config } if config.auto_fill == AutoFill::OneTimeCode => {
                    seen.field = Some(*id);
                }
                MountItem::ViewStyle { id, style } => {
                    seen.carets.insert(*id, style.background_color == CARET);
                }
                MountItem::Delete { id } => {
                    seen.carets.remove(id);
                }
                MountItem::Animation(AnimationOp::StartComposite { animation, .. }) => {
                    seen.active_blinks.insert(*animation);
                }
                MountItem::Animation(AnimationOp::StopAnimation { animation }) => {
                    seen.active_blinks.remove(animation);
                }
                MountItem::Command {
                    id,
                    command: Command::Focus,
                } if seen.field == Some(*id) => {
                    seen.focus_commands += 1;
                }
                MountItem::InputValue { id, text, .. } if seen.field == Some(*id) => {
                    seen.input_values.push(text.clone());
                }
                _ => {}
            }
        }
    });
    app.first_render().unwrap();
    (app, state)
}

fn caret_count(state: &Mutex<OtpState>) -> usize {
    state
        .lock()
        .unwrap()
        .carets
        .values()
        .filter(|is_caret| **is_caret)
        .count()
}

fn blink_count(state: &Mutex<OtpState>) -> usize {
    state.lock().unwrap().active_blinks.len()
}

/// A statically disabled OTP input with a ref focus button and event log.
#[component]
fn StaticDisabled() -> impl IntoElement {
    let log = Log::new();
    let otp_ref = component_ref::<OtpInput>();
    view()
        .child(
            view().test_id("otp").child(
                sized(otp_input())
                    .length(4u32)
                    .disabled(true)
                    .default_value("12")
                    .accessibility_label("Code")
                    .caret_class("w-[2px] h-[20px] bg-[#020202]")
                    .on_change(move |v: &SharedString| log.change(v))
                    .on_complete(move |e: &OtpInputCompleteEvent| log.complete(e))
                    .on_focus(move || log.focus.update(|f| f.0 += 1))
                    .on_blur(move || log.focus.update(|f| f.1 += 1))
                    .component_ref(&otp_ref),
            ),
        )
        .child(
            view()
                .test_id("focus")
                .size(px(30.0))
                .on_press(move || {
                    if let Some(api) = otp_ref.api::<OtpInputApi>() {
                        api.focus();
                    }
                })
                .child(text("RefFocus")),
        )
        .child(log.view())
}

/// An OTP input whose `disabled` prop toggles dynamically, with a ref focus
/// button and event log.
#[component]
fn DynamicDisabled() -> impl IntoElement {
    let log = Log::new();
    let disabled = signal(false);
    let otp_ref = component_ref::<OtpInput>();
    view()
        .child(
            view().test_id("otp").child(
                sized(otp_input())
                    .length(4u32)
                    .disabled(move || disabled.get())
                    .accessibility_label("Code")
                    .caret_class("w-[2px] h-[20px] bg-[#020202]")
                    .on_change(move |v: &SharedString| log.change(v))
                    .on_complete(move |e: &OtpInputCompleteEvent| log.complete(e))
                    .on_focus(move || log.focus.update(|f| f.0 += 1))
                    .on_blur(move || log.focus.update(|f| f.1 += 1))
                    .component_ref(&otp_ref),
            ),
        )
        .child(
            view()
                .test_id("focus")
                .size(px(30.0))
                .on_press(move || {
                    if let Some(api) = otp_ref.api::<OtpInputApi>() {
                        api.focus();
                    }
                })
                .child(text("RefFocus")),
        )
        .child(
            view()
                .test_id("toggle")
                .size(px(30.0))
                .on_press(move || disabled.update(|d| *d = !*d))
                .child(text("ToggleDisabled")),
        )
        .child(log.view())
}

#[test]
fn disabled_otp_input_blocks_ref_focus_edits_and_caret() {
    let (mut app, state) = start_tracking::<StaticDisabled>();
    assert!(!app.screen().enabled("label:Code").unwrap());
    assert!(app.shows("1") && app.shows("2"));
    assert_eq!(field(&mut app, "id:otp"), "12");
    assert_eq!(caret_count(&state), 0);
    assert_eq!(blink_count(&state), 0);

    // Focusing through the ref does not send Command::Focus, show the caret,
    // or start blinking.
    app.press("id:focus").unwrap();
    app.settle();
    assert_eq!(state.lock().unwrap().focus_commands, 0);
    assert_eq!(caret_count(&state), 0);
    assert_eq!(blink_count(&state), 0);
    see(&mut app, "Focus 0 Blur 0");

    // Typing and pasting are rejected by the read-only field.
    assert!(app.type_text("id:otp", "34").is_err());
    assert!(app.paste("id:otp", &PasteEvent::new("5678")).is_err());
    assert_eq!(field(&mut app, "id:otp"), "12");
    see(&mut app, "Changes []");
    see(&mut app, "Completes []");
    see(&mut app, "Focus 0 Blur 0");

    // Even if native focus or text-change events arrive while disabled,
    // state stays intact, no events fire, and the hidden field is restored.
    let field_id = state.lock().unwrap().field.expect("the otp field");
    app.engine()
        .control()
        .dispatch_event(field_id, EventKind::Focus, EventPayload::None);
    app.settle();
    assert_eq!(caret_count(&state), 0);
    assert_eq!(blink_count(&state), 0);
    see(&mut app, "Focus 0 Blur 0");

    state.lock().unwrap().input_values.clear();
    app.engine().control().dispatch_event(
        field_id,
        EventKind::ChangeText,
        EventPayload::Text {
            text: "1234".into(),
            count: 1,
        },
    );
    assert_eq!(field(&mut app, "id:otp"), "12");
    assert_eq!(state.lock().unwrap().input_values, ["12"]);
    assert!(!app.shows("3") && !app.shows("4"));
    see(&mut app, "Changes []");
    see(&mut app, "Completes []");
    assert_eq!(caret_count(&state), 0);
    assert_eq!(blink_count(&state), 0);
}

#[test]
fn toggling_disabled_hides_caret_stops_blink_and_restores_editing() {
    let (mut app, state) = start_tracking::<DynamicDisabled>();
    let field_id = state.lock().unwrap().field.expect("the otp field");

    // Focus through the ref while enabled: caret shows and blinks.
    app.press("id:focus").unwrap();
    see(&mut app, "Focus 1 Blur 0");
    assert_eq!(state.lock().unwrap().focus_commands, 1);
    assert_eq!(caret_count(&state), 1);
    assert_eq!(blink_count(&state), 1);

    app.type_text("id:otp", "12").unwrap();
    see(&mut app, "Changes [1,12]");
    assert_eq!(field(&mut app, "id:otp"), "12");
    assert_eq!(caret_count(&state), 1);
    assert_eq!(blink_count(&state), 1);

    // Disable while focused: blur fires once, caret hides, blink stops.
    app.press("id:toggle").unwrap();
    see(&mut app, "Focus 1 Blur 1");
    app.settle();
    see(&mut app, "Focus 1 Blur 1");
    assert!(!app.screen().enabled("label:Code").unwrap());
    assert_eq!(caret_count(&state), 0);
    assert_eq!(blink_count(&state), 0);

    // While disabled: ref.focus(), typing, and stray native events are blocked.
    app.press("id:focus").unwrap();
    app.settle();
    assert_eq!(state.lock().unwrap().focus_commands, 1);
    assert_eq!(caret_count(&state), 0);
    assert_eq!(blink_count(&state), 0);
    see(&mut app, "Focus 1 Blur 1");

    assert!(app.type_text("id:otp", "34").is_err());
    app.engine()
        .control()
        .dispatch_event(field_id, EventKind::Focus, EventPayload::None);
    app.settle();
    see(&mut app, "Focus 1 Blur 1");
    assert_eq!(caret_count(&state), 0);
    assert_eq!(blink_count(&state), 0);

    state.lock().unwrap().input_values.clear();
    app.engine().control().dispatch_event(
        field_id,
        EventKind::ChangeText,
        EventPayload::Text {
            text: "1234".into(),
            count: 2,
        },
    );
    assert_eq!(field(&mut app, "id:otp"), "12");
    assert_eq!(state.lock().unwrap().input_values, ["12"]);
    assert!(!app.shows("3") && !app.shows("4"));
    see(&mut app, "Changes [1,12]");
    see(&mut app, "Completes []");

    // Re-enable: remains unfocused until focused again.
    app.press("id:toggle").unwrap();
    app.settle();
    assert!(app.screen().enabled("label:Code").unwrap());
    assert_eq!(caret_count(&state), 0);
    assert_eq!(blink_count(&state), 0);
    see(&mut app, "Focus 1 Blur 1");

    // Even when a platform does not echo a native Blur event on disable,
    // toggling disabled still clears focus, hides the caret, and stops blink.
    app.engine()
        .control()
        .dispatch_event(field_id, EventKind::Focus, EventPayload::None);
    see(&mut app, "Focus 2 Blur 1");
    assert_eq!(caret_count(&state), 1);
    assert_eq!(blink_count(&state), 1);
    app.press("id:toggle").unwrap();
    see(&mut app, "Focus 2 Blur 2");
    assert_eq!(caret_count(&state), 0);
    assert_eq!(blink_count(&state), 0);
    app.press("id:toggle").unwrap();
    app.settle();
    assert_eq!(caret_count(&state), 0);
    assert_eq!(blink_count(&state), 0);
    see(&mut app, "Focus 2 Blur 2");

    // Re-focusing via ref restores caret, blink, and editing through Complete.
    app.press("id:focus").unwrap();
    see(&mut app, "Focus 3 Blur 2");
    assert_eq!(state.lock().unwrap().focus_commands, 2);
    assert_eq!(caret_count(&state), 1);
    assert_eq!(blink_count(&state), 1);

    app.type_text("id:otp", "34").unwrap();
    see(&mut app, "Changes [1,12,123,1234]");
    see(&mut app, "Completes [1234]");
    assert_eq!(field(&mut app, "id:otp"), "1234");
}

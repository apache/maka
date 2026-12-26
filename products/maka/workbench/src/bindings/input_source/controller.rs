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

use super::InputSourceEventInput;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum InputSourceMode {
    #[default]
    Keep,
    English,
    Chinese,
}

impl InputSourceMode {
    fn parse(raw: Option<&str>) -> Self {
        match raw {
            Some("english") => Self::English,
            Some("chinese") => Self::Chinese,
            _ => Self::Keep,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum InputSourceEvent {
    MainWindowFocused { mode: InputSourceMode },
    MainWindowBlurred,
    QuickLauncherOpened { mode: InputSourceMode },
    QuickLauncherFocused { mode: InputSourceMode },
    QuickLauncherClosed { main_window_mode: InputSourceMode },
}

impl InputSourceEvent {
    pub(super) fn from_input(input: InputSourceEventInput) -> Option<Self> {
        match input.kind.as_str() {
            "main_window_focused" => Some(Self::MainWindowFocused {
                mode: InputSourceMode::parse(input.mode.as_deref()),
            }),
            "main_window_blurred" => Some(Self::MainWindowBlurred),
            "quick_launcher_opened" => Some(Self::QuickLauncherOpened {
                mode: InputSourceMode::parse(input.mode.as_deref()),
            }),
            "quick_launcher_focused" => Some(Self::QuickLauncherFocused {
                mode: InputSourceMode::parse(input.mode.as_deref()),
            }),
            "quick_launcher_closed" => Some(Self::QuickLauncherClosed {
                main_window_mode: InputSourceMode::parse(input.main_window_mode.as_deref()),
            }),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct InputSourceDescriptor {
    pub id: String,
    pub is_keyboard_category: bool,
    pub is_select_capable: bool,
    pub is_enabled: bool,
    pub is_ascii_capable: bool,
    pub is_keyboard_layout: bool,
    pub is_input_mode: bool,
    pub languages: Vec<String>,
}

pub(super) trait InputSourceBackend {
    fn current_source(&self) -> Option<InputSourceDescriptor>;
    fn current_ascii_source(&self) -> Option<InputSourceDescriptor>;
    fn enabled_sources(&self) -> Vec<InputSourceDescriptor>;
    fn select_source(&self, id: &str) -> bool;
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum InputSourceOutcome {
    NoOp,
    AlreadyMatching,
    Switched { from: String, to: String },
    Restored { from: String, to: String },
    Unavailable,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct SavedLauncherSource {
    previous_id: String,
    applied_id: String,
}

#[derive(Default)]
pub(super) struct InputSourceController {
    launcher_active: bool,
    main_window_focused: bool,
    saved_before_launcher: Option<SavedLauncherSource>,
    last_chinese_id: Option<String>,
}

const CHINESE_ID_MARKERS: &[&str] = &[
    "scim",
    "tcim",
    "pinyin",
    "shuangpin",
    "wubi",
    "zhuyin",
    "cangjie",
    "squirrel",
    "rime",
    "sogou",
    "wetype",
    "baidu.inputmethod",
    "chinese",
];

const NON_CHINESE_ID_EXCLUSIONS: &[&str] = &[".english", ".roman", ".abc"];

fn is_selectable_keyboard(desc: &InputSourceDescriptor) -> bool {
    !desc.id.is_empty() && desc.is_keyboard_category && desc.is_select_capable && desc.is_enabled
}

fn is_chinese_source(desc: &InputSourceDescriptor) -> bool {
    if !is_selectable_keyboard(desc) {
        return false;
    }
    let lowered_id = desc.id.to_ascii_lowercase();
    if NON_CHINESE_ID_EXCLUSIONS
        .iter()
        .any(|marker| lowered_id.contains(marker))
    {
        return false;
    }
    if desc.languages.iter().any(|lang| {
        let lower = lang.to_ascii_lowercase();
        lower == "zh" || lower.starts_with("zh-") || lower.starts_with("zh_")
    }) {
        return true;
    }
    CHINESE_ID_MARKERS
        .iter()
        .any(|marker| lowered_id.contains(marker))
}

fn is_english_source(desc: &InputSourceDescriptor) -> bool {
    // TIS does not expose an IME's internal Shift/Caps Lock mode. Even Chinese IMEs
    // such as Squirrel and WeType can report themselves as ASCII-capable.
    is_selectable_keyboard(desc)
        && desc.is_keyboard_layout
        && desc.is_ascii_capable
        && !is_chinese_source(desc)
}

fn english_rank(desc: &InputSourceDescriptor) -> u8 {
    match desc.id.as_str() {
        "com.apple.keylayout.ABC" => 0,
        "com.apple.keylayout.US" => 1,
        _ if desc.languages.iter().any(|lang| {
            lang.eq_ignore_ascii_case("en") || lang.to_ascii_lowercase().starts_with("en-")
        }) =>
        {
            2
        }
        _ => 3,
    }
}

fn chinese_rank(desc: &InputSourceDescriptor) -> (u8, u8, u8) {
    let input_mode_rank = if desc.is_input_mode { 0 } else { 1 };
    let non_ascii_rank = if !desc.is_ascii_capable { 0 } else { 1 };
    let lang_rank = if desc.languages.iter().any(|lang| {
        let lower = lang.to_ascii_lowercase();
        lower == "zh-hans" || lower == "zh-cn" || lower == "zh"
    }) {
        0
    } else if desc
        .languages
        .iter()
        .any(|lang| lang.to_ascii_lowercase().starts_with("zh"))
    {
        1
    } else {
        2
    };
    (input_mode_rank, non_ascii_rank, lang_rank)
}

fn resolve_target_id(
    mode: InputSourceMode,
    current: &InputSourceDescriptor,
    preferred_ascii: Option<&InputSourceDescriptor>,
    enabled: &[InputSourceDescriptor],
    last_chinese_id: Option<&str>,
) -> Option<String> {
    match mode {
        InputSourceMode::Keep => None,
        InputSourceMode::English => {
            if is_english_source(current) {
                return None;
            }
            if let Some(ascii) = preferred_ascii
                && is_english_source(ascii)
                && ascii.id != current.id
            {
                return Some(ascii.id.clone());
            }
            enabled
                .iter()
                .enumerate()
                .filter(|(_, desc)| is_english_source(desc) && desc.id != current.id)
                .min_by_key(|(idx, desc)| (english_rank(desc), *idx))
                .map(|(_, desc)| desc.id.clone())
        }
        InputSourceMode::Chinese => {
            if is_chinese_source(current) {
                return None;
            }
            if let Some(last_id) = last_chinese_id
                && last_id != current.id
                && enabled
                    .iter()
                    .any(|desc| desc.id == last_id && is_chinese_source(desc))
            {
                return Some(last_id.to_owned());
            }
            enabled
                .iter()
                .enumerate()
                .filter(|(_, desc)| is_chinese_source(desc) && desc.id != current.id)
                .min_by_key(|(idx, desc)| (chinese_rank(desc), *idx))
                .map(|(_, desc)| desc.id.clone())
        }
    }
}

impl InputSourceController {
    fn remember_chinese(&mut self, current: &InputSourceDescriptor) {
        if is_chinese_source(current) {
            self.last_chinese_id = Some(current.id.clone());
        }
    }

    fn apply_mode(
        &mut self,
        mode: InputSourceMode,
        backend: &impl InputSourceBackend,
    ) -> InputSourceOutcome {
        if mode == InputSourceMode::Keep {
            return InputSourceOutcome::NoOp;
        }
        let Some(current) = backend.current_source() else {
            return InputSourceOutcome::Unavailable;
        };
        self.remember_chinese(&current);
        let already_matching = match mode {
            InputSourceMode::Keep => true,
            InputSourceMode::English => is_english_source(&current),
            InputSourceMode::Chinese => is_chinese_source(&current),
        };
        if already_matching {
            return InputSourceOutcome::AlreadyMatching;
        }
        let preferred_ascii = if mode == InputSourceMode::English {
            backend.current_ascii_source()
        } else {
            None
        };
        let enabled = backend.enabled_sources();
        let Some(target_id) = resolve_target_id(
            mode,
            &current,
            preferred_ascii.as_ref(),
            &enabled,
            self.last_chinese_id.as_deref(),
        ) else {
            return InputSourceOutcome::Unavailable;
        };
        if target_id == current.id {
            return InputSourceOutcome::AlreadyMatching;
        }
        if backend.select_source(&target_id) {
            InputSourceOutcome::Switched {
                from: current.id,
                to: target_id,
            }
        } else {
            InputSourceOutcome::Unavailable
        }
    }

    pub(super) fn handle(
        &mut self,
        event: InputSourceEvent,
        backend: &impl InputSourceBackend,
    ) -> InputSourceOutcome {
        match event {
            InputSourceEvent::MainWindowFocused { mode } => {
                self.main_window_focused = true;
                if mode == InputSourceMode::Keep {
                    return InputSourceOutcome::NoOp;
                }
                if self.launcher_active {
                    self.saved_before_launcher = None;
                }
                self.apply_mode(mode, backend)
            }
            InputSourceEvent::MainWindowBlurred => {
                self.main_window_focused = false;
                InputSourceOutcome::NoOp
            }
            InputSourceEvent::QuickLauncherFocused { .. } if !self.launcher_active => {
                InputSourceOutcome::NoOp
            }
            InputSourceEvent::QuickLauncherOpened { mode }
            | InputSourceEvent::QuickLauncherFocused { mode } => {
                self.launcher_active = true;
                let outcome = self.apply_mode(mode, backend);
                if let InputSourceOutcome::Switched { from, to } = &outcome {
                    match &mut self.saved_before_launcher {
                        Some(saved) if saved.applied_id == *from => saved.applied_id.clone_from(to),
                        slot => {
                            *slot = Some(SavedLauncherSource {
                                previous_id: from.clone(),
                                applied_id: to.clone(),
                            })
                        }
                    }
                }
                outcome
            }
            InputSourceEvent::QuickLauncherClosed { main_window_mode } => {
                self.launcher_active = false;
                let saved = self.saved_before_launcher.take();
                if self.main_window_focused && main_window_mode != InputSourceMode::Keep {
                    return self.apply_mode(main_window_mode, backend);
                }
                let Some(saved) = saved else {
                    return InputSourceOutcome::NoOp;
                };
                if saved.previous_id == saved.applied_id {
                    return InputSourceOutcome::NoOp;
                }
                let Some(current) = backend.current_source() else {
                    return InputSourceOutcome::Unavailable;
                };
                if current.id != saved.applied_id {
                    return InputSourceOutcome::NoOp;
                }
                if backend.select_source(&saved.previous_id) {
                    InputSourceOutcome::Restored {
                        from: current.id,
                        to: saved.previous_id,
                    }
                } else {
                    InputSourceOutcome::Unavailable
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    fn layout(id: &str, langs: &[&str]) -> InputSourceDescriptor {
        InputSourceDescriptor {
            id: id.into(),
            is_keyboard_category: true,
            is_select_capable: true,
            is_enabled: true,
            is_ascii_capable: true,
            is_keyboard_layout: true,
            is_input_mode: false,
            languages: langs.iter().map(|s| (*s).into()).collect(),
        }
    }

    fn chinese_mode(id: &str, langs: &[&str], ascii_capable: bool) -> InputSourceDescriptor {
        InputSourceDescriptor {
            id: id.into(),
            is_keyboard_category: true,
            is_select_capable: true,
            is_enabled: true,
            is_ascii_capable: ascii_capable,
            is_keyboard_layout: false,
            is_input_mode: true,
            languages: langs.iter().map(|s| (*s).into()).collect(),
        }
    }

    struct FakeBackend {
        current_id: RefCell<String>,
        preferred_ascii_id: Option<String>,
        sources: Vec<InputSourceDescriptor>,
        select_calls: RefCell<Vec<String>>,
        current_queries: RefCell<usize>,
    }

    impl FakeBackend {
        fn new(
            current_id: &str,
            preferred_ascii_id: Option<&str>,
            sources: Vec<InputSourceDescriptor>,
        ) -> Self {
            Self {
                current_id: RefCell::new(current_id.into()),
                preferred_ascii_id: preferred_ascii_id.map(str::to_owned),
                sources,
                select_calls: RefCell::new(Vec::new()),
                current_queries: RefCell::new(0),
            }
        }

        fn set_external_source(&self, id: &str) {
            *self.current_id.borrow_mut() = id.into();
        }

        fn active_id(&self) -> String {
            self.current_id.borrow().clone()
        }

        fn select_count(&self) -> usize {
            self.select_calls.borrow().len()
        }
    }

    impl InputSourceBackend for FakeBackend {
        fn current_source(&self) -> Option<InputSourceDescriptor> {
            *self.current_queries.borrow_mut() += 1;
            let current = self.current_id.borrow();
            self.sources.iter().find(|s| s.id == *current).cloned()
        }

        fn current_ascii_source(&self) -> Option<InputSourceDescriptor> {
            let preferred = self.preferred_ascii_id.as_deref()?;
            self.sources.iter().find(|s| s.id == preferred).cloned()
        }

        fn enabled_sources(&self) -> Vec<InputSourceDescriptor> {
            self.sources.clone()
        }

        fn select_source(&self, id: &str) -> bool {
            if self
                .sources
                .iter()
                .any(|s| s.id == id && s.is_select_capable && s.is_enabled)
            {
                self.select_calls.borrow_mut().push(id.to_owned());
                *self.current_id.borrow_mut() = id.to_owned();
                true
            } else {
                false
            }
        }
    }

    #[test]
    fn quick_launcher_switches_to_english_and_restores_previous_chinese_on_close() {
        let abc = layout("com.apple.keylayout.ABC", &["en"]);
        let pinyin = chinese_mode("com.apple.inputmethod.SCIM.ITABC", &["zh-Hans"], false);
        let backend = FakeBackend::new(
            "com.apple.inputmethod.SCIM.ITABC",
            Some("com.apple.keylayout.ABC"),
            vec![abc, pinyin],
        );
        let mut controller = InputSourceController::default();

        let opened = controller.handle(
            InputSourceEvent::QuickLauncherOpened {
                mode: InputSourceMode::English,
            },
            &backend,
        );
        assert_eq!(
            opened,
            InputSourceOutcome::Switched {
                from: "com.apple.inputmethod.SCIM.ITABC".into(),
                to: "com.apple.keylayout.ABC".into(),
            }
        );
        assert_eq!(backend.active_id(), "com.apple.keylayout.ABC");

        let focused = controller.handle(
            InputSourceEvent::QuickLauncherFocused {
                mode: InputSourceMode::English,
            },
            &backend,
        );
        assert_eq!(focused, InputSourceOutcome::AlreadyMatching);
        assert_eq!(backend.select_count(), 1);

        let closed = controller.handle(
            InputSourceEvent::QuickLauncherClosed {
                main_window_mode: InputSourceMode::Keep,
            },
            &backend,
        );
        assert_eq!(
            closed,
            InputSourceOutcome::Restored {
                from: "com.apple.keylayout.ABC".into(),
                to: "com.apple.inputmethod.SCIM.ITABC".into(),
            }
        );
        assert_eq!(backend.active_id(), "com.apple.inputmethod.SCIM.ITABC");
        assert_eq!(backend.select_count(), 2);
    }

    #[test]
    fn quick_launcher_does_not_clobber_manual_switch_or_other_app_ime_on_close() {
        let abc = layout("com.apple.keylayout.ABC", &["en"]);
        let pinyin = chinese_mode("com.apple.inputmethod.SCIM.ITABC", &["zh-Hans"], false);
        let japanese = InputSourceDescriptor {
            id: "com.apple.inputmethod.Kotoeri.RomajiTyping.Japanese".into(),
            is_keyboard_category: true,
            is_select_capable: true,
            is_enabled: true,
            is_ascii_capable: false,
            is_keyboard_layout: false,
            is_input_mode: true,
            languages: vec!["ja".into()],
        };
        let backend = FakeBackend::new(
            "com.apple.inputmethod.SCIM.ITABC",
            Some("com.apple.keylayout.ABC"),
            vec![abc, pinyin, japanese],
        );
        let mut controller = InputSourceController::default();

        controller.handle(
            InputSourceEvent::QuickLauncherOpened {
                mode: InputSourceMode::English,
            },
            &backend,
        );
        assert_eq!(backend.active_id(), "com.apple.keylayout.ABC");

        backend.set_external_source("com.apple.inputmethod.Kotoeri.RomajiTyping.Japanese");

        let closed = controller.handle(
            InputSourceEvent::QuickLauncherClosed {
                main_window_mode: InputSourceMode::Keep,
            },
            &backend,
        );
        assert_eq!(closed, InputSourceOutcome::NoOp);
        assert_eq!(
            backend.active_id(),
            "com.apple.inputmethod.Kotoeri.RomajiTyping.Japanese"
        );
    }

    #[test]
    fn keep_mode_is_zero_overhead_noop() {
        let pinyin = chinese_mode("com.apple.inputmethod.SCIM.ITABC", &["zh-Hans"], false);
        let backend = FakeBackend::new("com.apple.inputmethod.SCIM.ITABC", None, vec![pinyin]);
        let mut controller = InputSourceController::default();

        assert_eq!(
            controller.handle(
                InputSourceEvent::MainWindowFocused {
                    mode: InputSourceMode::Keep,
                },
                &backend,
            ),
            InputSourceOutcome::NoOp
        );
        assert_eq!(
            controller.handle(
                InputSourceEvent::QuickLauncherOpened {
                    mode: InputSourceMode::Keep,
                },
                &backend,
            ),
            InputSourceOutcome::NoOp
        );
        assert_eq!(*backend.current_queries.borrow(), 0);
        assert_eq!(backend.select_count(), 0);
    }

    #[test]
    fn missing_chinese_source_degrades_gracefully() {
        let abc = layout("com.apple.keylayout.ABC", &["en"]);
        let backend = FakeBackend::new(
            "com.apple.keylayout.ABC",
            Some("com.apple.keylayout.ABC"),
            vec![abc],
        );
        let mut controller = InputSourceController::default();

        assert_eq!(
            controller.handle(
                InputSourceEvent::MainWindowFocused {
                    mode: InputSourceMode::Chinese,
                },
                &backend,
            ),
            InputSourceOutcome::Unavailable
        );
        assert_eq!(backend.select_count(), 0);
    }

    #[test]
    fn third_party_ascii_capable_chinese_ime_is_still_switched_to_english_layout_and_remembered() {
        let us = layout("com.apple.keylayout.US", &["en"]);
        let apple_pinyin = chinese_mode("com.apple.inputmethod.SCIM.ITABC", &["zh-Hans"], false);
        let rime = chinese_mode("im.rime.inputmethod.Squirrel.Hans", &["zh-Hans"], true);
        let backend = FakeBackend::new(
            "im.rime.inputmethod.Squirrel.Hans",
            Some("im.rime.inputmethod.Squirrel.Hans"),
            vec![us, apple_pinyin, rime],
        );
        let mut controller = InputSourceController::default();

        let opened = controller.handle(
            InputSourceEvent::QuickLauncherOpened {
                mode: InputSourceMode::English,
            },
            &backend,
        );
        assert_eq!(
            opened,
            InputSourceOutcome::Switched {
                from: "im.rime.inputmethod.Squirrel.Hans".into(),
                to: "com.apple.keylayout.US".into(),
            }
        );

        controller.handle(
            InputSourceEvent::QuickLauncherClosed {
                main_window_mode: InputSourceMode::Keep,
            },
            &backend,
        );
        assert_eq!(backend.active_id(), "im.rime.inputmethod.Squirrel.Hans");

        backend.set_external_source("com.apple.keylayout.US");
        let focused = controller.handle(
            InputSourceEvent::MainWindowFocused {
                mode: InputSourceMode::Chinese,
            },
            &backend,
        );
        assert_eq!(
            focused,
            InputSourceOutcome::Switched {
                from: "com.apple.keylayout.US".into(),
                to: "im.rime.inputmethod.Squirrel.Hans".into(),
            }
        );
    }

    #[test]
    fn main_window_explicit_mode_wins_over_launcher_restore_when_main_window_takes_focus() {
        let abc = layout("com.apple.keylayout.ABC", &["en"]);
        let pinyin = chinese_mode("com.apple.inputmethod.SCIM.ITABC", &["zh-Hans"], false);
        let backend = FakeBackend::new(
            "com.apple.keylayout.ABC",
            Some("com.apple.keylayout.ABC"),
            vec![abc, pinyin],
        );
        let mut controller = InputSourceController::default();

        controller.handle(
            InputSourceEvent::QuickLauncherOpened {
                mode: InputSourceMode::Chinese,
            },
            &backend,
        );
        assert_eq!(backend.active_id(), "com.apple.inputmethod.SCIM.ITABC");

        controller.handle(
            InputSourceEvent::MainWindowFocused {
                mode: InputSourceMode::Chinese,
            },
            &backend,
        );
        controller.handle(
            InputSourceEvent::QuickLauncherClosed {
                main_window_mode: InputSourceMode::Chinese,
            },
            &backend,
        );
        assert_eq!(backend.active_id(), "com.apple.inputmethod.SCIM.ITABC");
    }

    #[test]
    fn refocus_restores_the_last_external_choice_not_the_source_at_open() {
        let backend = FakeBackend::new(
            "Squirrel",
            Some("ABC"),
            vec![
                layout("ABC", &["en"]),
                chinese_mode("Squirrel", &["zh"], true),
                chinese_mode("Sogou", &["zh"], false),
            ],
        );
        let mut controller = InputSourceController::default();
        for (kind, source) in [
            ("quick_launcher_opened", "ABC"),
            ("quick_launcher_focused", "ABC"),
            ("quick_launcher_closed", "Sogou"),
        ] {
            if kind == "quick_launcher_focused" {
                backend.set_external_source("Sogou");
            }
            let event = InputSourceEvent::from_input(InputSourceEventInput {
                kind: kind.into(),
                mode: Some("english".into()),
                main_window_mode: None,
            })
            .unwrap();
            controller.handle(event, &backend);
            assert_eq!(backend.active_id(), source);
        }
    }
}

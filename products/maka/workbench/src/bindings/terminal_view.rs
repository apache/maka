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

use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use super::terminal_grid::TerminalGrid;
use maka_plugin_core::terminal::{
    MouseEncoding, MouseTracking,
    display::{Color, Style},
};
use maka_process::terminal::display::{CellFlags as Flags, View as ScreenView};
use nsh_base::{
    Terminal, TerminalApi, TerminalColor, TerminalCursor, TerminalEmulator, TerminalEmulatorEvent,
    TerminalEmulatorFactory, TerminalEvent, TerminalLine, TerminalModes, TerminalPalette,
    TerminalRun, TerminalSize, TerminalStyle, terminal,
};
use nsh_core::{
    TouchEvent, TouchPhase,
    element::{Arg, JsHost, JsIn, JsOwned, JsValue, PropError, Ret, TsTypes, measure_text},
    keymap::Modifiers,
    prelude::*,
};

#[derive(Clone, Debug)]
pub(super) struct Grid(Instance<TerminalGrid>);

impl PartialEq for Grid {
    fn eq(&self, other: &Self) -> bool {
        self.0.ptr_eq(&other.0)
    }
}

impl JsValue for Grid {
    fn ts_type(types: &mut TsTypes) -> String {
        <Instance<TerminalGrid> as Arg>::ts_type(types)
    }
    fn from_js(value: JsIn<'_>) -> Result<Self, PropError> {
        <Instance<TerminalGrid> as Arg>::from_js(value).map(Self)
    }
    fn to_js<'a>(&self, host: &'a dyn JsHost) -> Result<JsOwned<'a>, PropError> {
        <Instance<TerminalGrid> as Ret>::into_js(self.0.clone(), host)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PropEnum)]
pub(super) enum TerminalMouseAction {
    Press,
    Release,
    Move,
    WheelUp,
    WheelDown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PropEnum)]
pub(super) enum TerminalMouseButton {
    Left,
    Middle,
    Right,
}

impl TerminalMouseButton {
    fn from_button(button: MouseButton) -> Option<Self> {
        match button {
            MouseButton::Left => Some(Self::Left),
            MouseButton::Middle => Some(Self::Middle),
            MouseButton::Right => Some(Self::Right),
            MouseButton::Back | MouseButton::Forward => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, JsObject)]
pub(super) struct TerminalMouseInput {
    pub action: TerminalMouseAction,
    pub button: Option<TerminalMouseButton>,
    pub col: u32,
    pub row: u32,
    pub modifiers: Modifiers,
}

fn reports(mode: MouseTracking, action: TerminalMouseAction, held: bool) -> bool {
    use TerminalMouseAction::*;
    match mode {
        MouseTracking::None => false,
        MouseTracking::X10 => action == Press,
        MouseTracking::Vt200 => action != Move,
        MouseTracking::Drag => action != Move || held,
        MouseTracking::Any => true,
    }
}

struct Emulator {
    grid: Grid,
    text: RefCell<String>,
    whites: Memo<[Option<TerminalColor>; 2]>,
}

fn color(screen: ScreenView<'_>, color: Color) -> Option<TerminalColor> {
    let index = match color {
        Color::Rgb([r, g, b]) => return Some(TerminalColor::Rgb(r, g, b)),
        Color::Named(index) => index,
        Color::Indexed(index) => u16::from(index),
    };
    if let Some([r, g, b]) = screen.palette(index) {
        return Some(TerminalColor::Rgb(r, g, b));
    }
    match index {
        0..=255 => Some(TerminalColor::Indexed(index as u8)),
        259..=266 => Some(TerminalColor::Indexed((index - 259) as u8)),
        _ => None,
    }
}

fn style(
    screen: ScreenView<'_>,
    source: &Style,
    [white, bright_white]: [Option<TerminalColor>; 2],
) -> TerminalStyle {
    let flags = Flags::from_bits_retain(source.flags);
    let mut style = TerminalStyle::default();
    style.bg = color(screen, source.background);
    // NSH resolves default colors before swapping the pair for INVERSE.
    style.fg = match (color(screen, source.foreground), style.bg) {
        (Some(TerminalColor::Indexed(7)), None) => white,
        (Some(TerminalColor::Indexed(15)), None) => bright_white,
        (fg, _) => fg,
    };
    style.bold = flags.contains(Flags::BOLD);
    style.italic = flags.contains(Flags::ITALIC);
    style.dim =
        flags.contains(Flags::DIM) || matches!(source.foreground, Color::Named(259..=266 | 268));
    style.hidden = flags.contains(Flags::HIDDEN);
    style.inverse = flags.contains(Flags::INVERSE);
    style.underline = flags.intersects(Flags::ALL_UNDERLINES);
    style.strikethrough = flags.contains(Flags::STRIKEOUT);
    style
}

impl TerminalEmulator for Emulator {
    fn feed(&mut self, _: &[u8]) {}
    fn resize(&mut self, _: TerminalSize) {}
    fn take_events(&mut self) -> Vec<TerminalEmulatorEvent> {
        Vec::new()
    }

    fn line_count(&self) -> usize {
        self.grid.0.with(|grid| grid.view().line_count())
    }

    fn line(&self, index: usize) -> TerminalLine {
        let whites = self.whites.get();
        self.grid.0.with(|grid| {
            let screen = grid.view();
            let mut runs = Vec::new();
            screen.visit_line(index, &mut self.text.borrow_mut(), |text, source| {
                runs.push(TerminalRun::new(text, style(screen, source, whites)))
            });
            TerminalLine::new(runs)
        })
    }

    fn cursor(&self) -> Option<TerminalCursor> {
        self.grid.0.with(|grid| {
            let c = grid.view().cursor();
            c.visible.then(|| position(c))
        })
    }

    fn cursor_position(&self) -> TerminalCursor {
        self.grid.0.with(|grid| position(grid.view().cursor()))
    }

    fn screen_size(&self) -> Option<TerminalSize> {
        self.grid.0.with(|grid| {
            let size = grid.view().size();
            Some(TerminalSize::new(size.cols(), size.rows()))
        })
    }

    fn modes(&self) -> TerminalModes {
        self.grid.0.with(|grid| {
            let screen = grid.view();
            let mut modes = TerminalModes::default();
            modes.application_cursor = screen.input_modes().application_cursor_keys_mode;
            // NSH merges keys and pastes into Data; only mode 2004 tags a paste.
            modes.bracketed_paste = true;
            modes
        })
    }
}

fn position(c: maka_plugin_core::terminal::TerminalCursor) -> TerminalCursor {
    let mut pos = TerminalCursor::default();
    pos.col = c.x;
    pos.row = c.y;
    pos
}

fn font_css(size: Points) -> String {
    let family = nsh_base::theme()
        .font_mono
        .clone()
        .unwrap_or_else(|| "monospace".into());
    let families = nsh_core::css_font_families(&family);
    format!(
        "{}px {}",
        size.0,
        if families.is_empty() {
            "monospace"
        } else {
            &families
        }
    )
}

struct Pointer {
    grid: Grid,
    field: ComponentRef<Terminal>,
    read_only: Prop<bool>,
    bounds: Signal<Bounds<Points>>,
    width: Memo<Points>,
    height: Memo<Points>,
    cx: Scope<TerminalViewEvent>,
    left_down: Cell<bool>,
    right_down: Cell<bool>,
    last: Cell<Option<TerminalMouseInput>>,
    wheel: Cell<f32>,
}

impl Pointer {
    fn report(
        &self,
        action: TerminalMouseAction,
        button: Option<TerminalMouseButton>,
        at: Point<Points>,
        modifiers: Modifiers,
    ) {
        if self.read_only.get_untracked() {
            return;
        }
        let (modes, size) = self.grid.0.with(|grid| {
            let screen = grid.view();
            (screen.input_modes(), screen.size())
        });
        if modes.mouse_encoding != MouseEncoding::Sgr
            || !reports(modes.mouse_tracking_mode, action, button.is_some())
        {
            return;
        }
        let w = self.width.get_untracked().0;
        let h = self.height.get_untracked().0;
        if w <= 0.0 || h <= 0.0 {
            return;
        }
        let y = at.y.0 - (self.bounds.get_untracked().size.height.0 - f32::from(size.rows()) * h);
        let (cols, rows) = (u32::from(size.cols()), u32::from(size.rows()));
        let col = if at.x.0.is_finite() {
            (at.x.0.max(0.0) / w) as u32
        } else {
            0
        }
        .min(cols.saturating_sub(1));
        let row = if y.is_finite() {
            (y.max(0.0) / h) as u32
        } else {
            0
        }
        .min(rows.saturating_sub(1));
        let down = match button {
            Some(TerminalMouseButton::Left) => Some(&self.left_down),
            Some(TerminalMouseButton::Right) => Some(&self.right_down),
            _ => None,
        };
        match action {
            TerminalMouseAction::Press => {
                if let Some(api) = self.field.api::<TerminalApi>() {
                    api.focus();
                }
                if let Some(down) = down {
                    down.set(true);
                }
            }
            TerminalMouseAction::Release => {
                if let Some(down) = down
                    && !down.replace(false)
                {
                    return;
                }
            }
            TerminalMouseAction::Move => {
                if let Some(down) = down
                    && !down.get()
                {
                    return;
                }
            }
            TerminalMouseAction::WheelUp | TerminalMouseAction::WheelDown => {}
        }
        let event = TerminalMouseInput {
            action,
            button,
            col,
            row,
            modifiers,
        };
        if action == TerminalMouseAction::Move && self.last.get().as_ref() == Some(&event) {
            return;
        }
        self.last
            .set((action == TerminalMouseAction::Move).then_some(event));
        self.cx.emit(TerminalViewEvent::Mouse(event));
    }

    fn wheel(&self, e: &WheelEvent) {
        let height = self.height.get_untracked();
        if height.0 <= 0.0 {
            return;
        }
        let lines = self.wheel.get() + e.delta.points(height).y.0 / height.0;
        self.wheel.set(lines.fract());
        let action = if lines < 0.0 {
            TerminalMouseAction::WheelUp
        } else {
            TerminalMouseAction::WheelDown
        };
        for _ in 0..(lines.abs() as u32).min(64) {
            self.report(action, None, e.position, e.modifiers);
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Props)]
pub(super) struct TerminalViewProps {
    pub grid: Prop<Option<Grid>>,
    pub read_only: Prop<bool>,
    pub palette: Prop<TerminalPalette>,
    pub accessibility_label: Prop<SharedString>,
}

#[derive(Clone, Debug, PartialEq, Event)]
pub(super) enum TerminalViewEvent {
    #[args(data)]
    Data(SharedString),
    #[args(text)]
    Paste(String),
    #[args(event)]
    Mouse(TerminalMouseInput),
    #[args(cols, rows)]
    Resize(u32, u32),
    Focus,
    Blur,
}

pub(super) struct TerminalViewApi {
    field: ComponentRef<Terminal>,
    focused: Rc<Cell<bool>>,
    rev: Signal<u64>,
}

#[methods]
impl TerminalViewApi {
    pub fn focus(&self) {
        if let Some(api) = self.field.api::<TerminalApi>() {
            api.focus();
        }
    }
    pub fn blur(&self) {
        if self.focused.get() {
            dismiss_keyboard();
        }
    }
    pub fn refresh(&self) {
        self.rev.update(|r| *r += 1);
        if let Some(api) = self.field.api::<TerminalApi>() {
            api.write_bytes(&[]);
        }
    }
}

#[component(methods = TerminalViewApi)]
pub(super) fn TerminalView(
    props: TerminalViewProps,
    cx: Scope<TerminalViewEvent>,
) -> impl IntoElement {
    let Some(grid) = props.grid.get_untracked() else {
        return view().into_element();
    };
    let field = component_ref::<Terminal>();
    let wrap = element_ref();
    let focused = Rc::new(Cell::new(false));
    let rev = signal(0u64);
    let bounds = signal(Bounds::default());
    {
        let focused = focused.clone();
        wrap.on_focus_in(move || {
            focused.set(true);
            cx.emit(TerminalViewEvent::Focus);
        });
    }
    {
        let focused = focused.clone();
        wrap.on_focus_out(move || {
            focused.set(false);
            cx.emit(TerminalViewEvent::Blur);
        });
    }
    cx.methods(TerminalViewApi {
        field,
        focused,
        rev,
    });
    let emu_grid = grid.clone();
    let whites = computed(move || {
        let palette = props.palette.get();
        if let (Some(fg), Some(bg)) = (palette.foreground, palette.background)
            && bg.luminance() > fg.luminance()
        {
            let gray = palette
                .ansi
                .filter(|ansi| ansi.0[8].contrast_ratio(bg) >= 4.5)
                .map(|_| TerminalColor::Indexed(8));
            [gray, None]
        } else {
            [
                Some(TerminalColor::Indexed(7)),
                Some(TerminalColor::Indexed(15)),
            ]
        }
    });
    provide_context(TerminalEmulatorFactory::new(move |_, _| {
        Box::new(Emulator {
            grid: emu_grid.clone(),
            text: RefCell::default(),
            whites,
        })
    }));
    let cell_width = computed(move || {
        let scale = if nsh_base::terminal::is_terminal() {
            1.0
        } else {
            nsh_core::element::font_scale()
        };
        let font = font_css(Points(13.0) * scale);
        measure_text(&font, "0000000000") / 10.0
    });
    let line_height = computed(move || {
        if nsh_base::terminal::is_terminal() {
            text_metrics("", "0").height
        } else {
            Points(18.0) * nsh_core::element::font_scale()
        }
    });
    let tracking = {
        let grid = grid.clone();
        computed(move || {
            if props.read_only.get() {
                return false;
            }
            rev.get();
            grid.0.with(|g| {
                let modes = g.view().input_modes();
                modes.mouse_tracking_mode != MouseTracking::None
                    && modes.mouse_encoding == MouseEncoding::Sgr
            })
        })
    };
    view()
        .element_ref(&wrap)
        .flex_1()
        .min_h(px(0.0))
        .on_layout(move |b: &Bounds<Points>| {
            if bounds.get_untracked() != *b {
                bounds.set(*b);
            }
        })
        .child(
            terminal()
                .component_ref(&field)
                .read_only(props.read_only)
                .accessibility_label(move || props.accessibility_label.get())
                .palette(move || props.palette.get())
                .on_data(move |data: &SharedString| {
                    let Some(body) = data
                        .strip_prefix("\x1b[200~")
                        .and_then(|s| s.strip_suffix("\x1b[201~"))
                    else {
                        cx.emit(TerminalViewEvent::Data(data.clone()));
                        return;
                    };
                    let text: String = body
                        .chars()
                        .filter(|c| !c.is_control() || matches!(c, '\n' | '\r' | '\t'))
                        .collect();
                    if !text.is_empty() {
                        cx.emit(TerminalViewEvent::Paste(text));
                    }
                })
                .on_resize(move |event: &TerminalEvent| {
                    if let TerminalEvent::Resize(cols, rows) = event {
                        let size = maka_plugin_core::terminal::TerminalSize::fit(
                            *cols as u16,
                            *rows as u16,
                        );
                        cx.emit(TerminalViewEvent::Resize(
                            size.cols().into(),
                            size.rows().into(),
                        ));
                    }
                })
                .flex_1()
                .min_h(px(0.0)),
        )
        .child(when(
            move || tracking.get(),
            move || {
                use TerminalMouseAction::*;
                use TerminalMouseButton::*;
                let pointer = Rc::new(Pointer {
                    grid: grid.clone(),
                    field,
                    read_only: props.read_only,
                    bounds,
                    width: cell_width,
                    height: line_height,
                    cx,
                    left_down: Cell::default(),
                    right_down: Cell::default(),
                    last: Cell::default(),
                    wheel: Cell::default(),
                });
                let down = pointer.clone();
                let menu = pointer.clone();
                let primary = pointer.clone();
                let up = pointer.clone();
                let motion = pointer.clone();
                view()
                    .test_id("terminal-pointer")
                    .absolute()
                    .inset_0()
                    .focusable(false)
                    .on_press_down(move |e: &PressEvent| {
                        down.report(Press, Some(Left), e.position, e.modifiers)
                    })
                    .on_context_menu(move |e: &ContextMenuEvent| {
                        if e.pointer_type.is_some() {
                            menu.report(Press, Some(Right), e.position, e.modifiers);
                        }
                    })
                    // NSH emits PressUp when a drag exceeds click slop, before the button lifts.
                    .on_touch(move |e: &TouchEvent| {
                        let action = match e.phase {
                            TouchPhase::Start => return,
                            TouchPhase::Move => Move,
                            TouchPhase::End | TouchPhase::Cancel => Release,
                        };
                        if let Some(at) = e.points.iter().find(|p| p.changed) {
                            primary.report(action, Some(Left), at.location, e.modifiers);
                        }
                    })
                    .on_mouse_up(move |e: &MouseEvent| {
                        if let Some(button @ (Left | Right)) =
                            e.button.and_then(TerminalMouseButton::from_button)
                        {
                            up.report(Release, Some(button), e.position, e.modifiers);
                        }
                    })
                    .on_mouse_move(move |e: &MouseEvent| {
                        let button = match e.pressed_button {
                            Some(MouseButton::Right) => Some(Right),
                            Some(_) => return,
                            None => None,
                        };
                        motion.report(Move, button, e.position, e.modifiers)
                    })
                    .on_wheel(move |e: &WheelEvent| pointer.wheel(e))
            },
        ))
        .into_element()
}

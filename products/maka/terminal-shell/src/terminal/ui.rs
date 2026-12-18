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

use super::output::FrameWriter;
use crossterm::event::Event;
use nsh_core::clipboard::ClipboardBackend;
use nsh_engine::EngineConfig;
use nsh_platform_tui::{
    AppOptions, AppView, CellSize, ColorDepth, Handled, ImageProtocol, ProtocolType,
    TerminalCapabilities,
};
use ratatui::{
    Terminal, TerminalOptions, Viewport,
    backend::{Backend, CrosstermBackend},
    layout::Rect,
};
use std::{
    io,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
    time::Instant,
};

struct Osc52Clipboard {
    effects: Arc<Mutex<Vec<u8>>>,
    tmux: bool,
}

impl ClipboardBackend for Osc52Clipboard {
    fn text(&self) -> Option<String> {
        None
    }

    fn set_text(&self, text: Option<String>) {
        if let Some(text) = text {
            let sequence = super::output::osc52(&text, self.tmux);
            self.effects
                .lock()
                .unwrap()
                .extend_from_slice(sequence.as_bytes());
        }
    }
}

pub(super) struct Frame {
    pub bytes: Option<Vec<u8>>,
    pub quit: bool,
    pub deadline: Option<Instant>,
    pub redraw_at: Option<Instant>,
}

pub(super) struct Advance {
    pub image_protocol: Option<ImageProtocol>,
    pub inputs: Vec<Event>,
    pub resize: Option<(u16, u16)>,
    pub cancel_pointer: bool,
    /// Output backpressure delays drawing, never ordinary native input.
    pub draw: bool,
}

impl Advance {
    pub fn is_probe(&self) -> bool {
        self.inputs.is_empty()
            && self.resize.is_none()
            && !self.cancel_pointer
            && self.image_protocol.is_none()
    }
}

type Frames = mpsc::Receiver<Result<Frame, String>>;

pub(super) fn spawn(
    config: EngineConfig,
    pending: Arc<AtomicBool>,
    driver: thread::Thread,
    tmux: bool,
) -> io::Result<(mpsc::SyncSender<Advance>, Frames)> {
    let (send, commands) = mpsc::sync_channel::<Advance>(1);
    let (frames, receive) = mpsc::sync_channel(1);
    thread::Builder::new()
        .name("maka-nsh-ui".into())
        .spawn(move || {
            let mut session = match Session::new(config, tmux) {
                Ok(session) => session,
                Err(error) => {
                    let _ = frames.send(Err(error));
                    driver.unpark();
                    return;
                }
            };
            let wake = driver.clone();
            session.set_wake(Arc::new(move || {
                pending.store(true, Ordering::Release);
                wake.unpark();
            }));
            if frames.send(session.initial_frame()).is_err() {
                return;
            }
            driver.unpark();
            while let Ok(command) = commands.recv() {
                let result = session.advance(command);
                let failed = result.is_err();
                if frames.send(result).is_err() {
                    return;
                }
                driver.unpark();
                if failed {
                    return;
                }
            }
        })?;
    Ok((send, receive))
}

struct Session {
    config: EngineConfig,
    reloading: Option<tokio::sync::mpsc::UnboundedReceiver<maka_workbench::reload::Request>>,
    wake: Option<Arc<dyn Fn() + Send + Sync>>,
    host: nsh_engine::HostChannel,
    surface: AppView,
    terminal: Terminal<CrosstermBackend<FrameWriter>>,
    area: Rect,
    dirty: bool,
    effects: Arc<Mutex<Vec<u8>>>,
    image_protocol: Option<ImageProtocol>,
}

impl Session {
    fn new(config: EngineConfig, tmux: bool) -> Result<Self, String> {
        let cells = CellSize::default();
        let columns = (config.viewport.width / cells.width()).round() as u16;
        let rows = (config.viewport.height / cells.height()).round() as u16;
        let area = viewport(columns, rows)?;
        let effects = Arc::new(Mutex::new(Vec::new()));
        let clipboard: Arc<dyn ClipboardBackend> = Arc::new(Osc52Clipboard {
            effects: effects.clone(),
            tmux,
        });
        let mut capabilities = TerminalCapabilities::default();
        capabilities.background = config.environment.color_scheme;
        capabilities.colors = ColorDepth::TrueColor;
        let mut options = AppOptions::default();
        options.cells = cells;
        options.capabilities = capabilities;
        options.clipboard = Some(clipboard);
        options.image_protocol = Some(ImageProtocol::halfblocks());
        let mut surface = AppView::new(options);
        surface.resize(area.width, area.height);
        let host = config.host.clone();
        let reloading = config
            .context
            .get::<maka_workbench::reload::UiReload>()
            .map(|reload| reload.take_requests());
        surface.load_local(config.clone())?;
        let terminal = Terminal::with_options(
            CrosstermBackend::new(FrameWriter::default()),
            TerminalOptions {
                viewport: Viewport::Fixed(area),
            },
        )
        .map_err(|error| error.to_string())?;
        Ok(Self {
            config,
            reloading,
            wake: None,
            host,
            surface,
            terminal,
            area,
            dirty: false,
            effects,
            image_protocol: None,
        })
    }

    fn set_wake(&mut self, wake: Arc<dyn Fn() + Send + Sync>) {
        self.surface.set_wake_callback(Some(wake.clone()));
        self.wake = Some(wake);
    }

    fn reload_requests(&mut self) -> Result<bool, String> {
        let mut changed = false;
        while let Some(request) = self
            .reloading
            .as_mut()
            .and_then(|requests| requests.try_recv().ok())
        {
            match request {
                maka_workbench::reload::Request::Pause(ready) => {
                    self.surface.set_input_paused(true);
                    if let Some(control) = self.surface.control() {
                        control.advance_clock(std::time::Duration::ZERO, || {});
                    }
                    changed |= self.surface.pump()?;
                    if let Some(control) = self.surface.control() {
                        control.advance_clock(std::time::Duration::ZERO, move || {
                            let _ = ready.send(Ok(()));
                        });
                    }
                    changed |= self.surface.pump()?;
                }
                maka_workbench::reload::Request::Resume => self.surface.set_input_paused(false),
                maka_workbench::reload::Request::Reload => {
                    self.reload()?;
                    changed = true;
                }
            }
        }
        Ok(changed)
    }

    fn reload(&mut self) -> Result<(), String> {
        let mut config = self.config.clone();
        config.viewport = self.surface.viewport();
        let protocol = self
            .image_protocol
            .unwrap_or_else(ImageProtocol::halfblocks);
        // Detach the old VM before another attaches to the same host channel.
        self.surface.stop();
        self.surface.set_input_paused(false);
        self.surface.resize(self.area.width, self.area.height);
        self.surface.set_image_protocol(Some(protocol));
        self.surface.load_local(config)?;
        if let Some(wake) = &self.wake {
            self.surface.set_wake_callback(Some(wake.clone()));
        }
        changed_after_reload(&mut self.surface)?;
        self.dirty = true;
        Ok(())
    }

    fn initial_frame(&mut self) -> Result<Frame, String> {
        self.surface.pump()?;
        if self.surface.frame_requested() {
            self.surface.begin_frame();
        }
        self.encode(true)
    }

    fn advance(&mut self, command: Advance) -> Result<Frame, String> {
        let mut changed = false;
        if command.cancel_pointer {
            self.surface.cancel_pointer();
            changed = true;
        }
        if let Some((columns, rows)) = command.resize {
            self.surface
                .set_image_protocol(Some(ImageProtocol::halfblocks()));
            self.image_protocol = None;
            self.area = viewport(columns, rows)?;
            self.surface.resize(self.area.width, self.area.height);
            // The supplied area is authoritative. Ratatui's resize path queries
            // the process TTY even for a Fixed viewport, but this backend only
            // encodes into memory for the separate physical output owner.
            let mut terminal = Terminal::with_options(
                CrosstermBackend::new(FrameWriter::default()),
                TerminalOptions {
                    viewport: Viewport::Fixed(self.area),
                },
            )
            .map_err(|error| error.to_string())?;
            crossterm::queue!(
                terminal.backend_mut().writer_mut(),
                crossterm::terminal::Clear(crossterm::terminal::ClearType::All)
            )
            .map_err(|error| error.to_string())?;
            self.terminal = terminal;
            changed = true;
        }
        if let Some(protocol) = command.image_protocol {
            if protocol.protocol_type() != ProtocolType::Sixel {
                return Err("this shell only negotiates stateless Sixel images".into());
            }
            self.surface.set_image_protocol(Some(protocol));
            self.image_protocol = Some(protocol);
            changed = true;
        }
        for event in command.inputs {
            super::interrupt::activity(&self.host, &event);
            if let Some(input) = super::input_from_crossterm(event) {
                changed |= self.surface.handle(input) == Handled::Yes;
            }
            // The next physical event sees the ordinary native tree after
            // every callback from this event has reached the application.
            changed |= self.surface.pump()?;
            changed |= self.reload_requests()?;
            changed |= self.surface.pump()?;
        }
        if command.draw && self.surface.frame_requested() {
            self.surface.begin_frame();
        }
        changed |= self.surface.pump()?;
        changed |= self.reload_requests()?;
        if self.surface.needs_pump() {
            changed |= self.surface.pump()?;
        }
        self.dirty |= changed;
        if command.draw {
            let dirty = std::mem::take(&mut self.dirty);
            self.encode(dirty)
        } else {
            Ok(self.frame(None))
        }
    }

    fn encode(&mut self, changed: bool) -> Result<Frame, String> {
        let has_effects = !self.effects.lock().unwrap().is_empty();
        if !changed && !has_effects {
            return Ok(self.frame(None));
        }
        // The UI paints its caret; the hidden terminal cursor still anchors IME.
        let writer = self.terminal.backend_mut().writer_mut();
        crossterm::queue!(writer, crossterm::terminal::BeginSynchronizedUpdate)
            .map_err(|error| error.to_string())?;
        *self.terminal.current_buffer_mut() = self.surface.buffer().clone();
        self.terminal.flush().map_err(|error| error.to_string())?;
        self.terminal
            .hide_cursor()
            .map_err(|error| error.to_string())?;
        let cursor = self
            .surface
            .cursor_position()
            .unwrap_or_else(|| (self.area.x, self.area.y).into());
        self.terminal
            .set_cursor_position(cursor)
            .map_err(|error| error.to_string())?;
        crossterm::queue!(
            self.terminal.backend_mut().writer_mut(),
            crossterm::terminal::EndSynchronizedUpdate
        )
        .map_err(|error| error.to_string())?;
        self.terminal.swap_buffers();
        Backend::flush(self.terminal.backend_mut()).map_err(|error| error.to_string())?;
        let mut bytes = std::mem::take(&mut self.terminal.backend_mut().writer_mut().0);
        // Complete clipboard effects share this immutable physical write
        // and its original flush receipt.
        bytes.append(&mut *self.effects.lock().unwrap());
        Ok(self.frame(Some(bytes)))
    }

    fn frame(&self, bytes: Option<Vec<u8>>) -> Frame {
        let has_effects = !self.effects.lock().unwrap().is_empty();
        let redraw_at = if self.dirty || self.surface.frame_requested() || has_effects {
            Some(Instant::now())
        } else if self.surface.animating() {
            // Native jobs expose pending work, not completion notifications.
            // An animation that produced output follows the writer receipt;
            // a silent pending job keeps the existing idle recheck interval.
            Some(
                Instant::now()
                    + if bytes.is_some() {
                        std::time::Duration::ZERO
                    } else {
                        super::TICK
                    },
            )
        } else {
            None
        };
        Frame {
            bytes,
            quit: self.surface.exit_requested(),
            deadline: if self.surface.needs_pump() {
                Some(Instant::now())
            } else {
                self.surface.timer_deadline()
            },
            redraw_at,
        }
    }
}

fn changed_after_reload(surface: &mut AppView) -> Result<(), String> {
    surface.pump()?;
    if surface.frame_requested() {
        surface.begin_frame();
    }
    Ok(())
}

fn viewport(columns: u16, rows: u16) -> Result<Rect, String> {
    let area = Rect::new(0, 0, columns.max(1), rows.max(1));
    if usize::from(area.width) * usize::from(area.height) > 1_048_576 {
        return Err("terminal viewport exceeds cell limit".into());
    }
    Ok(area)
}

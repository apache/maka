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

use maka_agent_facts::tools::ToolError;
use maka_capabilities::computer::{BrowserConnection, Desktop as Destination};
use std::{path::PathBuf, sync::OnceLock};
#[cfg(any(
    all(test, feature = "native-desktop"),
    target_os = "linux",
    all(windows, feature = "native-desktop")
))]
mod bridge;
#[cfg(any(test, feature = "native-desktop"))]
mod compact;
#[cfg(all(feature = "native-desktop", target_os = "macos"))]
pub(crate) mod worker;

/// Configure process-wide Per-Monitor V2 DPI awareness on Windows before
/// starting desktop/cursor helpers or host threads. No-op on other platforms.
pub fn enable_process_dpi_awareness() {
    #[cfg(all(windows, feature = "native-desktop"))]
    steps::enable_process_dpi_awareness();
}

pub fn bootstrap() -> Option<std::process::ExitCode> {
    #[cfg(all(feature = "native-desktop", target_os = "macos"))]
    if std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new(worker::ENTRY)) {
        return worker::bootstrap(&std::env::args_os().skip(2).collect::<Vec<_>>());
    }
    #[cfg(all(windows, feature = "native-desktop"))]
    if std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new(bridge::ENTRY)) {
        return Some(bridge::worker());
    }
    None
}
pub type WindowsHelperResolver = fn() -> maka_agent_facts::tools::ToolFuture<PathBuf>;
static WINDOWS_HELPER: OnceLock<WindowsHelperResolver> = OnceLock::new();

pub fn register_windows_helper(resolver: WindowsHelperResolver) {
    assert!(
        WINDOWS_HELPER.set(resolver).is_ok(),
        "Windows helper resolver is configured once at application startup"
    );
}

/// Monotonically allocated process-local identity, never a wire capability.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct NativeEpochId(u64);

impl NativeEpochId {
    pub fn new() -> Self {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        Self(
            NEXT.try_update(
                std::sync::atomic::Ordering::Relaxed,
                std::sync::atomic::Ordering::Relaxed,
                |next| next.checked_add(1),
            )
            .expect("native epoch identity exhausted"),
        )
    }
}

impl Default for NativeEpochId {
    fn default() -> Self {
        Self::new()
    }
}

impl std::fmt::Display for NativeEpochId {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(formatter)
    }
}

#[cfg(feature = "native-desktop")]
pub(crate) fn validate_connections(connections: &[BrowserConnection]) -> Result<(), ToolError> {
    let mut ids = std::collections::HashSet::new();
    for connection in connections {
        let url = reqwest::Url::parse(&connection.endpoint).map_err(failed)?;
        let loopback = url.host_str().is_some_and(|host| {
            host == "localhost"
                || host
                    .trim_matches(['[', ']'])
                    .parse::<std::net::IpAddr>()
                    .is_ok_and(|ip| ip.is_loopback())
        });
        if !loopback
            || url.scheme() != "http"
            || !url.username().is_empty()
            || url.password().is_some()
            || url.query().is_some()
            || url.fragment().is_some()
            || url.path() != "/"
        {
            return Err(failed(
                "browser endpoint must be a loopback HTTP origin, without credentials, path or query",
            ));
        }
        if connection.id.is_empty() || !ids.insert(&connection.id) {
            return Err(failed("browser IDs must be nonempty and unique"));
        }
    }
    Ok(())
}

fn failed(error: impl std::fmt::Display) -> ToolError {
    ToolError::Failed(error.to_string())
}

#[cfg(any(
    test,
    all(any(windows, target_os = "macos"), feature = "native-desktop")
))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PhysicalStop {
    Activity,
    Escape,
}

#[cfg(any(
    test,
    all(any(windows, target_os = "macos"), feature = "native-desktop")
))]
pub(crate) struct InterruptState {
    cancel: CancellationToken,
    reason: std::sync::Mutex<Option<PhysicalStop>>,
}

#[cfg(any(
    test,
    all(any(windows, target_os = "macos"), feature = "native-desktop")
))]
impl InterruptState {
    fn new(cancel: CancellationToken) -> Self {
        Self {
            cancel,
            reason: std::sync::Mutex::new(None),
        }
    }

    fn record(&self, stop: PhysicalStop) {
        let mut slot = self.reason.lock().unwrap();
        // Preserve Escape over Activity so an emergency stop is never downgraded.
        if *slot != Some(PhysicalStop::Escape) {
            *slot = Some(stop);
        }
        drop(slot);
        self.cancel.cancel();
    }

    fn get(&self) -> Option<PhysicalStop> {
        *self.reason.lock().unwrap()
    }
}

#[cfg(any(test, feature = "native-desktop"))]
pub(crate) fn is_read_only_step(step: &maka_workspace_api::computer::DesktopStep) -> bool {
    use maka_workspace_api::computer::DesktopStep as Step;
    matches!(
        step,
        Step::Apps
            | Step::Windows
            | Step::Observe { .. }
            | Step::Inspect { .. }
            | Step::Wait { .. }
    )
}

#[cfg(any(test, feature = "native-desktop"))]
pub(crate) fn is_stale_observation<'a, I>(
    requested_observation: Option<&str>,
    same_target: bool,
    current_observation: Option<&str>,
    remaining_steps: I,
) -> bool
where
    I: IntoIterator<Item = &'a maka_workspace_api::computer::DesktopStep>,
{
    let Some(requested) = requested_observation else {
        return false;
    };
    if remaining_steps.into_iter().all(is_read_only_step) {
        return false;
    }
    !same_target || current_observation != Some(requested)
}

#[cfg(any(test, all(windows, feature = "native-desktop")))]
fn cancel_stop_reason(physical: Option<PhysicalStop>, cancelled: bool) -> Option<&'static str> {
    match physical {
        Some(PhysicalStop::Escape) => Some("emergency"),
        Some(PhysicalStop::Activity) => Some("user_input"),
        None if cancelled => Some("cancelled"),
        None => None,
    }
}

use crate::{Driver, InvocationContext, preview::PreviewRegistry};
use maka_agent_facts::language::Language;
use maka_workspace_api::computer::{BrowserRequest, DesktopRequest};
use serde_json::Value;
use std::sync::Arc;
use tokio_util::sync::CancellationToken;
#[cfg(all(feature = "native-desktop", any(windows, target_os = "macos")))]
mod physical_stop;
#[cfg(all(feature = "native-desktop", target_os = "macos"))]
pub use physical_stop::CUA_TAG;
#[cfg(all(feature = "native-desktop", any(windows, target_os = "macos")))]
pub use physical_stop::PhysicalStopMonitor;
#[cfg(all(feature = "native-desktop", target_os = "macos"))]
mod steps;
#[cfg(all(feature = "native-desktop", any(windows, target_os = "linux")))]
#[path = "desktop/native.rs"]
mod steps;

pub struct Session {
    pub confirmation: crate::cursor::Confirmation,
    #[cfg(feature = "native-desktop")]
    browsers: crate::browser::Browsers,
    #[cfg(feature = "native-desktop")]
    cursor: Arc<crate::cursor::Spec>,
    #[cfg(feature = "native-desktop")]
    desktop: Arc<std::sync::Mutex<steps::Desktop>>,
    #[cfg(target_os = "linux")]
    bridge: bridge::Client,
    pub preview: PreviewRegistry,
    pub epoch: NativeEpochId,
}
impl Session {
    pub fn new(driver: Arc<tokio::sync::Mutex<Driver>>) -> Self {
        let epoch = NativeEpochId::new();
        let preview = PreviewRegistry::default();

        #[cfg(feature = "native-desktop")]
        let cursor = Arc::new(crate::cursor::Spec::default());
        #[cfg(not(feature = "native-desktop"))]
        let _ = driver;
        #[cfg(feature = "native-desktop")]
        let desktop = steps::Desktop::default();
        Self {
            confirmation: crate::cursor::Confirmation {
                #[cfg(all(feature = "native-desktop", target_os = "macos"))]
                host: desktop.cursor.clone(),
            },
            #[cfg(feature = "native-desktop")]
            browsers: crate::browser::Browsers::with_epoch(
                driver,
                uuid::Uuid::new_v4(),
                epoch,
                preview.clone(),
                cursor.clone(),
            ),
            #[cfg(feature = "native-desktop")]
            cursor,
            #[cfg(feature = "native-desktop")]
            desktop: Arc::new(std::sync::Mutex::new(desktop)),
            #[cfg(target_os = "linux")]
            bridge: Default::default(),
            preview,
            epoch,
        }
    }
    pub fn emergency_stopped(&self) -> bool {
        #[cfg(feature = "native-desktop")]
        {
            self.desktop.lock().unwrap().emergency_stopped()
        }
        #[cfg(not(feature = "native-desktop"))]
        {
            false
        }
    }
    pub async fn browser(
        &mut self,
        request: BrowserRequest,
        connections: &[BrowserConnection],
        invocation: &InvocationContext<'_>,
        cancel: &CancellationToken,
        language: Language,
    ) -> Result<Value, ToolError> {
        #[cfg(feature = "native-desktop")]
        {
            self.browsers.configure(connections.to_vec())?;
            let call = crate::browser::BrowserCall::new(invocation, cancel, language);
            let result = Box::pin(self.browsers.run_steps(request, call, &self.cursor)).await?;
            Ok(result)
        }
        #[cfg(not(feature = "native-desktop"))]
        {
            let _ = (request, connections, invocation, cancel, language);
            Err(failed("Browser is unavailable in this build"))
        }
    }
    pub async fn desktop(
        &self,
        destination: Destination,
        request: DesktopRequest,
        safety: Arc<dyn crate::Safety>,
        cancel: CancellationToken,
    ) -> Result<Value, ToolError> {
        #[cfg(target_os = "macos")]
        if destination == Destination::Windows {
            return Err(failed("Windows desktop requires WSL"));
        }
        #[cfg(windows)]
        let _ = destination;
        #[cfg(target_os = "linux")]
        {
            #[cfg(feature = "native-desktop")]
            let auto_windows = destination == Destination::Auto && platform_linux::is_wsl();
            #[cfg(not(feature = "native-desktop"))]
            let auto_windows = destination == Destination::Auto;
            if destination == Destination::Windows || auto_windows {
                return self
                    .bridge
                    .run(request, safety, cancel, &self.preview, self.epoch)
                    .await;
            }
        }
        #[cfg(feature = "native-desktop")]
        {
            let desktop = self.desktop.clone();
            let preview = self.preview.clone();
            let epoch = self.epoch;
            let cursor = self.cursor.clone();
            tokio::task::spawn_blocking(move || {
                desktop
                    .lock()
                    .unwrap()
                    .run(request, safety, cancel, preview, epoch, &cursor)
            })
            .await
            .map_err(failed)?
        }
        #[cfg(not(feature = "native-desktop"))]
        {
            let _ = (request, safety, cancel);
            Err(failed(
                "Native desktop steps are unavailable on this platform",
            ))
        }
    }
    pub async fn close(&mut self) -> Result<(), ToolError> {
        self.preview.close();
        #[cfg(target_os = "linux")]
        self.bridge.close().await?;
        #[cfg(feature = "native-desktop")]
        self.browsers.close(&self.cursor).await?;
        Ok(())
    }
}

#[cfg(test)]
mod interrupt_tests {
    use super::{InterruptState, PhysicalStop, cancel_stop_reason};

    #[test]
    fn physical_stop_distinguishes_escape_from_activity_and_preserves_escape() {
        let parent = super::CancellationToken::new();
        let foreground = parent.child_token();
        let background = parent.child_token();
        let state = InterruptState::new(foreground.clone());
        assert_eq!(cancel_stop_reason(state.get(), false), None);
        assert_eq!(cancel_stop_reason(state.get(), true), Some("cancelled"));

        state.record(PhysicalStop::Activity);
        assert!(foreground.is_cancelled());
        assert_eq!(cancel_stop_reason(state.get(), true), Some("user_input"));

        state.record(PhysicalStop::Escape);
        assert_eq!(cancel_stop_reason(state.get(), true), Some("emergency"));

        // Subsequent mouse/key activity must not downgrade a recorded Escape emergency stop.
        state.record(PhysicalStop::Activity);
        assert_eq!(cancel_stop_reason(state.get(), true), Some("emergency"));
        assert!(!parent.is_cancelled());
        assert!(!background.is_cancelled());
    }

    #[test]
    fn stale_observation_allows_read_only_requests_and_guards_mutations() {
        use super::is_stale_observation;
        use maka_workspace_api::computer::{DesktopObserve, DesktopStep as Step, Target};

        let read_only_batches: Vec<Vec<Step>> = vec![
            vec![],
            vec![Step::Observe {
                include: DesktopObserve::Auto,
            }],
            vec![Step::Windows],
            vec![Step::Apps],
            vec![Step::Inspect {
                rect: [0, 0, 100, 100],
            }],
            vec![Step::Wait { ms: 50 }],
            vec![
                Step::Windows,
                Step::Observe {
                    include: DesktopObserve::Screenshot,
                },
            ],
            vec![
                Step::Wait { ms: 10 },
                Step::Observe {
                    include: DesktopObserve::Ax,
                },
            ],
        ];
        for steps in &read_only_batches {
            assert!(!is_stale_observation(
                Some("obs-old"),
                true,
                Some("obs-cur"),
                steps.iter(),
            ));
            assert!(!is_stale_observation(
                Some("obs-old"),
                false,
                Some("obs-cur"),
                steps.iter(),
            ));
            assert!(!is_stale_observation(
                Some("obs-old"),
                false,
                None,
                steps.iter(),
            ));
        }

        let click = Step::Click {
            target: Target::Point([10.0, 20.0]),
            button: Default::default(),
            count: None,
        };
        let mixed = vec![
            Step::Observe {
                include: DesktopObserve::Auto,
            },
            click,
        ];
        assert!(is_stale_observation(
            Some("obs-old"),
            true,
            Some("obs-cur"),
            mixed.iter(),
        ));
        assert!(is_stale_observation(
            Some("obs-cur"),
            false,
            Some("obs-cur"),
            mixed.iter(),
        ));
        assert!(is_stale_observation(
            Some("obs-old"),
            true,
            None,
            mixed.iter(),
        ));
        assert!(!is_stale_observation(
            Some("obs-cur"),
            true,
            Some("obs-cur"),
            mixed.iter(),
        ));
        assert!(!is_stale_observation(
            None,
            false,
            Some("obs-cur"),
            mixed.iter(),
        ));
    }
}

#[cfg(all(test, not(feature = "native-desktop")))]
#[tokio::test]
async fn headless_browser_does_not_report_a_successful_empty_inventory() {
    let mut session = Session::new(Default::default());
    let invocation = InvocationContext::new(
        "session",
        "turn",
        crate::ExecutionCorrelation::new("run").unwrap(),
    );
    let request = serde_json::from_value(serde_json::json!({"steps":[{"op":"tabs"}]})).unwrap();
    let result = session
        .browser(
            request,
            &[],
            &invocation,
            &CancellationToken::new(),
            Language::EN,
        )
        .await;
    assert!(matches!(result, Err(ToolError::Failed(reason)) if reason.contains("unavailable")));
    assert!(session.preview.targets().is_empty());
    session.close().await.unwrap();
}

//! Location on Windows: WinRT's `Windows.Devices.Geolocation.Geolocator`.
//!
//! Each read runs on a thread of its own in the multithreaded apartment,
//! which waits on WinRT's operations without blocking the app; WinRT's
//! callbacks only reach that thread over a channel, so stopping a watch or
//! timing out cancels the pending operation and returns without waiting on
//! WinRT.
//!
//! Authorization comes from `DeviceAccessInformation` (without prompting) and
//! `Geolocator::RequestAccessAsync`, controlled by the user in Settings >
//! Privacy & security > Location. Unpackaged apps, as `nsh package` makes
//! them, declare nothing in a manifest. Only altitudes relative to the geoid
//! (mean sea level) are reported as [`super::Position::altitude`].

use std::time::Duration;

use super::{Authorization, LocationAccuracy, LocationError};

/// `E_ACCESSDENIED`: the user or system keeps the app from reading location.
const ACCESS_DENIED: u32 = 0x8007_0005;
/// `ERROR_TIMEOUT` as an `HRESULT` (`HRESULT_FROM_WIN32(1460)`).
const TIMEOUT: u32 = 0x8007_05B4;

/// 100-nanosecond intervals between 1601-01-01 (WinRT `DateTime`) and
/// 1970-01-01 (Unix epoch).
const WINRT_TO_UNIX_EPOCH_TICKS: i64 = 116_444_736_000_000_000;

/// Maps `DeviceAccessStatus` (from `DeviceAccessInformation`) without
/// prompting.
fn authorization_of_device_access(status: i32) -> Authorization {
    match status {
        // DeviceAccessStatus::Allowed.
        1 => Authorization::WhenInUse,
        // DeviceAccessStatus::DeniedByUser.
        2 => Authorization::Denied,
        // DeviceAccessStatus::DeniedBySystem.
        3 => Authorization::Restricted,
        // DeviceAccessStatus::Unspecified or unknown.
        _ => Authorization::NotDetermined,
    }
}

/// Maps `GeolocationAccessStatus` (from `Geolocator::RequestAccessAsync`),
/// refining with the non-prompting `fallback` so system restrictions are
/// kept as [`Authorization::Restricted`].
fn authorization_of_access(access: i32, fallback: Authorization) -> Authorization {
    match access {
        // GeolocationAccessStatus::Allowed.
        1 => Authorization::WhenInUse,
        // GeolocationAccessStatus::Denied.
        2 if fallback == Authorization::Restricted => Authorization::Restricted,
        2 => Authorization::Denied,
        // GeolocationAccessStatus::Unspecified or unknown.
        _ => fallback,
    }
}

/// Scalar accuracy override in metres for `Geolocator::SetDesiredAccuracyInMeters`;
/// `None` pairs with `PositionAccuracy::High` for the most precise fix.
fn desired_accuracy_meters(accuracy: LocationAccuracy) -> Option<u32> {
    match accuracy {
        LocationAccuracy::Best => None,
        LocationAccuracy::High => Some(10),
        LocationAccuracy::Balanced => Some(100),
        LocationAccuracy::Low => Some(1000),
    }
}

/// Converts a WinRT `DateTime::UniversalTime` (100-ns ticks since
/// 1601-01-01 UTC) to milliseconds since the Unix epoch.
fn unix_millis_from_winrt(universal_time: i64) -> f64 {
    universal_time.saturating_sub(WINRT_TO_UNIX_EPOCH_TICKS) as f64 / 10_000.0
}

/// Converts a `Duration` to positive 100-nanosecond ticks for WinRT
/// `TimeSpan`, rounding sub-100ns positive durations up to `1` and capping
/// at `i64::MAX`.
fn winrt_timespan(duration: Duration) -> i64 {
    duration.as_nanos().div_ceil(100).min(i64::MAX as u128) as i64
}

/// Returns `(altitude, accuracy)` only when WinRT reports the altitude
/// relative to the geoid (mean sea level, `AltitudeReferenceSystem::Geoid`).
fn altitude_above_sea_level(
    ref_system: i32,
    altitude: Option<f64>,
    accuracy: Option<f64>,
) -> (Option<f64>, Option<f64>) {
    // AltitudeReferenceSystem::Geoid.
    if ref_system == 3
        && let Some(altitude) = altitude.filter(|value| value.is_finite())
    {
        return (Some(altitude), finite_non_negative(accuracy));
    }
    (None, None)
}

/// Keeps only finite, non-negative readings (speed, accuracy).
fn finite_non_negative(value: Option<f64>) -> Option<f64> {
    value.filter(|v| v.is_finite() && *v >= 0.0)
}

/// Keeps only finite headings in degrees clockwise from north (`0..=360`).
fn valid_heading(value: Option<f64>) -> Option<f64> {
    value.filter(|v| v.is_finite() && (0.0..=360.0).contains(v))
}

/// Maps a failed WinRT call's `HRESULT` to a [`LocationError`].
fn hresult_error(code: i32) -> LocationError {
    match code as u32 {
        ACCESS_DENIED => LocationError::denied(),
        TIMEOUT => LocationError::timed_out(),
        other => LocationError::new(
            LocationError::POSITION_UNAVAILABLE,
            format!("location failed ({other:#010x})"),
        ),
    }
}

/// Maps a `PositionStatus` change to a terminal error, if any.
fn status_error(status: i32) -> Option<LocationError> {
    match status {
        // PositionStatus::Disabled.
        3 => Some(LocationError::denied()),
        // PositionStatus::NotAvailable.
        5 => Some(LocationError::new(
            LocationError::POSITION_UNAVAILABLE,
            "location services are not available on this device",
        )),
        // Ready, Initializing, NoData, NotInitialized.
        _ => None,
    }
}

#[cfg(target_os = "windows")]
pub(super) use self::platform::{authorization, available, request_authorization, start, stop};

#[cfg(target_os = "windows")]
mod platform {
    use std::{
        collections::HashMap,
        sync::{
            LazyLock, Mutex,
            mpsc::{self, Receiver, RecvTimeoutError, Sender},
        },
        time::{Duration, Instant},
    };

    use windows::{
        Devices::{
            Enumeration::{DeviceAccessInformation, DeviceClass},
            Geolocation::{
                GeolocationAccessStatus, Geolocator, Geoposition, PositionAccuracy,
                PositionChangedEventArgs, StatusChangedEventArgs,
            },
        },
        Foundation::{IReference, PropertyValue, TimeSpan, TypedEventHandler},
        Win32::System::WinRT::{RO_INIT_MULTITHREADED, RoInitialize, RoUninitialize},
        core::{Interface, Ref},
    };

    use super::{
        ACCESS_DENIED, altitude_above_sea_level, authorization_of_access,
        authorization_of_device_access, desired_accuracy_meters, finite_non_negative,
        hresult_error, status_error, unix_millis_from_winrt, valid_heading, winrt_timespan,
    };
    use crate::location::{Authorization, LocationError, LocationRequest, Position, Sink};

    /// How old a cached fix `current` still accepts, matching Apple and Android.
    const FRESH: Duration = Duration::from_secs(10);

    /// Upper bound passed to WinRT's `GetGeopositionAsyncWithAgeAndTimeout`
    /// when a read has no shorter timeout.
    const MAX_OP_TIMEOUT: Duration = Duration::from_secs(24 * 60 * 60);

    /// Live worker channels keyed by read id so `stop` wakes them without
    /// blocking.
    static ACTIVE: LazyLock<Mutex<HashMap<u64, Sender<Message>>>> =
        LazyLock::new(|| Mutex::new(HashMap::new()));

    /// What the module and WinRT callbacks send to a read's worker thread.
    enum Message {
        AccessDone(Result<i32, LocationError>),
        OneShotDone(Result<Position, LocationError>),
        Position(Position),
        Status(i32),
        Stop,
    }

    /// Removes `id` from [`ACTIVE`] when its worker exits.
    struct ActiveGuard(u64);

    impl Drop for ActiveGuard {
        fn drop(&mut self) {
            ACTIVE
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&self.0);
        }
    }

    /// Unregisters `Geolocator` event handlers before the apartment tears down.
    struct WatchSession {
        geolocator: Geolocator,
        position_token: Option<i64>,
        status_token: Option<i64>,
    }

    impl Drop for WatchSession {
        fn drop(&mut self) {
            if let Some(token) = self.position_token.take() {
                let _ = self.geolocator.RemovePositionChanged(token);
            }
            if let Some(token) = self.status_token.take() {
                let _ = self.geolocator.RemoveStatusChanged(token);
            }
        }
    }

    /// Windows 10 1809+ always provides `Windows.Devices.Geolocation`; user
    /// consent and service state are checked when reading.
    pub(in crate::location) fn available() -> bool {
        true
    }

    pub(in crate::location) async fn authorization() -> Authorization {
        let (reply, answer) = crate::location::reply::channel();
        let spawned = std::thread::Builder::new()
            .name("nsh-location-auth".into())
            .spawn(move || {
                // SAFETY: this thread is new and its own; `current_authorization`
                // drops all WinRT objects before `RoUninitialize`.
                let initialized = unsafe { RoInitialize(RO_INIT_MULTITHREADED) }.is_ok();
                let status = current_authorization();
                if initialized {
                    // SAFETY: pairs the `RoInitialize` above.
                    unsafe { RoUninitialize() };
                }
                reply.send(status);
            });
        if let Err(error) = spawned {
            log::error!("location cannot read authorization: {error}");
            return Authorization::NotDetermined;
        }
        answer.await
    }

    pub(in crate::location) async fn request_authorization() -> Authorization {
        let (reply, answer) = crate::location::reply::channel();
        let spawned = std::thread::Builder::new()
            .name("nsh-location-ask".into())
            .spawn(move || {
                // SAFETY: this thread is new and its own; `ask_authorization`
                // drops all WinRT objects before `RoUninitialize`.
                let initialized = unsafe { RoInitialize(RO_INIT_MULTITHREADED) }.is_ok();
                let status = ask_authorization();
                if initialized {
                    // SAFETY: pairs the `RoInitialize` above.
                    unsafe { RoUninitialize() };
                }
                reply.send(status);
            });
        if let Err(error) = spawned {
            log::error!("location cannot ask for authorization: {error}");
            return Authorization::NotDetermined;
        }
        answer.await
    }

    pub(in crate::location) fn start(id: u64, request: LocationRequest, once: bool, sink: Sink) {
        let (sender, messages) = mpsc::channel();
        ACTIVE
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(id, sender.clone());
        let worker_sink = sink.clone();
        let spawned = std::thread::Builder::new()
            .name("nsh-location".into())
            .spawn(move || run(id, request, once, worker_sink, sender, messages));
        if let Err(error) = spawned {
            ACTIVE.lock().unwrap_or_else(|e| e.into_inner()).remove(&id);
            log::error!("location cannot start: {error}");
            sink.fail(LocationError::new(
                LocationError::POSITION_UNAVAILABLE,
                format!("location failed to start: {error}"),
            ));
        }
    }

    pub(in crate::location) fn stop(id: u64) {
        let sender = ACTIVE.lock().unwrap_or_else(|e| e.into_inner()).remove(&id);
        if let Some(sender) = sender {
            let _ = sender.send(Message::Stop);
        }
    }

    fn current_authorization() -> Authorization {
        DeviceAccessInformation::CreateFromDeviceClass(DeviceClass::Location)
            .and_then(|info| info.CurrentStatus())
            .map(|status| authorization_of_device_access(status.0))
            .unwrap_or_else(|error| {
                log::debug!("location: cannot read device access status: {error}");
                Authorization::NotDetermined
            })
    }

    fn ask_authorization() -> Authorization {
        let fallback = current_authorization();
        match Geolocator::RequestAccessAsync().and_then(|op| op.join()) {
            Ok(access) => authorization_of_access(access.0, fallback),
            Err(error) => {
                log::debug!("location: request access failed: {error}");
                if error.code().0 as u32 == ACCESS_DENIED {
                    if fallback == Authorization::Restricted {
                        Authorization::Restricted
                    } else {
                        Authorization::Denied
                    }
                } else {
                    fallback
                }
            }
        }
    }

    fn run(
        id: u64,
        request: LocationRequest,
        once: bool,
        sink: Sink,
        sender: Sender<Message>,
        messages: Receiver<Message>,
    ) {
        let _active = ActiveGuard(id);
        // SAFETY: this thread is new and its own; `run_worker` drops every
        // WinRT object (including `WatchSession`) before `RoUninitialize`.
        let initialized = unsafe { RoInitialize(RO_INIT_MULTITHREADED) }.is_ok();
        run_worker(request, once, &sink, &sender, &messages);
        if initialized {
            // SAFETY: pairs the `RoInitialize` above.
            unsafe { RoUninitialize() };
        }
    }

    fn run_worker(
        request: LocationRequest,
        once: bool,
        sink: &Sink,
        sender: &Sender<Message>,
        messages: &Receiver<Message>,
    ) {
        if should_stop(messages, sink) {
            return;
        }
        let deadline = once
            .then(|| crate::location::deadline(Instant::now(), request.timeout))
            .flatten();
        if !wait_access(deadline, sink, sender, messages) || should_stop(messages, sink) {
            return;
        }
        let geolocator = match create_geolocator(&request, once) {
            Ok(geolocator) => geolocator,
            Err(error) => {
                sink.fail(failed_error(error));
                return;
            }
        };
        if once {
            read_once(&geolocator, deadline, sink, sender, messages);
        } else {
            watch(geolocator, sink, sender, messages);
        }
    }

    fn wait_access(
        deadline: Option<Instant>,
        sink: &Sink,
        sender: &Sender<Message>,
        messages: &Receiver<Message>,
    ) -> bool {
        let access_op = match Geolocator::RequestAccessAsync() {
            Ok(op) => op,
            Err(error) => {
                sink.fail(failed_error(error));
                return false;
            }
        };
        let tx = sender.clone();
        if let Err(error) = access_op.when(move |result| {
            let mapped = result.map(|status| status.0).map_err(failed_error);
            let _ = tx.send(Message::AccessDone(mapped));
        }) {
            sink.fail(failed_error(error));
            return false;
        }
        let access = loop {
            match recv_until(messages, deadline) {
                Ok(Message::AccessDone(result)) => break result,
                Ok(Message::Stop) | Err(RecvTimeoutError::Disconnected) => {
                    let _ = access_op.Cancel();
                    return false;
                }
                Err(RecvTimeoutError::Timeout) => {
                    let _ = access_op.Cancel();
                    sink.fail(LocationError::timed_out());
                    return false;
                }
                Ok(_) => {}
            }
        };
        match access {
            Ok(status) if status == GeolocationAccessStatus::Allowed.0 => true,
            Ok(status) if status == GeolocationAccessStatus::Denied.0 => {
                sink.fail(LocationError::denied());
                false
            }
            Ok(status) => {
                let resolved = authorization_of_access(status, current_authorization());
                if matches!(resolved, Authorization::Denied | Authorization::Restricted) {
                    sink.fail(LocationError::denied());
                    false
                } else {
                    true
                }
            }
            Err(error) => {
                sink.fail(error);
                false
            }
        }
    }

    fn create_geolocator(
        request: &LocationRequest,
        once: bool,
    ) -> windows::core::Result<Geolocator> {
        let geolocator = Geolocator::new()?;
        geolocator.SetDesiredAccuracy(PositionAccuracy::High)?;
        let accuracy = match desired_accuracy_meters(request.accuracy) {
            Some(meters) => Some(PropertyValue::CreateUInt32(meters)?.cast::<IReference<u32>>()?),
            None => None,
        };
        geolocator.SetDesiredAccuracyInMeters(accuracy.as_ref())?;
        if !once
            && let Some(distance) = request.distance_filter
            && distance > 0.0
        {
            geolocator.SetMovementThreshold(distance)?;
        }
        Ok(geolocator)
    }

    fn read_once(
        geolocator: &Geolocator,
        deadline: Option<Instant>,
        sink: &Sink,
        sender: &Sender<Message>,
        messages: &Receiver<Message>,
    ) {
        let op_timeout = match deadline {
            Some(deadline) => {
                let remaining = deadline.saturating_duration_since(Instant::now());
                if remaining.is_zero() {
                    sink.fail(LocationError::timed_out());
                    return;
                }
                remaining.min(MAX_OP_TIMEOUT)
            }
            None => MAX_OP_TIMEOUT,
        };
        let pos_op = match geolocator.GetGeopositionAsyncWithAgeAndTimeout(
            TimeSpan {
                Duration: winrt_timespan(FRESH),
            },
            TimeSpan {
                Duration: winrt_timespan(op_timeout),
            },
        ) {
            Ok(op) => op,
            Err(error) => {
                sink.fail(failed_error(error));
                return;
            }
        };
        let tx = sender.clone();
        if let Err(error) = pos_op.when(move |result| {
            let mapped = result
                .and_then(|pos| geoposition_to_position(&pos))
                .map_err(failed_error);
            let _ = tx.send(Message::OneShotDone(mapped));
        }) {
            sink.fail(failed_error(error));
            return;
        }
        loop {
            match recv_until(messages, deadline) {
                Ok(Message::OneShotDone(Ok(position))) => {
                    sink.position(position);
                    return;
                }
                Ok(Message::OneShotDone(Err(error))) => {
                    sink.fail(error);
                    return;
                }
                Ok(Message::Stop) | Err(RecvTimeoutError::Disconnected) => {
                    let _ = pos_op.Cancel();
                    return;
                }
                Err(RecvTimeoutError::Timeout) => {
                    let _ = pos_op.Cancel();
                    sink.fail(LocationError::timed_out());
                    return;
                }
                Ok(_) => {}
            }
        }
    }

    fn watch(
        geolocator: Geolocator,
        sink: &Sink,
        sender: &Sender<Message>,
        messages: &Receiver<Message>,
    ) {
        let mut session = WatchSession {
            geolocator,
            position_token: None,
            status_token: None,
        };
        let tx = sender.clone();
        let position_token = session.geolocator.PositionChanged(&TypedEventHandler::new(
            move |_, args: Ref<PositionChangedEventArgs>| {
                if let Some(args) = args.as_ref() {
                    let position = geoposition_to_position(&args.Position()?)?;
                    let _ = tx.send(Message::Position(position));
                }
                Ok(())
            },
        ));
        match position_token {
            Ok(token) => session.position_token = Some(token),
            Err(error) => {
                sink.fail(failed_error(error));
                return;
            }
        }
        let tx = sender.clone();
        let status_token = session.geolocator.StatusChanged(&TypedEventHandler::new(
            move |_, args: Ref<StatusChangedEventArgs>| {
                if let Some(args) = args.as_ref() {
                    let _ = tx.send(Message::Status(args.Status()?.0));
                }
                Ok(())
            },
        ));
        match status_token {
            Ok(token) => session.status_token = Some(token),
            Err(error) => {
                sink.fail(failed_error(error));
                return;
            }
        }
        if let Ok(status) = session.geolocator.LocationStatus()
            && let Some(error) = status_error(status.0)
        {
            sink.fail(error);
            return;
        }
        let mut reported: Option<f64> = None;
        loop {
            match messages.recv() {
                Ok(Message::Position(position)) => {
                    if reported != Some(position.timestamp) {
                        reported = Some(position.timestamp);
                        if !sink.position(position) {
                            return;
                        }
                    }
                }
                Ok(Message::Status(status)) => {
                    if let Some(error) = status_error(status) {
                        sink.fail(error);
                        return;
                    }
                }
                Ok(Message::Stop) | Err(_) => return,
                Ok(_) => {}
            }
        }
    }

    fn geoposition_to_position(pos: &Geoposition) -> windows::core::Result<Position> {
        let coord = pos.Coordinate()?;
        let accuracy = finite_non_negative(Some(coord.Accuracy()?)).unwrap_or(0.0);
        let timestamp = unix_millis_from_winrt(coord.Timestamp()?.UniversalTime);
        let mut position =
            Position::new(coord.Latitude()?, coord.Longitude()?, accuracy, timestamp);
        let ref_system = coord
            .Point()
            .and_then(|point| point.AltitudeReferenceSystem())
            .map_or(0, |system| system.0);
        let altitude = coord.Altitude().and_then(|value| value.Value()).ok();
        let altitude_accuracy = coord
            .AltitudeAccuracy()
            .and_then(|value| value.Value())
            .ok();
        (position.altitude, position.altitude_accuracy) =
            altitude_above_sea_level(ref_system, altitude, altitude_accuracy);
        position.heading = valid_heading(coord.Heading().and_then(|value| value.Value()).ok());
        position.speed = finite_non_negative(coord.Speed().and_then(|value| value.Value()).ok());
        Ok(position)
    }

    fn recv_until(
        messages: &Receiver<Message>,
        deadline: Option<Instant>,
    ) -> Result<Message, RecvTimeoutError> {
        match deadline {
            None => messages.recv().map_err(|_| RecvTimeoutError::Disconnected),
            Some(deadline) => {
                messages.recv_timeout(deadline.saturating_duration_since(Instant::now()))
            }
        }
    }

    fn should_stop(messages: &Receiver<Message>, sink: &Sink) -> bool {
        if sink.is_ended() {
            return true;
        }
        while let Ok(message) = messages.try_recv() {
            if matches!(message, Message::Stop) {
                return true;
            }
        }
        false
    }

    fn failed_error(error: windows::core::Error) -> LocationError {
        log::debug!("location failed: {error}");
        hresult_error(error.code().0)
    }

    #[cfg(test)]
    mod windows_tests {
        use std::{
            sync::Arc,
            task::{Context, Poll, Wake, Waker},
            thread::{self, Thread},
        };

        use super::*;

        struct ThreadWaker(Thread);

        impl Wake for ThreadWaker {
            fn wake(self: Arc<Self>) {
                self.0.unpark();
            }
        }

        fn block_on<F: Future>(future: F) -> F::Output {
            let waker = Waker::from(Arc::new(ThreadWaker(thread::current())));
            let mut cx = Context::from_waker(&waker);
            let mut future = std::pin::pin!(future);
            loop {
                match future.as_mut().poll(&mut cx) {
                    Poll::Ready(output) => return output,
                    Poll::Pending => thread::park(),
                }
            }
        }

        #[test]
        fn authorization_resolves_without_prompting() {
            let _ = block_on(authorization());
        }

        #[test]
        fn start_and_immediate_stop_clears_active() {
            let id = u64::MAX;
            let sink = Sink {
                channel: Arc::default(),
            };
            start(id, LocationRequest::default(), true, sink);
            stop(id);
            assert!(
                !ACTIVE
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .contains_key(&id)
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn device_access_maps_to_authorization() {
        assert_eq!(
            authorization_of_device_access(0),
            Authorization::NotDetermined
        );
        assert_eq!(authorization_of_device_access(1), Authorization::WhenInUse);
        assert_eq!(authorization_of_device_access(2), Authorization::Denied);
        assert_eq!(authorization_of_device_access(3), Authorization::Restricted);
        assert_eq!(
            authorization_of_device_access(99),
            Authorization::NotDetermined
        );
    }

    #[test]
    fn access_status_refines_with_fallback() {
        assert_eq!(
            authorization_of_access(1, Authorization::Restricted),
            Authorization::WhenInUse
        );
        assert_eq!(
            authorization_of_access(2, Authorization::Restricted),
            Authorization::Restricted
        );
        assert_eq!(
            authorization_of_access(2, Authorization::NotDetermined),
            Authorization::Denied
        );
        assert_eq!(
            authorization_of_access(0, Authorization::Restricted),
            Authorization::Restricted
        );
        assert_eq!(
            authorization_of_access(0, Authorization::NotDetermined),
            Authorization::NotDetermined
        );
    }

    #[test]
    fn accuracy_maps_to_scalar_metres() {
        assert_eq!(desired_accuracy_meters(LocationAccuracy::Best), None);
        assert_eq!(desired_accuracy_meters(LocationAccuracy::High), Some(10));
        assert_eq!(
            desired_accuracy_meters(LocationAccuracy::Balanced),
            Some(100)
        );
        assert_eq!(desired_accuracy_meters(LocationAccuracy::Low), Some(1000));
    }

    #[test]
    fn winrt_timestamps_convert_to_unix_millis() {
        assert_eq!(unix_millis_from_winrt(116_444_736_000_000_000), 0.0);
        // 2026-01-01T00:00:00Z.
        assert_eq!(
            unix_millis_from_winrt(134_116_992_000_000_000),
            1_767_225_600_000.0
        );
    }

    #[test]
    fn durations_convert_to_winrt_timespan_ticks() {
        assert_eq!(winrt_timespan(Duration::ZERO), 0);
        assert_eq!(winrt_timespan(Duration::from_nanos(1)), 1);
        assert_eq!(winrt_timespan(Duration::from_nanos(99)), 1);
        assert_eq!(winrt_timespan(Duration::from_nanos(100)), 1);
        assert_eq!(winrt_timespan(Duration::from_nanos(101)), 2);
        assert_eq!(winrt_timespan(Duration::from_secs(1)), 10_000_000);
        assert_eq!(winrt_timespan(Duration::MAX), i64::MAX);
    }

    #[test]
    fn altitude_requires_geoid_and_finite_value() {
        assert_eq!(
            altitude_above_sea_level(3, Some(42.5), Some(3.0)),
            (Some(42.5), Some(3.0))
        );
        assert_eq!(
            altitude_above_sea_level(3, Some(42.5), Some(-1.0)),
            (Some(42.5), None)
        );
        assert_eq!(
            altitude_above_sea_level(3, Some(f64::NAN), Some(3.0)),
            (None, None)
        );
        // Ellipsoid (2) and Unspecified (0) are not sea level.
        assert_eq!(
            altitude_above_sea_level(2, Some(42.5), Some(3.0)),
            (None, None)
        );
        assert_eq!(
            altitude_above_sea_level(0, Some(42.5), Some(3.0)),
            (None, None)
        );
    }

    #[test]
    fn optional_readings_filter_invalid_values() {
        assert_eq!(finite_non_negative(Some(0.0)), Some(0.0));
        assert_eq!(finite_non_negative(Some(12.5)), Some(12.5));
        assert_eq!(finite_non_negative(Some(-0.1)), None);
        assert_eq!(finite_non_negative(Some(f64::INFINITY)), None);
        assert_eq!(finite_non_negative(Some(f64::NAN)), None);
        assert_eq!(valid_heading(Some(0.0)), Some(0.0));
        assert_eq!(valid_heading(Some(360.0)), Some(360.0));
        assert_eq!(valid_heading(Some(-1.0)), None);
        assert_eq!(valid_heading(Some(360.1)), None);
        assert_eq!(valid_heading(Some(f64::NAN)), None);
    }

    #[test]
    fn hresults_map_to_location_errors() {
        assert_eq!(
            hresult_error(ACCESS_DENIED as i32).code,
            LocationError::DENIED
        );
        assert_eq!(hresult_error(TIMEOUT as i32).code, LocationError::TIMED_OUT);
        assert_eq!(
            hresult_error(0x8000_4005_u32 as i32).code,
            LocationError::POSITION_UNAVAILABLE
        );
    }

    #[test]
    fn position_statuses_map_terminal_errors() {
        assert_eq!(status_error(0), None);
        assert_eq!(status_error(1), None);
        assert_eq!(status_error(2), None);
        assert_eq!(status_error(4), None);
        assert_eq!(status_error(3).unwrap().code, LocationError::DENIED);
        assert_eq!(
            status_error(5).unwrap().code,
            LocationError::POSITION_UNAVAILABLE
        );
    }
}

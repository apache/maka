//! Location on Android: the system's `LocationManager`, called on the UI
//! thread, so no Google Play services are needed.
//!
//! Every read shares one listener (a Java proxy of Rust, `nsh::proxy`) on
//! the main looper: it runs at the most precise accuracy a read asks for,
//! and is removed once none runs. From Android 12 it asks the platform's
//! fused provider, which blends satellites, Wi-Fi and cell towers, for the
//! accuracy's quality; before, it listens to the network provider, and to
//! GPS for `best` and `high` (or when there is no network provider). A read
//! first takes the fix a provider kept from the last ten seconds, so a
//! position read a moment ago comes at once.
//!
//! The authorization is Android's runtime permission prompt for
//! `ACCESS_FINE_LOCATION` and `ACCESS_COARSE_LOCATION` together
//! (`nsh::permissions`), so from Android 12 the user chooses a precise or
//! an approximate position; either lets the app read it. Android lets an
//! app ask again after a first refusal: [`Authorization::Denied`] is the
//! second, after which only the system's settings grant it. The manifest
//! needs the permissions, which the crate's metadata declares: without them
//! the platform is not available. Only while the app is in use: no
//! background location (`ACCESS_BACKGROUND_LOCATION`, which an app that
//! asks for it elsewhere reads as [`Authorization::Always`]).

use std::{cell::RefCell, time::Duration};

use nsh::{
    jni::{
        JNIEnv,
        errors::Result as JniResult,
        objects::{JObject, JObjectArray, JValue},
    },
    permissions::{self, Permission, PermissionError},
    proxy::{self, Proxy},
};

use super::{Authorization, LocationAccuracy, LocationError, LocationRequest, Position, Sink};
use crate::android::{block_on, context, on_ui, on_ui_after, sdk};

const FINE: &str = "android.permission.ACCESS_FINE_LOCATION";
const COARSE: &str = "android.permission.ACCESS_COARSE_LOCATION";
const BACKGROUND: &str = "android.permission.ACCESS_BACKGROUND_LOCATION";
const LOCATION_LISTENER: &str = "android.location.LocationListener";

/// `LocationManager.FUSED_PROVIDER` (Android 12), `GPS_PROVIDER`,
/// `NETWORK_PROVIDER`.
const FUSED: &str = "fused";
const GPS: &str = "gps";
const NETWORK: &str = "network";

/// How old a fix a read still takes: one a provider kept from a read a
/// moment ago is the device's position still.
const FRESH: Duration = Duration::from_secs(10);

nsh_core::pooled_thread_local! {
    /// The reads running, on the UI thread.
    static READS: RefCell<Vec<Read>> = const { RefCell::new(Vec::new()) };
    /// The listener while reads run, on the UI thread.
    static UPDATES: RefCell<Option<Updates>> = const { RefCell::new(None) };
}

/// A `current` or a watch running.
struct Read {
    id: u64,
    sink: Sink,
    accuracy: LocationAccuracy,
    once: bool,
    /// The fix it reported last, by its time.
    reported: Option<f64>,
}

/// The listener registered with the manager, and the accuracy it asked
/// for.
struct Updates {
    listener: Proxy,
    accuracy: LocationAccuracy,
}

pub(super) fn available() -> bool {
    // Android never grants what the manifest does not declare. Before the
    // first `NshView` there is no app to ask about.
    permissions::states(&[FINE, COARSE])
        .is_ok_and(|states| states.iter().any(|state| *state != Permission::Undeclared))
}

pub(super) async fn authorization() -> Authorization {
    status()
}

pub(super) async fn request_authorization() -> Authorization {
    match ask().await {
        Ok(authorization) => authorization,
        Err(error) => {
            log::warn!("location: the user was not asked: {error}");
            status()
        }
    }
}

/// What the user lets the app read now.
fn status() -> Authorization {
    match permissions::states(&[FINE, COARSE, BACKGROUND]) {
        Ok(states) => authorization_of(&states[..2], states[2]),
        Err(_) => Authorization::NotDetermined,
    }
}

/// The authorization of the foreground permissions' states (fine and
/// coarse) and the background one's.
fn authorization_of(foreground: &[Permission], background: Permission) -> Authorization {
    if foreground.contains(&Permission::Granted) {
        if background == Permission::Granted {
            Authorization::Always
        } else {
            Authorization::WhenInUse
        }
    } else if foreground.contains(&Permission::Default) {
        Authorization::NotDetermined
    } else if foreground.contains(&Permission::Denied) {
        Authorization::Denied
    } else {
        Authorization::NotDetermined
    }
}

/// Asks the user unless they decided, resolving with what they let the
/// app read; fails when Android cannot ask (the app is in the background).
async fn ask() -> Result<Authorization, PermissionError> {
    let status = status();
    if status != Authorization::NotDetermined {
        return Ok(status);
    }
    let states = permissions::request(&[FINE, COARSE]).await?;
    Ok(if states.contains(&Permission::Granted) {
        self::status()
    } else {
        // The user said no, though Android may still let the app ask once
        // more.
        Authorization::Denied
    })
}

pub(super) fn start(id: u64, request: LocationRequest, once: bool, sink: Sink) {
    // The timeout counts the user's answer too, as CoreLocation's does.
    if let Some(ms) = super::timer_millis(request.timeout) {
        let sink = sink.clone();
        on_ui_after(ms, move |env| {
            if sink.fail(LocationError::timed_out()) {
                forget(env, id);
            }
        });
    }
    let read = Read {
        id,
        sink,
        accuracy: request.accuracy,
        once,
        reported: None,
    };
    match status() {
        status if status.allows_reading() => on_ui(move |env| begin(env, read)),
        Authorization::NotDetermined => {
            // The prompt answers later: waited for off the caller's thread.
            let asking = ask();
            std::thread::spawn(move || match block_on(asking) {
                Ok(status) if status.allows_reading() => on_ui(move |env| begin(env, read)),
                Ok(_) => {
                    read.sink.fail(LocationError::denied());
                }
                Err(error) => {
                    read.sink.fail(LocationError::new(
                        LocationError::POSITION_UNAVAILABLE,
                        format!("the user could not be asked: {error}"),
                    ));
                }
            });
        }
        _ => {
            read.sink.fail(LocationError::denied());
        }
    }
}

pub(super) fn stop(id: u64) {
    on_ui(move |env| forget(env, id));
}

/// Starts `read`. On the UI thread.
fn begin(env: &mut JNIEnv<'_>, mut read: Read) {
    if read.sink.is_ended() {
        return;
    }
    let manager = match manager(env) {
        Ok(manager) => manager,
        Err(error) => {
            fail(&read.sink, "the location service cannot be reached", &error);
            let _ = env.exception_clear();
            return;
        }
    };
    match enabled(env, &manager) {
        Ok(true) => {}
        Ok(false) => {
            read.sink.fail(LocationError::new(
                LocationError::POSITION_UNAVAILABLE,
                "location is off in the system's settings",
            ));
            return;
        }
        Err(error) => {
            fail(&read.sink, "the location service cannot be reached", &error);
            let _ = env.exception_clear();
            return;
        }
    }
    match recent(env, &manager) {
        Ok(Some(fix)) => {
            read.reported = Some(fix.timestamp);
            read.sink.position(fix);
            if read.once {
                return;
            }
        }
        Ok(None) => {}
        Err(error) => {
            // A read without the kept fix waits for the next.
            log::debug!("location: no kept fix: {error}");
            let _ = env.exception_clear();
        }
    }
    READS.with(|reads| reads.borrow_mut().push(read));
    configure(env);
}

/// Ends read `id`. On the UI thread.
fn forget(env: &mut JNIEnv<'_>, id: u64) {
    READS.with(|reads| reads.borrow_mut().retain(|read| read.id != id));
    configure(env);
}

fn fail(sink: &Sink, what: &str, error: &nsh::jni::errors::Error) {
    log::warn!("location: {what}: {error}");
    sink.fail(LocationError::new(
        LocationError::POSITION_UNAVAILABLE,
        what.to_owned(),
    ));
}

/// Listens at the most precise accuracy a read asks for, and stops once
/// none runs. On the UI thread.
fn configure(env: &mut JNIEnv<'_>) {
    let wanted = READS.with(|reads| {
        reads
            .borrow()
            .iter()
            .map(|read| read.accuracy)
            .min_by_key(|accuracy| rank(*accuracy))
    });
    let listening = UPDATES.with(|updates| updates.borrow().as_ref().map(|u| u.accuracy));
    if wanted == listening {
        return;
    }
    let listened = match wanted {
        Some(accuracy) => listen(env, accuracy),
        None => {
            remove(env);
            return;
        }
    };
    let why = match listened {
        Ok(true) => return,
        Ok(false) => "no location provider is on".to_owned(),
        Err(error) => {
            let _ = env.exception_clear();
            format!("the location service refused the request: {error}")
        }
    };
    log::warn!("location: {why}");
    let reads = READS.with(|reads| std::mem::take(&mut *reads.borrow_mut()));
    for read in reads {
        read.sink.fail(LocationError::new(
            LocationError::POSITION_UNAVAILABLE,
            why.clone(),
        ));
    }
    remove(env);
}

/// How precise an accuracy is, the most precise first.
fn rank(accuracy: LocationAccuracy) -> u8 {
    match accuracy {
        LocationAccuracy::Best => 0,
        LocationAccuracy::High => 1,
        LocationAccuracy::Balanced => 2,
        LocationAccuracy::Low => 3,
    }
}

/// How often the provider is asked for a fix at `accuracy`, in
/// milliseconds: often where precision is asked for, rarely where battery
/// matters more.
fn interval(accuracy: LocationAccuracy) -> i64 {
    match accuracy {
        LocationAccuracy::Best | LocationAccuracy::High => 1000,
        LocationAccuracy::Balanced => 5000,
        LocationAccuracy::Low => 10_000,
    }
}

/// The fused provider's quality for `accuracy`
/// (`LocationRequest.QUALITY_*`).
fn quality(accuracy: LocationAccuracy) -> i32 {
    match accuracy {
        // QUALITY_HIGH_ACCURACY.
        LocationAccuracy::Best | LocationAccuracy::High => 100,
        // QUALITY_BALANCED_POWER_ACCURACY.
        LocationAccuracy::Balanced => 102,
        // QUALITY_LOW_POWER.
        LocationAccuracy::Low => 104,
    }
}

/// Registers the listener for `accuracy`; `false` when no provider is on.
fn listen(env: &mut JNIEnv<'_>, accuracy: LocationAccuracy) -> JniResult<bool> {
    let manager = manager(env)?;
    let listener = match UPDATES.with(|updates| updates.borrow_mut().take()) {
        Some(updates) => updates.listener,
        None => proxy::implement(env, &[LOCATION_LISTENER], |env, method, args| {
            // The batched `onLocationChanged(List)` too; the providers'
            // state changes say nothing a read waits for.
            if method == "onLocationChanged" {
                heard(env, args)?;
            }
            Ok(None)
        })?,
    };
    // Kept before it is registered, so a failure below removes it.
    let listener = {
        let object = env.new_local_ref(listener.as_obj())?;
        UPDATES.with(|updates| *updates.borrow_mut() = Some(Updates { listener, accuracy }));
        object
    };
    let sdk = sdk(env)?;
    let fused = sdk >= 31 && {
        let name = env.new_string(FUSED)?;
        env.call_method(
            &manager,
            "hasProvider",
            "(Ljava/lang/String;)Z",
            &[JValue::Object(&name)],
        )?
        .z()?
    };
    if fused {
        // The same listener's request replaces the one before.
        let builder = env.new_object(
            "android/location/LocationRequest$Builder",
            "(J)V",
            &[JValue::Long(interval(accuracy))],
        )?;
        env.call_method(
            &builder,
            "setQuality",
            "(I)Landroid/location/LocationRequest$Builder;",
            &[JValue::Int(quality(accuracy))],
        )?;
        let request = env
            .call_method(
                &builder,
                "build",
                "()Landroid/location/LocationRequest;",
                &[],
            )?
            .l()?;
        let executor = env
            .call_method(
                context(),
                "getMainExecutor",
                "()Ljava/util/concurrent/Executor;",
                &[],
            )?
            .l()?;
        let name = env.new_string(FUSED)?;
        env.call_method(
            &manager,
            "requestLocationUpdates",
            "(Ljava/lang/String;Landroid/location/LocationRequest;\
             Ljava/util/concurrent/Executor;Landroid/location/LocationListener;)V",
            &[
                JValue::Object(&name),
                JValue::Object(&request),
                JValue::Object(&executor),
                JValue::Object(&listener),
            ],
        )?;
    } else {
        env.call_method(
            &manager,
            "removeUpdates",
            "(Landroid/location/LocationListener;)V",
            &[JValue::Object(&listener)],
        )?;
        let fine = permissions::state(FINE) == Ok(Permission::Granted);
        let gps = fine && provider_enabled(env, &manager, GPS)?;
        let network = provider_enabled(env, &manager, NETWORK)?;
        let precise = matches!(accuracy, LocationAccuracy::Best | LocationAccuracy::High);
        let providers = [(GPS, gps && (precise || !network)), (NETWORK, network)];
        if !providers.iter().any(|(_, on)| *on) {
            return Ok(false);
        }
        let looper = env
            .call_static_method(
                "android/os/Looper",
                "getMainLooper",
                "()Landroid/os/Looper;",
                &[],
            )?
            .l()?;
        for (provider, _) in providers.into_iter().filter(|(_, on)| *on) {
            let name = env.new_string(provider)?;
            env.call_method(
                &manager,
                "requestLocationUpdates",
                "(Ljava/lang/String;JFLandroid/location/LocationListener;Landroid/os/Looper;)V",
                &[
                    JValue::Object(&name),
                    JValue::Long(interval(accuracy)),
                    JValue::Float(0.0),
                    JValue::Object(&listener),
                    JValue::Object(&looper),
                ],
            )?;
        }
    }
    Ok(true)
}

/// Removes the listener. On the UI thread.
fn remove(env: &mut JNIEnv<'_>) {
    let Some(updates) = UPDATES.with(|updates| updates.borrow_mut().take()) else {
        return;
    };
    let removed = manager(env).and_then(|manager| {
        env.call_method(
            &manager,
            "removeUpdates",
            "(Landroid/location/LocationListener;)V",
            &[JValue::Object(updates.listener.as_obj())],
        )
    });
    if let Err(error) = removed {
        log::warn!("location: the listener was not removed: {error}");
        let _ = env.exception_clear();
    }
}

/// The listener's `onLocationChanged` with `args`: a `Location`, or a list
/// of them (oldest first). On the UI thread.
fn heard(env: &mut JNIEnv<'_>, args: &JObjectArray<'_>) -> JniResult<()> {
    if args.is_null() {
        return Ok(());
    }
    let arg = env.get_object_array_element(args, 0)?;
    if arg.is_null() {
        return Ok(());
    }
    let sdk = sdk(env)?;
    let now = elapsed(env)?;
    // Each fix, and whether it is fresh.
    let mut fixes = Vec::new();
    let mut take = |env: &mut JNIEnv<'_>, fix: &JObject<'_>| -> JniResult<()> {
        let fresh = fresh(env, fix, now)?;
        fixes.push((position(env, fix, sdk)?, fresh));
        Ok(())
    };
    if env.is_instance_of(&arg, "java/util/List")? {
        let count = env.call_method(&arg, "size", "()I", &[])?.i()?;
        for i in 0..count {
            let fix = env
                .call_method(&arg, "get", "(I)Ljava/lang/Object;", &[JValue::Int(i)])?
                .l()?;
            if !fix.is_null() {
                take(env, &fix)?;
            }
        }
    } else {
        take(env, &arg)?;
    }
    for (fix, fresh) in fixes {
        READS.with(|reads| {
            reads.borrow_mut().retain_mut(|read| {
                if read.sink.is_ended() {
                    return false;
                }
                // A provider hands a new listener the fix it kept, however
                // old: a `current` waits for one of the device's position
                // now, as CoreLocation's does.
                if read.reported == Some(fix.timestamp) || (read.once && !fresh) {
                    return true;
                }
                read.reported = Some(fix.timestamp);
                read.sink.position(fix);
                !read.once
            });
        });
    }
    configure(env);
    Ok(())
}

/// The `LocationManager`.
fn manager<'local>(env: &mut JNIEnv<'local>) -> JniResult<JObject<'local>> {
    let name = env.new_string("location")?;
    env.call_method(
        context(),
        "getSystemService",
        "(Ljava/lang/String;)Ljava/lang/Object;",
        &[JValue::Object(&name)],
    )?
    .l()
}

/// Whether location is on in the system's settings.
fn enabled(env: &mut JNIEnv<'_>, manager: &JObject<'_>) -> JniResult<bool> {
    if sdk(env)? >= 28 {
        return env
            .call_method(manager, "isLocationEnabled", "()Z", &[])?
            .z();
    }
    Ok(provider_enabled(env, manager, GPS)? || provider_enabled(env, manager, NETWORK)?)
}

/// Whether `provider` is there and on (`false` for one the device lacks).
fn provider_enabled(
    env: &mut JNIEnv<'_>,
    manager: &JObject<'_>,
    provider: &str,
) -> JniResult<bool> {
    let name = env.new_string(provider)?;
    env.call_method(
        manager,
        "isProviderEnabled",
        "(Ljava/lang/String;)Z",
        &[JValue::Object(&name)],
    )?
    .z()
}

/// The newest fix a provider the app may read kept, if it is from the last
/// [`FRESH`].
fn recent(env: &mut JNIEnv<'_>, manager: &JObject<'_>) -> JniResult<Option<Position>> {
    let sdk = sdk(env)?;
    // The enabled providers the app has the permission for.
    let providers = env
        .call_method(
            manager,
            "getProviders",
            "(Z)Ljava/util/List;",
            &[JValue::Bool(1)],
        )?
        .l()?;
    let now = elapsed(env)?;
    let count = env.call_method(&providers, "size", "()I", &[])?.i()?;
    let mut newest: Option<(i64, Position)> = None;
    for i in 0..count {
        let provider = env
            .call_method(
                &providers,
                "get",
                "(I)Ljava/lang/Object;",
                &[JValue::Int(i)],
            )?
            .l()?;
        let fix = env
            .call_method(
                manager,
                "getLastKnownLocation",
                "(Ljava/lang/String;)Landroid/location/Location;",
                &[JValue::Object(&provider)],
            )?
            .l()?;
        if fix.is_null() {
            continue;
        }
        let taken = taken(env, &fix)?;
        if fresh(env, &fix, now)? && newest.as_ref().is_none_or(|(at, _)| taken > *at) {
            newest = Some((taken, position(env, &fix, sdk)?));
        }
    }
    Ok(newest.map(|(_, fix)| fix))
}

/// The time since boot, in nanoseconds (`SystemClock.elapsedRealtimeNanos`).
fn elapsed(env: &mut JNIEnv<'_>) -> JniResult<i64> {
    env.call_static_method("android/os/SystemClock", "elapsedRealtimeNanos", "()J", &[])?
        .j()
}

/// When `fix` (a `Location`) was taken, on [`elapsed`]'s clock.
fn taken(env: &mut JNIEnv<'_>, fix: &JObject<'_>) -> JniResult<i64> {
    env.call_method(fix, "getElapsedRealtimeNanos", "()J", &[])?
        .j()
}

/// Whether `fix` was taken within [`FRESH`] of `now` ([`elapsed`]).
fn fresh(env: &mut JNIEnv<'_>, fix: &JObject<'_>, now: i64) -> JniResult<bool> {
    Ok(now.saturating_sub(taken(env, fix)?) <= FRESH.as_nanos() as i64)
}

/// What `fix` (a `Location`) says. `sdk`: `Build.VERSION.SDK_INT`.
fn position(env: &mut JNIEnv<'_>, fix: &JObject<'_>, sdk: i32) -> JniResult<Position> {
    let double = |env: &mut JNIEnv<'_>, name: &str| -> JniResult<f64> {
        env.call_method(fix, name, "()D", &[])?.d()
    };
    let float = |env: &mut JNIEnv<'_>, name: &str| -> JniResult<f64> {
        Ok(f64::from(env.call_method(fix, name, "()F", &[])?.f()?))
    };
    let has = |env: &mut JNIEnv<'_>, name: &str| -> JniResult<bool> {
        env.call_method(fix, name, "()Z", &[])?.z()
    };
    let accuracy = if has(env, "hasAccuracy")? {
        float(env, "getAccuracy")?
    } else {
        0.0
    };
    let timestamp = env.call_method(fix, "getTime", "()J", &[])?.j()? as f64;
    let mut position = Position::new(
        double(env, "getLatitude")?,
        double(env, "getLongitude")?,
        accuracy,
        timestamp,
    );
    // `getAltitude` is above the WGS84 ellipsoid, which differs from sea
    // level by up to a hundred metres: only the sea level altitude Android
    // 14 adds is the position's.
    if sdk >= 34 && has(env, "hasMslAltitude")? {
        position.altitude = Some(double(env, "getMslAltitudeMeters")?);
        if has(env, "hasMslAltitudeAccuracy")? {
            position.altitude_accuracy = Some(float(env, "getMslAltitudeAccuracyMeters")?);
        }
    }
    if has(env, "hasSpeed")? {
        position.speed = Some(float(env, "getSpeed")?);
    }
    if has(env, "hasBearing")? {
        position.heading = Some(float(env, "getBearing")?);
    }
    Ok(position)
}

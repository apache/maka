//! How the device reaches the network (`network()`), for the Windows backend:
//! WinRT's `Windows.Networking.Connectivity.NetworkInformation`
//! (`GetInternetConnectionProfile` and `NetworkStatusChanged`).
//!
//! One process-wide monitor starts asynchronously on a short-lived worker
//! thread when the first surface watches its environment, keeping WinRT and
//! Network List Manager RPC setup off the synchronous launch path (surfaces
//! start with [`NetworkKind::Unknown`], which counts as online, until the
//! first query completes). `CoIncrementMTAUsage` keeps the process MTA alive
//! after the starter thread exits so `NetworkStatusChanged` callbacks on the
//! WinRT thread pool remain valid for the process's life. Each change updates
//! every live UI thread via [`UiThread::invoke`].

use std::sync::{LazyLock, Mutex};

use nsh_core::platform::{Network, NetworkKind};
use windows::{
    Networking::Connectivity::{
        ConnectionProfile, NetworkConnectivityLevel, NetworkCostType, NetworkInformation,
        NetworkStatusChangedEventHandler,
    },
    Win32::System::{
        Com::CoIncrementMTAUsage,
        WinRT::{RO_INIT_MULTITHREADED, RoInitialize, RoUninitialize},
    },
};

use crate::{surface::Surface, window::UiThread};

// Standard IANA interface types (`MIB_IF_TYPE_*` / `IF_TYPE_*`).
const IANA_ETHERNET_CSMACD: u32 = 6;
const IANA_ETHERNET_3MBIT: u32 = 26;
const IANA_FAST_ETHER: u32 = 62;
const IANA_FAST_ETHER_FX: u32 = 69;
const IANA_IEEE80211: u32 = 71;
const IANA_GIGABIT_ETHERNET: u32 = 117;
const IANA_WWAN_GSM: u32 = 243;
const IANA_WWAN_CDMA: u32 = 244;

/// Shared monitor state across all UI threads in this process.
#[derive(Default)]
struct Monitor {
    /// What Windows reported last (`NetworkKind::Unknown` until the first
    /// query completes).
    current: Network,
    /// Whether the starter thread has been spawned.
    started: bool,
    /// Whether the initial query has completed at least once.
    #[cfg(test)]
    initialized: bool,
    /// Live surfaces watching network changes (`(surface_key, ui_thread)`).
    surfaces: Vec<(u64, UiThread)>,
}

impl Monitor {
    /// Registers `(key, ui)` and reports the cached state together with
    /// whether the caller should spawn the starter thread.
    fn watch(&mut self, key: u64, ui: UiThread) -> (Network, bool) {
        if !self.surfaces.iter().any(|(k, _)| *k == key) {
            self.surfaces.push((key, ui));
        }
        let start = !self.started;
        if start {
            self.started = true;
        }
        (self.current, start)
    }

    /// Removes `key` when its surface drops.
    fn unwatch(&mut self, key: u64) {
        self.surfaces.retain(|(k, _)| *k != key);
    }

    /// Records `next` and returns the distinct UI threads to wake when the
    /// network state changed.
    fn publish(&mut self, next: Network) -> Option<Vec<UiThread>> {
        #[cfg(test)]
        {
            self.initialized = true;
        }
        if self.current == next {
            return None;
        }
        self.current = next;
        let mut threads = Vec::new();
        for &(_, ui) in &self.surfaces {
            if !threads.contains(&ui) {
                threads.push(ui);
            }
        }
        Some(threads)
    }
}

/// Process-wide network state and live UI-thread subscribers.
static MONITOR: LazyLock<Mutex<Monitor>> = LazyLock::new(|| Mutex::new(Monitor::default()));

/// Serializes WinRT queries against [`publish`] so overlapping
/// `NetworkStatusChanged` callbacks cannot publish an older snapshot over a
/// newer one, without holding [`MONITOR`] across WinRT RPC calls.
static QUERY_LOCK: Mutex<()> = Mutex::new(());

/// Registers `surface` for live network updates, starting the process-wide
/// monitor asynchronously on the first call.
pub(crate) fn watch(surface: &Surface) {
    let start = {
        let mut monitor = MONITOR.lock().unwrap_or_else(|e| e.into_inner());
        monitor.watch(surface.key(), surface.ui_thread()).1
    };
    if start
        && let Err(err) = std::thread::Builder::new()
            .name("nsh-network".into())
            .spawn(start_monitor)
    {
        log::warn!("nsh: could not start network monitor thread: {err}");
        let mut monitor = MONITOR.lock().unwrap_or_else(|e| e.into_inner());
        monitor.started = false;
    }
}

/// Stops tracking `key` once its surface drops.
pub(crate) fn unwatch(key: u64) {
    let mut monitor = MONITOR.lock().unwrap_or_else(|e| e.into_inner());
    monitor.unwatch(key);
}

/// The latest [`Network`] reported by the monitor.
pub(crate) fn current() -> Network {
    MONITOR.lock().unwrap_or_else(|e| e.into_inner()).current
}

/// Starts the WinRT `NetworkStatusChanged` listener and reads the initial
/// connection profile off the UI thread.
fn start_monitor() {
    // Keep the process MTA alive after this starter thread exits so WinRT's
    // RPC thread-pool callbacks never lose their apartment.
    // SAFETY: process-lifetime cookie; intentionally retained until exit.
    if let Err(err) = unsafe { CoIncrementMTAUsage() } {
        log::warn!("nsh: CoIncrementMTAUsage failed for network monitor: {err}");
    }

    // SAFETY: balanced by `RoUninitialize` before this thread returns.
    let winrt = unsafe { RoInitialize(RO_INIT_MULTITHREADED) }.is_ok();

    let handler = NetworkStatusChangedEventHandler::new(|_| {
        refresh();
        Ok(())
    });
    // Register before reading the initial state so a change between the query
    // and registration cannot be missed. The registration lives for the rest
    // of the process (like macOS's `nw_path_monitor` and Android's callback).
    if let Err(err) = NetworkInformation::NetworkStatusChanged(&handler) {
        log::warn!("nsh: NetworkInformation::NetworkStatusChanged failed: {err}");
    }

    refresh();

    if winrt {
        // SAFETY: balances the successful `RoInitialize` above.
        unsafe { RoUninitialize() };
    }
}

/// Queries the current connection profile under [`QUERY_LOCK`] and publishes
/// any change to subscribed UI threads.
fn refresh() {
    let _guard = QUERY_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let next = query_network();
    publish(next);
}

/// Stores `next` and wakes every subscribed UI thread when it changed.
fn publish(next: Network) {
    let threads = {
        let mut monitor = MONITOR.lock().unwrap_or_else(|e| e.into_inner());
        monitor.publish(next)
    };
    if let Some(threads) = threads {
        for ui in threads {
            ui.invoke(crate::system::network_changed);
        }
    }
}

/// Raw fields read from a WinRT [`ConnectionProfile`], separated from COM
/// calls so [`classify`] can be unit-tested directly.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ProfileSnapshot {
    level: NetworkConnectivityLevel,
    is_wlan: bool,
    is_wwan: bool,
    iana_type: Option<u32>,
    cost_type: Option<NetworkCostType>,
    roaming: bool,
    over_data_limit: bool,
    approaching_data_limit: bool,
    background_data_restricted: bool,
}

/// Reads Windows' current internet connection profile into [`Network`].
fn query_network() -> Network {
    interpret_profile_result(
        NetworkInformation::GetInternetConnectionProfile(),
        read_profile,
    )
}

/// Translates the result of `NetworkInformation::GetInternetConnectionProfile`
/// into a [`Network`].
///
/// WinRT returns `S_OK` with a null `ConnectionProfile` when the machine has
/// no internet connection profile, which `windows-core` surfaces as
/// `Error::empty()` (`code().is_ok()`). Any real COM/WinRT failure
/// (`code().is_err()`) leaves the state [`NetworkKind::Unknown`] (counted as
/// online) rather than falsely claiming the device is offline.
fn interpret_profile_result<T>(
    result: windows::core::Result<T>,
    read: impl FnOnce(&T) -> Network,
) -> Network {
    match result {
        Ok(profile) => read(&profile),
        Err(err) if err.code().is_ok() => Network::new(NetworkKind::None),
        Err(err) => {
            log::debug!("nsh: GetInternetConnectionProfile failed: {err}");
            Network::default()
        }
    }
}

/// Reads connectivity level, adapter type and cost flags from `profile`.
fn read_profile(profile: &ConnectionProfile) -> Network {
    let Ok(level) = profile.GetNetworkConnectivityLevel() else {
        return Network::default();
    };
    if level == NetworkConnectivityLevel::None {
        return Network::new(NetworkKind::None);
    }

    let is_wlan = profile.IsWlanConnectionProfile().unwrap_or(false);
    let is_wwan = profile.IsWwanConnectionProfile().unwrap_or(false);
    let iana_type = profile
        .NetworkAdapter()
        .ok()
        .and_then(|adapter| adapter.IanaInterfaceType().ok());

    let (cost_type, roaming, over_data_limit, approaching_data_limit, background_data_restricted) =
        match profile.GetConnectionCost() {
            Ok(cost) => (
                cost.NetworkCostType().ok(),
                cost.Roaming().unwrap_or(false),
                cost.OverDataLimit().unwrap_or(false),
                cost.ApproachingDataLimit().unwrap_or(false),
                cost.BackgroundDataUsageRestricted().unwrap_or(false),
            ),
            Err(_) => (None, false, false, false, false),
        };

    classify(ProfileSnapshot {
        level,
        is_wlan,
        is_wwan,
        iana_type,
        cost_type,
        roaming,
        over_data_limit,
        approaching_data_limit,
        background_data_restricted,
    })
}

/// Maps a [`ProfileSnapshot`] onto NSH's cross-platform [`Network`] model.
fn classify(snapshot: ProfileSnapshot) -> Network {
    if snapshot.level == NetworkConnectivityLevel::None {
        return Network::new(NetworkKind::None);
    }

    let kind = if snapshot.is_wlan || snapshot.iana_type == Some(IANA_IEEE80211) {
        NetworkKind::Wifi
    } else if snapshot.is_wwan || matches!(snapshot.iana_type, Some(IANA_WWAN_GSM | IANA_WWAN_CDMA))
    {
        NetworkKind::Cellular
    } else if matches!(
        snapshot.iana_type,
        Some(
            IANA_ETHERNET_CSMACD
                | IANA_ETHERNET_3MBIT
                | IANA_FAST_ETHER
                | IANA_FAST_ETHER_FX
                | IANA_GIGABIT_ETHERNET
        )
    ) {
        NetworkKind::Wired
    } else {
        NetworkKind::Other
    };

    let expensive = match snapshot.cost_type {
        Some(NetworkCostType::Fixed | NetworkCostType::Variable) => true,
        Some(NetworkCostType::Unrestricted) => snapshot.roaming,
        _ => snapshot.roaming || kind == NetworkKind::Cellular,
    };

    let constrained = snapshot.background_data_restricted
        || snapshot.over_data_limit
        || snapshot.approaching_data_limit;

    Network::new(kind)
        .expensive(expensive)
        .constrained(constrained)
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use nsh_core::platform::CellularData;
    use windows::{
        Win32::{
            Foundation::E_FAIL,
            UI::WindowsAndMessaging::{
                DestroyWindow, DispatchMessageW, MSG, PM_REMOVE, PeekMessageW, TranslateMessage,
            },
        },
        core::Error,
    };

    use super::*;
    use crate::app::{AppOptions, AppView};

    fn online_snapshot() -> ProfileSnapshot {
        ProfileSnapshot {
            level: NetworkConnectivityLevel::InternetAccess,
            is_wlan: false,
            is_wwan: false,
            iana_type: None,
            cost_type: Some(NetworkCostType::Unrestricted),
            roaming: false,
            over_data_limit: false,
            approaching_data_limit: false,
            background_data_restricted: false,
        }
    }

    #[test]
    fn null_profile_is_offline_and_winrt_error_stays_unknown() {
        let offline = interpret_profile_result::<()>(Err(Error::empty()), |_| {
            unreachable!("empty error should not read a profile")
        });
        assert_eq!(offline, Network::new(NetworkKind::None));
        assert!(!offline.online());

        let unknown = interpret_profile_result::<()>(Err(Error::from(E_FAIL)), |_| {
            unreachable!("COM failure should not read a profile")
        });
        assert_eq!(unknown, Network::default());
        assert_eq!(unknown.kind, NetworkKind::Unknown);
        assert!(unknown.online());
    }

    #[test]
    fn classifies_connectivity_levels_and_interface_kinds() {
        // Offline level clears expensive and constrained flags.
        let offline = classify(ProfileSnapshot {
            level: NetworkConnectivityLevel::None,
            is_wlan: true,
            cost_type: Some(NetworkCostType::Fixed),
            background_data_restricted: true,
            ..online_snapshot()
        });
        assert_eq!(offline, Network::new(NetworkKind::None));
        assert!(!offline.online());

        // LocalAccess and ConstrainedInternetAccess still count as online.
        for level in [
            NetworkConnectivityLevel::LocalAccess,
            NetworkConnectivityLevel::ConstrainedInternetAccess,
            NetworkConnectivityLevel::InternetAccess,
        ] {
            let wifi = classify(ProfileSnapshot {
                level,
                is_wlan: true,
                ..online_snapshot()
            });
            assert_eq!(wifi, Network::new(NetworkKind::Wifi));
            assert!(wifi.online());
        }

        // Wi-Fi by IANA type even when `IsWlanConnectionProfile` is false.
        assert_eq!(
            classify(ProfileSnapshot {
                iana_type: Some(IANA_IEEE80211),
                ..online_snapshot()
            })
            .kind,
            NetworkKind::Wifi
        );

        // Cellular by WWAN flag or GSM/CDMA IANA types.
        assert_eq!(
            classify(ProfileSnapshot {
                is_wwan: true,
                cost_type: Some(NetworkCostType::Fixed),
                ..online_snapshot()
            }),
            Network::new(NetworkKind::Cellular).expensive(true)
        );
        for iana in [IANA_WWAN_GSM, IANA_WWAN_CDMA] {
            assert_eq!(
                classify(ProfileSnapshot {
                    iana_type: Some(iana),
                    ..online_snapshot()
                })
                .kind,
                NetworkKind::Cellular
            );
        }

        // Wired Ethernet IANA types.
        for iana in [
            IANA_ETHERNET_CSMACD,
            IANA_ETHERNET_3MBIT,
            IANA_FAST_ETHER,
            IANA_FAST_ETHER_FX,
            IANA_GIGABIT_ETHERNET,
        ] {
            assert_eq!(
                classify(ProfileSnapshot {
                    iana_type: Some(iana),
                    ..online_snapshot()
                }),
                Network::new(NetworkKind::Wired)
            );
        }

        // VPN / tunnel / unknown adapters map to `Other`.
        for iana in [None, Some(1), Some(23), Some(53), Some(131)] {
            assert_eq!(
                classify(ProfileSnapshot {
                    iana_type: iana,
                    ..online_snapshot()
                }),
                Network::new(NetworkKind::Other)
            );
        }
    }

    #[test]
    fn classifies_metered_roaming_and_constrained_costs() {
        // Metered Wi-Fi (`Fixed` / `Variable`) is expensive without being
        // constrained unless background data or a data limit applies.
        for cost in [NetworkCostType::Fixed, NetworkCostType::Variable] {
            let net = classify(ProfileSnapshot {
                is_wlan: true,
                cost_type: Some(cost),
                ..online_snapshot()
            });
            assert_eq!(net, Network::new(NetworkKind::Wifi).expensive(true));
        }

        // Roaming marks a link expensive even if cost type is Unrestricted.
        assert_eq!(
            classify(ProfileSnapshot {
                is_wwan: true,
                cost_type: Some(NetworkCostType::Unrestricted),
                roaming: true,
                ..online_snapshot()
            }),
            Network::new(NetworkKind::Cellular).expensive(true)
        );

        // Cellular with unknown/missing cost defaults to expensive; explicitly
        // Unrestricted non-roaming cellular honors the user's setting.
        assert_eq!(
            classify(ProfileSnapshot {
                is_wwan: true,
                cost_type: None,
                ..online_snapshot()
            }),
            Network::new(NetworkKind::Cellular).expensive(true)
        );
        assert_eq!(
            classify(ProfileSnapshot {
                is_wwan: true,
                cost_type: Some(NetworkCostType::Unknown),
                ..online_snapshot()
            }),
            Network::new(NetworkKind::Cellular).expensive(true)
        );
        assert_eq!(
            classify(ProfileSnapshot {
                is_wwan: true,
                cost_type: Some(NetworkCostType::Unrestricted),
                ..online_snapshot()
            }),
            Network::new(NetworkKind::Cellular)
        );

        // Constrained flags map independently from cost type.
        for snapshot in [
            ProfileSnapshot {
                is_wlan: true,
                background_data_restricted: true,
                ..online_snapshot()
            },
            ProfileSnapshot {
                is_wlan: true,
                over_data_limit: true,
                ..online_snapshot()
            },
            ProfileSnapshot {
                is_wlan: true,
                approaching_data_limit: true,
                ..online_snapshot()
            },
        ] {
            let net = classify(snapshot);
            assert_eq!(net, Network::new(NetworkKind::Wifi).constrained(true));
            assert_eq!(net.cellular_data, CellularData::Unknown);
        }
    }

    #[test]
    fn monitor_deduplicates_threads_suppresses_unchanged_and_unwatches() {
        let mut monitor = Monitor::default();
        let ui_a = UiThread::current();

        // First surface starts the monitor and starts at `Unknown`.
        let (initial, start) = monitor.watch(1, ui_a);
        assert_eq!(initial, Network::default());
        assert!(start);

        // Second surface on the same UI thread does not restart the monitor.
        let (_, start2) = monitor.watch(2, ui_a);
        assert!(!start2);

        // Duplicate `watch` for the same surface key is idempotent.
        let _ = monitor.watch(1, ui_a);
        assert_eq!(monitor.surfaces.len(), 2);

        // Publishing the unchanged default state wakes nobody.
        assert_eq!(monitor.publish(Network::default()), None);

        // Publishing a real transition wakes each unique UI thread once.
        let wifi = Network::new(NetworkKind::Wifi);
        assert_eq!(monitor.publish(wifi), Some(vec![ui_a]));
        // Repeating the same value wakes nobody.
        assert_eq!(monitor.publish(wifi), None);

        // Removing one surface keeps its UI thread subscribed via the other.
        monitor.unwatch(1);
        let offline = Network::new(NetworkKind::None);
        assert_eq!(monitor.publish(offline), Some(vec![ui_a]));

        // Removing the last surface leaves no UI threads to wake.
        monitor.unwatch(2);
        assert_eq!(
            monitor.publish(Network::new(NetworkKind::Wired)),
            Some(Vec::new())
        );
    }

    #[test]
    fn ui_thread_delivery_updates_surfaces_without_clobbering_other_fields() {
        let view = AppView::new(
            None,
            AppOptions {
                size: (200, 140),
                skip_taskbar: true,
                ..Default::default()
            },
        )
        .unwrap();
        let surface = view.surface();
        let before = surface.environment.get();

        let next = Network::new(NetworkKind::Cellular)
            .expensive(true)
            .constrained(true);
        let ui = surface.ui_thread();
        ui.invoke(move || crate::system::apply_network(next));

        let mut msg = MSG::default();
        let deadline = Instant::now() + Duration::from_secs(2);
        while surface.environment.get().network != next && Instant::now() < deadline {
            // SAFETY: pumps this thread's own message queue to run `UiThread::invoke`.
            unsafe {
                if PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                } else {
                    std::thread::sleep(Duration::from_millis(2));
                }
            }
        }

        let after = surface.environment.get();
        assert_eq!(after.network, next);
        assert_eq!(after.os, before.os);
        assert_eq!(after.locale, before.locale);
        assert_eq!(after.color_scheme, before.color_scheme);

        // SAFETY: destroys the test window created above.
        unsafe {
            let _ = DestroyWindow(view.hwnd());
        }
    }

    #[test]
    fn live_winrt_monitor_populates_surface_environment() {
        let view = AppView::new(
            None,
            AppOptions {
                size: (200, 140),
                skip_taskbar: true,
                ..Default::default()
            },
        )
        .unwrap();
        let surface = view.surface();

        let mut msg = MSG::default();
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline {
            let done = {
                let m = MONITOR.lock().unwrap_or_else(|e| e.into_inner());
                m.initialized && surface.environment.get().network == m.current
            };
            if done {
                break;
            }
            // SAFETY: pumps this thread's own message queue to receive the
            // monitor's `UiThread::invoke` delivery.
            unsafe {
                if PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                } else {
                    std::thread::sleep(Duration::from_millis(5));
                }
            }
        }

        let (initialized, expected) = {
            let m = MONITOR.lock().unwrap_or_else(|e| e.into_inner());
            (m.initialized, m.current)
        };
        assert!(initialized, "network monitor should complete initial query");
        assert_eq!(surface.environment.get().network, expected);
        assert_eq!(
            surface.environment.get().network.cellular_data,
            CellularData::Unknown
        );

        // SAFETY: destroys the test window created above.
        unsafe {
            let _ = DestroyWindow(view.hwnd());
        }
    }
}

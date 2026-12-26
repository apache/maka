//! How Android development hosts reach the server and which local HTTP
//! origins the APK permits for development assets.

use super::{Reverse, Sdk, adb};

#[cfg(test)]
mod tests;

/// The development server as seen from the Android guest. The emulator's
/// host alias reaches the same loopback listener without an ADB transport,
/// and a host-process runtime (`apksim` / `droidsim`) shares this machine's
/// `127.0.0.1` directly without `adb reverse`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DevRoute {
    Reverse,
    HostLoopback,
    Emulator,
}

impl DevRoute {
    /// How `nsh run --target android` reaches the development server on
    /// `serial`: a host-process runtime (`apksim` / `droidsim`) connects to
    /// this machine's `127.0.0.1` directly; other devices use `adb reverse`.
    pub(crate) fn for_run(sdk: &Sdk, serial: &str) -> anyhow::Result<Self> {
        Ok(Self::for_run_device(is_host_loopback(sdk, serial)?))
    }

    pub(crate) fn for_run_device(host_loopback: bool) -> Self {
        if host_loopback {
            Self::HostLoopback
        } else {
            Self::Reverse
        }
    }

    /// How `nsh test --target android` reaches the development server on
    /// `serial`: a host-process runtime (`apksim` / `droidsim`) shares
    /// `127.0.0.1` directly even when its `adbd` serial is `emulator-<port>`;
    /// local Android Emulator instances use `10.0.2.2`; USB and network
    /// devices stay on ADB.
    pub(crate) fn for_test(sdk: &Sdk, serial: &str) -> anyhow::Result<Self> {
        Ok(Self::for_test_device(
            serial,
            is_host_loopback(sdk, serial)?,
        ))
    }

    pub(crate) fn for_test_device(serial: &str, host_loopback: bool) -> Self {
        if host_loopback {
            return Self::HostLoopback;
        }
        match serial
            .strip_prefix("emulator-")
            .filter(|port| port.bytes().all(|b| b.is_ascii_digit()))
            .and_then(|s| s.parse::<u16>().ok())
        {
            Some(1..) => Self::Emulator,
            _ => Self::Reverse,
        }
    }

    pub(crate) fn host(self) -> &'static str {
        match self {
            Self::Reverse | Self::HostLoopback => "127.0.0.1",
            Self::Emulator => "10.0.2.2",
        }
    }

    /// Own the forward for exactly as long as the app is running.
    pub(crate) fn forward(
        self,
        sdk: &Sdk,
        serial: &str,
        port: u16,
    ) -> anyhow::Result<Option<Reverse>> {
        match self {
            Self::Reverse => Reverse::add(sdk, serial, port).map(Some),
            Self::HostLoopback | Self::Emulator => Ok(None),
        }
    }

    /// `NshView.connectDevServer` fetches assets over HTTP from the same
    /// address as the WebSocket. Keep guest loopback available to tests
    /// that forward their own ports.
    pub(super) fn network_security_config(self) -> String {
        let mut domains = format!("<domain>{}</domain>", Self::Reverse.host());
        if self == Self::Emulator {
            domains.push_str(&format!("\n        <domain>{}</domain>", self.host()));
        }
        format!(
            r#"<?xml version="1.0" encoding="utf-8"?>
<network-security-config>
    <base-config cleartextTrafficPermitted="false" />
    <domain-config cleartextTrafficPermitted="true">
        {domains}
    </domain-config>
</network-security-config>
"#
        )
    }
}

/// Whether `serial` is a host-process runtime (`apksim` / `droidsim`) that
/// shares this machine's loopback interface directly (`ro.droidsim=1`).
fn is_host_loopback(sdk: &Sdk, serial: &str) -> anyhow::Result<bool> {
    let value = adb(sdk, serial, &["shell", "getprop", "ro.droidsim"])?;
    Ok(is_droidsim_prop(&value))
}

fn is_droidsim_prop(value: &str) -> bool {
    value.trim() == "1"
}

/// Only a development host can opt into the server's local addresses.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Cleartext {
    Default,
    Any,
    Dev(DevRoute),
}

impl Cleartext {
    /// Preserve existing APK stamps for runs and tests on devices. An
    /// emulator test needs a different APK even with the same ABI.
    pub(crate) fn stamp(self) -> &'static str {
        match self {
            Self::Default => "default",
            Self::Any => "any",
            Self::Dev(DevRoute::Reverse | DevRoute::HostLoopback) => "loopback",
            Self::Dev(route) => route.host(),
        }
    }
}

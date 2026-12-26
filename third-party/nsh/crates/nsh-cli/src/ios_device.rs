//! Physical iPhones and iPads for `nsh run --target ios` and `nsh test
//! --target ios` (#6090): when `--device` names a device paired with this
//! Mac (as `xcrun devicectl list devices` lists it) rather than a
//! simulator, the development host is built for `iphoneos`, signed with a
//! development identity and provisioning profile (`--sign`, `--profile`, as
//! `nsh package --target ios` takes them), installed and launched with
//! `xcrun devicectl`.
//!
//! The device is not this Mac: it reaches the dev server over the local
//! network, at this Mac's LAN address ([`crate::dev::lan_ips`]), so the
//! server listens on every interface for a device. iOS asks once, per app,
//! whether the host may use the local network. Without a LAN address, a
//! device connected by USB reaches it over the cable, at this Mac's end of
//! the device's CoreDevice tunnel ([`dev_server_url`]).
//!
//! The host stays installed on the device afterwards (as the simulator's
//! does); the next run installs over it.

use std::{
    fmt::Write as _,
    net::{Ipv4Addr, Ipv6Addr},
    path::{Path, PathBuf},
    process::Command,
    sync::OnceLock,
};

use anyhow::{Context as _, bail};
use serde::Deserialize;

use crate::{provisioning::Profile, ui};

/// The development identity and provisioning profiles `--sign` and
/// `--profile` name, for a device ([`set_signing`]).
#[derive(Default)]
struct Signing {
    identity: Option<String>,
    profiles: Vec<PathBuf>,
}

static SIGNING: OnceLock<Signing> = OnceLock::new();

/// Records the identity and profiles a device's host is signed with:
/// `nsh run --sign --profile`, `nsh test --sign --profile`.
pub(crate) fn set_signing(identity: Option<String>, profiles: Vec<PathBuf>) {
    let _ = SIGNING.set(Signing { identity, profiles });
}

/// Warns that `--sign` and `--profile` go unused: the host runs in a
/// simulator, which takes an ad hoc signature.
pub(crate) fn warn_unused_signing() {
    if SIGNING
        .get()
        .is_some_and(|s| s.identity.is_some() || !s.profiles.is_empty())
    {
        ui::warn(
            "--sign and --profile sign the host for a physical device; the simulator's is signed ad hoc",
        );
    }
}

/// A device paired with this Mac.
#[derive(Debug, Clone)]
pub(crate) struct Device {
    /// What `devicectl --device` takes: its CoreDevice identifier.
    pub(crate) id: String,
    pub(crate) name: String,
}

#[derive(Deserialize)]
struct List {
    result: ListResult,
}

#[derive(Deserialize)]
struct ListResult {
    #[serde(default)]
    devices: Vec<Listed>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Listed {
    identifier: String,
    #[serde(default)]
    device_properties: DeviceProperties,
    #[serde(default)]
    hardware_properties: HardwareProperties,
    #[serde(default)]
    connection_properties: ConnectionProperties,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct DeviceProperties {
    #[serde(default)]
    name: String,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct HardwareProperties {
    #[serde(default)]
    udid: String,
    #[serde(default)]
    platform: String,
    /// `physical` or `simulated`: newer `devicectl` lists simulators too.
    #[serde(default)]
    reality: String,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct ConnectionProperties {
    #[serde(default)]
    pairing_state: String,
}

/// The paired physical iOS device `wanted` names (its name, UDID or
/// CoreDevice identifier), if `devicectl` lists one; `None` when it lists
/// none by that name, or there is no `devicectl` (Xcode before 15).
pub(crate) fn paired(wanted: &str) -> anyhow::Result<Option<Device>> {
    let Ok(output) = Command::new("xcrun")
        .args([
            "devicectl",
            "list",
            "devices",
            "--quiet",
            "--json-output",
            "-",
        ])
        .output()
    else {
        return Ok(None);
    };
    if !output.status.success() {
        return Ok(None);
    }
    let list: List = serde_json::from_slice(&output.stdout)
        .context("read the devices `xcrun devicectl list devices` lists")?;
    pick(list.result.devices, wanted)
}

/// [`paired`] among the devices `devicectl` listed.
fn pick(devices: Vec<Listed>, wanted: &str) -> anyhow::Result<Option<Device>> {
    let Some(device) = devices.into_iter().find(|d| {
        d.hardware_properties.reality != "simulated"
            && d.hardware_properties.platform == "iOS"
            && (d.identifier == wanted
                || d.hardware_properties.udid == wanted
                || d.device_properties.name == wanted)
    }) else {
        return Ok(None);
    };
    let name = device.device_properties.name;
    if device.connection_properties.pairing_state != "paired" {
        bail!(
            "{name} is not paired with this Mac: connect it, unlock it and trust this computer (Xcode › Window › Devices and Simulators)"
        );
    }
    Ok(Some(Device {
        id: device.identifier,
        name,
    }))
}

/// `xcrun devicectl <args>`: its JSON result (`--json-output -`).
fn devicectl(
    args: &[&str],
    env: &[(String, std::ffi::OsString)],
) -> anyhow::Result<serde_json::Value> {
    let output = Command::new("xcrun")
        .arg("devicectl")
        .args(with_json_output(args))
        .envs(env.iter().map(|(k, v)| (k, v)))
        .output()
        .context("run xcrun devicectl (is Xcode 15 or later installed?)")?;
    let json = serde_json::from_slice::<serde_json::Value>(&output.stdout).unwrap_or_default();
    if !output.status.success() {
        let reason = json
            .pointer("/error/userInfo/NSLocalizedDescription/string")
            .and_then(serde_json::Value::as_str)
            .map(str::to_owned)
            .unwrap_or_else(|| String::from_utf8_lossy(&output.stderr).trim().to_owned());
        bail!("devicectl {} failed: {reason}", args.join(" "));
    }
    Ok(json)
}

/// `args` with devicectl's quiet JSON output on stdout: before the `--`
/// that ends its own options, as what follows goes to the launched app.
fn with_json_output<'a>(args: &[&'a str]) -> Vec<&'a str> {
    let end = args.iter().position(|a| *a == "--").unwrap_or(args.len());
    let mut all = args[..end].to_vec();
    all.extend(["--quiet", "--json-output", "-"]);
    all.extend(&args[end..]);
    all
}

impl Device {
    /// Installs the app bundle `app`.
    pub(crate) fn install(&self, app: &Path) -> anyhow::Result<()> {
        devicectl(
            &[
                "device",
                "install",
                "app",
                "--device",
                &self.id,
                &app.to_string_lossy(),
            ],
            &[],
        )
        .map(drop)
    }

    /// Launches app `id` with `args` (its earlier process terminated) and
    /// the variables `nsh.json` declares (`config`), and answers its
    /// process id.
    pub(crate) fn launch(
        &self,
        id: &str,
        args: &[String],
        config: &crate::package::AppConfig,
    ) -> anyhow::Result<Option<u64>> {
        let mut launch = vec![
            "device",
            "process",
            "launch",
            "--device",
            &self.id,
            "--terminate-existing",
            id,
        ];
        if !args.is_empty() {
            launch.push("--");
            launch.extend(args.iter().map(String::as_str));
        }
        let json = devicectl(&launch, &child_env(config))?;
        Ok(json
            .pointer("/result/process/processIdentifier")
            .and_then(serde_json::Value::as_u64))
    }

    /// Terminates process `pid`, as a run or a test ends.
    pub(crate) fn terminate(&self, pid: u64) {
        let _ = devicectl(
            &[
                "device",
                "process",
                "terminate",
                "--device",
                &self.id,
                "--pid",
                &pid.to_string(),
            ],
            &[],
        );
    }
}

/// The variables `nsh.json` declares in `capabilities.process.env`, named
/// for `devicectl device process launch`, which passes the app its
/// caller's `DEVICECTL_CHILD_<name>` ones, as `simctl` does
/// `SIMCTL_CHILD_<name>` ([`crate::run::simctl_app_env`]).
fn child_env(config: &crate::package::AppConfig) -> Vec<(String, std::ffi::OsString)> {
    crate::run::simctl_app_env(config)
        .into_iter()
        .map(|(name, value)| {
            let name = name.strip_prefix("SIMCTL_CHILD_").unwrap_or(&name);
            (format!("DEVICECTL_CHILD_{name}"), value)
        })
        .collect()
}

/// The URL of the dev server `server`, listening on every interface, as
/// `device` reaches it: at this Mac's LAN address; without one, over the
/// USB cable, at this Mac's end of the device's CoreDevice tunnel, which
/// the server then listens on too (#6639).
pub(crate) fn dev_server_url(
    device: &Device,
    server: &nsh_dev::DevServer,
) -> anyhow::Result<String> {
    let port = server.local_addr().port();
    let lan = crate::dev::lan_ips();
    let tunnel = if lan.is_empty() {
        device.tunnel().and_then(|ip| tunnel_peer(ip, &utun_ips()))
    } else {
        None
    };
    let Some(ip) = server_ip(&lan, tunnel) else {
        bail!(
            "a device reaches the dev server over the local network or a USB cable, and this Mac has no LAN address and no USB tunnel to {}: connect it to the device's Wi-Fi or Ethernet network, or connect the device by USB",
            device.name
        );
    };
    if let std::net::IpAddr::V6(ip) = ip {
        server.listen_also((ip, port).into()).with_context(|| {
            format!("listen on [{ip}]:{port}, the USB tunnel to {}", device.name)
        })?;
        ui::note(format!(
            "this Mac has no LAN address: {} reaches the dev server over USB at [{ip}]:{port}",
            device.name
        ));
    }
    Ok(format!(
        "ws://{}{}",
        std::net::SocketAddr::from((ip, port)),
        nsh_dev::protocol::WS_PATH
    ))
}

/// Where the device reaches the dev server: the first LAN address, else
/// this Mac's end of the USB tunnel.
fn server_ip(lan: &[Ipv4Addr], tunnel: Option<Ipv6Addr>) -> Option<std::net::IpAddr> {
    lan.first()
        .copied()
        .map(Into::into)
        .or(tunnel.map(Into::into))
}

impl Device {
    /// The device's address on its CoreDevice tunnel, while it is
    /// connected by USB (`devicectl device info details`).
    fn tunnel(&self) -> Option<Ipv6Addr> {
        let json = devicectl(&["device", "info", "details", "--device", &self.id], &[]).ok()?;
        wired_tunnel(json.pointer("/result/connectionProperties")?)
    }
}

/// The device's tunnel address in its `connectionProperties`, when the
/// tunnel is up over a cable (`transportType` `wired`, not
/// `localNetwork`).
fn wired_tunnel(properties: &serde_json::Value) -> Option<Ipv6Addr> {
    let field = |name| properties.get(name).and_then(serde_json::Value::as_str);
    if field("transportType")? != "wired" || field("tunnelState")? != "connected" {
        return None;
    }
    field("tunnelIPAddress")?.parse().ok()
}

/// This Mac's end of the tunnel to `device`: its address on a `utun`
/// interface in the device address's /64 (CoreDevice gives the device
/// `…::1` and this Mac `…::2`).
fn tunnel_peer(device: Ipv6Addr, local: &[Ipv6Addr]) -> Option<Ipv6Addr> {
    let prefix = |ip: &Ipv6Addr| u128::from(*ip) >> 64;
    local
        .iter()
        .copied()
        .find(|ip| *ip != device && prefix(ip) == prefix(&device))
}

/// The IPv6 addresses of this Mac's `utun` interfaces, where CoreDevice
/// (and VPNs) put their tunnels.
#[cfg(unix)]
fn utun_ips() -> Vec<Ipv6Addr> {
    let mut ips = Vec::new();
    let mut list: *mut libc::ifaddrs = std::ptr::null_mut();
    // SAFETY: getifaddrs fills a linked list that we walk read-only and free
    // with freeifaddrs.
    unsafe {
        if libc::getifaddrs(&mut list) != 0 {
            return ips;
        }
        let mut cur = list;
        while let Some(ifa) = cur.as_ref() {
            cur = ifa.ifa_next;
            if ifa.ifa_addr.is_null() || i32::from((*ifa.ifa_addr).sa_family) != libc::AF_INET6 {
                continue;
            }
            if !std::ffi::CStr::from_ptr(ifa.ifa_name)
                .to_bytes()
                .starts_with(b"utun")
            {
                continue;
            }
            let addr = &*(ifa.ifa_addr as *const libc::sockaddr_in6);
            ips.push(Ipv6Addr::from(addr.sin6_addr.s6_addr));
        }
        libc::freeifaddrs(list);
    }
    ips
}

/// Devices are run from a Mac.
#[cfg(not(unix))]
fn utun_ips() -> Vec<Ipv6Addr> {
    Vec::new()
}

/// The provisioning profiles `--profile` names, each for iOS.
fn profiles(paths: &[PathBuf]) -> anyhow::Result<Vec<Profile>> {
    paths
        .iter()
        .map(|path| {
            let profile = Profile::read(path)?;
            if !profile.is_ios() {
                bail!("the provisioning profile {} is not for iOS", path.display());
            }
            Ok(profile)
        })
        .collect()
}

/// Creates (or refreshes) `<work>/ios-device/NshDev.app`, the development
/// host `host` (built for `iphoneos`) as the app whose `nsh.json` is
/// `config`, signed with `--sign` under the `--profile` that covers its
/// bundle id. Answers the app and its bundle id.
///
/// The bundle id is the app's (`nsh.json` `"id"`; the host's own for
/// `test`, which runs any app), when a profile covers it; else the one
/// explicit id a single profile is for, so a profile made for one app
/// signs the host as that app.
pub(crate) fn package(
    work: &Path,
    host: &Path,
    config: &crate::package::AppConfig,
) -> anyhow::Result<(PathBuf, String)> {
    let signing = SIGNING.get_or_init(Signing::default);
    let (Some(identity), false) = (signing.identity.as_deref(), signing.profiles.is_empty()) else {
        bail!(
            "a physical device runs the development host signed for it: pass --sign <identity> (\"Apple Development: …\") and --profile <file.mobileprovision> (a development profile listing the device), as nsh package --target ios takes them"
        );
    };
    let profiles = profiles(&signing.profiles)?;
    let wanted = crate::run::dev_host_id(config.id.as_deref());
    let id = bundle_id(&profiles, wanted);
    let meta = crate::module_meta::for_dev_host(
        crate::runtime::Platform::IphoneOs
            .triple()
            .expect("iphoneos has a triple"),
        crate::module_meta::Platform::Ios,
    );
    let mut keys = crate::package::ios_toolchain_info()?;
    keys.insert(
        "CFBundleSupportedPlatforms".to_owned(),
        plist::Value::Array(vec!["iPhoneOS".into()]),
    );
    // The dev server is on this Mac, across the local network.
    keys.insert(
        "NSLocalNetworkUsageDescription".to_owned(),
        "Connect to the nsh dev server on your Mac.".into(),
    );
    let dir = work.join("ios-device");
    // Another identity or profile signs the host again, as a changed binary
    // does: `package_ios_with` signs a bundle without a signature.
    let stamp = signing_stamp(identity, &signing.profiles);
    let stamp_file = dir.join("NshDev.signing");
    if std::fs::read_to_string(&stamp_file).ok().as_deref() != Some(stamp.as_str()) {
        let _ = std::fs::remove_dir_all(
            dir.join(format!("{}.app", crate::run::APP_NAME))
                .join("_CodeSignature"),
        );
    }
    let assets = crate::build::crate_assets_for(nsh_core::platform::Os::Ios);
    let app = crate::run::package_ios_with(
        work,
        "ios-device",
        host,
        config,
        &id,
        &meta,
        false,
        &keys,
        &assets,
        |app, extensions, _| {
            let step = ui::Step::start("signing the development host for the device");
            crate::app_extensions::sign_device(extensions, identity, &profiles, &dir)?;
            let profile = Profile::choose(&profiles, &id, false)?;
            std::fs::copy(&profile.path, app.join("embedded.mobileprovision"))
                .with_context(|| format!("copy {}", profile.path.display()))?;
            let requested = config.ios.entitlements(crate::apple::ApplePlatform::Ios)?;
            let entitlements = profile.entitlements(&id, requested, "ios.entitlements")?;
            // Beside the file `package_ios_with` compares the app's own
            // entitlements with, so an unchanged host is not signed again.
            let signed = dir.join("NshDev.device.entitlements");
            entitlements.to_file_xml(&signed)?;
            crate::package::codesign(app, identity, Some(&signed))?;
            step.finish();
            Ok(())
        },
    )?;
    std::fs::write(&stamp_file, stamp)
        .with_context(|| format!("write {}", stamp_file.display()))?;
    Ok((app, id))
}

/// What the host was signed with: the identity and each profile's path and
/// modification time.
fn signing_stamp(identity: &str, profiles: &[PathBuf]) -> String {
    let mut stamp = identity.to_owned();
    for path in profiles {
        let modified = std::fs::metadata(path)
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map_or(0, |d| d.as_nanos());
        let _ = write!(stamp, "\n{}\t{modified}", path.display());
    }
    stamp
}

/// The bundle id the host is signed as: `wanted` when a profile covers it,
/// else the explicit id of the only profile (the error [`Profile::choose`]
/// gives otherwise says which ids the profiles are for).
fn bundle_id(profiles: &[Profile], wanted: &str) -> String {
    match profiles {
        [profile] if !profile.allows(wanted) => profile
            .explicit_id()
            .map_or_else(|| wanted.to_owned(), str::to_owned),
        _ => wanted.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn listed(json: serde_json::Value) -> Vec<Listed> {
        serde_json::from_value::<List>(json).unwrap().result.devices
    }

    fn devices() -> Vec<Listed> {
        listed(serde_json::json!({ "result": { "devices": [
            {
                "identifier": "SIM-UDID",
                "deviceProperties": { "name": "iPad mini" },
                "hardwareProperties": { "udid": "SIM-UDID", "platform": "iOS", "reality": "simulated" },
                "connectionProperties": { "pairingState": "paired" }
            },
            {
                "identifier": "4C1E-CORE",
                "deviceProperties": { "name": "iPad mini" },
                "hardwareProperties": { "udid": "00008112-0001", "platform": "iOS", "reality": "physical" },
                "connectionProperties": { "pairingState": "paired" }
            },
            {
                "identifier": "WATCH",
                "deviceProperties": { "name": "Watch" },
                "hardwareProperties": { "udid": "W", "platform": "watchOS", "reality": "physical" },
                "connectionProperties": { "pairingState": "paired" }
            },
            {
                "identifier": "NEW",
                "deviceProperties": { "name": "iPhone" },
                "hardwareProperties": { "udid": "N", "platform": "iOS", "reality": "physical" },
                "connectionProperties": { "pairingState": "unpaired" }
            }
        ] } }))
    }

    #[test]
    fn a_paired_device_is_found_by_its_name_udid_or_identifier() {
        for wanted in ["iPad mini", "00008112-0001", "4C1E-CORE"] {
            let device = pick(devices(), wanted).unwrap().unwrap();
            assert_eq!(device.id, "4C1E-CORE");
            assert_eq!(device.name, "iPad mini");
        }
    }

    #[test]
    fn simulators_and_other_platforms_are_not_devices() {
        assert!(pick(devices(), "SIM-UDID").unwrap().is_none());
        assert!(pick(devices(), "Watch").unwrap().is_none());
        assert!(pick(devices(), "nothing").unwrap().is_none());
    }

    #[test]
    fn an_unpaired_device_says_how_to_pair_it() {
        let err = pick(devices(), "iPhone").unwrap_err().to_string();
        assert!(err.contains("not paired"), "{err}");
    }

    #[test]
    fn the_json_output_is_devicectls_not_the_apps() {
        assert_eq!(
            with_json_output(&[
                "device",
                "process",
                "launch",
                "id",
                "--",
                "--dev-server",
                "ws://x"
            ]),
            [
                "device",
                "process",
                "launch",
                "id",
                "--quiet",
                "--json-output",
                "-",
                "--",
                "--dev-server",
                "ws://x"
            ]
        );
        assert_eq!(
            with_json_output(&["list", "devices"]),
            ["list", "devices", "--quiet", "--json-output", "-"]
        );
    }

    #[test]
    fn the_host_is_signed_as_the_id_a_profile_covers() {
        let wildcard = [Profile::for_app_id("TEAMID.*")];
        assert_eq!(
            bundle_id(&wildcard, "com.longbridge.nsh.host"),
            "com.longbridge.nsh.host"
        );
        // A profile made for one app signs the shared test host as that app.
        let one = [Profile::for_app_id("TEAMID.com.example.app")];
        assert_eq!(
            bundle_id(&one, "com.longbridge.nsh.host"),
            "com.example.app"
        );
        assert_eq!(bundle_id(&one, "com.example.app"), "com.example.app");
        // With several, `Profile::choose` says which ids they are for.
        let two = [
            Profile::for_app_id("TEAMID.com.example.app"),
            Profile::for_app_id("TEAMID.com.example.other"),
        ];
        assert_eq!(
            bundle_id(&two, "com.longbridge.nsh.host"),
            "com.longbridge.nsh.host"
        );
    }

    #[test]
    fn a_lan_address_is_preferred_to_the_usb_tunnel() {
        let lan = [Ipv4Addr::new(192, 168, 1, 20)];
        let tunnel: Ipv6Addr = "fdda:5892:dbbc::2".parse().unwrap();
        assert_eq!(server_ip(&lan, Some(tunnel)), Some(lan[0].into()));
        assert_eq!(server_ip(&[], Some(tunnel)), Some(tunnel.into()));
        assert_eq!(server_ip(&[], None), None);
    }

    #[test]
    fn a_wired_connected_tunnel_is_used() {
        let properties = |transport, state| {
            serde_json::json!({
                "transportType": transport,
                "tunnelState": state,
                "tunnelIPAddress": "fdda:5892:dbbc::1"
            })
        };
        assert_eq!(
            wired_tunnel(&properties("wired", "connected")),
            Some("fdda:5892:dbbc::1".parse().unwrap())
        );
        // Over Wi-Fi the device is on the LAN; a tunnel that is down
        // carries nothing.
        assert_eq!(wired_tunnel(&properties("localNetwork", "connected")), None);
        assert_eq!(wired_tunnel(&properties("wired", "disconnected")), None);
        assert_eq!(
            wired_tunnel(&serde_json::json!({ "transportType": "wired" })),
            None
        );
        assert_eq!(
            wired_tunnel(&serde_json::json!({
                "transportType": "wired",
                "tunnelState": "connected",
                "tunnelIPAddress": "not an address"
            })),
            None
        );
    }

    #[test]
    fn this_macs_end_of_the_tunnel_shares_the_devices_prefix() {
        let device: Ipv6Addr = "fdda:5892:dbbc::1".parse().unwrap();
        let local: Vec<Ipv6Addr> = [
            "fe80::1",
            "fd00:1234::2",
            "fdda:5892:dbbc::1",
            "fdda:5892:dbbc::2",
        ]
        .iter()
        .map(|ip| ip.parse().unwrap())
        .collect();
        assert_eq!(
            tunnel_peer(device, &local),
            Some("fdda:5892:dbbc::2".parse().unwrap())
        );
        assert_eq!(tunnel_peer(device, &local[..3]), None);
    }

    #[test]
    fn variables_are_passed_as_devicectl_takes_them() {
        let config: crate::package::AppConfig = serde_json::from_value(serde_json::json!({
            "capabilities": { "process": { "env": ["CARGO_PKG_NAME"] } }
        }))
        .unwrap();
        let env = child_env(&config);
        if std::env::var_os("CARGO_PKG_NAME").is_some() {
            assert_eq!(env.len(), 1);
            assert_eq!(env[0].0, "DEVICECTL_CHILD_CARGO_PKG_NAME");
        }
    }
}

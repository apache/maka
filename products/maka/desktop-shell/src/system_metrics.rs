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

//! Stateless, pull-only, read-only system metrics snapshot primitive.
//!
//! Sampling always executes off the UI main thread (blocking worker pool) and
//! returns raw numeric fields with zero timers, zero retained history, and zero
//! formatted display text.

use nsh_engine::{HostCall, HostChannel, JsonValue};
#[cfg(any(target_os = "macos", test))]
use serde::Serialize;

#[cfg(any(target_os = "macos", test))]
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct CpuMetrics {
    pub(crate) user: u64,
    pub(crate) system: u64,
    pub(crate) idle: u64,
    pub(crate) nice: u64,
    pub(crate) tick_wrap_bits: u8,
}

#[cfg(any(target_os = "macos", test))]
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct MemoryMetrics {
    pub(crate) total_bytes: u64,
    pub(crate) used_bytes: u64,
    pub(crate) active_bytes: u64,
    pub(crate) internal_bytes: u64,
    pub(crate) purgeable_bytes: u64,
    pub(crate) wired_bytes: u64,
    pub(crate) compressed_bytes: u64,
    pub(crate) page_size_bytes: u64,
}

#[cfg(any(target_os = "macos", test))]
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct DiskMetrics {
    pub(crate) mount_path: String,
    pub(crate) total_bytes: u64,
    pub(crate) available_bytes: u64,
    pub(crate) used_bytes: u64,
}

#[cfg(any(target_os = "macos", test))]
#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) enum PowerSource {
    Ac,
    Battery,
    Unknown,
}

#[cfg(any(target_os = "macos", test))]
#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct BatteryMetrics {
    pub(crate) percent: f64,
    pub(crate) current_capacity: i64,
    pub(crate) max_capacity: i64,
    pub(crate) is_charging: bool,
    pub(crate) is_charged: bool,
    pub(crate) power_source: PowerSource,
    pub(crate) time_to_empty_minutes: Option<i64>,
    pub(crate) time_to_full_minutes: Option<i64>,
}

#[cfg(any(target_os = "macos", test))]
#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SystemMetricsSnapshot {
    pub(crate) supported: bool,
    pub(crate) platform: &'static str,
    pub(crate) cpu: Option<CpuMetrics>,
    pub(crate) memory: Option<MemoryMetrics>,
    pub(crate) disk: Option<DiskMetrics>,
    pub(crate) battery: Option<BatteryMetrics>,
}

#[cfg(any(not(target_os = "macos"), test))]
pub(crate) fn unsupported_snapshot_json(platform: &'static str) -> JsonValue {
    serde_json::json!({
        "supported": false,
        "platform": platform,
        "cpu": null,
        "memory": null,
        "disk": null,
        "battery": null,
    })
}

/// Registers `systemMetrics.snapshot` on `host`.
pub(crate) fn register(host: &HostChannel, runtime: Option<tokio::runtime::Handle>) {
    host.handle("systemMetrics.snapshot", move |call| {
        handle_snapshot(call, runtime.as_ref());
    });
}

fn handle_snapshot(call: HostCall, runtime: Option<&tokio::runtime::Handle>) {
    #[cfg(target_os = "macos")]
    {
        if let Some(handle) = runtime
            .cloned()
            .or_else(|| tokio::runtime::Handle::try_current().ok())
        {
            handle.spawn_blocking(move || {
                let snapshot = collect_snapshot();
                call.resolve(serde_json::to_value(snapshot).unwrap_or(JsonValue::Null));
            });
        } else {
            call.reject("systemMetrics.snapshot requires an active async runtime");
        }
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = runtime;
        call.resolve(unsupported_snapshot_json(std::env::consts::OS));
    }
}

#[cfg(target_os = "macos")]
pub(crate) fn collect_snapshot() -> SystemMetricsSnapshot {
    // Wrap in an autoreleasepool because this runs on background worker threads
    // without an AppKit run loop draining autoreleased Objective-C objects.
    nsh_platform_macos::objc2::rc::autoreleasepool(|_| SystemMetricsSnapshot {
        supported: true,
        platform: "macos",
        cpu: macos::sample_cpu(),
        memory: macos::sample_memory(),
        disk: macos::sample_disk(),
        battery: macos::sample_battery(),
    })
}

/// Computes memory metrics aligned with macOS Activity Monitor:
/// `used_bytes = (internal_pages - purgeable_pages) * page_size + wired_bytes + compressed_bytes`.
#[cfg(any(target_os = "macos", test))]
fn compute_memory_metrics(
    total_bytes: u64,
    active_pages: u64,
    internal_pages: u64,
    purgeable_pages: u64,
    wired_pages: u64,
    compressed_pages: u64,
    page_size_bytes: u64,
) -> MemoryMetrics {
    let active_bytes = active_pages.saturating_mul(page_size_bytes);
    let internal_bytes = internal_pages.saturating_mul(page_size_bytes);
    let purgeable_bytes = purgeable_pages.saturating_mul(page_size_bytes);
    let app_bytes = internal_pages
        .saturating_sub(purgeable_pages)
        .saturating_mul(page_size_bytes);
    let wired_bytes = wired_pages.saturating_mul(page_size_bytes);
    let compressed_bytes = compressed_pages.saturating_mul(page_size_bytes);
    let used_bytes = app_bytes
        .saturating_add(wired_bytes)
        .saturating_add(compressed_bytes)
        .min(total_bytes);
    MemoryMetrics {
        total_bytes,
        used_bytes,
        active_bytes,
        internal_bytes,
        purgeable_bytes,
        wired_bytes,
        compressed_bytes,
        page_size_bytes,
    }
}

#[cfg(any(target_os = "macos", test))]
fn compute_battery_percent(current: i64, max: i64) -> f64 {
    if max <= 0 {
        return 0.0;
    }
    ((current as f64) * 100.0 / (max as f64)).clamp(0.0, 100.0)
}

/// Filters IOKit time-remaining estimates by active battery state so plugged-in
/// or full states never leak stale `0`-minute placeholders from IOKit.
#[cfg(any(target_os = "macos", test))]
fn normalize_battery_times(
    power_source: PowerSource,
    is_charging: bool,
    is_charged: bool,
    raw_time_to_empty: Option<i64>,
    raw_time_to_full: Option<i64>,
) -> (Option<i64>, Option<i64>) {
    let discharging = power_source == PowerSource::Battery && !is_charging;
    let charging = is_charging && !is_charged;
    let time_to_empty_minutes = if discharging {
        raw_time_to_empty.filter(|&minutes| minutes >= 0)
    } else {
        None
    };
    let time_to_full_minutes = if charging {
        raw_time_to_full.filter(|&minutes| minutes >= 0)
    } else {
        None
    };
    (time_to_empty_minutes, time_to_full_minutes)
}

#[cfg(target_os = "macos")]
mod macos {
    use super::{
        BatteryMetrics, CpuMetrics, DiskMetrics, MemoryMetrics, PowerSource,
        compute_battery_percent, compute_memory_metrics, normalize_battery_times,
    };
    use objc2_core_foundation::{CFBoolean, CFDictionary, CFNumber, CFString, CFType};
    use objc2_foundation::{
        NSArray, NSNumber, NSString, NSURL, NSURLVolumeAvailableCapacityForImportantUsageKey,
        NSURLVolumeAvailableCapacityKey, NSURLVolumeTotalCapacityKey,
    };
    use objc2_io_kit::{
        IOPSCopyPowerSourcesInfo, IOPSCopyPowerSourcesList, IOPSGetPowerSourceDescription,
        kIOPSACPowerValue, kIOPSBatteryPowerValue, kIOPSCurrentCapacityKey,
        kIOPSInternalBatteryType, kIOPSIsChargedKey, kIOPSIsChargingKey, kIOPSIsPresentKey,
        kIOPSMaxCapacityKey, kIOPSPowerSourceStateKey, kIOPSTimeToEmptyKey,
        kIOPSTimeToFullChargeKey, kIOPSTypeKey,
    };
    use std::{
        ffi::{CStr, c_void},
        mem::{MaybeUninit, size_of},
        ptr,
    };

    unsafe extern "C" {
        static vm_kernel_page_size: libc::vm_size_t;
        fn mach_port_deallocate(
            task: libc::mach_port_t,
            name: libc::mach_port_t,
        ) -> libc::kern_return_t;
    }

    struct MachHostPort(libc::mach_port_t);

    impl MachHostPort {
        #[allow(deprecated)] // Uses libc directly to avoid adding a mach2 crate dependency.
        fn acquire() -> Option<Self> {
            // SAFETY: `mach_host_self` returns a send right to the host port.
            let port = unsafe { libc::mach_host_self() };
            (port != 0).then_some(Self(port))
        }
    }

    impl Drop for MachHostPort {
        #[allow(deprecated)] // Uses libc directly to avoid adding a mach2 crate dependency.
        fn drop(&mut self) {
            // SAFETY: deallocate the host send right acquired in `Self::acquire`.
            unsafe {
                let _ = mach_port_deallocate(libc::mach_task_self(), self.0);
            }
        }
    }

    pub(super) fn sample_cpu() -> Option<CpuMetrics> {
        let host = MachHostPort::acquire()?;
        let mut info = MaybeUninit::<libc::host_cpu_load_info_data_t>::zeroed();
        let mut count = libc::HOST_CPU_LOAD_INFO_COUNT;
        // SAFETY: `info` points to writable `host_cpu_load_info_data_t` sized by `count`.
        let status = unsafe {
            libc::host_statistics(
                host.0,
                libc::HOST_CPU_LOAD_INFO,
                info.as_mut_ptr().cast::<libc::integer_t>(),
                &mut count,
            )
        };
        if status != libc::KERN_SUCCESS || count < libc::HOST_CPU_LOAD_INFO_COUNT {
            return None;
        }
        // SAFETY: `host_statistics` succeeded and populated all `HOST_CPU_LOAD_INFO_COUNT` ints.
        let info = unsafe { info.assume_init() };
        Some(CpuMetrics {
            user: u64::from(info.cpu_ticks[libc::CPU_STATE_USER as usize]),
            system: u64::from(info.cpu_ticks[libc::CPU_STATE_SYSTEM as usize]),
            idle: u64::from(info.cpu_ticks[libc::CPU_STATE_IDLE as usize]),
            nice: u64::from(info.cpu_ticks[libc::CPU_STATE_NICE as usize]),
            tick_wrap_bits: 32,
        })
    }

    pub(super) fn sample_memory() -> Option<MemoryMetrics> {
        let total_bytes = read_hw_memsize()?;
        let host = MachHostPort::acquire()?;
        let mut vm = MaybeUninit::<libc::vm_statistics64_data_t>::zeroed();
        let mut count = libc::HOST_VM_INFO64_COUNT;
        // SAFETY: `vm` points to writable `vm_statistics64_data_t` sized by `count`.
        let status = unsafe {
            libc::host_statistics64(
                host.0,
                libc::HOST_VM_INFO64,
                vm.as_mut_ptr().cast::<libc::integer_t>(),
                &mut count,
            )
        };
        // Darwin `host_statistics64` is versioned (`HOST_VM_INFO64_REV*_COUNT`), so
        // the kernel may populate fewer words than the newest `libc::HOST_VM_INFO64_COUNT`.
        // Verify the returned count covers every field we read (`active_count`,
        // `wire_count`, `purgeable_count`, `compressor_page_count`, and
        // `internal_page_count`); `vm` was zeroed above so `assume_init` is sound.
        let min_bytes = [
            std::mem::offset_of!(libc::vm_statistics64_data_t, active_count)
                + size_of::<libc::natural_t>(),
            std::mem::offset_of!(libc::vm_statistics64_data_t, wire_count)
                + size_of::<libc::natural_t>(),
            std::mem::offset_of!(libc::vm_statistics64_data_t, purgeable_count)
                + size_of::<libc::natural_t>(),
            std::mem::offset_of!(libc::vm_statistics64_data_t, compressor_page_count)
                + size_of::<libc::natural_t>(),
            std::mem::offset_of!(libc::vm_statistics64_data_t, internal_page_count)
                + size_of::<libc::natural_t>(),
        ]
        .into_iter()
        .max()
        .unwrap_or(0);
        let min_count =
            min_bytes.div_ceil(size_of::<libc::integer_t>()) as libc::mach_msg_type_number_t;
        if status != libc::KERN_SUCCESS || count < min_count {
            return None;
        }
        // SAFETY: `vm` was zero-initialized and `host_statistics64` populated through all read fields.
        let vm = unsafe { vm.assume_init() };
        // SAFETY: `vm_kernel_page_size` is an immutable Darwin libSystem global.
        let page_size_bytes = unsafe { vm_kernel_page_size } as u64;
        if page_size_bytes == 0 {
            return None;
        }
        Some(compute_memory_metrics(
            total_bytes,
            u64::from(vm.active_count),
            u64::from(vm.internal_page_count),
            u64::from(vm.purgeable_count),
            u64::from(vm.wire_count),
            u64::from(vm.compressor_page_count),
            page_size_bytes,
        ))
    }

    fn read_hw_memsize() -> Option<u64> {
        let mut mib = [libc::CTL_HW, libc::HW_MEMSIZE];
        let mut memsize: u64 = 0;
        let mut len = size_of::<u64>();
        // SAFETY: `mib` has 2 elements and `memsize` points to `len` writable bytes.
        let rc = unsafe {
            libc::sysctl(
                mib.as_mut_ptr(),
                mib.len() as libc::c_uint,
                (&mut memsize as *mut u64).cast::<c_void>(),
                &mut len,
                ptr::null_mut(),
                0,
            )
        };
        (rc == 0 && len == size_of::<u64>() && memsize > 0).then_some(memsize)
    }

    pub(super) fn sample_disk() -> Option<DiskMetrics> {
        for mount_path in ["/System/Volumes/Data", "/"] {
            if let Some(metrics) = sample_disk_path(mount_path) {
                return Some(metrics);
            }
        }
        None
    }

    fn sample_disk_path(mount_path: &str) -> Option<DiskMetrics> {
        let url = NSURL::fileURLWithPath(&NSString::from_str(mount_path));
        // SAFETY: extern Foundation NSURLResourceKey statics.
        let (total_key, important_key, available_key) = unsafe {
            (
                NSURLVolumeTotalCapacityKey,
                NSURLVolumeAvailableCapacityForImportantUsageKey,
                NSURLVolumeAvailableCapacityKey,
            )
        };
        let keys = NSArray::from_slice(&[total_key, important_key, available_key]);
        let values = url.resourceValuesForKeys_error(&keys).ok()?;
        let total_bytes = values.objectForKey(total_key).and_then(|obj| {
            obj.downcast_ref::<NSNumber>()
                .map(NSNumber::unsignedLongLongValue)
        })?;
        let available_bytes = values
            .objectForKey(important_key)
            .and_then(|obj| {
                obj.downcast_ref::<NSNumber>()
                    .map(|n| n.longLongValue().max(0) as u64)
            })
            .or_else(|| {
                values.objectForKey(available_key).and_then(|obj| {
                    obj.downcast_ref::<NSNumber>()
                        .map(NSNumber::unsignedLongLongValue)
                })
            })?
            .min(total_bytes);
        Some(DiskMetrics {
            mount_path: mount_path.to_owned(),
            total_bytes,
            available_bytes,
            used_bytes: total_bytes.saturating_sub(available_bytes),
        })
    }

    pub(super) fn sample_battery() -> Option<BatteryMetrics> {
        let info = IOPSCopyPowerSourcesInfo()?;
        // SAFETY: `info` is the opaque snapshot returned by `IOPSCopyPowerSourcesInfo`.
        let list = unsafe { IOPSCopyPowerSourcesList(Some(&info)) }?;
        let count = list.count();
        for idx in 0..count {
            // SAFETY: `idx` is within `0..count`.
            let raw_ps = unsafe { list.value_at_index(idx) };
            if raw_ps.is_null() {
                continue;
            }
            // SAFETY: `list` contains valid `CFType` handles for the lifetime of `list` and `info`.
            let ps_ref = unsafe { &*raw_ps.cast::<CFType>() };
            // SAFETY: `info` and `ps_ref` come from the matching IOPS snapshot/list.
            let Some(desc) = (unsafe { IOPSGetPowerSourceDescription(Some(&info), Some(ps_ref)) })
            else {
                continue;
            };
            let Some(source_type) = dict_string(&desc, kIOPSTypeKey) else {
                continue;
            };
            if source_type != cstr_str(kIOPSInternalBatteryType) {
                continue;
            }
            if dict_bool(&desc, kIOPSIsPresentKey) == Some(false) {
                continue;
            }
            let Some(current_capacity) = dict_i64(&desc, kIOPSCurrentCapacityKey) else {
                continue;
            };
            let Some(max_capacity) = dict_i64(&desc, kIOPSMaxCapacityKey) else {
                continue;
            };
            if max_capacity <= 0 {
                continue;
            }
            let is_charging = dict_bool(&desc, kIOPSIsChargingKey).unwrap_or(false);
            let is_charged = dict_bool(&desc, kIOPSIsChargedKey).unwrap_or(false);
            let power_source = match dict_string(&desc, kIOPSPowerSourceStateKey).as_deref() {
                Some(state) if state == cstr_str(kIOPSACPowerValue) => PowerSource::Ac,
                Some(state) if state == cstr_str(kIOPSBatteryPowerValue) => PowerSource::Battery,
                _ => PowerSource::Unknown,
            };
            let (time_to_empty_minutes, time_to_full_minutes) = normalize_battery_times(
                power_source,
                is_charging,
                is_charged,
                dict_i64(&desc, kIOPSTimeToEmptyKey),
                dict_i64(&desc, kIOPSTimeToFullChargeKey),
            );
            return Some(BatteryMetrics {
                percent: compute_battery_percent(current_capacity, max_capacity),
                current_capacity,
                max_capacity,
                is_charging,
                is_charged,
                power_source,
                time_to_empty_minutes,
                time_to_full_minutes,
            });
        }
        None
    }

    fn cstr_str(cstr: &CStr) -> &str {
        cstr.to_str().unwrap_or_default()
    }

    fn dict_value<'a>(dict: &'a CFDictionary, key: &CStr) -> Option<&'a CFType> {
        let cf_key = CFString::from_str(cstr_str(key));
        // SAFETY: `cf_key` is a valid CFString pointer for lookup in this CFDictionary.
        let raw = unsafe { dict.value(ptr::from_ref::<CFString>(&*cf_key).cast::<c_void>()) };
        if raw.is_null() {
            return None;
        }
        // SAFETY: returned value pointer is a valid CFType borrowed from `dict`.
        Some(unsafe { &*raw.cast::<CFType>() })
    }

    fn dict_string(dict: &CFDictionary, key: &CStr) -> Option<String> {
        dict_value(dict, key)?
            .downcast_ref::<CFString>()
            .map(ToString::to_string)
    }

    fn dict_i64(dict: &CFDictionary, key: &CStr) -> Option<i64> {
        dict_value(dict, key)?
            .downcast_ref::<CFNumber>()
            .and_then(CFNumber::as_i64)
    }

    fn dict_bool(dict: &CFDictionary, key: &CStr) -> Option<bool> {
        dict_value(dict, key)?
            .downcast_ref::<CFBoolean>()
            .map(CFBoolean::as_bool)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unsupported_snapshot_serializes_expected_shape() {
        let value = unsupported_snapshot_json("linux");
        assert_eq!(
            value,
            serde_json::json!({
                "supported": false,
                "platform": "linux",
                "cpu": null,
                "memory": null,
                "disk": null,
                "battery": null,
            })
        );
    }

    #[test]
    fn memory_metrics_follow_activity_monitor_formula_and_clamp_safely() {
        // Activity Monitor formula: (internal - purgeable) + wired + compressed.
        // active_pages includes file-backed cache and must not inflate used_bytes.
        let mem = compute_memory_metrics(64 * 1024, 10, 5, 2, 3, 1, 4096);
        assert_eq!(mem.active_bytes, 40_960);
        assert_eq!(mem.internal_bytes, 20_480);
        assert_eq!(mem.purgeable_bytes, 8_192);
        assert_eq!(mem.wired_bytes, 12_288);
        assert_eq!(mem.compressed_bytes, 4_096);
        assert_eq!(mem.used_bytes, (5 - 2 + 3 + 1) * 4096);

        // purgeable > internal saturates app memory at 0 instead of underflowing.
        let saturated = compute_memory_metrics(64 * 1024, 4, 1, 5, 2, 1, 4096);
        assert_eq!(saturated.used_bytes, (2 + 1) * 4096);

        // Total clamp prevents used_bytes from exceeding physical RAM.
        let clamped = compute_memory_metrics(16 * 1024, 10, 5, 0, 3, 2, 4096);
        assert_eq!(clamped.used_bytes, 16 * 1024);

        assert_eq!(compute_battery_percent(50, 100), 50.0);
        assert_eq!(compute_battery_percent(120, 100), 100.0);
        assert_eq!(compute_battery_percent(-5, 100), 0.0);
        assert_eq!(compute_battery_percent(10, 0), 0.0);
    }

    #[test]
    fn battery_power_source_and_time_filtering_across_three_states() {
        assert_eq!(serde_json::to_value(PowerSource::Ac).unwrap(), "ac");
        assert_eq!(
            serde_json::to_value(PowerSource::Battery).unwrap(),
            "battery"
        );
        assert_eq!(
            serde_json::to_value(PowerSource::Unknown).unwrap(),
            "unknown"
        );

        // 1. Discharging on battery: only timeToEmptyMinutes is returned.
        assert_eq!(
            normalize_battery_times(PowerSource::Battery, false, false, Some(185), Some(0)),
            (Some(185), None)
        );
        assert_eq!(
            normalize_battery_times(PowerSource::Battery, false, false, Some(-1), Some(30)),
            (None, None)
        );

        // 2. Charging on AC: only timeToFullMinutes is returned; IOKit 0-min empty placeholder is dropped.
        assert_eq!(
            normalize_battery_times(PowerSource::Ac, true, false, Some(0), Some(42)),
            (None, Some(42))
        );
        assert_eq!(
            normalize_battery_times(PowerSource::Ac, true, false, Some(0), Some(-1)),
            (None, None)
        );

        // 3. Plugged-in full or holding charge on AC: both time estimates are None.
        assert_eq!(
            normalize_battery_times(PowerSource::Ac, false, true, Some(0), Some(0)),
            (None, None)
        );
        assert_eq!(
            normalize_battery_times(PowerSource::Ac, true, true, Some(0), Some(0)),
            (None, None)
        );
        assert_eq!(
            normalize_battery_times(PowerSource::Ac, false, false, Some(0), Some(0)),
            (None, None)
        );
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn macos_background_snapshots_succeed_and_do_not_leak_across_20_runs() {
        for iteration in 0..20 {
            let snap = tokio::task::spawn_blocking(collect_snapshot)
                .await
                .expect("blocking snapshot task panicked");
            assert!(snap.supported, "iteration {iteration}: must be supported");
            assert_eq!(snap.platform, "macos");

            let cpu = snap.cpu.as_ref().expect("cpu metrics missing");
            assert_eq!(cpu.tick_wrap_bits, 32);
            assert!(
                cpu.user + cpu.system + cpu.idle + cpu.nice > 0,
                "iteration {iteration}: expected non-zero cumulative CPU ticks"
            );

            let mem = snap.memory.as_ref().expect("memory metrics missing");
            assert!(mem.total_bytes > 0);
            assert!(mem.page_size_bytes >= 4096);
            assert!(mem.used_bytes <= mem.total_bytes);
            let expected_used = mem
                .internal_bytes
                .saturating_sub(mem.purgeable_bytes)
                .saturating_add(mem.wired_bytes)
                .saturating_add(mem.compressed_bytes)
                .min(mem.total_bytes);
            assert_eq!(mem.used_bytes, expected_used);

            let disk = snap.disk.as_ref().expect("disk metrics missing");
            assert!(
                disk.mount_path == "/System/Volumes/Data" || disk.mount_path == "/",
                "unexpected mount path: {}",
                disk.mount_path
            );
            assert!(disk.total_bytes > 0);
            assert!(disk.available_bytes <= disk.total_bytes);
            assert_eq!(disk.used_bytes, disk.total_bytes - disk.available_bytes);

            if let Some(battery) = snap.battery.as_ref() {
                assert!((0.0..=100.0).contains(&battery.percent));
                assert!(battery.max_capacity > 0);
                assert!(matches!(
                    battery.power_source,
                    PowerSource::Ac | PowerSource::Battery | PowerSource::Unknown
                ));
                if battery.power_source != PowerSource::Battery || battery.is_charging {
                    assert_eq!(
                        battery.time_to_empty_minutes, None,
                        "timeToEmptyMinutes must be None when not discharging"
                    );
                }
                if !battery.is_charging || battery.is_charged {
                    assert_eq!(
                        battery.time_to_full_minutes, None,
                        "timeToFullMinutes must be None when not actively charging"
                    );
                }
            }
        }
    }
}

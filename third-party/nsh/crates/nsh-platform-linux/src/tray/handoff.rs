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

//! Pure handoff state machine for Linux StatusNotifierItem D-Bus bindings.
//!
//! Keeps at most one accepted binding (bound to its real watcher `name_owner`
//! and the `ItemIsMenu` value that host actually published) and at most one
//! pending binding (for initial registration or an `ItemIsMenu` refresh).

pub(crate) type BindingId = u64;
pub(crate) type AttemptId = u64;

pub(crate) fn service_name(pid: u32, generation: u64) -> String {
    format!("org.kde.StatusNotifierItem-{pid}-{generation}")
}

struct Accepted<T> {
    id: BindingId,
    binding: T,
    watcher_owner: String,
    published_item_is_menu: bool,
}

struct Pending<T> {
    id: BindingId,
    binding: T,
    item_is_menu: bool,
    in_flight: Option<InFlight>,
}

struct InFlight {
    attempt: AttemptId,
    watcher_owner: String,
}

/// Side effects for the D-Bus layer to carry out outside the `TRAY` borrow.
pub(crate) struct Transition<T> {
    /// Bindings whose bus names/connections should be retired now.
    pub(crate) retired: Vec<T>,
    /// Whether the tray just became unreachable, so `on_tray_lost` must fire.
    pub(crate) lost: bool,
}

impl<T> Transition<T> {
    fn none() -> Self {
        Self {
            retired: Vec::new(),
            lost: false,
        }
    }
}

/// Result of reconciling the desired `ItemIsMenu` mode against live bindings.
pub(crate) enum Reconcile<T> {
    /// No fresh D-Bus identity is needed (a superseded pending refresh whose
    /// target reverted to the already-accepted mode may be returned to retire).
    UpToDate { retired: Option<T> },
    /// A fresh D-Bus identity must be bound so hosts that cache `ItemIsMenu`
    /// on proxy creation (such as Waybar 0.11.0) recreate their proxy.
    NeedsRebind,
}

/// Owns the tray's accepted and/or pending D-Bus bindings.
///
/// Invariant: a live `Handoff` always holds at least one binding
/// (`accepted.is_some() || pending.is_some()`).
pub(crate) struct Handoff<T> {
    accepted: Option<Accepted<T>>,
    pending: Option<Pending<T>>,
}

impl<T> Handoff<T> {
    pub(crate) fn new(id: BindingId, binding: T, item_is_menu: bool) -> Self {
        Self {
            accepted: None,
            pending: Some(Pending {
                id,
                binding,
                item_is_menu,
                in_flight: None,
            }),
        }
    }

    /// Whether a watcher currently holds an accepted binding for the tray.
    pub(crate) fn is_registered(&self) -> bool {
        self.accepted.is_some()
    }

    /// Visits every live binding (accepted and/or pending).
    pub(crate) fn for_each_binding(&self, mut f: impl FnMut(&T)) {
        if let Some(accepted) = &self.accepted {
            f(&accepted.binding);
        }
        if let Some(pending) = &self.pending {
            f(&pending.binding);
        }
    }

    /// Returns any live binding (useful to inspect shared-bus vs sandbox mode).
    pub(crate) fn any_binding(&self) -> Option<&T> {
        self.pending
            .as_ref()
            .map(|p| &p.binding)
            .or_else(|| self.accepted.as_ref().map(|a| &a.binding))
    }

    /// Drains all live bindings for teardown when the tray is removed.
    pub(crate) fn into_bindings(self) -> Vec<T> {
        let mut out = Vec::with_capacity(2);
        if let Some(accepted) = self.accepted {
            out.push(accepted.binding);
        }
        if let Some(pending) = self.pending {
            out.push(pending.binding);
        }
        out
    }

    /// Reconciles a new desired `ItemIsMenu` value against the accepted
    /// binding's committed `published_item_is_menu` and any pending refresh.
    pub(crate) fn reconcile_item_is_menu(&mut self, desired_item_is_menu: bool) -> Reconcile<T> {
        if let Some(pending) = &mut self.pending {
            if pending.item_is_menu == desired_item_is_menu {
                return Reconcile::UpToDate { retired: None };
            }
            if let Some(accepted) = &self.accepted
                && accepted.published_item_is_menu == desired_item_is_menu
            {
                let cancelled = self.pending.take().map(|p| p.binding);
                return Reconcile::UpToDate { retired: cancelled };
            }
            if pending.in_flight.is_none() && self.accepted.is_none() {
                pending.item_is_menu = desired_item_is_menu;
                return Reconcile::UpToDate { retired: None };
            }
            return Reconcile::NeedsRebind;
        }
        match &self.accepted {
            Some(accepted) if accepted.published_item_is_menu != desired_item_is_menu => {
                Reconcile::NeedsRebind
            }
            _ => Reconcile::UpToDate { retired: None },
        }
    }

    /// Installs a freshly created binding for `desired_item_is_menu`, keeping
    /// any accepted binding alive as a close-to-tray fallback and returning any
    /// superseded unaccepted pending binding to retire.
    pub(crate) fn install_refresh(
        &mut self,
        id: BindingId,
        binding: T,
        desired_item_is_menu: bool,
    ) -> Option<T> {
        self.pending
            .replace(Pending {
                id,
                binding,
                item_is_menu: desired_item_is_menu,
                in_flight: None,
            })
            .map(|old| old.binding)
    }

    /// Handles `bus_watch_name_on_connection`'s `name_appeared` callback with
    /// the watcher's real D-Bus `watcher_owner`.
    ///
    /// Returns `Some(attempt)` when the caller should invoke
    /// `RegisterStatusNotifierItem` for `binding_id`.
    pub(crate) fn watcher_appeared(
        &mut self,
        binding_id: BindingId,
        watcher_owner: &str,
        attempt: AttemptId,
        live_item_is_menu: bool,
    ) -> (Option<AttemptId>, Transition<T>) {
        if let Some(accepted) = &self.accepted
            && accepted.id == binding_id
        {
            if accepted.watcher_owner == watcher_owner {
                return (None, Transition::none());
            }
            let old = self.accepted.take().expect("checked Some");
            if self.pending.is_some() {
                return (
                    None,
                    Transition {
                        retired: vec![old.binding],
                        lost: true,
                    },
                );
            }
            self.pending = Some(Pending {
                id: old.id,
                binding: old.binding,
                item_is_menu: live_item_is_menu,
                in_flight: Some(InFlight {
                    attempt,
                    watcher_owner: watcher_owner.to_owned(),
                }),
            });
            return (
                Some(attempt),
                Transition {
                    retired: Vec::new(),
                    lost: true,
                },
            );
        }

        let Some(pending) = &mut self.pending else {
            return (None, Transition::none());
        };
        if pending.id != binding_id {
            return (None, Transition::none());
        }

        // Never carry an accepted fallback across a different watcher owner.
        let mut retired = Vec::new();
        let mut lost = false;
        if let Some(accepted) = &self.accepted
            && accepted.watcher_owner != watcher_owner
        {
            let stale = self.accepted.take().expect("checked Some");
            retired.push(stale.binding);
            lost = true;
        }

        pending.item_is_menu = live_item_is_menu;
        pending.in_flight = Some(InFlight {
            attempt,
            watcher_owner: watcher_owner.to_owned(),
        });
        (Some(attempt), Transition { retired, lost })
    }

    /// Handles `bus_watch_name_on_connection`'s `name_vanished` callback for
    /// either the accepted or the pending binding.
    pub(crate) fn watcher_vanished(&mut self, binding_id: BindingId) -> Transition<T> {
        if let Some(accepted) = &self.accepted
            && accepted.id == binding_id
        {
            let old = self.accepted.take().expect("checked Some");
            if self.pending.is_some() {
                return Transition {
                    retired: vec![old.binding],
                    lost: true,
                };
            }
            self.pending = Some(Pending {
                id: old.id,
                binding: old.binding,
                item_is_menu: old.published_item_is_menu,
                in_flight: None,
            });
            return Transition {
                retired: Vec::new(),
                lost: true,
            };
        }

        if let Some(pending) = &mut self.pending
            && pending.id == binding_id
        {
            pending.in_flight = None;
            let mut retired = Vec::new();
            if let Some(accepted) = self.accepted.take() {
                retired.push(accepted.binding);
            }
            return Transition {
                retired,
                lost: true,
            };
        }

        Transition::none()
    }

    /// Records the watcher's reply to `RegisterStatusNotifierItem`.
    pub(crate) fn finish_attempt(
        &mut self,
        binding_id: BindingId,
        attempt: AttemptId,
        accepted: bool,
    ) -> Transition<T> {
        let matches = self.pending.as_ref().is_some_and(|pending| {
            pending.id == binding_id
                && pending
                    .in_flight
                    .as_ref()
                    .is_some_and(|f| f.attempt == attempt)
        });
        if !matches {
            return Transition::none();
        }

        if accepted {
            let pending = self.pending.take().expect("checked Some");
            let in_flight = pending.in_flight.expect("checked Some");
            let previous = self.accepted.replace(Accepted {
                id: pending.id,
                binding: pending.binding,
                watcher_owner: in_flight.watcher_owner,
                published_item_is_menu: pending.item_is_menu,
            });
            return Transition {
                retired: previous.into_iter().map(|a| a.binding).collect(),
                lost: false,
            };
        }

        if self.accepted.is_some() {
            let failed = self.pending.take().expect("checked Some");
            return Transition {
                retired: vec![failed.binding],
                lost: false,
            };
        }

        if let Some(pending) = &mut self.pending {
            pending.in_flight = None;
        }
        Transition {
            retired: Vec::new(),
            lost: true,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;

    #[derive(Debug, PartialEq, Eq)]
    enum PrimaryClick {
        OpenMenu,
        Activate(u32),
        IgnoredLateActivate,
    }

    #[derive(Clone, Debug, PartialEq, Eq)]
    struct MockBinding {
        id: BindingId,
        name: String,
    }

    /// Models a Waybar 0.11.0 host + StatusNotifierWatcher:
    /// - Duplicate `RegisterStatusNotifierItem(same_name)` replies Ok without
    ///   re-announcing the item.
    /// - The panel caches `ItemIsMenu` once on proxy creation and ignores
    ///   `PropertiesChanged(ItemIsMenu)`.
    /// - Dropping/retiring a binding removes its bus name and proxy.
    struct WaybarHarness {
        pid: u32,
        generation: u64,
        next_binding_id: BindingId,
        next_attempt: AttemptId,
        watcher_owner: Option<String>,
        proxies: HashMap<String, bool>,
        click: u32,
        handoff: Handoff<MockBinding>,
        lost_count: usize,
    }

    impl WaybarHarness {
        fn new(initial_click: u32, watcher_owner: &str) -> Self {
            let pid = 4242;
            let generation = 1;
            let binding = MockBinding {
                id: 1,
                name: service_name(pid, generation),
            };
            let handoff = Handoff::new(binding.id, binding, initial_click == 0);
            Self {
                pid,
                generation,
                next_binding_id: 2,
                next_attempt: 1,
                watcher_owner: Some(watcher_owner.to_owned()),
                proxies: HashMap::new(),
                click: initial_click,
                handoff,
                lost_count: 0,
            }
        }

        fn apply_transition(&mut self, transition: Transition<MockBinding>) {
            for binding in transition.retired {
                self.proxies.remove(&binding.name);
            }
            if transition.lost {
                self.lost_count += 1;
            }
        }

        fn register_current_pending(&mut self, allow: bool) -> (BindingId, AttemptId) {
            let owner = self.watcher_owner.clone().expect("watcher present");
            let pending_id = self.handoff.pending.as_ref().expect("pending binding").id;
            let pending_name = self.handoff.pending.as_ref().unwrap().binding.name.clone();
            let attempt = self.next_attempt;
            self.next_attempt += 1;
            let (to_register, appeared_tx) =
                self.handoff
                    .watcher_appeared(pending_id, &owner, attempt, self.click == 0);
            self.apply_transition(appeared_tx);
            let sent = to_register.expect("attempt scheduled");
            if allow {
                // Duplicate registration path replies Ok without refreshing cached ItemIsMenu.
                self.proxies.entry(pending_name).or_insert(self.click == 0);
            }
            (pending_id, sent)
        }

        fn finish(&mut self, binding_id: BindingId, attempt: AttemptId, accepted: bool) {
            let tx = self.handoff.finish_attempt(binding_id, attempt, accepted);
            self.apply_transition(tx);
        }

        /// Mirrors production `tray::set` reconciliation + optional rebind.
        fn set_tray(&mut self, new_click: u32, bind_succeeds: bool) -> bool {
            self.generation += 1;
            self.click = new_click;
            let desired = new_click == 0;
            match self.handoff.reconcile_item_is_menu(desired) {
                Reconcile::UpToDate { retired } => {
                    if let Some(binding) = retired {
                        self.proxies.remove(&binding.name);
                    }
                    false
                }
                Reconcile::NeedsRebind => {
                    if !bind_succeeds {
                        return true;
                    }
                    let id = self.next_binding_id;
                    self.next_binding_id += 1;
                    let binding = MockBinding {
                        id,
                        name: service_name(self.pid, self.generation),
                    };
                    if let Some(superseded) = self.handoff.install_refresh(id, binding, desired) {
                        self.proxies.remove(&superseded.name);
                    }
                    true
                }
            }
        }

        fn primary_click_sole_proxy(&self) -> PrimaryClick {
            assert_eq!(self.proxies.len(), 1, "expected exactly one panel proxy");
            let (_, &cached_item_is_menu) = self.proxies.iter().next().unwrap();
            if cached_item_is_menu {
                PrimaryClick::OpenMenu
            } else if self.click != 0 {
                PrimaryClick::Activate(self.click)
            } else {
                PrimaryClick::IgnoredLateActivate
            }
        }
    }

    #[test]
    fn waybar_bidirectional_item_is_menu_switches_and_preserves_close_to_tray() {
        let mut h = WaybarHarness::new(0, ":1.10");
        assert!(!h.handoff.is_registered());

        // Initial Menu registration succeeds.
        let (b1, a1) = h.register_current_pending(true);
        h.finish(b1, a1, true);
        assert!(h.handoff.is_registered());
        assert_eq!(h.primary_click_sole_proxy(), PrimaryClick::OpenMenu);
        assert_eq!(h.lost_count, 0);

        // Direction 1: Menu -> Quick Launcher.
        assert!(h.set_tray(42, true));
        assert!(h.handoff.is_registered());
        let (b2, a2) = h.register_current_pending(true);
        assert!(h.handoff.is_registered());
        h.finish(b2, a2, true);
        assert!(h.handoff.is_registered());
        assert_eq!(h.primary_click_sole_proxy(), PrimaryClick::Activate(42));
        assert_eq!(h.lost_count, 0);

        // Direction 2: Quick Launcher -> Menu.
        assert!(h.set_tray(0, true));
        assert!(h.handoff.is_registered());
        // A late Activate arriving on the old proxy mid-switch sees click == 0 and is ignored.
        let old_name = h.handoff.accepted.as_ref().unwrap().binding.name.clone();
        assert!(!h.proxies[&old_name]);
        assert_eq!(h.click, 0);

        let (b3, a3) = h.register_current_pending(true);
        assert!(h.handoff.is_registered());
        h.finish(b3, a3, true);
        assert!(h.handoff.is_registered());
        assert_eq!(h.primary_click_sole_proxy(), PrimaryClick::OpenMenu);
        assert_eq!(h.lost_count, 0);
    }

    #[test]
    fn failed_refresh_and_bind_error_keep_published_mode_and_retry_on_next_set() {
        let mut h = WaybarHarness::new(0, ":1.10");
        let (b1, a1) = h.register_current_pending(true);
        h.finish(b1, a1, true);
        assert_eq!(h.primary_click_sole_proxy(), PrimaryClick::OpenMenu);

        // Case 1: Watcher refuses the Menu -> Quick Launcher refresh.
        assert!(h.set_tray(42, true));
        let (b2, a2) = h.register_current_pending(false);
        h.finish(b2, a2, false);
        // Rolled back to b1: close-to-tray preserved, no false loss, click stays latest (42),
        // and published_item_is_menu remains true so we know the host still caches Menu.
        assert!(h.handoff.is_registered());
        assert_eq!(h.lost_count, 0);
        assert_eq!(h.click, 42);
        assert_eq!(h.handoff.accepted.as_ref().unwrap().id, b1);
        assert!(h.handoff.accepted.as_ref().unwrap().published_item_is_menu);

        // Subsequent SetTray in the same Quick Launcher mode (new JS callback id 43)
        // MUST retry rebinding because published_item_is_menu (true) != desired (false).
        assert!(h.set_tray(43, true));
        let (b3, a3) = h.register_current_pending(true);
        h.finish(b3, a3, true);
        assert!(h.handoff.is_registered());
        assert_eq!(h.primary_click_sole_proxy(), PrimaryClick::Activate(43));

        // Case 2: Sandbox binding creation fails during Quick Launcher -> Menu.
        assert!(h.set_tray(0, false));
        assert!(h.handoff.is_registered());
        assert!(!h.handoff.accepted.as_ref().unwrap().published_item_is_menu);
        assert_eq!(h.click, 0);

        // Next SetTray still in Menu mode retries rebinding and commits published_item_is_menu = true.
        assert!(h.set_tray(0, true));
        let (b4, a4) = h.register_current_pending(true);
        h.finish(b4, a4, true);
        assert!(h.handoff.is_registered());
        assert_eq!(h.primary_click_sole_proxy(), PrimaryClick::OpenMenu);

        // Case 3: Refresh fails (Menu -> Quick Launcher), then the watcher restarts.
        // The restarted watcher reads the live ItemIsMenu = false, so published_item_is_menu
        // must commit false and switching back to Menu must rebind to a fresh name.
        assert!(h.set_tray(55, true));
        let (b5, a5) = h.register_current_pending(false);
        h.finish(b5, a5, false);
        assert!(h.handoff.is_registered());
        assert!(h.handoff.accepted.as_ref().unwrap().published_item_is_menu);

        // Watcher vanishes (clearing panel proxies) and restarts with a new owner.
        h.proxies.clear();
        let vanished = h.handoff.watcher_vanished(b4);
        h.apply_transition(vanished);
        assert!(!h.handoff.is_registered());

        h.watcher_owner = Some(":1.20".to_owned());
        let (re_id, re_attempt) = h.register_current_pending(true);
        assert_eq!(re_id, b4);
        h.finish(re_id, re_attempt, true);
        assert!(h.handoff.is_registered());
        assert!(!h.handoff.accepted.as_ref().unwrap().published_item_is_menu);
        assert_eq!(h.primary_click_sole_proxy(), PrimaryClick::Activate(55));

        // Switching back to Menu (click = 0) detects published (false) != desired (true) and rebinds.
        assert!(h.set_tray(0, true));
        let (b6, a6) = h.register_current_pending(true);
        assert_ne!(b6, b4);
        h.finish(b6, a6, true);
        assert!(h.handoff.is_registered());
        assert_eq!(h.primary_click_sole_proxy(), PrimaryClick::OpenMenu);
    }

    #[test]
    fn watcher_restart_during_pending_refresh_invalidates_fallback_and_reports_loss() {
        // Ordering A: W1 vanishes (old binding A receives watcher_vanished), then W2 refuses B.
        {
            let mut h = WaybarHarness::new(0, ":1.10");
            let (a, a1) = h.register_current_pending(true);
            h.finish(a, a1, true);
            assert!(h.handoff.is_registered());

            // Start refresh B while A is accepted on W1.
            assert!(h.set_tray(42, true));
            assert!(h.handoff.is_registered());

            // W1 exits -> A's watcher fires name_vanished!
            let vanished = h.handoff.watcher_vanished(a);
            h.apply_transition(vanished);
            assert!(!h.handoff.is_registered());
            assert_eq!(h.lost_count, 1);

            // New watcher W2 appears and refuses B.
            h.watcher_owner = Some(":1.20".to_owned());
            let (b, a2) = h.register_current_pending(false);
            h.finish(b, a2, false);
            // Must NOT roll back to dead A; remains unregistered and reports loss.
            assert!(!h.handoff.is_registered());
            assert!(h.handoff.accepted.is_none());
            assert!(h.lost_count >= 2);
        }

        // Ordering B: W2 appears for B BEFORE A's name_vanished arrives, then W2 refuses B.
        {
            let mut h = WaybarHarness::new(0, ":1.10");
            let (a, a1) = h.register_current_pending(true);
            h.finish(a, a1, true);
            assert!(h.handoff.is_registered());

            assert!(h.set_tray(42, true));
            // W2 replaces W1 before A's vanish callback fires.
            h.watcher_owner = Some(":1.20".to_owned());
            let (b, a2) = h.register_current_pending(false);
            // Seeing W2 != W1 immediately invalidated stale fallback A and reported loss.
            assert!(!h.handoff.is_registered());
            assert!(h.handoff.accepted.is_none());
            assert_eq!(h.lost_count, 1);

            h.finish(b, a2, false);
            assert!(!h.handoff.is_registered());
            assert!(h.handoff.accepted.is_none());
            assert_eq!(h.lost_count, 2);
        }
    }

    #[test]
    fn rapid_revert_cancels_pending_refresh_and_sole_binding_survives_watcher_restart() {
        let mut h = WaybarHarness::new(0, ":1.10");
        let (b1, a1) = h.register_current_pending(true);
        h.finish(b1, a1, true);

        // Menu -> Quick Launcher -> Menu before B2 finishes: cancels B2, keeps B1 live.
        assert!(h.set_tray(42, true));
        assert!(h.handoff.pending.is_some());
        assert!(!h.set_tray(0, true));
        assert!(h.handoff.pending.is_none());
        assert!(h.handoff.is_registered());
        assert_eq!(h.handoff.accepted.as_ref().unwrap().id, b1);

        // Watcher vanishes when no refresh is pending: b1 demotes to pending and re-registers on W2.
        let vanished = h.handoff.watcher_vanished(b1);
        assert!(vanished.retired.is_empty());
        assert!(vanished.lost);
        h.apply_transition(vanished);
        assert!(!h.handoff.is_registered());

        h.watcher_owner = Some(":1.30".to_owned());
        let (re_id, re_attempt) = h.register_current_pending(true);
        assert_eq!(re_id, b1);
        h.finish(re_id, re_attempt, true);
        assert!(h.handoff.is_registered());
        assert_eq!(h.handoff.accepted.as_ref().unwrap().watcher_owner, ":1.30");

        // Starting a refresh exposes both accepted and pending bindings and drains both on removal.
        assert!(h.set_tray(42, true));
        assert!(h.handoff.any_binding().is_some());
        let mut live_ids = Vec::new();
        h.handoff.for_each_binding(|b| live_ids.push(b.id));
        assert_eq!(live_ids.len(), 2);
        let drained = h.handoff.into_bindings();
        assert_eq!(drained.len(), 2);
    }
}

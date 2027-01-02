/*
 * Licensed to the Apache Software Foundation (ASF) under one
 * or more contributor license agreements. See the NOTICE file
 * distributed with this work for additional information
 * regarding copyright ownership. The ASF licenses this file
 * to you under the Apache License, Version 2.0 (the
 * "License"); you may not use this file except in compliance
 * with the License. You may obtain a copy of the License at
 *
 *     http://www.apache.org/licenses/LICENSE-2.0
 *
 * Unless required by applicable law or agreed to in writing,
 * software distributed under the License is distributed on an
 * "AS IS" BASIS, WITHOUT WARRANTIES OR CONDITIONS OF ANY
 * KIND, either express or implied. See the License for the
 * specific language governing permissions and limitations
 * under the License.
 */

import ActivityKit
import Foundation

@available(iOS 16.1, *)
@MainActor
final class ActivityManager {
    static let shared = ActivityManager()
    private var previous: Task<Void, Never>?
    private var expiry: Timer?
    private var expirySequence = 0
    private var allowDetails = false
    private var detailsRevision = 0
    private var inheritedWaitingUntil: Date?

    @discardableResult
    private func enqueue(_ operation: @escaping @MainActor () async -> Void) -> Task<Void, Never> {
        let previous = previous
        self.previous = Task {
            await previous?.value
            await operation()
        }
        return self.previous!
    }

    @discardableResult
    func setDetailsAllowed(_ allowed: Bool) -> Task<Void, Never> {
        allowDetails = allowed
        detailsRevision += 1
        return reconcile(hideDetails: !allowed)
    }

    @discardableResult
    func update(running: Int, waiting: Int, observedAt: Date, partial: Bool = false,
                offlineWaiting: Bool = false, devicePortrait: Bool = false,
                avatarPreset: UInt8? = nil, avatarPNG: Data? = nil,
                hostGroup: MakaActivity.HostGroup? = nil,
                tasks: [MakaActivity.IslandTask]? = nil) -> Task<Void, Never> {
        detailsRevision += 1
        let revision = detailsRevision
        return enqueue {
            let activities = Activity<MakaActivity>.activities
            let now = Date()
            guard running >= 0, waiting >= 0, observedAt <= now else { return }
            // A later aggregate may include a slower host with an earlier observation.
            guard observedAt.addingTimeInterval(MakaActivity.freshness) > now else {
                await self.expire(activities)
                return
            }
            self.cancelExpiry()
            guard Self.hasExtension(), ActivityAuthorizationInfo().areActivitiesEnabled else {
                self.inheritedWaitingUntil = nil
                await Self.end(activities)
                return
            }
            let current = activities.filter {
                $0.activityState == .active && !Self.state($0).finished && Self.state($0).expiresAt > now
            }
            if current.isEmpty { self.inheritedWaitingUntil = nil }
            // After relaunch the catalog has not yet identified the old waiting hosts.
            let deadline = self.inheritedWaitingUntil ?? current.map(Self.state)
                .filter { $0.hasWaiting }.map { $0.expiresAt }.max() ?? .distantPast
            self.inheritedWaitingUntil = partial ? deadline : .distantPast
            let idle = running == 0 && waiting == 0
            let activity = current.first
            var observation = observedAt
            if idle {
                let inherited = partial && deadline > now
                guard inherited || offlineWaiting, let activity else {
                    await Self.end(activities)
                    return
                }
                observation = min(observation, Self.state(activity).observedAt)
                if inherited {
                    observation = min(observation, deadline.addingTimeInterval(-MakaActivity.freshness))
                }
            }
            let showPortrait = !idle && (!partial || devicePortrait)
            let showGroup = showPortrait && !devicePortrait && !offlineWaiting && avatarPreset == nil && avatarPNG == nil
            var state = MakaActivity.ContentState(running: running, waiting: waiting, observedAt: observation,
                                                 finished: false, offlineWaiting: idle,
                                                 avatarPreset: showPortrait ? avatarPreset : nil, avatarPNG: showPortrait ? avatarPNG : nil,
                                                 hostGroup: showGroup ? hostGroup : nil)
            await Self.end(activities.filter { $0.id != activity?.id })
            if self.allowDetails, revision == self.detailsRevision, !idle, !partial, !offlineWaiting, let tasks {
                state.tasks = tasks
            }
            if state.tasks != nil || state.avatarPNG != nil {
                do {
                    try state.fitBudget(attributes: activity?.attributes ?? MakaActivity())
                } catch {
                    state.tasks = nil
                    state.avatarPNG = nil
                    NSLog("Could not encode Live Activity content")
                }
            }
            if #available(iOS 16.2, *) {
                let content = ActivityContent(state: state, staleDate: state.expiresAt)
                if let activity {
                    await activity.update(content)
                } else {
                    do { _ = try Activity.request(attributes: MakaActivity(), content: content, pushType: nil) }
                    catch { NSLog("Live Activity request failed: %@", String(describing: error)); return }
                }
            } else if let activity {
                await activity.update(using: state)
            } else {
                do { _ = try Activity.request(attributes: MakaActivity(), contentState: state, pushType: nil) }
                catch { NSLog("Live Activity request failed: %@", String(describing: error)); return }
            }
            self.scheduleExpiry(at: state.expiresAt)
        }
    }

    @discardableResult
    func end() -> Task<Void, Never> {
        detailsRevision += 1
        return enqueue {
            self.cancelExpiry()
            self.inheritedWaitingUntil = nil
            await Self.end(Activity<MakaActivity>.activities)
        }
    }

    @discardableResult
    func reconcile(hidePortrait: Bool = false, hideDetails: Bool = false) -> Task<Void, Never> {
        if hidePortrait { detailsRevision += 1 }
        return enqueue {
            let activities = Activity<MakaActivity>.activities
            guard Self.hasExtension(), ActivityAuthorizationInfo().areActivitiesEnabled else {
                self.cancelExpiry()
                self.inheritedWaitingUntil = nil
                await Self.end(activities)
                return
            }
            await self.expire(activities, hidePortrait: hidePortrait, hideDetails: hideDetails)
        }
    }

    private func expire(_ activities: [Activity<MakaActivity>], hidePortrait: Bool = false, hideDetails: Bool = false) async {
        let recovering = expiry == nil
        cancelExpiry()
        let now = Date()
        var next: Date?
        var expired: [Activity<MakaActivity>] = []
        for activity in activities {
            var state = Self.state(activity)
            if state.finished || activity.activityState != .active || state.expiresAt <= now {
                expired.append(activity)
            } else {
                // On launch the new process hasn't verified the previous image's owner.
                let original = state
                if recovering || hidePortrait {
                    state.avatarPreset = nil
                    state.avatarPNG = nil
                    state.hostGroup = nil
                }
                if recovering || hidePortrait || hideDetails || !allowDetails { state.tasks = nil }
                if state != original {
                    if #available(iOS 16.2, *) {
                        await activity.update(ActivityContent(state: state, staleDate: state.expiresAt))
                    } else {
                        await activity.update(using: state)
                    }
                }
                next = min(next ?? .distantFuture, state.expiresAt)
            }
        }
        if let next {
            scheduleExpiry(at: next)
        } else {
            inheritedWaitingUntil = nil
        }
        await Self.end(expired)
    }

    private func cancelExpiry() {
        expiry?.invalidate()
        expiry = nil
        expirySequence += 1
    }

    private func scheduleExpiry(at date: Date) {
        // ActivityKit marks content stale without ending it; iOS can suspend this timer.
        let sequence = expirySequence
        let timer = Timer(fire: date, interval: 0, repeats: false) { _ in
            Task { @MainActor in
                self.enqueue {
                    guard self.expirySequence == sequence else { return }
                    await self.expire(Activity<MakaActivity>.activities)
                }
            }
        }
        expiry = timer
        RunLoop.main.add(timer, forMode: .common)
    }

    private static func state(_ activity: Activity<MakaActivity>) -> MakaActivity.ContentState {
        if #available(iOS 16.2, *) { return activity.content.state }
        return activity.contentState
    }

    private static func end(_ activities: [Activity<MakaActivity>]) async {
        for activity in activities {
            if #available(iOS 16.2, *) {
                await activity.end(nil, dismissalPolicy: .immediate)
            } else {
                await activity.end(using: nil, dismissalPolicy: .immediate)
            }
        }
    }

    private static func hasExtension() -> Bool {
        guard Bundle.main.object(forInfoDictionaryKey: "NSSupportsLiveActivities") as? Bool == true,
              let directory = Bundle.main.builtInPlugInsURL,
              let bundle = Bundle(url: directory.appendingPathComponent("MakaLiveWidget.appex")),
              bundle.object(forInfoDictionaryKey: "CFBundleExecutable") as? String == "MakaLiveWidget",
              let entry = bundle.object(forInfoDictionaryKey: "NSExtension") as? [String: Any] else {
            return false
        }
        return entry["NSExtensionPointIdentifier"] as? String == "com.apple.widgetkit-extension"
    }
}

@_cdecl("maka_live_activity_update_tasks")
public func makaLiveActivityUpdate(_ running: Int32, _ waiting: Int32, _ observedAt: Double,
                                   _ partial: Bool, _ offlineWaiting: Bool, _ devicePortrait: Bool,
                                   _ preset: UInt8, _ hosts: Int32, _ waitingSlots: UInt8,
                                   _ first: UInt8, _ second: UInt8, _ third: UInt8,
                                   _ summary: UnsafePointer<UInt8>?, _ summaryLength: Int,
                                   _ bytes: UnsafePointer<UInt8>?, _ length: Int) {
    let png = bytes.map { Data(bytes: $0, count: length) }
    guard #available(iOS 16.1, *) else { return }
    var tasks: [MakaActivity.IslandTask]?
    if let summary {
        do {
            tasks = try JSONDecoder().decode([MakaActivity.IslandTask].self, from: Data(bytes: summary, count: summaryLength))
        } catch {
            NSLog("Could not decode Live Activity details")
        }
    }
    MainActor.assumeIsolated {
        _ = ActivityManager.shared.update(
            running: Int(running), waiting: Int(waiting), observedAt: Date(timeIntervalSince1970: observedAt),
            partial: partial, offlineWaiting: offlineWaiting, devicePortrait: devicePortrait,
            avatarPreset: preset == 0 ? nil : preset, avatarPNG: png,
            hostGroup: hosts > 1 ? MakaActivity.HostGroup(
                count: Int(hosts), waiting: Int(waitingSlots), presets: third == 0 ? [first, second] : [first, second, third]
            ) : nil, tasks: tasks
        )
    }
}

@_cdecl("maka_live_activity_allow_details")
public func makaLiveActivityAllowDetails() {
    guard #available(iOS 16.1, *) else { return }
    MainActor.assumeIsolated { _ = ActivityManager.shared.setDetailsAllowed(true) }
}

@_cdecl("maka_live_activity_hide_details")
public func makaLiveActivityHideDetails() {
    guard #available(iOS 16.1, *) else { return }
    MainActor.assumeIsolated { _ = ActivityManager.shared.setDetailsAllowed(false) }
}

@_cdecl("maka_live_activity_end")
public func makaLiveActivityEnd() {
    guard #available(iOS 16.1, *) else { return }
    MainActor.assumeIsolated { _ = ActivityManager.shared.end() }
}

@_cdecl("maka_live_activity_hide_portrait")
public func makaLiveActivityHidePortrait() {
    guard #available(iOS 16.1, *) else { return }
    MainActor.assumeIsolated { _ = ActivityManager.shared.reconcile(hidePortrait: true) }
}

@_cdecl("maka_live_activity_reconcile")
public func makaLiveActivityReconcile() {
    guard #available(iOS 16.1, *) else { return }
    MainActor.assumeIsolated { _ = ActivityManager.shared.reconcile() }
}

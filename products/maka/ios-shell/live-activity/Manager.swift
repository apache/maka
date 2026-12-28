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
import UIKit

@available(iOS 16.1, *)
@MainActor
final class ActivityManager {
    static let shared = ActivityManager()
    private var previous: Task<Void, Never>?
    private var expiry: Timer?
    private var inheritedWaiting: Bool?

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
    func update(running: Int, waiting: Int, observedAt: Date, partial: Bool = false, offlineWaiting: Bool = false) -> Task<Void, Never> {
        enqueue {
            let activities = Activity<MakaActivity>.activities
            let now = Date()
            guard running >= 0, waiting >= 0, observedAt <= now else { return }
            // A later aggregate may include a slower host with an earlier observation.
            guard observedAt.addingTimeInterval(MakaActivity.freshness) > now else {
                await self.expire(activities)
                return
            }
            self.expiry?.invalidate()
            guard Self.hasExtension(), ActivityAuthorizationInfo().areActivitiesEnabled else {
                self.inheritedWaiting = nil
                await Self.end(activities)
                return
            }
            let unfinished = activities.filter { !Self.state($0).finished }
            let reusable = unfinished.filter { Self.canUpdate($0) }
            let current = reusable.filter { Self.state($0).expiresAt > now }
            if current.isEmpty { self.inheritedWaiting = nil }
            // After relaunch the catalog has not yet identified the old waiting hosts.
            let inherited = partial && (self.inheritedWaiting ?? current.contains { Self.state($0).hasWaiting })
            self.inheritedWaiting = inherited
            let historical = inherited || offlineWaiting
            if running + waiting == 0 && !historical {
                if !partial && UIApplication.shared.applicationState == .background {
                    let hasFinished = activities.contains { Self.state($0).finished }
                    if !hasFinished, let activity = current.first {
                        let state = MakaActivity.ContentState(running: 0, waiting: 0, observedAt: observedAt, finished: true)
                        if #available(iOS 16.2, *) {
                            await activity.end(ActivityContent(state: state, staleDate: nil), dismissalPolicy: .default)
                        } else {
                            await activity.end(using: state, dismissalPolicy: .default)
                        }
                        await Self.end(unfinished.filter { $0.id != activity.id })
                    } else {
                        await Self.end(unfinished)
                    }
                } else {
                    await Self.end(activities)
                }
                return
            }
            let state = MakaActivity.ContentState(running: running, waiting: waiting, observedAt: observedAt, finished: false, offlineWaiting: historical)
            let activity = current.first ?? reusable.first
            await Self.end(activities.filter { $0.id != activity?.id })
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
        enqueue {
            self.expiry?.invalidate()
            self.inheritedWaiting = nil
            await Self.end(Activity<MakaActivity>.activities)
        }
    }

    @discardableResult
    func reconcile() -> Task<Void, Never> {
        enqueue {
            let activities = Activity<MakaActivity>.activities
            guard Self.hasExtension() else {
                self.expiry?.invalidate()
                self.inheritedWaiting = nil
                await Self.end(activities)
                return
            }
            await Self.end(activities.filter { Self.state($0).finished })
            await self.expire(activities)
        }
    }

    private func expire(_ activities: [Activity<MakaActivity>]) async {
        expiry?.invalidate()
        let now = Date()
        var next: Date?
        var expired: [Activity<MakaActivity>] = []
        for activity in activities {
            let state = Self.state(activity)
            if state.finished { continue }
            if !Self.canUpdate(activity) || state.expiresAt <= now {
                expired.append(activity)
            } else {
                next = min(next ?? .distantFuture, state.expiresAt)
            }
        }
        if let next {
            scheduleExpiry(at: next)
        } else {
            inheritedWaiting = nil
        }
        await Self.end(expired)
    }

    private func scheduleExpiry(at date: Date) {
        // ActivityKit marks content stale without ending it; iOS can suspend this timer.
        let timer = Timer(fire: date, interval: 0, repeats: false) { _ in
            Task { @MainActor in
                self.enqueue { await self.expire(Activity<MakaActivity>.activities) }
            }
        }
        expiry = timer
        RunLoop.main.add(timer, forMode: .common)
    }

    private static func canUpdate(_ activity: Activity<MakaActivity>) -> Bool {
        let state = activity.activityState
        if #available(iOS 16.2, *), state == .stale { return true }
        return state == .active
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

@_cdecl("maka_live_activity_update")
public func makaLiveActivityUpdate(_ running: Int32, _ waiting: Int32, _ observedAt: Double, _ partial: Bool, _ offlineWaiting: Bool) {
    guard #available(iOS 16.1, *) else { return }
    Task { @MainActor in
        ActivityManager.shared.update(running: Int(running), waiting: Int(waiting), observedAt: Date(timeIntervalSince1970: observedAt), partial: partial, offlineWaiting: offlineWaiting)
    }
}

@_cdecl("maka_live_activity_end")
public func makaLiveActivityEnd() {
    guard #available(iOS 16.1, *) else { return }
    Task { @MainActor in ActivityManager.shared.end() }
}

@_cdecl("maka_live_activity_reconcile")
public func makaLiveActivityReconcile() {
    guard #available(iOS 16.1, *) else { return }
    Task { @MainActor in ActivityManager.shared.reconcile() }
}

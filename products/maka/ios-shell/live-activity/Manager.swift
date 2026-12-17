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
    private var expiry: Task<Void, Never>?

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
    func update(running: Int, waiting: Int, observedAt: Date, partial: Bool = false) -> Task<Void, Never> {
        enqueue {
            let activities = Activity<MakaActivity>.activities
            guard running >= 0, waiting >= 0, observedAt <= Date() else { return }
            if activities.contains(where: { Self.state($0).observedAt > observedAt }) { return }
            if partial && activities.contains(where: { Self.state($0).waiting > 0 }) { return }
            guard Self.hasExtension(), ActivityAuthorizationInfo().areActivitiesEnabled else {
                self.expiry?.cancel()
                await Self.end(activities)
                return
            }
            guard observedAt.addingTimeInterval(MakaActivity.freshness) > Date() else {
                await Self.end(activities.filter { !Self.state($0).finished && Self.state($0).waiting == 0 })
                return
            }
            let finished = activities.filter { Self.state($0).finished }
            let active = activities.filter { !Self.state($0).finished }
            if running + waiting == 0 {
                self.expiry?.cancel()
                if UIApplication.shared.applicationState == .background {
                    if finished.isEmpty, let activity = active.first {
                        let state = MakaActivity.ContentState(running: 0, waiting: 0, observedAt: observedAt, finished: true)
                        if #available(iOS 16.2, *) {
                            await activity.end(ActivityContent(state: state, staleDate: nil), dismissalPolicy: .default)
                        } else {
                            await activity.end(using: state, dismissalPolicy: .default)
                        }
                        await Self.end(Array(active.dropFirst()))
                    } else {
                        await Self.end(active)
                    }
                } else {
                    await Self.end(activities)
                }
                return
            }
            await Self.end(finished)
            self.scheduleExpiry(observedAt)
            let state = MakaActivity.ContentState(running: running, waiting: waiting, observedAt: observedAt, finished: false)
            let activity = active.first
            await Self.end(Array(active.dropFirst()))
            if #available(iOS 16.2, *) {
                let content = ActivityContent(state: state, staleDate: observedAt.addingTimeInterval(MakaActivity.freshness))
                if let activity {
                    await activity.update(content)
                } else {
                    do { _ = try Activity.request(attributes: MakaActivity(), content: content, pushType: nil) }
                    catch { NSLog("Live Activity request failed: %@", String(describing: error)) }
                }
            } else if let activity {
                await activity.update(using: state)
            } else {
                do { _ = try Activity.request(attributes: MakaActivity(), contentState: state, pushType: nil) }
                catch { NSLog("Live Activity request failed: %@", String(describing: error)) }
            }
        }
    }

    @discardableResult
    func end() -> Task<Void, Never> {
        enqueue {
            self.expiry?.cancel()
            await Self.end(Activity<MakaActivity>.activities)
        }
    }

    @discardableResult
    func reconcile() -> Task<Void, Never> {
        enqueue {
            let activities = Activity<MakaActivity>.activities
            let expired = activities.filter {
                !Self.hasExtension() || Self.state($0).finished || (Self.state($0).waiting == 0 && Self.state($0).observedAt.addingTimeInterval(MakaActivity.freshness) <= Date())
            }
            await Self.end(expired)
            if Self.hasExtension(), let current = activities.first(where: { !Self.state($0).finished && Self.state($0).observedAt.addingTimeInterval(MakaActivity.freshness) > Date() }) {
                self.scheduleExpiry(Self.state(current).observedAt)
            }
        }
    }

    private func scheduleExpiry(_ observedAt: Date) {
        expiry?.cancel()
        expiry = Task {
            let delay = max(0, observedAt.addingTimeInterval(MakaActivity.freshness).timeIntervalSinceNow)
            do { try await Task.sleep(nanoseconds: UInt64(delay * 1_000_000_000)) }
            catch is CancellationError { return }
            catch { NSLog("Live Activity expiry timer failed: %@", String(describing: error)); return }
            enqueue {
                let expired = Activity<MakaActivity>.activities.filter {
                    !Self.state($0).finished && Self.state($0).waiting == 0 && Self.state($0).observedAt <= observedAt && Self.state($0).observedAt.addingTimeInterval(MakaActivity.freshness) <= Date()
                }
                await Self.end(expired)
            }
        }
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
public func makaLiveActivityUpdate(_ running: Int32, _ waiting: Int32, _ observedAt: Double, _ partial: Bool) {
    guard #available(iOS 16.1, *) else { return }
    Task { @MainActor in
        ActivityManager.shared.update(running: Int(running), waiting: Int(waiting), observedAt: Date(timeIntervalSince1970: observedAt), partial: partial)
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

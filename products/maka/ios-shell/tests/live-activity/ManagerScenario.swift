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
import SwiftUI

@main
struct ManagerScenario: App {
    var body: some Scene {
        WindowGroup {
            Text("Live Activity lifecycle test").task {
                do {
                    try await scenario()
                    print("MANAGER SCENARIO: passed")
                    fflush(stdout)
                    exit(0)
                } catch {
                    print("MANAGER SCENARIO ERROR: \(error)")
                    fflush(stdout)
                    exit(1)
                }
            }
        }
    }

    @MainActor
    func scenario() async throws {
        let mixed = MakaActivity.ContentState(running: 7, waiting: 2, observedAt: Date(), finished: false)
        let runningOnly = MakaActivity.ContentState(running: 3, waiting: 0, observedAt: Date(), finished: false)
        let waitingOnly = MakaActivity.ContentState(running: 0, waiting: 1, observedAt: Date(), finished: false)
        let ended = MakaActivity.ContentState(running: 0, waiting: 0, observedAt: Date(), finished: true)
        guard activityMessages(state: mixed, stale: false, historicalWaiting: false) == [.waiting(2), .running(7)],
              activityMessages(state: runningOnly, stale: false, historicalWaiting: false) == [.running(3)],
              activityMessages(state: waitingOnly, stale: false, historicalWaiting: false) == [.waiting(1)],
              activityMessages(state: mixed, stale: true, historicalWaiting: true) == [.staleWaiting],
              activityMessages(state: runningOnly, stale: true, historicalWaiting: false) == [.stale],
              activityMessages(state: ended, stale: true, historicalWaiting: true) == [.finished],
              ActivityMessage.running(1).localizationKey == "%lld session is running",
              ActivityMessage.running(2).localizationKey == "%lld sessions are running",
              ActivityMessage.waiting(1).localizationKey == "%lld session is waiting",
              ActivityMessage.waiting(2).localizationKey == "%lld sessions are waiting" else { throw Failure.message }
        guard MiniValue(state: mixed, fresh: true) == .waiting(2),
              MiniValue(state: runningOnly, fresh: true) == .running(3),
              MiniValue(state: mixed, fresh: false) == .stale,
              MiniValue(state: ended, fresh: false) == .finished else { throw Failure.miniValue }
        let manager = ActivityManager.shared
        await manager.end().value
        let old = MakaActivity.ContentState(running: 1, waiting: 1, observedAt: Date().addingTimeInterval(-301), finished: false)
        let waiting: Activity<MakaActivity>
        if #available(iOS 16.2, *) {
            waiting = try Activity.request(attributes: MakaActivity(), content: ActivityContent(state: old, staleDate: Date().addingTimeInterval(-1)), pushType: nil)
        } else {
            waiting = try Activity.request(attributes: MakaActivity(), contentState: old, pushType: nil)
        }
        await manager.reconcile().value
        await manager.update(running: 1, waiting: 0, observedAt: Date(), partial: true).value
        guard waiting.contentState.waiting == 1 else { throw Failure.lostWaiting }
        guard waiting.activityState != .ended && waiting.activityState != .dismissed else { throw Failure.lostWaiting }
        await manager.update(running: 0, waiting: 0, observedAt: Date()).value
        guard waiting.activityState == .ended || waiting.activityState == .dismissed else { print("waiting state: \(waiting.activityState)"); throw Failure.waitingNotEnded }
        let expired = MakaActivity.ContentState(running: 1, waiting: 0, observedAt: Date().addingTimeInterval(-301), finished: false)
        let running: Activity<MakaActivity>
        if #available(iOS 16.2, *) {
            running = try Activity.request(attributes: MakaActivity(), content: ActivityContent(state: expired, staleDate: nil), pushType: nil)
        } else {
            running = try Activity.request(attributes: MakaActivity(), contentState: expired, pushType: nil)
        }
        let cleanup = manager.reconcile()
        let refresh = manager.update(running: 2, waiting: 0, observedAt: Date())
        await cleanup.value
        await refresh.value
        guard running.activityState == .ended || running.activityState == .dismissed else { print("running state: \(running.activityState) observed: \(running.contentState.observedAt)"); throw Failure.runningNotEnded }
        guard let fresh = Activity<MakaActivity>.activities.first(where: { $0.activityState == .active }), fresh.contentState.running == 2 else { throw Failure.noActivity }
        await manager.end().value
        let final = MakaActivity.ContentState(running: 0, waiting: 0, observedAt: Date(), finished: true)
        let probe: Activity<MakaActivity>
        if #available(iOS 16.2, *) {
            probe = try Activity.request(attributes: MakaActivity(), content: ActivityContent(state: expired, staleDate: nil), pushType: nil)
            await probe.end(ActivityContent(state: final, staleDate: nil), dismissalPolicy: .default)
            print("ENDED PROBE: after default = \(probe.activityState), listed = \(Activity<MakaActivity>.activities.contains { $0.id == probe.id })")
            await probe.end(nil, dismissalPolicy: .immediate)
        } else {
            probe = try Activity.request(attributes: MakaActivity(), contentState: expired, pushType: nil)
            await probe.end(using: final, dismissalPolicy: .default)
            print("ENDED PROBE: after default = \(probe.activityState), listed = \(Activity<MakaActivity>.activities.contains { $0.id == probe.id })")
            await probe.end(using: nil, dismissalPolicy: .immediate)
        }
        print("ENDED PROBE: after immediate = \(probe.activityState), listed = \(Activity<MakaActivity>.activities.contains { $0.id == probe.id })")
    }
}

enum Failure: Error { case noActivity, lostWaiting, waitingNotEnded, runningNotEnded, miniValue, message }

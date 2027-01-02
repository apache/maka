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
        func eventually(_ failure: Failure, _ matches: () -> Bool) async throws {
            let deadline = Date().addingTimeInterval(5)
            while !matches() {
                guard Date() < deadline else { throw failure }
                try await Task.sleep(for: .milliseconds(50))
            }
        }
        let mixed = MakaActivity.ContentState(running: 7, waiting: 2, observedAt: Date().addingTimeInterval(-290), finished: false)
        let runningOnly = MakaActivity.ContentState(running: 3, waiting: 0, observedAt: Date(), finished: false)
        let waitingOnly = MakaActivity.ContentState(running: 0, waiting: 1, observedAt: Date(), finished: false)
        let ended = MakaActivity.ContentState(running: 0, waiting: 0, observedAt: Date(), finished: true)
        guard activityMessages(state: mixed, historicalWaiting: false) == [.waiting(2), .running(7)],
              activityMessages(state: runningOnly, historicalWaiting: false) == [.running(3)],
              activityMessages(state: waitingOnly, historicalWaiting: false) == [.waiting(1)],
              activityMessages(state: mixed, historicalWaiting: true) == [.staleWaiting],
              mixed.isVisible(at: mixed.observedAt, stale: false),
              !mixed.isVisible(at: mixed.observedAt, stale: true),
              !runningOnly.isVisible(at: runningOnly.observedAt, stale: true),
              waitingOnly.isVisible(at: waitingOnly.observedAt.addingTimeInterval(299), stale: false),
              !waitingOnly.isVisible(at: waitingOnly.observedAt.addingTimeInterval(300), stale: false),
              ended.isVisible(at: ended.observedAt, stale: true),
              activityMessages(state: ended, historicalWaiting: true) == [.finished],
              ActivityMessage.running(1).localizationKey == "%lld session is running",
              ActivityMessage.running(2).localizationKey == "%lld sessions are running",
              ActivityMessage.waiting(1).localizationKey == "%lld session is waiting",
              ActivityMessage.waiting(2).localizationKey == "%lld sessions are waiting" else { throw Failure.message }
        guard runningOnly.publicPresetResource == "Baka-1-working",
              mixed.publicPresetResource == "Baka-1-waiting",
              ended.publicPresetResource == nil,
              MiniValue(state: mixed, fresh: true) == .waiting(2),
              MiniValue(state: runningOnly, fresh: true) == .running(3),
              MiniValue(state: mixed, fresh: false) == .stale,
              MiniValue(state: ended, fresh: false) == .finished else { throw Failure.miniValue }
        let group = MakaActivity.HostGroup(count: 4, waiting: 1, presets: [64, 29, 1])
        var grouped = mixed
        grouped.hostGroup = group
        let encoded = try JSONEncoder().encode(grouped)
        guard try encoded.count + JSONEncoder().encode(MakaActivity()).count < 4096,
              try JSONDecoder().decode(MakaActivity.ContentState.self, from: encoded) == grouped,
              group.resource(at: 0) == "Baka-64-waiting", group.resource(at: 1) == "Baka-29-working",
              MiniValue.digits(99) == "99", MiniValue.digits(100) == "99+" else { throw Failure.message }
        var maximum = mixed
        maximum.avatarPNG = Data((0..<2304).map { UInt8(truncatingIfNeeded: $0) })
        maximum.offlineWaiting = true
        let bytes = try JSONEncoder().encode(maximum).count + JSONEncoder().encode(MakaActivity()).count
        print("Encoded activity with 2304 avatar bytes: \(bytes)")
        guard bytes < 4096 else { throw Failure.message }
        let task = MakaActivity.IslandTask(title: String(repeating: "🚀", count: 12),
                                          computer: String(repeating: "机", count: 9), waiting: true)
        maximum.tasks = [task, task]
        let attributes = MakaActivity()
        try maximum.fitBudget(attributes: attributes)
        guard maximum.tasks?.count == 2, maximum.avatarPNG?.count == 2304,
              try JSONEncoder().encode(maximum).count + JSONEncoder().encode(attributes).count < 4096
        else { throw Failure.message }
        let runningTask = MakaActivity.IslandTask(title: String(repeating: "运", count: 16),
                                                 computer: task.computer, waiting: false)
        for (escaped, expected) in [(510, [task]), (590, nil)] {
            let photo = Data(repeating: 255, count: escaped) + Data(repeating: 0, count: 2304 - escaped)
            var limited = mixed
            limited.avatarPNG = photo
            limited.tasks = [task, runningTask]
            try limited.fitBudget(attributes: attributes)
            var retained = mixed
            retained.avatarPNG = photo
            retained.tasks = expected
            guard limited == retained,
                  try JSONEncoder().encode(limited).count + JSONEncoder().encode(attributes).count < 4096
            else { throw Failure.message }
        }
        maximum.avatarPNG = Data(repeating: 255, count: 2304)
        try maximum.fitBudget(attributes: attributes)
        guard try JSONEncoder().encode(maximum).count + JSONEncoder().encode(attributes).count < 4096
        else { throw Failure.message }
        let manager = ActivityManager.shared
        await manager.end().value
        let old = MakaActivity.ContentState(running: 1, waiting: 1, observedAt: Date().addingTimeInterval(-301), finished: false)
        func request(_ state: MakaActivity.ContentState) throws -> Activity<MakaActivity> {
            if #available(iOS 16.2, *) {
                return try Activity.request(attributes: MakaActivity(), content: ActivityContent(state: state, staleDate: state.expiresAt), pushType: nil)
            }
            return try Activity.request(attributes: MakaActivity(), contentState: state, pushType: nil)
        }
        let staleWaiting = try request(old)
        await manager.reconcile().value
        try await eventually(.waitingNotEnded) { staleWaiting.activityState == .ended || staleWaiting.activityState == .dismissed }
        var restored = mixed
        restored.avatarPNG = Data([1, 2, 3])
        restored.tasks = [task]
        let waiting = try request(restored)
        await manager.reconcile().value
        try await eventually(.notUpdated) {
            waiting.contentState.avatarPNG == nil && waiting.contentState.observedAt == mixed.observedAt
        }
        guard waiting.contentState.tasks == nil else { throw Failure.message }
        await manager.setDetailsAllowed(true).value
        await manager.update(running: 7, waiting: 2, observedAt: mixed.observedAt, avatarPreset: 29, tasks: [task]).value
        try await eventually(.notUpdated) { waiting.contentState.tasks == [task] }
        let queued = manager.update(running: 7, waiting: 2, observedAt: mixed.observedAt, avatarPreset: 29, tasks: [task])
        await manager.setDetailsAllowed(false).value
        await queued.value
        try await eventually(.notUpdated) {
            waiting.contentState.tasks == nil && waiting.contentState.avatarPreset == 29 &&
            waiting.contentState.observedAt == mixed.observedAt
        }
        await manager.update(running: 7, waiting: 2, observedAt: mixed.observedAt, tasks: [task]).value
        try await eventually(.notUpdated) { waiting.contentState.avatarPreset == nil && waiting.contentState.tasks == nil }
        await manager.update(running: 7, waiting: 2, observedAt: mixed.observedAt, hostGroup: group).value
        try await eventually(.notUpdated) { waiting.contentState.hostGroup == group }
        await manager.reconcile(hidePortrait: true).value
        try await eventually(.notUpdated) { waiting.contentState.hostGroup == nil }
        await manager.update(running: 7, waiting: 2, observedAt: mixed.observedAt, partial: true, hostGroup: group).value
        guard waiting.contentState.hostGroup == nil else { throw Failure.message }
        let freshWork = Date()
        await manager.update(running: 1, waiting: 0, observedAt: freshWork, partial: true, avatarPreset: 29).value
        try await eventually(.lostWaiting) {
            let state = waiting.contentState
            return state.running == 1 && !state.hasWaiting && state.observedAt == freshWork &&
                state.avatarPreset == nil && state.avatarPNG == nil && state.publicPresetResource == "Baka-1-working" &&
                state.expiresAt == freshWork.addingTimeInterval(MakaActivity.freshness) &&
                activityMessages(state: state, historicalWaiting: false) == [.running(1)]
        }
        await manager.update(running: 1, waiting: 0, observedAt: freshWork, partial: true,
                             devicePortrait: true, avatarPreset: 29).value
        try await eventually(.notUpdated) {
            waiting.contentState.presetResource == "Baka-29-working" && waiting.contentState.observedAt == freshWork
        }
        await manager.update(running: 0, waiting: 0, observedAt: Date(), partial: true,
                             devicePortrait: true, avatarPreset: 29).value
        try await eventually(.lostWaiting) {
            let state = waiting.contentState
            return state.historicalOnly && state.publicPresetResource == nil && state.expiresAt == mixed.expiresAt &&
                state.avatarPreset == nil && state.avatarPNG == nil &&
                activityMessages(state: state, historicalWaiting: false) == [.staleWaiting]
        }
        guard waiting.activityState != .ended && waiting.activityState != .dismissed else { throw Failure.lostWaiting }
        await manager.update(running: 0, waiting: 0, observedAt: Date()).value
        try await eventually(.waitingNotEnded) { waiting.activityState == .ended || waiting.activityState == .dismissed }
        await manager.update(running: 0, waiting: 2, observedAt: Date(), partial: true).value
        guard let online = Activity<MakaActivity>.activities.first(where: { $0.contentState.waiting == 2 }) else { throw Failure.noActivity }
        await manager.update(running: 3, waiting: 0, observedAt: Date(), partial: true).value
        try await eventually(.lostWaiting) { online.contentState.running == 3 && !online.contentState.hasWaiting }
        let observedAt = online.contentState.observedAt
        await manager.update(running: 3, waiting: 0, observedAt: observedAt, avatarPreset: 29).value
        try await eventually(.notUpdated) {
            let state = online.contentState
            return state.presetResource == "Baka-29-working" && state.avatarPNG == nil && state.observedAt == observedAt
        }
        await manager.reconcile(hidePortrait: true).value
        try await eventually(.notUpdated) {
            let state = online.contentState
            return online.activityState == .active && state.avatarPreset == nil &&
                state.avatarPNG == nil && state.observedAt == observedAt && state.running == 3
        }
        await manager.update(running: 3, waiting: 1, observedAt: observedAt, avatarPreset: 29).value
        try await eventually(.notUpdated) { online.contentState.presetResource == "Baka-29-waiting" }
        let png = UIGraphicsImageRenderer(size: CGSize(width: 8, height: 8)).pngData { context in
            UIColor.blue.setFill()
            context.fill(CGRect(x: 0, y: 0, width: 8, height: 8))
        }
        await manager.update(running: 3, waiting: 0, observedAt: observedAt, avatarPNG: png).value
        try await eventually(.notUpdated) { online.contentState.avatarPNG == png && online.contentState.avatarPreset == nil }
        await manager.update(running: 3, waiting: 0, observedAt: observedAt, partial: true, avatarPNG: png).value
        try await eventually(.notUpdated) { online.contentState.avatarPNG == nil }
        await manager.update(running: 3, waiting: 0, observedAt: observedAt, partial: true,
                             devicePortrait: true, avatarPNG: png).value
        try await eventually(.notUpdated) {
            online.contentState.avatarPNG == png && online.contentState.observedAt == observedAt
        }
        await manager.update(running: 0, waiting: 0, observedAt: Date(), partial: true, offlineWaiting: true).value
        try await eventually(.lostWaiting) {
            let state = online.contentState
            return state.avatarPNG == nil && state.historicalOnly && !state.finished && MiniValue(state: state, fresh: true) == .stale
        }
        await manager.update(running: 0, waiting: 0, observedAt: Date(), partial: true).value
        try await eventually(.waitingNotEnded) {
            (online.activityState == .ended || online.activityState == .dismissed) && !online.contentState.finished
        }
        let obsolete = try request(old)
        await manager.update(running: 1, waiting: 0, observedAt: Date(), partial: true).value
        try await eventually(.waitingNotEnded) {
            obsolete.activityState == .ended || obsolete.activityState == .dismissed
        }
        await manager.end().value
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
        await manager.update(running: 0, waiting: 1, observedAt: Date().addingTimeInterval(-298)).value
        guard let expiring = Activity<MakaActivity>.activities.first(where: { $0.activityState == .active && $0.contentState.waiting == 1 }) else { throw Failure.noActivity }
        await manager.update(running: 0, waiting: 0, observedAt: Date(), partial: true, offlineWaiting: true).value
        try await eventually(.waitingNotEnded) { expiring.activityState == .ended || expiring.activityState == .dismissed }
        await manager.update(running: 3, waiting: 0, observedAt: Date().addingTimeInterval(-298)).value
        guard let renewed = Activity<MakaActivity>.activities.first(where: { $0.activityState == .active && $0.contentState.running == 3 }) else { throw Failure.noActivity }
        await manager.update(running: 4, waiting: 0, observedAt: Date()).value
        await manager.update(running: 0, waiting: 0, observedAt: old.observedAt).value
        try await Task.sleep(for: .seconds(2.5))
        guard renewed.activityState == .active, renewed.contentState.running == 4 else { throw Failure.noActivity }

        // ActivityKit can end an activity while its last snapshot still describes running work.
        if #available(iOS 16.2, *) {
            await renewed.end(nil, dismissalPolicy: .default)
        } else {
            await renewed.end(using: nil, dismissalPolicy: .default)
        }
        try await eventually(.notRetained) {
            Activity<MakaActivity>.activities.contains {
                $0.id == renewed.id && $0.activityState == .ended && !$0.contentState.finished
            }
        }
        await manager.update(running: 5, waiting: 0, observedAt: Date()).value
        guard let replacement = Activity<MakaActivity>.activities.first(where: { $0.activityState == .active }),
              replacement.id != renewed.id, replacement.contentState.running == 5 else { throw Failure.notReplaced }
        try await eventually(.notDismissed) {
            !Activity<MakaActivity>.activities.contains { $0.id == renewed.id }
        }
        await manager.update(running: 0, waiting: 1, observedAt: Date()).value
        try await eventually(.notUpdated) {
            replacement.activityState == .active && replacement.contentState.waiting == 1
        }
        await manager.end().value
    }
}

enum Failure: Error {
    case noActivity, lostWaiting, waitingNotEnded, runningNotEnded, miniValue, message
    case notRetained, notReplaced, notDismissed, notUpdated
}

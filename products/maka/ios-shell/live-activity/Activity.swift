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
struct MakaActivity: ActivityAttributes {
    struct IslandTask: Codable, Hashable {
        let title: String
        let computer: String
        let waiting: Bool
    }

    struct HostGroup: Codable, Hashable {
        let count: Int
        let waiting: Int
        let presets: [UInt8]

        func resource(at index: Int) -> String {
            let expression = index < waiting ? "waiting" : "working"
            return "Baka-\(presets[index])-\(expression)"
        }
    }

    var startedAt = Date()
    static let freshness: TimeInterval = 300

    struct ContentState: Codable, Hashable {
        var running: Int
        var waiting: Int
        var observedAt: Date
        var finished: Bool
        var offlineWaiting: Bool?
        var avatarPreset: UInt8?
        private var expression: String { waiting > 0 ? "waiting" : "working" }
        var presetResource: String? { avatarPreset.map { "Baka-\($0)-\(expression)" } }
        var publicPresetResource: String? {
            guard !finished, running > 0 || waiting > 0 else { return nil }
            return "Baka-1-\(expression)"
        }
        var avatarPNG: Data?
        var hostGroup: HostGroup?
        var tasks: [IslandTask]?
        var expiresAt: Date { observedAt.addingTimeInterval(MakaActivity.freshness) }

        mutating func fitBudget(attributes: MakaActivity) throws {
            let encoder = JSONEncoder()
            let available = 4096 - (try encoder.encode(attributes).count)
            while try encoder.encode(self).count >= available {
                guard let rows = tasks else {
                    avatarPNG = nil
                    return
                }
                tasks = rows.count > 1 ? Array(rows.dropLast()) : nil
            }
        }

        func isVisible(at now: Date, stale: Bool) -> Bool {
            finished || (!stale && now < expiresAt)
        }

        var hasWaiting: Bool { waiting > 0 || offlineWaiting == true }
        var historicalOnly: Bool { offlineWaiting == true && running + waiting == 0 }
    }
}

@available(iOS 16.1, *)
enum MiniValue: Equatable {
    case finished, stale, running(Int), waiting(Int)

    static func digits(_ count: Int) -> String { count > 99 ? "99+" : String(count) }

    init(state: MakaActivity.ContentState, fresh: Bool) {
        if state.finished { self = .finished }
        else if !fresh || state.historicalOnly { self = .stale }
        else if state.waiting > 0 { self = .waiting(state.waiting) }
        else { self = .running(state.running) }
    }
}

@available(iOS 16.1, *)
enum ActivityMessage: Identifiable, Equatable {
    case running(Int), waiting(Int), finished, staleWaiting

    enum Kind { case running, waiting, finished, staleWaiting }

    var id: Kind {
        switch self {
        case .running: .running
        case .waiting: .waiting
        case .finished: .finished
        case .staleWaiting: .staleWaiting
        }
    }

    var count: Int? {
        switch self {
        case .running(let count), .waiting(let count): count
        case .finished, .staleWaiting: nil
        }
    }

    var localizationKey: String {
        switch self {
        case .running(1): "%lld session is running"
        case .running: "%lld sessions are running"
        case .waiting(1): "%lld session is waiting"
        case .waiting: "%lld sessions are waiting"
        case .finished: "No active sessions"
        case .staleWaiting: "Attention was needed at last sync"
        }
    }
}

@available(iOS 16.1, *)
func activityMessages(state: MakaActivity.ContentState, historicalWaiting: Bool) -> [ActivityMessage] {
    if state.finished { return [.finished] }
    if historicalWaiting || state.historicalOnly { return [.staleWaiting] }
    var messages: [ActivityMessage] = []
    if state.waiting > 0 { messages.append(.waiting(state.waiting)) }
    else if state.offlineWaiting == true { messages.append(.staleWaiting) }
    if state.running > 0 { messages.append(.running(state.running)) }
    return messages.isEmpty ? [.finished] : messages
}

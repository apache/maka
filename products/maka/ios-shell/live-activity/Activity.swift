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
    struct ContentState: Codable, Hashable {
        var running: Int
        var waiting: Int
        var observedAt: Date
        var finished: Bool
    }
}

@available(iOS 16.1, *)
enum MiniValue: Equatable {
    case finished, stale, running(Int), waiting(Int)

    init(state: MakaActivity.ContentState, fresh: Bool) {
        if state.finished { self = .finished }
        else if !fresh { self = .stale }
        else if state.waiting > 0 { self = .waiting(state.waiting) }
        else { self = .running(state.running) }
    }
}

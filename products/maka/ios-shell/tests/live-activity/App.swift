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

import SwiftUI

@main
struct DemoApp: App {
    @State private var status = "No activity"
    var body: some Scene {
        WindowGroup {
            VStack(spacing: 20) {
                Text("Live Activity simulator demo").font(.headline)
                Text(status)
                Button("Running") { update(running: 3, waiting: 0) }
                Button("Waiting") { update(running: 0, waiting: 1) }
                Button("No active sessions") { update(running: 0, waiting: 0) }
                Button("Clear") { Task { await ActivityManager.shared.end().value; status = "Cleared" } }
            }
            .onOpenURL { url in
                if url.scheme == "maka-live-demo" && url.host == "activity" { status = "Opened activity entry" }
            }
            .task {
                if ProcessInfo.processInfo.arguments.contains("--show-waiting") { update(running: 0, waiting: 1) }
                if ProcessInfo.processInfo.arguments.contains("--show-running") { update(running: 3, waiting: 0) }
            }
        }
    }

    @MainActor
    private func update(running: Int, waiting: Int) {
        Task {
            await ActivityManager.shared.update(running: running, waiting: waiting, observedAt: Date()).value
            status = "Synthetic: \(running) running, \(waiting) waiting"
        }
    }
}

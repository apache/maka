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
struct NoExtensionScenario: App {
    var body: some Scene {
        WindowGroup {
            Text("Missing extension test").task {
                await ActivityManager.shared.end().value
                await ActivityManager.shared.update(running: 1, waiting: 1, observedAt: Date()).value
                guard Activity<MakaActivity>.activities.isEmpty else {
                    print("MISSING EXTENSION: unexpected activity")
                    fflush(stdout)
                    exit(1)
                }
                print("MISSING EXTENSION: passed")
                fflush(stdout)
                exit(0)
            }
        }
    }
}

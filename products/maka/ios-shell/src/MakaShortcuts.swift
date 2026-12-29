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

import AppIntents
import Foundation

@available(iOS 16.0, *)
struct NewChatIntent: AppIntent {
    static let title: LocalizedStringResource = "New Chat"
    static let openAppWhenRun = true
    static let authenticationPolicy: IntentAuthenticationPolicy = .requiresAuthentication

    @MainActor
    func perform() async throws -> some IntentResult {
        maka_open_chats(true)
        return .result()
    }
}

@available(iOS 16.0, *)
struct OpenChatsIntent: AppIntent {
    static let title: LocalizedStringResource = "Chats"
    static let openAppWhenRun = true
    static let authenticationPolicy: IntentAuthenticationPolicy = .requiresAuthentication

    @MainActor
    func perform() async throws -> some IntentResult {
        maka_open_chats(false)
        return .result()
    }
}

@available(iOS 16.0, *)
struct MakaShortcuts: AppShortcutsProvider {
    static var appShortcuts: [AppShortcut] {
        AppShortcut(
            intent: NewChatIntent(),
            phrases: ["Start a new chat in \(.applicationName)"],
            shortTitle: "New Chat",
            systemImageName: "square.and.pencil"
        )
        AppShortcut(
            intent: OpenChatsIntent(),
            phrases: ["Show my chats in \(.applicationName)"],
            shortTitle: "Chats",
            systemImageName: "bubble.left.and.bubble.right"
        )
        AppShortcut(
            intent: AskBakaIntent(),
            phrases: ["Ask Baka in \(.applicationName)"],
            shortTitle: "Ask Baka",
            systemImageName: "sparkles"
        )
    }
}

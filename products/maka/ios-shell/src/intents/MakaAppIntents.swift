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
import UIKit

@available(iOS 16.0, *)
enum MakaIntentError: Error, CustomLocalizedStringResourceConvertible, Sendable {
    case bridgeUnavailable
    case notPaired
    case hostOffline(String)
    case ambiguousHost(String)
    case emptyQuestion
    case executionFailed(String)

    var localizedStringResource: LocalizedStringResource {
        switch self {
        case .bridgeUnavailable:
            return "Maka is still starting up. Open Maka once and try again."
        case .notPaired:
            return "No paired computer is available. Open Maka to pair a computer first."
        case .hostOffline(let detail):
            return LocalizedStringResource(stringLiteral: detail)
        case .ambiguousHost(let detail):
            return LocalizedStringResource(stringLiteral: detail)
        case .emptyQuestion:
            return "Please say or enter a question for Baka."
        case .executionFailed(let detail):
            return LocalizedStringResource(stringLiteral: detail)
        }
    }
}

@available(iOS 16.0, *)
struct MakaSessionEntity: AppEntity, Identifiable, Hashable, Sendable {
    static let typeDisplayRepresentation = TypeDisplayRepresentation(name: "Maka Session")
    static let defaultQuery = MakaSessionQuery()

    let id: String
    let title: String
    let hostName: String
    let isBaka: Bool

    var displayRepresentation: DisplayRepresentation {
        DisplayRepresentation(
            title: "\(title)",
            subtitle: "\(hostName)",
            image: .init(systemName: isBaka ? "sparkles" : "bubble.left.and.bubble.right")
        )
    }
}

@available(iOS 16.0, *)
struct MakaSessionQuery: EntityStringQuery, Sendable {
    private static func isUnlockedForSessionQuery() async -> Bool {
        // EntityQuery has no authenticationPolicy; guard against lock-screen
        // enumeration of private session titles when protected data is locked.
        await MainActor.run {
            UIApplication.shared.isProtectedDataAvailable
        }
    }

    func entities(for identifiers: [MakaSessionEntity.ID]) async throws -> [MakaSessionEntity] {
        guard !identifiers.isEmpty, await Self.isUnlockedForSessionQuery() else { return [] }
        let payload = try JSONEncoder().encode(identifiers)
        let json = String(decoding: payload, as: UTF8.self)
        let response: SessionListResponse = try await MakaIntentsFFI.call { ctx, cb in
            json.withCString { ptr in
                maka_intents_resolve_sessions(ptr, ctx, cb)
            }
        }
        return response.sessions.map(MakaSessionEntity.init(dto:))
    }

    func entities(matching string: String) async throws -> [MakaSessionEntity] {
        guard await Self.isUnlockedForSessionQuery() else { return [] }
        let trimmed = string.trimmingCharacters(in: .whitespacesAndNewlines)
        let response: SessionListResponse = try await MakaIntentsFFI.call { ctx, cb in
            trimmed.withCString { ptr in
                maka_intents_list_sessions(ptr, ctx, cb)
            }
        }
        return response.sessions.map(MakaSessionEntity.init(dto:))
    }

    func suggestedEntities() async throws -> [MakaSessionEntity] {
        guard await Self.isUnlockedForSessionQuery() else { return [] }
        let response: SessionListResponse = try await MakaIntentsFFI.call { ctx, cb in
            maka_intents_list_sessions(nil, ctx, cb)
        }
        return response.sessions.map(MakaSessionEntity.init(dto:))
    }
}

@available(iOS 16.0, *)
struct AskBakaIntent: AppIntent {
    static let title: LocalizedStringResource = "Ask Baka"
    static let description = IntentDescription(
        "Ask Baka a question by voice or text. Replies within 10 seconds are spoken directly; longer tasks continue in Maka."
    )
    static let openAppWhenRun = false
    static let authenticationPolicy: IntentAuthenticationPolicy = .requiresAuthentication

    @Parameter(
        title: "Question",
        requestValueDialog: IntentDialog("What would you like to ask Baka?")
    )
    var question: String

    @Parameter(
        title: "Session",
        description: "Leave empty to reuse your resident Baka session."
    )
    var session: MakaSessionEntity?

    static var parameterSummary: some ParameterSummary {
        Summary("Ask Baka \(\.$question)") {
            \.$session
        }
    }

    func perform() async throws -> some IntentResult & ReturnsValue<String> & ProvidesDialog {
        let trimmed = question.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty else {
            throw MakaIntentError.emptyQuestion
        }
        let request = AskBakaRequestDTO(
            question: trimmed,
            sessionEntityId: session?.id
        )
        let encoded = try JSONEncoder().encode(request)
        let json = String(decoding: encoded, as: UTF8.self)
        let outcome: AskBakaOutcomeDTO = try await MakaIntentsFFI.call { ctx, cb in
            json.withCString { ptr in
                maka_intents_ask_baka(ptr, 10_000, ctx, cb)
            }
        }
        switch outcome.kind {
        case "completed":
            let spoken = outcome.spokenReply ?? outcome.displayReply ?? ""
            let display = outcome.displayReply ?? spoken
            return .result(value: display, dialog: IntentDialog(stringLiteral: spoken))
        case "deferred":
            let dialog = outcome.spokenReply
                ?? "Baka is still working on your request. Open Maka to follow progress."
            let value = outcome.displayReply ?? dialog
            return .result(value: value, dialog: IntentDialog(stringLiteral: dialog))
        case "error":
            throw MakaIntentsFFI.mapError(code: outcome.errorCode, message: outcome.errorMessage)
        default:
            throw MakaIntentError.executionFailed("Baka could not complete the request.")
        }
    }
}

@available(iOS 16.0, *)
struct SessionDTO: Decodable, Sendable {
    let id: String
    let title: String
    let hostName: String
    let isBaka: Bool
}

@available(iOS 16.0, *)
extension MakaSessionEntity {
    init(dto: SessionDTO) {
        self.init(id: dto.id, title: dto.title, hostName: dto.hostName, isBaka: dto.isBaka)
    }
}

@available(iOS 16.0, *)
struct SessionListResponse: Decodable, Sendable {
    let sessions: [SessionDTO]
}

@available(iOS 16.0, *)
private struct AskBakaRequestDTO: Encodable, Sendable {
    let question: String
    let sessionEntityId: String?
}

@available(iOS 16.0, *)
struct AskBakaOutcomeDTO: Decodable, Sendable {
    let kind: String
    let spokenReply: String?
    let displayReply: String?
    let rootId: String?
    let sessionId: String?
    let errorCode: String?
    let errorMessage: String?
}

@available(iOS 16.0, *)
private final class CallbackBox: @unchecked Sendable {
    let continuation: CheckedContinuation<String, Never>
    init(_ continuation: CheckedContinuation<String, Never>) {
        self.continuation = continuation
    }
}

@available(iOS 16.0, *)
private func makaIntentTrampoline(
    _ context: UnsafeMutableRawPointer?,
    _ json: UnsafePointer<CChar>
) {
    guard let context else { return }
    // Ownership transfers back from Rust once per FFI call.
    let box = Unmanaged<CallbackBox>.fromOpaque(context).takeRetainedValue()
    let payload = String(cString: json)
    box.continuation.resume(returning: payload)
}

@available(iOS 16.0, *)
enum MakaIntentsFFI {
    static func call<T: Decodable>(
        _ invoke: (UnsafeMutableRawPointer, @escaping MakaIntentCallback) -> Void
    ) async throws -> T {
        let raw = await withCheckedContinuation { (continuation: CheckedContinuation<String, Never>) in
            let box = CallbackBox(continuation)
            let opaque = Unmanaged.passRetained(box).toOpaque()
            invoke(opaque, makaIntentTrampoline)
        }
        return try JSONDecoder().decode(T.self, from: Data(raw.utf8))
    }

    static func mapError(code: String?, message: String?) -> MakaIntentError {
        switch code {
        case "bridge_unavailable":
            return .bridgeUnavailable
        case "not_paired":
            return .notPaired
        case "host_offline":
            return .hostOffline(
                message ?? "Your paired Maka computer could not be reached right now."
            )
        case "ambiguous_host":
            return .ambiguousHost(
                message ?? "Multiple Maka computers are available. Choose a Session to pick which computer to ask."
            )
        case "empty_question":
            return .emptyQuestion
        default:
            return .executionFailed(
                message ?? "Baka could not complete the request. Open Maka to check the session."
            )
        }
    }
}

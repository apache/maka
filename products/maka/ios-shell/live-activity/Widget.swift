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
import WidgetKit

@main
struct MakaLiveWidget: Widget {
    var body: some WidgetConfiguration {
        ActivityConfiguration(for: MakaActivity.self) { context in
            Group {
                if isVisible(context) {
                    ActivityCard(state: context.state, startedAt: context.attributes.startedAt,
                                 historicalWaiting: historicalWaiting(context))
                } else {
                    RestingMark(size: 28).frame(maxWidth: .infinity).padding()
                }
            }
            .activityBackgroundTint(ActivityPhase.surface)
            .widgetURL(URL(string: "maka://activity"))
        } dynamicIsland: { context in
            let visible = isVisible(context)
            return DynamicIsland {
                DynamicIslandExpandedRegion(.leading) {
                    if visible { MakaSignature(phase: ActivityPhase(context.state)) }
                }
                DynamicIslandExpandedRegion(.trailing) {
                    if visible {
                        ActivityAvatar(state: context.state, fresh: !historicalWaiting(context), placement: .large)
                            .frame(width: 40, height: 40).privacySensitive()
                    }
                }
                DynamicIslandExpandedRegion(.bottom) {
                    if visible {
                        ActivityDetails(state: context.state, historicalWaiting: historicalWaiting(context))
                            .frame(maxWidth: .infinity, alignment: .leading)
                            .padding(.horizontal, 10)
                            .padding(.bottom, 6)
                    } else {
                        RestingMark(size: 24)
                    }
                }
            } compactLeading: {
                if visible {
                    ActivityAvatar(state: context.state, fresh: miniFresh(context), placement: .compact)
                        .frame(width: 17, height: 17).privacySensitive()
                } else {
                    RestingMark(size: 17)
                }
            } compactTrailing: {
                if visible {
                    MiniCount(state: context.state, fresh: miniFresh(context))
                        .foregroundStyle(ActivityPhase(context.state).tint(fresh: miniFresh(context)))
                        .privacySensitive()
                }
            } minimal: {
                if visible {
                    ActivityAvatar(state: context.state, fresh: miniFresh(context), placement: .minimal)
                        .frame(width: 18, height: 18).privacySensitive()
                } else {
                    RestingMark(size: 18)
                }
            }
            .widgetURL(URL(string: "maka://activity"))
        }
    }
}

private struct RestingMark: View {
    let size: CGFloat

    var body: some View {
        MakaMark(lineWidth: size / 10)
        .frame(width: size, height: size)
        .foregroundStyle(.white.opacity(0.55))
        .accessibilityElement(children: .ignore)
        .accessibilityLabel(Text("Open Maka"))
    }
}

private func historicalWaiting(_ context: ActivityViewContext<MakaActivity>) -> Bool {
    if context.state.historicalOnly { return true }
    guard context.state.waiting > 0 else { return false }
    if #available(iOS 16.2, *) { return false }
    return true
}

private func isVisible(_ context: ActivityViewContext<MakaActivity>) -> Bool {
    let stale: Bool
    if #available(iOS 16.2, *) { stale = context.isStale } else { stale = false }
    return context.state.isVisible(at: Date(), stale: stale)
}

private struct ActivityCard: View {
    @Environment(\.isLuminanceReduced) private var dimmed
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    let state: MakaActivity.ContentState
    let startedAt: Date
    let historicalWaiting: Bool

    var body: some View {
        let phase = ActivityPhase(state)
        let fresh = !historicalWaiting
        let tint = phase.tint(fresh: fresh)
        let expires = state.expiresAt
        HStack(spacing: 12) {
            VStack(alignment: .leading, spacing: 6) {
                HStack(spacing: 10) {
                    MakaSignature(phase: phase)
                    if #available(iOS 16.2, *), fresh, !state.finished, !dimmed,
                       !reduceMotion, startedAt < expires {
                        Text(timerInterval: startedAt...expires, countsDown: false)
                            .font(.subheadline.monospacedDigit().weight(.medium))
                            .foregroundStyle(tint)
                            .privacySensitive()
                    }
                }
                ActivityDetails(state: state, historicalWaiting: historicalWaiting)
            }
            Spacer(minLength: 0)
            ActivityAvatar(state: state, fresh: fresh, placement: .large)
                .frame(width: 44, height: 44).privacySensitive()
        }
        .padding()
        .foregroundStyle(.white)
        .background(alignment: .trailing) {
            MakaGlow(tint: tint).privacySensitive()
        }
        .clipped()
    }
}

private struct ActivityDetails: View {
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @Environment(\.isLuminanceReduced) private var dimmed
    let state: MakaActivity.ContentState
    let historicalWaiting: Bool

    var body: some View {
        let messages = activityMessages(state: state, historicalWaiting: historicalWaiting)
        let motion = !reduceMotion && !dimmed
        VStack(alignment: .leading, spacing: 4) {
            ForEach(messages) { message in
                ActivityMessageText(message: message)
                    .font(.headline)
                    .fixedSize(horizontal: false, vertical: true)
                    .transition(motion ? .push(from: .bottom) : .identity)
            }
            if !state.historicalOnly {
                (Text(LocalizedStringKey(historicalWaiting ? "Last observed" : "Observed at"))
                    + Text(" ") + Text(state.observedAt, style: .time))
                    .font(.caption)
                    .foregroundStyle(.white.opacity(0.72))
                    .fixedSize(horizontal: false, vertical: true)
            }
        }
        .animation(motion ? .easeInOut(duration: 0.32) : nil, value: messages)
        .privacySensitive()
    }
}

private struct ActivityMessageText: View {
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @Environment(\.isLuminanceReduced) private var reducedLuminance
    let message: ActivityMessage

    var body: some View {
        if let count = message.count, #available(iOS 17.0, *), !reduceMotion, !reducedLuminance {
            text.contentTransition(.numericText(value: Double(count)))
                .animation(.easeInOut(duration: 0.25), value: count)
        } else {
            text
        }
    }

    private var text: Text {
        let localized = NSLocalizedString(message.localizationKey, comment: "")
        guard let count = message.count else { return Text(localized) }
        return Text(String(format: localized, locale: Locale.current, Int64(count)))
    }
}

private struct MakaGlow: View {
    @Environment(\.isLuminanceReduced) private var reducedLuminance
    @Environment(\.redactionReasons) private var redaction
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    let tint: Color

    var body: some View {
        if !reducedLuminance && redaction.isEmpty {
            // Match the two diagonals of the mark, independent of card aspect ratio.
            let fold = Gradient(stops: [
                .init(color: .clear, location: 0.30),
                .init(color: tint.opacity(0.16), location: 0.49),
                .init(color: .clear, location: 0.53),
            ])
            ZStack {
                LinearGradient(gradient: fold, startPoint: UnitPoint(x: 0, y: 0.19),
                               endPoint: UnitPoint(x: 1, y: 0.81))
                LinearGradient(gradient: fold, startPoint: UnitPoint(x: 0.24, y: 0.81),
                               endPoint: UnitPoint(x: 1.24, y: 0.19))
                    .opacity(0.55)
                RadialGradient(colors: [tint.opacity(0.32), tint.opacity(0.12), .clear],
                               center: UnitPoint(x: 0.78, y: 0.5), startRadius: 0, endRadius: 68)
            }
            .animation(reduceMotion ? nil : .easeInOut(duration: 0.4), value: tint)
            .frame(width: 168, height: 168)
            .mask(LinearGradient(colors: [.clear, .white, .white], startPoint: .leading, endPoint: .trailing))
            .accessibilityHidden(true)
        }
    }
}

private enum ActivityPhase: Hashable {
    case running, waiting, finished

    static let surface = Color(red: 0.035, green: 0.045, blue: 0.065)

    func tint(fresh: Bool) -> Color {
        guard fresh || self == .finished else { return Color(white: 0.77) }
        switch self {
        case .running: return Color(red: 0.40, green: 0.94, blue: 0.81)
        case .waiting: return Color(red: 1, green: 0.77, blue: 0.40)
        case .finished: return Color(red: 0.56, green: 0.77, blue: 1)
        }
    }

    init(_ state: MakaActivity.ContentState) {
        self = state.finished ? .finished : state.historicalOnly || state.waiting > 0 ? .waiting : .running
    }
}

private struct MakaSignature: View {
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @Environment(\.isLuminanceReduced) private var reducedLuminance
    let phase: ActivityPhase

    var body: some View {
        HStack(spacing: 5) {
            ZStack {
                ForEach(0..<5) { index in
                    MakaMarkStroke(index: index)
                        .stroke(style: StrokeStyle(lineWidth: 1.5, lineCap: .round, lineJoin: .round))
                        .id(phase)
                        .transition(motion ? .opacity.combined(with: .move(edge: .leading)) : .identity)
                        .animation(motion ? .easeOut(duration: 0.25).delay(Double(index) * 0.04) : nil, value: phase)
                }
            }
            .frame(width: 16, height: 16)
            Text("Maka").font(.headline)
        }
        .accessibilityElement(children: .combine)
    }

    private var motion: Bool {
        if #available(iOS 17.0, *) { return !reduceMotion && !reducedLuminance }
        return false
    }
}

private let makaMarkStrokes: [(CGFloat, CGFloat, CGFloat, CGFloat)] = [
    (6.1, 1.3, 9.9, 1.3), (1.35, 14.35, 8, 3.55), (8, 3.55, 14.65, 14.35),
    (4.95, 8.5, 8, 13.6), (8, 13.6, 11.05, 8.5),
]

private struct MakaMarkStroke: Shape {
    let index: Int

    func path(in rect: CGRect) -> Path {
        let (x1, y1, x2, y2) = makaMarkStrokes[index]
        var path = Path()
        path.move(to: CGPoint(x: rect.minX + rect.width * x1 / 16, y: rect.minY + rect.height * y1 / 16))
        path.addLine(to: CGPoint(x: rect.minX + rect.width * x2 / 16, y: rect.minY + rect.height * y2 / 16))
        return path
    }
}

private func miniFresh(_ context: ActivityViewContext<MakaActivity>) -> Bool {
    if #available(iOS 16.2, *) { return !context.state.historicalOnly }
    return false
}

private struct MiniCount: View {
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @Environment(\.isLuminanceReduced) private var reducedLuminance
    let state: MakaActivity.ContentState
    let fresh: Bool

    var body: some View {
        switch MiniValue(state: state, fresh: fresh) {
        case .finished:
            Text("zZ")
                .font(.system(size: 11, weight: .semibold, design: .rounded))
                .accessibilityLabel(Text("No active sessions"))
        case .stale:
            Text("–").accessibilityLabel(Text("Last observed"))
        case .running(let count):
            number(count, key: "Running: %lld")
        case .waiting(let count):
            number(count, key: "Waiting: %lld")
        }
    }

    @ViewBuilder
    private func number(_ count: Int, key: String) -> some View {
        let label = Text(String(format: NSLocalizedString(key, comment: ""), Int64(count)))
        let value = Text("\(count)")
            .font(.system(.caption, design: .rounded).weight(.semibold))
            .monospacedDigit()
            .minimumScaleFactor(0.75)
            .accessibilityLabel(label)
        if #available(iOS 17.0, *), !reduceMotion, !reducedLuminance {
            value.contentTransition(.numericText(value: Double(count)))
                .animation(.easeInOut(duration: 0.25), value: count)
        } else {
            value
        }
    }
}

private func accessibilityKey(phase: ActivityPhase, fresh: Bool) -> String {
    if phase == .finished { return "No active sessions" }
    if !fresh { return phase == .waiting ? "Attention was needed at last sync" : "Activity at last sync" }
    return phase == .waiting ? "Sessions are waiting" : "Sessions are running"
}

private struct ActivityAvatar: View {
    @Environment(\.redactionReasons) private var redaction
    let state: MakaActivity.ContentState
    let fresh: Bool
    enum Placement { case compact, minimal, large }
    let placement: Placement

    private var portrait: UIImage? {
        // Loose @3x files in the extension bundle, not an asset catalog.
        if let name = state.presetResource { return UIImage(named: name + "@3x.png") }
        return state.avatarPNG.flatMap { UIImage(data: $0, scale: 2) }
    }

    var body: some View {
        let phase = ActivityPhase(state)
        let visible = fresh && redaction.isEmpty
        Group {
            if visible, !state.finished, let image = portrait {
                Image(uiImage: image).resizable().scaledToFit()
            } else {
                MakaMark().padding(2).foregroundStyle(.white.opacity(0.7))
            }
        }
        .overlay(alignment: .bottomTrailing) {
            if visible && phase == .waiting && placement != .compact {
                let mini = placement == .minimal
                Circle().fill(phase.tint(fresh: true))
                    .frame(width: mini ? 5 : 10, height: mini ? 5 : 10)
                    .background(Circle().fill(ActivityPhase.surface).padding(mini ? -1 : -1.5))
            }
        }
        .accessibilityElement(children: .ignore)
        .accessibilityLabel(Text(NSLocalizedString(accessibilityKey(phase: phase, fresh: fresh), comment: "")))
        .accessibilityHidden(!redaction.isEmpty)
    }
}

private struct MakaMark: View {
    var lineWidth: CGFloat = 1.5

    var body: some View {
        ZStack {
            ForEach(0..<5) { index in
                MakaMarkStroke(index: index)
                    .stroke(style: StrokeStyle(lineWidth: lineWidth, lineCap: .round, lineJoin: .round))
            }
        }
    }
}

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
                        ThinkingMark(phase: ActivityPhase(context.state), fresh: !historicalWaiting(context))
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
                    MiniExpression(phase: ActivityPhase(context.state), fresh: miniFresh(context))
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
                    MiniExpression(phase: ActivityPhase(context.state), fresh: miniFresh(context))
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
        ZStack {
            ForEach(0..<5) { index in
                MakaMarkStroke(index: index)
                    .stroke(style: StrokeStyle(lineWidth: size / 10, lineCap: .round, lineJoin: .round))
            }
        }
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
            ThinkingMark(phase: phase, fresh: fresh)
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

private struct MiniExpression: View {
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @Environment(\.isLuminanceReduced) private var reducedLuminance
    let phase: ActivityPhase
    let fresh: Bool

    private var motion: Bool {
        if #available(iOS 17.0, *) { return !reduceMotion && !reducedLuminance }
        return false
    }

    var body: some View {
        GeometryReader { proxy in
            let size = min(proxy.size.width, proxy.size.height)
            ZStack {
                MiniOutline(waiting: phase == .waiting)
                    .stroke(style: StrokeStyle(lineWidth: max(1, size * 0.06), lineCap: .round, lineJoin: .round))
                    .id(phase == .waiting)
                    .transition(motion ? .opacity : .identity)
                MiniDetails(phase: phase, fresh: fresh)
                    .stroke(style: StrokeStyle(lineWidth: max(0.8, size * 0.05), lineCap: .round, lineJoin: .round))
                    .id(phase)
                    .transition(motion ? .opacity : .identity)
                if phase == .waiting {
                    WaitingDots(diameter: size * 1.64 / 24, spacing: size * 1.16 / 24)
                        .offset(x: size / 24, y: size / 24)
                        .transition(motion ? .opacity : .identity)
                }
            }
            .animation(motion ? .easeInOut(duration: 0.25) : nil, value: phase)
        }
        .foregroundStyle(phase.tint(fresh: fresh))
        .accessibilityElement(children: .ignore)
        .accessibilityLabel(Text(NSLocalizedString(accessibilityKey(phase: phase, fresh: fresh), comment: "")))
    }
}

private struct MiniOutline: Shape {
    let waiting: Bool

    func path(in rect: CGRect) -> Path {
        let size = min(rect.width, rect.height)
        return thinkingOutline(
            center: CGPoint(x: rect.minX + size * 13 / 24, y: rect.minY + size * 13 / 24),
            radius: size * 7.2 / 24,
            segments: 64,
            waiting: waiting
        )
    }
}

private struct MiniDetails: Shape {
    let phase: ActivityPhase
    let fresh: Bool

    func path(in rect: CGRect) -> Path {
        let size = min(rect.width, rect.height)
        func point(_ x: CGFloat, _ y: CGFloat) -> CGPoint {
            CGPoint(x: rect.minX + size * x / 24, y: rect.minY + size * y / 24)
        }
        var path = Path()
        switch phase {
        case .running:
            if fresh {
                path.move(to: point(1, 10)); path.addLine(to: point(4, 10))
                path.move(to: point(0.8, 13)); path.addLine(to: point(3.2, 13))
            }
            path.move(to: point(12, 12)); path.addLine(to: point(12, 14))
            path.move(to: point(15, 12)); path.addLine(to: point(15, 14))
        case .waiting:
            break
        case .finished:
            path.move(to: point(10.3, 12.6)); path.addQuadCurve(to: point(13.1, 12.6), control: point(11.7, 15))
            path.move(to: point(14.2, 12.6)); path.addQuadCurve(to: point(17, 12.6), control: point(15.6, 15))
        }
        return path
    }
}

private struct WaitingDots: View {
    let diameter: CGFloat
    let spacing: CGFloat

    var body: some View {
        HStack(spacing: spacing) {
            ForEach(0..<3) { _ in
                Circle().frame(width: diameter, height: diameter)
            }
        }
    }
}

private struct ThinkingMark: View {
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @Environment(\.isLuminanceReduced) private var reducedLuminance
    let phase: ActivityPhase
    let fresh: Bool

    private var motion: Bool {
        if #available(iOS 17.0, *) { return !reduceMotion && !reducedLuminance }
        return false
    }

    var body: some View {
        GeometryReader { geometry in
            let size = min(geometry.size.width, geometry.size.height)
            ZStack {
                let stroke = StrokeStyle(lineWidth: max(1.2, size * 0.08), lineCap: .round, lineJoin: .round)
                ThinkingOutline(waiting: phase == .waiting)
                    .stroke(style: stroke)
                    .id(phase == .waiting)
                    .transition(motion ? .opacity : .identity)
                if phase == .waiting {
                    WaitingDots(diameter: size * 0.08, spacing: size * 0.07)
                        .transition(motion ? .opacity : .identity)
                } else if phase == .finished {
                    HStack(spacing: size * 0.08) {
                        ForEach(0..<2) { _ in
                            Path { path in
                                path.move(to: CGPoint(x: 0, y: 0))
                                path.addQuadCurve(to: CGPoint(x: size * 0.17, y: 0), control: CGPoint(x: size * 0.085, y: size * 0.14))
                            }
                            .stroke(style: StrokeStyle(lineWidth: max(1, size * 0.07), lineCap: .round))
                            .frame(width: size * 0.17, height: size * 0.1)
                        }
                    }
                    .transition(motion ? .opacity : .identity)
                } else {
                    HStack(spacing: size * 0.12) {
                        ForEach(0..<2) { _ in
                            Capsule().frame(width: size * 0.06, height: size * 0.12)
                        }
                    }
                    .offset(x: -size * 0.04)
                    .transition(motion ? .opacity : .identity)
                }
            }
            .animation(motion ? .easeInOut(duration: 0.25) : nil, value: phase)
        }
        .foregroundStyle(phase.tint(fresh: fresh))
        .accessibilityElement(children: .ignore)
        .accessibilityLabel(Text(NSLocalizedString(accessibilityKey(phase: phase, fresh: fresh), comment: "")))
    }
}

private struct ThinkingOutline: Shape {
    let waiting: Bool

    func path(in rect: CGRect) -> Path {
        thinkingOutline(center: CGPoint(x: rect.midX, y: rect.midY),
                        radius: min(rect.width, rect.height) * 0.38,
                        segments: 80, waiting: waiting)
    }
}

private func thinkingOutline(center: CGPoint, radius: CGFloat, segments: Int, waiting: Bool) -> Path {
    let progress: CGFloat = waiting ? 1 : 0
    let tilt = -progress * CGFloat.pi / 24
    let horizontal = radius * (1 + 0.09 * progress)
    let vertical = radius * (1 - 0.14 * progress)
    let c = cos(tilt)
    let s = sin(tilt)
    var path = Path()
    for index in 0..<segments {
        let angle = CGFloat(index) * 2 * .pi / CGFloat(segments)
        let r = (20.6 + 4.8 * cos(4 * angle) - 0.9 * cos(8 * angle)) / 24.5
        let x = horizontal * r * sin(angle)
        let y = -vertical * r * cos(angle)
        let point = CGPoint(x: center.x + x * c - y * s, y: center.y + x * s + y * c)
        if index == 0 { path.move(to: point) } else { path.addLine(to: point) }
    }
    path.closeSubpath()
    return path
}

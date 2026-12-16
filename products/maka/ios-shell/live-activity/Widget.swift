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
            HStack(alignment: .center, spacing: 16) {
                VStack(alignment: .leading, spacing: 6) {
                    MakaSignature(phase: ActivityPhase(context.state))
                    if context.state.finished {
                        Text("No active sessions").font(.headline).privacySensitive()
                    } else if historicalWaiting(context) {
                        Text("Attention was needed at last sync").font(.headline).privacySensitive()
                    } else if isStale(context) {
                        Text("Activity expired").font(.headline).privacySensitive()
                    } else {
                        Text(counts(context.state)).font(.headline).privacySensitive()
                    }
                    HStack {
                        Text("Connected computers")
                        Text("·")
                        Text(freshness(context))
                        Text(context.state.observedAt, style: .time)
                    }.font(.caption).foregroundStyle(.secondary).privacySensitive()
                }
                Spacer(minLength: 0)
                ThinkingMark(waiting: context.state.waiting > 0, finished: context.state.finished)
                    .frame(width: 42, height: 42).privacySensitive()
            }
            .padding()
            .widgetURL(URL(string: "maka://activity"))
        } dynamicIsland: { context in
            DynamicIsland {
                DynamicIslandExpandedRegion(.leading) { MakaSignature(phase: ActivityPhase(context.state)) }
                DynamicIslandExpandedRegion(.trailing) {
                    ThinkingMark(waiting: context.state.waiting > 0, finished: context.state.finished)
                        .frame(width: 32, height: 32).privacySensitive()
                }
                DynamicIslandExpandedRegion(.bottom) {
                    VStack(alignment: .leading, spacing: 4) {
                        if context.state.finished {
                            Text("No active sessions").privacySensitive()
                        } else if historicalWaiting(context) {
                            Text("Attention was needed at last sync").privacySensitive()
                        } else if isStale(context) {
                            Text("Activity expired").privacySensitive()
                        } else {
                            Text(counts(context.state)).privacySensitive()
                        }
                        HStack {
                            Text("Connected computers")
                        Text("·")
                        Text(freshness(context))
                            Text(context.state.observedAt, style: .time)
                        }.font(.caption).privacySensitive()
                    }.frame(maxWidth: .infinity, alignment: .leading)
                }
            } compactLeading: {
                MiniExpression(phase: ActivityPhase(context.state), fresh: miniFresh(context))
                    .frame(width: 17, height: 17).privacySensitive()
            } compactTrailing: {
                MiniCount(state: context.state, fresh: miniFresh(context))
                    .privacySensitive()
            } minimal: {
                MiniExpression(phase: ActivityPhase(context.state), fresh: miniFresh(context))
                    .frame(width: 18, height: 18).privacySensitive()
            }
            .widgetURL(URL(string: "maka://activity"))
        }
    }
}

private func freshness(_ context: ActivityViewContext<MakaActivity>) -> String {
    if isStale(context) { return NSLocalizedString("Last observed", comment: "") }
    return NSLocalizedString("Observed at", comment: "")
}

private func historicalWaiting(_ context: ActivityViewContext<MakaActivity>) -> Bool {
    guard context.state.waiting > 0 else { return false }
    if #available(iOS 16.2, *) { return context.isStale }
    return true
}

private func isStale(_ context: ActivityViewContext<MakaActivity>) -> Bool {
    if #available(iOS 16.2, *) { return context.isStale }
    return false
}

private func counts(_ state: MakaActivity.ContentState) -> String {
    String(format: NSLocalizedString("Running: %lld · Waiting: %lld", comment: ""), Int64(state.running), Int64(state.waiting))
}

private enum ActivityPhase: Hashable {
    case running, waiting, finished

    init(_ state: MakaActivity.ContentState) {
        self = state.finished ? .finished : state.waiting > 0 ? .waiting : .running
    }
}

private struct MakaSignature: View {
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @Environment(\.isLuminanceReduced) private var reducedLuminance
    let phase: ActivityPhase

    var body: some View {
        HStack(spacing: 5) {
            if #available(iOS 17.0, *), !reduceMotion, !reducedLuminance {
                ZStack {
                    ForEach(0..<5) { index in
                        MakaMarkStroke(index: index)
                            .stroke(style: StrokeStyle(lineWidth: 1.5, lineCap: .round, lineJoin: .round))
                            .id(phase)
                            .transition(strokeTransition(index))
                    }
                }
                .frame(width: 16, height: 16)
            } else {
                MakaMark().stroke(style: StrokeStyle(lineWidth: 1.5, lineCap: .round, lineJoin: .round))
                    .frame(width: 16, height: 16)
                    .transition(.identity)
            }
            Text("Maka").font(.headline)
        }
        .accessibilityElement(children: .combine)
    }

    private func strokeTransition(_ index: Int) -> AnyTransition {
        let offsets: [(CGFloat, CGFloat)] = [(0, -3), (-2, 1), (2, 1), (-1, -1), (1, -1)]
        let delays: [Double] = [0.18, 0, 0.03, 0.06, 0.09]
        let (x, y) = offsets[index]
        return .asymmetric(
            insertion: .offset(x: x, y: y).combined(with: .opacity)
                .animation(.easeOut(duration: 0.32).delay(delays[index])),
            removal: .identity
        )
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

private struct MakaMark: Shape {
    func path(in rect: CGRect) -> Path {
        var path = Path()
        for index in makaMarkStrokes.indices {
            path.addPath(MakaMarkStroke(index: index).path(in: rect))
        }
        return path
    }
}

private func miniFresh(_ context: ActivityViewContext<MakaActivity>) -> Bool {
    if #available(iOS 16.2, *) { return !context.isStale }
    return false
}

private struct MiniCount: View {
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

    private func number(_ count: Int, key: String) -> some View {
        Text("\(count)")
            .font(.system(.caption, design: .rounded).weight(.semibold))
            .monospacedDigit()
            .minimumScaleFactor(0.75)
            .accessibilityLabel(Text(String(format: NSLocalizedString(key, comment: ""), Int64(count))))
    }
}

private struct MiniExpression: View {
    let phase: ActivityPhase
    let fresh: Bool

    var body: some View {
        GeometryReader { proxy in
            let size = min(proxy.size.width, proxy.size.height)
            ZStack {
                MiniOutline(waiting: phase == .waiting)
                    .stroke(.white, style: StrokeStyle(lineWidth: max(1, size * 0.06), lineCap: .round, lineJoin: .round))
                MiniDetails(phase: phase, fresh: fresh)
                    .stroke(.white, style: StrokeStyle(lineWidth: max(0.8, size * 0.05), lineCap: .round, lineJoin: .round))
                if phase == .waiting {
                    MiniWaitingDots().fill(.white)
                }
            }
        }
        .accessibilityElement(children: .ignore)
        .accessibilityLabel(Text(NSLocalizedString(
            phase == .finished ? "No active sessions" : phase == .waiting ? "Attention was needed at last sync" : "Activity at last sync",
            comment: ""
        )))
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
            path.move(to: point(13, 12)); path.addLine(to: point(13, 14))
            path.move(to: point(16, 12)); path.addLine(to: point(16, 14))
        case .waiting:
            break
        case .finished:
            path.move(to: point(10.3, 12.6)); path.addQuadCurve(to: point(13.1, 12.6), control: point(11.7, 15))
            path.move(to: point(14.2, 12.6)); path.addQuadCurve(to: point(17, 12.6), control: point(15.6, 15))
        }
        return path
    }
}

private struct MiniWaitingDots: Shape {
    func path(in rect: CGRect) -> Path {
        let size = min(rect.width, rect.height)
        var path = Path()
        for x: CGFloat in [10.2, 13, 15.8] {
            path.addEllipse(in: CGRect(x: rect.minX + size * (x - 0.82) / 24,
                                       y: rect.minY + size * 12.18 / 24,
                                       width: size * 1.64 / 24, height: size * 1.64 / 24))
        }
        return path
    }
}

private struct ThinkingMark: View {
    let waiting: Bool
    let finished: Bool

    var body: some View {
        GeometryReader { geometry in
            let size = min(geometry.size.width, geometry.size.height)
            ZStack {
                ThinkingOutline(waiting: waiting)
                    .stroke(
                        LinearGradient(
                            colors: waiting || finished ? [.white, .white] : [.white.opacity(0.45), .white],
                            startPoint: .bottomTrailing,
                            endPoint: .topLeading
                        ),
                        style: StrokeStyle(lineWidth: max(1.2, size * 0.08), lineCap: .round, lineJoin: .round)
                    )
                if waiting {
                    HStack(spacing: size * 0.07) {
                        ForEach(0..<3) { _ in Circle().fill(.white).frame(width: size * 0.08, height: size * 0.08) }
                    }
                } else if finished {
                    HStack(spacing: size * 0.08) {
                        ForEach(0..<2) { _ in
                            Path { path in
                                path.move(to: CGPoint(x: 0, y: 0))
                                path.addQuadCurve(to: CGPoint(x: size * 0.17, y: 0), control: CGPoint(x: size * 0.085, y: size * 0.14))
                            }
                            .stroke(.white, style: StrokeStyle(lineWidth: max(1, size * 0.07), lineCap: .round))
                            .frame(width: size * 0.17, height: size * 0.1)
                        }
                    }
                }
            }
        }
        .accessibilityLabel(Text(finished ? NSLocalizedString("No active sessions", comment: "") : waiting ? NSLocalizedString("Attention was needed at last sync", comment: "") : NSLocalizedString("Activity at last sync", comment: "")))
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
    let steps = waiting ? 80 : segments
    func petal(_ index: Int) -> CGPoint {
        let angle = -Double.pi / 2 + Double(index) * Double.pi * 2 / Double(steps)
        let r = (20.6 + 4.8 * cos(4 * (angle + Double.pi / 2)) - 0.9 * cos(8 * (angle + Double.pi / 2))) / 24.5
        return CGPoint(x: center.x + radius * r * cos(angle), y: center.y + radius * r * sin(angle))
    }
    func bubble(_ x: CGFloat, _ y: CGFloat) -> CGPoint {
        CGPoint(x: center.x + radius * (x - 13) / 7.2, y: center.y + radius * (y - 13) / 7.2)
    }
    var path = Path()
    for index in 0...steps {
        if waiting && (28...55).contains(index) { continue }
        let point = petal(index)
        if index == 0 { path.move(to: point) } else { path.addLine(to: point) }
        if waiting && index == 27 {
            path.addCurve(to: bubble(12.1, 16.65), control1: bubble(15.8, 16.7), control2: bubble(13.9, 16.65))
            path.addCurve(to: bubble(8.15, 19.6), control1: bubble(11, 18.1), control2: bubble(9.45, 19.25))
            path.addCurve(to: petal(55), control1: bubble(8.65, 18.3), control2: bubble(8.95, 16.95))
        }
    }
    path.closeSubpath()
    return path
}

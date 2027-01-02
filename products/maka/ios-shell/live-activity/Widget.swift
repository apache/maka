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
                    ActivityCard(state: context.state, historicalWaiting: historicalWaiting(context))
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
                        ExpandedPortrait(state: context.state, fresh: !historicalWaiting(context))
                            .privacySensitive()
                    }
                }
                DynamicIslandExpandedRegion(.bottom) {
                    if visible {
                        ExpandedDetails(state: context.state, historicalWaiting: historicalWaiting(context))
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
    let state: MakaActivity.ContentState
    let historicalWaiting: Bool

    var body: some View {
        let phase = ActivityPhase(state)
        let fresh = !historicalWaiting
        HStack(spacing: 12) {
            MakaSignature(phase: phase)
            ActivityDetails(state: state, historicalWaiting: historicalWaiting)
                .frame(maxWidth: .infinity, alignment: .leading)
            ActivityAvatar(state: state, fresh: fresh, placement: .large)
                .frame(width: 44, height: 44).privacySensitive()
        }
        .padding()
        .foregroundStyle(.white)
        .background(alignment: .trailing) {
            MakaGlow(tint: phase.tint(fresh: fresh)).privacySensitive()
        }
        .clipped()
    }
}

struct ExpandedPortrait: View {
    @Environment(\.redactionReasons) private var redaction
    let state: MakaActivity.ContentState
    let fresh: Bool

    var body: some View {
        if fresh, redaction.isEmpty, let group = state.hostGroup {
            ViewThatFits(in: .horizontal) {
                if group.count == 2 {
                    row(group, faces: 2, size: 30)
                } else {
                    row(group, faces: 3)
                    if group.count > 3 {
                        row(group, faces: 2)
                    }
                    row(group, faces: 1)
                }
                face(group, 0, size: 28).padding(.leading, 4)
                Color.clear.frame(width: 0)
            }
            .frame(height: 40)
            .accessibilityHidden(true)
        } else {
            ActivityAvatar(state: state, fresh: fresh, placement: .large)
                .frame(width: 40, height: 40)
        }
    }

    private func row(_ group: MakaActivity.HostGroup, faces: Int, size: CGFloat = 28) -> some View {
        HStack(spacing: 3) {
            HStack(spacing: -7) {
                ForEach(0..<faces, id: \.self) { index in
                    face(group, index, size: size)
                        .zIndex(-Double(index))
                }
            }
            if group.count > faces {
                Text(verbatim: "+\(group.count - faces)")
                    .font(.system(size: 12, weight: .semibold, design: .rounded))
                    .monospacedDigit()
                    .padding(.horizontal, group.count - faces < 10 ? 4 : 6)
                    .frame(minWidth: 28, minHeight: 28)
                    .background(Color(white: 0.16), in: Capsule())
            }
        }
        .fixedSize()
        .padding(.leading, 4)
    }

    private func face(_ group: MakaActivity.HostGroup, _ index: Int, size: CGFloat) -> some View {
        Group {
            if let image = ActivityAvatar.preset(group.resource(at: index)) {
                Image(uiImage: image).resizable().scaledToFit()
            } else {
                MakaMark().padding(2)
            }
        }
        .frame(width: size, height: size)
    }
}

struct ExpandedDetails: View {
    @Environment(\.redactionReasons) private var redaction
    let state: MakaActivity.ContentState
    let historicalWaiting: Bool

    @Environment(\.dynamicTypeSize) private var typeSize

    var body: some View {
        let tasks = !historicalWaiting && !state.finished && !state.historicalOnly && redaction.isEmpty
            ? state.tasks ?? [] : []
        if !historicalWaiting, redaction.isEmpty, state.hostGroup != nil || !tasks.isEmpty {
            VStack(alignment: .leading, spacing: tasks.isEmpty ? 4 : 3) {
                HStack(spacing: 6) {
                    if state.waiting > 0 {
                        status(state.waiting, phase: .waiting, title: "Waiting")
                    }
                    if state.running > 0 {
                        status(state.running, phase: .running, title: "Running")
                    }
                    Spacer(minLength: 0)
                    if let group = state.hostGroup {
                        source(Text(String(format: NSLocalizedString("%lld computers", comment: ""), Int64(group.count))))
                            .minimumScaleFactor(0.9)
                    } else if let first = tasks.first, tasks.allSatisfy({ $0.computer == first.computer }) {
                        source(Text(verbatim: first.computer)).frame(maxWidth: 132, alignment: .trailing)
                    }
                }
                ForEach(tasks.indices.prefix(typeSize.isAccessibilitySize ? 1 : 2), id: \.self) { index in
                    let task = tasks[index]
                    HStack(spacing: 6) {
                        Circle().fill((task.waiting ? ActivityPhase.waiting : .running).tint(fresh: true))
                            .frame(width: 6, height: 6)
                            .accessibilityLabel(task.waiting ? Text("Waiting") : Text("Running"))
                        Text(verbatim: task.title).font(.footnote.weight(.medium))
                        if state.hostGroup != nil || tasks.first?.computer != tasks.last?.computer {
                            Spacer(minLength: 0)
                            Text(verbatim: task.computer).font(.caption).foregroundStyle(.white.opacity(0.72))
                                .truncationMode(.middle).frame(maxWidth: 96, alignment: .trailing)
                        }
                    }
                    .lineLimit(1)
                    .accessibilityElement(children: .combine)
                }
                (Text("Observed at") + Text(" ") + Text(state.observedAt, style: .time))
                    .font(.caption)
                    .foregroundStyle(.white.opacity(0.72))
            }
            .monospacedDigit()
            .privacySensitive()
        } else {
            ActivityDetails(state: state, historicalWaiting: historicalWaiting)
        }
    }

    private func source(_ text: Text) -> some View {
        Label { text.lineLimit(1).truncationMode(.middle) } icon: { Image(systemName: "laptopcomputer") }
            .font(.caption.weight(.medium))
            .padding(.horizontal, 7).padding(.vertical, 3)
            .background(.white.opacity(0.12), in: Capsule())
    }

    private func status(_ count: Int, phase: ActivityPhase, title: LocalizedStringKey) -> some View {
        let message: ActivityMessage = phase == .waiting ? .waiting(count) : .running(count)
        let format = NSLocalizedString(message.localizationKey, comment: "")
        return HStack(spacing: 4) {
            Circle().fill(phase.tint(fresh: true)).frame(width: 6, height: 6)
            Text(title)
            if count > 1 { Text(verbatim: "×\(count)") }
        }
        .font(.subheadline.weight(.semibold))
        .accessibilityElement(children: .ignore)
        .accessibilityLabel(Text(String(format: format, Int64(count))))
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
        .accessibilityElement(children: .ignore)
        .accessibilityLabel(Text(verbatim: "Maka"))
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

struct MiniCount: View {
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
        Text(verbatim: MiniValue.digits(count))
            .font(.system(size: count > 99 ? 11 : 12, weight: .semibold, design: .rounded))
            .monospacedDigit()
            .fixedSize()
            .frame(minWidth: count > 99 ? 24 : 17)
            .padding(.trailing, 1)
            .accessibilityLabel(label)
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

    fileprivate static func preset(_ name: String) -> UIImage? {
        // Loose @3x files in the extension bundle, not an asset catalog.
        guard let path = Bundle.main.path(forResource: name + "@3x", ofType: "png"),
              let image = UIImage(contentsOfFile: path) else {
            NSLog("Could not load Live Activity preset")
            return nil
        }
        return image
    }

    private var portrait: UIImage? {
        guard let publicName = state.publicPresetResource else { return nil }
        if let name = state.presetResource {
            if name == publicName { return Self.preset(name) }
            if let image = Self.preset(name) { return image }
        } else if let data = state.avatarPNG {
            if let image = UIImage(data: data, scale: 2) { return image }
            NSLog("Could not decode Live Activity portrait")
        }
        return Self.preset(publicName)
    }

    var body: some View {
        let phase = ActivityPhase(state)
        let visible = fresh && redaction.isEmpty
        Group {
            if visible, let image = portrait {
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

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

import UIKit
import VisionKit

@available(iOS 16, *)
@MainActor
private final class LiveText: NSObject, ImageAnalysisInteractionDelegate {
    static var key: UInt8 = 0
    private weak var picture: CALayer?
    private let interaction = ImageAnalysisInteraction()
    private var task: Task<Void, Never>?

    init(view: UIView, picture: CALayer, image: CGImage) {
        self.picture = picture
        super.init()
        interaction.delegate = self
        interaction.preferredInteractionTypes = [.textSelection, .dataDetectors]
        task = Task { [weak self, weak view] in
            do {
                let configuration = ImageAnalyzer.Configuration([.text, .machineReadableCode])
                let result = try await ImageAnalyzer().analyze(
                    image, orientation: .up, configuration: configuration
                )
                guard let self, let view,
                      result.hasResults(for: .text) || result.hasResults(for: .machineReadableCode)
                else { return }
                view.addInteraction(interaction)
                interaction.analysis = result
            } catch {
                if !Task.isCancelled { NSLog("Live Text analysis failed: %@", error.localizedDescription) }
            }
        }
    }

    deinit { task?.cancel() }

    func contentsRect(for interaction: ImageAnalysisInteraction) -> CGRect {
        guard let picture, let view = interaction.view, !view.bounds.isEmpty else { return .zero }
        let rect = picture.convert(picture.bounds, to: view.layer)
        return rect.applying(CGAffineTransform(scaleX: 1 / view.bounds.width, y: 1 / view.bounds.height))
    }

    static func update(_ view: UIView) {
        if let current = objc_getAssociatedObject(view, &key) as? LiveText {
            current.interaction.setContentsRectNeedsUpdate()
            return
        }
        // NSH's untinted Image paints the oriented bitmap in a clipped picture layer.
        // Reuse that decode, but never attach a static selection to animated frames.
        for clip in view.layer.sublayers ?? [] {
            for picture in clip.sublayers ?? [] {
                guard let contents = picture.contents,
                      CFGetTypeID(contents as CFTypeRef) == CGImage.typeID,
                      picture.animation(forKey: "frames") == nil else { continue }
                let liveText = LiveText(view: view, picture: picture, image: contents as! CGImage)
                objc_setAssociatedObject(view, &key, liveText, .OBJC_ASSOCIATION_RETAIN_NONATOMIC)
                return
            }
        }
    }
}

@MainActor
@_cdecl("maka_live_text")
public func makaLiveText(_ view: UIView) {
    if #available(iOS 16, *), ImageAnalyzer.isSupported {
        LiveText.update(view)
    }
}

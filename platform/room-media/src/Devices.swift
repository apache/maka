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

import AVFoundation
import CoreImage

private let sampleRate = 16_000
private let frameSize = CGSize(width: 160, height: 120)
private let rowBytes = Int(frameSize.width) * 4

typealias Emit = @convention(c) (UnsafeMutableRawPointer, UnsafePointer<UInt8>, Int, UInt32, UInt32) -> Void
typealias Release = @convention(c) (UnsafeMutableRawPointer) -> Void

private struct DeviceError: LocalizedError {
    let message: String
    var errorDescription: String? { message }
    init(_ message: String) { self.message = message }
}

private func start(_ errorOut: UnsafeMutablePointer<UnsafeMutablePointer<CChar>?>,
                   _ make: () throws -> AnyObject) -> UnsafeMutableRawPointer? {
    autoreleasepool {
        do {
            return Unmanaged.passRetained(try make()).toOpaque()
        } catch {
            errorOut.pointee = strdup(error.localizedDescription)!
            return nil
        }
    }
}

@_cdecl("maka_room_microphones")
func microphones(_ context: UnsafeMutableRawPointer,
                 _ visit: @convention(c) (UnsafeMutableRawPointer, UnsafePointer<CChar>, UnsafePointer<CChar>) -> Void) {
    autoreleasepool {
        let types: [AVCaptureDevice.DeviceType]
        if #available(macOS 14, *) {
            types = [.microphone, .external]
        } else {
            types = [.builtInMicrophone, .externalUnknown]
        }
        let devices = AVCaptureDevice.DiscoverySession(deviceTypes: types, mediaType: .audio, position: .unspecified)
        for device in devices.devices {
            visit(context, device.uniqueID, device.localizedName)
        }
    }
}

private func authorize(_ media: AVMediaType) throws {
    let key = media == .audio ? "NSMicrophoneUsageDescription" : "NSCameraUsageDescription"
    guard Bundle.main.object(forInfoDictionaryKey: key) != nil else {
        throw DeviceError("Maka.app requires \(key) to start capture")
    }
    if AVCaptureDevice.authorizationStatus(for: media) == .notDetermined {
        let decision = DispatchSemaphore(value: 0)
        AVCaptureDevice.requestAccess(for: media) { _ in decision.signal() }
        decision.wait()
    }
    guard AVCaptureDevice.authorizationStatus(for: media) == .authorized else {
        throw DeviceError(media == .audio ? "Microphone access denied" : "Camera access denied")
    }
}

private final class Capture: NSObject, AVCaptureAudioDataOutputSampleBufferDelegate,
                             AVCaptureVideoDataOutputSampleBufferDelegate {
    let session = AVCaptureSession()
    let context: UnsafeMutableRawPointer
    let emit: Emit
    let releaseContext: Release
    private let queue = DispatchQueue(label: "org.apache.maka.room.capture")
    private var pcm = [UInt8](repeating: 0, count: sampleRate * 20 / 1000 * MemoryLayout<Int16>.size)
    private var filled = 0
    private lazy var renderer = CIContext()
    private lazy var colorSpace = CGColorSpaceCreateDeviceRGB()
    private lazy var rgba = [UInt8](repeating: 0, count: rowBytes * Int(frameSize.height))
    private var lastFrame: CMTimeValue?

    init(_ context: UnsafeMutableRawPointer, _ emit: @escaping Emit, _ release: @escaping Release) {
        self.context = context
        self.emit = emit
        self.releaseContext = release
    }

    deinit { releaseContext(context) }

    func run(_ media: AVMediaType, _ id: UnsafePointer<CChar>?) throws {
        try authorize(media)
        let device: AVCaptureDevice?
        if let id {
            device = AVCaptureDevice(uniqueID: String(cString: id))
        } else {
            device = AVCaptureDevice.default(for: media)
        }
        guard let device, device.hasMediaType(media) else {
            throw DeviceError(media == .audio ? "Microphone unavailable" : "Camera unavailable")
        }
        let input = try AVCaptureDeviceInput(device: device)
        guard session.canAddInput(input) else { throw DeviceError("Cannot add capture input") }
        session.addInput(input)
        let output: AVCaptureOutput
        if media == .audio {
            let audio = AVCaptureAudioDataOutput()
            audio.audioSettings = [
                AVFormatIDKey: kAudioFormatLinearPCM, AVSampleRateKey: sampleRate, AVNumberOfChannelsKey: 1,
                AVLinearPCMBitDepthKey: 16, AVLinearPCMIsFloatKey: false, AVLinearPCMIsBigEndianKey: false
            ]
            audio.setSampleBufferDelegate(self, queue: queue)
            output = audio
        } else {
            if session.canSetSessionPreset(.low) { session.sessionPreset = .low }
            let video = AVCaptureVideoDataOutput()
            video.alwaysDiscardsLateVideoFrames = true
            video.setSampleBufferDelegate(self, queue: queue)
            output = video
        }
        guard session.canAddOutput(output) else { throw DeviceError("Cannot add capture output") }
        session.addOutput(output)
        session.startRunning()
        guard session.isRunning else {
            stop()
            throw DeviceError("Could not start capture session")
        }
    }

    func stop() {
        for output in session.outputs {
            (output as? AVCaptureAudioDataOutput)?.setSampleBufferDelegate(nil, queue: nil)
            (output as? AVCaptureVideoDataOutput)?.setSampleBufferDelegate(nil, queue: nil)
        }
        session.stopRunning()
    }

    func captureOutput(_ output: AVCaptureOutput, didOutput sample: CMSampleBuffer,
                       from connection: AVCaptureConnection) {
        if let image = sample.imageBuffer {
            video(image, at: sample.presentationTimeStamp)
        } else if let block = sample.dataBuffer {
            audio(block)
        }
    }

    func audio(_ block: CMBlockBuffer) {
        var offset = 0
        while offset < block.dataLength {
            let count = min(pcm.count - filled, block.dataLength - offset)
            let status = pcm.withUnsafeMutableBytes {
                CMBlockBufferCopyDataBytes(block, atOffset: offset, dataLength: count,
                                           destination: $0.baseAddress!.advanced(by: filled))
            }
            guard status == noErr else {
                filled = 0
                NSLog("Room PCM copy failed (%d)", status)
                return
            }
            offset += count
            filled += count
            if filled == pcm.count {
                emit(context, pcm, filled, 0, 0)
                filled = 0
            }
        }
    }

    func video(_ pixelBuffer: CVPixelBuffer, at time: CMTime) {
        let frame = time.convertScale(10, method: .roundTowardZero).value
        guard frame != lastFrame else { return }
        lastFrame = frame
        let image = CIImage(cvPixelBuffer: pixelBuffer)
        let scale = max(frameSize.width / image.extent.width, frameSize.height / image.extent.height)
        let scaled = image.transformed(by: CGAffineTransform(scaleX: scale, y: scale))
        let origin = CGPoint(x: scaled.extent.midX - frameSize.width / 2,
                             y: scaled.extent.midY - frameSize.height / 2)
        rgba.withUnsafeMutableBytes {
            renderer.render(scaled, toBitmap: $0.baseAddress!, rowBytes: rowBytes,
                            bounds: CGRect(origin: origin, size: frameSize), format: .RGBA8, colorSpace: colorSpace)
        }
        emit(context, rgba, rgba.count, UInt32(frameSize.width), UInt32(frameSize.height))
    }
}

@_cdecl("maka_room_capture_start")
func captureStart(_ video: Bool, _ id: UnsafePointer<CChar>?, _ context: UnsafeMutableRawPointer,
                  _ emit: @escaping Emit, _ release: @escaping Release,
                  _ errorOut: UnsafeMutablePointer<UnsafeMutablePointer<CChar>?>) -> UnsafeMutableRawPointer? {
    start(errorOut) {
        let capture = Capture(context, emit, release)
        try capture.run(video ? .video : .audio, id)
        return capture
    }
}

@_cdecl("maka_room_capture_stop")
func captureStop(_ handle: UnsafeMutableRawPointer) {
    autoreleasepool {
        Unmanaged<Capture>.fromOpaque(handle).takeRetainedValue().stop()
    }
}

private final class PlaybackSlots {
    private let lock = NSLock()
    private var available = 5

    func take() -> Bool {
        lock.withLock {
            guard available > 0 else { return false }
            available -= 1
            return true
        }
    }

    func release() {
        lock.withLock { available += 1 }
    }
}

private final class Output {
    let engine = AVAudioEngine()
    let player = AVAudioPlayerNode()
    let format = AVAudioFormat(standardFormatWithSampleRate: Double(sampleRate), channels: 1)!
    let slots = PlaybackSlots()

    init() throws {
        engine.attach(player)
        engine.connect(player, to: engine.mainMixerNode, format: format)
        try engine.start()
        player.play()
    }

    func play(_ pcm: UnsafePointer<Int16>, _ count: Int) {
        guard slots.take() else { return }
        let buffer = AVAudioPCMBuffer(pcmFormat: format, frameCapacity: AVAudioFrameCount(count))!
        buffer.frameLength = buffer.frameCapacity
        let samples = buffer.floatChannelData![0]
        for i in 0..<count { samples[i] = Float(pcm[i]) / 32768 }
        player.scheduleBuffer(buffer, completionCallbackType: .dataConsumed) { [slots] _ in slots.release() }
    }

    deinit {
        player.stop()
        engine.stop()
    }
}

@_cdecl("maka_room_output_start")
func outputStart(_ errorOut: UnsafeMutablePointer<UnsafeMutablePointer<CChar>?>) -> UnsafeMutableRawPointer? {
    start(errorOut) { try Output() }
}

@_cdecl("maka_room_output_play")
func outputPlay(_ handle: UnsafeMutableRawPointer, _ pcm: UnsafePointer<Int16>, _ count: Int) {
    autoreleasepool {
        Unmanaged<Output>.fromOpaque(handle).takeUnretainedValue().play(pcm, count)
    }
}

@_cdecl("maka_room_output_stop")
func outputStop(_ handle: UnsafeMutableRawPointer) {
    autoreleasepool {
        Unmanaged<Output>.fromOpaque(handle).release()
    }
}

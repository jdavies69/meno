#if os(macOS)
import AVFoundation

/// The narration is the clock. Each cut falls on a video frame, with a short
/// pause after the voice finishes for the learner to take in the diagram.
enum LessonMovie {
    private static let fps = 24
    private static let width = 1280, height = 720

    private struct Problem: LocalizedError {
        let errorDescription: String?
        init(_ message: String) { errorDescription = message }
    }

    static func render(_ lesson: VideoLesson, dark: Bool, narration: NarrationOptions, to output: URL,
                       progress: @escaping @Sendable (Double) -> Void) async throws -> [Double] {
        try Task.checkCancellation()
        guard !lesson.scenes.isEmpty else { throw Problem("This lesson has no scenes to play.") }
        let track = try await narrate(lesson, options: narration, progress: progress)
        try Task.checkCancellation()
        guard !FileManager.default.fileExists(atPath: output.path) else {
            throw Problem("A video already exists at the chosen location.")
        }
        let writer = try AVAssetWriter(outputURL: output, fileType: .mp4)
        do {
            try await encode(lesson, dark: dark, track: track, writer: writer, progress: progress)
            progress(1)
            return track.frames.dropLast().map { Double($0) / Double(fps) }
        } catch {
            if writer.status == .writing { writer.cancelWriting() }
            try? FileManager.default.removeItem(at: output)
            throw error
        }
    }

    private struct Narration {
        var rate = 0
        var samples = [Float]()
        /// First frame of each scene, followed by the exclusive end frame.
        var frames = [0]
    }

    private static func narrate(_ lesson: VideoLesson, options: NarrationOptions,
                                progress: @escaping @Sendable (Double) -> Void) async throws -> Narration {
        let text = lesson.scenes.map(\.narration).joined(separator: " ")
        let voice = try LessonVoices.resolve(for: text, preferredID: options.voiceID)
        let speech = LessonSpeech(voice: voice, pace: options.pace)
        var track = Narration()
        for (index, scene) in lesson.scenes.enumerated() {
            let clip = try await speech.render(scene.narration)
            guard track.rate == 0 || track.rate == clip.rate else {
                throw Problem("The system voice changed audio format during narration. Try again.")
            }
            track.rate = clip.rate
            track.samples.append(contentsOf: clip.samples)
            // Speech already includes a pause at the end of the scene. Pad only
            // to the next frame boundary so the chapter times stay sample-accurate.
            let end = (track.samples.count * fps + track.rate - 1) / track.rate
            track.frames.append(end)
            track.samples.append(contentsOf: repeatElement(0, count: end * track.rate / fps - track.samples.count))
            progress(0.2 * Double(index + 1) / Double(lesson.scenes.count))
        }
        return track
    }

    private static func encode(_ lesson: VideoLesson, dark: Bool, track: Narration, writer: AVAssetWriter,
                               progress: @escaping @Sendable (Double) -> Void) async throws {
        let video = AVAssetWriterInput(mediaType: .video, outputSettings: [
            AVVideoCodecKey: AVVideoCodecType.h264, AVVideoWidthKey: width, AVVideoHeightKey: height,
            AVVideoCompressionPropertiesKey: [AVVideoExpectedSourceFrameRateKey: fps, AVVideoMaxKeyFrameIntervalKey: fps * 2]
        ])
        let pixels = AVAssetWriterInputPixelBufferAdaptor(assetWriterInput: video, sourcePixelBufferAttributes: [
            kCVPixelBufferPixelFormatTypeKey as String: kCVPixelFormatType_32BGRA,
            kCVPixelBufferWidthKey as String: width, kCVPixelBufferHeightKey as String: height,
            kCVPixelBufferCGBitmapContextCompatibilityKey as String: true
        ])
        let audio = AVAssetWriterInput(mediaType: .audio, outputSettings: [
            AVFormatIDKey: kAudioFormatMPEG4AAC, AVNumberOfChannelsKey: 1, AVSampleRateKey: track.rate,
            AVEncoderBitRateKey: track.rate >= 22_050 ? 64_000 : 32_000
        ])
        guard let pcm = AVAudioFormat(commonFormat: .pcmFormatFloat32, sampleRate: Double(track.rate),
                                      channels: 1, interleaved: true),
              writer.canAdd(video), writer.canAdd(audio) else {
            throw Problem("Meno could not prepare the video and narration tracks.")
        }
        writer.add(video)
        writer.add(audio)
        let failed = Problem("Meno could not save the video. Check the available space on your Mac and try again.")
        guard writer.startWriting() else { throw writer.error ?? failed }
        writer.startSession(atSourceTime: .zero)
        guard let pool = pixels.pixelBufferPool, let total = track.frames.last else { throw failed }

        // Feed whichever track can make progress, keeping their timestamps close.
        // Waiting on just one input can stall the other track.
        var frame = 0, sample = 0, scene = 0
        var deadline = ContinuousClock.now + .seconds(30)
        while frame < total || sample < track.samples.count {
            try Task.checkCancellation()
            guard writer.status == .writing else { throw writer.error ?? failed }
            let draw = frame < total && video.isReadyForMoreMediaData
            if sample < track.samples.count && audio.isReadyForMoreMediaData && (!draw || sample * fps <= frame * track.rate) {
                let end = min(sample + 4096, track.samples.count)
                try autoreleasepool {
                    let buffer = try audioBuffer(track.samples[sample..<end], format: pcm)
                    guard audio.append(buffer) else { throw writer.error ?? failed }
                }
                sample = end
                if sample == track.samples.count { audio.markAsFinished() }
            } else if draw {
                if frame == track.frames[scene + 1] { scene += 1 }
                let start = track.frames[scene]
                let fraction = Double(frame - start) / Double(track.frames[scene + 1] - start - 1)
                try autoreleasepool {
                    let buffer = try picture(lesson, dark: dark, scene: scene, progress: fraction, pool: pool)
                    let time = CMTime(value: Int64(frame), timescale: Int32(fps))
                    guard pixels.append(buffer, withPresentationTime: time) else { throw writer.error ?? failed }
                }
                frame += 1
                if frame % fps == 0 { progress(0.2 + 0.79 * Double(frame) / Double(total)) }
                if frame == total { video.markAsFinished() }
            } else {
                guard ContinuousClock.now < deadline else { throw failed }
                try await Task.sleep(for: .milliseconds(5))
                continue
            }
            deadline = .now + .seconds(30)
        }
        writer.finishWriting {}
        while writer.status == .writing {
            guard ContinuousClock.now < deadline else { throw failed }
            try await Task.sleep(for: .milliseconds(20))
        }
        try Task.checkCancellation()
        guard writer.status == .completed else { throw writer.error ?? failed }
    }

    private static func audioBuffer(_ samples: ArraySlice<Float>, format: AVAudioFormat) throws -> CMSampleBuffer {
        let size = MemoryLayout<Float>.size
        let block = try CMBlockBuffer(length: samples.count * size)
        try samples.withUnsafeBytes { try block.replaceDataBytes(with: $0) }
        let rate = Int32(format.sampleRate)
        let timing = CMSampleTimingInfo(duration: CMTime(value: 1, timescale: rate),
                                        presentationTimeStamp: CMTime(value: Int64(samples.startIndex), timescale: rate),
                                        decodeTimeStamp: .invalid)
        return try CMSampleBuffer(dataBuffer: block, formatDescription: format.formatDescription,
                                  numSamples: samples.count, sampleTimings: [timing], sampleSizes: [size])
    }

    private static func picture(_ lesson: VideoLesson, dark: Bool, scene: Int, progress: Double,
                                pool: CVPixelBufferPool) throws -> CVPixelBuffer {
        var pixel: CVPixelBuffer?
        let failed = Problem("Meno could not draw a video frame.")
        guard CVPixelBufferPoolCreatePixelBuffer(nil, pool, &pixel) == kCVReturnSuccess, let pixel,
              CVPixelBufferLockBaseAddress(pixel, []) == kCVReturnSuccess else { throw failed }
        defer { CVPixelBufferUnlockBaseAddress(pixel, []) }
        let info = CGBitmapInfo.byteOrder32Little.rawValue | CGImageAlphaInfo.premultipliedFirst.rawValue
        guard let address = CVPixelBufferGetBaseAddress(pixel),
              let context = CGContext(data: address, width: width, height: height, bitsPerComponent: 8,
                                      bytesPerRow: CVPixelBufferGetBytesPerRow(pixel),
                                      space: CGColorSpaceCreateDeviceRGB(), bitmapInfo: info) else { throw failed }
        LessonArtwork.draw(in: context, size: CGSize(width: width, height: height),
                           scene: lesson.scenes[scene], index: scene, count: lesson.scenes.count, progress: progress, dark: dark)
        return pixel
    }
}
#endif

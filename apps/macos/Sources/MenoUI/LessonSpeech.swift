#if os(macOS)
import AVFoundation
import NaturalLanguage

/// Video narration and voice previews share the same phrasing and PCM renderer.
struct LessonSpeech {
    private let speech = AVSpeechSynthesizer()
    let voice: AVSpeechSynthesisVoice
    let pace: Double

    static func preview(_ text: String, options: NarrationOptions) async throws -> Data {
        try Task.checkCancellation()
        let voice = try LessonVoices.resolvePreview(for: text, preferredID: options.voiceID)
        let clip = try await LessonSpeech(voice: voice, pace: options.pace).render(text)
        return clip.wave()
    }

    struct Phrase {
        let text: String
        let rateScale: Double
        let pitch: Double
        let pause: Double
    }

    /// Keep commas and connected clauses in the same utterance so the voice
    /// handles their intonation. Sentence boundaries respect decimals and abbreviations.
    static func phrases(_ text: String) -> [Phrase] {
        let tokenizer = NLTokenizer(unit: .sentence)
        tokenizer.string = text
        let lines = tokenizer.tokens(for: text.startIndex..<text.endIndex)
            .map { text[$0].trimmingCharacters(in: .whitespacesAndNewlines) }
            .filter { !$0.isEmpty }
        let closers = CharacterSet(charactersIn: " ”’\"'»)]}」』】")
        return lines.enumerated().map { i, line in
            let end = line.trimmingCharacters(in: closers).last
            let final = i == lines.count - 1
            // Leave time to consider a question. Ease into the closing point
            // without imposing a different pitch pattern on every sentence.
            switch end {
            case "?", "？", "؟":
                return Phrase(text: line, rateScale: 0.96, pitch: 1.03, pause: final ? 0.55 : 0.45)
            case "!", "！":
                return Phrase(text: line, rateScale: 1, pitch: 1.02, pause: final ? 0.55 : 0.32)
            default:
                if final { return Phrase(text: line, rateScale: 0.95, pitch: 0.985, pause: 0.55) }
                // Give figures a little more space without breaking up the sentence.
                let hasFigure = line.contains(where: \.isNumber)
                return Phrase(text: line, rateScale: hasFigure ? 0.96 : 1, pitch: 1, pause: hasFigure ? 0.30 : 0.24)
            }
        }
    }

    func render(_ text: String) async throws -> Clip {
        try Task.checkCancellation()
        let speed = pace.isFinite ? min(1.2, max(0.8, pace)) : 1
        var clip = Clip()
        for phrase in Self.phrases(text) {
            try Task.checkCancellation()
            let utterance = AVSpeechUtterance(string: phrase.text)
            utterance.voice = voice
            utterance.rate = AVSpeechUtteranceDefaultSpeechRate * Float(0.97 * speed * phrase.rateScale)
            utterance.pitchMultiplier = Float(phrase.pitch)
            let part = try await synthesize(utterance)
            guard clip.rate == 0 || clip.rate == part.rate else {
                throw VideoError("The system voice changed audio format during narration. Try again.")
            }
            clip.rate = part.rate
            // Apple voices supply different amounts of silence. Preserve a short
            // margin around soft consonants and include it in the requested pause.
            let samples = part.samples
            guard let first = samples.firstIndex(where: { abs($0) > 0.0005 }),
                  let last = samples.lastIndex(where: { abs($0) > 0.0005 }) else {
                throw VideoError("The selected voice produced no speech. Try a different voice in Settings.")
            }
            let head = max(0, first - clip.rate / 50)
            let tail = min(samples.count, last + 1 + clip.rate / 25)
            clip.samples.append(contentsOf: samples[head..<tail])
            let silence = Int(phrase.pause / speed * Double(clip.rate)) - (tail - last - 1)
            clip.samples.append(contentsOf: repeatElement(0, count: max(0, silence)))
        }
        guard !clip.samples.isEmpty else { throw VideoError("The narration is empty.") }
        return clip
    }

    private func synthesize(_ utterance: AVSpeechUtterance) async throws -> Clip {
        let (chunks, sink) = AsyncThrowingStream<(Int, [Float]), Error>.makeStream()
        let timeout = Task {
            try await Task.sleep(for: .seconds(60))
            sink.finish(throwing: VideoError("The system voice took too long to respond. Try again."))
        }
        defer { timeout.cancel() }
        speech.write(utterance) { buffer in
            guard let pcm = buffer as? AVAudioPCMBuffer else {
                sink.finish(throwing: VideoError("This system voice did not return PCM audio."))
                return
            }
            guard pcm.frameLength > 0 else { sink.finish(); return }
            guard pcm.format.channelCount == 1, pcm.format.sampleRate > 0, let data = pcm.floatChannelData else {
                sink.finish(throwing: VideoError("This system voice returned an unsupported audio format."))
                return
            }
            // Copy before returning the reusable buffer to the synthesizer.
            sink.yield((Int(pcm.format.sampleRate), Array(UnsafeBufferPointer(start: data[0], count: Int(pcm.frameLength)))))
        }
        var part = Clip()
        do {
            for try await (rate, samples) in chunks {
                try Task.checkCancellation()
                guard part.rate == 0 || part.rate == rate else {
                    throw VideoError("The system voice changed audio format during narration. Try again.")
                }
                part.rate = rate
                part.samples.append(contentsOf: samples)
            }
            try Task.checkCancellation()
            return part
        } catch {
            speech.stopSpeaking(at: .immediate)
            throw error
        }
    }

    struct Clip {
        var rate = 0
        var samples = [Float]()

        /// Mono PCM in an in-memory WAVE container for AVAudioPlayer. No
        /// temporary audio files or microphone access are needed for a preview.
        fileprivate func wave() -> Data {
            let pcm = samples.map { Int16(min(1, max(-1, $0)) * 32767).littleEndian }
            let bytes = UInt32(pcm.count * 2)
            var data = Data("RIFF".utf8)
            func write<T: FixedWidthInteger>(_ n: T) {
                withUnsafeBytes(of: n.littleEndian) { data.append(contentsOf: $0) }
            }
            write(bytes + 36)
            data.append(contentsOf: "WAVEfmt ".utf8)
            write(UInt32(16))
            write(UInt16(1))
            write(UInt16(1))
            write(UInt32(rate))
            write(UInt32(rate * 2))
            write(UInt16(2))
            write(UInt16(16))
            data.append(contentsOf: "data".utf8)
            write(bytes)
            pcm.withUnsafeBytes { data.append(contentsOf: $0) }
            return data
        }
    }
}
#endif

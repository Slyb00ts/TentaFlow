// =============================================================================
// File: AppleTTSEngine.swift - Apple system speech rendered into a buffer
//
// `AVSpeechSynthesizer` hands out its buffers and its delegate calls on the
// main queue only, whichever thread asked for them. The caller therefore waits
// on its own thread, never on the main queue, and every wait has a limit.
// iOS has no libMLXBridge.dylib to open, so Rust gets the functions through
// `tentaflow_register_apple_tts` when the app starts. macOS has the same engine
// in `MLXBridge/Tts/AppleTtsEngine.swift`.
// =============================================================================

import AVFoundation
import Foundation

/// Mono Float32 PCM and its sample rate.
struct AppleTTSResult: Sendable {
    let pcm: [Float]
    let sampleRate: Int
}

/// Why there is no speech. The raw value crosses the C interface and is read
/// by `Failure` in `tentaflow-core/src/tts/apple_tts.rs`.
enum AppleTTSFailure: Int32, Error {
    case invalidRequest = 1
    case voiceUnavailable = 2
    case mainQueueBlocked = 3
    case timedOut = 4
    case cancelled = 5
    case noAudio = 6
}

enum AppleTTSEngine {
    /// Hands the C functions to the Rust core. Called once from AppDelegate
    /// before `tentaflow_mobile_start()`.
    static func registerWithRust() {
        tentaflow_register_apple_tts(
            appleTtsListVoices,
            appleTtsSynthesize,
            appleTtsFreeBuffer
        )
        print("[AppleTTS] Callbacks zarejestrowane w Rust")
    }

    /// Longest silence of the system: before the first buffer and between two.
    static let quietLimit = DispatchTimeInterval.seconds(20)
    /// Longest whole synthesis; the system renders about 40 times faster than speech.
    static let totalLimit = DispatchTimeInterval.seconds(120)

    /// Voices installed in the system.
    static func availableVoices() -> [[String: String]] {
        return AVSpeechSynthesisVoice.speechVoices().map { v in
            ["id": v.identifier, "name": v.name, "language": v.language]
        }
    }

    /// Renders `text` with exactly the voice `voiceId`, or says why it did not.
    /// Blocks the calling thread, which must not be the main one.
    static func synthesize(
        text: String,
        voiceId: String,
        language: String,
        rate: Float = AVSpeechUtteranceDefaultSpeechRate
    ) -> Result<AppleTTSResult, AppleTTSFailure> {
        let run = SpeechRun()
        DispatchQueue.global(qos: .userInitiated).async {
            // For a tier that is not installed (compact, enhanced) the system
            // returns another tier of the same voice instead of nil.
            guard let voice = AVSpeechSynthesisVoice(identifier: voiceId),
                  voice.identifier == voiceId, voice.language == language else {
                run.end(.failure(.voiceUnavailable))
                return
            }
            run.voiceFound()
            DispatchQueue.main.async { run.start(text: text, voice: voice, rate: rate) }
        }
        let outcome = run.wait(quiet: quietLimit, total: totalLimit)
        // The synthesizer is made and released on the main queue.
        DispatchQueue.main.async { run.release() }
        return outcome
    }
}

/// One synthesis: collects buffers on the main queue for the waiting thread.
private final class SpeechRun: NSObject, AVSpeechSynthesizerDelegate, @unchecked Sendable {
    private let lock = NSLock()
    /// Signalled on every step forward, so waiting measures silence, not length.
    private let progress = DispatchSemaphore(value: 0)
    private var waitsForMainQueue = false
    private var outcome: Result<AppleTTSResult, AppleTTSFailure>?
    private var samples: [Float] = []
    private var sampleRate = 0
    /// Touched on the main queue only.
    private var synth: AVSpeechSynthesizer?

    func voiceFound() {
        lock.withLock { waitsForMainQueue = true }
        progress.signal()
    }

    func start(text: String, voice: AVSpeechSynthesisVoice, rate: Float) {
        let abandoned = lock.withLock {
            waitsForMainQueue = false
            return outcome != nil
        }
        if abandoned { return }
        progress.signal()
        let utterance = AVSpeechUtterance(string: text)
        utterance.voice = voice
        utterance.rate = max(AVSpeechUtteranceMinimumSpeechRate,
                             min(AVSpeechUtteranceMaximumSpeechRate, rate))
        let synth = AVSpeechSynthesizer()
        synth.delegate = self
        self.synth = synth
        synth.write(utterance) { [weak self] buffer in self?.append(buffer) }
    }

    func release() {
        synth = nil
    }

    /// The first outcome stands; whatever comes later is dropped.
    func end(_ result: Result<AppleTTSResult, AppleTTSFailure>) {
        lock.withLock {
            if outcome == nil { outcome = result }
            samples = []
        }
        progress.signal()
    }

    func wait(
        quiet: DispatchTimeInterval, total: DispatchTimeInterval
    ) -> Result<AppleTTSResult, AppleTTSFailure> {
        let last = DispatchTime.now() + total
        while true {
            let moved = progress.wait(timeout: min(DispatchTime.now() + quiet, last)) == .success
            if let outcome = lock.withLock({ outcome }) { return outcome }
            if !moved {
                end(.failure(lock.withLock { waitsForMainQueue } ? .mainQueueBlocked : .timedOut))
            }
        }
    }

    private func append(_ buffer: AVAudioBuffer) {
        guard let pcm = buffer as? AVAudioPCMBuffer else { return end(.failure(.noAudio)) }
        let count = Int(pcm.frameLength)
        // An empty buffer closes one stretch of a long text, not the speech:
        // only `didFinish` does.
        if count == 0 { return }
        lock.withLock {
            guard outcome == nil else { return }
            sampleRate = Int(pcm.format.sampleRate)
            if let channel = pcm.floatChannelData?[0] {
                samples.append(contentsOf: UnsafeBufferPointer(start: channel, count: count))
            } else if let channel = pcm.int16ChannelData?[0] {
                samples.append(contentsOf: UnsafeBufferPointer(start: channel, count: count)
                    .lazy.map { Float($0) / 32768.0 })
            }
        }
        progress.signal()
    }

    func speechSynthesizer(_: AVSpeechSynthesizer, didFinish _: AVSpeechUtterance) {
        let (pcm, rate) = lock.withLock { (samples, sampleRate) }
        let audible = rate > 0 && pcm.contains { $0 != 0 }
        end(audible ? .success(AppleTTSResult(pcm: pcm, sampleRate: rate)) : .failure(.noAudio))
    }

    func speechSynthesizer(_: AVSpeechSynthesizer, didCancel _: AVSpeechUtterance) {
        end(.failure(.cancelled))
    }
}

// =============================================================================
// Functions handed to Rust; they capture nothing, so Swift passes them as C
// function pointers.
// =============================================================================

/// Installed voices as a JSON array of `id`, `name`, `language`.
/// The caller releases the text with `free()`.
private func appleTtsListVoices() -> UnsafeMutablePointer<CChar>? {
    let voices = AppleTTSEngine.availableVoices()
    guard let data = try? JSONSerialization.data(withJSONObject: voices),
          let s = String(data: data, encoding: .utf8) else { return nil }
    return strdup(s)
}

/// Speech as Float32 samples, released with `appleTtsFreeBuffer`. NULL means
/// no speech, and `outNumSamples` then holds the negated `AppleTTSFailure`.
private func appleTtsSynthesize(
    _ text: UnsafePointer<CChar>?,
    _ voiceId: UnsafePointer<CChar>?,
    _ language: UnsafePointer<CChar>?,
    _ rate: Float,
    _ outSampleRate: UnsafeMutablePointer<Int32>?,
    _ outNumSamples: UnsafeMutablePointer<Int32>?
) -> UnsafeMutablePointer<Float>? {
    guard let outSampleRate, let outNumSamples else { return nil }
    guard let text, let voiceId, let language else {
        outNumSamples.pointee = -AppleTTSFailure.invalidRequest.rawValue
        return nil
    }
    switch AppleTTSEngine.synthesize(
        text: String(cString: text),
        voiceId: String(cString: voiceId),
        language: String(cString: language),
        rate: rate
    ) {
    case .failure(let failure):
        outNumSamples.pointee = -failure.rawValue
        return nil
    case .success(let speech):
        outSampleRate.pointee = Int32(speech.sampleRate)
        outNumSamples.pointee = Int32(speech.pcm.count)
        let buffer = UnsafeMutablePointer<Float>.allocate(capacity: speech.pcm.count)
        buffer.initialize(from: speech.pcm, count: speech.pcm.count)
        return buffer
    }
}

/// Releases a buffer of `appleTtsSynthesize`; NULL is allowed.
private func appleTtsFreeBuffer(_ ptr: UnsafeMutablePointer<Float>?) {
    ptr?.deallocate()
}

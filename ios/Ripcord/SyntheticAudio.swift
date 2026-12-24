#if DEBUG && targetEnvironment(simulator)
    import AVFoundation
    import Foundation
    import LiveKit
    import os

    /// Opt-in audio for the simulator, whose Core Audio I/O unit can time out
    /// on start (`AURemoteIO::Initialize`). With RIPCORD_SYNTHETIC_AUDIO=1
    /// LiveKit's audio engine runs in manual rendering mode: no microphone or
    /// speaker opens, a 440 Hz tone stands in for the microphone, and remote
    /// audio still decodes to the tracks' renderers. Never in device or
    /// Release builds.
    enum SyntheticAudio {
        static let recording = OSAllocatedUnfairLock(initialState: false)

        /// Turns it on if the environment asks; true if it did.
        static func enableIfRequested() -> Bool {
            guard ProcessInfo.processInfo.environment["RIPCORD_SYNTHETIC_AUDIO"] == "1" else {
                return false
            }
            do {
                try AudioManager.shared.setManualRenderingMode(true)
            } catch {
                Logger(subsystem: "nz.ripcord", category: "voice")
                    .error("manual rendering mode failed: \((error as NSError).code)")
                return false
            }
            AudioManager.shared.set(engineObservers: [ToneInput(), AudioManager.shared.mixer])
            return true
        }
    }

    /// Feeds a tone into the engine's input in place of a microphone.
    private final class ToneInput: AudioEngineObserver, @unchecked Sendable {
        var next: (any AudioEngineObserver)?
        private let node: AVAudioSourceNode
        private let phase: Phase

        init() {
            let phase = Phase()
            self.phase = phase
            node = AVAudioSourceNode { _, _, frameCount, audioBufferList in
                let buffers = UnsafeMutableAudioBufferListPointer(audioBufferList)
                let step = 2 * Double.pi * 440 / phase.sampleRate
                for frame in 0..<Int(frameCount) {
                    let sample = Float(sin(phase.value) * 0.2)
                    phase.value += step
                    for buffer in buffers {
                        buffer.mData?.assumingMemoryBound(to: Float.self)[frame] = sample
                    }
                }
                return noErr
            }
        }

        func engineDidCreate(_ engine: AVAudioEngine) -> Int {
            engine.attach(node)
            return next?.engineDidCreate(engine) ?? 0
        }

        func engineWillStart(_ engine: AVAudioEngine, isPlayoutEnabled: Bool, isRecordingEnabled: Bool) -> Int {
            SyntheticAudio.recording.withLock { $0 = isRecordingEnabled }
            return next?.engineWillStart(engine, isPlayoutEnabled: isPlayoutEnabled, isRecordingEnabled: isRecordingEnabled) ?? 0
        }

        func engineDidStop(_ engine: AVAudioEngine, isPlayoutEnabled: Bool, isRecordingEnabled: Bool) -> Int {
            SyntheticAudio.recording.withLock { $0 = false }
            return next?.engineDidStop(engine, isPlayoutEnabled: isPlayoutEnabled, isRecordingEnabled: isRecordingEnabled) ?? 0
        }

        func engineWillRelease(_ engine: AVAudioEngine) -> Int {
            engine.detach(node)
            return next?.engineWillRelease(engine) ?? 0
        }

        func engineWillConnectInput(
            _ engine: AVAudioEngine, src: AVAudioNode?, dst: AVAudioNode, format: AVAudioFormat,
            context: [AnyHashable: Any]
        ) -> Int {
            // Route the test tone through the same mic mixer as device input.
            let tone = AVAudioFormat(standardFormatWithSampleRate: format.sampleRate, channels: 1)
            phase.sampleRate = format.sampleRate
            return next?.engineWillConnectInput(
                engine, src: node, dst: dst, format: tone ?? format, context: context) ?? 0
        }
    }

    /// The tone's phase, touched only on the render thread.
    private final class Phase: @unchecked Sendable {
        var value = 0.0
        var sampleRate = 48_000.0
    }
#endif

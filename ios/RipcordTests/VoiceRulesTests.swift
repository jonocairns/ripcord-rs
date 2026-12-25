import AVFAudio
import LiveKit
import XCTest

@testable import Ripcord

/// The voice decisions the app makes itself: listen-only from the token's
/// sources, what deafening stops, and which shares count as live.
final class VoiceRulesTests: XCTestCase {
    func testBroadcastRequiresFreshInCallConsent() throws {
        XCTAssertFalse(BroadcastManager.shared.shouldPublishTrack)
        let directory = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: directory) }
        // Control Center before a picker request, and after cancellation.
        XCTAssertThrowsError(try BroadcastTicket.claim(in: directory))
        let first = BroadcastTicket(directory: directory, id: UUID())
        try first.offer()
        XCTAssertThrowsError(try first.approve())
        let broadcast = try BroadcastTicket.claim(in: directory)
        XCTAssertFalse(broadcast.approved)
        first.end()
        XCTAssertThrowsError(try first.approve())
        XCTAssertThrowsError(try BroadcastTicket.claim(in: directory))

        let second = BroadcastTicket(directory: directory, id: UUID())
        try second.offer()
        let next = try BroadcastTicket.claim(in: directory)
        try second.approve()
        XCTAssertTrue(next.approved)
        XCTAssertFalse(broadcast.approved)
        XCTAssertThrowsError(try BroadcastTicket.claim(in: directory))
        try second.renew()
        XCTAssertTrue(next.approved)
        next.end()
        XCTAssertThrowsError(try second.renew())
        XCTAssertFalse(second.approved)
    }

    func testWatchWaitsForSubscriptionAndServerPollInEitherOrder() {
        var watch = VoiceRules.PendingWatch(publisher: 7)
        XCTAssertNil(watch.confirm(subscribed: false, sharing: true))
        XCTAssertEqual(watch.confirm(subscribed: true, sharing: true), 7)
        XCTAssertNil(watch.confirm(subscribed: true, sharing: true))
        watch.publisher = 9
        XCTAssertNil(watch.confirm(subscribed: true, sharing: false))
        XCTAssertEqual(watch.confirm(subscribed: true, sharing: true), 9)
        XCTAssertNil(watch.confirm(subscribed: true, sharing: true))
    }

    func testListenOnlyComesFromTheTokenSources() {
        XCTAssertTrue(VoiceRules.canSpeak([.microphone]))
        // Screen sharing without the microphone still listens only.
        XCTAssertFalse(VoiceRules.canSpeak([.screenShare, .screenShareAudio, .camera]))
        XCTAssertFalse(VoiceRules.canSpeak([]))
    }

    func testLiveGrantsMapLiveKitSourceNumbers() {
        XCTAssertEqual(VoiceRules.sources(canPublish: false, publishable: [2]), [])
        XCTAssertEqual(VoiceRules.sources(canPublish: true, publishable: [3, 4]), [.screenShare, .screenShareAudio])
        // LiveKit reads an empty list with canPublish as every source.
        XCTAssertTrue(VoiceRules.canSpeak(VoiceRules.sources(canPublish: true, publishable: [])))
    }

    func testDeafenAndListenOnlyKeepTheMicMuted() {
        XCTAssertFalse(VoiceRules.micMuted(intent: false, deafened: false, canSpeak: true))
        XCTAssertTrue(VoiceRules.micMuted(intent: false, deafened: true, canSpeak: true))
        XCTAssertTrue(VoiceRules.micMuted(intent: false, deafened: false, canSpeak: false))
    }

    func testOnlyBuiltInPhoneRoutesOfferTheSpeakerSwitch() {
        XCTAssertEqual(VoiceRules.speakerOn(hasReceiver: true, outputs: [.builtInSpeaker]), true)
        XCTAssertEqual(VoiceRules.speakerOn(hasReceiver: true, outputs: [.builtInReceiver]), false)
        XCTAssertNil(VoiceRules.speakerOn(hasReceiver: false, outputs: [.builtInSpeaker]))
        XCTAssertNil(VoiceRules.speakerOn(hasReceiver: true, outputs: []))
        for port in [AVAudioSession.Port.headphones, .bluetoothHFP, .bluetoothA2DP, .airPlay, .usbAudio] {
            XCTAssertNil(VoiceRules.speakerOn(hasReceiver: true, outputs: [port]))
            XCTAssertNil(VoiceRules.speakerOn(hasReceiver: true, outputs: [.builtInSpeaker, port]))
        }
    }

    func testOnlyTheWatchedUnmutedShareIsSubscribed() {
        let sam: Int64 = 7
        let ava: Int64 = 9
        let share = VoiceRules.Video(userId: sam, feed: .screen)
        let camera = VoiceRules.Video(userId: sam, feed: .camera)
        func screen(_ userId: Int64, watching: VoiceRules.Video?, muted: Bool = false) -> Bool {
            VoiceRules.subscribe(.screen, of: userId, watching: watching, muted: muted)
        }
        XCTAssertTrue(screen(sam, watching: share))
        XCTAssertFalse(screen(ava, watching: share))
        XCTAssertFalse(screen(sam, watching: nil))
        // Published but muted between shares: not sharing.
        XCTAssertFalse(screen(sam, watching: share, muted: true))
        XCTAssertFalse(screen(sam, watching: camera))
        XCTAssertTrue(VoiceRules.subscribe(.camera, of: sam, watching: camera, muted: false))
        XCTAssertFalse(VoiceRules.subscribe(.camera, of: sam, watching: share, muted: false))
        XCTAssertFalse(VoiceRules.subscribe(.camera, of: sam, watching: camera, muted: true))
    }

    func testOnlyTheWatchedShareAddsAudioToTheMicrophones() {
        let sam: Int64 = 7
        let share = VoiceRules.Video(userId: sam, feed: .screen)
        let camera = VoiceRules.Video(userId: sam, feed: .camera)
        XCTAssertTrue(VoiceRules.subscribe(.microphone, of: sam, watching: nil, muted: false))
        XCTAssertTrue(VoiceRules.subscribe(.screenAudio, of: sam, watching: share, muted: false))
        XCTAssertFalse(VoiceRules.subscribe(.screenAudio, of: sam, watching: camera, muted: false))
        XCTAssertFalse(VoiceRules.subscribe(.screenAudio, of: sam, watching: nil, muted: false))
        XCTAssertFalse(VoiceRules.subscribe(.screenAudio, of: 9, watching: share, muted: false))
    }

    func testLiveKitConnectsToTheServerOriginWithWebSockets() {
        XCTAssertNil(VoiceRules.livekitURL("http://192.168.1.3:4991"))
        XCTAssertEqual(VoiceRules.livekitURL("chat.example.com:8443"), "wss://chat.example.com:8443")
        XCTAssertEqual(VoiceRules.livekitURL("https://chat.example.com"), "wss://chat.example.com")
        XCTAssertNil(VoiceRules.livekitURL("ftp://chat.example.com"))
    }

    func testIdentitiesNameRipcordUsers() {
        XCTAssertEqual(VoiceRules.userId(identity: "user-42"), 42)
        XCTAssertNil(VoiceRules.userId(identity: "bot-42"))
        XCTAssertNil(VoiceRules.userId(identity: nil))
    }
}

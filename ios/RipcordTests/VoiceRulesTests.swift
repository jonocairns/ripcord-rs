import XCTest

@testable import Ripcord

/// The voice decisions the app makes itself: listen-only from the token's
/// sources, what deafening stops, and which shares count as live.
final class VoiceRulesTests: XCTestCase {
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

    func testOnlyTheWatchedUnmutedShareIsSubscribed() {
        let sam: Int64 = 7
        let ava: Int64 = 9
        func screen(_ userId: Int64, watching: Int64?, muted: Bool = false) -> Bool {
            VoiceRules.subscribe(.screen, of: userId, watching: watching, deafened: false, muted: muted)
        }
        XCTAssertTrue(screen(sam, watching: sam))
        XCTAssertFalse(screen(ava, watching: sam))
        XCTAssertFalse(screen(sam, watching: nil))
        // Published but muted between shares: not sharing.
        XCTAssertFalse(screen(sam, watching: sam, muted: true))
    }

    func testDeafenStopsMicrophonesAndShareAudioButNotTheVideo() {
        let sam: Int64 = 7
        XCTAssertTrue(VoiceRules.subscribe(.microphone, of: sam, watching: nil, deafened: false, muted: false))
        XCTAssertFalse(VoiceRules.subscribe(.microphone, of: sam, watching: nil, deafened: true, muted: false))
        XCTAssertTrue(VoiceRules.subscribe(.screenAudio, of: sam, watching: sam, deafened: false, muted: false))
        XCTAssertFalse(VoiceRules.subscribe(.screenAudio, of: sam, watching: sam, deafened: true, muted: false))
        XCTAssertFalse(VoiceRules.subscribe(.screenAudio, of: sam, watching: nil, deafened: false, muted: false))
        XCTAssertTrue(VoiceRules.subscribe(.screen, of: sam, watching: sam, deafened: true, muted: false))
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

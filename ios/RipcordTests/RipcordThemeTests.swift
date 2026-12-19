import SwiftUI
import UIKit
import XCTest

@testable import Ripcord

final class RipcordThemeTests: XCTestCase {
    private let appearances: [(String, UIUserInterfaceStyle, UIAccessibilityContrast)] = [
        ("light", .light, .normal), ("dark", .dark, .normal),
        ("light increased contrast", .light, .high), ("dark increased contrast", .dark, .high),
    ]

    private var palettes: [(String, RipcordTheme.Palette)] {
        #if DEBUG
            [("Quiet", .init()), ("test", .test)]
        #else
            [("Quiet", RipcordTheme.palette)]
        #endif
    }

    private func surfaces(_ p: RipcordTheme.Palette) -> [(String, Color)] {
        [
            ("navigation", p.navigation), ("chat", p.chat), ("raised", p.raised),
            ("selected", p.selected), ("control highlight", p.controlHighlight),
        ]
    }

    @MainActor
    func testLaunchPaletteDrivesSurfaceAndControlColors() {
        var expected = RipcordTheme.Palette()
        #if DEBUG
            let alternate = RipcordTheme.Palette.test
            let launched = RipcordTheme.launchPalette(["RIPCORD_TEST_PALETTE": "1"])
            XCTAssertEqual(darkHex(launched.chat), darkHex(alternate.chat))
            XCTAssertEqual(darkHex(launched.accent), darkHex(alternate.accent))
            XCTAssertNotEqual(darkHex(launched.chat), darkHex(expected.chat))
            XCTAssertNotEqual(darkHex(launched.accent), darkHex(expected.accent))
            XCTAssertEqual(darkHex(RipcordTheme.launchPalette([:]).chat), darkHex(expected.chat))
            if ProcessInfo.processInfo.environment["RIPCORD_TEST_PALETTE"] == "1" { expected = alternate }
        #endif
        XCTAssertEqual(darkHex(RipcordTheme.background), darkHex(expected.chat))
        XCTAssertEqual(darkHex(RipcordTheme.sidebar), darkHex(expected.navigation))
        XCTAssertEqual(darkHex(RipcordTheme.surface), darkHex(expected.raised))
        XCTAssertEqual(darkHex(RipcordTheme.raised), darkHex(expected.controlHighlight))
        XCTAssertEqual(darkHex(RipcordTheme.accent), darkHex(expected.accent))
    }

    @MainActor
    func testQuietMatchesDesktopInDarkAppearance() {
        let p = RipcordTheme.Palette()
        let vectors: [(Color, Int)] = [
            (p.navigation, 0x1D1E25), (p.chat, 0x25262E), (p.raised, 0x30313B),
            (p.body, 0xE1E1EA), (p.secondary, 0xB0B1C0), (p.heading, 0xF4F4F7),
            (p.accent, 0xBAABFF), (p.reaction, 0xBAABFF), (p.focus, 0xBAABFF),
            (p.selected, 0x373841), (p.controlHighlight, 0x43444E), (p.switchOff, 0x787A8B),
            (p.online, 0x50CA92), (p.speaking, 0x50CA92), (p.away, 0xF3C474),
            (p.badge, 0xC4324E), (p.danger, 0xFFA0AE), (p.dangerFill, 0xCC364C),
            (p.silenced, 0xFF8B91), (p.mention, 0xD4CAFF), (p.stage, 0x0C0C10),
            (p.mediaBackdrop, 0), (p.mediaInk, 0xFFFFFF), (p.avatarInk, 0xF4F4F7),
        ]
        for (color, expected) in vectors {
            XCTAssertEqual(darkHex(color), expected)
        }
        for (color, alpha) in [(p.rule, 0x12), (p.hover, 0x0B), (p.controlBorder, 0x20)] {
            let overBlack = rgb(color, traits(.dark, .normal), over: [0, 0, 0])
            XCTAssertEqual(overBlack.map { Int(($0 * 255).rounded()) }, [alpha, alpha, alpha])
        }
    }

    @MainActor
    func testSemanticForegroundsAndLiveTintOnEveryNeutralSurface() {
        for (name, p) in palettes {
            let foregrounds = [
                ("body", p.body), ("heading", p.heading), ("secondary", p.secondary),
                ("accent", p.accent), ("online", p.online), ("away", p.away),
                ("danger", p.danger), ("liveScreen", p.liveScreen),
            ]
            for (appearance, style, contrast) in appearances {
                let traits = traits(style, contrast)
                let minimum = contrast == .high ? 7.0 : 4.5
                for (surfaceName, surface) in surfaces(p) {
                    let context = "\(name) \(appearance) on \(surfaceName)"
                    for (role, ink) in foregrounds {
                        XCTAssertGreaterThanOrEqual(ratio(ink, surface, traits), minimum, "\(context): \(role)")
                    }
                    let badge = rgb(p.liveBadge, traits, over: rgb(surface, traits))
                    XCTAssertGreaterThanOrEqual(
                        ratio(rgb(p.liveScreen, traits), badge), minimum, "\(context): live badge")
                    for icon in [p.focus, p.speaking, p.silenced] {
                        XCTAssertGreaterThanOrEqual(ratio(icon, surface, traits), contrast == .high ? 4.5 : 3, context)
                    }
                }
            }
        }
    }

    @MainActor
    func testFilledControlsCalloutsAndMediaHaveReadableForegrounds() {
        for (name, p) in palettes {
            let pairs = [
                ("accent button", p.onAccent, p.accent),
                ("danger button", p.onDangerFill, p.dangerFill),
                ("legacy danger button", RipcordTheme.onDanger, RipcordTheme.danger),
                ("selected control", p.onSelectedControl, p.body),
                ("danger callout", p.danger, p.dangerSurface),
                ("muted mic", p.silenced, p.dangerSurface),
                ("unread badge", p.onBadge, p.badge),
                ("media", p.mediaInk, p.mediaBackdrop), ("stage", p.mediaInk, p.stage),
            ]
            for (appearance, style, contrast) in appearances {
                let traits = traits(style, contrast)
                for (role, foreground, background) in pairs {
                    XCTAssertGreaterThanOrEqual(
                        ratio(foreground, background, traits), contrast == .high ? 7 : 4.5,
                        "\(name) \(appearance): \(role)")
                }
                for surface in [p.raised, p.onAccent] {
                    XCTAssertGreaterThanOrEqual(
                        ratio(p.switchOff, surface, traits), contrast == .high ? 4.5 : 3,
                        "\(name) \(appearance): switch")
                }
            }
        }
    }

    @MainActor
    func testMentionsAndSelectedReactionsIncludeEveryTintLayer() {
        for (name, p) in palettes {
            for (appearance, style, contrast) in appearances {
                let traits = traits(style, contrast)
                let context = "\(name) \(appearance)"
                let minimum = contrast == .high ? 7.0 : 4.5
                let chat = rgb(p.chat, traits)
                let row = rgb(p.mentionRow, traits, over: chat)
                let selection = rgb(p.selection, traits, over: rgb(p.raised, traits))
                for ink in [p.heading, p.body, p.secondary, p.mention] {
                    XCTAssertGreaterThanOrEqual(ratio(rgb(ink, traits), row), minimum, "\(context): mention row")
                }
                for ink in [p.body, p.mention] {
                    XCTAssertGreaterThanOrEqual(ratio(rgb(ink, traits), selection), minimum, "\(context): selection")
                }
                for base in [chat, row] {
                    let tag = rgb(p.mentionTag, traits, over: base)
                    XCTAssertGreaterThanOrEqual(ratio(rgb(p.mention, traits), tag), minimum, "\(context): tag")
                    let chip = rgb(p.reactionFill, traits, over: base)
                    let stroke = rgb(p.reactionBorder, traits, over: chip)
                    XCTAssertGreaterThanOrEqual(ratio(rgb(p.body, traits), chip), minimum, "\(context): count")
                    XCTAssertGreaterThanOrEqual(ratio(rgb(p.reaction, traits), chip), minimum, "\(context): reaction")
                    XCTAssertGreaterThanOrEqual(ratio(stroke, chip), contrast == .high ? 4.5 : 3, "\(context): stroke")
                }
            }
        }
    }

    @MainActor
    func testBoundariesRemainVisibleAndIncreaseWithContrast() {
        for (name, p) in palettes {
            for style in [UIUserInterfaceStyle.light, .dark] {
                for (surfaceName, surface) in surfaces(p) {
                    let normal = ratio(p.border, surface, traits(style, .normal))
                    let increased = ratio(p.border, surface, traits(style, .high))
                    XCTAssertGreaterThanOrEqual(normal, 3, "\(name) \(surfaceName)")
                    XCTAssertGreaterThanOrEqual(increased, 4.5, "\(name) \(surfaceName)")
                    XCTAssertGreaterThan(increased, normal, "\(name) \(surfaceName)")
                }
            }
        }
    }

    @MainActor
    func testAvatarSlotsMatchDesktopAndKeepInitialsReadable() {
        let slots = [0x804459, 0x8C4939, 0x306A60, 0x295181, 0x67508D, 0x883967, 0x50519A, 0x24616B]
        for (index, hex) in slots.enumerated() {
            XCTAssertEqual(darkHex(RipcordTheme.avatarColor(for: Int64(index))), hex)
        }
        let wrapped: [(Int64, Int)] = [(8, 0), (17, 1), (-3, 3), (-14, 6), (.min, 0), (.max, 7)]
        for (id, slot) in wrapped {
            XCTAssertEqual(darkHex(RipcordTheme.avatarColor(for: id)), slots[slot], "user \(id)")
        }
        XCTAssertEqual(RipcordTheme.avatarColors.count, 8)
        for (index, color) in RipcordTheme.avatarColors.enumerated() {
            let baseline = rgb(color, traits(.dark, .normal))
            for (appearance, style, contrast) in appearances {
                let traits = traits(style, contrast)
                XCTAssertGreaterThanOrEqual(
                    ratio(RipcordTheme.palette.avatarInk, color, traits), 4.5, "avatar \(index): \(appearance)")
                XCTAssertGreaterThanOrEqual(
                    ratio(.white, color, traits), 4.5, "avatar \(index): \(appearance)")
                XCTAssertEqual(rgb(color, traits), baseline, "avatar \(index): \(appearance)")
            }
        }
    }

    @MainActor
    func testPublicTokensResolveToDifferentSystemAppearances() {
        let neutral = surfaces(RipcordTheme.palette)
        for (_, color) in neutral + [("text", RipcordTheme.text), ("accent", RipcordTheme.accent)] {
            XCTAssertNotEqual(rgb(color, traits(.light, .normal)), rgb(color, traits(.dark, .normal)))
        }
        for color in [RipcordTheme.text, RipcordTheme.muted, RipcordTheme.accent, RipcordTheme.border] {
            for style in [UIUserInterfaceStyle.light, .dark] {
                XCTAssertNotEqual(rgb(color, traits(style, .normal)), rgb(color, traits(style, .high)))
            }
        }
    }

    @MainActor
    private func traits(_ style: UIUserInterfaceStyle, _ contrast: UIAccessibilityContrast)
        -> UITraitCollection
    {
        UITraitCollection {
            $0.userInterfaceStyle = style
            $0.accessibilityContrast = contrast
            $0.displayGamut = .SRGB
        }
    }

    @MainActor
    private func darkHex(_ color: Color) -> Int {
        rgb(color, traits(.dark, .normal)).reduce(0) { $0 * 256 + Int(($1 * 255).rounded()) }
    }

    @MainActor
    private func rgb(_ color: Color, _ traits: UITraitCollection, over background: [Double]? = nil) -> [Double] {
        let resolved = UIColor(color).resolvedColor(with: traits)
        var red: CGFloat = 0
        var green: CGFloat = 0
        var blue: CGFloat = 0
        var alpha: CGFloat = 0
        XCTAssertTrue(resolved.getRed(&red, green: &green, blue: &blue, alpha: &alpha))
        let channels = [Double(red), Double(green), Double(blue)]
        if let background {
            let opacity = Double(alpha)
            return zip(channels, background).map { $0 * opacity + $1 * (1 - opacity) }
        }
        XCTAssertEqual(alpha, 1, accuracy: 0.0001, "Contrast contracts require opaque tokens")
        return channels
    }

    @MainActor
    private func ratio(_ foreground: Color, _ background: Color, _ traits: UITraitCollection)
        -> Double
    {
        ratio(rgb(foreground, traits), rgb(background, traits))
    }

    private func ratio(_ foreground: [Double], _ background: [Double]) -> Double {
        let first = luminance(foreground)
        let second = luminance(background)
        return (max(first, second) + 0.05) / (min(first, second) + 0.05)
    }

    private func luminance(_ rgb: [Double]) -> Double {
        zip(rgb, [0.2126, 0.7152, 0.0722]).reduce(0) { result, pair in
            let (channel, weight) = pair
            let linear = channel <= 0.04045 ? channel / 12.92 : pow((channel + 0.055) / 1.055, 2.4)
            return result + linear * weight
        }
    }
}

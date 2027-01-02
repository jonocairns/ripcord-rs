import SwiftUI
import UIKit

enum RipcordTheme {
    #if DEBUG
        static let palette = launchPalette(ProcessInfo.processInfo.environment)

        static func launchPalette(_ environment: [String: String]) -> Palette {
            environment["RIPCORD_TEST_PALETTE"] == "1" ? .test : Palette()
        }
    #else
        static let palette = Palette()
    #endif

    /// Dusk Quiet matches desktop in dark appearance. UIKit resolves each color again
    /// when the system appearance or Increased Contrast changes, including in VoiceWidget.
    struct Palette {
        var navigation = adaptive(light: 0xEDECF3, dark: 0x1D1E25, highLight: 0xF2F1F7, highDark: 0x08090D)
        var chat = adaptive(light: 0xFAF9FD, dark: 0x25262E, highLight: 0xFFFFFF, highDark: 0x111217)
        var raised = adaptive(light: 0xF0EFF6, dark: 0x30313B, highLight: 0xF6F5FA, highDark: 0x1B1C23)
        var selected = adaptive(light: 0xE5E4EE, dark: 0x373841, highLight: 0xEFEEF6, highDark: 0x21222B)
        var controlHighlight = adaptive(light: 0xDFDEE9, dark: 0x43444E, highLight: 0xEBEAF4, highDark: 0x272832)
        let homeStart = adaptive(light: 0xE0DCF0, dark: 0x302C4D, highLight: 0xEFEBFA, highDark: 0x1B1832)
        let homeEnd = adaptive(light: 0xCFC5EC, dark: 0x47396D, highLight: 0xDDD5F3, highDark: 0x302550)
        let duskMultiply = Color(uiColor: uiColor(0x8676B8))
        let duskShade = Color(uiColor: uiColor(0x241C48))
        let headerAction = adaptive(light: 0xE7E4F0, dark: 0x61577E, highLight: 0xFFFFFF, highDark: 0x3F3457)
        var dock = adaptive(light: 0xFFFFFF, dark: 0x30313B, highLight: 0xFFFFFF, highDark: 0x1B1C23)

        let body = adaptive(light: 0x292932, dark: 0xE1E1EA, highLight: 0x15151B, highDark: 0xFFFFFF)
        let secondary = adaptive(light: 0x565664, dark: 0xB0B1C0, highLight: 0x393946, highDark: 0xD1D2DF)
        let heading = adaptive(light: 0x1D1E25, dark: 0xF4F4F7, highLight: 0x08090D, highDark: 0xFFFFFF)
        var accent = adaptive(light: 0x562DAA, dark: 0xBAABFF, highLight: 0x35117C, highDark: 0xD7CEFF)
        let onAccent = adaptive(light: 0xFFFFFF, dark: 0x1D1E25, highLight: 0xFFFFFF, highDark: 0x08090D)
        var focus: Color { accent }

        // Quiet hairlines decorate surfaces. Use the opaque border for essential boundaries.
        private let overlay = adaptive(light: 0, dark: 0xFFFFFF, highLight: 0, highDark: 0xFFFFFF)
        var rule: Color { overlay.opacity(18.0 / 255) }
        var controlBorder: Color { overlay.opacity(32.0 / 255) }
        let border = adaptive(light: 0x6D6B79, dark: 0x9698AB, highLight: 0x4A475D, highDark: 0xA8AABC)

        let badge = adaptive(light: 0xC4324E, dark: 0xC4324E, highLight: 0x991932, highDark: 0x991932)
        let onBadge = Color.white
        let danger = adaptive(light: 0xA31F38, dark: 0xFFA0AE, highLight: 0x770923, highDark: 0xFFC0CB)
        let dangerSurface = adaptive(light: 0xFCE9ED, dark: 0x492A35, highLight: 0xFFF2F5, highDark: 0x35121D)
        let dangerFill = adaptive(light: 0xCC364C, dark: 0xCC364C, highLight: 0x991932, highDark: 0x991932)
        let onDangerFill = Color.white

        var mention = adaptive(light: 0x421887, dark: 0xD4CAFF, highLight: 0x250651, highDark: 0xEEEAFF)
        var mentionRow: Color { mention.opacity(0.05) }
        var mentionTag: Color { mention.opacity(0.14) }
        var reaction: Color { accent }
        var reactionFill: Color { reaction.opacity(0.14) }
        var reactionBorder: Color { reaction.opacity(0.72) }

        let online = adaptive(light: 0x146141, dark: 0x50CA92, highLight: 0x00462C, highDark: 0x86EBBA)
        let away = adaptive(light: 0x804600, dark: 0xF3C474, highLight: 0x603000, highDark: 0xFFDA94)
        var speaking: Color { online }
        let silenced = adaptive(light: 0x9E2439, dark: 0xFF8B91, highLight: 0x770923, highDark: 0xFFABB5)
        var liveScreen: Color { mention }
        var liveBadge: Color { liveScreen.opacity(0.15) }
        let stage = Color(uiColor: uiColor(0x0C0C10))
        let mediaBackdrop = Color.black
        var mediaScrim: Color { mediaBackdrop.opacity(0.8) }
        let mediaInk = Color.white

        // Desktop's heading ink stays light on the same eight dark fills in either appearance.
        let avatarInk = adaptive(light: 0xF4F4F7, dark: 0xF4F4F7, highLight: 0xFFFFFF, highDark: 0xFFFFFF)
        let avatars = [
            0x804459, 0x8C4939, 0x306A60, 0x295181, 0x67508D, 0x883967, 0x50519A, 0x24616B,
        ].map { Color(uiColor: uiColor($0)) }

        #if DEBUG
            static let test = Palette(
                navigation: adaptive(light: 0xD8EFE7, dark: 0x06231F, highLight: 0xE5F6EF, highDark: 0x001510),
                chat: adaptive(light: 0xF2FCF9, dark: 0x102D2B, highLight: 0xF9FFFC, highDark: 0x041C18),
                raised: adaptive(light: 0xE5F4EE, dark: 0x193633, highLight: 0xEFFAF6, highDark: 0x06231F),
                selected: adaptive(light: 0xD8EFE3, dark: 0x21413D, highLight: 0xE5F6EF, highDark: 0x0C2924),
                controlHighlight: adaptive(light: 0xD2EBE1, dark: 0x254741, highLight: 0xE0F2EB, highDark: 0x10322B),
                dock: adaptive(light: 0xE5F4EE, dark: 0x193633, highLight: 0xEFFAF6, highDark: 0x06231F),
                accent: adaptive(light: 0x7B3E00, dark: 0xFFCD42, highLight: 0x4B2000, highDark: 0xFFE499),
                mention: adaptive(light: 0x3C5100, dark: 0xD8FF82, highLight: 0x1E2A00, highDark: 0xEBFFC3))
        #endif
    }

    enum Typography {
        static let home = Font.title.bold()
        static let tab = Font.caption2.weight(.semibold)
        static let heading = Font.title3.weight(.semibold)
        static let title = Font.callout.weight(.semibold)
        static let message = Font.body
        static let author = Font.callout.weight(.semibold)
        static let navigation = Font.subheadline.weight(.medium)
        static let section = Font.footnote.weight(.semibold)
        static let timestamp = Font.caption
        static let input = Font.body
        static let label = Font.subheadline.weight(.medium)
        static let caption = Font.footnote
    }

    enum Space {
        static let xs: CGFloat = 4
        static let sm: CGFloat = 8
        static let md: CGFloat = 12
        static let lg: CGFloat = 16
        static let xl: CGFloat = 24
        static let messageInset = lg
        static let avatarGap = lg
        static let groupGap = lg
    }

    enum Radius {
        static let sm: CGFloat = 4
        static let control: CGFloat = 8
        static let panel: CGFloat = 12
        static let home: CGFloat = 24
        static let dock: CGFloat = 32
    }

    enum Size {
        static let touch: CGFloat = 44
        static let avatar: CGFloat = 40
        static let onlineAvatar: CGFloat = 34
        static let seatAvatar: CGFloat = 28
        static let previewAvatar: CGFloat = 20
        static let channelIcon: CGFloat = 20
        static let mark: CGFloat = 76
        static let rowMark: CGFloat = 28
        static let tab: CGFloat = 54
        static let serverIcon: CGFloat = 60
    }

    static func avatarColor(for userId: Int64) -> Color {
        palette.avatars[Int(userId.magnitude % 8)]
    }

    private static func adaptive(light: UInt32, dark: UInt32, highLight: UInt32, highDark: UInt32)
        -> Color
    {
        Color(uiColor: UIColor { traits in
            let isDark = traits.userInterfaceStyle == .dark
            let highContrast = traits.accessibilityContrast == .high
            return uiColor(highContrast ? (isDark ? highDark : highLight) : (isDark ? dark : light))
        })
    }

    private static func uiColor(_ rgb: UInt32) -> UIColor {
        UIColor(
            red: CGFloat((rgb >> 16) & 0xFF) / 255,
            green: CGFloat((rgb >> 8) & 0xFF) / 255,
            blue: CGFloat(rgb & 0xFF) / 255,
            alpha: 1)
    }
}

import SwiftUI

struct RipcordMark: View {
    var width = RipcordTheme.Size.mark

    var body: some View {
        Image(decorative: "RipcordLogo").resizable().interpolation(.high).scaledToFit()
            .frame(width: width).foregroundStyle(RipcordTheme.palette.accent)
    }
}

struct AboutView: View {
    private let repository = URL(string: "https://github.com/jonocairns/ripcord-rs")!
    @ScaledMetric(relativeTo: .subheadline) private var descriptionWidth: CGFloat = 264

    var body: some View {
        let p = RipcordTheme.palette
        ScrollView {
            VStack(spacing: 0) {
                RipcordMark()
                Text("Ripcord").font(RipcordTheme.Typography.home).foregroundStyle(p.heading)
                    .accessibilityAddTraits(.isHeader).padding(.top, RipcordTheme.Space.md)
                if let version = Bundle.main.object(forInfoDictionaryKey: "CFBundleShortVersionString") as? String {
                    Text("Version \(version)").font(RipcordTheme.Typography.caption).foregroundStyle(p.secondary)
                        .padding(.top, RipcordTheme.Space.xs)
                }
                Text("A self-hosted chat app with voice, video and screen share.")
                    .multilineTextAlignment(.center).frame(maxWidth: descriptionWidth)
                    .padding(.top, RipcordTheme.Space.lg)
                VStack(spacing: 0) {
                    link("Source code", to: repository)
                    Divider()
                    link("Run your own server", to: repository.appending(path: "blob/main/docs/self-hosting.md"))
                    Divider()
                    link("Report a problem", to: repository.appending(path: "issues"))
                    Divider()
                    link("MIT License", to: repository.appending(path: "blob/main/LICENSE"))
                }
                .padding(.horizontal, RipcordTheme.Space.lg + RipcordTheme.Space.xs)
                .background(p.raised, in: RoundedRectangle(cornerRadius: RipcordTheme.Radius.home))
                .padding(.top, 2 * RipcordTheme.Space.lg)
                Text("Links open on GitHub.").font(RipcordTheme.Typography.caption).foregroundStyle(p.secondary)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .padding(.horizontal, RipcordTheme.Space.lg + RipcordTheme.Space.xs)
                    .padding(.top, RipcordTheme.Space.sm)
            }
            .font(RipcordTheme.Typography.navigation).foregroundStyle(p.body)
            .padding(.horizontal, RipcordTheme.Space.lg).padding(.vertical, RipcordTheme.Space.xl)
        }
        .navigationTitle("About").navigationBarTitleDisplayMode(.inline)
        .background(p.navigation)
    }

    private func link(_ title: String, to url: URL) -> some View {
        Link(destination: url) {
            HStack {
                Text(title)
                Spacer(minLength: RipcordTheme.Space.sm)
                Image(systemName: "arrow.up.right").font(RipcordTheme.Typography.section)
                    .foregroundStyle(RipcordTheme.palette.secondary).accessibilityHidden(true)
            }
            .frame(minHeight: RipcordTheme.Size.touch)
            .padding(.vertical, RipcordTheme.Space.xs).contentShape(Rectangle())
        }
        .buttonStyle(.plain)
    }
}

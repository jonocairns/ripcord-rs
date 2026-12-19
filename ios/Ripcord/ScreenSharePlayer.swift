import LiveKit
import SwiftUI

/// The watched screen share, full screen, with pinch to zoom. Controls hide
/// after a few seconds unless VoiceOver is on.
struct ScreenSharePlayer: View {
    let voice: VoiceModel
    let name: String
    @Environment(\.dismiss) private var dismiss
    @Environment(\.accessibilityVoiceOverEnabled) private var voiceOverEnabled
    @Environment(\.dynamicTypeSize) private var dynamicTypeSize
    @State private var zoom: CGFloat = 1
    @State private var showControls = true
    @State private var lastInteraction = Date()
    @GestureState private var magnification: CGFloat = 1

    var body: some View {
        let colors = RipcordTheme.palette
        ZStack {
            if let track = voice.watchedTrack {
                colors.mediaBackdrop
                SwiftUIVideoView(track, layoutMode: .fit)
                    .scaleEffect(min(4, max(1, zoom * magnification)))
                    .accessibilityElement()
                    .accessibilityLabel("Screen shared by \(name)")
                    .accessibilityValue("\(Int(zoom * 100)) percent zoom")
                    .accessibilityAdjustableAction { direction in
                        switch direction {
                        case .increment: zoom = min(4, zoom + 0.5)
                        case .decrement: zoom = max(1, zoom - 0.5)
                        @unknown default: return
                        }
                    }
                    .accessibilityIdentifier("expandedScreenVideo")
            } else {
                colors.stage
                ProgressView("Connecting to screen share…")
                    .font(RipcordTheme.Typography.label).multilineTextAlignment(.center)
                    .tint(colors.mediaInk).foregroundStyle(colors.mediaInk)
            }
        }
        .ignoresSafeArea()
        .contentShape(Rectangle())
        .gesture(
            MagnificationGesture()
                .updating($magnification) { value, state, _ in state = value }
                .onEnded { value in zoom = min(4, max(1, zoom * value)) }
        )
        .onTapGesture(count: 2) {
            zoom = zoom == 1 ? 2 : 1
            showControls = true
            lastInteraction = Date()
        }
        .onTapGesture { showControls.toggle() }
        .overlay {
            if showControls || voiceOverEnabled {
                VStack(spacing: 0) {
                    HStack(spacing: RipcordTheme.Space.sm) {
                        Label(name, systemImage: "rectangle.on.rectangle")
                            .lineLimit(1).truncationMode(.middle)
                        Spacer(minLength: 0)
                        Button {
                            dismiss()
                        } label: {
                            Image(systemName: "chevron.down")
                                .dynamicTypeSize(...DynamicTypeSize.xxxLarge)
                                .frame(width: RipcordTheme.Size.touch, height: RipcordTheme.Size.touch)
                                .contentShape(Rectangle())
                        }
                        .accessibilityLabel("Minimise screen share")
                        .accessibilityIdentifier("closeScreenPlayer")
                    }
                    .padding(.horizontal, RipcordTheme.Space.lg).padding(.vertical, RipcordTheme.Space.sm)
                    .foregroundStyle(colors.mediaInk)
                    .background { colors.mediaBackdrop.opacity(0.8).ignoresSafeArea(edges: .top) }
                    Spacer(minLength: 0)
                    let stacked = dynamicTypeSize.isAccessibilitySize
                    let layout = stacked
                        ? AnyLayout(VStackLayout(spacing: RipcordTheme.Space.sm))
                        : AnyLayout(HStackLayout(spacing: RipcordTheme.Space.sm))
                    layout {
                        if zoom > 1 {
                            Button {
                                zoom = 1
                                lastInteraction = Date()
                            } label: {
                                Text("Reset zoom")
                                    .frame(minHeight: RipcordTheme.Size.touch).padding(.horizontal, RipcordTheme.Space.lg)
                                    .foregroundStyle(colors.mediaInk)
                                    .background(colors.mediaBackdrop.opacity(0.8), in: Capsule())
                                    .contentShape(Rectangle())
                            }
                        }
                        if !stacked { Spacer(minLength: 0) }
                        Button(role: .destructive) {
                            voice.stopWatching()
                            dismiss()
                        } label: {
                            Label("Stop watching", systemImage: "xmark")
                                .frame(minHeight: RipcordTheme.Size.touch).padding(.horizontal, RipcordTheme.Space.lg)
                                .foregroundStyle(colors.onDangerFill)
                                .background(colors.dangerFill, in: Capsule())
                                .contentShape(Rectangle())
                        }
                    }
                    .padding(.horizontal, RipcordTheme.Space.lg).padding(.vertical, RipcordTheme.Space.sm)
                }
                .buttonStyle(.plain).font(RipcordTheme.Typography.title)
            }
        }
        .background(colors.mediaBackdrop).statusBarHidden()
        .persistentSystemOverlays(.hidden)
        .onChange(of: showControls) { _, _ in lastInteraction = Date() }
        .task(id: lastInteraction) {
            guard showControls, !voiceOverEnabled else { return }
            do { try await Task.sleep(for: .seconds(3)) } catch { return }
            showControls = false
        }
        // The share stopped or muted, or the call ended.
        .onChange(of: voice.watching) { _, id in if id == nil { dismiss() } }
    }
}

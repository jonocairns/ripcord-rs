import LiveKit
import SwiftUI

/// The watched video, full screen, with pinch to zoom. Keep the camera
/// indicator and stop control visible while sending local video.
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
        let camera = voice.watching?.feed == .camera
        ZStack {
            if let track = voice.watchedTrack {
                colors.mediaBackdrop
                SwiftUIVideoView(track, layoutMode: .fit)
                    .scaleEffect(min(4, max(1, zoom * magnification)))
                    .accessibilityElement()
                    .accessibilityLabel(camera ? "Camera shared by \(name)" : "Screen shared by \(name)")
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
                ProgressView(camera ? "Connecting to camera…" : "Connecting to screen share…")
                    .font(RipcordTheme.Typography.label).multilineTextAlignment(.center)
                    .tint(colors.mediaInk).foregroundStyle(colors.mediaInk)
            }
        }
        .clipped()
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
        .safeAreaInset(edge: .top, spacing: 0) {
            VStack(spacing: 0) {
                if voice.screen.sharing {
                    ScreenBroadcastBar(live: voice.screen.phase == .live) { voice.screen.stop() }
                        .background(colors.navigation)
                }
                if showControls || voiceOverEnabled || voice.camera.position != nil {
                    HStack(spacing: RipcordTheme.Space.sm) {
                        Label(name, systemImage: camera ? "video" : "rectangle.on.rectangle")
                            .lineLimit(1).truncationMode(.middle)
                        Spacer(minLength: 0)
                        if voice.camera.position != nil {
                            Button("Stop camera") { voice.camera.stop() }
                                .frame(minHeight: RipcordTheme.Size.touch)
                                .accessibilityIdentifier("stopCamera")
                        }
                        Button {
                            dismiss()
                        } label: {
                            Image(systemName: "chevron.down")
                                .dynamicTypeSize(...DynamicTypeSize.xxxLarge)
                                .frame(width: RipcordTheme.Size.touch, height: RipcordTheme.Size.touch)
                                .contentShape(Rectangle())
                        }
                        .accessibilityLabel(camera ? "Minimise camera" : "Minimise screen share")
                        .accessibilityIdentifier("closeScreenPlayer")
                    }
                    .padding(.horizontal, RipcordTheme.Space.lg).padding(.vertical, RipcordTheme.Space.sm)
                    .foregroundStyle(colors.mediaInk)
                    .background { colors.mediaScrim.ignoresSafeArea(edges: .top) }
                }
            }
        }
        .safeAreaInset(edge: .bottom, spacing: 0) {
            if showControls || voiceOverEnabled {
                let stacked = dynamicTypeSize.isAccessibilitySize
                let layout =
                    stacked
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
                                .background(colors.mediaScrim, in: Capsule())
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
        }
        .buttonStyle(.plain).font(RipcordTheme.Typography.title)
        .background { colors.mediaBackdrop.ignoresSafeArea() }
        .statusBarHidden()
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

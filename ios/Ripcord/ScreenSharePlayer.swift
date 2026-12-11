import LiveKit
import SwiftUI

/// The watched screen share, full screen, with pinch to zoom. Controls hide
/// after a few seconds unless VoiceOver is on.
struct ScreenSharePlayer: View {
    let voice: VoiceModel
    let name: String
    @Environment(\.dismiss) private var dismiss
    @Environment(\.accessibilityVoiceOverEnabled) private var voiceOverEnabled
    @State private var zoom: CGFloat = 1
    @State private var showControls = true
    @State private var lastInteraction = Date()
    @GestureState private var magnification: CGFloat = 1

    var body: some View {
        ZStack {
            Color.black
            if let track = voice.watchedTrack {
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
            if showControls {
                VStack {
                    HStack {
                        Label(name, systemImage: "rectangle.on.rectangle")
                            .font(.subheadline.weight(.semibold)).lineLimit(1)
                        Spacer()
                        Button {
                            dismiss()
                        } label: {
                            Image(systemName: "chevron.down").frame(width: 44, height: 44)
                        }
                        .accessibilityLabel("Minimise screen share")
                        .accessibilityIdentifier("closeScreenPlayer")
                    }
                    .padding(.horizontal, 16).padding(.top, 8).padding(.bottom, 24)
                    .foregroundStyle(.white)
                    .background {
                        LinearGradient(colors: [.black.opacity(0.8), .clear], startPoint: .top, endPoint: .bottom)
                            .ignoresSafeArea(edges: .top)
                    }
                    Spacer()
                    HStack {
                        if zoom > 1 {
                            Button {
                                zoom = 1
                                lastInteraction = Date()
                            } label: {
                                Text("Reset zoom").frame(minHeight: 44).padding(.horizontal, 14)
                                    .foregroundStyle(.white).background(.black.opacity(0.65), in: Capsule())
                            }
                        }
                        Spacer()
                        Button(role: .destructive) {
                            voice.stopWatching()
                            dismiss()
                        } label: {
                            Label("Stop watching", systemImage: "xmark")
                                .frame(minHeight: 44).padding(.horizontal, 14)
                                .foregroundStyle(RipcordTheme.danger)
                                .background(RipcordTheme.dangerSurface, in: Capsule())
                        }
                    }
                    .buttonStyle(.plain).font(.subheadline.weight(.semibold))
                    .padding(.horizontal, 16).padding(.bottom, 8).padding(.top, 24)
                    .background {
                        LinearGradient(colors: [.clear, .black.opacity(0.8)], startPoint: .top, endPoint: .bottom)
                            .ignoresSafeArea(edges: .bottom)
                    }
                }
            }
        }
        .background(.black).preferredColorScheme(.dark).statusBarHidden()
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

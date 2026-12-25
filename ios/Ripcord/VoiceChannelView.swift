import LiveKit
import SwiftUI

/// A voice channel: who is in it, with speaking indicators, the button to
/// join, and local and remote video.
struct VoiceChannelView: View {
    let session: SessionModel
    let channelId: Int64
    @State private var expanded = false

    private var channel: Channel? {
        session.state?.channels.first { $0.id == channelId }
    }

    /// The channel's seats, by user id, from the server's state.
    private var members: [VoiceMember] {
        (session.state?.voice ?? []).filter { $0.channelId == channelId }
            .sorted { $0.userId < $1.userId }
    }

    var body: some View {
        Group {
            if let voice = session.voice, let channel {
                content(voice, channel: channel)
            }
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .background { RipcordTheme.palette.chat.ignoresSafeArea() }
        .navigationTitle(channel?.name ?? "")
        .navigationBarTitleDisplayMode(.inline)
        .toolbarBackground(RipcordTheme.palette.navigation, for: .navigationBar)
        .toolbarBackground(.visible, for: .navigationBar)
        .fullScreenCover(isPresented: $expanded) {
            if let voice = session.voice {
                ScreenSharePlayer(voice: voice, name: shareName(of: voice.watching?.userId ?? 0, voice: voice))
            }
        }
    }

    private func content(_ voice: VoiceModel, channel: Channel) -> some View {
        let seats = members
        let joined = voice.channelId == channelId
        let inset = RipcordTheme.Space.lg
        return GeometryReader { bounds in
            ScrollView {
                VStack(alignment: .leading, spacing: inset) {
                    if !joined {
                        invitation(voice, channel: channel)
                        Text("\(seats.count) in this channel")
                            .font(RipcordTheme.Typography.section)
                            .foregroundStyle(RipcordTheme.palette.secondary)
                            .accessibilityAddTraits(.isHeader)
                            .accessibilityIdentifier("voiceMemberCount")
                    } else {
                        if let watching = voice.watching {
                            watched(voice, source: watching, bounds: bounds.size)
                        }
                        if voice.sources.contains(.camera) {
                            cameraControls(voice)
                        }
                        if CallScreen.directory != nil {
                            screenControls(voice)
                        }
                        if voice.camera.interrupted {
                            Label(voice.sources.contains(.camera)
                                ? "Your camera stopped. Share it again to continue."
                                : "Your camera stopped. Camera sharing is unavailable in this channel.",
                                systemImage: "video.slash")
                                .font(RipcordTheme.Typography.label).foregroundStyle(RipcordTheme.palette.body)
                                .accessibilityIdentifier("cameraInterrupted")
                        }
                        ForEach(voice.videos, id: \.self) { video in
                            if video != voice.watching {
                                WatchLive(name: shareName(of: video.userId, voice: voice),
                                          camera: video.feed == .camera) { voice.watch(video) }
                            }
                        }
                    }
                    if let error = voice.errorMessage {
                        Label(error, systemImage: "exclamationmark.triangle")
                            .font(RipcordTheme.Typography.label).foregroundStyle(RipcordTheme.palette.danger)
                            .accessibilityIdentifier("voiceError")
                    }
                    VoiceFaces(faces: seats.map { face($0, voice: voice) }, width: bounds.size.width - 2 * inset,
                               watching: joined && (voice.watching != nil || voice.camera.position != nil))
                        .frame(maxHeight: .infinity, alignment: joined ? .center : .top)
                }
                .padding(inset)
                .frame(minHeight: bounds.size.height, alignment: .top)
            }
        }
    }

    private func invitation(_ voice: VoiceModel, channel: Channel) -> some View {
        VStack(alignment: .leading, spacing: RipcordTheme.Space.md) {
            HStack(spacing: RipcordTheme.Space.sm) {
                Image(systemName: "speaker.wave.2")
                    .foregroundStyle(RipcordTheme.palette.accent).accessibilityHidden(true)
                Text("Hang out in \(channel.name)")
                    .foregroundStyle(RipcordTheme.palette.heading).fixedSize(horizontal: false, vertical: true)
                    .accessibilityAddTraits(.isHeader)
            }
            .font(RipcordTheme.Typography.heading)
            Text("Talk, listen, or watch live video.")
                .font(RipcordTheme.Typography.label).foregroundStyle(RipcordTheme.palette.secondary)
            Button {
                Task { await voice.join(channelId) }
            } label: {
                HStack(spacing: RipcordTheme.Space.sm) {
                    if voice.joiningChannel == channelId { ProgressView() }
                    Text("Join voice")
                }
            }
            .buttonStyle(PrimaryButtonStyle())
            .disabled(voice.joiningChannel != nil || session.status != .connected)
            .accessibilityIdentifier("joinVoice")
        }
        .padding(.vertical, RipcordTheme.Space.sm)
    }

    @ViewBuilder private func screenControls(_ voice: VoiceModel) -> some View {
        let screen = voice.screen
        let colors = RipcordTheme.palette
        let allowed = voice.sources.contains(.screenShare)
        if allowed && !screen.sharing {
            VStack(alignment: .leading, spacing: RipcordTheme.Space.sm) {
                if screen.phase == .picking || screen.phase == .confirming {
                    Text(screen.phase == .picking ? "Choose Start Broadcast in iOS, then confirm here." : "Share your entire screen?")
                        .font(RipcordTheme.Typography.heading).foregroundStyle(colors.heading)
                    Text("Everyone in this call can see other apps, messages and notifications. App audio stays off. Your call mic stays as it is.")
                        .font(RipcordTheme.Typography.label).foregroundStyle(colors.body)
                        .accessibilityIdentifier("screenWarning")
                    if screen.phase == .confirming {
                        Button("Share with this call") { voice.shareScreen(confirm: true) }
                            .buttonStyle(PrimaryButtonStyle()).accessibilityIdentifier("confirmScreen")
                    }
                    Button("Cancel") { screen.stop() }
                        .frame(maxWidth: .infinity, minHeight: RipcordTheme.Size.touch)
                        .accessibilityIdentifier("cancelScreen")
                } else {
                    Button { voice.shareScreen() } label: {
                        Label("Share screen", systemImage: "rectangle.on.rectangle")
                            .font(RipcordTheme.Typography.title).frame(maxWidth: .infinity, minHeight: RipcordTheme.Size.touch)
                            .background(colors.controlHighlight, in: RoundedRectangle(cornerRadius: RipcordTheme.Radius.panel))
                    }
                    .disabled(screen.phase != .idle || voice.showsReconnecting || session.status != .connected)
                    .accessibilityIdentifier("shareScreen")
                    Text("iOS captures other apps and notifications. Confirm here before anyone can see them.")
                        .font(RipcordTheme.Typography.caption).foregroundStyle(colors.secondary)
                }
            }
            .onDisappear { screen.cancelPending() }
        }
        if let notice = screen.notice {
            Label(allowed ? notice : "Screen sharing stopped. You can’t share your screen in this channel.", systemImage: "rectangle.slash")
                .font(RipcordTheme.Typography.label).foregroundStyle(colors.body)
                .accessibilityIdentifier("screenNotice")
        }
    }

    @ViewBuilder private func cameraControls(_ voice: VoiceModel) -> some View {
        let camera = voice.camera
        let colors = RipcordTheme.palette
        if let position = camera.position {
            HStack(spacing: RipcordTheme.Space.md) {
                if let track = camera.preview {
                    SwiftUIVideoView(track, layoutMode: .fit, mirrorMode: position == .front ? .mirror : .off)
                        .frame(width: 3 * RipcordTheme.Size.touch, height: 2 * RipcordTheme.Size.touch)
                        .background(colors.stage).clipShape(RoundedRectangle(cornerRadius: RipcordTheme.Radius.control))
                        .accessibilityElement().accessibilityLabel("Your camera preview")
                        .accessibilityIdentifier("cameraPreview")
                } else { ProgressView() }
                VStack(alignment: .leading, spacing: RipcordTheme.Space.xs) {
                    Text(camera.busy ? "Starting…" : "Live")
                        .font(RipcordTheme.Typography.section).foregroundStyle(colors.liveScreen)
                    Text(position == .front ? "Front camera" : "Rear camera")
                        .font(RipcordTheme.Typography.label).foregroundStyle(colors.heading)
                }
                Spacer(minLength: 0)
                Button { voice.shareCamera(position == .front ? .back : .front) } label: {
                    Image(systemName: "camera.rotate").font(RipcordTheme.Typography.heading)
                        .frame(width: RipcordTheme.Size.touch, height: RipcordTheme.Size.touch)
                        .contentShape(Rectangle())
                }
                .disabled(camera.busy).accessibilityLabel("Flip camera").accessibilityIdentifier("flipCamera")
            }
        } else {
            Menu {
                Button("Share front camera") { voice.shareCamera(.front) }
                Button("Share rear camera") { voice.shareCamera(.back) }
            } label: {
                Label("Share camera", systemImage: "video")
                    .font(RipcordTheme.Typography.title).frame(maxWidth: .infinity, minHeight: RipcordTheme.Size.touch)
                    .background(colors.controlHighlight, in: RoundedRectangle(cornerRadius: RipcordTheme.Radius.panel))
            }
            .disabled(camera.busy || voice.showsReconnecting || session.status != .connected)
            .accessibilityIdentifier("shareCamera")
            if let error = camera.error {
                Label(error, systemImage: "exclamationmark.triangle")
                    .font(RipcordTheme.Typography.label).foregroundStyle(colors.danger)
                    .accessibilityIdentifier("cameraError")
            }
        }
    }

    @ViewBuilder private func watched(_ voice: VoiceModel, source: VoiceRules.Video, bounds: CGSize) -> some View {
        let colors = RipcordTheme.palette
        let name = shareName(of: source.userId, voice: voice)
        let camera = source.feed == .camera
        let width = bounds.width - 2 * RipcordTheme.Space.lg
        let height = bounds.height - 2 * RipcordTheme.Space.lg - RipcordTheme.Size.touch - RipcordTheme.Space.md
        let video = voice.watchedVideo
        let ratio = video.width > 0 ? CGFloat(video.height) / CGFloat(video.width) : 9 / 16
        VStack(alignment: .leading, spacing: RipcordTheme.Space.md) {
            HStack(spacing: RipcordTheme.Space.sm) {
                Text(camera ? "\(name)’s camera" : name).font(RipcordTheme.Typography.title)
                    .foregroundStyle(colors.heading).lineLimit(1).truncationMode(.middle)
                Text("Live").font(RipcordTheme.Typography.section).foregroundStyle(colors.liveScreen)
                    .padding(.horizontal, RipcordTheme.Space.sm).padding(.vertical, RipcordTheme.Space.xs)
                    .background(colors.liveBadge, in: Capsule()).fixedSize()
                Spacer(minLength: 0)
                Button { voice.stopWatching() } label: {
                    Image(systemName: "xmark")
                        .frame(width: RipcordTheme.Size.touch, height: RipcordTheme.Size.touch)
                        .contentShape(Rectangle())
                }
                .accessibilityLabel("Stop watching").accessibilityIdentifier("stopWatching")
                Button { expanded = true } label: {
                    Image(systemName: "arrow.up.left.and.arrow.down.right")
                        .frame(width: RipcordTheme.Size.touch, height: RipcordTheme.Size.touch)
                        .contentShape(Rectangle())
                }
                .accessibilityLabel(camera ? "Expand camera" : "Expand screen share").accessibilityIdentifier("expandScreen")
            }
            .buttonStyle(.plain).font(RipcordTheme.Typography.title).dynamicTypeSize(...DynamicTypeSize.xxxLarge)
            .foregroundStyle(colors.body)
            ZStack {
                if let track = voice.watchedTrack {
                    colors.mediaBackdrop
                    SwiftUIVideoView(track, layoutMode: .fit)
                } else {
                    colors.stage
                    ProgressView(camera ? "Connecting to camera…" : "Connecting to screen share…")
                        .font(RipcordTheme.Typography.label).multilineTextAlignment(.center)
                        .tint(colors.mediaInk).foregroundStyle(colors.mediaInk)
                }
            }
            .frame(height: max(RipcordTheme.Size.touch, min(width * ratio, height)))
            .contentShape(Rectangle())
            .onTapGesture { expanded = true }
            .accessibilityElement()
            .accessibilityLabel(camera ? "Camera shared by \(name)" : "Screen shared by \(name)")
            .accessibilityValue(videoValue(voice.watchedVideo))
            .accessibilityIdentifier(camera ? "cameraVideo" : "screenVideo")
            .accessibilityAddTraits(.isButton)
            .accessibilityAction { expanded = true }
        }
    }

    private func face(_ member: VoiceMember, voice: VoiceModel) -> VoiceFace {
        let mine = member.userId == voice.myId
        let joined = voice.channelId == channelId
        // Local controls change before the server echoes the new seat state.
        let local = mine && joined
        let audio: VoiceFace.Audio
        if local ? voice.deafened : member.state.soundMuted { audio = .deafened }
        else if local && !voice.canSpeak { audio = .listenOnly }
        else if local ? voice.micMuted : member.state.micMuted { audio = .muted }
        else if joined && voice.speaking.contains(member.userId) { audio = .speaking }
        else { audio = .quiet }
        let name = session.directory.profileNames[member.userId] ?? "User \(member.userId)"
        let sharing = joined ? voice.videos.contains(.init(userId: member.userId, feed: .screen)) : member.state.sharingScreen
        return VoiceFace(id: member.userId, name: name, imageURL: avatarURL(of: member.userId), mine: mine, audio: audio,
                         sharingAs: sharing ? shareName(of: member.userId, voice: voice) : nil)
    }

    /// The watched share's decoded size and frame count, for VoiceOver and
    /// the UI tests.
    private func videoValue(_ video: VoiceModel.WatchedVideo) -> String {
        guard video.frames > 0 else { return "Waiting for video" }
        return "\(video.width)x\(video.height), \(video.frames) frames"
    }

    private func shareName(of userId: Int64, voice: VoiceModel) -> String {
        let directory = session.directory
        let name = directory.profileNames[userId] ?? "User \(userId)"
        guard voice.channelId == channelId, voice.videos.contains(where: {
            $0.userId != userId && directory.profileNames[$0.userId]?.localizedLowercase == name.localizedLowercase
        }) else { return name }
        return directory.directNames[userId] ?? name
    }

    private func avatarURL(of userId: Int64) -> URL? {
        session.directory.byId[userId]?.avatar.flatMap(session.url(of:))
    }
}

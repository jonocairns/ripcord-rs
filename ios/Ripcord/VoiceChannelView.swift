import LiveKit
import SwiftUI

/// A voice channel: who is in it, with speaking indicators, the button to
/// join, and the screen share being watched.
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
                ScreenSharePlayer(voice: voice, name: shareName(of: voice.watching ?? 0, voice: voice))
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
                            watched(voice, userId: watching)
                        }
                        ForEach(voice.sharers, id: \.self) { id in
                            if id != voice.watching && id != voice.myId {
                                WatchLive(name: shareName(of: id, voice: voice)) { voice.watch(id) }
                            }
                        }
                    }
                    if let error = voice.errorMessage {
                        Label(error, systemImage: "exclamationmark.triangle")
                            .font(RipcordTheme.Typography.label).foregroundStyle(RipcordTheme.palette.danger)
                            .accessibilityIdentifier("voiceError")
                    }
                    VoiceFaces(faces: seats.map { face($0, voice: voice) }, width: bounds.size.width - 2 * inset,
                               watching: joined && voice.watching != nil)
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
            Text("Talk, listen, or watch someone’s screen.")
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

    @ViewBuilder private func watched(_ voice: VoiceModel, userId: Int64) -> some View {
        let colors = RipcordTheme.palette
        let name = shareName(of: userId, voice: voice)
        VStack(alignment: .leading, spacing: RipcordTheme.Space.md) {
            HStack(spacing: RipcordTheme.Space.sm) {
                Text(name).font(RipcordTheme.Typography.title)
                    .foregroundStyle(colors.heading).fixedSize(horizontal: false, vertical: true)
                Text("Live").font(RipcordTheme.Typography.section).foregroundStyle(colors.liveScreen)
                    .padding(.horizontal, RipcordTheme.Space.sm).padding(.vertical, RipcordTheme.Space.xs)
                    .background(colors.liveBadge, in: Capsule()).fixedSize()
            }
            ZStack {
                if let track = voice.watchedTrack {
                    colors.mediaBackdrop
                    SwiftUIVideoView(track, layoutMode: .fit)
                } else {
                    colors.stage
                    ProgressView("Connecting to screen share…")
                        .font(RipcordTheme.Typography.label).multilineTextAlignment(.center)
                        .tint(colors.mediaInk).foregroundStyle(colors.mediaInk)
                        .padding(.top, RipcordTheme.Size.touch)
                }
            }
            .aspectRatio(16 / 9, contentMode: .fit)
            .clipShape(RoundedRectangle(cornerRadius: RipcordTheme.Radius.panel))
            .contentShape(Rectangle())
            .onTapGesture { expanded = true }
            .accessibilityElement()
            .accessibilityLabel("Screen shared by \(name)")
            .accessibilityValue(videoValue(voice.watchedVideo))
            .accessibilityIdentifier("screenVideo")
            .accessibilityAddTraits(.isButton)
            .accessibilityAction { expanded = true }
            .overlay(alignment: .topTrailing) {
                HStack(spacing: 0) {
                    Button {
                        voice.stopWatching()
                    } label: {
                        Image(systemName: "xmark")
                            .frame(width: RipcordTheme.Size.touch, height: RipcordTheme.Size.touch)
                            .contentShape(Rectangle())
                    }
                    .accessibilityLabel("Stop watching").accessibilityIdentifier("stopWatching")
                    Button {
                        expanded = true
                    } label: {
                        Image(systemName: "arrow.up.left.and.arrow.down.right")
                            .frame(width: RipcordTheme.Size.touch, height: RipcordTheme.Size.touch)
                            .contentShape(Rectangle())
                    }
                    .accessibilityLabel("Expand screen share").accessibilityIdentifier("expandScreen")
                }
                .buttonStyle(.plain).font(RipcordTheme.Typography.title).dynamicTypeSize(...DynamicTypeSize.xxxLarge)
                .foregroundStyle(colors.mediaInk)
                .background(colors.mediaScrim, in: Capsule()).padding(RipcordTheme.Space.sm)
            }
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
        let sharing = joined ? voice.sharers.contains(member.userId) : member.state.sharingScreen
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
        guard voice.channelId == channelId, voice.sharers.contains(where: {
            $0 != userId && directory.profileNames[$0]?.localizedLowercase == name.localizedLowercase
        }) else { return name }
        return directory.directNames[userId] ?? name
    }

    private func avatarURL(of userId: Int64) -> URL? {
        session.directory.byId[userId]?.avatar.flatMap(session.url(of:))
    }
}

import LiveKit
import SwiftUI

/// A voice channel: who is in it, with speaking indicators, the button to
/// join, and the screen share being watched.
struct VoiceChannelView: View {
    let session: SessionModel
    let channelId: Int64
    @State private var expanded = false
    @Environment(\.dynamicTypeSize) private var dynamicTypeSize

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
                ScreenSharePlayer(voice: voice, name: name(of: voice.watching ?? 0))
            }
        }
    }

    private func content(_ voice: VoiceModel, channel: Channel) -> some View {
        let seats = members
        let smallCall = voice.channelId == channelId && voice.watching == nil && seats.count <= 2
        let minimumWidth: CGFloat = dynamicTypeSize.isAccessibilitySize ? 250 : 150
        return ScrollView {
            VStack(alignment: .leading, spacing: RipcordTheme.Space.lg) {
                if voice.channelId != channelId {
                    invitation(voice, channel: channel)
                } else if let watching = voice.watching {
                    watched(voice, userId: watching)
                }
                Text("\(seats.count) in this channel")
                    .font(RipcordTheme.Typography.section)
                    .foregroundStyle(RipcordTheme.palette.secondary)
                    .accessibilityAddTraits(.isHeader)
                    .accessibilityIdentifier("voiceMemberCount")
                LazyVGrid(
                    columns: [
                        GridItem(
                            .adaptive(minimum: smallCall || seats.count == 1 ? 320 : minimumWidth),
                            spacing: RipcordTheme.Space.md, alignment: .top)
                    ], spacing: RipcordTheme.Space.md
                ) {
                    ForEach(seats, id: \.userId) { member in
                        tile(member, voice: voice)
                            .frame(maxWidth: .infinity, minHeight: smallCall ? 250 : 204)
                            .background(RipcordTheme.palette.raised,
                                        in: RoundedRectangle(cornerRadius: RipcordTheme.Radius.panel))
                    }
                }
                if let error = voice.errorMessage {
                    Label(error, systemImage: "exclamationmark.triangle")
                        .font(RipcordTheme.Typography.label).foregroundStyle(RipcordTheme.palette.danger)
                        .accessibilityIdentifier("voiceError")
                }
            }
            .padding(RipcordTheme.Space.lg)
            .frame(maxWidth: .infinity, alignment: .leading)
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
        VStack(alignment: .leading, spacing: RipcordTheme.Space.md) {
            HStack(spacing: RipcordTheme.Space.sm) {
                Text(name(of: userId)).font(RipcordTheme.Typography.title)
                    .foregroundStyle(colors.heading).lineLimit(2)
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
            .accessibilityLabel("Screen shared by \(name(of: userId))")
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
                .background(colors.mediaBackdrop.opacity(0.8), in: Capsule()).padding(RipcordTheme.Space.sm)
            }
        }
    }

    private func tile(_ member: VoiceMember, voice: VoiceModel) -> some View {
        let mine = member.userId == voice.myId
        // The member's own state from the server, but this user's from the
        // call, which changes first.
        let micMuted = mine && voice.channelId == channelId ? voice.micMuted : member.state.micMuted
        let deafened = mine && voice.channelId == channelId ? voice.deafened : member.state.soundMuted
        let speaking = voice.channelId == channelId && voice.speaking.contains(member.userId)
        let sharing = voice.channelId == channelId
            ? voice.sharers.contains(member.userId) : member.state.sharingScreen
        let name = name(of: member.userId)
        let colors = RipcordTheme.palette
        return VStack(spacing: RipcordTheme.Space.sm) {
            VStack(spacing: RipcordTheme.Space.md) {
                MemberAvatar(
                    name: name, userId: member.userId, imageURL: avatarURL(of: member.userId),
                    prominent: true
                )
                .padding(RipcordTheme.Space.xs)
                .overlay {
                    if speaking { Circle().strokeBorder(colors.online, lineWidth: 3) }
                }
                Text(mine ? "\(name) (you)" : name)
                    .font(RipcordTheme.Typography.title).foregroundStyle(colors.heading)
                    .multilineTextAlignment(.center)
            }
            .accessibilityElement(children: .combine)
            .accessibilityValue(speaking ? "Speaking" : "Not speaking")
            .accessibilityIdentifier("voiceMember-\(name)")
            if sharing && voice.channelId == channelId && !mine {
                Button {
                    if voice.watching == member.userId {
                        voice.stopWatching()
                    } else {
                        voice.watch(member.userId)
                    }
                } label: {
                    Label(
                        voice.watching == member.userId ? "Watching" : "Watch live",
                        systemImage: "rectangle.on.rectangle"
                    )
                    .font(RipcordTheme.Typography.section).foregroundStyle(colors.liveScreen)
                    .padding(RipcordTheme.Space.sm)
                    .background(colors.liveBadge, in: RoundedRectangle(cornerRadius: RipcordTheme.Radius.control))
                    .frame(minWidth: RipcordTheme.Size.touch, minHeight: RipcordTheme.Size.touch)
                    .contentShape(Rectangle())
                }
                .buttonStyle(.plain)
                .accessibilityLabel(
                    "\(voice.watching == member.userId ? "Stop watching" : "Watch") \(name)’s screen")
                .accessibilityIdentifier("watch-\(name)")
            } else if sharing {
                Text("Sharing screen").font(RipcordTheme.Typography.section).foregroundStyle(colors.liveScreen)
                    .padding(.horizontal, RipcordTheme.Space.sm).padding(.vertical, RipcordTheme.Space.xs)
                    .background(colors.liveBadge, in: Capsule())
            } else if voice.channelId == channelId && !micMuted && !deafened {
                Label(
                    speaking ? "Speaking" : "Listening",
                    systemImage: speaking ? "waveform" : "headphones"
                )
                .font(RipcordTheme.Typography.caption)
                .foregroundStyle(speaking ? colors.online : colors.secondary)
                .frame(minHeight: RipcordTheme.Size.touch)
            }
            if micMuted || deafened {
                Label(
                    deafened ? "Deafened" : "Muted",
                    systemImage: deafened ? "headphones.slash" : "mic.slash.fill"
                )
                .font(RipcordTheme.Typography.caption)
                .foregroundStyle(colors.silenced)
                .frame(minHeight: sharing ? 0 : RipcordTheme.Size.touch)
            }
        }
        .padding(RipcordTheme.Space.lg)
    }

    /// The watched share's decoded size and frame count, for VoiceOver and
    /// the UI tests.
    private func videoValue(_ video: VoiceModel.WatchedVideo) -> String {
        guard video.frames > 0 else { return "Waiting for video" }
        return "\(video.width)x\(video.height), \(video.frames) frames"
    }

    private func name(of userId: Int64) -> String {
        session.state?.members.first { $0.id == userId }?.name ?? "User \(userId)"
    }

    private func avatarURL(of userId: Int64) -> URL? {
        guard let avatar = session.state?.members.first(where: { $0.id == userId })?.avatar
        else { return nil }
        return session.url(of: avatar)
    }
}

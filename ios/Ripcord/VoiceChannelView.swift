import LiveKit
import SwiftUI

/// A voice channel: who is in it, with speaking indicators, the button to
/// join, and the screen share being watched.
struct VoiceChannelView: View {
    let session: SessionModel
    let channelId: Int64
    @State private var expanded = false
    @Environment(\.dynamicTypeSize) private var dynamicTypeSize
    @ScaledMetric(relativeTo: .body) private var controlIconSize = 17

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
        .background { RipcordTheme.background.ignoresSafeArea() }
        .navigationTitle(channel?.name ?? "")
        .navigationBarTitleDisplayMode(.inline)
        .toolbarBackground(RipcordTheme.sidebar, for: .navigationBar)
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
            VStack(alignment: .leading, spacing: 16) {
                if voice.channelId != channelId {
                    invitation(voice, channel: channel)
                } else if let watching = voice.watching {
                    watched(voice, userId: watching)
                }
                Text("\(seats.count) in this channel")
                    .font(.subheadline.weight(.semibold))
                    .foregroundStyle(RipcordTheme.muted)
                    .accessibilityAddTraits(.isHeader)
                    .accessibilityIdentifier("voiceMemberCount")
                LazyVGrid(
                    columns: [
                        GridItem(
                            .adaptive(minimum: smallCall || seats.count == 1 ? 320 : minimumWidth),
                            spacing: 12, alignment: .top)
                    ], spacing: 12
                ) {
                    ForEach(seats, id: \.userId) { member in
                        tile(member, voice: voice)
                            .frame(maxWidth: .infinity, minHeight: smallCall ? 250 : 204)
                            .background(RipcordTheme.surface, in: RoundedRectangle(cornerRadius: 20))
                    }
                }
                if let error = voice.errorMessage {
                    Label(error, systemImage: "exclamationmark.triangle")
                        .foregroundStyle(RipcordTheme.danger)
                        .accessibilityIdentifier("voiceError")
                }
            }
            .padding()
            .frame(maxWidth: .infinity, alignment: .leading)
        }
    }

    private func invitation(_ voice: VoiceModel, channel: Channel) -> some View {
        VStack(alignment: .leading, spacing: 12) {
            Image(systemName: "speaker.wave.2.fill")
                .font(.system(size: 36)).foregroundStyle(RipcordTheme.accent)
                .frame(width: 80, height: 80)
                .background(RipcordTheme.raised, in: RoundedRectangle(cornerRadius: 24))
                .accessibilityHidden(true)
            Text("Hang out in \(channel.name)")
                .font(.title2.bold()).fixedSize(horizontal: false, vertical: true)
            Text("Talk, listen, or watch someone’s screen.")
                .foregroundStyle(RipcordTheme.muted)
            Button {
                Task { await voice.join(channelId) }
            } label: {
                HStack {
                    if voice.joiningChannel == channelId { ProgressView() }
                    Text("Join voice").bold()
                }
                .frame(maxWidth: .infinity)
            }
            .buttonStyle(.borderedProminent).controlSize(.large)
            .buttonBorderShape(.roundedRectangle)
            .foregroundStyle(RipcordTheme.onAccent)
            .disabled(voice.joiningChannel != nil || session.status != .connected)
            .accessibilityIdentifier("joinVoice")
        }
        .padding(.vertical, 8)
    }

    @ViewBuilder private func watched(_ voice: VoiceModel, userId: Int64) -> some View {
        VStack(alignment: .leading, spacing: 12) {
            HStack {
                Text(name(of: userId)).font(.subheadline.weight(.semibold)).lineLimit(2)
                    .layoutPriority(1)
                Text("Live").font(.caption2.bold()).foregroundStyle(RipcordTheme.liveScreen)
                    .padding(.horizontal, 7).padding(.vertical, 4)
                    .background(RipcordTheme.liveScreen.opacity(0.15), in: Capsule())
                Spacer()
            }
            ZStack {
                Color.black
                if let track = voice.watchedTrack {
                    SwiftUIVideoView(track, layoutMode: .fit)
                } else {
                    ProgressView("Connecting to screen share…").tint(.white).foregroundStyle(.white)
                }
            }
            .aspectRatio(16 / 9, contentMode: .fit)
            .clipShape(RoundedRectangle(cornerRadius: 12))
            .contentShape(Rectangle())
            .onTapGesture { expanded = true }
            .accessibilityElement()
            .accessibilityLabel("Screen shared by \(name(of: userId))")
            .accessibilityValue(videoValue(voice.watchedVideo))
            .accessibilityIdentifier("screenVideo")
            .accessibilityAddTraits(.isButton)
            .overlay(alignment: .topTrailing) {
                HStack(spacing: 0) {
                    Button {
                        voice.stopWatching()
                    } label: {
                        Image(systemName: "xmark").frame(minWidth: 44, minHeight: 44)
                    }
                    .accessibilityLabel("Stop watching").accessibilityIdentifier("stopWatching")
                    Button {
                        expanded = true
                    } label: {
                        Image(systemName: "arrow.up.left.and.arrow.down.right")
                            .frame(minWidth: 44, minHeight: 44)
                    }
                    .accessibilityLabel("Expand screen share").accessibilityIdentifier("expandScreen")
                }
                .font(.system(size: min(controlIconSize, 22), weight: .semibold))
                .foregroundStyle(RipcordTheme.text)
                .background(RipcordTheme.sidebar.opacity(0.95), in: Capsule()).padding(6)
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
        return VStack(spacing: 10) {
            VStack(spacing: 10) {
                MemberAvatar(
                    name: name, userId: member.userId, imageURL: avatarURL(of: member.userId),
                    prominent: true
                )
                .padding(3)
                .overlay {
                    Circle().strokeBorder(RipcordTheme.online, lineWidth: 3).opacity(speaking ? 1 : 0)
                }
                Text(mine ? "\(name) (you)" : name)
                    .font(.subheadline.weight(.medium)).multilineTextAlignment(.center)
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
                        .font(.caption.weight(.semibold)).foregroundStyle(RipcordTheme.liveScreen)
                        .padding(.horizontal, 10).padding(.vertical, 7)
                        .background(RipcordTheme.liveScreen.opacity(0.15), in: Capsule())
                        .frame(minHeight: 44)
                }
                .buttonStyle(.plain)
                .accessibilityLabel(
                    "\(voice.watching == member.userId ? "Stop watching" : "Watch") \(name)’s screen")
                .accessibilityIdentifier("watch-\(name)")
            } else if sharing {
                Text("Sharing screen").font(.caption).foregroundStyle(RipcordTheme.liveScreen)
            } else if voice.channelId == channelId && !micMuted && !deafened {
                Label(
                    speaking ? "Speaking" : "Listening",
                    systemImage: speaking ? "waveform" : "headphones"
                )
                    .font(.caption.weight(.medium))
                    .foregroundStyle(speaking ? RipcordTheme.online : RipcordTheme.muted)
                    .frame(minHeight: 44)
            }
            if micMuted || deafened {
                Label(
                    deafened ? "Deafened" : "Muted",
                    systemImage: deafened ? "headphones.slash" : "mic.slash.fill"
                )
                .font(.caption.weight(.medium))
                .foregroundStyle(RipcordTheme.danger)
                .frame(minHeight: sharing ? 0 : 44)
            }
        }
        .padding(16)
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

import ActivityKit
import SwiftUI
import WidgetKit

@main
struct VoiceWidget: Widget {
    var body: some WidgetConfiguration {
        // The default tap opens the containing app, including from the Island.
        ActivityConfiguration(for: VoiceAttributes.self) { context in
            CallSummary(state: context.state)
                .padding(RipcordTheme.Space.lg)
                .activityBackgroundTint(RipcordTheme.palette.navigation)
        } dynamicIsland: { context in
            let state = context.state
            // The Island stays black even when the Lock Screen uses light appearance.
            return DynamicIsland {
                DynamicIslandExpandedRegion(.center) {
                    CallSummary(state: state)
                        .padding(.horizontal, RipcordTheme.Space.md)
                        .environment(\.colorScheme, .dark)
                }
            } compactLeading: {
                state.connectionIcon.environment(\.colorScheme, .dark)
            } compactTrailing: {
                state.microphoneIcon.environment(\.colorScheme, .dark)
            } minimal: {
                state.microphoneIcon.environment(\.colorScheme, .dark)
                    .accessibilityLabel("\(state.channel), \(state.connection), \(state.microphone)")
            }
        }
    }
}

private extension VoiceAttributes.ContentState {
    var connection: String { reconnecting ? "Reconnecting" : "Voice connected" }
    var microphone: String { muted ? "Muted" : "Unmuted" }

    var connectionIcon: some View {
        Image(systemName: reconnecting ? "arrow.triangle.2.circlepath" : "waveform")
            .foregroundStyle(reconnecting ? RipcordTheme.palette.away : RipcordTheme.palette.online)
            .accessibilityLabel("\(channel), \(connection)")
    }

    var microphoneIcon: some View {
        Image(systemName: muted ? "mic.slash.fill" : "mic.fill")
            .foregroundStyle(muted ? RipcordTheme.palette.silenced : RipcordTheme.palette.body)
            .accessibilityLabel(microphone)
    }
}

struct CallSummary: View {
    let state: VoiceAttributes.ContentState

    var body: some View {
        HStack(spacing: RipcordTheme.Space.md) {
            state.connectionIcon.font(RipcordTheme.Typography.heading)
            VStack(alignment: .leading, spacing: RipcordTheme.Space.xs) {
                Text(state.channel).font(RipcordTheme.Typography.title)
                    .foregroundStyle(RipcordTheme.palette.heading).lineLimit(1).truncationMode(.middle)
                Text(state.connection).font(RipcordTheme.Typography.caption)
                    .foregroundStyle(RipcordTheme.palette.secondary)
            }
            Spacer(minLength: 0)
            VStack(spacing: RipcordTheme.Space.xs) {
                state.microphoneIcon.font(RipcordTheme.Typography.heading)
                Text(state.microphone).font(RipcordTheme.Typography.timestamp)
            }
            .layoutPriority(1)
        }
        .foregroundStyle(RipcordTheme.palette.body)
        .accessibilityElement(children: .ignore)
        .accessibilityLabel("\(state.channel), \(state.connection), \(state.microphone)")
    }
}

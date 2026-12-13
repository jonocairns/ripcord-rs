import ActivityKit
import SwiftUI
import WidgetKit

@main
struct VoiceWidget: Widget {
    var body: some WidgetConfiguration {
        // The default tap opens the containing app, including from the Island.
        ActivityConfiguration(for: VoiceAttributes.self) { context in
            CallSummary(state: context.state)
                .padding()
                .activityBackgroundTint(RipcordTheme.sidebar)
        } dynamicIsland: { context in
            let state = context.state
            return DynamicIsland {
                DynamicIslandExpandedRegion(.center) {
                    CallSummary(state: state)
                        .padding(.horizontal, 14)
                }
            } compactLeading: {
                state.connectionIcon
            } compactTrailing: {
                state.microphoneIcon
            } minimal: {
                state.microphoneIcon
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
            .foregroundStyle(reconnecting ? RipcordTheme.away : RipcordTheme.online)
            .accessibilityLabel("\(channel), \(connection)")
    }

    var microphoneIcon: some View {
        Image(systemName: muted ? "mic.slash.fill" : "mic.fill")
            .foregroundStyle(muted ? RipcordTheme.danger : RipcordTheme.text)
            .accessibilityLabel(microphone)
    }
}

struct CallSummary: View {
    let state: VoiceAttributes.ContentState

    var body: some View {
        HStack(spacing: 12) {
            state.connectionIcon.font(.title2.weight(.semibold))
            VStack(alignment: .leading, spacing: 3) {
                Text(state.channel).font(.headline).lineLimit(1)
                Text(state.connection).font(.subheadline).foregroundStyle(RipcordTheme.muted)
            }
            Spacer(minLength: 0)
            VStack(spacing: 3) {
                state.microphoneIcon.font(.title3)
                Text(state.microphone).font(.caption.weight(.medium))
            }
            .layoutPriority(1)
        }
        .foregroundStyle(RipcordTheme.text)
        .accessibilityElement(children: .ignore)
        .accessibilityLabel("\(state.channel), \(state.connection), \(state.microphone)")
    }
}

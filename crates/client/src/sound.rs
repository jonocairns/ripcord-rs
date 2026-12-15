use crate::{State, protocol::Event};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sound {
    Message,
    Disconnect,
    Join,
    Leave,
    Mute,
    Unmute,
    Deafen,
    Undeafen,
    StreamStarted,
    StreamEnded,
    ViewerJoined,
    ViewerLeft,
}

impl Sound {
    pub fn mp3(self) -> &'static [u8] {
        match self {
            Self::Message => include_bytes!("../../../assets/sounds/message1.mp3"),
            Self::Disconnect => include_bytes!("../../../assets/sounds/disconnect.mp3"),
            Self::Join => include_bytes!("../../../assets/sounds/user_join.mp3"),
            Self::Leave => include_bytes!("../../../assets/sounds/user_leave.mp3"),
            Self::Mute => include_bytes!("../../../assets/sounds/mute.mp3"),
            Self::Unmute => include_bytes!("../../../assets/sounds/unmute.mp3"),
            Self::Deafen => include_bytes!("../../../assets/sounds/deafen.mp3"),
            Self::Undeafen => include_bytes!("../../../assets/sounds/undeafen.mp3"),
            Self::StreamStarted => include_bytes!("../../../assets/sounds/stream_started.mp3"),
            Self::StreamEnded => include_bytes!("../../../assets/sounds/stream_ended.mp3"),
            Self::ViewerJoined => include_bytes!("../../../assets/sounds/stream_user_joined.mp3"),
            Self::ViewerLeft => include_bytes!("../../../assets/sounds/stream_user_left.mp3"),
        }
    }
}

impl State {
    /// Compare each live event with the state *before* applying it. Ready
    /// snapshots and echoes of our own controls must stay silent.
    pub(crate) fn sound(&self, event: &Event) -> Option<(Option<i64>, Sound)> {
        if let Event::MessageCreated(message) = event {
            return self
                .is_unread_message(message)
                .then_some((None, Sound::Message));
        }
        let channel = self.my_voice()?.channel_id;
        let peer = |id| self.voice.get(&id).filter(|s| s.channel_id == channel);
        let sound = match event {
            Event::VoiceJoined(s) if s.channel_id == channel && peer(s.user_id).is_none() => {
                Sound::Join
            }
            Event::VoiceLeft(s)
                if s.channel_id == channel
                    && s.user_id != self.me.id
                    && peer(s.user_id).is_some() =>
            {
                Sound::Leave
            }
            Event::VoiceStateUpdated(s) if s.channel_id == channel && s.user_id != self.me.id => {
                let old = peer(s.user_id)?.state;
                let started = (s.state.webcam_enabled && !old.webcam_enabled)
                    || (s.state.sharing_screen && !old.sharing_screen);
                if !started
                    || self.voice.values().any(|other| {
                        other.channel_id == channel
                            && other.user_id != s.user_id
                            && (other.state.webcam_enabled || other.state.sharing_screen)
                    })
                {
                    return None;
                }
                Sound::StreamStarted
            }
            Event::VoiceWatcher(viewer) if viewer.channel_id == channel => {
                if viewer.joined {
                    Sound::ViewerJoined
                } else {
                    Sound::ViewerLeft
                }
            }
            _ => return None,
        };
        Some((Some(channel), sound))
    }
}

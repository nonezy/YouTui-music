// The original line icons are from Lucide. See assets/icons/LICENSE.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Icon {
    Settings,
    AudioLines,
    ChevronDown,
    ChevronUp,
    SkipBack,
    SkipForward,
    Play,
    Pause,
    Download,
    Check,
    Loader,
    ThumbsUp,
    ThumbsDown,
    ListPlus,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IconTone {
    Normal,
    Focused,
    Selected,
}

impl Icon {
    pub fn png_tinted(self, tone: IconTone) -> &'static str {
        let (normal, focused) = match self {
            Self::Settings => (
                include_str!("../assets/icons/settings.b64"),
                include_str!("../assets/icons/settings-focus.b64"),
            ),
            Self::AudioLines => (
                include_str!("../assets/icons/audio-lines.b64"),
                include_str!("../assets/icons/audio-lines-focus.b64"),
            ),
            Self::ChevronDown => (
                include_str!("../assets/icons/chevron-down.b64"),
                include_str!("../assets/icons/chevron-down-focus.b64"),
            ),
            Self::ChevronUp => (
                include_str!("../assets/icons/chevron-up.b64"),
                include_str!("../assets/icons/chevron-up-focus.b64"),
            ),
            Self::SkipBack => (
                include_str!("../assets/icons/skip-back.b64"),
                include_str!("../assets/icons/skip-back-focus.b64"),
            ),
            Self::SkipForward => (
                include_str!("../assets/icons/skip-forward.b64"),
                include_str!("../assets/icons/skip-forward-focus.b64"),
            ),
            Self::Play => (
                include_str!("../assets/icons/play.b64"),
                include_str!("../assets/icons/play-focus.b64"),
            ),
            Self::Pause => (
                include_str!("../assets/icons/pause.b64"),
                include_str!("../assets/icons/pause-focus.b64"),
            ),
            Self::Download => (
                include_str!("../assets/icons/download.b64"),
                include_str!("../assets/icons/download-focus.b64"),
            ),
            Self::Check => (
                include_str!("../assets/icons/check.b64"),
                include_str!("../assets/icons/check-focus.b64"),
            ),
            Self::Loader => (
                include_str!("../assets/icons/loader.b64"),
                include_str!("../assets/icons/loader-focus.b64"),
            ),
            Self::ThumbsUp => (
                include_str!("../assets/icons/thumbs-up.b64"),
                include_str!("../assets/icons/thumbs-up-focus.b64"),
            ),
            Self::ThumbsDown => (
                include_str!("../assets/icons/thumbs-down.b64"),
                include_str!("../assets/icons/thumbs-down-focus.b64"),
            ),
            Self::ListPlus => (
                include_str!("../assets/icons/list-plus.b64"),
                include_str!("../assets/icons/list-plus-focus.b64"),
            ),
        };
        match (self, tone) {
            (_, IconTone::Focused) => focused,
            (Self::ThumbsUp, IconTone::Selected) => {
                include_str!("../assets/icons/thumbs-up-selected.b64")
            }
            (Self::ThumbsDown, IconTone::Selected) => {
                include_str!("../assets/icons/thumbs-down-selected.b64")
            }
            _ => normal,
        }
    }

    pub fn symbol(self) -> &'static str {
        match self {
            Self::Settings => "⚙",
            Self::AudioLines => "∿",
            Self::ChevronDown => "⌄",
            Self::ChevronUp => "⌃",
            Self::SkipBack => "│◀",
            Self::SkipForward => "▶│",
            Self::Play => "▶",
            Self::Pause => "Ⅱ",
            Self::Download => "↓",
            Self::Check => "✓",
            Self::Loader => "↻",
            Self::ThumbsUp => "👍\u{fe0e}",
            Self::ThumbsDown => "👎\u{fe0e}",
            Self::ListPlus => "+",
        }
    }
}

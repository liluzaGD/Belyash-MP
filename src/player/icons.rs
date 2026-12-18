//! Phosphor Icons, @phosphor-icons/core 2.1.1. See assets/phosphor/LICENSE.
//! Embed only the player subset so a portable build needs no icon font or files.
use super::*;

macro_rules! icons {
    ($($name:ident => $file:literal,)+) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub(super) enum Icon {
            $($name,)+
        }

        impl Icon {
            fn data(self) -> &'static [u8] {
                match self {
                    $(Self::$name => include_bytes!(concat!("../../assets/phosphor/", $file, ".svg")),)+
                }
            }

            #[cfg(test)]
            const ALL: &'static [Self] = &[$(Self::$name,)+];
        }
    };
}

icons! {
    Library => "books",
    Search => "magnifying-glass",
    Waveform => "waveform",
    ForYou => "sparkle",
    Discover => "compass",
    Settings => "gear-six",
    Dark => "moon",
    Light => "sun",
    Refresh => "arrow-clockwise",
    Back => "arrow-left",
    Forward => "arrow-right",
    Open => "caret-right",
    Close => "x",
    Lock => "lock-key",
    Artist => "user",
    Album => "vinyl-record",
    Music => "music-notes",
    Lyrics => "microphone-stage",
    Queue => "playlist",
    Shuffle => "shuffle",
    Repeat => "repeat",
    RepeatOne => "repeat-once",
    Muted => "speaker-x",
    VolumeQuiet => "speaker-none",
    VolumeLow => "speaker-low",
    VolumeHigh => "speaker-high",
    Play => "play-fill",
    Pause => "pause-fill",
    Previous => "skip-back-fill",
    Next => "skip-forward-fill",
    Plus => "plus",
    Add => "plus-circle",
    Check => "check",
    Saved => "check-circle",
    Restore => "arrow-counter-clockwise",
    Pending => "dots-three-bold",
    Loading => "hourglass-medium",
    Warning => "warning-circle",
}

impl Icon {
    pub(super) fn render(self, edge: f32, color: u32) -> gpui::Svg {
        // GPUI needs an explicit foreground even when the parent sets a text color.
        gpui::svg()
            .data(self.data())
            .text_color(rgb(color))
            .flex_none()
            .size(px(edge))
    }

    pub(super) fn playback(playing: bool) -> Self {
        if playing { Self::Pause } else { Self::Play }
    }
}

#[test]
fn every_icon_renders_at_control_size() {
    for &icon in Icon::ALL {
        let tree = resvg::usvg::Tree::from_data(icon.data(), &Default::default())
            .unwrap_or_else(|e| panic!("{icon:?}: {e}"));
        let size = tree.size();
        assert_eq!(size.width(), size.height(), "{icon:?}");
        let mut pixels = tiny_skia::Pixmap::new(18, 18).unwrap();
        let scale = 18. / size.width();
        resvg::render(
            &tree,
            tiny_skia::Transform::from_scale(scale, scale),
            &mut pixels.as_mut(),
        );
        assert!(
            pixels.pixels().iter().any(|pixel| pixel.alpha() > 128),
            "{icon:?}"
        );
    }
}

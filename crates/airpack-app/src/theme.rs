//! AirPack's visual tokens: a warm neutral surface with an orange accent, following the
//! visual language of a modern file manager without copying another project's theme.

use cpui::{Color, Theme};

/// The light theme.
pub fn light() -> Theme {
    let mut t = Theme::light()
        .with_accent(Color::hex(0xc2530f))
        .with_radius(8.0)
        .with_font_size(14.0);
    t.background = Color::hex(0xf4f1ec);
    t.surface = Color::hex(0xfbfaf8);
    t.muted = Color::hex(0xede9e3);
    t.muted_foreground = Color::hex(0x6e6a64);
    t.border = Color::hex(0xe2ddd5);
    t.border_strong = Color::hex(0xc9c2b8);
    t.foreground = Color::hex(0x201d19);
    t.secondary = Color::hex(0xe8e3dc);
    t.secondary_foreground = Color::hex(0x201d19);
    t.selection = Color::hex(0xc2530f).alpha(0.16);
    t.ring = Color::hex(0xc2530f).alpha(0.30);
    t.accent_foreground = Color::hex(0xffffff);
    t.control_height = 32.0;
    t.control_height_sm = 26.0;
    t.control_height_lg = 40.0;
    t.row_height = 32.0;
    t.radius_sm = 4.0;
    t.radius = 8.0;
    t.radius_lg = 12.0;
    t
}

/// The dark theme.
pub fn dark() -> Theme {
    let mut t = Theme::dark()
        .with_accent(Color::hex(0xf2a06a))
        .with_radius(8.0)
        .with_font_size(14.0);
    t.background = Color::hex(0x14120f);
    t.surface = Color::hex(0x1c1916);
    t.muted = Color::hex(0x26221d);
    t.muted_foreground = Color::hex(0xa8a199);
    t.border = Color::hex(0x322d27);
    t.border_strong = Color::hex(0x4a443c);
    t.foreground = Color::hex(0xede7de);
    t.secondary = Color::hex(0x2b2620);
    t.secondary_foreground = Color::hex(0xede7de);
    t.selection = Color::hex(0xf2a06a).alpha(0.20);
    t.ring = Color::hex(0xf2a06a).alpha(0.34);
    t.accent_foreground = Color::hex(0x241109);
    t.control_height = 32.0;
    t.control_height_sm = 26.0;
    t.control_height_lg = 40.0;
    t.row_height = 32.0;
    t.radius_sm = 4.0;
    t.radius = 8.0;
    t.radius_lg = 12.0;
    t
}

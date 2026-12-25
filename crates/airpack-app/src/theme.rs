//! AirPack's visual tokens: a cool indigo-tinted neutral surface with an indigo or cyan accent,
//! matching the app icon, following the visual language of a modern file manager without
//! copying another project's theme.

use cpui::{Color, Theme};

/// The light theme.
pub fn light() -> Theme {
    let mut t = Theme::light()
        .with_accent(Color::hex(0x3b5bdb))
        .with_radius(8.0)
        .with_font_size(14.0);
    t.background = Color::hex(0xf1f5fc);
    t.surface = Color::hex(0xffffff);
    t.muted = Color::hex(0xe7eefb);
    t.muted_foreground = Color::hex(0x58667f);
    t.border = Color::hex(0xd9e2f3);
    t.border_strong = Color::hex(0xb6c5e2);
    t.foreground = Color::hex(0x18233d);
    t.secondary = Color::hex(0xe5ecfa);
    t.secondary_foreground = Color::hex(0x18233d);
    t.selection = Color::hex(0x3b5bdb).alpha(0.16);
    t.ring = Color::hex(0x3b5bdb).alpha(0.30);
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
        .with_accent(Color::hex(0x4cc4ff))
        .with_radius(8.0)
        .with_font_size(14.0);
    t.background = Color::hex(0x0f1526);
    t.surface = Color::hex(0x161d33);
    t.muted = Color::hex(0x222c48);
    t.muted_foreground = Color::hex(0x9caad0);
    t.border = Color::hex(0x2a3557);
    t.border_strong = Color::hex(0x3f4f7d);
    t.foreground = Color::hex(0xe8eefc);
    t.secondary = Color::hex(0x273352);
    t.secondary_foreground = Color::hex(0xe8eefc);
    t.selection = Color::hex(0x4cc4ff).alpha(0.22);
    t.ring = Color::hex(0x4cc4ff).alpha(0.36);
    t.accent_foreground = Color::hex(0x0b1528);
    t.control_height = 32.0;
    t.control_height_sm = 26.0;
    t.control_height_lg = 40.0;
    t.row_height = 32.0;
    t.radius_sm = 4.0;
    t.radius = 8.0;
    t.radius_lg = 12.0;
    t
}

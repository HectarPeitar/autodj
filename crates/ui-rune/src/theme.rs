//! The dark openDJ-inspired theme kit for the autodj window.
//! shortcut: hand-rolled token kit for the shell; move placeholder controls to rune-kit when controls land.

use rune::{Color, TextStyle, tok::Family};

/// Colours, type and geometry used by the shell.
///
/// Authored from the settled palette in `docs/phase-4-ui.md`: near-black surfaces, flat
/// borders, a lilac accent, status colours, and tabular numerals for times, BPM and keys.
#[derive(Clone, Copy)]
pub struct Kit {
    pub bg: Color,
    pub panel: Color,
    pub panel_deep: Color,
    pub panel_3: Color,
    pub row_alt: Color,
    pub border: Color,
    pub border_soft: Color,
    pub text: Color,
    pub text_soft: Color,
    pub muted: Color,
    pub dim: Color,
    pub accent: Color,
    pub accent_strong: Color,
    pub accent_soft: Color,
    pub accent_line: Color,
    pub green: Color,
    pub teal: Color,
    pub amber: Color,
    pub orange: Color,
    pub red: Color,
    pub danger: Color,
    pub danger_border: Color,
    pub strip: Color,
    pub strip_border: Color,
    pub track: Color,
    pub button: Color,
    pub button_border: Color,
    pub current_badge_fg: Color,
    pub warn_surface: Color,
    pub red_surface: Color,
}

impl Kit {
    pub fn dark() -> Self {
        Self {
            bg: Color::srgb(0x0e0e10),
            panel: Color::srgb(0x1a1a1c),
            panel_deep: Color::srgb(0x161618),
            panel_3: Color::srgb(0x202024),
            row_alt: Color::srgb(0x1d1d20),
            border: Color::srgb(0x2b2b31),
            border_soft: Color::srgb(0x242428),
            text: Color::srgb(0xeeedf2),
            text_soft: Color::srgb(0xd5d3df),
            muted: Color::srgb(0xa2a1ac),
            dim: Color::srgb(0x6f6e7a),
            accent: Color::srgb(0xb69cff),
            accent_strong: Color::srgb(0xcbb8ff),
            accent_soft: Color::srgb(0xb69cff).alpha(0.14),
            accent_line: Color::srgb(0xb69cff).alpha(0.40),
            green: Color::srgb(0x58d68d),
            teal: Color::srgb(0x5bd6c4),
            amber: Color::srgb(0xf0b64a),
            orange: Color::srgb(0xef8a34),
            red: Color::srgb(0xff6a63),
            danger: Color::srgb(0xd94c4f),
            danger_border: Color::srgb(0xe26669),
            strip: Color::srgb(0x111113),
            strip_border: Color::srgb(0x1f1f23),
            track: Color::srgb(0x26262c),
            button: Color::srgb(0x1f1f23),
            button_border: Color::srgb(0x32323a),
            current_badge_fg: Color::srgb(0x171221),
            warn_surface: Color::srgb(0xf0b64a).alpha(0.10),
            red_surface: Color::srgb(0xff6a63).alpha(0.10),
        }
    }

    pub fn body(&self) -> TextStyle {
        TextStyle::new(12.0, 400.0)
    }

    pub fn small(&self) -> TextStyle {
        TextStyle::new(10.5, 400.0)
    }

    pub fn tiny(&self) -> TextStyle {
        TextStyle::new(9.5, 500.0)
    }

    /// Condensed uppercase section titles.
    pub fn section(&self) -> TextStyle {
        TextStyle::new(9.5, 700.0).tracking(0.85)
    }

    pub fn deck_title(&self) -> TextStyle {
        TextStyle::new(13.0, 600.0)
    }

    pub fn deck_time(&self) -> TextStyle {
        TextStyle::new(20.0, 600.0).features("'tnum' 1")
    }

    pub fn numeric(&self) -> TextStyle {
        TextStyle::new(12.0, 500.0).features("'tnum' 1")
    }

    pub fn numeric_small(&self) -> TextStyle {
        TextStyle::new(10.5, 500.0).features("'tnum' 1")
    }

    pub fn mono(&self) -> TextStyle {
        TextStyle::new(10.0, 500.0).family(Family::Mono)
    }

    pub fn error_title(&self) -> TextStyle {
        TextStyle::new(20.0, 600.0)
    }
}

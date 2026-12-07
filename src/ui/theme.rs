use crate::cli::ThemeName;

/// 8-bit sRGBA color helper for glass UI rendering and text styling.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rgba {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
}

impl Rgba {
    /// Creates an RGBA color from individual 8-bit channels.
    pub const fn new(r: u8, g: u8, b: u8, a: u8) -> Self {
        Self { r, g, b, a }
    }

    /// Creates an opaque RGB color (`a = 255`).
    pub const fn rgb(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b, a: 255 }
    }

    /// Creates an opaque color from a `0xRRGGBB` integer literal.
    pub const fn from_hex(hex: u32) -> Self {
        Self {
            r: ((hex >> 16) & 0xFF) as u8,
            g: ((hex >> 8) & 0xFF) as u8,
            b: (hex & 0xFF) as u8,
            a: 255,
        }
    }

    /// Returns a copy of this color with a replaced alpha byte.
    pub const fn with_alpha(self, a: u8) -> Self {
        Self { a, ..self }
    }

    /// Returns a copy of this color with alpha multiplied by `factor` (`0.0..=1.0`).
    pub fn scale_alpha(self, factor: f32) -> Self {
        let clamped = factor.clamp(0.0, 1.0);
        let a = (f32::from(self.a) * clamped).round().clamp(0.0, 255.0) as u8;
        Self { a, ..self }
    }

    /// Blends this color toward white by `amount` (`0.0..=1.0`) for subtle top sheen.
    pub fn lighten(self, amount: f32) -> Self {
        let t = amount.clamp(0.0, 1.0);
        let mix = |c: u8| -> u8 {
            (f32::from(c) + (255.0 - f32::from(c)) * t)
                .round()
                .clamp(0.0, 255.0) as u8
        };
        Self {
            r: mix(self.r),
            g: mix(self.g),
            b: mix(self.b),
            a: self.a,
        }
    }

    /// Converts to `tiny_skia::Color`.
    pub fn to_skia(self) -> tiny_skia::Color {
        tiny_skia::Color::from_rgba8(self.r, self.g, self.b, self.a)
    }

    /// Converts to `cosmic_text::Color`.
    pub const fn to_cosmic(self) -> cosmic_text::Color {
        cosmic_text::Color::rgba(self.r, self.g, self.b, self.a)
    }
}

impl From<Rgba> for tiny_skia::Color {
    fn from(value: Rgba) -> Self {
        value.to_skia()
    }
}

impl From<Rgba> for cosmic_text::Color {
    fn from(value: Rgba) -> Self {
        value.to_cosmic()
    }
}

/// Complete glass card color palette for a theme.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ThemePalette {
    pub bg_top: Rgba,
    pub bg_bottom: Rgba,
    pub text_primary: Rgba,
    pub text_secondary: Rgba,
    pub accent_focus: Rgba,
    pub accent_break: Rgba,
    pub accent_pulse: Rgba,
    pub glow_color: Rgba,
    pub track_bg: Rgba,
    pub button_bg: Rgba,
    pub button_hover_bg: Rgba,
    pub icon_color: Rgba,
    pub shadow_text: Rgba,
}

/// Returns the built-in color palette for the requested [`ThemeName`].
pub fn palette_for(theme: ThemeName) -> ThemePalette {
    match theme {
        ThemeName::Obsidian => {
            let base = Rgba::from_hex(0x12141A);
            let text_primary = Rgba::from_hex(0xF4F6FB);
            let accent_focus = Rgba::from_hex(0x5EEAD4);
            ThemePalette {
                bg_top: base.lighten(0.05),
                bg_bottom: base,
                text_primary,
                text_secondary: text_primary.with_alpha(196),
                accent_focus,
                accent_break: Rgba::from_hex(0x7DD3FC),
                accent_pulse: Rgba::from_hex(0xFB7185),
                glow_color: accent_focus,
                track_bg: Rgba::new(255, 255, 255, 34),
                button_bg: Rgba::new(255, 255, 255, 28),
                button_hover_bg: Rgba::new(255, 255, 255, 64),
                icon_color: text_primary,
                shadow_text: Rgba::new(0, 0, 0, 128),
            }
        }
        ThemeName::Frost => {
            let base = Rgba::from_hex(0xF5F7FA);
            let text_primary = Rgba::from_hex(0x1E2430);
            let accent_focus = Rgba::from_hex(0x2563EB);
            ThemePalette {
                bg_top: base.lighten(0.04),
                bg_bottom: base,
                text_primary,
                text_secondary: text_primary.with_alpha(186),
                accent_focus,
                accent_break: Rgba::from_hex(0x059669),
                accent_pulse: Rgba::from_hex(0xEA580C),
                glow_color: Rgba::from_hex(0x60A5FA),
                track_bg: Rgba::new(30, 36, 48, 30),
                button_bg: Rgba::new(30, 36, 48, 22),
                button_hover_bg: Rgba::new(30, 36, 48, 52),
                icon_color: text_primary,
                shadow_text: Rgba::new(255, 255, 255, 118),
            }
        }
        ThemeName::Catppuccin => {
            let base = Rgba::from_hex(0x1E1E2E);
            let text_primary = Rgba::from_hex(0xCDD6F4);
            let accent_focus = Rgba::from_hex(0xB4BEFE);
            ThemePalette {
                bg_top: base.lighten(0.05),
                bg_bottom: base,
                text_primary,
                text_secondary: text_primary.with_alpha(194),
                accent_focus,
                accent_break: Rgba::from_hex(0xA6E3A1),
                accent_pulse: Rgba::from_hex(0xFAB387),
                glow_color: Rgba::from_hex(0xCBA6F7),
                track_bg: Rgba::new(205, 214, 244, 34),
                button_bg: Rgba::new(205, 214, 244, 28),
                button_hover_bg: Rgba::new(205, 214, 244, 60),
                icon_color: text_primary,
                shadow_text: Rgba::new(8, 8, 16, 132),
            }
        }
        ThemeName::Nord => {
            let base = Rgba::from_hex(0x2E3440);
            let text_primary = Rgba::from_hex(0xECEFF4);
            let accent_focus = Rgba::from_hex(0x88C0D0);
            ThemePalette {
                bg_top: base.lighten(0.05),
                bg_bottom: base,
                text_primary,
                text_secondary: text_primary.with_alpha(194),
                accent_focus,
                accent_break: Rgba::from_hex(0xA3BE8C),
                accent_pulse: Rgba::from_hex(0xEBCB8B),
                glow_color: Rgba::from_hex(0x81A1C1),
                track_bg: Rgba::new(236, 239, 244, 34),
                button_bg: Rgba::new(236, 239, 244, 28),
                button_hover_bg: Rgba::new(236, 239, 244, 60),
                icon_color: text_primary,
                shadow_text: Rgba::new(10, 14, 20, 128),
            }
        }
        ThemeName::Sakura => {
            let base = Rgba::from_hex(0x1E131B);
            let text_primary = Rgba::from_hex(0xFFF0F6);
            let accent_focus = Rgba::from_hex(0xFF7EB6);
            ThemePalette {
                bg_top: base.lighten(0.06),
                bg_bottom: base,
                text_primary,
                text_secondary: text_primary.with_alpha(198),
                accent_focus,
                accent_break: Rgba::from_hex(0xF9A8D4),
                accent_pulse: Rgba::from_hex(0xFDA4AF),
                glow_color: accent_focus,
                track_bg: Rgba::new(255, 240, 246, 36),
                button_bg: Rgba::new(255, 190, 220, 30),
                button_hover_bg: Rgba::new(255, 190, 220, 68),
                icon_color: text_primary,
                shadow_text: Rgba::new(20, 6, 16, 136),
            }
        }
        ThemeName::Aurora => {
            let base = Rgba::from_hex(0x101724);
            let text_primary = Rgba::from_hex(0xF0FDFF);
            let accent_focus = Rgba::from_hex(0x67E8F9);
            ThemePalette {
                bg_top: base.lighten(0.05),
                bg_bottom: base,
                text_primary,
                text_secondary: text_primary.with_alpha(198),
                accent_focus,
                accent_break: Rgba::from_hex(0xC084FC),
                accent_pulse: Rgba::from_hex(0xF472B6),
                glow_color: Rgba::from_hex(0x38BDF8),
                track_bg: Rgba::new(240, 253, 255, 34),
                button_bg: Rgba::new(103, 232, 249, 28),
                button_hover_bg: Rgba::new(103, 232, 249, 64),
                icon_color: text_primary,
                shadow_text: Rgba::new(4, 10, 20, 136),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn palettes_match_exact_theme_hex_values() {
        let obs = palette_for(ThemeName::Obsidian);
        assert_eq!(obs.bg_bottom, Rgba::from_hex(0x12141A));
        assert_eq!(obs.text_primary, Rgba::from_hex(0xF4F6FB));
        assert_eq!(obs.accent_focus, Rgba::from_hex(0x5EEAD4));
        assert_eq!(obs.accent_break, Rgba::from_hex(0x7DD3FC));
        assert_eq!(obs.accent_pulse, Rgba::from_hex(0xFB7185));

        let frost = palette_for(ThemeName::Frost);
        assert_eq!(frost.bg_bottom, Rgba::from_hex(0xF5F7FA));
        assert_eq!(frost.text_primary, Rgba::from_hex(0x1E2430));
        assert_eq!(frost.accent_focus, Rgba::from_hex(0x2563EB));
        assert_eq!(frost.accent_break, Rgba::from_hex(0x059669));
        assert_eq!(frost.accent_pulse, Rgba::from_hex(0xEA580C));

        let cat = palette_for(ThemeName::Catppuccin);
        assert_eq!(cat.bg_bottom, Rgba::from_hex(0x1E1E2E));
        assert_eq!(cat.text_primary, Rgba::from_hex(0xCDD6F4));
        assert_eq!(cat.accent_focus, Rgba::from_hex(0xB4BEFE));
        assert_eq!(cat.accent_break, Rgba::from_hex(0xA6E3A1));
        assert_eq!(cat.accent_pulse, Rgba::from_hex(0xFAB387));

        let nord = palette_for(ThemeName::Nord);
        assert_eq!(nord.bg_bottom, Rgba::from_hex(0x2E3440));
        assert_eq!(nord.text_primary, Rgba::from_hex(0xECEFF4));
        assert_eq!(nord.accent_focus, Rgba::from_hex(0x88C0D0));
        assert_eq!(nord.accent_break, Rgba::from_hex(0xA3BE8C));
        assert_eq!(nord.accent_pulse, Rgba::from_hex(0xEBCB8B));

        let sakura = palette_for(ThemeName::Sakura);
        assert_eq!(sakura.bg_bottom, Rgba::from_hex(0x1E131B));
        assert_eq!(sakura.text_primary, Rgba::from_hex(0xFFF0F6));
        assert_eq!(sakura.accent_focus, Rgba::from_hex(0xFF7EB6));

        let aurora = palette_for(ThemeName::Aurora);
        assert_eq!(aurora.bg_bottom, Rgba::from_hex(0x101724));
        assert_eq!(aurora.text_primary, Rgba::from_hex(0xF0FDFF));
        assert_eq!(aurora.accent_focus, Rgba::from_hex(0x67E8F9));
    }

    #[test]
    fn rgba_conversions_preserve_channels() {
        let color = Rgba::new(0x12, 0x34, 0x56, 0x80);
        let skia: tiny_skia::Color = color.into();
        let cosmic: cosmic_text::Color = color.into();

        assert_eq!(skia.to_color_u8().red(), 0x12);
        assert_eq!(skia.to_color_u8().green(), 0x34);
        assert_eq!(skia.to_color_u8().blue(), 0x56);
        assert_eq!(skia.to_color_u8().alpha(), 0x80);
        assert_eq!(cosmic.as_rgba(), [0x12, 0x34, 0x56, 0x80]);
    }
}

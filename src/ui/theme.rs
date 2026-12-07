use crate::cli::ThemeName;

/// 8-bit sRGBA color helper for typography and surface rendering.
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

    /// Blends this color toward white by `amount` (`0.0..=1.0`).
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

/// Linearly interpolates between two [`Rgba`] colors at factor `t` (`0.0..=1.0`).
pub fn lerp_rgba(a: Rgba, b: Rgba, t: f32) -> Rgba {
    let t = t.clamp(0.0, 1.0);
    let mix = |x: u8, y: u8| -> u8 {
        (f32::from(x) + (f32::from(y) - f32::from(x)) * t)
            .round()
            .clamp(0.0, 255.0) as u8
    };
    Rgba::new(
        mix(a.r, b.r),
        mix(a.g, b.g),
        mix(a.b, b.b),
        mix(a.a, b.a),
    )
}

/// Samples a multi-stop color gradient cleanly across `t` (`0.0..=1.0`).
pub fn sample_gradient(stops: &[Rgba], t: f32) -> Rgba {
    match stops.len() {
        0 => Rgba::rgb(255, 255, 255),
        1 => stops[0],
        len => {
            let clamped = t.clamp(0.0, 1.0);
            let scaled = clamped * (len - 1) as f32;
            let idx = (scaled.floor() as usize).min(len - 2);
            let local_t = scaled - idx as f32;
            lerp_rgba(stops[idx], stops[idx + 1], local_t)
        }
    }
}

/// Catime-inspired color palette using horizontal gradient stops & quiet matte surfaces.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ThemePalette {
    pub bg_surface: Rgba,
    pub focus_stops: &'static [Rgba],
    pub break_stops: &'static [Rgba],
    pub text_tag: Rgba,
    pub button_bg: Rgba,
    pub button_hover_bg: Rgba,
    pub icon_color: Rgba,
    pub shadow_text: Rgba,
    pub glow_color: Rgba,
}

const CATIME_FOCUS: &[Rgba] = &[Rgba::from_hex(0x648CFF), Rgba::from_hex(0x64DC78)];
const CATIME_BREAK: &[Rgba] = &[Rgba::from_hex(0x89F7FE), Rgba::from_hex(0x66A6FF)];

const OBSIDIAN_FOCUS: &[Rgba] = &[Rgba::from_hex(0xFFFFFF)];
const OBSIDIAN_BREAK: &[Rgba] = &[Rgba::from_hex(0xD4D4D8)];

const FROST_FOCUS: &[Rgba] = &[Rgba::from_hex(0x18181B)];
const FROST_BREAK: &[Rgba] = &[Rgba::from_hex(0x3F3F46)];

const SAKURA_FOCUS: &[Rgba] = &[Rgba::from_hex(0xFF9A9E), Rgba::from_hex(0xFECFEF)];
const SAKURA_BREAK: &[Rgba] = &[Rgba::from_hex(0xA8EDEA), Rgba::from_hex(0xFED6E3)];

const SUNSET_FOCUS: &[Rgba] = &[
    Rgba::from_hex(0xF6D365),
    Rgba::from_hex(0xFDA085),
    Rgba::from_hex(0xFF5E62),
];
const SUNSET_BREAK: &[Rgba] = &[Rgba::from_hex(0xFF9A56), Rgba::from_hex(0x56CCBA)];

const AURORA_FOCUS: &[Rgba] = &[
    Rgba::from_hex(0xFFA745),
    Rgba::from_hex(0xFE869F),
    Rgba::from_hex(0xEF7AC8),
    Rgba::from_hex(0xA083ED),
    Rgba::from_hex(0x43AEFF),
];
const AURORA_BREAK: &[Rgba] = &[Rgba::from_hex(0x00C9FF), Rgba::from_hex(0x92FE9D)];

const CATPPUCCIN_FOCUS: &[Rgba] = &[Rgba::from_hex(0xB4BEFE), Rgba::from_hex(0xF5C2E7)];
const CATPPUCCIN_BREAK: &[Rgba] = &[Rgba::from_hex(0xA6E3A1), Rgba::from_hex(0x94E2D5)];

const NORD_FOCUS: &[Rgba] = &[Rgba::from_hex(0x88C0D0), Rgba::from_hex(0xECEFF4)];
const NORD_BREAK: &[Rgba] = &[Rgba::from_hex(0xA3BE8C), Rgba::from_hex(0x8FBCBB)];

/// Returns the built-in color palette for the requested [`ThemeName`].
pub fn palette_for(theme: ThemeName) -> ThemePalette {
    match theme {
        ThemeName::Catime => ThemePalette {
            bg_surface: Rgba::from_hex(0x16171B),
            focus_stops: CATIME_FOCUS,
            break_stops: CATIME_BREAK,
            text_tag: Rgba::new(238, 242, 255, 196),
            button_bg: Rgba::new(255, 255, 255, 24),
            button_hover_bg: Rgba::new(255, 255, 255, 58),
            icon_color: Rgba::from_hex(0xF4F4F5),
            shadow_text: Rgba::new(0, 0, 0, 140),
            glow_color: Rgba::from_hex(0x648CFF),
        },
        ThemeName::Obsidian => ThemePalette {
            bg_surface: Rgba::from_hex(0x141416),
            focus_stops: OBSIDIAN_FOCUS,
            break_stops: OBSIDIAN_BREAK,
            text_tag: Rgba::new(244, 244, 245, 186),
            button_bg: Rgba::new(255, 255, 255, 24),
            button_hover_bg: Rgba::new(255, 255, 255, 58),
            icon_color: Rgba::from_hex(0xFFFFFF),
            shadow_text: Rgba::new(0, 0, 0, 140),
            glow_color: Rgba::from_hex(0xE4E4E7),
        },
        ThemeName::Frost => ThemePalette {
            bg_surface: Rgba::from_hex(0xF4F4F6),
            focus_stops: FROST_FOCUS,
            break_stops: FROST_BREAK,
            text_tag: Rgba::new(24, 24, 27, 178),
            button_bg: Rgba::new(24, 24, 27, 22),
            button_hover_bg: Rgba::new(24, 24, 27, 52),
            icon_color: Rgba::from_hex(0x18181B),
            shadow_text: Rgba::new(255, 255, 255, 96),
            glow_color: Rgba::from_hex(0x52525B),
        },
        ThemeName::Sakura => ThemePalette {
            bg_surface: Rgba::from_hex(0x1C1519),
            focus_stops: SAKURA_FOCUS,
            break_stops: SAKURA_BREAK,
            text_tag: Rgba::new(255, 232, 240, 196),
            button_bg: Rgba::new(255, 255, 255, 24),
            button_hover_bg: Rgba::new(255, 255, 255, 58),
            icon_color: Rgba::from_hex(0xFFF1F5),
            shadow_text: Rgba::new(16, 6, 12, 140),
            glow_color: Rgba::from_hex(0xFF9A9E),
        },
        ThemeName::Sunset => ThemePalette {
            bg_surface: Rgba::from_hex(0x1B1514),
            focus_stops: SUNSET_FOCUS,
            break_stops: SUNSET_BREAK,
            text_tag: Rgba::new(255, 240, 230, 196),
            button_bg: Rgba::new(255, 255, 255, 24),
            button_hover_bg: Rgba::new(255, 255, 255, 58),
            icon_color: Rgba::from_hex(0xFFF7ED),
            shadow_text: Rgba::new(16, 8, 6, 140),
            glow_color: Rgba::from_hex(0xFDA085),
        },
        ThemeName::Aurora => ThemePalette {
            bg_surface: Rgba::from_hex(0x15161C),
            focus_stops: AURORA_FOCUS,
            break_stops: AURORA_BREAK,
            text_tag: Rgba::new(244, 244, 255, 196),
            button_bg: Rgba::new(255, 255, 255, 24),
            button_hover_bg: Rgba::new(255, 255, 255, 58),
            icon_color: Rgba::from_hex(0xF8FAFC),
            shadow_text: Rgba::new(6, 6, 14, 140),
            glow_color: Rgba::from_hex(0xEF7AC8),
        },
        ThemeName::Catppuccin => ThemePalette {
            bg_surface: Rgba::from_hex(0x1E1E2E),
            focus_stops: CATPPUCCIN_FOCUS,
            break_stops: CATPPUCCIN_BREAK,
            text_tag: Rgba::new(205, 214, 244, 196),
            button_bg: Rgba::new(205, 214, 244, 24),
            button_hover_bg: Rgba::new(205, 214, 244, 56),
            icon_color: Rgba::from_hex(0xCDD6F4),
            shadow_text: Rgba::new(8, 8, 16, 140),
            glow_color: Rgba::from_hex(0xB4BEFE),
        },
        ThemeName::Nord => ThemePalette {
            bg_surface: Rgba::from_hex(0x2E3440),
            focus_stops: NORD_FOCUS,
            break_stops: NORD_BREAK,
            text_tag: Rgba::new(236, 239, 244, 196),
            button_bg: Rgba::new(236, 239, 244, 24),
            button_hover_bg: Rgba::new(236, 239, 244, 56),
            icon_color: Rgba::from_hex(0xECEFF4),
            shadow_text: Rgba::new(10, 14, 20, 140),
            glow_color: Rgba::from_hex(0x88C0D0),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn palettes_match_catime_hex_values() {
        let catime = palette_for(ThemeName::Catime);
        assert_eq!(catime.bg_surface, Rgba::from_hex(0x16171B));
        assert_eq!(
            catime.focus_stops,
            &[Rgba::from_hex(0x648CFF), Rgba::from_hex(0x64DC78)]
        );
        assert_eq!(
            catime.break_stops,
            &[Rgba::from_hex(0x89F7FE), Rgba::from_hex(0x66A6FF)]
        );

        let obs = palette_for(ThemeName::Obsidian);
        assert_eq!(obs.bg_surface, Rgba::from_hex(0x141416));
        assert_eq!(obs.focus_stops, &[Rgba::from_hex(0xFFFFFF)]);

        let frost = palette_for(ThemeName::Frost);
        assert_eq!(frost.bg_surface, Rgba::from_hex(0xF4F4F6));
        assert_eq!(frost.focus_stops, &[Rgba::from_hex(0x18181B)]);
        assert_eq!(frost.shadow_text, Rgba::new(255, 255, 255, 96));

        let sakura = palette_for(ThemeName::Sakura);
        assert_eq!(
            sakura.focus_stops,
            &[Rgba::from_hex(0xFF9A9E), Rgba::from_hex(0xFECFEF)]
        );

        let sunset = palette_for(ThemeName::Sunset);
        assert_eq!(sunset.focus_stops.len(), 3);
        assert_eq!(sunset.focus_stops[0], Rgba::from_hex(0xF6D365));

        let aurora = palette_for(ThemeName::Aurora);
        assert_eq!(aurora.focus_stops.len(), 5);
        assert_eq!(aurora.focus_stops[0], Rgba::from_hex(0xFFA745));
        assert_eq!(aurora.focus_stops[4], Rgba::from_hex(0x43AEFF));

        let cat = palette_for(ThemeName::Catppuccin);
        assert_eq!(cat.bg_surface, Rgba::from_hex(0x1E1E2E));

        let nord = palette_for(ThemeName::Nord);
        assert_eq!(nord.bg_surface, Rgba::from_hex(0x2E3440));
    }

    #[test]
    fn sample_gradient_handles_one_two_and_five_stops() {
        let one = [Rgba::from_hex(0xFFFFFF)];
        assert_eq!(sample_gradient(&one, 0.5), Rgba::from_hex(0xFFFFFF));

        let two = [Rgba::from_hex(0x000000), Rgba::from_hex(0xFFFFFF)];
        assert_eq!(sample_gradient(&two, 0.0), Rgba::from_hex(0x000000));
        assert_eq!(sample_gradient(&two, 1.0), Rgba::from_hex(0xFFFFFF));
        let mid = sample_gradient(&two, 0.5);
        assert!((127..=128).contains(&mid.r));

        assert_eq!(sample_gradient(AURORA_FOCUS, 0.0), AURORA_FOCUS[0]);
        assert_eq!(sample_gradient(AURORA_FOCUS, 0.5), AURORA_FOCUS[2]);
        assert_eq!(sample_gradient(AURORA_FOCUS, 1.0), AURORA_FOCUS[4]);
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

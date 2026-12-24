//! v08 Win11 Fluent design tokens and semantic icon tones shared across
//! QingDock's Direct2D Home launcher and Super Panel surfaces.

use crate::launcher_theme::ThemeChoice;

/// RGBA color in sRGB space (`0.0..=1.0`), directly convertible to Direct2D `D2D1_COLOR_F`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Rgba {
    pub r: f32,
    pub g: f32,
    pub b: f32,
    pub a: f32,
}

impl Rgba {
    pub(crate) const fn rgb(r: u8, g: u8, b: u8) -> Self {
        Self {
            r: r as f32 / 255.0,
            g: g as f32 / 255.0,
            b: b as f32 / 255.0,
            a: 1.0,
        }
    }

    pub(crate) const fn rgba(r: u8, g: u8, b: u8, a: u8) -> Self {
        Self {
            r: r as f32 / 255.0,
            g: g as f32 / 255.0,
            b: b as f32 / 255.0,
            a: a as f32 / 255.0,
        }
    }

    pub(crate) fn with_alpha(self, a: f32) -> Self {
        Self {
            a: a.clamp(0.0, 1.0),
            ..self
        }
    }

    /// Mix `self` over `base` by `weight` (`0.0` = all `base`, `1.0` = all `self`).
    pub(crate) fn mix(self, base: Self, weight: f32) -> Self {
        let w = weight.clamp(0.0, 1.0);
        let inv = 1.0 - w;
        Self {
            r: self.r * w + base.r * inv,
            g: self.g * w + base.g * inv,
            b: self.b * w + base.b * inv,
            a: 1.0,
        }
    }

    /// Win32 COLORREF (`0x00BBGGRR`).
    pub(crate) fn to_colorref(self) -> u32 {
        let r = (self.r.clamp(0.0, 1.0) * 255.0).round() as u32;
        let g = (self.g.clamp(0.0, 1.0) * 255.0).round() as u32;
        let b = (self.b.clamp(0.0, 1.0) * 255.0).round() as u32;
        r | (g << 8) | (b << 16)
    }

    #[cfg(test)]
    pub(crate) fn relative_luminance(self) -> f64 {
        let lin = |c: f32| {
            let s = c.clamp(0.0, 1.0) as f64;
            if s <= 0.04045 {
                s / 12.92
            } else {
                ((s + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * lin(self.r) + 0.7152 * lin(self.g) + 0.0722 * lin(self.b)
    }

    #[cfg(test)]
    pub(crate) fn contrast_ratio(self, other: Self) -> f64 {
        let a = self.relative_luminance();
        let b = other.relative_luminance();
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    }
}

/// Semantic accent tones for v08 soft icon tiles (`.box`, `.box.violet`, `.box.green`, `.box.orange`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum IconTone {
    Blue,
    Violet,
    Green,
    Orange,
    Neutral,
}

/// Full v08 Win11 Fluent theme token set.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct UiTokens {
    pub dark: bool,
    pub bg: Rgba,
    pub paper: Rgba,
    pub surface: Rgba,
    pub card: Rgba,
    pub hover: Rgba,
    pub selection: Rgba,
    pub ink: Rgba,
    pub muted: Rgba,
    pub note: Rgba,
    pub line: Rgba,
    pub edge: Rgba,
    pub blue: Rgba,
    pub cta: Rgba,
    pub on_cta: Rgba,
    pub soft: Rgba,
    pub green: Rgba,
    pub violet: Rgba,
    pub warn: Rgba,
    pub shadow: Rgba,
    pub window_border: Rgba,
}

impl UiTokens {
    /// Light Win11 Fluent palette matching `QingDock-UI-v08.html`.
    pub(crate) const LIGHT: Self = Self {
        dark: false,
        bg: Rgba::rgb(0xF3, 0xF5, 0xF9),
        paper: Rgba::rgb(0xFF, 0xFF, 0xFF),
        surface: Rgba::rgb(0xE9, 0xED, 0xF2),
        card: Rgba::rgb(0xFA, 0xFC, 0xFF),
        hover: Rgba::rgb(0xE6, 0xEB, 0xF1),
        selection: Rgba::rgb(0xDF, 0xED, 0xFA),
        ink: Rgba::rgb(0x18, 0x1A, 0x1E),
        muted: Rgba::rgb(0x47, 0x4E, 0x57),
        note: Rgba::rgb(0x5C, 0x65, 0x72),
        line: Rgba::rgb(0xCD, 0xD3, 0xDC),
        edge: Rgba::rgb(0xDF, 0xE4, 0xEB),
        blue: Rgba::rgb(0x00, 0x5D, 0xA6),
        cta: Rgba::rgb(0x00, 0x67, 0xB8),
        on_cta: Rgba::rgb(0xFF, 0xFF, 0xFF),
        soft: Rgba::rgb(0xE4, 0xF1, 0xFD),
        green: Rgba::rgb(0x08, 0x78, 0x58),
        violet: Rgba::rgb(0x72, 0x51, 0xC8),
        warn: Rgba::rgb(0x9A, 0x5B, 0x00),
        shadow: Rgba::rgba(0x07, 0x13, 0x31, 0x18),
        window_border: Rgba::rgb(0xC8, 0xD1, 0xDE),
    };

    /// Dark Win11 Fluent palette aligned with `QingDock-UI-v08.html` & `DESIGN.md`.
    pub(crate) const DARK: Self = Self {
        dark: true,
        bg: Rgba::rgb(0x1B, 0x1E, 0x26),
        paper: Rgba::rgb(0x25, 0x29, 0x34),
        surface: Rgba::rgb(0x2E, 0x33, 0x40),
        card: Rgba::rgb(0x23, 0x27, 0x32),
        hover: Rgba::rgb(0x31, 0x37, 0x46),
        selection: Rgba::rgb(0x2A, 0x3B, 0x52),
        ink: Rgba::rgb(0xF5, 0xF7, 0xFC),
        muted: Rgba::rgb(0xC8, 0xD0, 0xDC),
        note: Rgba::rgb(0x9B, 0xA6, 0xB8),
        line: Rgba::rgb(0x46, 0x4E, 0x60),
        edge: Rgba::rgb(0x34, 0x3B, 0x4A),
        blue: Rgba::rgb(0x74, 0xC6, 0xFF),
        cta: Rgba::rgb(0x60, 0xCD, 0xFF),
        on_cta: Rgba::rgb(0x08, 0x23, 0x38),
        soft: Rgba::rgb(0x20, 0x3B, 0x54),
        green: Rgba::rgb(0x69, 0xDB, 0xBC),
        violet: Rgba::rgb(0xC1, 0xAA, 0xFF),
        warn: Rgba::rgb(0xFF, 0xCF, 0x84),
        shadow: Rgba::rgba(0x00, 0x00, 0x00, 0x48),
        window_border: Rgba::rgb(0x3A, 0x42, 0x54),
    };

    pub(crate) const fn from_dark(dark: bool) -> Self {
        if dark {
            Self::DARK
        } else {
            Self::LIGHT
        }
    }

    #[cfg(test)]
    pub(crate) fn resolve(
        choice: ThemeChoice,
        high_contrast: bool,
        system_light: bool,
    ) -> Option<Self> {
        if high_contrast {
            return None;
        }
        Some(match choice {
            ThemeChoice::Light => Self::LIGHT,
            ThemeChoice::Dark => Self::DARK,
            ThemeChoice::System if system_light => Self::LIGHT,
            ThemeChoice::System => Self::DARK,
        })
    }

    /// Returns `(foreground, box_background)` for an icon tile in the v08 style.
    pub(crate) fn tone_colors(self, tone: IconTone) -> (Rgba, Rgba) {
        let fg = match tone {
            IconTone::Blue => self.blue,
            IconTone::Violet => self.violet,
            IconTone::Green => self.green,
            IconTone::Orange => self.warn,
            IconTone::Neutral => self.muted,
        };
        let weight = if self.dark { 0.18 } else { 0.11 };
        let bg = match tone {
            IconTone::Neutral => self.surface,
            _ => fg.mix(self.paper, weight),
        };
        (fg, bg)
    }
}

/// Floating-point DIP rectangle used by Direct2D drawing primitives.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct RectF {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl RectF {
    pub(crate) const fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self { x, y, w, h }
    }

    pub(crate) fn right(self) -> f32 {
        self.x + self.w
    }
    pub(crate) fn bottom(self) -> f32 {
        self.y + self.h
    }
    pub(crate) fn is_empty(self) -> bool {
        self.w <= 0.0 || self.h <= 0.0
    }

    pub(crate) fn inset(self, dx: f32, dy: f32) -> Self {
        Self {
            x: self.x + dx,
            y: self.y + dy,
            w: (self.w - dx * 2.0).max(0.0),
            h: (self.h - dy * 2.0).max(0.0),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fluent_tokens_meet_wcag_contrast_in_both_themes() {
        for tokens in [UiTokens::LIGHT, UiTokens::DARK] {
            for surface in [tokens.bg, tokens.paper, tokens.surface, tokens.selection] {
                assert!(
                    tokens.ink.contrast_ratio(surface) >= 4.5,
                    "ink contrast failed"
                );
                assert!(
                    tokens.muted.contrast_ratio(surface) >= 4.5,
                    "muted contrast failed"
                );
                assert!(
                    tokens.blue.contrast_ratio(surface) >= 3.0,
                    "blue contrast failed"
                );
            }
            for tone in [
                IconTone::Blue,
                IconTone::Violet,
                IconTone::Green,
                IconTone::Orange,
                IconTone::Neutral,
            ] {
                let (fg, bg) = tokens.tone_colors(tone);
                assert!(
                    fg.contrast_ratio(bg) >= 3.0,
                    "tone {tone:?} contrast failed"
                );
            }
        }
        assert!(UiTokens::resolve(ThemeChoice::Dark, true, false).is_none());
        assert_eq!(
            UiTokens::resolve(ThemeChoice::System, false, true),
            Some(UiTokens::LIGHT)
        );
        assert_eq!(
            UiTokens::resolve(ThemeChoice::System, false, false),
            Some(UiTokens::DARK)
        );
    }
}

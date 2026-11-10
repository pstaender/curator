//! Colors of the interface (dark or light theme, `home.theme`) and the frosted-glass boxes
//! over a wallpaper (`home.wallpaper`).
//!
//! The theme is set once per frame (`set`) on the UI thread; the painting code asks for
//! the colors (`text()`, `tile()`, …) instead of using fixed constants. Games keep their own
//! dark look: the UI sets the dark theme without glass while one runs.

use std::cell::Cell;

use eframe::egui::{self, Color32, CornerRadius, Rect, Stroke, StrokeKind, epaint};

pub use crate::config::Theme;

#[derive(Clone, Copy)]
struct Palette {
    bg: Color32,
    tile: Color32,
    text: Color32,
    text_dim: Color32,
    accent: Color32,
    /// Rows of a menu that aren't selected.
    row: Color32,
    /// Behind overlays and menus (with its own alpha).
    scrim: [u8; 3],
    /// Over the blurred wallpaper inside a glass box.
    glass_tint: Color32,
    glass_edge: Color32,
    /// Over the wallpaper itself, so the texts on it stay readable.
    wallpaper_veil: Color32,
}

const DARK: Palette = Palette {
    bg: Color32::from_rgb(0x12, 0x14, 0x1c),
    tile: Color32::from_rgb(0x22, 0x26, 0x34),
    text: Color32::from_rgb(0xf2, 0xf4, 0xf8),
    text_dim: Color32::from_rgb(0x9a, 0xa1, 0xb3),
    accent: Color32::from_rgb(0x3d, 0x8b, 0xff),
    row: Color32::from_rgb(0x2e, 0x33, 0x45),
    scrim: [0, 0, 0],
    glass_tint: Color32::from_rgba_premultiplied(0x10, 0x12, 0x1a, 0x70),
    glass_edge: Color32::from_rgba_premultiplied(0x30, 0x30, 0x30, 0x30),
    wallpaper_veil: Color32::from_rgba_premultiplied(0, 0, 0, 0x40),
};

const LIGHT: Palette = Palette {
    bg: Color32::from_rgb(0xee, 0xf1, 0xf6),
    tile: Color32::from_rgb(0xff, 0xff, 0xff),
    text: Color32::from_rgb(0x1a, 0x1d, 0x26),
    text_dim: Color32::from_rgb(0x5b, 0x62, 0x73),
    accent: Color32::from_rgb(0x1f, 0x6f, 0xe5),
    row: Color32::from_rgb(0xe2, 0xe6, 0xee),
    scrim: [0xee, 0xf1, 0xf6],
    glass_tint: Color32::from_rgba_premultiplied(0xa8, 0xaa, 0xae, 0xa8),
    glass_edge: Color32::from_rgba_premultiplied(0x80, 0x80, 0x80, 0x80),
    wallpaper_veil: Color32::from_rgba_premultiplied(0x30, 0x30, 0x30, 0x30),
};

/// The blurred wallpaper (covering `screen`) that glass boxes show through.
#[derive(Clone, Copy, PartialEq)]
pub struct Glass {
    pub texture: egui::TextureId,
    pub screen: Rect,
}

thread_local! {
    static CURRENT: Cell<(Theme, Option<Glass>)> = const { Cell::new((Theme::Dark, None)) };
}

pub fn set(theme: Theme, glass: Option<Glass>) {
    CURRENT.with(|c| c.set((theme, glass)));
}

pub fn current() -> Theme {
    CURRENT.with(|c| c.get().0)
}

fn palette() -> Palette {
    match current() {
        Theme::Dark => DARK,
        Theme::Light => LIGHT,
    }
}

fn glass() -> Option<Glass> {
    CURRENT.with(|c| c.get().1)
}

pub fn bg() -> Color32 {
    palette().bg
}
pub fn tile() -> Color32 {
    palette().tile
}
pub fn text() -> Color32 {
    palette().text
}
pub fn text_dim() -> Color32 {
    palette().text_dim
}
pub fn accent() -> Color32 {
    palette().accent
}
pub fn row() -> Color32 {
    palette().row
}

/// Text / icons on a box: white on the accent color (selected), else the theme's text.
pub fn on(selected: bool) -> Color32 {
    if selected { Color32::WHITE } else { text() }
}

/// The screen dimmed behind an overlay or menu (`alpha` as in `from_black_alpha`).
pub fn scrim(alpha: u8) -> Color32 {
    let [r, g, b] = palette().scrim;
    Color32::from_rgba_unmultiplied(r, g, b, alpha)
}

/// Over the wallpaper, below everything else.
pub fn wallpaper_veil() -> Color32 {
    palette().wallpaper_veil
}

/// A tile, row or panel: `fill` (a theme color, maybe faded), or frosted glass over the
/// wallpaper: the blurred picture behind it, tinted, with a thin light edge. The accent
/// color (selection) stays solid.
pub fn fill_box(painter: &egui::Painter, rect: Rect, radius: CornerRadius, fill: Color32) {
    let solid = fill.to_opaque() == accent().to_opaque();
    match glass() {
        Some(glass) if !solid => {
            // How much `fill` was faded (unavailable tiles): fade the glass alike.
            let alpha = f32::from(fill.a()) / 255.0;
            let size = glass.screen.size();
            let uv = Rect::from_min_max(
                ((rect.min - glass.screen.min) / size).to_pos2(),
                ((rect.max - glass.screen.min) / size).to_pos2(),
            );
            painter.add(
                epaint::RectShape::filled(rect, radius, Color32::WHITE.gamma_multiply(alpha))
                    .with_texture(glass.texture, uv),
            );
            painter.rect_filled(rect, radius, palette().glass_tint.gamma_multiply(alpha));
            painter.rect_stroke(
                rect,
                radius,
                Stroke::new(1.5, palette().glass_edge.gamma_multiply(alpha)),
                StrokeKind::Inside,
            );
        }
        _ => {
            painter.rect_filled(rect, radius, fill);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn themes_switch_the_colors() {
        set(Theme::Dark, None);
        let dark = (bg(), text());
        set(Theme::Light, None);
        assert_ne!((bg(), text()), dark);
        // Readable: dark text on the light background and the other way round.
        let lum = |c: Color32| u32::from(c.r()) + u32::from(c.g()) + u32::from(c.b());
        assert!(lum(text()) < lum(bg()));
        set(Theme::Dark, None);
        assert!(lum(text()) > lum(bg()));
        assert_eq!(on(true), Color32::WHITE);
    }
}

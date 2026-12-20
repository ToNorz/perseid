//! Shared light and dark palettes for egui widgets and custom painting.

use std::cell::Cell;
use std::sync::Arc;

use egui::epaint::text::{HintingTarget, SmoothHinting};
use egui::{
    Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, FontTweak, Stroke,
    TextStyle,
};

/// Segoe UI-compatible regular-weight face. egui's bundled Ubuntu-Light is
/// too thin for 10-12 pt UI text on a light background. Licensed under the
/// SIL OFL; see `assets/Selawik-OFL.txt`.
const UI_FONT: &[u8] = include_bytes!("../assets/Selawik-Regular.ttf");
/// CJK fallback for request/response text and UI labels (Apache-2.0).
/// See `assets/DroidSansFallback-NOTICE.txt` and `assets/README.md`.
const CJK_FONT: &[u8] = include_bytes!("../assets/DroidSansFallback.ttf");

const APPEARANCE_KEY: &str = "perseid.appearance";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Appearance {
    #[default]
    Light,
    Dark,
}

// Custom painters and syntax layout helpers also run outside egui::Ui.
// Keep the active palette on the UI thread, including immediate viewports.
thread_local! {
    static ACTIVE: Cell<Appearance> = const { Cell::new(Appearance::Light) };
}

impl Appearance {
    pub fn load(storage: &dyn eframe::Storage) -> Self {
        match storage.get_string(APPEARANCE_KEY).as_deref() {
            Some("dark") => Self::Dark,
            _ => Self::Light,
        }
    }

    pub fn save(self, storage: &mut dyn eframe::Storage) {
        match self {
            Self::Dark => storage.set_string(APPEARANCE_KEY, "dark".into()),
            Self::Light => storage.remove_string(APPEARANCE_KEY),
        }
    }

    pub fn apply(self, ctx: &egui::Context) {
        ACTIVE.set(self);
        let theme = match self {
            Self::Light => egui::Theme::Light,
            Self::Dark => egui::Theme::Dark,
        };
        let mut style = (*ctx.style_of(theme)).clone();
        style.visuals = visuals(self);
        // Sub-pixel glyph binning improves kerning at the cost of blurrier text.
        // Burp-style dense text benefits more from crisp stems and dark ink.
        style.visuals.text_options.subpixel_binning = false;
        style.visuals.text_options.font_hinting = true;
        // Burp-style chrome stays compact vertically, but controls need enough
        // padding and separation to scan and click comfortably. These are slightly
        // roomier than egui's dense defaults without wasting editor space.
        style.spacing.item_spacing = egui::vec2(8.0, 4.0);
        style.spacing.button_padding = egui::vec2(8.0, 4.0);
        style.spacing.interact_size.y = 24.0;
        style.spacing.menu_margin = egui::Margin::same(5);
        style
            .text_styles
            .insert(TextStyle::Heading, FontId::proportional(16.0));
        style
            .text_styles
            .insert(TextStyle::Body, FontId::proportional(12.5));
        style
            .text_styles
            .insert(TextStyle::Button, FontId::proportional(12.5));
        style
            .text_styles
            .insert(TextStyle::Small, FontId::proportional(11.0));
        style
            .text_styles
            .insert(TextStyle::Monospace, FontId::monospace(11.5));
        ctx.set_style_of(theme, style);
        ctx.set_theme(theme);
        ctx.request_repaint();
    }
}

pub fn pair(light: u32, dark: u32) -> Color32 {
    let rgb = match ACTIVE.get() {
        Appearance::Light => light,
        Appearance::Dark => dark,
    };
    let [_, r, g, b] = rgb.to_be_bytes();
    Color32::from_rgb(r, g, b)
}

macro_rules! palette {
    ($($name:ident: $light:literal, $dark:literal;)*) => {
        $(pub fn $name() -> Color32 { pair($light, $dark) })*
    };
}

palette! {
    //              Light     Dark
    canvas:         0xf8f6f2, 0x17181c;
    surface:        0xfffefc, 0x21232a;
    surface_alt:    0xf4efe9, 0x2b2e37;
    surface_tint:   0xfbf7f2, 0x262830;
    editor:         0xffffff, 0x181a20;
    border:         0xded5cb, 0x484c58;
    text:           0x1d1a17, 0xf3f2f0;
    text_muted:     0x3b352f, 0xd3d4db;
    accent:         0xff4d2b, 0xff8567;
    accent_strong:  0xad2f15, 0xffa48d;
    on_accent:      0xffffff, 0x241611;
    accent_soft:    0xffddd3, 0x57352f;
    accent_wash:    0xfff3ef, 0x392c2c;
    selected:       0xfbd9cd, 0x553932;
    search_match:   0xffe894, 0x50431f;
    search_active:  0xffbf5e, 0x724124;
    green:          0x1e6a3e, 0x88dea8;
    blue:           0x1d5d90, 0x92cbff;
    amber:          0x865000, 0xffce7a;
    red:            0xa3281d, 0xff998c;
    gray:           0x5b544d, 0xb6b8c2;
}

pub fn install_fonts(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();
    let tweak = FontTweak {
        hinting: Some(true),
        // The default preserves linear metrics and renders symmetrically,
        // which leaves horizontal stems soft at small sizes. Prefer sharp
        // grid-fitting for the compact UI.
        hinting_target: HintingTarget::Smooth(SmoothHinting {
            light: false,
            symmetric_rendering: false,
            preserve_linear_metrics: false,
        }),
        subpixel_binning: Some(false),
        ..Default::default()
    };
    fonts.font_data.insert(
        "perseid-ui".to_owned(),
        Arc::new(FontData::from_static(UI_FONT).tweak(tweak)),
    );
    fonts
        .families
        .entry(FontFamily::Proportional)
        .or_default()
        .insert(0, "perseid-ui".to_owned());
    fonts.font_data.insert(
        "perseid-cjk".to_owned(),
        Arc::new(FontData::from_static(CJK_FONT)),
    );
    for family in [FontFamily::Proportional, FontFamily::Monospace] {
        fonts
            .families
            .entry(family)
            .or_default()
            .push("perseid-cjk".to_owned());
    }
    ctx.set_fonts(fonts);
}

fn visuals(appearance: Appearance) -> egui::Visuals {
    let mut visuals = match appearance {
        Appearance::Light => egui::Visuals::light(),
        Appearance::Dark => egui::Visuals::dark(),
    };
    visuals.panel_fill = canvas();
    visuals.window_fill = surface();
    visuals.extreme_bg_color = editor();
    visuals.text_edit_bg_color = Some(editor());
    visuals.faint_bg_color = surface_tint();
    visuals.code_bg_color = surface_alt();
    visuals.hyperlink_color = accent_strong();
    visuals.warn_fg_color = amber();
    visuals.error_fg_color = red();
    visuals.weak_text_color = Some(gray());
    visuals.window_stroke = Stroke::new(1.0, border());
    visuals.window_corner_radius = CornerRadius::same(8);
    visuals.menu_corner_radius = CornerRadius::same(6);
    visuals.selection.bg_fill = selected();
    visuals.selection.stroke = Stroke::new(1.0, accent());
    visuals.interact_cursor = Some(egui::CursorIcon::PointingHand);
    visuals.indent_has_left_vline = false;
    visuals.collapsing_header_frame = false;
    visuals.striped = true;

    let widgets = &mut visuals.widgets;
    widgets.noninteractive.bg_fill = surface();
    widgets.noninteractive.weak_bg_fill = surface();
    widgets.noninteractive.bg_stroke = Stroke::new(1.0, border());
    widgets.noninteractive.fg_stroke = Stroke::new(1.0, text());
    widgets.noninteractive.corner_radius = CornerRadius::same(4);

    widgets.inactive.bg_fill = surface();
    widgets.inactive.weak_bg_fill = surface_alt();
    widgets.inactive.bg_stroke = Stroke::new(1.0, border());
    widgets.inactive.fg_stroke = Stroke::new(1.0, text());
    widgets.inactive.corner_radius = CornerRadius::same(4);

    widgets.hovered.bg_fill = accent_wash();
    widgets.hovered.weak_bg_fill = accent_wash();
    widgets.hovered.bg_stroke = Stroke::new(1.0, accent());
    widgets.hovered.fg_stroke = Stroke::new(1.0, text());
    widgets.hovered.corner_radius = CornerRadius::same(4);

    widgets.active.bg_fill = accent_soft();
    widgets.active.weak_bg_fill = accent_soft();
    widgets.active.bg_stroke = Stroke::new(1.0, accent());
    widgets.active.fg_stroke = Stroke::new(1.0, text());
    widgets.active.corner_radius = CornerRadius::same(4);

    widgets.open.bg_fill = accent_soft();
    widgets.open.weak_bg_fill = accent_soft();
    widgets.open.bg_stroke = Stroke::new(1.0, accent());
    widgets.open.fg_stroke = Stroke::new(1.0, text());
    widgets.open.corner_radius = CornerRadius::same(4);

    visuals
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn switching_modes_updates_widgets_and_custom_painters_together() {
        let ctx = egui::Context::default();
        for (appearance, mode, dark) in [
            (Appearance::Light, egui::Theme::Light, false),
            (Appearance::Dark, egui::Theme::Dark, true),
            (Appearance::Light, egui::Theme::Light, false),
        ] {
            appearance.apply(&ctx);
            let style = ctx.style_of(mode);
            let visuals = &style.visuals;
            assert_eq!(visuals.dark_mode, dark);
            assert_eq!(visuals.panel_fill, canvas());
            assert_eq!(visuals.window_fill, surface());
            assert_eq!(visuals.widgets.inactive.fg_stroke.color, text());
            assert_eq!(visuals.text_edit_bg_color, Some(editor()));
            assert_eq!(text().r() > editor().r(), dark);
            assert_eq!(on_accent().r() < accent_strong().r(), dark);
        }
    }

    #[test]
    fn message_and_ui_fonts_cover_cjk_text() {
        let ctx = egui::Context::default();
        install_fonts(&ctx);
        let mut output = ctx.run_pass(egui::RawInput::default(), |ctx| {
            ctx.fonts_mut(|fonts| {
                for font in [FontId::monospace(12.0), FontId::proportional(12.0)] {
                    for text in [
                        "简体中文",
                        "繁體漢字",
                        "日本語ひらがなカタカナ",
                        "한국어",
                        "，。！？「」",
                    ] {
                        assert!(fonts.has_glyphs(&font, text), "missing glyphs for {text}");
                        let galley =
                            fonts.layout_no_wrap(text.to_owned(), font.clone(), Color32::BLACK);
                        assert!(!galley.is_empty());
                    }
                }
            });
        });
        output.textures_delta.clear();
    }
}

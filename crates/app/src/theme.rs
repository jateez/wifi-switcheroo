//! Colors and font of the settings window.
//!
//! Styled with a restrained, high-contrast neobrutalist aesthetic inspired by
//! Vercel's Geist system: crisp ink borders, solid zero-blur offset shadows,
//! tight radii, and clean monochrome hierarchy accented only by semantic state.

use std::borrow::Cow;

use gpui::{App, BoxShadow, Hsla, Rgba, SharedString, WindowAppearance, point, px, rgb};
use switcheroo_core::Appearance;

#[derive(Clone, Copy)]
pub struct Theme {
    pub background: Rgba,
    pub card: Rgba,
    pub subtle: Rgba,
    pub hover: Rgba,
    pub border: Rgba,
    pub divider: Rgba,
    pub shadow: Rgba,
    pub text: Rgba,
    pub muted: Rgba,
    pub accent: Rgba,
    pub accent_hover: Rgba,
    pub on_accent: Rgba,
    pub switch_off: Rgba,
    pub success: Rgba,
    pub success_bg: Rgba,
    pub warning: Rgba,
    pub warning_bg: Rgba,
    pub error: Rgba,
    pub error_bg: Rgba,
}

impl Theme {
    pub fn of(mode: Appearance, appearance: WindowAppearance) -> Self {
        match mode {
            Appearance::Light => return Self::light(),
            Appearance::Dark => return Self::dark(),
            Appearance::System => {}
        }
        // For looking at both themes during development.
        #[cfg(debug_assertions)]
        match std::env::var("SWITCHEROO_THEME").as_deref() {
            Ok("light") => return Self::light(),
            Ok("dark") => return Self::dark(),
            _ => {}
        }
        match appearance {
            WindowAppearance::Dark | WindowAppearance::VibrantDark => Self::dark(),
            WindowAppearance::Light | WindowAppearance::VibrantLight => Self::light(),
        }
    }

    /// Crisp zero-blur hard offset shadow for cards, buttons, and popups.
    pub fn hard_shadow(self, offset: f32) -> Vec<BoxShadow> {
        self.colored_shadow(self.shadow, offset)
    }

    pub fn colored_shadow(self, color: Rgba, offset: f32) -> Vec<BoxShadow> {
        vec![BoxShadow {
            color: Hsla::from(color),
            offset: point(px(offset), px(offset)),
            blur_radius: px(0.),
            spread_radius: px(0.),
            inset: false,
        }]
    }

    fn light() -> Self {
        Self {
            background: rgb(0xfafafa),
            card: rgb(0xffffff),
            subtle: rgb(0xf4f4f5),
            hover: rgb(0xebebee),
            border: rgb(0x111111),
            divider: rgb(0xe4e4e7),
            shadow: rgb(0x111111),
            text: rgb(0x0a0a0a),
            muted: rgb(0x52525b),
            accent: rgb(0x0a0a0a),
            accent_hover: rgb(0x27272a),
            on_accent: rgb(0xffffff),
            switch_off: rgb(0xe4e4e7),
            success: rgb(0x059669),
            success_bg: rgb(0xecfdf5),
            warning: rgb(0xb45309),
            warning_bg: rgb(0xfffbeb),
            error: rgb(0xdc2626),
            error_bg: rgb(0xfef2f2),
        }
    }

    fn dark() -> Self {
        Self {
            background: rgb(0x0a0a0a),
            card: rgb(0x121214),
            subtle: rgb(0x1b1b1f),
            hover: rgb(0x25252b),
            border: rgb(0x46464f),
            divider: rgb(0x242429),
            shadow: rgb(0x2b2b33),
            text: rgb(0xfafafa),
            muted: rgb(0xa1a1aa),
            accent: rgb(0xfafafa),
            accent_hover: rgb(0xe4e4e7),
            on_accent: rgb(0x0a0a0a),
            switch_off: rgb(0x27272a),
            success: rgb(0x22c55e),
            success_bg: rgb(0x092416),
            warning: rgb(0xfbbf24),
            warning_bg: rgb(0x291e07),
            error: rgb(0xf87171),
            error_bg: rgb(0x2a1212),
        }
    }
}

/// Makes the bundled Inter font available and returns its name. Falls back to
/// the standard Windows font if it cannot be loaded.
pub fn load_font(cx: &App) -> SharedString {
    let weights = [
        include_bytes!("../assets/fonts/inter/Inter-Regular.ttf").as_slice(),
        include_bytes!("../assets/fonts/inter/Inter-Medium.ttf").as_slice(),
        include_bytes!("../assets/fonts/inter/Inter-SemiBold.ttf").as_slice(),
    ];
    match cx.text_system().add_fonts(weights.map(Cow::Borrowed).into()) {
        Ok(()) => "Inter".into(),
        Err(error) => {
            eprintln!("could not load the Inter font: {error}");
            if cfg!(target_os = "macos") { ".AppleSystemUIFont".into() } else { "Segoe UI".into() }
        }
    }
}

//! Colors and font of the settings window.

use std::borrow::Cow;

use gpui::{App, Rgba, SharedString, WindowAppearance, rgb};

#[derive(Clone, Copy)]
pub struct Theme {
    pub background: Rgba,
    pub card: Rgba,
    pub hover: Rgba,
    pub border: Rgba,
    pub text: Rgba,
    pub muted: Rgba,
    pub accent: Rgba,
    pub accent_hover: Rgba,
    pub on_accent: Rgba,
    pub switch_off: Rgba,
    pub error: Rgba,
}

impl Theme {
    pub fn of(appearance: WindowAppearance) -> Self {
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

    fn light() -> Self {
        Self {
            background: rgb(0xf6f6f7),
            card: rgb(0xffffff),
            hover: rgb(0xf0f0f2),
            border: rgb(0xe2e2e6),
            text: rgb(0x1a1a1e),
            muted: rgb(0x66666f),
            accent: rgb(0x2563eb),
            accent_hover: rgb(0x1d4fd0),
            on_accent: rgb(0xffffff),
            switch_off: rgb(0x8e8e98),
            error: rgb(0xb42318),
        }
    }

    fn dark() -> Self {
        Self {
            background: rgb(0x1c1c1f),
            card: rgb(0x27272b),
            hover: rgb(0x34343a),
            border: rgb(0x3a3a41),
            text: rgb(0xf3f3f5),
            muted: rgb(0xa6a6b0),
            accent: rgb(0x2f6df0),
            accent_hover: rgb(0x4a80f5),
            on_accent: rgb(0xffffff),
            switch_off: rgb(0x6c6c76),
            error: rgb(0xff8f85),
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
            "Segoe UI".into()
        }
    }
}

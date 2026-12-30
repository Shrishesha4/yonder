//! What everything looks like: the theme's colours, sizes and motion, ready to use.

use gpui::{
    App, Div, FontWeight, Global, Hsla, InteractiveElement, ParentElement, Pixels, SharedString, SpringConfig, Styled,
    WindowAppearance, WindowBackgroundAppearance, div, px, rgba,
};
use std::rc::Rc;
use std::time::Duration;
use yonder_core::Class;
use yonder_core::config::{Density, Mode, Motion, Settings};
use yonder_core::git::Mark;
use yonder_core::tags::Colour;
use yonder_core::theme::{self, Color, Theme};

pub fn hue(color: Color) -> Hsla {
    rgba(color.0).into()
}

macro_rules! hues {
    ($($name:ident)*) => {
        #[derive(Clone)]
        pub struct Ui {
            $(pub $name: Hsla,)*
            pub theme: Rc<Theme>,
            pub font: SharedString,
            pub mono: SharedString,
            pub size: Pixels,
            /// How much larger than usual the text is. What has text in it grows with it.
            pub scale: f32,
            pub row: Pixels,
            pub radius: Pixels,
            /// How long movements take, compared with usual. 0 is no motion.
            pub pace: f32,
            pub see_through: bool,
            pub colorful: bool,
        }

        impl Ui {
            fn colored(theme: Theme, settings: &Settings) -> Self {
                let c = theme.colors;
                let look = &settings.look;
                let size = look.font_size.clamp(10.0, 24.0);
                let room = match look.density { Density::Compact => 1.7, Density::Normal => 2.1, Density::Roomy => 2.7 };
                Self {
                    $($name: hue(c.$name),)*
                    theme: Rc::new(theme),
                    font: look.font.clone().unwrap_or_else(|| ".SystemUIFont".into()).into(),
                    mono: look.mono_font.clone().unwrap_or_else(|| MONO.into()).into(),
                    size: px(size),
                    scale: (size / 13.0).max(0.85),
                    row: px((size * room).round()),
                    radius: px(look.radius.clamp(0.0, 16.0)),
                    pace: match look.motion {
                        _ if wants_stillness() => 0.0,
                        Motion::Off => 0.0,
                        Motion::Quick => 0.55,
                        Motion::Normal => 1.0,
                    },
                    see_through: settings.theme.see_through,
                    colorful: look.colorful_icons,
                }
            }
        }
    };
}

hues! {
    accent on_accent background sidebar bar raised field border text muted selection on_selection selection_idle hover
    danger warning success remote folder image media code data document archive
}

const MONO: &str = if cfg!(target_os = "macos") {
    "Menlo"
} else if cfg!(target_os = "windows") {
    "Consolas"
} else {
    "monospace"
};

struct Current(Rc<Ui>);
impl Global for Current {}

pub fn ui(cx: &App) -> Rc<Ui> {
    cx.global::<Current>().0.clone()
}

/// Whether the theme for dark surroundings is wanted now.
pub fn wants_dark(settings: &Settings, appearance: WindowAppearance) -> bool {
    match settings.theme.mode {
        Mode::Light => false,
        Mode::Dark => true,
        Mode::System => matches!(appearance, WindowAppearance::Dark | WindowAppearance::VibrantDark),
    }
}

/// Loads the chosen theme and makes everything use it. Tells what was wrong, if anything was.
pub fn apply(settings: &Settings, choices: &[theme::Choice], cx: &mut App) -> Option<String> {
    let dark = wants_dark(settings, cx.window_appearance());
    let name = if dark { &settings.theme.dark } else { &settings.theme.light };
    let fallback = || choices.iter().find(|c| c.dark == dark).expect("built-in themes");
    let mut problem = None;
    let theme = match choices.iter().find(|c| &c.name == name) {
        Some(choice) => choice.load().unwrap_or_else(|e| {
            problem = Some(format!("The theme {name} can't be read: {e}"));
            fallback().load().expect("a built-in theme")
        }),
        None => {
            problem = Some(format!("The theme {name} isn't installed any more"));
            fallback().load().expect("a built-in theme")
        }
    };
    let theme = theme::with_changes(theme, &settings.theme.colors);
    let ui = Ui::colored(theme, settings);
    cx.set_reduce_motion(ui.pace == 0.0);
    cx.set_global(Current(Rc::new(ui)));
    cx.refresh_windows();
    problem
}

impl Ui {
    pub fn window_background(&self) -> WindowBackgroundAppearance {
        match self.see_through {
            true => WindowBackgroundAppearance::Blurred,
            false => WindowBackgroundAppearance::Opaque,
        }
    }

    /// For large areas, which let some of what's behind through if that's wanted.
    pub fn sheet(&self, color: Hsla) -> Hsla {
        if self.see_through { color.opacity(0.78) } else { color }
    }

    pub fn time(&self, millis: u64) -> Duration {
        Duration::from_millis(((millis as f32 * self.pace) as u64).max(1))
    }

    /// Quick, and settles without bouncing about.
    pub fn spring(&self) -> SpringConfig {
        let speed = 1.0 / self.pace.max(0.05);
        SpringConfig::new(420.0 * speed * speed, 36.0 * speed, 1.0)
    }

    /// A length that fits the size of the text
    pub fn px(&self, length: f32) -> Pixels {
        px((length * self.scale).round())
    }

    pub fn small(&self) -> Pixels {
        self.size * 0.86
    }

    /// Corners of things inside other things
    pub fn inner(&self) -> Pixels {
        (self.radius - px(2.0)).max(px(0.0))
    }

    /// Corners of boxes that hold other things. Square if the others are.
    pub fn outer(&self) -> Pixels {
        if self.radius > px(0.) { self.radius + px(3.0) } else { px(0.) }
    }

    pub fn class(&self, class: Class) -> Hsla {
        if !self.colorful && class != Class::Folder {
            return self.muted;
        }
        match class {
            Class::Folder => self.folder,
            Class::Image => self.image,
            Class::Video | Class::Audio => self.media,
            Class::Code => self.code,
            Class::Data => self.data,
            Class::Document | Class::Pdf | Class::Font => self.document,
            Class::Archive | Class::Disk => self.archive,
            Class::App => self.accent,
            Class::Key => self.warning,
            Class::Plain => self.muted,
        }
    }

    /// The seven colours are the same in every theme, so that red stays red.
    pub fn tag(&self, colour: Colour) -> Hsla {
        let (light, dark) = match colour {
            Colour::Red => (0xe03e3eff, 0xf0605fff),
            Colour::Orange => (0xe8740eff, 0xf28c38ff),
            Colour::Yellow => (0xd9a400ff, 0xe8bf3cff),
            Colour::Green => (0x2f9e44ff, 0x4fbf67ff),
            Colour::Blue => (0x257de0ff, 0x4a9cf5ff),
            Colour::Purple => (0x8a4fd8ff, 0xab7cf0ff),
            Colour::Grey => (0x868e96ff, 0x9aa1a9ff),
        };
        rgba(if self.theme.dark { dark } else { light }).into()
    }

    pub fn mark(&self, mark: Mark) -> Hsla {
        match mark {
            Mark::Ignored => self.muted,
            Mark::New | Mark::Staged => self.success,
            Mark::Changed => self.warning,
            Mark::Conflict => self.danger,
        }
    }

    /// A box that floats above the rest.
    pub fn floating(&self) -> Div {
        div().bg(self.raised).border_1().border_color(self.border).rounded(self.outer()).shadow_lg().occlude()
    }

    pub fn heading(&self, text: impl Into<SharedString>) -> Div {
        div().text_size(self.small()).font_weight(FontWeight::SEMIBOLD).text_color(self.muted).child(text.into())
    }
}

/// Whether the system is set to less movement, for people whom it makes unwell.
fn wants_stillness() -> bool {
    #[cfg(target_os = "macos")]
    return objc2_app_kit::NSWorkspace::sharedWorkspace().accessibilityDisplayShouldReduceMotion();
    #[cfg(not(target_os = "macos"))]
    false
}

// ABOUTME: The app's look: its light and dark themes, from theme.json, and which of them a person chose.
// ABOUTME: Pages take their colours, type and corners from the theme and build with the pieces in ui.rs.

use std::path::{Path, PathBuf};
use std::rc::Rc;

use gpui_kit::component::theme::{Theme, ThemeConfig, ThemeMode, ThemeSet};
use gpui_kit::{App, Window, WindowAppearance};
use serde::{Deserialize, Serialize};

use crate::settings;

const THEMES: &str = include_str!("../theme.json");

/// Whether the app is light or dark.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Appearance {
    /// As macOS is, and changing with it.
    #[default]
    Automatic,
    Light,
    Dark,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct Saved {
    appearance: Appearance,
}

impl Appearance {
    pub const ALL: [Appearance; 3] = [Appearance::Automatic, Appearance::Light, Appearance::Dark];

    pub fn title(self) -> &'static str {
        match self {
            Appearance::Automatic => "Automatic",
            Appearance::Light => "Light",
            Appearance::Dark => "Dark",
        }
    }

    fn path(settings: &Path) -> PathBuf {
        settings.join("appearance.json")
    }

    /// The one that was chosen; `Automatic` when there is none to read.
    pub fn read(settings: &Path) -> Appearance {
        let saved: Result<Saved, String> = settings::read(&Self::path(settings));
        saved.unwrap_or_default().appearance
    }

    pub fn save(self, settings: &Path) -> Result<(), String> {
        settings::write(&Self::path(settings), &Saved { appearance: self })
    }

    /// Gives it to the open windows, their title bars and menus, and to those
    /// that open later.
    pub fn apply(self, cx: &mut App) {
        cx.set_window_appearance(match self {
            Appearance::Automatic => None,
            Appearance::Light => Some(WindowAppearance::Light),
            Appearance::Dark => Some(WindowAppearance::Dark),
        });
        Theme::sync_system_appearance(None, cx);
    }
}

/// Puts the app's themes in place of the components' own. The window's
/// appearance then chooses between them.
pub fn install(appearance: Appearance, cx: &mut App) {
    let set: ThemeSet = serde_json::from_str(THEMES).expect("theme.json is a valid theme file");
    for theme in set.themes {
        let theme: Rc<ThemeConfig> = Rc::new(theme);
        let place = Theme::global_mut(cx);
        match theme.mode {
            ThemeMode::Light => place.light_theme = theme,
            ThemeMode::Dark => place.dark_theme = theme,
        }
    }
    appearance.apply(cx);
}

/// Changes the theme with the appearance of `window`, which is the system's
/// unless the person chose one, for as long as it is open.
pub fn follow_appearance(window: &mut Window, cx: &mut App) {
    Theme::sync_system_appearance(Some(window), cx);
    window
        .observe_window_appearance(|window, cx| Theme::sync_system_appearance(Some(window), cx))
        .detach();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_appearance_is_kept() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(Appearance::read(dir.path()), Appearance::Automatic);
        for appearance in Appearance::ALL {
            appearance.save(dir.path()).unwrap();
            assert_eq!(Appearance::read(dir.path()), appearance);
        }
        std::fs::write(Appearance::path(dir.path()), "{").unwrap();
        assert_eq!(Appearance::read(dir.path()), Appearance::Automatic);
    }

    use gpui_kit::component::ActiveTheme as _;
    use gpui_kit::{TestAppContext, px};

    #[gpui_kit::test]
    fn both_themes_are_the_apps(cx: &mut TestAppContext) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            install(Appearance::Automatic, cx);
            for (mode, name, sidebar) in [
                (ThemeMode::Light, "FHIR Pipes Light", 0xf3f3f5ff),
                (ThemeMode::Dark, "FHIR Pipes Dark", 0x131315ff),
            ] {
                Theme::change(mode, None, cx);
                let theme = cx.theme();
                assert_eq!(theme.theme_name(), name);
                assert_eq!(u32::from(theme.sidebar.to_rgb()), sidebar);
                assert_eq!(theme.font_size, px(15.));
            }
        });
    }
}

// ABOUTME: The app's look: its light and dark themes, from theme.json, given to every component.
// ABOUTME: Pages take their colours, type and corners from the theme and build with the pieces in ui.rs.

use std::rc::Rc;

use gpui_kit::component::theme::{Theme, ThemeConfig, ThemeMode, ThemeSet};
use gpui_kit::{App, Window};

const THEMES: &str = include_str!("../theme.json");

/// Puts the app's themes in place of the components' own. The window's
/// appearance then chooses between them.
pub fn install(cx: &mut App) {
    let set: ThemeSet = serde_json::from_str(THEMES).expect("theme.json is a valid theme file");
    for theme in set.themes {
        let theme: Rc<ThemeConfig> = Rc::new(theme);
        let place = Theme::global_mut(cx);
        match theme.mode {
            ThemeMode::Light => place.light_theme = theme,
            ThemeMode::Dark => place.dark_theme = theme,
        }
    }
    Theme::sync_system_appearance(None, cx);
}

/// Follows the system between light and dark for as long as `window` is open.
pub fn follow_system(window: &mut Window, cx: &mut App) {
    Theme::sync_system_appearance(Some(window), cx);
    window
        .observe_window_appearance(|window, cx| Theme::sync_system_appearance(Some(window), cx))
        .detach();
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::component::ActiveTheme as _;
    use gpui_kit::{TestAppContext, px};

    #[gpui_kit::test]
    fn both_themes_are_the_apps(cx: &mut TestAppContext) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            install(cx);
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

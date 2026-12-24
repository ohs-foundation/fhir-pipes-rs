// ABOUTME: The Mac menu bar and its shortcuts, and the question asked before quitting while something runs.
// ABOUTME: Closing the window quits the app, so it asks the same question.

use std::sync::atomic::{AtomicBool, Ordering};

use gpui_kit::component::input::{Copy, Cut, Paste, Redo, SelectAll, Undo};
use gpui_kit::{
    App, KeyBinding, Menu, MenuItem, OsAction, PromptButton, PromptLevel, SystemMenuType, Window,
    actions,
};

use crate::process;
use crate::settings_page::OpenSettings;

actions!(
    fhir_pipes,
    [
        About,
        Hide,
        HideOthers,
        Quit,
        Save,
        CloseWindow,
        Minimize,
        Zoom
    ]
);

/// Sets the menu bar and what its items do.
pub fn install(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("cmd-h", Hide, None),
        KeyBinding::new("alt-cmd-h", HideOthers, None),
        KeyBinding::new("cmd-,", OpenSettings, None),
        KeyBinding::new("cmd-q", Quit, None),
        KeyBinding::new("cmd-s", Save, None),
        KeyBinding::new("cmd-w", CloseWindow, None),
        KeyBinding::new("cmd-m", Minimize, None),
    ]);
    cx.on_action(|_: &Hide, cx| cx.hide());
    cx.on_action(|_: &HideOthers, cx| cx.hide_other_apps());
    cx.on_action(|_: &About, cx| in_window(cx, about));
    cx.on_action(|_: &Minimize, cx| in_window(cx, |window, _| window.minimize_window()));
    cx.on_action(|_: &Zoom, cx| in_window(cx, |window, _| window.zoom_window()));
    cx.set_menus([
        Menu::new("FHIR Pipes Studio").items([
            MenuItem::action("About FHIR Pipes Studio", About),
            MenuItem::separator(),
            MenuItem::action("Settings…", OpenSettings),
            MenuItem::separator(),
            MenuItem::os_submenu("Services", SystemMenuType::Services),
            MenuItem::separator(),
            MenuItem::action("Hide FHIR Pipes Studio", Hide),
            MenuItem::action("Hide Others", HideOthers),
            MenuItem::separator(),
            MenuItem::action("Quit FHIR Pipes Studio", Quit),
        ]),
        Menu::new("File").items([MenuItem::action("Save", Save)]),
        Menu::new("Edit").items([
            MenuItem::os_action("Undo", Undo, OsAction::Undo),
            MenuItem::os_action("Redo", Redo, OsAction::Redo),
            MenuItem::separator(),
            MenuItem::os_action("Cut", Cut, OsAction::Cut),
            MenuItem::os_action("Copy", Copy, OsAction::Copy),
            MenuItem::os_action("Paste", Paste, OsAction::Paste),
            MenuItem::os_action("Select All", SelectAll, OsAction::SelectAll),
        ]),
        Menu::new("Window").items([
            MenuItem::action("Minimize", Minimize),
            MenuItem::action("Zoom", Zoom),
            MenuItem::separator(),
            MenuItem::action("Close Window", CloseWindow),
        ]),
    ]);
}

/// Does `save` for Save in the menu, wherever the cursor is.
pub fn save_with(save: impl Fn(&mut Window, &mut App) + Clone + 'static, cx: &mut App) {
    cx.on_action(move |_: &Save, cx| in_window(cx, save.clone()));
}

/// Closes the window, and so quits, from the menu or its own button once
/// `may_close` agrees. When it does not, it closes the window itself later.
pub fn close_when(
    may_close: impl Fn(&mut Window, &mut App) -> bool + Clone + 'static,
    window: &mut Window,
    cx: &mut App,
) {
    window.on_window_should_close(cx, may_close.clone());
    let close = move |cx: &mut App| {
        let may_close = may_close.clone();
        in_window(cx, move |window, cx| {
            if may_close(window, cx) {
                window.remove_window();
            }
        });
    };
    // There is one window, and the app ends with it.
    let quit = close.clone();
    cx.on_action(move |_: &Quit, cx| quit(cx));
    cx.on_action(move |_: &CloseWindow, cx| close(cx));
}

/// After the current update: an action can come from inside the window's own.
fn in_window(cx: &mut App, act: impl FnOnce(&mut Window, &mut App) + 'static) {
    cx.defer(move |cx| match cx.windows().first() {
        Some(window) => {
            let _ = window.update(cx, |_, window, cx| act(window, cx));
        }
        None => cx.quit(),
    });
}

fn about(window: &mut Window, cx: &mut App) {
    let version = concat!("Version ", env!("CARGO_PKG_VERSION"));
    let answers = [PromptButton::ok("OK")];
    drop(window.prompt(
        PromptLevel::Info,
        "FHIR Pipes Studio",
        Some(version),
        &answers,
        cx,
    ));
}

/// Closes the window, once the person agrees when something is running. The
/// pages stop what they run when they are dropped.
pub fn close(window: &mut Window, cx: &mut App) {
    /// The question is on screen.
    static ASKING: AtomicBool = AtomicBool::new(false);
    if !process::running() {
        return window.remove_window();
    }
    if ASKING.swap(true, Ordering::Relaxed) {
        return;
    }
    let answer = window.prompt(
        PromptLevel::Warning,
        "Stop what is running and quit?",
        Some("An export, a conversion or other work is not finished. Files from earlier runs are kept."),
        &[PromptButton::ok("Stop and quit"), PromptButton::cancel("Cancel")],
        cx,
    );
    window
        .spawn(cx, async move |cx| {
            let answer = answer.await;
            ASKING.store(false, Ordering::Relaxed);
            if answer == Ok(0) {
                let _ = cx.update(|window, _| window.remove_window());
            }
        })
        .detach();
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::process::{Call, tests::script};
    use crate::shell::Shell;
    use gpui_kit::TestAppContext;

    #[gpui_kit::test]
    fn quitting_asks_while_something_runs(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let program = script(dir.path(), "exec sleep 30");
        let (_run, _events) = Call::new(Vec::new(), Vec::new()).start(&program).unwrap();
        cx.update(gpui_kit::init);
        let window = cx.add_window(|window, cx| {
            install(cx);
            Shell::new(dir.path(), window, cx)
        });
        cx.dispatch_action(window.into(), Quit);
        // Asked once, however often it is chosen.
        cx.dispatch_action(window.into(), CloseWindow);
        cx.simulate_prompt_answer("Cancel");
        cx.run_until_parked();
        assert!(!cx.has_pending_prompt());
        assert_eq!(cx.windows().len(), 1);

        cx.dispatch_action(window.into(), CloseWindow);
        cx.simulate_prompt_answer("Stop and quit");
        cx.run_until_parked();
        assert!(cx.windows().is_empty());
    }
}

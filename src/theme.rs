//! Application theme: Daylight in light mode, Nightlight in dark mode, following the system setting.
use gpui_kit::component::{ActiveTheme as _, Theme, ThemeSet, scroll::ScrollbarMode};
use gpui_kit::*;
use std::rc::Rc;

/// Replaces the default themes with the application's, then applies the system one.
pub fn install(window: &mut Window, cx: &mut App) {
    let set: ThemeSet = serde_json::from_str(include_str!("../assets/theme.json")).expect("assets/theme.json is valid");
    // Shipped with the Windows 11 terminal, but not with every version of Windows.
    let mono = ["Cascadia Mono", "Cascadia Code"].into_iter().find(|name| cx.text_system().all_font_names().iter().any(|f| f == name));
    Theme::update(cx, |theme| {
        for mut config in set.themes {
            config.mono_font_family = mono.map(Into::into);
            let config = Rc::new(config);
            match config.mode.is_dark() {
                true => theme.dark_theme = config,
                false => theme.light_theme = config,
            }
        }
    });
    Theme::sync_system_appearance(Some(window), cx);
    // The scrollbar stays visible whenever the content overflows.
    Theme::set_scrollbar_mode(ScrollbarMode::Always, cx);
}

/// Window background, behind the panels.
pub fn ground(cx: &App) -> Hsla {
    cx.theme().sidebar
}

/// Band of the folders in the tree.
pub fn band(cx: &App) -> Hsla {
    cx.theme().sidebar_accent
}

/// Shown item, in the tree and the vertical tabs.
pub fn selected(cx: &App) -> Hsla {
    cx.theme().sidebar_primary
}

/// Half the gap between two panels.
pub const GAP: Pixels = px(5.);

/// Height of the fields, lists and framed buttons.
pub const FIELD: Pixels = px(30.);

/// Framed field or list: same height and background everywhere, including in dark mode.
pub fn field<T: Styled>(el: T, cx: &App) -> T {
    el.h(FIELD).bg(cx.theme().background)
}

/// Rounded block laid on the window background.
pub fn panel(cx: &App) -> Div {
    let theme = cx.theme();
    div().rounded(theme.radius_lg).border_1().border_color(theme.border).bg(theme.background)
}

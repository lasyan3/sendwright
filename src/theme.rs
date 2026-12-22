//! Thème de l'application : Clarté en mode clair, Veilleuse en mode sombre, selon le réglage du système.
use gpui_kit::component::{ActiveTheme as _, Theme, ThemeSet, scroll::ScrollbarMode};
use gpui_kit::*;
use std::rc::Rc;

/// Remplace les thèmes par défaut par ceux de l'application, puis applique celui du système.
pub fn install(window: &mut Window, cx: &mut App) {
    let set: ThemeSet = serde_json::from_str(include_str!("../assets/theme.json")).expect("assets/theme.json est valide");
    // Livrée avec le terminal de Windows 11, mais pas avec toutes les versions de Windows.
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
    // L'ascenseur reste visible dès que le contenu dépasse.
    Theme::set_scrollbar_mode(ScrollbarMode::Always, cx);
}

/// Fond de la fenêtre, derrière les panneaux.
pub fn ground(cx: &App) -> Hsla {
    cx.theme().sidebar
}

/// Bandeau des dossiers dans l'arbre.
pub fn band(cx: &App) -> Hsla {
    cx.theme().sidebar_accent
}

/// Élément affiché, dans l'arbre et les onglets verticaux.
pub fn selected(cx: &App) -> Hsla {
    cx.theme().sidebar_primary
}

/// Demi-espace entre deux panneaux.
pub const GAP: Pixels = px(5.);

/// Bloc arrondi posé sur le fond de la fenêtre.
pub fn panel(cx: &App) -> Div {
    let theme = cx.theme();
    div().rounded(theme.radius_lg).border_1().border_color(theme.border).bg(theme.background)
}

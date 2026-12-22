//! Champ d'une ligne dont les variables `{{ … }}` s'affichent en pastilles.
use crate::look::{self, SharedScope};
use gpui_kit::component::input::{InlineToken, Input, InputContent, InputEvent, InputState};
use gpui_kit::*;
use insomnia_lite::vars::tags;
use std::ops::Range;

/// Tient les pastilles à jour ; à conserver aussi longtemps que le champ.
pub fn watch(state: &Entity<InputState>, cx: &mut App) -> [Subscription; 2] {
    [
        // Suit la saisie et le curseur : une variable redevient une pastille dès que le curseur en sort.
        cx.observe(state, |state, cx| mark(&state, cx)),
        cx.subscribe(state, |state, event: &InputEvent, cx| {
            if let InputEvent::Blur = event {
                leave(&state, cx);
            }
        }),
    ]
}

pub fn view(state: &Entity<InputState>, scope: &SharedScope) -> Input {
    let (scope, clicked) = (scope.clone(), state.clone());
    Input::new(state)
        .token(move |token, _, cx| look::variable_pill(token, &scope, cx))
        .on_token_click(move |event, window, cx| edit(&clicked, event.range(), window, cx))
}

/// Affiche les variables en pastilles, sauf celle où se trouve le curseur.
pub fn mark(state: &Entity<InputState>, cx: &mut App) {
    state.update(cx, |s, cx| {
        let text = s.value();
        let selection = s.selected_range();
        let inside = |r: &Range<usize>, at: usize| r.start < at && at < r.end;
        let mut content = InputContent::new(text.clone());
        for range in tags(&text) {
            if inside(&range, selection.start) || inside(&range, selection.end) {
                continue;
            }
            let tag = text[range.clone()].to_owned();
            let label = tag[2..tag.len() - 2].trim().to_owned();
            let token = InlineToken::new(tag.clone(), tag).with_label(label);
            if let Ok(marked) = content.clone().with_token(range, token) {
                content = marked;
            }
        }
        // Refusé pendant une composition au clavier : la prochaine modification réessaie.
        s.set_tokens(content, cx).ok();
    });
}

/// Remplace une pastille par son texte, sélectionné, pour la modifier.
fn edit(state: &Entity<InputState>, range: Range<usize>, window: &mut Window, cx: &mut App) {
    state.update(cx, |s, cx| {
        s.set_tokens(InputContent::new(s.value()), cx).ok();
        let tag = s.value()[range.clone()].to_owned();
        let inner = &tag[2..tag.len() - 2];
        let start = range.start + 2 + inner.len() - inner.trim_start().len();
        s.set_selected_range(start..start + inner.trim().len(), cx);
        s.focus(window, cx);
    });
}

/// En quittant le champ, sort le curseur d'une variable en cours de modification.
fn leave(state: &Entity<InputState>, cx: &mut App) {
    state.update(cx, |s, cx| {
        let at = s.selected_range();
        if let Some(tag) = tags(&s.value()).into_iter().find(|r| r.start < at.end && at.start < r.end) {
            s.set_selected_range(tag.end..tag.end, cx);
        }
    });
}

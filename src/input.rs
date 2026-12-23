//! Single-line field whose `{{ … }}` variables show as chips.
use crate::look::{self, SharedScope};
use gpui_kit::component::input::{InlineToken, Input, InputContent, InputEvent, InputState};
use gpui_kit::*;
use sendwright::vars::tags;
use std::ops::Range;

/// Keeps the chips up to date; hold it as long as the field.
pub fn watch(state: &Entity<InputState>, cx: &mut App) -> [Subscription; 2] {
    [
        // Follows typing and the cursor: a variable turns back into a chip as soon as the cursor leaves it.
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

/// Shows variables as chips, except the one holding the cursor.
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
        // Refused during keyboard composition: the next change tries again.
        s.set_tokens(content, cx).ok();
    });
}

/// Replaces a chip with its text, selected, to edit it.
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

/// On leaving the field, moves the cursor out of a variable being edited.
fn leave(state: &Entity<InputState>, cx: &mut App) {
    state.update(cx, |s, cx| {
        let at = s.selected_range();
        if let Some(tag) = tags(&s.value()).into_iter().find(|r| r.start < at.end && at.start < r.end) {
            s.set_selected_range(tag.end..tag.end, cx);
        }
    });
}

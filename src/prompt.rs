//! Question drawn in the window where the system has none (Linux). The one of GPUI does not wrap its text.
use gpui_kit::*;

struct Question {
    message: SharedString,
    detail: Option<SharedString>,
    answers: Vec<SharedString>,
    focus: FocusHandle,
}

/// Replaces the renderer of GPUI, for `App::set_prompt_builder`.
pub fn render(
    _: PromptLevel,
    message: &str,
    detail: Option<&str>,
    answers: &[PromptButton],
    handle: PromptHandle,
    window: &mut Window,
    cx: &mut App,
) -> RenderablePromptHandle {
    let question = cx.new(|cx| Question {
        message: message.to_owned().into(),
        detail: detail.map(|d| d.to_owned().into()),
        answers: answers.iter().map(|a| a.label().clone()).collect(),
        focus: cx.focus_handle(),
    });
    handle.with_view(question, window, cx)
}

impl Render for Question {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let answers: Vec<_> = self
            .answers
            .iter()
            .enumerate()
            .map(|(i, label)| {
                div()
                    .id(i)
                    .flex()
                    .justify_center()
                    .mt_1()
                    .border_1()
                    .border_color(opaque_grey(0.2, 0.5))
                    .rounded_xs()
                    .cursor_pointer()
                    .text_sm()
                    .child(label.clone())
                    .on_click(cx.listener(move |_, _, _, cx| {
                        cx.emit(PromptResponse(i));
                        cx.stop_propagation();
                    }))
            })
            .collect();
        // The texts take the width of the box, and so wrap inside it.
        let panel = div()
            .track_focus(&self.focus)
            .cursor_default()
            .flex()
            .flex_col()
            .w_96()
            .p_3()
            .gap_1()
            .bg(white())
            .text_color(black())
            .rounded_lg()
            .child(div().w_full().text_center().child(self.message.clone()))
            .children(self.detail.clone().map(|detail| div().w_full().mb_2().text_sm().child(detail)))
            .children(answers);
        // Nothing behind the question can be clicked.
        div().size_full().occlude().flex().items_center().justify_center().bg(opaque_grey(0.5, 0.6)).child(panel)
    }
}

impl EventEmitter<PromptResponse> for Question {}

impl Focusable for Question {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

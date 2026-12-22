//! Éléments visuels repris d'Insomnia : couleurs des méthodes, pastilles de variables, indicateurs d'onglets.
use gpui_kit::component::{
    ActiveTheme as _, h_flex,
    input::{HoverProvider, InlineTokenContext, Rope, RopeExt as _},
    select::SelectItem,
    tooltip::Tooltip,
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use insomnia_lite::vars::{Scope, tags};
use std::{cell::RefCell, rc::Rc, sync::Arc};

/// Variables de la requête affichée, partagées avec les info-bulles.
pub type SharedScope = Rc<RefCell<Scope>>;

pub const KNOWN: u32 = 0x8b7bea;
pub const UNKNOWN: u32 = 0xe05252;

/// Teintes moyennes, lisibles en thème clair comme en thème sombre.
pub fn method_color(method: &str) -> Hsla {
    rgb(match method {
        "GET" => 0x8b7bea,
        "POST" => 0x4f9d16,
        "PUT" => 0xd9730d,
        "PATCH" => 0xb89500,
        "DELETE" => 0xe05252,
        "HEAD" | "OPTIONS" => 0x2b9dc4,
        _ => 0x8a8a94,
    })
    .into()
}

/// Nom court d'au plus quatre lettres, pour aligner les listes.
pub fn short_method(method: &str) -> String {
    match method {
        "DELETE" => "DEL".into(),
        "OPTIONS" => "OPT".into(),
        m if m.chars().count() <= 4 => m.into(),
        m => m.chars().filter(|c| !"AEIOUY".contains(*c)).take(4).collect(),
    }
}

pub fn method_tag(method: &str) -> Div {
    div()
        .flex_none()
        .w(px(34.))
        .text_size(px(10.))
        .font_weight(FontWeight::BOLD)
        .text_color(method_color(method))
        .child(short_method(method))
}

/// Entrée colorée de la liste des méthodes.
#[derive(Clone)]
pub struct Method(pub SharedString);

impl Method {
    fn label(&self) -> Div {
        div().font_weight(FontWeight::BOLD).text_color(method_color(&self.0)).child(self.0.clone())
    }
}

impl SelectItem for Method {
    type Value = SharedString;

    fn title(&self) -> SharedString {
        self.0.clone()
    }

    fn display_title(&self) -> Option<AnyElement> {
        Some(self.label().into_any_element())
    }

    fn render(&self, _: &mut Window, _: &mut App) -> impl IntoElement {
        self.label()
    }

    fn value(&self) -> &SharedString {
        &self.0
    }
}

/// Ce que contient un onglet.
#[derive(Clone, Copy, PartialEq)]
pub enum Content {
    Empty,
    Some,
    Count(usize),
}

impl Content {
    pub fn present(present: bool) -> Self {
        if present { Self::Some } else { Self::Empty }
    }

    pub fn count(count: usize) -> Self {
        if count > 0 { Self::Count(count) } else { Self::Empty }
    }

    /// Point ou nombre à droite du titre ; rien pour un onglet vide.
    pub fn badge(self, cx: &App) -> Option<Div> {
        let color: Hsla = rgb(0x4f9d16).into();
        match self {
            Self::Empty => None,
            Self::Some => Some(div().ml_1().size(px(7.)).rounded_full().bg(color)),
            Self::Count(n) => Some(
                h_flex()
                    .ml_1()
                    .h(px(16.))
                    .min_w(px(16.))
                    .px_1()
                    .justify_center()
                    .rounded(px(4.))
                    .bg(cx.theme().muted)
                    .text_size(px(10.))
                    .text_color(cx.theme().foreground)
                    .child(n.to_string()),
            ),
        }
    }
}

/// Pastille d'une variable dans l'URL ; sa valeur s'affiche au survol.
pub fn variable_pill(token: &InlineTokenContext, scope: &SharedScope) -> impl IntoElement + use<> {
    let tag = token.token().text().clone();
    let variable = scope.borrow().resolve(&tag);
    let color: Hsla = rgb(if variable.value.is_ok() { KNOWN } else { UNKNOWN }).into();
    let scope = scope.clone();
    h_flex()
        .id(("variable", token.range().start))
        .h(token.line_height())
        .max_w(token.available_width())
        .px_1()
        .rounded(px(4.))
        .bg(color.opacity(if token.is_selected() { 0.45 } else { 0.18 }))
        .text_color(color)
        .child(div().min_w_0().truncate().child(token.token().label().clone()))
        .tooltip(move |window, cx| {
            let variable = scope.borrow().resolve(&tag);
            Tooltip::element(move |_, cx| {
                let (value, failed) = match &variable.value {
                    Ok(value) if value.is_empty() => ("(vide)".to_owned(), false),
                    Ok(value) => (value.clone(), false),
                    Err(error) => (error.clone(), true),
                };
                let source = variable.origin.clone().or_else(|| failed.then(|| UNDEFINED.into()));
                v_flex()
                    .max_w(px(480.))
                    .gap_1()
                    .child(div().text_xs().text_color(rgb(KNOWN)).child(variable.label.clone()))
                    .child(div().when(failed, |el| el.text_color(rgb(UNKNOWN))).child(value))
                    .when_some(source, |el, source| {
                        el.child(div().text_xs().text_color(cx.theme().muted_foreground).child(source))
                    })
            })
            .build(window, cx)
        })
}

const UNDEFINED: &str = "Un script peut encore la définir au moment de l'envoi.";

/// Valeur d'une variable au survol, dans les éditeurs.
pub struct VariableHover(pub SharedScope);

impl HoverProvider for VariableHover {
    fn hover(&self, text: &Rope, offset: usize, _: &mut Window, _: &mut App) -> Task<anyhow::Result<Option<lsp_types::Hover>>> {
        let source = text.to_string();
        let Some(range) = tags(&source).into_iter().find(|r| r.contains(&offset)) else {
            return Task::ready(Ok(None));
        };
        let variable = self.0.borrow().resolve(&source[range.clone()]);
        let (value, note) = match variable.value {
            Ok(value) => (value, variable.origin.unwrap_or_default()),
            Err(error) => (error, variable.origin.unwrap_or_else(|| UNDEFINED.into())),
        };
        // Bloc de code : la valeur s'affiche telle quelle, même si elle contient du Markdown.
        let mut fence = "```".to_owned();
        while value.contains(&fence) {
            fence.push('`');
        }
        let value = if value.is_empty() { "(vide)" } else { &value };
        let markdown = format!("**{}**\n\n{fence}\n{value}\n{fence}\n\n{note}", variable.label);
        Task::ready(Ok(Some(lsp_types::Hover {
            contents: lsp_types::HoverContents::Markup(lsp_types::MarkupContent {
                kind: lsp_types::MarkupKind::Markdown,
                value: markdown,
            }),
            range: Some(lsp_types::Range::new(text.offset_to_position(range.start), text.offset_to_position(range.end))),
        })))
    }
}

pub fn app_icon() -> Arc<Image> {
    Arc::new(Image::from_bytes(ImageFormat::Svg, include_bytes!("../assets/icon/icon.svg").to_vec()))
}

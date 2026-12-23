//! Éléments visuels repris d'Insomnia : couleurs des méthodes, pastilles de variables, indicateurs d'onglets.
use gpui_kit::base::{ResizeHandleRenderer, ResizeHandleState};
use gpui_kit::component::{
    ActiveTheme as _, Icon, h_flex,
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

/// Texte et fond d'une variable, en rouge si elle est introuvable.
pub fn variable_colors(known: bool, cx: &App) -> (Hsla, Hsla) {
    let (text, background) = match (known, cx.theme().is_dark()) {
        (true, true) => (0x1b1640, 0xffc94d),
        (true, false) => (0x5b46c9, 0xebe7fb),
        (false, true) => (0xffb3ba, 0x5c2340),
        (false, false) => (0xb3202c, 0xfde7e9),
    };
    (rgb(text).into(), rgb(background).into())
}

/// Fond de la pastille d'une méthode, lisible sous un texte blanc dans les deux modes.
fn method_fill(method: &str) -> u32 {
    match method {
        "GET" => 0x5b3fd6,
        "POST" => 0x17703f,
        "PUT" => 0xad4600,
        "PATCH" => 0x735c00,
        "DELETE" => 0xbf242c,
        "HEAD" | "OPTIONS" => 0x0b6688,
        _ => 0x5b6370,
    }
}

/// Méthode écrite sur le fond d'un panneau : plus claire en mode sombre.
fn method_text(method: &str, cx: &App) -> Hsla {
    rgb(match method {
        _ if !cx.theme().is_dark() => method_fill(method),
        "GET" => 0xa99bff,
        "POST" => 0x5fdc9f,
        "PUT" => 0xffab6b,
        "PATCH" => 0xffd56b,
        "DELETE" => 0xff8a94,
        "HEAD" | "OPTIONS" => 0x7fd0f0,
        _ => 0xa79fd0,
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

/// Pastille pleine de largeur fixe.
pub fn method_tag(method: &str) -> Div {
    h_flex()
        .flex_none()
        .justify_center()
        .w(px(40.))
        .h(px(17.))
        .rounded(px(4.))
        .bg(rgb(method_fill(method)))
        .text_size(px(10.))
        .font_weight(FontWeight::BOLD)
        .text_color(white())
        .child(short_method(method))
}

/// Teinte d'une collection selon son rang, volontairement plus sourde que celles des méthodes.
pub fn collection_color(rank: usize, cx: &App) -> Hsla {
    const LIGHT: [u32; 6] = [0x4f8a83, 0xa8688a, 0x5f7fa6, 0x8a8650, 0x8c6f5a, 0x7d7896];
    const DARK: [u32; 6] = [0x7fc0b8, 0xd79bbb, 0x93b3db, 0xc2bd7e, 0xc4a48c, 0xaeaacb];
    let colors = if cx.theme().is_dark() { DARK } else { LIGHT };
    rgb(colors[rank % colors.len()]).into()
}

/// Pastille d'une collection, dans l'arbre et au-dessus de ses onglets.
pub fn collection_dot(color: Hsla) -> Div {
    div().flex_none().size(px(8.)).rounded_full().bg(color)
}

/// Dossier plein, de la couleur d'accent.
pub fn folder_icon(cx: &App) -> Icon {
    Icon::empty().data(include_bytes!("../assets/icon/folder.svg")).size(px(15.)).text_color(cx.theme().primary)
}

/// Séparateur redimensionnable sans trait : l'espace entre les panneaux suffit, sauf sous la souris.
pub fn resize_handle() -> ResizeHandleRenderer {
    Rc::new(|handle, _, cx| {
        let line = div().flex_none().rounded_full();
        let line = if handle.axis() == Axis::Horizontal { line.w(px(1.)).h_full() } else { line.h(px(1.)).w_full() };
        let idle = handle.state() == ResizeHandleState::Idle;
        Some(line.when(!idle, |el| el.bg(cx.theme().primary)).into_any_element())
    })
}

/// Entrée colorée de la liste des méthodes.
#[derive(Clone)]
pub struct Method(pub SharedString);

/// Lit le thème au moment du dessin, que `SelectItem::display_title` ne reçoit pas.
#[derive(IntoElement)]
struct MethodLabel(SharedString);

impl RenderOnce for MethodLabel {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        div().font_weight(FontWeight::BOLD).text_color(method_text(&self.0, cx)).child(self.0)
    }
}

impl SelectItem for Method {
    type Value = SharedString;

    fn title(&self) -> SharedString {
        self.0.clone()
    }

    fn display_title(&self) -> Option<AnyElement> {
        Some(MethodLabel(self.0.clone()).into_any_element())
    }

    fn render(&self, _: &mut Window, _: &mut App) -> impl IntoElement {
        MethodLabel(self.0.clone())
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
        let color = cx.theme().success;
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
pub fn variable_pill(token: &InlineTokenContext, scope: &SharedScope, cx: &App) -> impl IntoElement + use<> {
    let tag = token.token().text().clone();
    let variable = scope.borrow().resolve(&tag);
    let (text, background) = variable_colors(variable.value.is_ok(), cx);
    let scope = scope.clone();
    h_flex()
        .id(("variable", token.range().start))
        .h(token.line_height())
        .max_w(token.available_width())
        .px_1()
        .rounded(px(4.))
        .bg(if token.is_selected() { background.opacity(0.6) } else { background })
        .text_color(text)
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
                    .child(div().text_xs().text_color(cx.theme().link).child(variable.label.clone()))
                    .child(div().when(failed, |el| el.text_color(cx.theme().danger)).child(value))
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

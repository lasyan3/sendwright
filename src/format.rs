//! Language of a body and its indentation. `{{ … }}` variables are kept as written.
use crate::vars::tags;
use anyhow::{Context, Result, bail};

/// Beyond this depth, XML is left as it is.
const MAX_DEPTH: usize = 200;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Language {
    Json,
    Xml,
    Yaml,
    Html,
    Text,
}

impl Language {
    /// Name of the grammar used by the editors.
    pub fn highlighter(self) -> &'static str {
        match self {
            Self::Json => "json",
            Self::Xml => "xml",
            Self::Yaml => "yaml",
            // There is no HTML grammar in the build.
            Self::Html | Self::Text => "text",
        }
    }

    /// Language of a response, from its `Content-Type`, else from the start of its body.
    pub fn of(content_type: Option<&str>, body: &[u8]) -> Self {
        let mime = content_type.unwrap_or_default().split(';').next().unwrap_or_default().trim().to_ascii_lowercase();
        if mime.contains("html") {
            return Self::Html;
        }
        for (name, language) in [("json", Self::Json), ("xml", Self::Xml), ("yaml", Self::Yaml)] {
            if mime.contains(name) {
                return language;
            }
        }
        // Servers often label everything as text, or nothing at all.
        let start = String::from_utf8_lossy(&body[..body.len().min(512)]).trim_start_matches('\u{feff}').trim_start().to_ascii_lowercase();
        match () {
            _ if start.starts_with('{') || start.starts_with('[') => Self::Json,
            _ if start.starts_with("<?xml") => Self::Xml,
            _ if start.starts_with("<!doctype html") || start.starts_with("<html") => Self::Html,
            _ => Self::Text,
        }
    }
}

/// Indents a body written by the user.
pub fn format(language: Language, text: &str) -> Result<String> {
    match language {
        Language::Json => json(text),
        Language::Xml => xml(text),
        Language::Yaml | Language::Html | Language::Text => bail!("this type of body cannot be formatted"),
    }
}

/// Replaces each variable, so that its content does not disturb the parsing.
fn mask(text: &str, with: impl Fn(usize) -> String) -> (String, Vec<&str>) {
    let (mut out, mut kept, mut at) = (String::new(), vec![], 0);
    for tag in tags(text) {
        out += &text[at..tag.start];
        out += &with(kept.len());
        kept.push(&text[tag.clone()]);
        at = tag.end;
    }
    out += &text[at..];
    (out, kept)
}

fn placeholder(i: usize) -> String {
    format!("\u{e000}{i}\u{e001}")
}

fn unmask(mut text: String, kept: &[&str]) -> String {
    for (i, tag) in kept.iter().enumerate() {
        text = text.replacen(&placeholder(i), tag, 1);
    }
    text
}

/// Reindents the text itself rather than a parsed value: numbers and unquoted variables stay as written.
fn json(text: &str) -> Result<String> {
    serde_json::from_str::<serde_json::Value>(&mask(text, |_| "0".into()).0).context("invalid JSON")?;
    let (masked, kept) = mask(text, placeholder);
    let mut out = String::new();
    let mut depth = 0;
    let (mut in_string, mut escaped) = (false, false);
    let line = |out: &mut String, depth: usize| {
        out.push('\n');
        out.push_str(&"  ".repeat(depth));
    };
    let mut chars = masked.chars().peekable();
    while let Some(c) = chars.next() {
        if in_string {
            out.push(c);
            in_string = escaped || c != '"';
            escaped = !escaped && c == '\\';
            continue;
        }
        match c {
            '"' => {
                in_string = true;
                out.push(c);
            }
            '{' | '[' => {
                out.push(c);
                while chars.next_if(|c| c.is_ascii_whitespace()).is_some() {}
                match chars.next_if(|c| matches!(c, '}' | ']')) {
                    Some(close) => out.push(close),
                    None => {
                        depth += 1;
                        line(&mut out, depth);
                    }
                }
            }
            '}' | ']' => {
                depth = depth.saturating_sub(1);
                line(&mut out, depth);
                out.push(c);
            }
            ',' => {
                out.push(c);
                line(&mut out, depth);
            }
            ':' => out.push_str(": "),
            c if c.is_ascii_whitespace() => {}
            c => out.push(c),
        }
    }
    Ok(unmask(out, &kept))
}

/// Piece of an XML document; `start..end` is its source.
struct Xml {
    start: usize,
    end: usize,
    kind: XmlKind,
}

enum XmlKind {
    Text,
    /// Comment, CDATA, declaration or element without content.
    Markup,
    Element { open: usize, close: usize, children: Vec<Xml> },
}

/// Length of the markup starting `rest`, which begins with `<`.
fn markup_len(rest: &str) -> Option<usize> {
    for (prefix, end) in [("<!--", "-->"), ("<![CDATA[", "]]>"), ("<?", "?>")] {
        if rest.starts_with(prefix) {
            return rest[prefix.len()..].find(end).map(|i| prefix.len() + i + end.len());
        }
    }
    // A tag ends at the first `>` outside quotes and outside the brackets of a doctype.
    let (mut quote, mut brackets) = (None, 0);
    for (i, c) in rest.char_indices() {
        match (quote, c) {
            (Some(q), c) if q == c => quote = None,
            (Some(_), _) => {}
            (None, '"' | '\'') => quote = Some(c),
            (None, '[') => brackets += 1,
            (None, ']') => brackets -= 1,
            (None, '>') if brackets <= 0 => return Some(i + 1),
            _ => {}
        }
    }
    None
}

fn tag_name(tag: &str) -> &str {
    let tag = tag.trim_start_matches(['<', '/']);
    &tag[..tag.find(|c: char| c.is_whitespace() || c == '/' || c == '>').unwrap_or(tag.len())]
}

fn parse_xml(text: &str) -> Result<Vec<Xml>> {
    // Elements still open, with the siblings that precede them.
    let mut stack: Vec<(usize, usize, Vec<Xml>)> = vec![];
    let mut nodes = vec![];
    let mut at = 0;
    while at < text.len() {
        let rest = &text[at..];
        if !rest.starts_with('<') {
            let len = rest.find('<').unwrap_or(rest.len());
            nodes.push(Xml { start: at, end: at + len, kind: XmlKind::Text });
            at += len;
            continue;
        }
        let len = markup_len(rest).context("invalid XML: a tag is not closed")?;
        let (tag, end) = (&rest[..len], at + len);
        if tag.starts_with("</") {
            let Some((start, open, siblings)) = stack.pop() else { bail!("invalid XML: unexpected {tag}") };
            if tag_name(tag) != tag_name(&text[start..open]) {
                bail!("invalid XML: <{}> is closed by {tag}", tag_name(&text[start..open]));
            }
            let children = std::mem::replace(&mut nodes, siblings);
            nodes.push(Xml { start, end, kind: XmlKind::Element { open, close: at, children } });
        } else if tag.starts_with("<!") || tag.starts_with("<?") || tag.ends_with("/>") {
            nodes.push(Xml { start: at, end, kind: XmlKind::Markup });
        } else {
            if stack.len() >= MAX_DEPTH {
                bail!("XML nested too deeply");
            }
            stack.push((at, end, std::mem::take(&mut nodes)));
        }
        at = end;
    }
    if let Some((start, open, _)) = stack.last() {
        bail!("invalid XML: <{}> is not closed", tag_name(&text[*start..*open]));
    }
    Ok(nodes)
}

fn write_xml(text: &str, nodes: &[Xml], depth: usize, out: &mut String) {
    for node in nodes {
        let source = &text[node.start..node.end];
        if matches!(node.kind, XmlKind::Text) && source.trim().is_empty() {
            continue;
        }
        if !out.is_empty() {
            out.push('\n');
        }
        out.push_str(&"  ".repeat(depth));
        match &node.kind {
            // Spaces are part of the content of an element that holds text: it is copied as it is.
            XmlKind::Element { open, close, children }
                if !children.is_empty()
                    && !text[node.start..*open].contains("xml:space")
                    && children.iter().all(|c| !matches!(c.kind, XmlKind::Text) || text[c.start..c.end].trim().is_empty())
                    && children.iter().any(|c| !matches!(c.kind, XmlKind::Text)) =>
            {
                out.push_str(&text[node.start..*open]);
                write_xml(text, children, depth + 1, out);
                out.push('\n');
                out.push_str(&"  ".repeat(depth));
                out.push_str(&text[*close..node.end]);
            }
            XmlKind::Text => out.push_str(source.trim()),
            _ => out.push_str(source),
        }
    }
}

fn xml(text: &str) -> Result<String> {
    let (masked, kept) = mask(text.trim_start_matches('\u{feff}'), placeholder);
    let nodes = parse_xml(&masked)?;
    if !nodes.iter().any(|n| !matches!(n.kind, XmlKind::Text)) {
        bail!("invalid XML: no element found");
    }
    let mut out = String::new();
    write_xml(&masked, &nodes, 0, &mut out);
    Ok(unmask(out, &kept))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json_keeps_variables_and_numbers() {
        let text = r#"{"a":{{ _.n }},"b":"x, {y}: {{ z }}","c":[],"d":{ },"e":[12345678901234567890123,"\"]"]}"#;
        let expected = "{\n  \"a\": {{ _.n }},\n  \"b\": \"x, {y}: {{ z }}\",\n  \"c\": [],\n  \"d\": {},\n  \"e\": [\n    12345678901234567890123,\n    \"\\\"]\"\n  ]\n}";
        assert_eq!(format(Language::Json, text).unwrap(), expected);
        assert!(format(Language::Json, "{\"a\":").is_err());
    }

    #[test]
    fn xml_is_indented_without_touching_text() {
        let text = "<?xml version=\"1.0\"?><a x=\">\"><!-- c --><b>  two  words </b><c/><d></d><p>mixed <i>text</i></p><e>{{ a < b }}</e></a>";
        let expected = "<?xml version=\"1.0\"?>\n<a x=\">\">\n  <!-- c -->\n  <b>  two  words </b>\n  <c/>\n  <d></d>\n  <p>mixed <i>text</i></p>\n  <e>{{ a < b }}</e>\n</a>";
        assert_eq!(format(Language::Xml, text).unwrap(), expected);
        assert_eq!(format(Language::Xml, expected).unwrap(), expected);
    }

    #[test]
    fn invalid_xml_is_refused() {
        for text in ["<a>", "<a></b>", "</a>", "<a", "hello"] {
            assert!(format(Language::Xml, text).is_err(), "{text}");
        }
        assert!(format(Language::Xml, &"<a>".repeat(100_000)).is_err());
    }

    #[test]
    fn language_of_a_response() {
        let of = |mime, body: &str| Language::of(mime, body.as_bytes());
        assert_eq!(of(Some("application/soap+xml; charset=utf-8"), ""), Language::Xml);
        assert_eq!(of(Some("application/xhtml+xml"), ""), Language::Html);
        assert_eq!(of(Some("application/x-yaml"), ""), Language::Yaml);
        assert_eq!(of(Some("application/problem+json"), ""), Language::Json);
        assert_eq!(of(Some("text/plain"), " <?xml version=\"1.0\"?><a/>"), Language::Xml);
        assert_eq!(of(None, "<!DOCTYPE html><html>"), Language::Html);
        assert_eq!(of(None, "hello"), Language::Text);
    }
}

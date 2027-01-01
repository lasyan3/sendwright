//! `{{ _.name }}` variables: merges the environments then renders, like Insomnia's `render.ts`.
use crate::model::Vars;
use anyhow::{Result, anyhow};
use minijinja::{Environment, UndefinedBehavior};
use serde_json::Value;

/// Instructions one template can run: far more than any variable needs, and a fraction of a second.
const FUEL: u64 = 500_000;

pub struct Renderer {
    engine: Environment<'static>,
    context: Vars,
}

fn engine() -> Environment<'static> {
    let mut e = Environment::new();
    e.set_undefined_behavior(UndefinedBehavior::Strict);
    e.set_auto_escape_callback(|_| minijinja::AutoEscape::None);
    e.set_keep_trailing_newline(true);
    e.set_fuel(Some(FUEL));
    e
}

fn has_template(s: &str) -> bool {
    (s.contains("{{") && s.contains("}}")) || (s.contains("{%") && s.contains("%}"))
}

fn render_str(engine: &Environment, context: &Vars, source: &str) -> Result<String> {
    if !has_template(source) {
        return Ok(source.to_owned());
    }
    // Variables are available as `_.name` and directly as `name`.
    let mut root = context.clone();
    root.insert("_".into(), Value::Object(context.clone()));
    engine.render_str(source, Value::Object(root)).map_err(|e| {
        let detail = e.detail().unwrap_or_default();
        let place = e.range().and_then(|r| source.get(r)).unwrap_or("");
        match e.kind() {
            minijinja::ErrorKind::OutOfFuel => anyhow!("the template runs for too long (endless loop?)"),
            minijinja::ErrorKind::UndefinedError => anyhow!("variable not found: {}", place.trim()),
            _ if detail.contains("unknown statement") => {
                anyhow!("unsupported template tag ({detail})")
            }
            _ => anyhow!("invalid template: {e}"),
        }
    })
}

/// Renders a value recursively; on error, the original text is kept.
fn render_value(engine: &Environment, context: &Vars, value: &Value) -> Value {
    match value {
        Value::String(s) => Value::String(render_str(engine, context, s).unwrap_or_else(|_| s.clone())),
        Value::Array(a) => a.iter().map(|v| render_value(engine, context, v)).collect(),
        Value::Object(o) => o.iter().map(|(k, v)| (k.clone(), render_value(engine, context, v))).collect(),
        other => other.clone(),
    }
}

fn merge(engine: &Environment, into: &mut Vars, layer: &Vars) {
    for (key, value) in layer {
        let merged = match (into.get(key), value) {
            // A variable that refers to itself is rendered with the value from the level below.
            (Some(_), Value::String(s)) if has_template(s) && s.contains(key.as_str()) => {
                render_value(engine, into, value)
            }
            (Some(Value::Object(old)), Value::Object(new)) => {
                let mut old = old.clone();
                merge(engine, &mut old, new);
                Value::Object(old)
            }
            _ => value.clone(),
        };
        into.insert(key.clone(), merged);
    }
}

impl Renderer {
    /// `layers`: from lowest to highest priority.
    pub fn new<'a>(layers: impl IntoIterator<Item = &'a Vars>) -> Self {
        let engine = engine();
        let mut context = Vars::new();
        for layer in layers {
            merge(&engine, &mut context, layer);
        }
        // Variables can refer to others: three passes, like Insomnia.
        for _ in 0..3 {
            let mut changed = false;
            for key in context.keys().cloned().collect::<Vec<_>>() {
                let rendered = render_value(&engine, &context, &context[&key]);
                if rendered != context[&key] {
                    context.insert(key, rendered);
                    changed = true;
                }
            }
            if !changed {
                break;
            }
        }
        Self { engine, context }
    }

    pub fn text(&self, source: &str) -> Result<String> {
        render_str(&self.engine, &self.context, source)
    }

    pub fn value(&self, value: &Value) -> Result<Value> {
        Ok(match value {
            Value::String(s) => Value::String(self.text(s)?),
            Value::Array(a) => Value::Array(a.iter().map(|v| self.value(v)).collect::<Result<_>>()?),
            Value::Object(o) => {
                Value::Object(o.iter().map(|(k, v)| Ok((k.clone(), self.value(v)?))).collect::<Result<_>>()?)
            }
            other => other.clone(),
        })
    }
}

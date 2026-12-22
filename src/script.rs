//! Exécution des scripts dans QuickJS : pas d'accès au disque ni au système.
use crate::{http, render::Renderer};
use anyhow::{Result, anyhow, bail};
use base64::{Engine, engine::general_purpose::STANDARD};
use rquickjs::{CatchResultExt, Context, Function, Runtime};
use serde_json::{Value, json};
use std::{
    cell::RefCell,
    rc::Rc,
    time::{Duration, Instant},
};

const PRELUDE: &str = include_str!("../assets/js/prelude.js");
/// Temps maximal d'un script, appels `sendRequest` compris.
const TIMEOUT: Duration = Duration::from_secs(30);
const MEMORY_LIMIT: usize = 256 * 1024 * 1024;
/// Pile accordée au script ; le fil d'exécution en réserve le double.
const STACK: usize = 8 * 1024 * 1024;

pub struct Log {
    pub level: String,
    pub text: String,
}

pub struct Outcome {
    /// État renvoyé par `prelude.js`, ou `None` si le script n'a pas pu se terminer.
    pub state: Option<Value>,
    pub error: Option<String>,
    pub logs: Vec<Log>,
}

fn library(name: String) -> Option<&'static str> {
    Some(match name.as_str() {
        "chai" => include_str!("../assets/js/chai.js"),
        "lodash" => include_str!("../assets/js/lodash.js"),
        "crypto-js" => include_str!("../assets/js/crypto-js.js"),
        "uuid" => include_str!("../assets/js/uuid.js"),
        "moment" => include_str!("../assets/js/moment.js"),
        _ => return None,
    })
}

/// Enchaîne les scripts (collection, dossiers, requête) comme Insomnia.
pub fn join<'a>(scripts: impl IntoIterator<Item = &'a str>) -> Option<String> {
    let parts: Vec<String> = scripts
        .into_iter()
        .filter(|s| !s.trim().is_empty())
        .map(|s| format!("await (async () => {{\n{s}\n}})();"))
        .collect();
    (!parts.is_empty()).then(|| parts.join("\n"))
}

pub fn run(script: &str, state: &Value, client: &http::Client) -> Outcome {
    let failed = |e: String| Outcome { state: None, error: Some(e), logs: vec![] };
    std::thread::scope(|scope| {
        std::thread::Builder::new()
            .stack_size(STACK * 2)
            .spawn_scoped(scope, || run_here(script, state, client))
            .map_or_else(|e| failed(e.to_string()), |t| t.join().unwrap_or_else(|_| failed("erreur interne".into())))
    })
}

fn run_here(script: &str, state: &Value, client: &http::Client) -> Outcome {
    let logs = Rc::new(RefCell::new(vec![]));
    let result = execute(script, state, client, logs.clone());
    let logs = logs.take();
    match result {
        Ok(state) => Outcome { error: state["error"].as_str().map(str::to_owned), state: Some(state), logs },
        Err(e) => Outcome { state: None, error: Some(e.to_string()), logs },
    }
}

fn execute(script: &str, state: &Value, client: &http::Client, logs: Rc<RefCell<Vec<Log>>>) -> Result<Value> {
    let start = Instant::now();
    let expired = move || start.elapsed() > TIMEOUT;
    let runtime = Runtime::new()?;
    runtime.set_memory_limit(MEMORY_LIMIT);
    runtime.set_max_stack_size(STACK);
    runtime.set_interrupt_handler(Some(Box::new(expired)));
    let context = Context::full(&runtime)?;

    context.with(|ctx| -> Result<()> {
        let g = ctx.globals();
        g.set("__state", state.to_string())?;
        g.set("__lib", Function::new(ctx.clone(), library)?)?;
        g.set(
            "__log",
            Function::new(ctx.clone(), move |level: String, text: String| logs.borrow_mut().push(Log { level, text }))?,
        )?;
        g.set("__btoa", Function::new(ctx.clone(), |s: String| STANDARD.encode(latin1(&s)))?)?;
        g.set(
            "__atob",
            Function::new(ctx.clone(), |s: String| -> String {
                STANDARD.decode(s.trim()).unwrap_or_default().into_iter().map(char::from).collect()
            })?,
        )?;
        g.set(
            "__random",
            Function::new(ctx.clone(), |n: usize| {
                let mut bytes = vec![0u8; n.min(65536)];
                getrandom::fill(&mut bytes).expect("générateur aléatoire du système");
                bytes
            })?,
        )?;
        g.set(
            "__render",
            Function::new(ctx.clone(), |ctx: rquickjs::Ctx, template: String, vars: String| {
                let vars = serde_json::from_str(&vars).unwrap_or_default();
                Renderer::new([&vars])
                    .text(&template)
                    .map_err(|e| rquickjs::Exception::throw_message(&ctx, &format!("replaceIn : {e}")))
            })?,
        )?;
        let client = client.clone();
        g.set(
            "__send",
            Function::new(ctx.clone(), move |request: String| {
                let sent = serde_json::from_str(&request)
                    .map_err(anyhow::Error::from)
                    .and_then(|r| http::Prepared::from_script(&r))
                    .and_then(|r| client.send(&r));
                match sent {
                    Ok(r) => r.to_script(),
                    Err(e) => json!({ "error": e.to_string() }),
                }
                .to_string()
            })?,
        )?;
        ctx.eval::<(), _>(PRELUDE).catch(&ctx).map_err(|e| anyhow!("{e}"))?;
        ctx.eval::<(), _>(format!("__run(async () => {{\n{script}\n}}); undefined"))
            .catch(&ctx)
            .map_err(|e| anyhow!("{e}"))
    })?;

    loop {
        // Une tâche en échec n'empêche pas les suivantes de s'exécuter.
        context.with(|ctx| while ctx.drain_jobs().is_err() && !expired() {});
        if expired() {
            bail!("script interrompu après {} s", TIMEOUT.as_secs());
        }
        let wait = context.with(|ctx| -> Result<Option<i64>> {
            if ctx.globals().get::<_, Option<String>>("__outcome")?.is_some() {
                return Ok(None);
            }
            Ok(Some(ctx.eval::<f64, _>("__nextTimer()")? as i64))
        })?;
        match wait {
            None => break,
            Some(ms) if ms < 0 => bail!("le script attend une promesse qui ne se termine jamais"),
            Some(ms) => {
                let left = TIMEOUT.saturating_sub(start.elapsed());
                std::thread::sleep(Duration::from_millis(ms as u64).min(left));
                context.with(|ctx| {
                    ctx.eval::<(), _>("__fireTimers()").catch(&ctx).map_err(|e| anyhow!("{e}"))
                })?;
            }
        }
    }
    let outcome: String = context.with(|ctx| ctx.globals().get("__outcome"))?;
    Ok(serde_json::from_str(&outcome)?)
}

fn latin1(s: &str) -> Vec<u8> {
    if s.chars().all(|c| (c as u32) < 256) { s.chars().map(|c| c as u8).collect() } else { s.as_bytes().to_vec() }
}

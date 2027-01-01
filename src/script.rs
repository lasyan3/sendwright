//! Runs scripts in QuickJS: no access to the disk or the system.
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
/// Maximum time for a script, `sendRequest` calls included.
pub const TIMEOUT: Duration = Duration::from_secs(30);
/// What a script prints and sends is kept outside QuickJS, so its memory limit does not cover it.
const MAX_LOGS: usize = 1000;
const MAX_LOGGED: usize = 1024 * 1024;
const MAX_CALLS: usize = 100;
/// Bytes of responses to `sendRequest` kept to recognize their secrets.
const MAX_RECEIVED: usize = 5 * 1024 * 1024;
const MEMORY_LIMIT: usize = 256 * 1024 * 1024;
/// Stack given to the script; the thread reserves twice as much.
const STACK: usize = 8 * 1024 * 1024;

pub struct Log {
    pub level: String,
    pub text: String,
}

/// Headers and body of a response.
pub type Received = (Vec<(String, String)>, Vec<u8>);

/// A request made by `sendRequest`, shown to the user like the ones they send themselves.
pub struct Call {
    pub method: String,
    pub url: String,
    /// `None` if there was no response.
    pub status: Option<u16>,
    pub error: Option<String>,
    pub elapsed: Duration,
    /// What was sent and received, to hide their secrets from the history.
    pub sent: Option<http::Prepared>,
    pub received: Option<Received>,
}

#[derive(Default)]
struct Traces {
    logs: Vec<Log>,
    logged: usize,
    calls: Vec<Call>,
    received: usize,
}

impl Traces {
    fn log(&mut self, level: String, mut text: String) {
        if self.logged > MAX_LOGGED || self.logs.len() > MAX_LOGS {
            return;
        }
        self.logged += text.len();
        if self.logged > MAX_LOGGED || self.logs.len() == MAX_LOGS {
            let mut end = text.len().saturating_sub(self.logged.saturating_sub(MAX_LOGGED));
            while !text.is_char_boundary(end) {
                end -= 1;
            }
            text.truncate(end);
            text += "… [the rest of the console output is dropped]";
            self.logged = MAX_LOGGED + 1;
        }
        self.logs.push(Log { level, text });
    }
}

pub struct Outcome {
    /// State returned by `prelude.js`, or `None` if the script could not finish.
    pub state: Option<Value>,
    pub error: Option<String>,
    pub logs: Vec<Log>,
    pub calls: Vec<Call>,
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

/// Chains the scripts (collection, folders, request) like Insomnia.
pub fn join<'a>(scripts: impl IntoIterator<Item = &'a str>) -> Option<String> {
    let parts: Vec<String> = scripts
        .into_iter()
        .filter(|s| !s.trim().is_empty())
        .map(|s| format!("await (async () => {{\n{s}\n}})();"))
        .collect();
    (!parts.is_empty()).then(|| parts.join("\n"))
}

/// `timeout`: time given to the script, `sendRequest` calls included.
pub fn run(script: &str, state: &Value, client: &http::Client, timeout: Duration) -> Outcome {
    let failed = |e: String| Outcome { state: None, error: Some(e), logs: vec![], calls: vec![] };
    std::thread::scope(|scope| {
        std::thread::Builder::new()
            .stack_size(STACK * 2)
            .spawn_scoped(scope, || run_here(script, state, client, timeout))
            .map_or_else(|e| failed(e.to_string()), |t| t.join().unwrap_or_else(|_| failed("internal error".into())))
    })
}

fn run_here(script: &str, state: &Value, client: &http::Client, timeout: Duration) -> Outcome {
    let traces = Rc::new(RefCell::new(Traces::default()));
    let start = Instant::now();
    // Running out of time shows up in various ways, depending on what was interrupted.
    let result = execute(script, state, client, start, timeout, traces.clone())
        .map_err(|e| if start.elapsed() > timeout { anyhow!("script stopped after {} s", timeout.as_secs()) } else { e });
    let Traces { logs, calls, .. } = traces.take();
    match result {
        Ok(state) => Outcome { error: state["error"].as_str().map(str::to_owned), state: Some(state), logs, calls },
        Err(e) => Outcome { state: None, error: Some(e.to_string()), logs, calls },
    }
}

/// Sends a request of `sendRequest` in the time the script has left, and records it.
fn call(request: &str, client: &http::Client, left: Duration, traces: &RefCell<Traces>) -> Value {
    let failed = |e: String| json!({ "error": e });
    if traces.borrow().calls.len() >= MAX_CALLS {
        return failed(format!("a script cannot send more than {MAX_CALLS} requests"));
    }
    let prepared = serde_json::from_str(request).map_err(anyhow::Error::from).and_then(|r| http::Prepared::from_script(&r));
    let start = Instant::now();
    let mut call = Call {
        method: String::new(), url: String::new(), status: None, error: None, elapsed: Duration::ZERO, sent: None, received: None,
    };
    let result = prepared.and_then(|p| {
        (call.method, call.url) = (p.method.clone(), p.url.clone());
        call.sent = Some(p.remembered());
        if left.is_zero() {
            bail!("the script has no time left");
        }
        client.send_within(&p, left)
    });
    call.elapsed = start.elapsed();
    let out = match result {
        Ok(r) => {
            call.status = Some(r.status);
            let mut traces = traces.borrow_mut();
            let kept = if traces.received + r.body.len() <= MAX_RECEIVED { r.body.clone() } else { vec![] };
            traces.received += kept.len();
            call.received = Some((r.headers.clone(), kept));
            r.to_script()
        }
        Err(e) => {
            call.error = Some(e.to_string());
            failed(e.to_string())
        }
    };
    traces.borrow_mut().calls.push(call);
    out
}

fn execute(
    script: &str,
    state: &Value,
    client: &http::Client,
    start: Instant,
    timeout: Duration,
    traces: Rc<RefCell<Traces>>,
) -> Result<Value> {
    let expired = move || start.elapsed() > timeout;
    let runtime = Runtime::new()?;
    runtime.set_memory_limit(MEMORY_LIMIT);
    runtime.set_max_stack_size(STACK);
    runtime.set_interrupt_handler(Some(Box::new(expired)));
    let context = Context::full(&runtime)?;

    context.with(|ctx| -> Result<()> {
        let g = ctx.globals();
        g.set("__state", state.to_string())?;
        g.set("__lib", Function::new(ctx.clone(), library)?)?;
        let logged = traces.clone();
        g.set(
            "__log",
            Function::new(ctx.clone(), move |level: String, text: String| logged.borrow_mut().log(level, text))?,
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
                getrandom::fill(&mut bytes).expect("system random generator");
                bytes
            })?,
        )?;
        g.set(
            "__render",
            Function::new(ctx.clone(), |ctx: rquickjs::Ctx, template: String, vars: String| {
                let vars = serde_json::from_str(&vars).unwrap_or_default();
                Renderer::new([&vars])
                    .text(&template)
                    .map_err(|e| rquickjs::Exception::throw_message(&ctx, &format!("replaceIn: {e}")))
            })?,
        )?;
        let client = client.clone();
        g.set(
            "__send",
            Function::new(ctx.clone(), move |request: String| {
                call(&request, &client, timeout.saturating_sub(start.elapsed()), &traces).to_string()
            })?,
        )?;
        ctx.eval::<(), _>(PRELUDE).catch(&ctx).map_err(|e| anyhow!("{e}"))?;
        ctx.eval::<(), _>(format!("__run(async () => {{\n{script}\n}}); undefined"))
            .catch(&ctx)
            .map_err(|e| anyhow!("{e}"))
    })?;

    loop {
        // A failing job does not prevent the next ones from running.
        context.with(|ctx| while ctx.drain_jobs().is_err() && !expired() {});
        if expired() {
            bail!("script stopped after {} s", timeout.as_secs());
        }
        let wait = context.with(|ctx| -> Result<Option<i64>> {
            if ctx.globals().get::<_, Option<String>>("__outcome")?.is_some() {
                return Ok(None);
            }
            Ok(Some(ctx.eval::<f64, _>("__nextTimer()")? as i64))
        })?;
        match wait {
            None => break,
            Some(ms) if ms < 0 => bail!("the script awaits a promise that never settles"),
            Some(ms) => {
                let left = timeout.saturating_sub(start.elapsed());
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

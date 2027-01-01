//! Send history: one folder per request and one file per run.
//! The first line of the file is a JSON summary, the rest is the response body.
use crate::{
    http::Response,
    pipeline::{Outcome, Test},
    redact::Redactor,
    script::{Call, Log},
};
use anyhow::{Context, Result};
use serde_json::{Value, json};
use std::{
    fs::{self, File},
    io::{BufRead, BufReader, ErrorKind, Read, Write},
    path::{Path, PathBuf},
    time::Duration,
};

/// Which runs of a request are kept.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Retention {
    /// Number of runs.
    pub runs: usize,
    /// Older runs are deleted; `None`: no limit.
    pub max_age: Option<Duration>,
}

impl Default for Retention {
    fn default() -> Self {
        Self { runs: 20, max_age: None }
    }
}

/// Beyond this, only the start of the body is kept.
const MAX_BODY: usize = 5 * 1024 * 1024;

/// Summary of a run.
#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    /// When it was sent, in milliseconds; identifies the run.
    pub at: u64,
    pub method: String,
    pub url: String,
    pub env: String,
    /// `None` if it failed before the response.
    pub status: Option<u16>,
    pub elapsed: Duration,
    /// Size of the received body, even if only part of it is kept.
    pub size: usize,
    pub error: Option<String>,
}

/// History of a request.
#[derive(Clone)]
pub struct History {
    folder: PathBuf,
}

/// FNV-1a: unlike Rust's hashing, the result does not change between versions.
fn hash(text: &str) -> u64 {
    text.bytes().fold(0xcbf2_9ce4_8422_2325, |h, b| (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3))
}

fn list(v: &Value) -> impl Iterator<Item = &Value> {
    v.as_array().into_iter().flatten()
}

fn text(v: &Value) -> String {
    v.as_str().unwrap_or_default().to_owned()
}

impl History {
    /// `collection`: path of its file. Two copies of a collection have requests with the same identifiers.
    pub fn new(root: &Path, collection: &str, request: &str) -> Self {
        Self { folder: root.join(format!("{:016x}", hash(collection))).join(format!("{:016x}", hash(request))) }
    }

    /// Applies the retention to every request, including those of collections no longer open.
    pub fn prune_all(root: &Path, retention: Retention, now: u64) -> Result<()> {
        let folders = |path: &Path| fs::read_dir(path).into_iter().flatten().flatten().map(|f| f.path()).filter(|p| p.is_dir());
        for collection in folders(root) {
            for folder in folders(&collection) {
                let history = Self { folder };
                history.prune(retention, now)?;
                // Fails, as wanted, if the folder still has runs.
                let _ = fs::remove_dir(&history.folder);
            }
            let _ = fs::remove_dir(&collection);
        }
        Ok(())
    }

    /// Deletes the history of every request.
    pub fn delete_all(root: &Path) -> Result<()> {
        remove_folder(root)
    }

    /// Deletes the runs that the retention does not keep. `now`: in milliseconds.
    pub fn prune(&self, retention: Retention, now: u64) -> Result<()> {
        let oldest = retention.max_age.map_or(0, |age| now.saturating_sub(age.as_millis() as u64));
        for (rank, at) in self.dates().into_iter().enumerate() {
            if rank >= retention.runs || at < oldest {
                fs::remove_file(self.file(at)).context("clearing the history")?;
            }
        }
        Ok(())
    }

    /// Clears the history of every request of a collection.
    pub fn clear_collection(root: &Path, collection: &str) -> Result<()> {
        remove_folder(&root.join(format!("{:016x}", hash(collection))))
    }

    fn file(&self, at: u64) -> PathBuf {
        self.folder.join(format!("{at}.run"))
    }

    /// Times of the kept runs, newest first.
    fn dates(&self) -> Vec<u64> {
        let files = fs::read_dir(&self.folder).into_iter().flatten().flatten();
        let mut dates: Vec<u64> =
            files.filter_map(|f| f.file_name().to_str()?.strip_suffix(".run")?.parse().ok()).collect();
        dates.sort_unstable_by(|a, b| b.cmp(a));
        dates
    }

    fn open(&self, at: u64) -> Result<(Value, BufReader<File>)> {
        let mut reader = BufReader::new(File::open(self.file(at)).context("reading the history")?);
        let mut line = String::new();
        reader.read_line(&mut line)?;
        Ok((serde_json::from_str(&line).context("unreadable history")?, reader))
    }

    /// Summaries, newest first. An unreadable file is skipped.
    pub fn entries(&self) -> Vec<Entry> {
        self.dates().into_iter().filter_map(|at| Some(entry(at, &self.open(at).ok()?.0))).collect()
    }

    /// Keeps a run, without its secrets, and forgets the oldest ones. Returns its time, shifted if already taken.
    /// `masked`: headers, parameters and fields to hide besides the usual ones.
    pub fn record(&self, at: u64, method: &str, env: &str, outcome: &Outcome, retention: Retention, masked: &[String]) -> Result<u64> {
        let response = outcome.response.as_ref();
        let body = response.map_or(&[][..], |r| &r.body);
        let mut redact = Redactor::new(masked.iter().chain(&outcome.key_names));
        let called = outcome.calls.iter().filter_map(|c| c.sent.as_ref());
        outcome.sent.iter().chain(called).for_each(|sent| redact.request(sent));
        for (headers, body) in outcome.calls.iter().filter_map(|c| c.received.as_ref()) {
            redact.response(headers, body);
        }
        if let Some(r) = response {
            redact.response(&r.headers, &r.body);
        }
        let hide = |text: &Option<String>| text.as_deref().map(|t| redact.text(t));
        let tests: Vec<_> = outcome.tests.iter().map(|t| json!([redact.text(&t.name), t.status, hide(&t.error)])).collect();
        let logs: Vec<_> = outcome.logs.iter().map(|l| json!([l.level, redact.text(&l.text)])).collect();
        let calls: Vec<_> = outcome
            .calls
            .iter()
            .map(|c| json!([c.method, redact.url(&c.url), c.status, hide(&c.error), c.elapsed.as_millis() as u64]))
            .collect();
        let summary = json!({
            "method": method, "url": redact.url(&outcome.url), "env": env, "error": hide(&outcome.error), "tests": tests,
            "logs": logs, "size": body.len(), "calls": calls, "scriptsSkipped": outcome.scripts_skipped,
            "response": response.map(|r| json!({
                "status": r.status, "reason": r.reason, "elapsed": r.elapsed.as_millis() as u64,
                "headers": r.headers.iter().map(|(k, v)| (k, redact.header(k, v))).collect::<Vec<_>>(),
            })),
        });
        create_private_folder(&self.folder).with_context(|| format!("creating {}", self.folder.display()))?;
        // Always after the previous ones, even if the clock went back: otherwise it would be forgotten in their place.
        let at = self.dates().first().map_or(at, |last| at.max(last + 1));
        let mut file = create_private_file(&self.file(at)).context("writing the history")?;
        // `to_string` escapes line breaks: the summary fits on one line.
        file.write_all(format!("{summary}\n").as_bytes())?;
        file.write_all(&redact.bytes(body, MAX_BODY))?;
        self.prune(retention, at)?;
        Ok(at)
    }

    /// Reads a run back with its response.
    pub fn read(&self, at: u64) -> Result<(Entry, Outcome)> {
        let (v, mut reader) = self.open(at)?;
        let entry = entry(at, &v);
        let r = &v["response"];
        let response = if r.is_object() {
            let mut body = vec![];
            reader.read_to_end(&mut body)?;
            Some(Response {
                status: entry.status.unwrap_or_default(),
                reason: text(&r["reason"]),
                headers: list(&r["headers"]).map(|h| (text(&h[0]), text(&h[1]))).collect(),
                body,
                elapsed: entry.elapsed,
            })
        } else {
            None
        };
        let outcome = Outcome {
            url: entry.url.clone(),
            response,
            error: entry.error.clone(),
            tests: list(&v["tests"])
                .map(|t| Test { name: text(&t[0]), status: text(&t[1]), error: t[2].as_str().map(str::to_owned) })
                .collect(),
            logs: list(&v["logs"]).map(|l| Log { level: text(&l[0]), text: text(&l[1]) }).collect(),
            calls: list(&v["calls"])
                .map(|c| Call {
                    method: text(&c[0]),
                    url: text(&c[1]),
                    status: c[2].as_u64().map(|s| s as u16),
                    error: c[3].as_str().map(str::to_owned),
                    elapsed: Duration::from_millis(c[4].as_u64().unwrap_or(0)),
                    sent: None,
                    received: None,
                })
                .collect(),
            scripts_skipped: v["scriptsSkipped"] == true,
            ..Default::default()
        };
        Ok((entry, outcome))
    }

    /// Hands the runs over to a request that has none.
    pub fn move_to(&self, other: &History) -> Result<()> {
        if self.folder == other.folder || !self.folder.exists() {
            return Ok(());
        }
        if let Some(parent) = other.folder.parent() {
            fs::create_dir_all(parent).with_context(|| format!("creating {}", parent.display()))?;
        }
        fs::rename(&self.folder, &other.folder).context("moving the history")
    }

    pub fn clear(&self) -> Result<()> {
        remove_folder(&self.folder)
    }
}

fn entry(at: u64, v: &Value) -> Entry {
    let r = &v["response"];
    Entry {
        at,
        method: text(&v["method"]),
        url: text(&v["url"]),
        env: text(&v["env"]),
        status: r["status"].as_u64().map(|s| s as u16),
        elapsed: Duration::from_millis(r["elapsed"].as_u64().unwrap_or(0)),
        size: v["size"].as_u64().unwrap_or(0) as usize,
        error: v["error"].as_str().map(str::to_owned),
    }
}

/// Only readable by the user. On Windows, the profile folder already is.
fn create_private_folder(folder: &Path) -> std::io::Result<()> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(folder)
}

fn create_private_file(path: &Path) -> std::io::Result<File> {
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options.open(path)
}

fn remove_folder(folder: &Path) -> Result<()> {
    match fs::remove_dir_all(folder) {
        Err(e) if e.kind() != ErrorKind::NotFound => Err(e).context("clearing the history"),
        _ => Ok(()),
    }
}

//! Historique des envois : un dossier par requête et un fichier par envoi.
//! La première ligne du fichier est un résumé JSON, la suite est le corps de la réponse.
use crate::{
    http::Response,
    pipeline::{Outcome, Test},
    script::Log,
};
use anyhow::{Context, Result};
use serde_json::{Value, json};
use std::{
    fs::{self, File},
    io::{BufRead, BufReader, ErrorKind, Read, Write},
    path::{Path, PathBuf},
    time::Duration,
};

/// Envois conservés pour chaque requête.
pub const KEPT: usize = 20;
/// Au-delà, seul le début du corps est conservé.
const MAX_BODY: usize = 5 * 1024 * 1024;

/// Résumé d'un envoi.
#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    /// Date de l'envoi en millisecondes ; identifie l'envoi.
    pub at: u64,
    pub method: String,
    pub url: String,
    pub env: String,
    /// `None` si l'envoi a échoué avant la réponse.
    pub status: Option<u16>,
    pub elapsed: Duration,
    /// Taille du corps reçu, même s'il n'est conservé qu'en partie.
    pub size: usize,
    pub error: Option<String>,
}

/// Historique d'une requête.
#[derive(Clone)]
pub struct History {
    folder: PathBuf,
}

/// FNV-1a : contrairement au hachage de Rust, le résultat ne change pas d'une version à l'autre.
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
    /// `collection` : chemin de son fichier. Deux copies d'une collection ont des requêtes de même identifiant.
    pub fn new(root: &Path, collection: &str, request: &str) -> Self {
        Self { folder: root.join(format!("{:016x}", hash(collection))).join(format!("{:016x}", hash(request))) }
    }

    /// Efface l'historique de toutes les requêtes d'une collection.
    pub fn clear_collection(root: &Path, collection: &str) -> Result<()> {
        remove_folder(&root.join(format!("{:016x}", hash(collection))))
    }

    fn file(&self, at: u64) -> PathBuf {
        self.folder.join(format!("{at}.run"))
    }

    /// Dates des envois conservés, du plus récent au plus ancien.
    fn dates(&self) -> Vec<u64> {
        let files = fs::read_dir(&self.folder).into_iter().flatten().flatten();
        let mut dates: Vec<u64> =
            files.filter_map(|f| f.file_name().to_str()?.strip_suffix(".run")?.parse().ok()).collect();
        dates.sort_unstable_by(|a, b| b.cmp(a));
        dates
    }

    fn open(&self, at: u64) -> Result<(Value, BufReader<File>)> {
        let mut reader = BufReader::new(File::open(self.file(at)).context("lecture de l'historique")?);
        let mut line = String::new();
        reader.read_line(&mut line)?;
        Ok((serde_json::from_str(&line).context("historique illisible")?, reader))
    }

    /// Résumés, du plus récent au plus ancien. Un fichier illisible est ignoré.
    pub fn entries(&self) -> Vec<Entry> {
        self.dates().into_iter().filter_map(|at| Some(entry(at, &self.open(at).ok()?.0))).collect()
    }

    /// Conserve un envoi et oublie les plus anciens. Renvoie sa date, décalée si elle était déjà prise.
    pub fn record(&self, at: u64, method: &str, env: &str, outcome: &Outcome) -> Result<u64> {
        let response = outcome.response.as_ref();
        let body = response.map_or(&[][..], |r| &r.body);
        let tests: Vec<_> = outcome.tests.iter().map(|t| json!([t.name, t.status, t.error])).collect();
        let logs: Vec<_> = outcome.logs.iter().map(|l| json!([l.level, l.text])).collect();
        let summary = json!({
            "method": method, "url": outcome.url, "env": env, "error": outcome.error, "tests": tests, "logs": logs,
            "size": body.len(),
            "response": response.map(|r| json!({
                "status": r.status, "reason": r.reason, "headers": r.headers, "elapsed": r.elapsed.as_millis() as u64,
            })),
        });
        fs::create_dir_all(&self.folder).with_context(|| format!("création de {}", self.folder.display()))?;
        // Toujours après les précédents, même si l'horloge a reculé : sinon il serait oublié à leur place.
        let at = self.dates().first().map_or(at, |last| at.max(last + 1));
        let mut file = File::create_new(self.file(at)).context("écriture de l'historique")?;
        // `to_string` échappe les sauts de ligne : le résumé tient sur une ligne.
        file.write_all(format!("{summary}\n").as_bytes())?;
        file.write_all(&body[..body.len().min(MAX_BODY)])?;
        for old in self.dates().into_iter().skip(KEPT) {
            fs::remove_file(self.file(old))?;
        }
        Ok(at)
    }

    /// Relit un envoi avec sa réponse.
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
            ..Default::default()
        };
        Ok((entry, outcome))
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

fn remove_folder(folder: &Path) -> Result<()> {
    match fs::remove_dir_all(folder) {
        Err(e) if e.kind() != ErrorKind::NotFound => Err(e).context("effacement de l'historique"),
        _ => Ok(()),
    }
}

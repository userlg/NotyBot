//! NotyBot: vigila varias carpetas y avisa por Telegram de los archivos
//! nuevos, solo dentro de un horario configurable.

mod screen;

use chrono::{DateTime, Datelike, FixedOffset, NaiveTime, Utc, Weekday};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::{env, fs, thread, time::Duration};

const MAX_MESSAGE_CHARS: usize = 3800; // Telegram admite 4096
const MAX_LOG_BYTES: u64 = 1_000_000;

static LOG_FILE: OnceLock<PathBuf> = OnceLock::new();

// ---------- configuración ----------

#[derive(Deserialize)]
struct Config {
    telegram: TelegramCfg,
    #[serde(default)]
    general: General,
    #[serde(default)]
    screen: ScreenCfg,
    schedule: ScheduleCfg,
    watch: Vec<WatchCfg>,
}

/// Comando /screen del bot.
#[derive(Deserialize)]
struct ScreenCfg {
    #[serde(default = "yes")]
    enabled: bool,
}

impl Default for ScreenCfg {
    fn default() -> Self {
        Self { enabled: true }
    }
}

#[derive(Deserialize)]
struct TelegramCfg {
    #[serde(default)]
    token: String,
    chat_id: i64,
    #[serde(default = "default_api")]
    api_base: String,
}

#[derive(Deserialize)]
struct General {
    #[serde(default = "thirty")]
    poll_seconds: u64,
    #[serde(default = "default_log")]
    log_file: String,
}

impl Default for General {
    fn default() -> Self {
        Self { poll_seconds: thirty(), log_file: default_log() }
    }
}

#[derive(Deserialize)]
struct WatchCfg {
    folder: String,
    #[serde(default = "yes")]
    recursive: bool,
    /// Carpetas a ignorar: nombre ("Temp"), ruta relativa a `folder`
    /// ("Archivo\\Viejo") o ruta completa.
    #[serde(default)]
    exclude: Vec<String>,
}

#[derive(Deserialize)]
struct ScheduleCfg {
    timezone_offset: String,
    start: String,
    end: String,
    days: Vec<String>,
    #[serde(default = "yes")]
    queue_outside_hours: bool,
}

fn yes() -> bool {
    true
}
fn thirty() -> u64 {
    30
}
fn default_log() -> String {
    "notybot.log".into()
}
fn default_api() -> String {
    "https://api.telegram.org".into()
}

/// Horario ya interpretado.
struct Schedule {
    offset: FixedOffset,
    start: NaiveTime,
    end: NaiveTime,
    days: Vec<Weekday>,
}

impl Schedule {
    fn parse(c: &ScheduleCfg) -> Result<Self, String> {
        let offset = parse_offset(&c.timezone_offset)?;
        let start = NaiveTime::parse_from_str(&c.start, "%H:%M")
            .map_err(|e| format!("schedule.start inválido: {e}"))?;
        let end = NaiveTime::parse_from_str(&c.end, "%H:%M")
            .map_err(|e| format!("schedule.end inválido: {e}"))?;
        let days = c
            .days
            .iter()
            .map(|d| {
                d.parse::<Weekday>()
                    .map_err(|_| format!("día inválido: {d} (usa mon, tue, wed...)"))
            })
            .collect::<Result<Vec<_>, _>>()?;
        Ok(Self { offset, start, end, days })
    }

    fn is_open(&self, now: DateTime<Utc>) -> bool {
        let l = now.with_timezone(&self.offset);
        let t = l.time();
        self.days.contains(&l.weekday()) && t >= self.start && t < self.end
    }
}

fn parse_offset(s: &str) -> Result<FixedOffset, String> {
    let bad = || format!("timezone_offset inválido: {s} (ejemplo: \"-04:00\")");
    let (sign, rest) = match s.chars().next() {
        Some('-') => (-1, &s[1..]),
        Some('+') => (1, &s[1..]),
        _ => return Err(bad()),
    };
    let (h, m) = rest.split_once(':').ok_or_else(bad)?;
    let secs = h.parse::<i32>().map_err(|_| bad())? * 3600
        + m.parse::<i32>().map_err(|_| bad())? * 60;
    FixedOffset::east_opt(sign * secs).ok_or_else(bad)
}

// ---------- carpetas vigiladas ----------

struct Watcher {
    root: PathBuf,
    key: String,
    recursive: bool,
    exclude: Vec<String>,
    /// Archivos vistos una vez; se confirman si su tamaño no cambia.
    candidates: BTreeMap<String, u64>,
    unreachable: bool,
}

impl Watcher {
    fn new(c: &WatchCfg) -> Self {
        Self {
            root: PathBuf::from(&c.folder),
            key: norm(&c.folder),
            recursive: c.recursive,
            exclude: c.exclude.iter().map(|e| norm(e)).filter(|e| !e.is_empty()).collect(),
            candidates: BTreeMap::new(),
            unreachable: false,
        }
    }

    fn is_excluded(&self, dir: &Path) -> bool {
        let full = norm(&dir.to_string_lossy());
        let rel = dir
            .strip_prefix(&self.root)
            .map(|p| norm(&p.to_string_lossy()))
            .unwrap_or_default();
        let name = dir.file_name().map(|n| norm(&n.to_string_lossy())).unwrap_or_default();
        self.exclude
            .iter()
            .any(|e| *e == full || *e == rel || (!e.contains('\\') && *e == name))
    }

    fn scan(&self, dir: &Path, out: &mut BTreeMap<String, u64>) {
        let Ok(rd) = fs::read_dir(dir) else { return };
        for entry in rd.flatten() {
            let path = entry.path();
            let Ok(meta) = entry.metadata() else { continue };
            if meta.is_dir() {
                if self.recursive && !self.is_excluded(&path) {
                    self.scan(&path, out);
                }
            } else if !is_temp(&entry.file_name().to_string_lossy()) {
                out.insert(path.to_string_lossy().into_owned(), meta.len());
            }
        }
    }
}

/// Minúsculas, separador `\` y sin barras en los extremos.
fn norm(s: &str) -> String {
    s.replace('/', "\\").trim_matches('\\').to_lowercase()
}

fn is_temp(name: &str) -> bool {
    let n = name.to_lowercase();
    n.starts_with("~$")
        || n.starts_with('.')
        || n == "thumbs.db"
        || n == "desktop.ini"
        || [".tmp", ".part", ".crdownload", ".download"]
            .iter()
            .any(|e| n.ends_with(e))
}

// ---------- estado persistente ----------

#[derive(Serialize, Deserialize, Clone)]
struct Item {
    path: String,
    size: u64,
    seen_at: String, // RFC 3339 en UTC
}

#[derive(Serialize, Deserialize, Default)]
struct State {
    known: BTreeSet<String>,
    pending: Vec<Item>,
    /// Carpetas raíz que ya tienen su base inicial.
    #[serde(default)]
    roots: BTreeSet<String>,
}

fn load_state(path: &Path) -> State {
    fs::read_to_string(path)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

fn save_state(path: &Path, st: &State) {
    match serde_json::to_string(st) {
        Ok(s) => {
            // Escritura atómica: temporal + renombrar.
            let tmp = path.with_extension("json.tmp");
            if fs::write(&tmp, s).is_ok() {
                if let Err(e) = fs::rename(&tmp, path) {
                    log(&format!("no se pudo guardar el estado: {e}"));
                }
            }
        }
        Err(e) => log(&format!("no se pudo serializar el estado: {e}")),
    }
}

// ---------- utilidades ----------

fn log(msg: &str) {
    let line = format!("[{}] {msg}", Utc::now().format("%Y-%m-%d %H:%M:%S UTC"));
    let _ = writeln!(std::io::stdout(), "{line}");
    if let Some(p) = LOG_FILE.get() {
        if fs::metadata(p).map(|m| m.len() > MAX_LOG_BYTES).unwrap_or(false) {
            let old = p.with_extension("log.old");
            let _ = fs::remove_file(&old);
            let _ = fs::rename(p, old);
        }
        if let Ok(mut f) = fs::OpenOptions::new().create(true).append(true).open(p) {
            let _ = writeln!(f, "{line}");
        }
    }
}

fn human_size(b: u64) -> String {
    const U: [&str; 4] = ["B", "KB", "MB", "GB"];
    let mut v = b as f64;
    let mut i = 0;
    while v >= 1024.0 && i < U.len() - 1 {
        v /= 1024.0;
        i += 1;
    }
    if i == 0 {
        format!("{b} B")
    } else {
        format!("{v:.1} {}", U[i])
    }
}

/// Ruta legible: relativa a su carpeta vigilada; con varias carpetas se
/// antepone el nombre de la carpeta vigilada.
fn display_name(p: &str, watchers: &[Watcher]) -> String {
    let path = Path::new(p);
    for w in watchers {
        if let Ok(rel) = path.strip_prefix(&w.root) {
            let rel = rel.to_string_lossy();
            if watchers.len() > 1 {
                let base = w
                    .root
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default();
                return format!("{base}\\{rel}");
            }
            return rel.into_owned();
        }
    }
    p.to_string()
}

fn build_message(items: &[Item], watchers: &[Watcher], sch: &Schedule) -> String {
    let mut s = if items.len() == 1 {
        "📁 Archivo nuevo:\n".to_string()
    } else {
        format!("📁 {} archivos nuevos:\n", items.len())
    };
    for (i, it) in items.iter().enumerate() {
        let when = DateTime::parse_from_rfc3339(&it.seen_at)
            .map(|d| d.with_timezone(&sch.offset).format("%d/%m %H:%M").to_string())
            .unwrap_or_default();
        let line = format!(
            "• {} ({}) — {when}\n",
            display_name(&it.path, watchers),
            human_size(it.size)
        );
        if s.chars().count() + line.chars().count() > MAX_MESSAGE_CHARS {
            s.push_str(&format!("… y {} más\n", items.len() - i));
            break;
        }
        s.push_str(&line);
    }
    s
}

fn send_telegram(api: &str, token: &str, chat_id: i64, text: &str) -> Result<(), String> {
    let url = format!("{}/bot{token}/sendMessage", api.trim_end_matches('/'));
    ureq::post(&url)
        .timeout(Duration::from_secs(20))
        .send_form(&[("chat_id", &chat_id.to_string()), ("text", text)])
        .map(|_| ())
        // El error de ureq incluye la URL, que contiene el token: se oculta.
        .map_err(|e| e.to_string().replace(token, "***"))
}

/// Solo una instancia a la vez: el archivo se abre en exclusiva y el sistema
/// lo libera solo si el proceso muere.
#[cfg(windows)]
fn acquire_lock(path: &Path) -> Result<fs::File, String> {
    use std::os::windows::fs::OpenOptionsExt;
    fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .share_mode(0)
        .open(path)
        .map_err(|_| "ya hay otra instancia de NotyBot en ejecución".to_string())
}

#[cfg(not(windows))]
fn acquire_lock(path: &Path) -> Result<fs::File, String> {
    fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .open(path)
        .map_err(|e| e.to_string())
}

// ---------- principal ----------

fn run() -> Result<(), String> {
    let args: Vec<String> = env::args().skip(1).collect();
    let test = args.iter().any(|a| a == "--test");
    let cfg_path = PathBuf::from(
        args.iter()
            .find(|a| !a.starts_with("--"))
            .map(String::as_str)
            .unwrap_or("config.toml"),
    );
    let dir = cfg_path
        .parent()
        .map(Path::to_path_buf)
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| PathBuf::from("."));

    let cfg: Config = toml::from_str(
        &fs::read_to_string(&cfg_path)
            .map_err(|e| format!("no se pudo leer {}: {e}", cfg_path.display()))?,
    )
    .map_err(|e| format!("config inválida: {e}"))?;
    let _ = LOG_FILE.set(dir.join(&cfg.general.log_file));

    let token = env::var("TELEGRAM_TOKEN")
        .ok()
        .filter(|t| !t.is_empty())
        .unwrap_or_else(|| cfg.telegram.token.clone());
    if token.is_empty() {
        return Err("falta el token: usa TELEGRAM_TOKEN o telegram.token".into());
    }
    let (api, chat_id) = (cfg.telegram.api_base.as_str(), cfg.telegram.chat_id);

    if test {
        send_telegram(api, &token, chat_id, "✅ NotyBot conectado")?;
        log("mensaje de prueba enviado");
        return Ok(());
    }

    if cfg.watch.is_empty() {
        return Err("no hay ninguna carpeta en [[watch]]".into());
    }
    let sch = Schedule::parse(&cfg.schedule)?;
    let mut watchers: Vec<Watcher> = cfg.watch.iter().map(Watcher::new).collect();

    let _lock = acquire_lock(&dir.join("notybot.lock"))?;
    let state_path = dir.join("state.json");
    let mut state = load_state(&state_path);
    let poll = Duration::from_secs(cfg.general.poll_seconds.max(1));

    if cfg.screen.enabled {
        let roots: Vec<String> = watchers.iter().map(|w| w.key.clone()).collect();
        let (api, token) = (api.to_string(), token.clone());
        thread::spawn(move || screen::run(api, token, chat_id, roots));
    }

    log(&format!("iniciado, vigilando {} carpeta(s)", watchers.len()));
    for w in &watchers {
        log(&format!(
            "  {} (excluidas: {})",
            w.root.display(),
            if w.exclude.is_empty() { "ninguna".into() } else { w.exclude.join(", ") }
        ));
    }

    loop {
        let now = Utc::now();
        let open = sch.is_open(now);
        let mut dirty = false;

        for w in watchers.iter_mut() {
            // Carpeta de red caída: no se escanea, para no tomar una lectura
            // vacía como base ni perder candidatos.
            if !w.root.is_dir() {
                if !w.unreachable {
                    log(&format!("carpeta no accesible, se reintenta: {}", w.root.display()));
                    w.unreachable = true;
                }
                continue;
            }
            if w.unreachable {
                log(&format!("carpeta accesible de nuevo: {}", w.root.display()));
                w.unreachable = false;
            }

            let mut current = BTreeMap::new();
            w.scan(&w.root, &mut current);

            // Carpeta nueva en la config: lo que ya existe no se avisa.
            if !state.roots.contains(&w.key) {
                state.known.extend(current.keys().cloned());
                state.roots.insert(w.key.clone());
                dirty = true;
                log(&format!(
                    "base inicial de {}: {} archivos existentes",
                    w.root.display(),
                    current.len()
                ));
                continue;
            }

            for (p, &size) in &current {
                if state.known.contains(p) {
                    continue;
                }
                // Se confirma cuando el tamaño no cambia entre dos revisiones
                // (evita avisar a mitad de una copia).
                if w.candidates.get(p) == Some(&size) {
                    w.candidates.remove(p);
                    state.known.insert(p.clone());
                    if open || cfg.schedule.queue_outside_hours {
                        state.pending.push(Item {
                            path: p.clone(),
                            size,
                            seen_at: now.to_rfc3339(),
                        });
                    }
                    dirty = true;
                } else {
                    w.candidates.insert(p.clone(), size);
                }
            }
            w.candidates.retain(|p, _| current.contains_key(p));
        }

        if open && !state.pending.is_empty() {
            let msg = build_message(&state.pending, &watchers, &sch);
            match send_telegram(api, &token, chat_id, &msg) {
                Ok(()) => {
                    log(&format!("aviso enviado ({} archivos)", state.pending.len()));
                    state.pending.clear();
                    dirty = true;
                }
                Err(e) => log(&format!("fallo al enviar, se reintenta: {e}")),
            }
        }

        if dirty {
            save_state(&state_path, &state);
        }
        thread::sleep(poll);
    }
}

fn main() {
    if let Err(e) = run() {
        // Si falló antes de leer la config, el log va al directorio actual.
        let _ = LOG_FILE.set(PathBuf::from("notybot.log"));
        log(&format!("error: {e}"));
        eprintln!("error: {e}");
        std::process::exit(1);
    }
}

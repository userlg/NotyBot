//! NotyBot: vigila varias carpetas y avisa por Telegram de los archivos
//! nuevos, solo dentro de un horario configurable.

mod banner;
mod screen;
#[cfg(test)]
mod testserver;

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
    #[serde(default)]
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
    /// false = avisar solo de carpetas nuevas; los archivos sueltos se ignoran.
    #[serde(default = "yes")]
    files: bool,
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
        let start =
            NaiveTime::parse_from_str(&c.start, "%H:%M").map_err(|e| format!("schedule.start inválido: {e}"))?;
        let end = NaiveTime::parse_from_str(&c.end, "%H:%M").map_err(|e| format!("schedule.end inválido: {e}"))?;
        let days = c
            .days
            .iter()
            .map(|d| d.parse::<Weekday>().map_err(|_| format!("día inválido: {d} (usa mon, tue, wed...)")))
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
    let secs = h.parse::<i32>().map_err(|_| bad())? * 3600 + m.parse::<i32>().map_err(|_| bad())? * 60;
    FixedOffset::east_opt(sign * secs).ok_or_else(bad)
}

// ---------- carpetas vigiladas ----------

struct Watcher {
    root: PathBuf,
    key: String,
    recursive: bool,
    notify_files: bool,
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
            notify_files: c.files,
            exclude: c.exclude.iter().map(|e| norm(e)).filter(|e| !e.is_empty()).collect(),
            candidates: BTreeMap::new(),
            unreachable: false,
        }
    }

    fn is_excluded(&self, dir: &Path) -> bool {
        let full = norm(&dir.to_string_lossy());
        let rel = dir.strip_prefix(&self.root).map(|p| norm(&p.to_string_lossy())).unwrap_or_default();
        let name = dir.file_name().map(|n| norm(&n.to_string_lossy())).unwrap_or_default();
        self.exclude.iter().any(|e| *e == full || *e == rel || (!e.contains('\\') && *e == name))
    }

    /// Recorre todo (menos las carpetas excluidas): hace falta para contar el
    /// contenido de una carpeta nueva aunque `recursive` sea falso.
    fn scan(&self, dir: &Path, out: &mut Snapshot) {
        let Ok(rd) = fs::read_dir(dir) else { return };
        for entry in rd.flatten() {
            let path = entry.path();
            let Ok(meta) = entry.metadata() else { continue };
            if meta.is_dir() {
                if !self.is_excluded(&path) {
                    out.dirs.insert(path.to_string_lossy().into_owned());
                    self.scan(&path, out);
                }
            } else if !is_temp(&entry.file_name().to_string_lossy()) && !self.is_excluded(&path) {
                out.files.insert(path.to_string_lossy().into_owned(), meta.len());
            }
        }
    }

    /// Con `recursive = false` solo cuentan los hijos directos de la raíz.
    fn reportable(&self, p: &str) -> bool {
        self.recursive || Path::new(p).parent() == Some(self.root.as_path())
    }
}

/// Lo que hay ahora mismo en una carpeta vigilada.
#[derive(Default)]
struct Snapshot {
    files: BTreeMap<String, u64>,
    dirs: BTreeSet<String>,
}

/// Archivos de `files` que cuelgan de `dir`, como (cantidad, bytes).
fn folder_totals(files: &BTreeMap<String, u64>, dir: &str) -> (u64, u64) {
    let prefix = format!("{dir}\\");
    files
        .range(prefix.clone()..)
        .take_while(|(p, _)| p.starts_with(&prefix))
        .fold((0, 0), |(n, b), (_, &s)| (n + 1, b + s))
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
        || [".tmp", ".part", ".crdownload", ".download"].iter().any(|e| n.ends_with(e))
}

// ---------- estado persistente ----------

#[derive(Serialize, Deserialize, Clone)]
struct Item {
    path: String,
    /// Bytes: del archivo, o el total de la carpeta.
    size: u64,
    seen_at: String, // RFC 3339 en UTC
    #[serde(default)]
    dir: bool,
    /// Archivos dentro, solo si es carpeta.
    #[serde(default)]
    files: u64,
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
    fs::read_to_string(path).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
}

fn save_state(path: &Path, st: &State) {
    match serde_json::to_string(st) {
        Ok(s) => {
            // Escritura atómica: temporal + renombrar.
            let tmp = path.with_extension("json.tmp");
            match fs::write(&tmp, s) {
                // En Windows, rename reemplaza el destino si ya existe.
                Ok(()) => {
                    if let Err(e) = fs::rename(&tmp, path) {
                        log(&format!("no se pudo guardar el estado: {e}"));
                    }
                }
                Err(e) => log(&format!("no se pudo escribir el estado: {e}")),
            }
        }
        Err(e) => log(&format!("no se pudo serializar el estado: {e}")),
    }
}

// ---------- utilidades ----------

fn log(msg: &str) {
    let stamp = Utc::now().format("%Y-%m-%d %H:%M:%S UTC").to_string();
    let line = format!("[{stamp}] {msg}");
    if banner::COLOR.load(std::sync::atomic::Ordering::Relaxed) {
        let body = match banner::log_color(msg) {
            Some(c) => banner::paint(c, msg),
            None => msg.to_string(),
        };
        let _ = writeln!(std::io::stdout(), "{} {body}", banner::paint(banner::DIM, &format!("[{stamp}]")));
    } else {
        let _ = writeln!(std::io::stdout(), "{line}");
    }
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
        format!("{v:.1} {}", U[i]).replace('.', ",")
    }
}

fn esc(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

/// Nombre del elemento y su ubicación (carpeta vigilada + subcarpetas).
fn locate(p: &str, watchers: &[Watcher]) -> (String, String) {
    let path = Path::new(p);
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| p.to_string());
    for w in watchers {
        if let Ok(rel) = path.strip_prefix(&w.root) {
            let base = w
                .root
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| w.root.to_string_lossy().into_owned());
            let parent = rel.parent().map(|r| r.to_string_lossy().into_owned()).filter(|r| !r.is_empty());
            let loc = match parent {
                Some(par) => format!("{base}\\{par}"),
                None => base,
            };
            return (name, loc);
        }
    }
    (name, String::new())
}

/// Aviso en HTML de Telegram: un bloque corto por carpeta o archivo nuevo.
fn build_message(items: &[Item], watchers: &[Watcher], sch: &Schedule) -> String {
    let mut s = if items.len() == 1 {
        "🔔 <b>Novedad en tus carpetas</b>\n".to_string()
    } else {
        format!("🔔 <b>{} novedades en tus carpetas</b>\n", items.len())
    };
    for (i, it) in items.iter().enumerate() {
        let when = DateTime::parse_from_rfc3339(&it.seen_at)
            .map(|d| d.with_timezone(&sch.offset).format("%d/%m/%Y %I:%M %p").to_string())
            .unwrap_or_default();
        let (name, loc) = locate(&it.path, watchers);
        let detail = if !it.dir {
            format!("📦 {}", human_size(it.size))
        } else if it.files == 0 {
            "📂 carpeta vacía".to_string()
        } else {
            format!(
                "📦 {}  ·  📄 {} {}",
                human_size(it.size),
                it.files,
                if it.files == 1 { "archivo" } else { "archivos" }
            )
        };
        let block = format!(
            "\n{} <b>{}</b>\n{detail}\n📍 {}  ·  🕘 {when}\n",
            if it.dir { "📁" } else { "📄" },
            esc(&name),
            esc(&loc)
        );
        if s.chars().count() + block.chars().count() > MAX_MESSAGE_CHARS {
            s.push_str(&format!("\n… y {} más\n", items.len() - i));
            break;
        }
        s.push_str(&block);
    }
    s
}

fn post_message(api: &str, token: &str, chat_id: i64, text: &str, parse_mode: Option<&str>) -> Result<(), String> {
    let url = format!("{}/bot{token}/sendMessage", api.trim_end_matches('/'));
    let id = chat_id.to_string();
    let mut form = vec![("chat_id", id.as_str()), ("text", text)];
    if let Some(m) = parse_mode {
        form.push(("parse_mode", m));
    }
    ureq::post(&url)
        .timeout(Duration::from_secs(20))
        .send_form(&form)
        .map(|_| ())
        // El error de ureq incluye la URL, que contiene el token: se oculta.
        .map_err(|e| e.to_string().replace(token, "***"))
}

fn send_telegram(api: &str, token: &str, chat_id: i64, text: &str) -> Result<(), String> {
    post_message(api, token, chat_id, text, None)
}

fn send_html(api: &str, token: &str, chat_id: i64, text: &str) -> Result<(), String> {
    post_message(api, token, chat_id, text, Some("HTML"))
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
    fs::OpenOptions::new().write(true).create(true).truncate(false).open(path).map_err(|e| e.to_string())
}

/// Revisa una carpeta vigilada y deja en `state.pending` lo nuevo.
/// `notify` falso (fuera de horario sin cola) marca lo nuevo como visto sin avisar.
/// Devuelve si el estado cambió.
fn detect(w: &mut Watcher, state: &mut State, now: DateTime<Utc>, notify: bool) -> bool {
    let mut dirty = false;
    let mut snap = Snapshot::default();
    w.scan(&w.root, &mut snap);

    // Carpeta nueva en la config: lo que ya existe no se avisa.
    if !state.roots.contains(&w.key) {
        state.known.extend(snap.files.keys().cloned());
        state.known.extend(snap.dirs.iter().cloned());
        state.roots.insert(w.key.clone());
        log(&format!(
            "base inicial de {}: {} archivos en {} carpetas",
            w.root.display(),
            snap.files.len(),
            snap.dirs.len()
        ));
        return true;
    }

    // Carpetas nuevas de más alto nivel: una carpeta con todo su
    // contenido es UNA novedad, no una por archivo.
    let new_dirs: BTreeSet<String> = snap.dirs.iter().filter(|d| !state.known.contains(*d)).cloned().collect();
    let top: Vec<String> = new_dirs
        .iter()
        .filter(|d| {
            let parent = Path::new(d.as_str()).parent().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
            !new_dirs.contains(&parent)
        })
        .cloned()
        .collect();
    let mut absorbed: Vec<String> = Vec::new();

    for d in &top {
        if !w.reportable(d) {
            continue;
        }
        let prefix = format!("{d}\\");
        absorbed.push(prefix.clone());
        let (count, bytes) = folder_totals(&snap.files, d);
        // Firma del contenido: la carpeta se confirma cuando no cambia
        // entre dos revisiones (evita avisar a mitad de una copia).
        let sig = bytes.wrapping_mul(1_000_003).wrapping_add(count);
        if w.candidates.get(d) != Some(&sig) {
            w.candidates.insert(d.clone(), sig);
            continue;
        }
        w.candidates.remove(d);
        state.known.insert(d.clone());
        state.known.extend(new_dirs.range(prefix.clone()..).take_while(|s| s.starts_with(&prefix)).cloned());
        state.known.extend(
            snap.files.range(prefix.clone()..).take_while(|(p, _)| p.starts_with(&prefix)).map(|(p, _)| p.clone()),
        );
        if notify {
            state.pending.push(Item {
                path: d.clone(),
                size: bytes,
                seen_at: now.to_rfc3339(),
                dir: true,
                files: count,
            });
        }
        dirty = true;
    }

    for (p, &size) in &snap.files {
        if state.known.contains(p) || !w.reportable(p) {
            continue;
        }
        // Lo que cuelga de una carpeta nueva se avisa con la carpeta.
        if absorbed.iter().any(|pre| p.starts_with(pre.as_str())) {
            continue;
        }
        // Se confirma cuando el tamaño no cambia entre dos revisiones.
        if w.candidates.get(p) == Some(&size) {
            w.candidates.remove(p);
            state.known.insert(p.clone());
            if notify && w.notify_files {
                state.pending.push(Item { path: p.clone(), size, seen_at: now.to_rfc3339(), dir: false, files: 0 });
            }
            dirty = true;
        } else {
            w.candidates.insert(p.clone(), size);
        }
    }
    w.candidates.retain(|p, _| snap.files.contains_key(p) || snap.dirs.contains(p));
    dirty
}

// ---------- principal ----------

fn run() -> Result<(), String> {
    let args: Vec<String> = env::args().skip(1).collect();
    let test = args.iter().any(|a| a == "--test");
    let quiet = args.iter().any(|a| a == "--quiet");
    banner::init();
    if !test && !quiet {
        banner::show(env!("CARGO_PKG_VERSION"));
    }
    let cfg_path =
        PathBuf::from(args.iter().find(|a| !a.starts_with("--")).map(String::as_str).unwrap_or("config.toml"));
    let dir = cfg_path
        .parent()
        .map(Path::to_path_buf)
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| PathBuf::from("."));

    let cfg: Config = toml::from_str(
        &fs::read_to_string(&cfg_path).map_err(|e| format!("no se pudo leer {}: {e}", cfg_path.display()))?,
    )
    .map_err(|e| format!("config inválida: {e}"))?;
    let _ = LOG_FILE.set(dir.join(&cfg.general.log_file));

    let token = env::var("TELEGRAM_TOKEN").ok().filter(|t| !t.is_empty()).unwrap_or_else(|| cfg.telegram.token.clone());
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
        let roots: Vec<String> = watchers.iter().map(|w| w.root.to_string_lossy().into_owned()).collect();
        let (api, token) = (api.to_string(), token.clone());
        // Supervisor: si el hilo de /screen se cae por un panic, se relanza.
        thread::spawn(move || loop {
            let (a, t, r) = (api.clone(), token.clone(), roots.clone());
            let res = std::panic::catch_unwind(move || screen::run(a, t, chat_id, r));
            log(&format!(
                "/screen se detuvo ({}), se relanza en 10 s",
                if res.is_err() { "panic" } else { "salida inesperada" }
            ));
            thread::sleep(Duration::from_secs(10));
        });
    }

    log(&format!("iniciado, vigilando {} carpeta(s)", watchers.len()));
    for w in &watchers {
        log(&format!(
            "  {} (excluidas: {})",
            w.root.display(),
            if w.exclude.is_empty() { "ninguna".into() } else { w.exclude.join(", ") }
        ));
    }

    let target = Target { api, token: &token, chat_id };
    loop {
        if tick(&mut watchers, &mut state, &sch, cfg.schedule.queue_outside_hours, &target, Utc::now()) {
            save_state(&state_path, &state);
        }
        thread::sleep(poll);
    }
}

/// A dónde se envían los avisos.
struct Target<'a> {
    api: &'a str,
    token: &'a str,
    chat_id: i64,
}

/// Una vuelta del vigilante: revisa las carpetas y envía lo pendiente si el
/// horario está abierto. Devuelve si el estado cambió.
fn tick(
    watchers: &mut [Watcher],
    state: &mut State,
    sch: &Schedule,
    queue_outside_hours: bool,
    target: &Target,
    now: DateTime<Utc>,
) -> bool {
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
        dirty |= detect(w, state, now, open || queue_outside_hours);
    }

    if open && !state.pending.is_empty() {
        let msg = build_message(&state.pending, watchers, sch);
        match send_html(target.api, target.token, target.chat_id, &msg) {
            Ok(()) => {
                log(&format!("aviso enviado ({} novedades)", state.pending.len()));
                state.pending.clear();
                dirty = true;
            }
            Err(e) => log(&format!("fallo al enviar, se reintenta: {e}")),
        }
    }
    dirty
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

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    // ---------- horario ----------

    fn venezuela() -> Schedule {
        Schedule::parse(&ScheduleCfg {
            timezone_offset: "-04:00".into(),
            start: "09:00".into(),
            end: "18:00".into(),
            days: ["mon", "tue", "wed", "thu", "fri"].map(String::from).to_vec(),
            queue_outside_hours: true,
        })
        .unwrap()
    }

    fn utc(y: i32, mo: u32, d: u32, h: u32, mi: u32, s: u32) -> DateTime<Utc> {
        Utc.with_ymd_and_hms(y, mo, d, h, mi, s).unwrap()
    }

    #[test]
    fn schedule_boundaries_in_venezuela_time() {
        let s = venezuela();
        // jueves 17/12/2026: 09:00 en Venezuela = 13:00 UTC
        assert!(!s.is_open(utc(2026, 12, 17, 12, 59, 59)));
        assert!(s.is_open(utc(2026, 12, 17, 13, 0, 0)));
        assert!(s.is_open(utc(2026, 12, 17, 21, 59, 59)));
        assert!(!s.is_open(utc(2026, 12, 17, 22, 0, 0))); // 18:00 ya cerrado
    }

    #[test]
    fn schedule_closed_on_weekend() {
        let s = venezuela();
        assert!(!s.is_open(utc(2026, 12, 19, 15, 0, 0))); // sábado
        assert!(!s.is_open(utc(2026, 12, 20, 15, 0, 0))); // domingo
    }

    #[test]
    fn schedule_day_is_the_venezuelan_day() {
        let s = venezuela();
        // viernes 18/12 02:00 UTC = jueves 17/12 22:00 en Venezuela: cerrado por hora
        assert!(!s.is_open(utc(2026, 12, 18, 2, 0, 0)));
        // sábado 19/12 01:00 UTC = viernes 18/12 21:00 en Venezuela: cerrado por hora
        assert!(!s.is_open(utc(2026, 12, 19, 1, 0, 0)));
        // sábado 19/12 14:00 UTC = sábado 10:00 en Venezuela: cerrado por día
        assert!(!s.is_open(utc(2026, 12, 19, 14, 0, 0)));
    }

    #[test]
    fn offset_parsing() {
        assert_eq!(parse_offset("-04:00").unwrap(), FixedOffset::west_opt(4 * 3600).unwrap());
        assert_eq!(parse_offset("+05:30").unwrap(), FixedOffset::east_opt(5 * 3600 + 1800).unwrap());
        for bad in ["04:00", "-4", "abc", "", "+99:00", "-04-00"] {
            assert!(parse_offset(bad).is_err(), "debía fallar: {bad}");
        }
    }

    #[test]
    fn schedule_rejects_bad_values() {
        let base = |start: &str, end: &str, day: &str| ScheduleCfg {
            timezone_offset: "-04:00".into(),
            start: start.into(),
            end: end.into(),
            days: vec![day.into()],
            queue_outside_hours: true,
        };
        assert!(Schedule::parse(&base("9am", "18:00", "mon")).is_err());
        assert!(Schedule::parse(&base("09:00", "25:00", "mon")).is_err());
        assert!(Schedule::parse(&base("09:00", "18:00", "lunes")).is_err());
        assert!(Schedule::parse(&base("09:00", "18:00", "monday")).is_ok());
    }

    // ---------- nombres, tamaños, mensaje ----------

    #[test]
    fn norm_and_temp_names() {
        assert_eq!(norm("C:/Foo/Bar/"), "c:\\foo\\bar");
        assert_eq!(norm("\\\\SERVER\\Share"), "server\\share");
        for t in ["~$doc.docx", ".hidden", "a.tmp", "b.PART", "c.crdownload", "Thumbs.db", "desktop.ini"] {
            assert!(is_temp(t), "{t}");
        }
        for t in ["informe.pdf", "tmpfile.txt", "a.tmp.pdf"] {
            assert!(!is_temp(t), "{t}");
        }
    }

    #[test]
    fn size_formatting_uses_decimal_comma() {
        assert_eq!(human_size(0), "0 B");
        assert_eq!(human_size(1023), "1023 B");
        assert_eq!(human_size(1536), "1,5 KB");
        assert_eq!(human_size(105 * 1024 * 1024 + 300 * 1024), "105,3 MB");
        assert_eq!(human_size(3 * 1024 * 1024 * 1024), "3,0 GB");
    }

    #[test]
    fn html_escape() {
        assert_eq!(esc("a<b>&c"), "a&lt;b&gt;&amp;c");
    }

    fn cfg_watch(folder: &str, recursive: bool, exclude: &[&str]) -> WatchCfg {
        WatchCfg {
            folder: folder.into(),
            recursive,
            exclude: exclude.iter().map(|s| s.to_string()).collect(),
            files: true,
        }
    }

    #[test]
    fn excluded_folders() {
        let w = Watcher::new(&cfg_watch("C:\\W\\Root", true, &["Temp", "Archivo\\Viejo", "D:\\Otra\\Ruta"]));
        for d in ["C:\\W\\Root\\Temp", "C:\\W\\Root\\x\\y\\TEMP", "C:\\W\\Root\\Archivo\\Viejo", "D:\\Otra\\Ruta"] {
            assert!(w.is_excluded(Path::new(d)), "{d}");
        }
        for d in
            ["C:\\W\\Root\\Viejo", "C:\\W\\Root\\Archivo", "C:\\W\\Root\\x\\Archivo\\Viejo", "C:\\W\\Root\\Temporal"]
        {
            assert!(!w.is_excluded(Path::new(d)), "{d}");
        }
    }

    #[test]
    fn locate_shows_watched_folder_and_parent() {
        let w = Watcher::new(&cfg_watch("C:\\W\\Sim Test", true, &[]));
        let ws = [w];
        assert_eq!(
            locate("C:\\W\\Sim Test\\Casos\\Video\\a.mp4", &ws),
            ("a.mp4".to_string(), "Sim Test\\Casos\\Video".to_string())
        );
        assert_eq!(locate("C:\\W\\Sim Test\\Casos", &ws), ("Casos".to_string(), "Sim Test".to_string()));
    }

    fn item(path: &str, size: u64, dir: bool, files: u64) -> Item {
        Item { path: path.into(), size, seen_at: "2026-12-18T13:00:00+00:00".into(), dir, files }
    }

    fn msg(items: &[Item]) -> String {
        let ws = [Watcher::new(&cfg_watch("C:\\W\\Sim Test", true, &[]))];
        build_message(items, &ws, &venezuela())
    }

    #[test]
    fn message_for_a_folder_shows_name_size_and_file_count_only() {
        let m = msg(&[item("C:\\W\\Sim Test\\Casos Reales", 110_400_000, true, 27)]);
        assert!(m.contains("Novedad en tus carpetas"));
        assert!(m.contains("📁 <b>Casos Reales</b>"));
        assert!(m.contains("📦 105,3 MB"));
        assert!(m.contains("📄 27 archivos"));
        assert!(m.contains("📍 Sim Test"));
        assert!(m.contains("🕘 18/12/2026 09:00 AM"));
    }

    #[test]
    fn message_singular_plural_and_empty() {
        assert!(msg(&[item("C:\\W\\Sim Test\\A", 10, true, 1)]).contains("1 archivo\n"));
        assert!(msg(&[item("C:\\W\\Sim Test\\A", 10, true, 2)]).contains("2 archivos"));
        assert!(msg(&[item("C:\\W\\Sim Test\\A", 0, true, 0)]).contains("carpeta vacía"));
        let m = msg(&[item("C:\\W\\Sim Test\\A\\n.pdf", 2048, false, 0), item("C:\\W\\Sim Test\\B", 1, true, 1)]);
        assert!(m.contains("2 novedades"));
        assert!(m.contains("📄 <b>n.pdf</b>"));
    }

    #[test]
    fn message_escapes_html_in_names() {
        let m = msg(&[item("C:\\W\\Sim Test\\<b>&Caso", 10, true, 1)]);
        assert!(m.contains("&lt;b&gt;&amp;Caso"));
        assert!(!m.contains("<b><b>"));
    }

    #[test]
    fn message_is_truncated_below_telegram_limit() {
        let items: Vec<Item> =
            (0..300).map(|i| item(&format!("C:\\W\\Sim Test\\Carpeta con nombre largo {i}"), 1000, true, 5)).collect();
        let m = msg(&items);
        assert!(m.chars().count() <= 4096, "{}", m.chars().count());
        assert!(m.contains("… y "));
    }

    #[test]
    fn state_save_replaces_existing_file_and_roundtrips() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.json");
        let mut st = State::default();
        st.known.insert("a".into());
        save_state(&path, &st);
        st.known.insert("b".into());
        st.pending.push(item("C:\\x\\f", 3, false, 0));
        st.roots.insert("raiz".into());
        save_state(&path, &st); // el archivo ya existe: debe reemplazarse
        let back = load_state(&path);
        assert_eq!(back.known.len(), 2);
        assert_eq!(back.pending.len(), 1);
        assert!(back.roots.contains("raiz"));
        assert!(!path.with_extension("json.tmp").exists(), "no deja el temporal");
    }

    #[test]
    fn corrupt_state_file_falls_back_to_empty() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.json");
        fs::write(&path, "{ no es json").unwrap();
        assert!(load_state(&path).known.is_empty());
        assert!(load_state(&dir.path().join("no-existe.json")).known.is_empty());
    }

    #[test]
    fn old_state_without_dir_fields_still_loads() {
        let json =
            r#"{"known":["a"],"pending":[{"path":"C:\\x\\a.txt","size":5,"seen_at":"2026-12-18T12:11:27+00:00"}]}"#;
        let st: State = serde_json::from_str(json).unwrap();
        assert_eq!(st.pending.len(), 1);
        assert!(!st.pending[0].dir);
        assert_eq!(st.pending[0].files, 0);
        assert!(st.roots.is_empty());
    }

    // ---------- detección ----------

    struct Rig {
        dir: tempfile::TempDir,
        w: Watcher,
        st: State,
    }

    impl Rig {
        fn new(recursive: bool, exclude: &[&str]) -> Self {
            let dir = tempfile::tempdir().unwrap();
            let w = Watcher::new(&cfg_watch(&dir.path().to_string_lossy(), recursive, exclude));
            Rig { dir, w, st: State::default() }
        }
        fn put(&self, rel: &str, bytes: usize) {
            let p = self.dir.path().join(rel);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(p, vec![b'x'; bytes]).unwrap();
        }
        fn mkdir(&self, rel: &str) {
            fs::create_dir_all(self.dir.path().join(rel)).unwrap();
        }
        /// Una vuelta del vigilante.
        fn poll(&mut self, notify: bool) {
            detect(&mut self.w, &mut self.st, Utc::now(), notify);
        }
        fn polls(&mut self, n: usize) {
            for _ in 0..n {
                self.poll(true);
            }
        }
        fn names(&self) -> Vec<String> {
            self.st
                .pending
                .iter()
                .map(|i| Path::new(&i.path).file_name().unwrap().to_string_lossy().into_owned())
                .collect()
        }
    }

    #[test]
    fn first_run_is_a_silent_baseline() {
        let mut r = Rig::new(true, &[]);
        r.put("viejo.txt", 5);
        r.put("Carpeta/dentro.txt", 5);
        r.polls(3);
        assert!(r.st.pending.is_empty());
        assert!(r.st.known.len() >= 3); // 2 archivos + la carpeta
    }

    #[test]
    fn new_file_is_reported_after_two_stable_polls() {
        let mut r = Rig::new(true, &[]);
        r.poll(true); // base
        r.put("nuevo.pdf", 7);
        r.poll(true);
        assert!(r.st.pending.is_empty(), "no debe avisar en la primera vuelta");
        r.poll(true);
        assert_eq!(r.names(), ["nuevo.pdf"]);
        assert!(!r.st.pending[0].dir);
        assert_eq!(r.st.pending[0].size, 7);
        r.polls(3);
        assert_eq!(r.st.pending.len(), 1, "no se repite");
    }

    #[test]
    fn file_still_growing_waits() {
        let mut r = Rig::new(true, &[]);
        r.poll(true);
        r.put("copia.bin", 10);
        r.poll(true);
        r.put("copia.bin", 20); // sigue copiándose
        r.poll(true);
        assert!(r.st.pending.is_empty());
        r.poll(true);
        assert_eq!(r.st.pending.len(), 1);
        assert_eq!(r.st.pending[0].size, 20);
    }

    #[test]
    fn new_folder_is_one_item_with_count_and_total_size() {
        let mut r = Rig::new(true, &[]);
        r.poll(true);
        r.put("Caso/Fotos/a.png", 10);
        r.put("Caso/b.txt", 20);
        r.put("Caso/Fotos/Sub/c.txt", 5);
        r.poll(true);
        assert!(r.st.pending.is_empty());
        r.poll(true);
        assert_eq!(r.st.pending.len(), 1, "{:?}", r.names());
        let it = &r.st.pending[0];
        assert!(it.dir);
        assert_eq!(it.files, 3);
        assert_eq!(it.size, 35);
        assert!(it.path.ends_with("Caso"));
        r.polls(3);
        assert_eq!(r.st.pending.len(), 1, "el contenido no se avisa aparte");
    }

    #[test]
    fn folder_still_being_copied_waits_until_stable() {
        let mut r = Rig::new(true, &[]);
        r.poll(true);
        r.put("Caso/uno.txt", 10);
        r.poll(true);
        r.put("Caso/dos.txt", 10); // llega otro archivo
        r.poll(true);
        assert!(r.st.pending.is_empty());
        r.poll(true);
        assert_eq!(r.st.pending.len(), 1);
        assert_eq!(r.st.pending[0].files, 2);
    }

    #[test]
    fn empty_new_folder_is_reported_as_empty() {
        let mut r = Rig::new(true, &[]);
        r.poll(true);
        r.mkdir("Vacia");
        r.polls(2);
        assert_eq!(r.st.pending.len(), 1);
        assert!(r.st.pending[0].dir);
        assert_eq!(r.st.pending[0].files, 0);
    }

    #[test]
    fn file_added_to_existing_folder_is_a_file_item() {
        let mut r = Rig::new(true, &[]);
        r.put("Existente/viejo.txt", 3);
        r.poll(true); // base
        r.put("Existente/nuevo.txt", 7);
        r.polls(2);
        assert_eq!(r.names(), ["nuevo.txt"]);
        assert!(!r.st.pending[0].dir);
    }

    #[test]
    fn subfolder_added_to_existing_folder_is_reported() {
        let mut r = Rig::new(true, &[]);
        r.mkdir("Casos");
        r.poll(true);
        r.put("Casos/Nuevo Caso/x.stl", 9);
        r.polls(2);
        assert_eq!(r.names(), ["Nuevo Caso"]);
        assert_eq!(r.st.pending[0].files, 1);
    }

    #[test]
    fn excluded_folders_are_never_reported_or_counted() {
        let mut r = Rig::new(true, &["temp"]);
        r.poll(true);
        r.put("Temp/x.txt", 5);
        r.put("Otro/y.txt", 5);
        r.put("Otro/Temp/z.txt", 100); // también excluida (por nombre)
        r.polls(3);
        assert_eq!(r.names(), ["Otro"]);
        assert_eq!(r.st.pending[0].files, 1);
        assert_eq!(r.st.pending[0].size, 5);
    }

    #[test]
    fn excluded_files_and_double_space_names_are_ignored() {
        let mut r = Rig::new(true, &["Offset precios.docx", "1. PROBLEMAS CON  STL", "2-Reparar altura"]);
        r.poll(true);
        r.put("Offset precios.docx", 5);
        r.put("1. PROBLEMAS CON  STL/a.stl", 5);
        r.put("2-Reparar altura/b.stl", 5);
        r.put("Nuevo.docx", 7);
        r.polls(3);
        assert_eq!(r.names(), ["Nuevo.docx"]);
    }

    #[test]
    fn folders_only_mode_ignores_loose_files() {
        let dir = tempfile::tempdir().unwrap();
        let mut cfg = cfg_watch(&dir.path().to_string_lossy(), true, &[]);
        cfg.files = false;
        let mut w = Watcher::new(&cfg);
        let mut st = State::default();
        detect(&mut w, &mut st, Utc::now(), true);
        fs::write(dir.path().join("a.docx"), b"xx").unwrap();
        fs::create_dir_all(dir.path().join("Nueva")).unwrap();
        fs::write(dir.path().join("Nueva").join("b.txt"), b"xx").unwrap();
        for _ in 0..3 {
            detect(&mut w, &mut st, Utc::now(), true);
        }
        assert_eq!(st.pending.len(), 1);
        assert!(st.pending[0].dir);
    }

    fn ok_reply(_: &str) -> (u16, String) {
        (200, r#"{"ok":true,"result":{}}"#.into())
    }

    fn fail_reply(_: &str) -> (u16, String) {
        (500, r#"{"ok":false}"#.into())
    }

    fn always() -> Schedule {
        Schedule::parse(&ScheduleCfg {
            timezone_offset: "-04:00".into(),
            start: "00:00".into(),
            end: "23:59".into(),
            days: ["mon", "tue", "wed", "thu", "fri", "sat", "sun"].iter().map(|d| d.to_string()).collect(),
            queue_outside_hours: true,
        })
        .unwrap()
    }

    /// Miércoles a las 12:00 UTC: dentro del horario de `always`.
    fn noon() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 12, 30, 12, 0, 0).unwrap()
    }

    #[test]
    fn tick_sends_new_folder_and_clears_the_queue() {
        let mock = testserver::Mock::start(ok_reply);
        let target = Target { api: &mock.url, token: "123:abc", chat_id: 7 };
        let dir = tempfile::tempdir().unwrap();
        let mut ws = [Watcher::new(&cfg_watch(&dir.path().to_string_lossy(), true, &[]))];
        let mut st = State::default();
        assert!(tick(&mut ws, &mut st, &always(), true, &target, noon()));
        fs::create_dir(dir.path().join("Casos")).unwrap();
        for _ in 0..3 {
            tick(&mut ws, &mut st, &always(), true, &target, noon());
        }
        assert!(st.pending.is_empty());
        let log = mock.log();
        assert!(log.contains("POST /bot123:abc/sendMessage"), "{log}");
        assert!(log.contains("chat_id=7") && log.contains("Casos"), "{log}");
    }

    #[test]
    fn tick_keeps_pending_when_telegram_fails_and_hides_the_token() {
        let mock = testserver::Mock::start(fail_reply);
        let target = Target { api: &mock.url, token: "123:secreto", chat_id: 7 };
        let dir = tempfile::tempdir().unwrap();
        let mut ws = [Watcher::new(&cfg_watch(&dir.path().to_string_lossy(), true, &[]))];
        let mut st = State::default();
        tick(&mut ws, &mut st, &always(), true, &target, noon());
        fs::create_dir(dir.path().join("Casos")).unwrap();
        for _ in 0..3 {
            tick(&mut ws, &mut st, &always(), true, &target, noon());
        }
        assert_eq!(st.pending.len(), 1);
        let err = send_telegram(&mock.url, "123:secreto", 7, "x").unwrap_err();
        assert!(!err.contains("secreto"), "{err}");
    }

    #[test]
    fn tick_waits_for_an_unreachable_folder() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("red");
        let target = Target { api: "http://127.0.0.1:1", token: "t", chat_id: 1 };
        let mut ws = [Watcher::new(&cfg_watch(&root.to_string_lossy(), true, &[]))];
        let mut st = State::default();
        assert!(!tick(&mut ws, &mut st, &always(), true, &target, noon()));
        assert!(ws[0].unreachable && st.roots.is_empty());
        fs::create_dir(&root).unwrap();
        assert!(tick(&mut ws, &mut st, &always(), true, &target, noon()));
        assert!(!ws[0].unreachable);
    }

    #[test]
    fn only_one_instance_holds_the_lock() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("notybot.lock");
        let first = acquire_lock(&path).unwrap();
        assert!(acquire_lock(&path).is_err());
        drop(first);
        assert!(acquire_lock(&path).is_ok());
    }

    #[test]
    fn temp_files_are_ignored() {
        let mut r = Rig::new(true, &[]);
        r.poll(true);
        r.put("~$lock.docx", 5);
        r.put("bajando.crdownload", 5);
        r.put("Thumbs.db", 5);
        r.polls(3);
        assert!(r.st.pending.is_empty());
    }

    #[test]
    fn outside_hours_without_queue_marks_seen_but_never_notifies() {
        let mut r = Rig::new(true, &[]);
        r.poll(true);
        r.put("a.txt", 1);
        r.poll(false);
        r.poll(false);
        assert!(r.st.pending.is_empty());
        r.polls(3); // ya visto: no aparece después
        assert!(r.st.pending.is_empty());
    }

    #[test]
    fn queued_items_survive_until_sent() {
        let mut r = Rig::new(true, &[]);
        r.poll(true);
        r.put("a.txt", 1);
        r.put("Carpeta/b.txt", 2);
        r.polls(2);
        assert_eq!(r.st.pending.len(), 2); // se acumulan hasta que alguien los envíe
    }

    #[test]
    fn non_recursive_reports_only_direct_children() {
        let mut r = Rig::new(false, &[]);
        r.put("k/viejo.txt", 1);
        r.poll(true); // base
        r.put("k/profundo.txt", 1); // dentro de carpeta existente: no cuenta
        r.put("d/sub/f.txt", 4); // carpeta nueva directa: se avisa con todo su contenido
        r.put("suelto.txt", 2);
        r.polls(3);
        let mut n = r.names();
        n.sort();
        assert_eq!(n, ["d", "suelto.txt"]);
        let d = r.st.pending.iter().find(|i| i.dir).unwrap();
        assert_eq!(d.files, 1);
    }

    #[test]
    fn unreachable_root_scans_as_empty_but_detect_is_not_called_by_run() {
        // La carpeta caída se salta en `run`: aquí se comprueba que el snapshot
        // de una ruta inexistente está vacío y por eso `run` no debe usarlo
        // como base (ver `root.is_dir()` en el bucle principal).
        let mut snap = Snapshot::default();
        let w = Watcher::new(&cfg_watch("C:\\no\\existe\\jamas", true, &[]));
        w.scan(&w.root, &mut snap);
        assert!(snap.files.is_empty() && snap.dirs.is_empty());
        assert!(!w.root.is_dir());
    }

    #[test]
    fn folder_totals_only_counts_that_subtree() {
        let mut files = BTreeMap::new();
        files.insert("C:\\r\\Caso\\a".to_string(), 1u64);
        files.insert("C:\\r\\Caso\\x\\b".to_string(), 2);
        files.insert("C:\\r\\Caso2\\c".to_string(), 100);
        files.insert("C:\\r\\Cas\\d".to_string(), 100);
        assert_eq!(folder_totals(&files, "C:\\r\\Caso"), (2, 3));
    }
}

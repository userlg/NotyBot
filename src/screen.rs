//! Comando `/screen`: captura las ventanas del Explorador de archivos de las
//! carpetas vigiladas y las envía por Telegram. Si una carpeta no tiene
//! ventana abierta, la abre un momento, la captura y la cierra.
//!
//! Solo responde al `chat_id` configurado; cualquier otro chat se ignora.
//! Corre en su propio hilo con long polling (`getUpdates`), así responde en
//! segundos aunque el vigilante de carpetas revise cada 30.

use crate::{log, norm, send_telegram};
use std::collections::HashSet;
use std::io::Cursor;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::process::Command;
use std::time::Duration;
use std::{thread, time::Instant};

const MAX_WINDOWS: usize = 6;
const POLL_SECONDS: u64 = 25;

pub fn run(api: String, token: String, chat_id: i64, roots: Vec<String>) {
    // Descarta lo acumulado mientras el script estaba apagado, para no
    // ejecutar un /screen viejo al arrancar.
    let mut offset = loop {
        match fetch_updates(&api, &token, -1, 0) {
            Ok(v) => break v.last().map(|u| u.id + 1).unwrap_or(0),
            Err(e) => {
                log(&format!("/screen: no se pudo iniciar, se reintenta: {e}"));
                thread::sleep(Duration::from_secs(15));
            }
        }
    };
    log("/screen activo");
    if let Err(e) = register_menu(&api, &token) {
        log(&format!("/screen: no se pudo registrar en el menú del bot: {e}"));
    }

    let mut last_err: Option<Instant> = None;
    loop {
        match fetch_updates(&api, &token, offset, POLL_SECONDS) {
            Ok(updates) => {
                for u in updates {
                    offset = u.id + 1;
                    if u.chat_id != chat_id {
                        log(&format!("/screen: mensaje ignorado de otro chat ({})", u.chat_id));
                        continue;
                    }
                    if is_screen_command(&u.text) {
                        let r = catch_unwind(AssertUnwindSafe(|| handle_screen(&api, &token, chat_id, &roots)));
                        if r.is_err() {
                            log("/screen: error interno al capturar");
                            let _ = send_telegram(&api, &token, chat_id, "⚠️ Error interno al capturar.");
                        }
                    }
                }
            }
            Err(e) => {
                // Un fallo de red no debe llenar el log: uno cada 10 minutos.
                if last_err.map(|t| t.elapsed() > Duration::from_secs(600)).unwrap_or(true) {
                    log(&format!("/screen: fallo al consultar Telegram: {e}"));
                    last_err = Some(Instant::now());
                }
                thread::sleep(Duration::from_secs(10));
            }
        }
    }
}

/// Añade `/screen` al menú de comandos del bot (el que sale al escribir `/`),
/// conservando los comandos que el bot ya tuviera.
fn register_menu(api: &str, token: &str) -> Result<(), String> {
    let base = format!("{}/bot{token}", api.trim_end_matches('/'));
    let hide = |e: String| e.replace(token, "***");
    let current = ureq::get(&format!("{base}/getMyCommands"))
        .timeout(Duration::from_secs(20))
        .call()
        .map_err(|e| hide(e.to_string()))?
        .into_string()
        .map_err(|e| e.to_string())?;
    let resp: serde_json::Value = serde_json::from_str(&current).map_err(|e| e.to_string())?;
    let Some(list) = menu_with_screen(&resp["result"]) else { return Ok(()) };
    ureq::post(&format!("{base}/setMyCommands"))
        .timeout(Duration::from_secs(20))
        .send_form(&[("commands", &list.to_string())])
        .map_err(|e| hide(e.to_string()))?;
    log("/screen registrado en el menú del bot");
    Ok(())
}

/// Lista de comandos con `screen` añadido; `None` si ya estaba.
fn menu_with_screen(existing: &serde_json::Value) -> Option<serde_json::Value> {
    let mut cmds: Vec<serde_json::Value> = existing.as_array().cloned().unwrap_or_default();
    if cmds.iter().any(|c| c["command"] == "screen") {
        return None;
    }
    cmds.push(serde_json::json!({
        "command": "screen",
        "description": "Captura de las carpetas vigiladas"
    }));
    Some(serde_json::Value::Array(cmds))
}

fn is_screen_command(text: &str) -> bool {
    text.split_whitespace()
        .next()
        .and_then(|w| w.split('@').next())
        .map(|w| w.eq_ignore_ascii_case("/screen"))
        .unwrap_or(false)
}

// ---------- Telegram: recibir ----------

struct Update {
    id: i64,
    chat_id: i64,
    text: String,
}

fn fetch_updates(api: &str, token: &str, offset: i64, timeout: u64) -> Result<Vec<Update>, String> {
    let url = format!("{}/bot{token}/getUpdates", api.trim_end_matches('/'));
    let text = ureq::get(&url)
        .query("offset", &offset.to_string())
        .query("timeout", &timeout.to_string())
        .query("allowed_updates", "[\"message\"]")
        .timeout(Duration::from_secs(timeout + 15))
        .call()
        .map_err(|e| e.to_string().replace(token, "***"))?
        .into_string()
        .map_err(|e| e.to_string())?;
    let resp: serde_json::Value = serde_json::from_str(&text).map_err(|e| e.to_string())?;
    let mut out = Vec::new();
    for item in resp["result"].as_array().into_iter().flatten() {
        let Some(id) = item["update_id"].as_i64() else { continue };
        out.push(Update {
            id,
            chat_id: item["message"]["chat"]["id"].as_i64().unwrap_or(0),
            text: item["message"]["text"].as_str().unwrap_or("").to_string(),
        });
    }
    Ok(out)
}

// ---------- ventanas del Explorador ----------

/// (HWND, ruta) de cada ventana del Explorador abierta, vía Shell.Application.
fn explorer_windows() -> Vec<(u32, String)> {
    let script = "[Console]::OutputEncoding=[Text.Encoding]::UTF8; \
        $ErrorActionPreference='SilentlyContinue'; \
        (New-Object -ComObject Shell.Application).Windows() | ForEach-Object { \
        $p = $_.Document.Folder.Self.Path; if ($p) { \"$($_.HWND)|$p\" } }";
    let Ok(out) = hidden_powershell(script).output() else { return Vec::new() };
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter_map(|l| {
            let (h, p) = l.trim().split_once('|')?;
            Some((h.parse::<u32>().ok()?, p.to_string()))
        })
        .collect()
}

/// ¿La ruta es la carpeta vigilada `root` o está dentro de ella?
fn inside(path: &str, root: &str) -> bool {
    let (p, r) = (norm(path), norm(root));
    !r.is_empty() && (p == r || p.starts_with(&format!("{r}\\")))
}

/// ¿La ruta es una carpeta vigilada o está dentro de una?
fn inside_roots(path: &str, roots: &[String]) -> bool {
    roots.iter().any(|r| inside(path, r))
}

fn hidden_powershell(script: &str) -> Command {
    let mut cmd = Command::new("powershell.exe");
    cmd.args(["-NoProfile", "-NonInteractive", "-WindowStyle", "Hidden", "-Command", script]);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    cmd
}

/// Abre `root` en el Explorador y espera a que aparezca su ventana nueva.
fn open_in_explorer(root: &str, before: &HashSet<u32>) -> Option<u32> {
    Command::new("explorer.exe").arg(root).spawn().ok()?;
    for _ in 0..12 {
        thread::sleep(Duration::from_secs(1));
        let found = explorer_windows().into_iter().find(|(h, p)| !before.contains(h) && norm(p) == norm(root));
        if let Some((h, _)) = found {
            return Some(h);
        }
    }
    None
}

/// Cierra solo las ventanas que abrió este mismo comando.
fn close_windows(hwnds: &[u32]) {
    if hwnds.is_empty() {
        return;
    }
    let list = hwnds.iter().map(u32::to_string).collect::<Vec<_>>().join(",");
    let script = format!(
        "$ids=@({list}); (New-Object -ComObject Shell.Application).Windows() | \
         Where-Object {{ $ids -contains [int]$_.HWND }} | ForEach-Object {{ $_.Quit() }}"
    );
    let _ = hidden_powershell(&script).output();
}

// ---------- captura y envío ----------

fn handle_screen(api: &str, token: &str, chat_id: i64, roots: &[String]) {
    let all = explorer_windows();
    let before: HashSet<u32> = all.iter().map(|(h, _)| *h).collect();
    let mut targets: Vec<(u32, String)> =
        all.into_iter().filter(|(_, p)| inside_roots(p, roots)).take(MAX_WINDOWS).collect();

    // Carpetas vigiladas sin ventana abierta: se abren solo para la captura.
    let mut opened: Vec<u32> = Vec::new();
    for root in roots {
        if targets.iter().any(|(_, p)| inside(p, root)) {
            continue;
        }
        match open_in_explorer(root, &before) {
            Some(h) => {
                opened.push(h);
                targets.push((h, root.clone()));
            }
            None => log(&format!("/screen: no se pudo abrir {root}")),
        }
    }
    if !opened.is_empty() {
        thread::sleep(Duration::from_secs(2)); // que termine de pintar la lista
    }
    capture_and_send(api, token, chat_id, &targets);
    close_windows(&opened);
}

fn capture_and_send(api: &str, token: &str, chat_id: i64, targets: &[(u32, String)]) {
    if targets.is_empty() {
        let _ = send_telegram(
            api,
            token,
            chat_id,
            "No se pudo abrir ninguna carpeta vigilada en el Explorador (¿PC bloqueada o sin sesión?).",
        );
        log("/screen: no se pudo abrir ninguna carpeta vigilada");
        return;
    }

    let windows = match xcap::Window::all() {
        Ok(w) => w,
        Err(e) => {
            log(&format!("/screen: no se pudo listar ventanas: {e}"));
            let _ = send_telegram(api, token, chat_id, "⚠️ No se pudieron listar las ventanas.");
            return;
        }
    };

    let (mut sent, mut failed) = (0, Vec::new());
    for (hwnd, path) in targets {
        let png = windows
            .iter()
            .find(|w| w.id().ok() == Some(*hwnd))
            .filter(|w| !w.is_minimized().unwrap_or(false))
            .and_then(|w| w.capture_image().ok())
            .and_then(|img| {
                let mut buf = Vec::new();
                img.write_to(&mut Cursor::new(&mut buf), xcap::image::ImageFormat::Png).ok()?;
                Some(buf)
            });
        match png {
            Some(bytes) => {
                let caption = format!("📂 {path}");
                // Una foto muy grande o de proporción extrema la rechaza
                // Telegram; en ese caso va como documento.
                let r = send_media(api, token, chat_id, "sendPhoto", "photo", &bytes, &caption)
                    .or_else(|_| send_media(api, token, chat_id, "sendDocument", "document", &bytes, &caption));
                match r {
                    Ok(()) => sent += 1,
                    Err(e) => {
                        log(&format!("/screen: fallo al enviar captura: {e}"));
                        failed.push(path.clone());
                    }
                }
            }
            None => failed.push(path.clone()),
        }
    }
    log(&format!("/screen: {sent} captura(s) enviada(s), {} con fallo", failed.len()));
    if !failed.is_empty() {
        let _ = send_telegram(
            api,
            token,
            chat_id,
            &format!(
                "⚠️ No se pudo capturar (¿minimizada?):\n{}",
                failed.iter().map(|p| format!("• {p}")).collect::<Vec<_>>().join("\n")
            ),
        );
    }
}

fn push_field(body: &mut Vec<u8>, boundary: &str, name: &str, value: &str) {
    body.extend_from_slice(
        format!("--{boundary}\r\nContent-Disposition: form-data; name=\"{name}\"\r\n\r\n{value}\r\n").as_bytes(),
    );
}

/// Envía un archivo con multipart/form-data (`sendPhoto` o `sendDocument`).
fn send_media(
    api: &str,
    token: &str,
    chat_id: i64,
    method: &str,
    field: &str,
    png: &[u8],
    caption: &str,
) -> Result<(), String> {
    let boundary = "----notybot7d1f3c9a";
    let mut body = Vec::with_capacity(png.len() + 512);
    push_field(&mut body, boundary, "chat_id", &chat_id.to_string());
    push_field(&mut body, boundary, "caption", caption);
    body.extend_from_slice(
        format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"{field}\"; \
             filename=\"captura.png\"\r\nContent-Type: image/png\r\n\r\n"
        )
        .as_bytes(),
    );
    body.extend_from_slice(png);
    body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());

    let url = format!("{}/bot{token}/{method}", api.trim_end_matches('/'));
    ureq::post(&url)
        .timeout(Duration::from_secs(60))
        .set("Content-Type", &format!("multipart/form-data; boundary={boundary}"))
        .send_bytes(&body)
        .map(|_| ())
        .map_err(|e| e.to_string().replace(token, "***"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognizes_the_screen_command() {
        for ok in ["/screen", "/SCREEN", "/screen@NotyBot_bot", "/screen ahora", "  /screen"] {
            assert!(is_screen_command(ok), "{ok}");
        }
        for no in ["", "screen", "/screens", "/scree", "hola /screen", "/ayuda"] {
            assert!(!is_screen_command(no), "{no}");
        }
    }

    #[test]
    fn menu_keeps_existing_commands_and_adds_screen_once() {
        let existing = serde_json::json!([{"command": "start", "description": "Inicio"}]);
        let list = menu_with_screen(&existing).unwrap();
        assert_eq!(list.as_array().unwrap().len(), 2);
        assert_eq!(list[0]["command"], "start");
        assert_eq!(list[1]["command"], "screen");
        assert!(menu_with_screen(&list).is_none());
        assert_eq!(menu_with_screen(&serde_json::json!({})).unwrap().as_array().unwrap().len(), 1);
    }

    #[test]
    fn only_watched_folders_and_their_children_match() {
        let roots = vec!["C:\\W\\Sim Test".to_string(), "\\\\SERVER\\Share\\Entrada".to_string()];
        for p in ["C:\\W\\Sim Test", "C:\\W\\Sim Test\\Casos", "c:/w/sim test/x", "\\\\SERVER\\Share\\Entrada\\2026"] {
            assert!(inside_roots(p, &roots), "{p}");
        }
        for p in ["C:\\W\\Sim Test2", "C:\\W", "C:\\Otra", "\\\\SERVER\\Share", ""] {
            assert!(!inside_roots(p, &roots), "{p}");
        }
    }

    fn telegram(request: &str) -> (u16, String) {
        let body = if request.contains("getUpdates") {
            r#"{"result":[{"update_id":5,"message":{"chat":{"id":9},"text":"/screen"}},{"update_id":6}]}"#
        } else if request.contains("getMyCommands") {
            r#"{"result":[{"command":"start","description":"Inicio"}]}"#
        } else {
            r#"{"ok":true}"#
        };
        (200, body.to_string())
    }

    #[test]
    fn reads_updates_from_telegram() {
        let mock = crate::testserver::Mock::start(telegram);
        let u = fetch_updates(&mock.url, "1:a", 3, 0).unwrap();
        assert_eq!(u.len(), 2);
        assert_eq!((u[0].id, u[0].chat_id, u[0].text.as_str()), (5, 9, "/screen"));
        assert_eq!((u[1].id, u[1].chat_id), (6, 0));
        assert!(mock.log().contains("offset=3"));
    }

    #[test]
    fn registers_the_command_without_removing_others() {
        let mock = crate::testserver::Mock::start(telegram);
        register_menu(&mock.url, "1:a").unwrap();
        let log = mock.log();
        assert!(log.contains("setMyCommands"), "{log}");
        assert!(log.contains("start") && log.contains("screen"), "{log}");
    }

    #[test]
    fn uploads_a_capture_as_multipart() {
        let mock = crate::testserver::Mock::start(telegram);
        send_media(&mock.url, "1:a", 9, "sendPhoto", "photo", b"PNGDATA", "carpeta").unwrap();
        let log = mock.log();
        assert!(log.contains("sendPhoto") && log.contains("PNGDATA") && log.contains("carpeta"), "{log}");
    }

    #[test]
    fn network_errors_never_show_the_token() {
        let err = fetch_updates("http://127.0.0.1:1", "1:secreto", 0, 0).err().unwrap();
        assert!(!err.contains("secreto"), "{err}");
    }
}

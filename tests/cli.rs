//! Arranque del ejecutable: errores de configuración y `--test`.

#[allow(dead_code)]
#[path = "../src/testserver.rs"]
mod testserver;

use std::fs;
use std::process::{Command, Output};

/// Ejecuta NotyBot dentro de una carpeta temporal con esa configuración.
fn run(config: Option<&str>, args: &[&str]) -> (Output, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    if let Some(c) = config {
        fs::write(dir.path().join("config.toml"), c).unwrap();
    }
    let out = Command::new(env!("CARGO_BIN_EXE_notybot"))
        .args(args)
        .current_dir(dir.path())
        .env_remove("TELEGRAM_TOKEN")
        .output()
        .unwrap();
    (out, dir)
}

fn fails_with(config: Option<&str>, expected: &str) {
    let (out, _dir) = run(config, &["--quiet"]);
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success());
    assert!(err.contains(expected), "{err}");
}

const SCHEDULE: &str = "[schedule]\ntimezone_offset='-04:00'\nstart='09:00'\nend='18:00'\ndays=['mon']\n";

#[test]
fn reports_a_missing_or_invalid_config() {
    fails_with(None, "no se pudo leer");
    fails_with(Some("esto no es toml ="), "config inválida");
}

#[test]
fn requires_a_token() {
    fails_with(Some(&format!("[telegram]\nchat_id=1\n{SCHEDULE}")), "falta el token");
}

#[test]
fn requires_at_least_one_folder() {
    fails_with(Some(&format!("[telegram]\ntoken='1:a'\nchat_id=1\n{SCHEDULE}")), "[[watch]]");
}

#[test]
fn test_flag_sends_a_message_and_exits() {
    let mock = testserver::Mock::start(|_| (200, r#"{"ok":true}"#.into()));
    let config = format!("[telegram]\ntoken='1:a'\nchat_id=42\napi_base='{}'\n{SCHEDULE}", mock.url);
    let (out, dir) = run(Some(&config), &["--test"]);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    assert!(mock.log().contains("chat_id=42"), "{}", mock.log());
    let log = fs::read_to_string(dir.path().join("notybot.log")).unwrap();
    assert!(log.contains("mensaje de prueba enviado"), "{log}");
}

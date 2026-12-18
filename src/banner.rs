//! Pantalla de arranque retro: logo en píxeles, nombre en bloques y colores
//! de la paleta Rust. También prepara la consola (colores ANSI, título e
//! ícono de la ventana) y decide si el log sale en color.
//!
//! Se omite con `--quiet` (el VBS lo usa porque la consola va oculta) y no
//! dibuja nada si la salida no es una consola.

use std::io::{IsTerminal, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::{env, thread, time::Duration};

/// ¿La consola admite colores? Lo fija `init`; lo lee el log.
pub static COLOR: AtomicBool = AtomicBool::new(false);

pub type Rgb = (u8, u8, u8);
pub const RUST: Rgb = (247, 76, 0);
pub const CREAM: Rgb = (245, 239, 230);
pub const DIM: Rgb = (140, 130, 120);
pub const AMBER: Rgb = (255, 176, 0);
pub const RED: Rgb = (255, 95, 86);

/// Símbolo del logo (N con punto de aviso), 22 x 24 píxeles.
/// `N` = letra, `o` = punto naranja.
const LOGO: [&str; 24] = [
    ".................ooo..",
    "................ooooo.",
    "...............ooooooo",
    "NNNN...........ooooooo",
    "NNNNN..........ooooooo",
    "NNNNNN..........ooooo.",
    "NNNNNNN..........ooo..",
    "NNNNNNN.......NN......",
    "NNNNNNNN......NNNN....",
    "NNNNNNNNN.....NNNNN...",
    "NNNNNNNNNN....NNNNN...",
    "NNNNNNNNNN....NNNNN...",
    "NNNNN.NNNNN...NNNNN...",
    "NNNNN.NNNNNN..NNNNN...",
    "NNNNN..NNNNNN.NNNNN...",
    "NNNNN...NNNNN.NNNNN...",
    "NNNNN....NNNNNNNNNN...",
    "NNNNN....NNNNNNNNNN...",
    "NNNNN.....NNNNNNNNN...",
    "NNNNN......NNNNNNNN...",
    "NNNNN.......NNNNNNN...",
    "NNNNN.......NNNNNNN...",
    "NNNNN........NNNNNN...",
    "NNNNN.........NNNNN...",
];

/// Letras del nombre, 5 x 7 píxeles.
fn glyph(c: char) -> [&'static str; 7] {
    match c {
        'N' => ["X...X", "XX..X", "X.X.X", "X..XX", "X...X", "X...X", "X...X"],
        'O' => [".XXX.", "X...X", "X...X", "X...X", "X...X", "X...X", ".XXX."],
        'T' => ["XXXXX", "..X..", "..X..", "..X..", "..X..", "..X..", "..X.."],
        'Y' => ["X...X", "X...X", ".X.X.", "..X..", "..X..", "..X..", "..X.."],
        'B' => ["XXXX.", "X...X", "X...X", "XXXX.", "X...X", "X...X", "XXXX."],
        _ => ["....."; 7],
    }
}

fn fg(c: Rgb) -> String {
    format!("\x1b[38;2;{};{};{}m", c.0, c.1, c.2)
}
fn bg(c: Rgb) -> String {
    format!("\x1b[48;2;{};{};{}m", c.0, c.1, c.2)
}
pub const RESET: &str = "\x1b[0m";

pub fn paint(c: Rgb, s: &str) -> String {
    format!("{}{s}{RESET}", fg(c))
}

/// Convierte una cuadrícula de píxeles en filas de texto con medios bloques:
/// cada fila de texto lleva dos filas de píxeles.
pub fn pixel_rows(grid: &[Vec<Option<Rgb>>]) -> Vec<String> {
    let width = grid.iter().map(Vec::len).max().unwrap_or(0);
    let at = |r: usize, c: usize| grid.get(r).and_then(|row| row.get(c)).copied().flatten();
    (0..grid.len())
        .step_by(2)
        .map(|r| {
            let mut line = String::new();
            for c in 0..width {
                match (at(r, c), at(r + 1, c)) {
                    (None, None) => line.push(' '),
                    (Some(t), None) => line.push_str(&format!("{}▀{RESET}", fg(t))),
                    (None, Some(b)) => line.push_str(&format!("{}▄{RESET}", fg(b))),
                    (Some(t), Some(b)) if t == b => line.push_str(&format!("{}█{RESET}", fg(t))),
                    (Some(t), Some(b)) => line.push_str(&format!("{}{}▀{RESET}", fg(t), bg(b))),
                }
            }
            line
        })
        .collect()
}

fn logo_grid() -> Vec<Vec<Option<Rgb>>> {
    LOGO.iter()
        .map(|row| {
            row.chars()
                .map(|ch| match ch {
                    'N' => Some(CREAM),
                    'o' => Some(RUST),
                    _ => None,
                })
                .collect()
        })
        .collect()
}

/// "NOTYBOT": NOTY en crema, BOT en naranja. 8 filas de píxeles (7 + 1 vacía).
fn word_grid() -> Vec<Vec<Option<Rgb>>> {
    let mut grid = vec![Vec::new(); 8];
    for (i, ch) in "NOTYBOT".chars().enumerate() {
        let color = if i < 4 { CREAM } else { RUST };
        let g = glyph(ch);
        for (r, row) in grid.iter_mut().enumerate() {
            if i > 0 {
                row.push(None);
            }
            for x in 0..5 {
                let on = r < 7 && g[r].as_bytes()[x] == b'X';
                row.push(on.then_some(color));
            }
        }
    }
    grid
}

fn pause(ms: u64) {
    thread::sleep(Duration::from_millis(ms));
}

fn emit(s: &str) {
    let mut o = std::io::stdout();
    let _ = o.write_all(s.as_bytes());
    let _ = o.flush();
}

/// Prepara la consola: colores ANSI, título e ícono. Llamar una vez al inicio.
pub fn init() {
    let forced = env::var_os("NOTYBOT_FORCE_COLOR").is_some(); // para capturas
    if env::var_os("NO_COLOR").is_some() || !(forced || std::io::stdout().is_terminal()) {
        return;
    }
    if forced || term::enable_ansi() {
        COLOR.store(true, Ordering::Relaxed);
        emit("\x1b]0;NotyBot\x07");
    }
    term::set_title("NotyBot");
    term::set_window_icon();
}

/// Dibuja la pantalla de arranque con efecto de escaneo y máquina de escribir.
pub fn show(version: &str) {
    if !COLOR.load(Ordering::Relaxed) {
        println!("NotyBot v{version}");
        return;
    }
    let logo = pixel_rows(&logo_grid());
    let word = pixel_rows(&word_grid());
    let subtitle = "Vigilante de carpetas · avisos por Telegram";
    let hint = format!("v{version}   Ctrl+C para detener");

    emit("\x1b[?25l\x1b[2J\x1b[H\n"); // oculta el cursor y limpia
    for (i, left) in logo.iter().enumerate() {
        emit(&format!("  {left}    "));
        match i {
            3..=6 => emit(&word[i - 3]),
            8 => {
                for ch in subtitle.chars() {
                    emit(&paint(CREAM, &ch.to_string()));
                    pause(12);
                }
            }
            9 => emit(&paint(DIM, &hint)),
            _ => {}
        }
        emit("\n");
        pause(45);
    }
    emit(&format!("\n  {}\n", paint(DIM, &"─".repeat(60))));
    // cursor de terminal antiguo parpadeando antes de empezar
    for _ in 0..2 {
        emit(&format!("\r  {} ", paint(RUST, "▌")));
        pause(220);
        emit("\r    ");
        pause(180);
    }
    emit("\r\x1b[?25h\n");
}

/// Color del texto de una línea de log según su contenido.
pub fn log_color(msg: &str) -> Option<Rgb> {
    let m = msg.to_lowercase();
    if m.contains("error") || m.contains("fallo") || m.contains("no se pudo") {
        Some(RED)
    } else if m.contains("no accesible") || m.contains("se detuvo") {
        Some(AMBER)
    } else if m.contains("aviso enviado") || m.contains("captura(s) enviada") {
        Some(RUST)
    } else {
        None
    }
}

#[cfg(windows)]
mod term {
    use std::ffi::c_void;
    use std::ptr::null;

    type Handle = *mut c_void;

    #[link(name = "kernel32")]
    extern "system" {
        fn GetStdHandle(n: u32) -> Handle;
        fn GetConsoleMode(h: Handle, mode: *mut u32) -> i32;
        fn SetConsoleMode(h: Handle, mode: u32) -> i32;
        fn GetConsoleWindow() -> Handle;
        fn GetModuleHandleW(name: *const u16) -> Handle;
        fn SetConsoleTitleW(title: *const u16) -> i32;
    }

    #[link(name = "user32")]
    extern "system" {
        fn LoadIconW(inst: Handle, name: *const u16) -> Handle;
        fn SendMessageW(h: Handle, msg: u32, wparam: usize, lparam: isize) -> isize;
    }

    const STD_OUTPUT_HANDLE: u32 = 0xFFFF_FFF5; // (DWORD)-11
    const ENABLE_VIRTUAL_TERMINAL_PROCESSING: u32 = 0x0004;
    const WM_SETICON: u32 = 0x0080;

    /// Activa los códigos de color ANSI (consolas clásicas de Windows).
    pub fn enable_ansi() -> bool {
        // SAFETY: llamadas simples a la API de consola con un handle propio.
        unsafe {
            let h = GetStdHandle(STD_OUTPUT_HANDLE);
            let mut mode = 0u32;
            if h.is_null() || GetConsoleMode(h, &mut mode) == 0 {
                return false;
            }
            SetConsoleMode(h, mode | ENABLE_VIRTUAL_TERMINAL_PROCESSING) != 0
        }
    }

    pub fn set_title(title: &str) {
        let w: Vec<u16> = title.encode_utf16().chain(Some(0)).collect();
        // SAFETY: `w` termina en 0 y vive durante la llamada.
        unsafe {
            SetConsoleTitleW(w.as_ptr());
        }
    }

    /// Pone el ícono del exe (recurso 1) en la ventana de la consola. En
    /// Windows Terminal el ícono de la pestaña lo decide el perfil y esto no
    /// tiene efecto; en la consola clásica sí.
    pub fn set_window_icon() {
        // SAFETY: recurso 1 = ícono incrustado por build.rs; si falta, LoadIconW devuelve null.
        unsafe {
            let hwnd = GetConsoleWindow();
            if hwnd.is_null() {
                return;
            }
            let icon = LoadIconW(GetModuleHandleW(null()), std::ptr::without_provenance::<u16>(1));
            if icon.is_null() {
                return;
            }
            SendMessageW(hwnd, WM_SETICON, 0, icon as isize); // pequeño
            SendMessageW(hwnd, WM_SETICON, 1, icon as isize); // grande
        }
    }
}

#[cfg(not(windows))]
mod term {
    pub fn enable_ansi() -> bool {
        true
    }
    pub fn set_title(_: &str) {}
    pub fn set_window_icon() {}
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn logo_grid_is_well_formed() {
        assert_eq!(LOGO.len() % 2, 0, "alto par para medios bloques");
        let w = LOGO[0].len();
        assert!(LOGO.iter().all(|r| r.len() == w));
        assert!(LOGO.iter().all(|r| r.chars().all(|c| matches!(c, 'N' | 'o' | '.'))));
        assert!(LOGO.iter().any(|r| r.contains('o')), "lleva el punto naranja");
    }

    #[test]
    fn half_blocks_cover_all_combinations() {
        let a = Some(CREAM);
        let b = Some(RUST);
        let rows = pixel_rows(&[vec![None, a, None, a, a], vec![None, None, a, a, b]]);
        assert_eq!(rows.len(), 1);
        let line = &rows[0];
        assert!(line.starts_with(' '));
        assert!(line.contains('▀'));
        assert!(line.contains('▄'));
        assert!(line.contains('█'));
        // dos colores distintos: medio bloque con fondo
        assert!(line.contains("48;2;247;76;0"));
    }

    #[test]
    fn word_has_five_columns_per_letter_and_gaps() {
        let g = word_grid();
        assert_eq!(g.len(), 8);
        assert!(g.iter().all(|r| r.len() == 7 * 5 + 6));
        assert!(g[7].iter().all(Option::is_none), "fila de relleno vacía");
        // la N empieza con columna izquierda llena
        assert!(g[0][0].is_some() && g[6][0].is_some());
    }

    #[test]
    fn word_rows_fit_next_to_the_logo_in_80_columns() {
        let visible = |s: &str| {
            let mut n = 0;
            let mut esc = false;
            for ch in s.chars() {
                if ch == '\x1b' {
                    esc = true;
                } else if esc {
                    if ch == 'm' {
                        esc = false;
                    }
                } else {
                    n += 1;
                }
            }
            n
        };
        let logo = pixel_rows(&logo_grid());
        let word = pixel_rows(&word_grid());
        assert_eq!(logo.len(), 12);
        assert_eq!(word.len(), 4);
        assert!(2 + visible(&logo[0]) + 4 + visible(&word[0]) <= 80);
    }

    #[test]
    fn log_colors_follow_the_message() {
        assert_eq!(log_color("error: algo"), Some(RED));
        assert_eq!(log_color("fallo al enviar"), Some(RED));
        assert_eq!(log_color("carpeta no accesible, se reintenta"), Some(AMBER));
        assert_eq!(log_color("aviso enviado (1 novedades)"), Some(RUST));
        assert_eq!(log_color("iniciado, vigilando 1 carpeta(s)"), None);
    }
}

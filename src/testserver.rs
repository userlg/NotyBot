//! Servidor HTTP mínimo para las pruebas: responde lo que se le pide y guarda
//! cada petición recibida (línea de petición + cuerpo).

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};
use std::thread;

pub struct Mock {
    pub url: String,
    pub requests: Arc<Mutex<Vec<String>>>,
}

impl Mock {
    /// `reply` recibe la línea de petición y devuelve (estado, cuerpo JSON).
    pub fn start(reply: fn(&str) -> (u16, String)) -> Mock {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let requests = Arc::new(Mutex::new(Vec::new()));
        let seen = requests.clone();
        thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let mut reader = BufReader::new(stream);
                let mut head = String::new();
                if reader.read_line(&mut head).is_err() {
                    continue;
                }
                let mut length = 0;
                loop {
                    let mut line = String::new();
                    if reader.read_line(&mut line).is_err() || line.trim().is_empty() {
                        break;
                    }
                    if let Some(v) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                        length = v.trim().parse().unwrap_or(0);
                    }
                }
                let mut body = vec![0; length];
                let _ = reader.read_exact(&mut body);
                seen.lock().unwrap().push(format!("{}\n{}", head.trim(), String::from_utf8_lossy(&body)));
                let (status, text) = reply(head.trim());
                let _ = write!(
                    reader.get_mut(),
                    "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{text}",
                    text.len()
                );
            }
        });
        Mock { url, requests }
    }

    pub fn log(&self) -> String {
        self.requests.lock().unwrap().join("\n---\n")
    }
}

//! Incrusta el ícono y los datos de versión en notybot.exe (solo en Windows).
fn main() {
    println!("cargo:rerun-if-changed=assets/notybot.ico");
    println!("cargo:rerun-if-changed=build.rs");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let mut res = winresource::WindowsResource::new();
        res.set_icon("assets/notybot.ico");
        res.set("ProductName", "NotyBot");
        res.set("FileDescription", "NotyBot: avisos de archivos nuevos por Telegram");
        res.compile().expect("no se pudo incrustar el ícono (¿falta el Windows SDK?)");
    }
}

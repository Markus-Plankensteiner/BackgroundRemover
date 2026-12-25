#![windows_subsystem = "windows"]

use background_remover::{app, settings, winutil};
use std::path::PathBuf;

fn main() {
    // There is no console, so leave a trace that a bug report can include.
    std::panic::set_hook(Box::new(|info| {
        let text = format!("{} {} {}: {info}\r\n", winutil::timestamp(), settings::APP, env!("CARGO_PKG_VERSION"));
        let file = settings::data_dir().join("errors.log");
        let _ = std::fs::create_dir_all(settings::data_dir());
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&file) {
            use std::io::Write;
            let _ = f.write_all(text.as_bytes());
        }
        if std::thread::current().name() == Some("main") {
            winutil::message_box(settings::APP, &format!("The program has to close because of an internal error. Details are in {}", file.display()));
        }
    }));
    // Pictures dropped on the program's icon arrive as arguments.
    let files: Vec<PathBuf> = std::env::args_os().skip(1).map(PathBuf::from).filter(|p| p.is_file()).collect();
    if let Err(e) = app::run(files) {
        winutil::message_box(settings::APP, &format!("The program could not start: {e:#}"));
    }
}

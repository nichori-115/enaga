// Prevents an additional console window on Windows in release builds.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    if std::env::args().any(|a| a == "--mt-worker") {
        enaga_lib::mt_worker::run_worker_stdio();
        return;
    }
    if let Some(code) = enaga_lib::outside::run(&std::env::args().skip(1).collect::<Vec<_>>()) {
        std::process::exit(code);
    }
    enaga_lib::run();
}

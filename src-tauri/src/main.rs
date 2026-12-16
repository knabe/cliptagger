// Prevents additional console window on Windows in release, DO NOT REMOVE!!
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    let args: Vec<std::ffi::OsString> = std::env::args_os().collect();
    // A known command (or --help) runs the command-line tool and never touches Tauri or AppKit.
    // Anything else, such as the -psn_... Finder passes, opens the app.
    if cliptagger_lib::cli::is_cli(&args) {
        std::process::exit(cliptagger_lib::cli::run(args));
    }
    cliptagger_lib::run()
}

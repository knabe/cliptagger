// Prevents additional console window on Windows in release, DO NOT REMOVE!!
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    let args: Vec<std::ffi::OsString> = std::env::args_os().collect();
    // A command, right or mistyped, or an option such as --help runs the command-line tool and never touches Tauri or AppKit.
    // No arguments, or others such as the -psn_... Finder passes, opens the app.
    if cliptagger_lib::cli::is_cli(&args) {
        std::process::exit(cliptagger_lib::cli::run(args));
    }
    cliptagger_lib::run()
}

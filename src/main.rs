#![cfg_attr(not(debug_assertions), windows_subsystem = "console")]

mod cli;
mod gui;
mod nstool;
mod pipeline;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();

    let force_gui = args.iter().any(|a| a == "--gui");
    let force_cli = args.iter().any(|a| a == "--cli");
    let cli_mode = force_cli || (!args.is_empty() && !force_gui);

    if cli_mode {
        std::process::exit(cli::main_cli(args));
    }

    // `--gui file1 file2 ...` opens the window with the dumps already queued.
    let initial: Vec<std::path::PathBuf> = args
        .into_iter()
        .filter(|a| a != "--gui")
        .map(std::path::PathBuf::from)
        .filter(|p| p.is_file())
        .collect();

    #[cfg(windows)]
    hide_console();

    gui::run(initial);
}

#[cfg(windows)]
fn hide_console() {
    #[link(name = "kernel32")]
    extern "system" {
        fn GetConsoleWindow() -> *mut core::ffi::c_void;
    }
    #[link(name = "user32")]
    extern "system" {
        fn ShowWindow(hwnd: *mut core::ffi::c_void, cmd: i32) -> i32;
    }

    unsafe {
        let handle = GetConsoleWindow();
        if !handle.is_null() {
            // SW_HIDE
            ShowWindow(handle, 0);
        }
    }
}

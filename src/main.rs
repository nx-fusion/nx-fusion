// Windows: GUI subsystem, so double-clicking the exe never flashes a console.
// CLI mode attaches to the parent console instead (see `attach_console`).
#![cfg_attr(windows, windows_subsystem = "windows")]

mod cli;
mod download;
mod gui;
mod nstool;
mod pipeline;
mod probe;
mod settings;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();

    let force_gui = args.iter().any(|a| a == "--gui");
    let force_cli = args.iter().any(|a| a == "--cli");
    let cli_mode = force_cli || (!args.is_empty() && !force_gui);

    if cli_mode {
        #[cfg(windows)]
        attach_console();
        std::process::exit(cli::main_cli(args));
    }

    // `--gui file1 file2 ...` opens the window with the dumps already queued.
    let initial: Vec<std::path::PathBuf> = args
        .into_iter()
        .filter(|a| a != "--gui")
        .map(std::path::PathBuf::from)
        .filter(|p| p.is_file())
        .collect();

    gui::run(initial);
}

/// A GUI-subsystem process does not own a console, but when it is started from
/// cmd/PowerShell/Windows Terminal the parent console exists. Attaching to it
/// makes `println!` / `eprintln!` work for `--cli` without ever showing a
/// window when the GUI is launched normally.
#[cfg(windows)]
fn attach_console() {
    #[link(name = "kernel32")]
    extern "system" {
        fn AttachConsole(process_id: u32) -> i32;
    }

    unsafe {
        // ATTACH_PARENT_PROCESS
        let _ = AttachConsole(0xFFFF_FFFF);
    }
}

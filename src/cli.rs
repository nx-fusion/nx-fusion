//! Command line mode: same engine, no window.

use crate::pipeline::{self, Config, Event};
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;

const HELP: &str = r#"NX Fusion - merge a Switch base game, updates and add-ons into one tree.

USAGE
  nx-fusion --cli -b <base.xci|base.nsp> [-u <update.nsp>]... [-a <addon.nsp>]... -o <folder>
              [--auto-name] [--work <dir>] [--separate-addons] [--atmosphere] [--zip]
              [--no-verify] [--keep-temp] [--force] [--nstool <path>] [--keys <path>]

OUTPUT
  <folder>/exefs/          always
  <folder>/romfs/          always
  <folder>/contents/<TITLEID>/exefs|romfs/   with --atmosphere (Atmosphere / BotW mod layout)
  <folder>/aoc1/, <folder>/aoc2/, ...          with --separate-addons
  <folder>/<title>+v<version>+<add-on>.zip   with --zip

  With --auto-name, -o is the parent folder and the final folder is named
  after the game, e.g. .../the-legend-of-zelda-breath-of-the-wild/.

NOTES
  Inputs are classified from their own metadata, so order does not matter:
  the base is the Application, updates are Patches, add-ons are AddOnContent.
  Newest version of each title wins.

  Needs nstool next to this program (or in bin/), and prod.keys in switch/
  (or next to the program). Use --nstool / --keys to override.

  Use only with games and keys you own.
"#;

struct Args {
    cfg: Config,
}

fn parse(argv: &[String]) -> Result<Option<Args>, String> {
    let mut cfg = Config {
        verify: true,
        force: false,
        ..Default::default()
    };
    cfg.cancel = Arc::new(AtomicBool::new(false));

    let mut i = 0;
    while i < argv.len() {
        let arg = argv[i].as_str();
        let mut next = |name: &str| -> Result<String, String> {
            i += 1;
            argv.get(i)
                .cloned()
                .ok_or_else(|| format!("{name} needs a value"))
        };
        match arg {
            "--cli" | "--gui" => {}
            "-h" | "--help" | "help" => return Ok(None),
            "-b" | "--base" => cfg.base.push(PathBuf::from(next(arg)?)),
            "-u" | "--update" => cfg.updates.push(PathBuf::from(next(arg)?)),
            "-a" | "--addon" | "--dlc" => cfg.addons.push(PathBuf::from(next(arg)?)),
            "-o" | "--out" => cfg.out = PathBuf::from(next(arg)?),
            "--auto-name" => cfg.auto_name = true,
            "--work" | "--temp" => cfg.work = Some(PathBuf::from(next(arg)?)),
            "--nstool" => cfg.nstool = Some(PathBuf::from(next(arg)?)),
            "--keys" => cfg.keys = Some(PathBuf::from(next(arg)?)),
            "--separate-addons" | "--savage" => cfg.separate_addons = true,
            "--atmosphere" | "--sd" | "--contents" => cfg.atmosphere = true,
            "--zip" => cfg.zip = true,
            "--no-verify" => cfg.verify = false,
            "--keep-temp" => cfg.keep_temp = true,
            "--force" => cfg.force = true,
            other => {
                // Bare paths are accepted too: first one is the base if none set.
                let p = PathBuf::from(other);
                if p.is_file() {
                    if cfg.base.is_empty() {
                        cfg.base.push(p);
                    } else {
                        cfg.updates.push(p);
                    }
                } else {
                    return Err(format!("unknown argument: {other}"));
                }
            }
        }
        i += 1;
    }

    Ok(Some(Args { cfg }))
}

pub fn main_cli(argv: Vec<String>) -> i32 {
    if argv.iter().any(|a| a == "--version" || a == "-V") {
        println!("nx-fusion {}", env!("CARGO_PKG_VERSION"));
        return 0;
    }

    let parsed = match parse(&argv) {
        Ok(Some(a)) => a,
        Ok(None) => {
            print!("{HELP}");
            return 0;
        }
        Err(e) => {
            eprintln!("error: {e}\n\n{HELP}");
            return 2;
        }
    };

    println!("NX Fusion {} - merging dump", env!("CARGO_PKG_VERSION"));
    let sink = |event: Event| match event {
        Event::Stage(s) => println!("\n==> {s}"),
        Event::Log(l) => println!("{l}"),
        Event::Progress { done, total, .. } => {
            if total > 0 {
                print!("\r    {done}/{total} files ({:.0}%)   ", done as f64 * 100.0 / total as f64);
                use std::io::Write;
                let _ = std::io::stdout().flush();
            }
        }
        Event::Finished(_) | Event::Failed(_) => {}
    };

    match pipeline::run(&parsed.cfg, &sink) {
        Ok(report) => {
            println!("\n");
            println!("DONE  {}", report.out_dir.display());
            if !report.title_name.is_empty() {
                println!("  name     : {}", report.title_name);
            }
            println!("  title    : {}", report.title_id);
            println!("  version  : {}", report.version);
            println!("  base     : {}", report.base_label);
            if !report.update_label.is_empty() {
                println!("  update   : {}", report.update_label);
            }
            for addon in &report.addons {
                println!("  add-on   : {addon}");
            }
            for extra in &report.extras {
                println!("  extra    : {extra}");
            }
            println!(
                "  files    : {} exefs, {} romfs ({:.2} GiB)",
                report.exefs_files,
                report.romfs_files,
                report.bytes as f64 / 1024.0 / 1024.0 / 1024.0
            );
            println!("  time     : {:.1}s", report.seconds);
            0
        }
        Err(e) => {
            println!("\n");
            eprintln!("FAILED: {e}");
            1
        }
    }
}

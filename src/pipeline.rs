//! The merge engine: unpack -> classify -> reconstruct -> overlay DLC -> verify -> package.

use crate::nstool::{parse_cnmt, parse_fstree, parse_nca_info, Cnmt, Nstool, NcaInfo};
use crate::probe::{slug, Probe};
use crate::settings;
use std::collections::HashSet;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Instant;

// ---------------------------------------------------------------------------
// Public configuration / events
// ---------------------------------------------------------------------------

#[derive(Clone, Default)]
pub struct Config {
    pub base: Vec<PathBuf>,
    pub updates: Vec<PathBuf>,
    pub addons: Vec<PathBuf>,
    /// Output folder, or the folder that will contain the auto-named output.
    pub out: PathBuf,
    /// When true, `out` is the parent and the final folder is named after the game.
    pub auto_name: bool,
    /// Temporary work folder. `None` = the OS temp folder.
    pub work: Option<PathBuf>,
    pub nstool: Option<PathBuf>,
    pub keys: Option<PathBuf>,
    /// Also write `contents/<TITLEID>/exefs|romfs` (Atmosphere / emulator mods, BotW style).
    pub atmosphere: bool,
    /// Write each DLC to its own `aoc1`, `aoc2`, ... folder instead of
    /// overlaying it into `romfs/` (the Savage Wind / build-pipeline layout).
    pub separate_addons: bool,
    /// Also write a single .zip of the merged tree.
    pub zip: bool,
    pub verify: bool,
    pub keep_temp: bool,
    pub force: bool,
    pub cancel: Arc<AtomicBool>,
}

#[derive(Clone, Debug, Default)]
pub struct Report {
    pub out_dir: PathBuf,
    pub title_id: String,
    pub title_name: String,
    pub version: u64,
    pub exefs_files: u64,
    pub romfs_files: u64,
    pub bytes: u64,
    pub base_label: String,
    pub update_label: String,
    pub addons: Vec<String>,
    pub seconds: f64,
    pub extras: Vec<String>,
}

pub enum Event {
    Stage(String),
    Log(String),
    Progress { done: u64, total: u64, label: String },
    Finished(Report),
    Failed(String),
}

pub type Sink<'a> = &'a dyn Fn(Event);

fn log(sink: Sink, msg: impl Into<String>) {
    sink(Event::Log(msg.into()));
}

fn stage(sink: Sink, msg: impl Into<String>) {
    sink(Event::Stage(msg.into()));
}

// ---------------------------------------------------------------------------
// Small filesystem helpers
// ---------------------------------------------------------------------------

fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(rd) = fs::read_dir(dir) else { return };
    for entry in rd.flatten() {
        let path = entry.path();
        match entry.file_type() {
            Ok(ft) if ft.is_dir() => walk(&path, out),
            Ok(ft) if ft.is_file() => out.push(path),
            _ => {}
        }
    }
}

fn files_in(dir: &Path) -> Vec<PathBuf> {
    let mut v = Vec::new();
    walk(dir, &mut v);
    v
}

/// Lowercased, forward-slash relative paths of every file in `dir`.
fn set_in(dir: &Path) -> HashSet<String> {
    let mut set = HashSet::new();
    for f in files_in(dir) {
        if let Ok(rel) = f.strip_prefix(dir) {
            set.insert(rel.to_string_lossy().replace('\\', "/").to_lowercase());
        }
    }
    set
}

fn dir_bytes(dir: &Path) -> u64 {
    files_in(dir)
        .iter()
        .filter_map(|p| fs::metadata(p).ok())
        .map(|m| m.len())
        .sum()
}

/// True when a folder contains only artifacts this app writes, so replacing it
/// cannot destroy unrelated user data.
fn only_previous_output(dir: &Path, zip_prefix: &str) -> bool {
    let Ok(rd) = fs::read_dir(dir) else {
        return false;
    };
    for entry in rd.flatten() {
        let name = entry.file_name().to_string_lossy().to_lowercase();
        let aoc = name
            .strip_prefix("aoc")
            .map(|n| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()))
            .unwrap_or(false);
        let known = name == "exefs"
            || name == "romfs"
            || name == "contents"
            || name == ".nxfusion-work"
            || aoc
            || (name.starts_with("merged_") && name.ends_with(".zip"))
            || (name.starts_with(zip_prefix) && name.ends_with(".zip"));
        if !known {
            return false;
        }
    }
    true
}

fn prepare_output(out: &Path, zip_prefix: &str, force: bool, sink: Sink) -> Result<(), String> {
    if out.exists() {
        let empty = fs::read_dir(out)
            .map(|mut rd| rd.next().is_none())
            .unwrap_or(false);
        if !empty {
            if force {
                log(sink, format!("==> Cleaning {}", out.display()));
                fs::remove_dir_all(out)
                    .map_err(|e| format!("cannot clean {}: {e}", out.display()))?;
            } else if only_previous_output(out, zip_prefix) {
                log(
                    sink,
                    format!("==> Replacing previous merged output in {}", out.display()),
                );
                for entry in fs::read_dir(out)
                    .map_err(|e| format!("cannot read {}: {e}", out.display()))?
                    .flatten()
                {
                    let path = entry.path();
                    if path.is_dir() {
                        fs::remove_dir_all(&path)
                            .map_err(|e| format!("cannot remove {}: {e}", path.display()))?;
                    } else {
                        fs::remove_file(&path)
                            .map_err(|e| format!("cannot remove {}: {e}", path.display()))?;
                    }
                }
            } else {
                return Err(format!(
                    "output folder is not empty:\n{}\nChoose an empty folder, or tick 'Overwrite output folder' in Advanced.",
                    out.display()
                ));
            }
        }
    }
    fs::create_dir_all(out).map_err(|e| format!("cannot create {}: {e}", out.display()))
}

fn human(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} B")
    } else {
        format!("{value:.2} {}", UNITS[unit])
    }
}

fn exe_dir() -> PathBuf {
    let dir = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(Path::to_path_buf))
        .unwrap_or_else(|| PathBuf::from("."));
    #[cfg(target_os = "macos")]
    if dir.ends_with("Contents/MacOS") {
        if let Some(bundle) = dir.parent().and_then(Path::parent) {
            if bundle.extension().is_some_and(|ext| ext == "app") {
                if let Some(parent) = bundle.parent() {
                    return parent.to_path_buf();
                }
            }
        }
    }
    dir
}

fn with_exe(name: &str) -> String {
    if cfg!(windows) {
        format!("{name}.exe")
    } else {
        name.to_string()
    }
}

fn on_path(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path) {
        let candidate = dir.join(name);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

fn find_nstool(cfg: &Config) -> Result<PathBuf, String> {
    if let Some(p) = &cfg.nstool {
        if p.is_file() {
            return Ok(p.clone());
        }
        return Err(format!("nstool not found at {}", p.display()));
    }

    let names = [with_exe("nstool"), "nstool".to_string()];
    let mut candidates: Vec<PathBuf> = Vec::new();
    for name in &names {
        candidates.push(exe_dir().join(name));
        candidates.push(exe_dir().join("bin").join(name));
        candidates.push(exe_dir().join("..").join("bin").join(name));
        if let Ok(cwd) = std::env::current_dir() {
            candidates.push(cwd.join(name));
            candidates.push(cwd.join("bin").join(name));
        }
    }
    for c in candidates {
        if c.is_file() {
            return Ok(fs::canonicalize(&c).unwrap_or(c));
        }
    }
    for name in &names {
        if let Some(p) = on_path(name) {
            return Ok(p);
        }
    }

    Err("nstool was not found.\nPut nstool next to nx-fusion (or in a bin/ folder), or choose it under Advanced."
        .to_string())
}

fn find_keys(cfg: &Config) -> Result<PathBuf, String> {
    if let Some(p) = &cfg.keys {
        if p.is_file() {
            return Ok(p.clone());
        }
        return Err(format!("keys file not found at {}", p.display()));
    }

    let mut candidates: Vec<PathBuf> = Vec::new();
    candidates.push(exe_dir().join("switch").join("prod.keys"));
    candidates.push(exe_dir().join("prod.keys"));
    if let Ok(cwd) = std::env::current_dir() {
        candidates.push(cwd.join("switch").join("prod.keys"));
        candidates.push(cwd.join("prod.keys"));
    }
    if let Some(home) = std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME")) {
        candidates.push(PathBuf::from(home).join(".switch").join("prod.keys"));
    }
    for c in candidates {
        if c.is_file() {
            return Ok(fs::canonicalize(&c).unwrap_or(c));
        }
    }

    Err("prod.keys was not found.\nPut it in a switch/ folder next to nx-fusion, or choose it under Advanced."
        .to_string())
}

/// Shared tool discovery for the UI and the CLI.
pub fn resolve_tools(
    nstool: Option<PathBuf>,
    keys: Option<PathBuf>,
) -> Result<(PathBuf, PathBuf), String> {
    let cfg = Config {
        nstool,
        keys,
        ..Default::default()
    };
    Ok((find_nstool(&cfg)?, find_keys(&cfg)?))
}

pub fn is_xci(path: &Path) -> bool {
    if path
        .extension()
        .map(|e| e.eq_ignore_ascii_case("xci"))
        .unwrap_or(false)
    {
        return true;
    }
    let mut buf = [0u8; 0x104];
    if let Ok(mut f) = fs::File::open(path) {
        if f.read_exact(&mut buf).is_ok() {
            return &buf[0x100..0x104] == b"HEAD";
        }
    }
    false
}

fn link_or_copy(src: &Path, dst: &Path) -> std::io::Result<()> {
    if let Some(parent) = dst.parent() {
        fs::create_dir_all(parent)?;
    }
    match fs::hard_link(src, dst) {
        Ok(()) => Ok(()),
        Err(_) => {
            fs::copy(src, dst).map(|_| ())
        }
    }
}

// ---------------------------------------------------------------------------
// Container model
// ---------------------------------------------------------------------------

#[derive(Clone)]
struct Ticket {
    rights_id: String,
    path: PathBuf,
}

struct Container {
    label: String,
    dir: PathBuf,
    ncas: Vec<PathBuf>,
    tickets: Vec<Ticket>,
    primary: Cnmt,
}

impl Container {
    fn version(&self) -> u64 {
        self.primary.version
    }
}

fn read_ticket(path: &Path) -> Option<Ticket> {
    let data = fs::read(path).ok()?;
    if data.len() < 0x2C0 {
        return None;
    }
    let hex = |bytes: &[u8]| bytes.iter().map(|b| format!("{b:02X}")).collect::<String>();
    Some(Ticket {
        rights_id: hex(&data[0x2A0..0x2B0]),
        path: path.to_path_buf(),
    })
}

struct Engine<'a> {
    cfg: &'a Config,
    nt: Nstool,
    sink: Sink<'a>,
    work: PathBuf,
    counter: AtomicU64,
}

impl<'a> Engine<'a> {
    fn cancelled(&self) -> bool {
        self.cfg.cancel.load(Ordering::Relaxed)
    }

    fn check_cancel(&self) -> Result<(), String> {
        if self.cancelled() {
            Err("cancelled".to_string())
        } else {
            Ok(())
        }
    }

    fn progress(&self, done: u64, total: u64, label: &str) {
        (self.sink)(Event::Progress {
            done,
            total,
            label: label.to_string(),
        });
    }

    fn scratch(&self, prefix: &str) -> PathBuf {
        let n = self.counter.fetch_add(1, Ordering::Relaxed);
        let dir = self.work.join(format!("{prefix}_{n}"));
        let _ = fs::create_dir_all(&dir);
        dir
    }

    // -----------------------------------------------------------------------
    // Unpack
    // -----------------------------------------------------------------------

    fn unpack(&self, input: &Path, dest: &Path) -> Result<(), String> {
        let dest_s = dest.to_string_lossy().into_owned();
        let input_s = input.to_string_lossy().into_owned();
        fs::create_dir_all(dest).ok();

        let label = format!("unpacking {}", file_label(input));
        self.progress(0, 0, &label);
        log(self.sink, format!("==> {label}"));

        let out = if is_xci(input) {
            self.nt
                .run(&["--secure", &dest_s, &input_s])
                .map_err(|e| format!("{e}\n{}", label))?
        } else {
            self.nt
                .run(&["-x", &dest_s, &input_s])
                .map_err(|e| format!("{e}\n{}", label))?
        };

        if !out.ok() {
            return Err(format!(
                "nstool could not unpack {}.\n{}",
                input.display(),
                out.tail(12)
            ));
        }
        Ok(())
    }

    // -----------------------------------------------------------------------
    // Classification
    // -----------------------------------------------------------------------

    fn load_container(&self, dir: &Path, label: String) -> Result<Container, String> {
        let ncas: Vec<PathBuf> = fs::read_dir(dir)
            .map_err(|e| format!("cannot read {}: {e}", dir.display()))?
            .flatten()
            .map(|e| e.path())
            .filter(|p| {
                p.extension()
                    .map(|e| e.eq_ignore_ascii_case("nca"))
                    .unwrap_or(false)
            })
            .collect();

        let tickets: Vec<Ticket> = fs::read_dir(dir)
            .map(|rd| {
                rd.flatten()
                    .map(|e| e.path())
                    .filter(|p| {
                        p.extension()
                            .map(|e| e.eq_ignore_ascii_case("tik"))
                            .unwrap_or(false)
                    })
                    .filter_map(|p| read_ticket(&p))
                    .collect()
            })
            .unwrap_or_default();

        let cnmt_ncas: Vec<PathBuf> = ncas
            .iter()
            .filter(|p| {
                p.file_name()
                    .map(|n| n.to_string_lossy().to_lowercase().ends_with(".cnmt.nca"))
                    .unwrap_or(false)
            })
            .cloned()
            .collect();

        let mut cnmts: Vec<Cnmt> = Vec::new();
        for cnmt_nca in &cnmt_ncas {
            let scratch = self.scratch("cnmt");
            let dir_s = scratch.to_string_lossy().into_owned();
            let nca_s = cnmt_nca.to_string_lossy().into_owned();
            let out = self.nt.run(&["-x", &dir_s, &nca_s])?;
            if !out.ok() {
                log(
                    self.sink,
                    format!("    ! could not unpack CNMT {}", file_label(cnmt_nca)),
                );
                continue;
            }
            for file in files_in(&scratch) {
                let is_cnmt = file
                    .extension()
                    .map(|e| e.eq_ignore_ascii_case("cnmt"))
                    .unwrap_or(false);
                if !is_cnmt {
                    continue;
                }
                let f_s = file.to_string_lossy().into_owned();
                let parsed = self.nt.run(&["-t", "cnmt", &f_s])?;
                if parsed.ok() {
                    let cnmt = parse_cnmt(&parsed.text);
                    if !cnmt.title_id.is_empty() {
                        cnmts.push(cnmt);
                    }
                }
            }
            let _ = fs::remove_dir_all(&scratch);
        }

        if cnmts.is_empty() {
            return Err(format!(
                "no CNMT metadata found in {}.\nThis does not look like a switchable game dump.",
                dir.display()
            ));
        }

        let primary = ["Application", "Patch", "AddOnContent"]
            .iter()
            .find_map(|kind| {
                let mut group: Vec<&Cnmt> = cnmts.iter().filter(|c| c.kind == *kind).collect();
                group.sort_by_key(|c| std::cmp::Reverse(c.version));
                group.first().map(|c| (*c).clone())
            })
            .unwrap_or_else(|| {
                let mut all = cnmts.clone();
                all.sort_by_key(|c| std::cmp::Reverse(c.version));
                all.first().cloned().unwrap_or_default()
            });

        Ok(Container {
            label,
            dir: dir.to_path_buf(),
            ncas,
            tickets,
            primary,
        })
    }

    fn nca_info(&self, path: &Path) -> Result<NcaInfo, String> {
        let p = path.to_string_lossy().into_owned();
        let out = self.nt.run(&[&p])?;
        Ok(parse_nca_info(&out.text))
    }

    fn find_content_nca(&self, dir: &Path, id: &str) -> Option<PathBuf> {
        let wanted = format!("{}.nca", id.to_lowercase());
        fs::read_dir(dir).ok()?.flatten().find_map(|e| {
            let p = e.path();
            let name = p.file_name()?.to_string_lossy().to_lowercase();
            (name == wanted).then_some(p)
        })
    }

    fn find_program_nca(&self, container: &Container, title_id: &str) -> Option<PathBuf> {
        if let Some(id) = container.primary.content_id("Program") {
            if let Some(p) = self.find_content_nca(&container.dir, &id) {
                return Some(p);
            }
        }
        let mut best: Option<(u64, PathBuf)> = None;
        for nca in &container.ncas {
            if nca
                .file_name()
                .map(|n| n.to_string_lossy().to_lowercase().ends_with(".cnmt.nca"))
                .unwrap_or(false)
            {
                continue;
            }
            let Ok(info) = self.nca_info(nca) else { continue };
            if info.content_type != "Program" {
                continue;
            }
            if !title_id.is_empty() && !info.prog_id.is_empty() && info.prog_id != title_id {
                continue;
            }
            let size = fs::metadata(nca).map(|m| m.len()).unwrap_or(0);
            if best.as_ref().map(|(s, _)| size > *s).unwrap_or(true) {
                best = Some((size, nca.clone()));
            }
        }
        best.map(|(_, p)| p)
    }

    fn ticket_for(&self, container: &Container, rights_id: &str) -> Option<PathBuf> {
        if rights_id.is_empty() {
            return None;
        }
        container
            .tickets
            .iter()
            .find(|t| t.rights_id.eq_ignore_ascii_case(rights_id))
            .map(|t| t.path.clone())
    }

    // -----------------------------------------------------------------------
    // Tree mapping
    // -----------------------------------------------------------------------

    fn expected_tree(&self, nca: &Path, tiks: &[PathBuf], basenca: Option<&Path>) -> Result<Vec<String>, String> {
        let mut args: Vec<String> = Vec::new();
        for t in tiks {
            args.push("--tik".into());
            args.push(t.to_string_lossy().into_owned());
        }
        if let Some(b) = basenca {
            args.push("--basenca".into());
            args.push(b.to_string_lossy().into_owned());
        }
        args.push("--fstree".into());
        args.push(nca.to_string_lossy().into_owned());
        let refs: Vec<&str> = args.iter().map(String::as_str).collect();

        let out = self.nt.run(&refs)?;
        if !out.ok() {
            if let Some(hint) = out.crash_hint() {
                return Err(format!(
                    "nstool crashed while reading the file tree of {}.\n{hint}\n{}",
                    nca.display(),
                    out.tail(8)
                ));
            }
            return Err(format!(
                "nstool could not read the file tree of {}.\n{}",
                nca.display(),
                out.tail(12)
            ));
        }
        if out.text.contains("not readable") {
            return Err(format!(
                "nstool could not decrypt {} (wrong or missing ticket).\n{}",
                nca.display(),
                out.tail(12)
            ));
        }
        Ok(parse_fstree(&out.text))
    }
}

/// Tickets nstool needs to read one merged Program NCA: the update ticket when
/// the update NCA is encrypted, plus the base ticket so nstool can decrypt the
/// base RomFS that the update's BKTR patch references. NSP bases carry their
/// own ticket; XCI bases are plaintext and need none.
fn tree_tickets(update_tik: Option<&PathBuf>, base_tik: Option<&PathBuf>) -> Vec<PathBuf> {
    let mut tickets: Vec<PathBuf> = Vec::new();
    if let Some(t) = update_tik {
        tickets.push(t.clone());
    }
    if let Some(t) = base_tik {
        if !tickets.iter().any(|existing| existing == t) {
            tickets.push(t.clone());
        }
    }
    tickets
}

fn file_label(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string())
}

fn tree_target(path: &str) -> Option<(bool, String)> {
    // path looks like "program:/0/main" or "publicdata:/0/Game/Map/..."
    let (prefix, rest) = path.split_once(":/")?;
    let (part, rel) = rest.split_once('/')?;
    if rel.is_empty() {
        return None;
    }
    if prefix.eq_ignore_ascii_case("program") {
        match part {
            "0" => Some((true, rel.to_string())),
            "1" => Some((false, rel.to_string())),
            _ => None,
        }
    } else if part == "0" {
        Some((false, rel.to_string()))
    } else {
        None
    }
}

// ---------------------------------------------------------------------------
// Package
// ---------------------------------------------------------------------------

/// `<title>+v<version>+<add-on>+...zip` - one token per merged DLC.
fn zip_name(folder_name: &str, version: u64, addon_labels: &[String]) -> String {
    let mut tokens = vec![folder_name.to_string(), format!("v{version}")];
    for label in addon_labels {
        let stem = Path::new(label)
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| label.clone());
        let token = slug(&stem);
        if !token.is_empty() && !tokens.iter().any(|t| t == &token) {
            tokens.push(token);
        }
    }
    let mut name = format!("{}.zip", tokens.join("+"));
    if name.len() > 180 {
        name.truncate(176);
        name.push_str(".zip");
    }
    name
}

fn zip_tree(zip_path: &Path, roots: &[(String, PathBuf)], sink: Sink) -> Result<u64, String> {
    let file = fs::File::create(zip_path).map_err(|e| format!("cannot create {}: {e}", zip_path.display()))?;
    let mut writer = zip::ZipWriter::new(file);
    let options: zip::write::SimpleFileOptions = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Stored)
        .large_file(true);

    let mut count = 0u64;
    for (name, root) in roots {
        for path in files_in(root) {
            let rel = path.strip_prefix(root).map_err(|e| e.to_string())?;
            let entry = format!("{name}/{}", rel.to_string_lossy().replace('\\', "/"));
            writer
                .start_file(entry.clone(), options)
                .map_err(|e| format!("zip: {e}"))?;
            let mut f = fs::File::open(&path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
            std::io::copy(&mut f, &mut writer).map_err(|e| format!("zip write {entry}: {e}"))?;
            count += 1;
            if count % 512 == 0 {
                sink(Event::Log(format!("    zipped {count} files...")));
            }
        }
    }
    writer.finish().map_err(|e| format!("zip finish: {e}"))?;
    Ok(count)
}

// ---------------------------------------------------------------------------
// Main pipeline
// ---------------------------------------------------------------------------

pub fn run(cfg: &Config, sink: Sink) -> Result<Report, String> {
    let started = Instant::now();

    // ---- validate input ---------------------------------------------------
    let mut inputs: Vec<PathBuf> = Vec::new();
    inputs.extend(cfg.base.iter().cloned());
    inputs.extend(cfg.updates.iter().cloned());
    inputs.extend(cfg.addons.iter().cloned());

    if inputs.is_empty() {
        return Err("Add at least the base game file.".to_string());
    }
    if cfg.out.as_os_str().is_empty() {
        return Err("Choose an output folder.".to_string());
    }
    for p in &inputs {
        if !p.is_file() {
            return Err(format!("input file not found: {}", p.display()));
        }
    }

    let nt_exe = find_nstool(cfg)?;
    let keys = find_keys(cfg)?;
    log(sink, format!("nstool : {}", nt_exe.display()));
    log(sink, format!("keys   : {}", keys.display()));

    let nt = Nstool::new(nt_exe, keys);

    // ---- temporary work folder --------------------------------------------
    let work_root = cfg
        .work
        .clone()
        .unwrap_or_else(settings::default_work_dir);
    fs::create_dir_all(&work_root).map_err(|e| {
        format!(
            "cannot create temp folder {}: {e}",
            work_root.display()
        )
    })?;
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let work = work_root.join(format!("nx-fusion-{}-{stamp}", std::process::id()));
    let _ = fs::remove_dir_all(&work);
    fs::create_dir_all(&work).map_err(|e| format!("cannot create temp folder: {e}"))?;
    log(sink, format!("temp   : {}", work.display()));

    let engine = Engine {
        cfg,
        nt,
        sink,
        work: work.clone(),
        counter: AtomicU64::new(0),
    };

    let result = run_inner(&engine, &inputs, started);

    if cfg.keep_temp {
        log(sink, format!("temp kept: {}", work.display()));
    } else {
        let _ = fs::remove_dir_all(&work);
    }

    result
}

fn run_inner(engine: &Engine, inputs: &[PathBuf], started: Instant) -> Result<Report, String> {
    let sink = engine.sink;
    let cfg = engine.cfg;

    // ---- unpack -----------------------------------------------------------
    stage(sink, "Unpacking containers");
    let mut containers: Vec<Container> = Vec::new();
    for (i, input) in inputs.iter().enumerate() {
        engine.check_cancel()?;
        let dir = engine.work.join(format!("in_{i}"));
        engine.unpack(input, &dir)?;
        let label = file_label(input);
        let container = engine.load_container(&dir, label.clone())?;
        log(
            sink,
            format!(
                "    {} -> {} v{}",
                label,
                container.primary.kind,
                container.primary.version
            ),
        );
        containers.push(container);
    }

    // ---- choose base / update / dlc ---------------------------------------
    stage(sink, "Reading metadata");
    let mut apps: Vec<&Container> = containers
        .iter()
        .filter(|c| c.primary.kind == "Application")
        .collect();
    apps.sort_by_key(|c| std::cmp::Reverse(c.version()));
    let base = *apps
        .first()
        .ok_or("No base Application found. Add the base game .xci or .nsp.")?;
    if apps.len() > 1 {
        log(sink, "    ! more than one base found, using the newest");
    }

    let base_title = base.primary.title_id.clone();
    let base_program = engine
        .find_program_nca(base, &base_title)
        .ok_or_else(|| format!("could not locate the base Program NCA in {}", base.dir.display()))?;
    let base_info = engine.nca_info(&base_program)?;
    if !base_info.prog_id.is_empty() && base_info.prog_id != base_title {
        return Err(format!(
            "base Program NCA title id {} does not match CNMT {}",
            base_info.prog_id, base_title
        ));
    }
    let base_tik = engine.ticket_for(base, &base_info.rights_id);

    let mut patches: Vec<&Container> = containers
        .iter()
        .filter(|c| c.primary.kind == "Patch")
        .filter(|c| {
            let app = if c.primary.app_id.is_empty() {
                String::new()
            } else {
                c.primary.app_id.clone()
            };
            app.is_empty() || app.eq_ignore_ascii_case(&base_title)
        })
        .collect();
    patches.sort_by_key(|c| std::cmp::Reverse(c.version()));

    for c in containers.iter().filter(|c| c.primary.kind == "Patch") {
        if c.primary.app_id.eq_ignore_ascii_case(&base_title) {
            continue;
        }
        log(
            sink,
            format!(
                "    ! ignoring update {} (it belongs to {})",
                c.label,
                if c.primary.app_id.is_empty() { "another game" } else { &c.primary.app_id }
            ),
        );
    }

    let update = patches.first().copied();

    let mut dlcs: Vec<&Container> = containers
        .iter()
        .filter(|c| c.primary.kind == "AddOnContent")
        .filter(|c| c.primary.app_id.is_empty() || c.primary.app_id.eq_ignore_ascii_case(&base_title))
        .collect();
    for c in containers.iter().filter(|c| c.primary.kind == "AddOnContent") {
        if !c.primary.app_id.is_empty() && !c.primary.app_id.eq_ignore_ascii_case(&base_title) {
            log(
                sink,
                format!("    ! ignoring add-on {} (it belongs to {})", c.label, c.primary.app_id),
            );
        }
    }
    dlcs.sort_by_key(|c| (c.primary.title_id.clone(), std::cmp::Reverse(c.version())));
    let mut chosen_addons: Vec<&Container> = Vec::new();
    for c in dlcs {
        match chosen_addons.last() {
            Some(prev) if prev.primary.title_id.eq_ignore_ascii_case(&c.primary.title_id) => {
                log(
                    sink,
                    format!("    ! add-on {} v{} superseded", c.label, c.version()),
                );
            }
            _ => chosen_addons.push(c),
        }
    }

    let version = update.map(|u| u.version()).unwrap_or(base.version());
    log(sink, "");
    log(sink, "==> Plan");
    log(
        sink,
        format!("    base   : {} ({} v{})", base.label, base_title, base.version()),
    );
    log(
        sink,
        match update {
            Some(u) => format!("    update : {} (Patch v{})", u.label, u.version()),
            None => "    update : none".to_string(),
        },
    );
    for d in &chosen_addons {
        log(
            sink,
            format!("    add-on : {} ({} v{})", d.label, d.primary.title_id, d.version()),
        );
    }

    // ---- output folder (named after the game) ------------------------------
    let probe = Probe::new(&engine.nt, &engine.work);
    let title_name = probe
        .title_name(&base.dir, &base.primary)
        .unwrap_or_default();
    let mut folder_name = slug(&title_name);
    if folder_name.is_empty() {
        folder_name = base_title.to_lowercase();
    }
    if !title_name.is_empty() {
        log(sink, format!("    title  : {title_name}"));
    }

    let out = if cfg.auto_name {
        let parent = cfg.out.clone();
        fs::create_dir_all(&parent).map_err(|e| {
            format!(
                "cannot create output base folder {}: {e}",
                parent.display()
            )
        })?;
        parent.join(&folder_name)
    } else {
        cfg.out.clone()
    };
    prepare_output(&out, &folder_name, cfg.force, sink)?;

    let exefs_out = out.join("exefs");
    let romfs_out = out.join("romfs");
    fs::create_dir_all(&exefs_out).ok();
    fs::create_dir_all(&romfs_out).ok();
    log(sink, format!("    output : {}", out.display()));

    // ---- update Program NCA + ticket --------------------------------------
    let mut update_program: Option<PathBuf> = None;
    let mut update_tik: Option<PathBuf> = None;
    if let Some(u) = update {
        let nca = engine
            .find_program_nca(u, &base_title)
            .ok_or_else(|| format!("could not locate the update Program NCA in {}", u.dir.display()))?;
        let info = engine.nca_info(&nca)?;
        if !info.prog_id.is_empty() && info.prog_id != base_title {
            return Err(format!(
                "update Program NCA title id {} does not match base {}",
                info.prog_id, base_title
            ));
        }
        update_tik = engine.ticket_for(u, &info.rights_id);
        if !info.rights_id.is_empty() && update_tik.is_none() {
            return Err(format!(
                "the update NCA is encrypted ({}) but no matching .tik was found in {}",
                info.rights_id,
                u.dir.display()
            ));
        }
        update_program = Some(nca);
    }

    // The base Program NCA is encrypted in .nsp dumps; its ticket lives in the
    // same container. nstool needs it to read and merge the base RomFS, in
    // addition to the update ticket.
    if !base_info.rights_id.is_empty() && base_tik.is_none() {
        return Err(format!(
            "the base NCA is encrypted ({}) but no matching .tik was found in {}",
            base_info.rights_id,
            base.dir.display()
        ));
    }

    // ---- expected trees (also drives progress + verification) --------------
    stage(sink, "Reading file trees");
    let mut expected_exefs: HashSet<String> = HashSet::new();
    let mut expected_romfs: HashSet<String> = HashSet::new();

    let (tree_nca, tree_base) = match &update_program {
        Some(p) => (p.clone(), Some(base_program.clone())),
        None => (base_program.clone(), None),
    };
    let tree_tiks = tree_tickets(update_tik.as_ref(), base_tik.as_ref());
    let program_tree = engine.expected_tree(&tree_nca, &tree_tiks, tree_base.as_deref())?;
    for path in &program_tree {
        if let Some((is_exefs, rel)) = tree_target(path) {
            if is_exefs {
                expected_exefs.insert(rel.to_lowercase());
            } else {
                expected_romfs.insert(rel.to_lowercase());
            }
        }
    }
    let total = expected_exefs.len() as u64 + expected_romfs.len() as u64;
    log(
        sink,
        format!(
            "    program tree: {} exefs + {} romfs files",
            expected_exefs.len(),
            expected_romfs.len()
        ),
    );

    // ---- reconstruct ------------------------------------------------------
    stage(sink, "Reconstructing merged RomFS");
    let mut args: Vec<String> = Vec::new();
    for t in &tree_tiks {
        args.push("--tik".into());
        args.push(t.to_string_lossy().into_owned());
    }
    if let Some(b) = &tree_base {
        args.push("--basenca".into());
        args.push(b.to_string_lossy().into_owned());
    }
    args.push("-x".into());
    args.push("/0".into());
    args.push(exefs_out.to_string_lossy().into_owned());
    args.push("-x".into());
    args.push("/1".into());
    args.push(romfs_out.to_string_lossy().into_owned());
    args.push(tree_nca.to_string_lossy().into_owned());
    let refs: Vec<&str> = args.iter().map(String::as_str).collect();

    let mut done = 0u64;
    let cancel = cfg.cancel.clone();
    let run_out = engine
        .nt
        .run_stream(&refs, Some(&cancel), |line| {
            if line.starts_with("Saving ") {
                done += 1;
                if done % 64 == 0 || done == total {
                    engine.progress(done, total, "Extracting");
                }
            }
        })
        .map_err(|e| if e == "cancelled" { e } else { format!("{e}") })?;

    if !run_out.ok() {
        if let Some(hint) = run_out.crash_hint() {
            return Err(format!(
                "nstool crashed while extracting {}.\n{hint}\n{}",
                tree_nca.display(),
                run_out.tail(20)
            ));
        }
        return Err(format!("extraction failed:\n{}", run_out.tail(20)));
    }
    if run_out.text.contains("not readable") || run_out.text.contains("Failed to extract") {
        let hint = if run_out.text.contains("Base NCA") {
            "\nThe base Program NCA could not be read. A ticket or key is missing for this dump."
        } else {
            "\nA ticket or key is missing for this dump."
        };
        return Err(format!("nstool could not decrypt part of the dump.{hint}\n{}", run_out.tail(20)));
    }

    // ---- DLC overlays / separate aoc folders ------------------------------
    // By default each add-on is laid over romfs/. In "separate" mode each DLC
    // gets its own aoc1, aoc2, ... folder next to exefs/ and romfs/.
    let mut addon_labels: Vec<String> = Vec::new();
    let mut addon_expected: Vec<(String, HashSet<String>)> = Vec::new();
    let base_romfs_count = expected_romfs.len() as u64;
    let mut aoc_number = 0usize;
    for dlc in &chosen_addons {
        engine.check_cancel()?;
        let mut data_ids = dlc.primary.content_ids("Data");
        if data_ids.is_empty() {
            for nca in &dlc.ncas {
                if let Ok(info) = engine.nca_info(nca) {
                    if info.content_type == "Data" || info.content_type == "PublicData" {
                        if let Some(stem) = nca.file_stem() {
                            data_ids.push(stem.to_string_lossy().into_owned());
                        }
                    }
                }
            }
        }
        if data_ids.is_empty() {
            log(sink, format!("    ! add-on {} has no Data NCA", dlc.label));
            continue;
        }

        aoc_number += 1;
        let folder = format!("aoc{aoc_number}");
        let dest = if cfg.separate_addons {
            out.join(&folder)
        } else {
            romfs_out.clone()
        };
        if cfg.separate_addons {
            fs::create_dir_all(&dest)
                .map_err(|e| format!("cannot create {}: {e}", dest.display()))?;
        }

        let mut dlc_expected: HashSet<String> = HashSet::new();
        for id in data_ids {
            let Some(nca) = engine.find_content_nca(&dlc.dir, &id) else {
                log(sink, format!("    ! add-on NCA {id} missing from {}", dlc.dir.display()));
                continue;
            };
            let info = engine.nca_info(&nca)?;
            let tik = engine.ticket_for(dlc, &info.rights_id);
            if !info.rights_id.is_empty() && tik.is_none() {
                return Err(format!(
                    "add-on NCA is encrypted ({}) but no matching .tik was found",
                    info.rights_id
                ));
            }

            let tree = engine.expected_tree(&nca, tik.as_slice(), None)?;
            let mut added: HashSet<String> = HashSet::new();
            for path in &tree {
                if let Some((is_exefs, rel)) = tree_target(path) {
                    if !is_exefs {
                        let rel = rel.to_lowercase();
                        if cfg.separate_addons {
                            dlc_expected.insert(rel.clone());
                        } else {
                            expected_romfs.insert(rel.clone());
                        }
                        added.insert(rel);
                    }
                }
            }
            let dlc_total = added.len() as u64;
            let done_base = if cfg.separate_addons {
                base_romfs_count
            } else {
                expected_romfs.len() as u64
            };
            if cfg.separate_addons {
                log(
                    sink,
                    format!(
                        "==> Extracting add-on {} -> {folder}/ ({} files)",
                        dlc.primary.title_id, dlc_total
                    ),
                );
            } else {
                log(
                    sink,
                    format!("==> Overlaying add-on {} ({} files)", dlc.primary.title_id, dlc_total),
                );
            }

            let nca_s = nca.to_string_lossy().into_owned();
            let dst_s = dest.to_string_lossy().into_owned();
            let mut a: Vec<String> = Vec::new();
            if let Some(t) = &tik {
                a.push("--tik".into());
                a.push(t.to_string_lossy().into_owned());
            }
            a.push("-x".into());
            a.push("/0".into());
            a.push(dst_s);
            a.push(nca_s);
            let arefs: Vec<&str> = a.iter().map(String::as_str).collect();

            let mut written = 0u64;
            let cancel = cfg.cancel.clone();
            let res = engine.nt.run_stream(&arefs, Some(&cancel), |line| {
                if line.starts_with("Saving ") {
                    written += 1;
                    if written % 256 == 0 {
                        engine.progress(
                            done_base + written.min(dlc_total),
                            done_base + dlc_total,
                            "Add-ons",
                        );
                    }
                }
            })?;
            if !res.ok() {
                return Err(format!("add-on extraction failed:\n{}", res.tail(20)));
            }
        }
        if cfg.separate_addons {
            addon_expected.push((folder, dlc_expected));
        }
        addon_labels.push(dlc.label.clone());
    }

    // ---- verify -----------------------------------------------------------
    if cfg.verify {
        stage(sink, "Verifying");
        let actual_exefs = set_in(&exefs_out);
        let actual_romfs = set_in(&romfs_out);

        let missing_exefs: Vec<&String> = expected_exefs.difference(&actual_exefs).collect();
        let extra_exefs: Vec<&String> = actual_exefs.difference(&expected_exefs).collect();
        let missing_romfs: Vec<&String> = expected_romfs.difference(&actual_romfs).collect();
        let extra_romfs: Vec<&String> = actual_romfs.difference(&expected_romfs).collect();

        let mut summary = format!(
            "exefs {} missing / {} extra, romfs {} missing / {} extra",
            missing_exefs.len(),
            extra_exefs.len(),
            missing_romfs.len(),
            extra_romfs.len()
        );
        let mut details: Vec<String> = Vec::new();
        for p in missing_romfs.iter().take(10) {
            details.push(format!("  missing romfs: {p}"));
        }
        for p in extra_romfs.iter().take(10) {
            details.push(format!("  extra romfs:   {p}"));
        }
        for p in missing_exefs.iter().take(10) {
            details.push(format!("  missing exefs: {p}"));
        }
        for p in extra_exefs.iter().take(10) {
            details.push(format!("  extra exefs:   {p}"));
        }

        for (folder, expected) in &addon_expected {
            let actual = set_in(&out.join(folder));
            let missing: Vec<&String> = expected.difference(&actual).collect();
            let extra: Vec<&String> = actual.difference(expected).collect();
            if !missing.is_empty() || !extra.is_empty() {
                summary.push_str(&format!(
                    ", {folder} {} missing / {} extra",
                    missing.len(),
                    extra.len()
                ));
                for p in missing.iter().take(10) {
                    details.push(format!("  missing {folder}: {p}"));
                }
                for p in extra.iter().take(10) {
                    details.push(format!("  extra {folder}:   {p}"));
                }
            }
        }

        if !details.is_empty() {
            return Err(format!("verification failed: {summary}\n{}", details.join("\n")));
        }

        let mut ok = format!(
            "    ok: {} exefs + {} romfs files match nstool's tree",
            actual_exefs.len(),
            actual_romfs.len()
        );
        for (folder, expected) in &addon_expected {
            ok.push_str(&format!(", {folder} {} files", expected.len()));
        }
        log(sink, ok);
    }

    // ---- package extras ---------------------------------------------------
    let mut extras: Vec<String> = Vec::new();

    if cfg.atmosphere {
        stage(sink, "Writing Atmosphere layout");
        let tid = base_title.to_uppercase();
        let root = out.join("contents").join(&tid);
        let mut copied = 0u64;
        for (src, name) in [(&exefs_out, "exefs"), (&romfs_out, "romfs")] {
            for file in files_in(src) {
                let rel = file.strip_prefix(src).map_err(|e| e.to_string())?;
                let dst = root.join(name).join(rel);
                link_or_copy(&file, &dst).map_err(|e| format!("cannot link {}: {e}", dst.display()))?;
                copied += 1;
            }
        }
        extras.push(format!("contents/{tid} ({copied} files)"));
    }

    if cfg.separate_addons {
        for (name, expected) in &addon_expected {
            extras.push(format!("{name}/ ({} files)", expected.len()));
        }
    }

    if cfg.zip {
        stage(sink, "Writing ZIP archive");
        // <title>+v<version>+<addon>+<addon>.zip, e.g.
        // the-legend-of-zelda-breath-of-the-wild+v1114112+sxs-tlz1+sxs-tlz2.zip
        let labels: Vec<String> = chosen_addons.iter().map(|a| a.label.clone()).collect();
        let name = zip_name(&folder_name, version, &labels);
        let zip_path = out.join(&name);
        let mut roots: Vec<(String, PathBuf)> = vec![
            ("exefs".to_string(), exefs_out.clone()),
            ("romfs".to_string(), romfs_out.clone()),
        ];
        if cfg.separate_addons {
            for (folder, _) in &addon_expected {
                roots.push((folder.clone(), out.join(folder)));
            }
        }
        let counted = zip_tree(&zip_path, &roots, engine.sink)?;
        let bytes = fs::metadata(&zip_path).map(|m| m.len()).unwrap_or(0);
        log(sink, format!("    {name}: {counted} files, {}", human(bytes)));
        extras.push(format!("{name} ({})", human(bytes)));
    }

    // ---- report -----------------------------------------------------------
    let exefs_files = files_in(&exefs_out).len() as u64;
    let romfs_files = files_in(&romfs_out).len() as u64;
    let mut bytes = dir_bytes(&romfs_out) + dir_bytes(&exefs_out);
    if cfg.separate_addons {
        for (folder, _) in &addon_expected {
            bytes += dir_bytes(&out.join(folder));
        }
    }

    Ok(Report {
        out_dir: out.to_path_buf(),
        title_id: base_title,
        title_name,
        version,
        exefs_files,
        romfs_files,
        bytes,
        base_label: base.label.clone(),
        update_label: update.map(|u| u.label.clone()).unwrap_or_default(),
        addons: addon_labels,
        seconds: started.elapsed().as_secs_f64(),
        extras,
    })
}

#[cfg(test)]
mod tests {
    use super::{only_previous_output, tree_tickets, zip_name};
    use std::path::PathBuf;

    #[test]
    fn tree_tickets_pair_update_and_base() {
        let update = PathBuf::from("update.tik");
        let base = PathBuf::from("base.tik");
        assert_eq!(
            tree_tickets(Some(&update), Some(&base)),
            vec![update.clone(), base.clone()]
        );
        assert_eq!(tree_tickets(None, Some(&base)), vec![base.clone()]);
        assert_eq!(tree_tickets(Some(&update), None), vec![update.clone()]);
        assert!(tree_tickets(None, None).is_empty());
        // A plaintext update has no ticket; the base ticket must not be repeated.
        assert_eq!(tree_tickets(Some(&base), Some(&base)), vec![base.clone()]);
    }

    #[test]
    fn previous_output_accepts_aoc_folders() {
        let dir = std::env::temp_dir().join(format!("nx-fusion-prev-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("exefs")).unwrap();
        std::fs::create_dir_all(dir.join("aoc1")).unwrap();
        assert!(only_previous_output(&dir, "game+v1"));
        std::fs::write(dir.join("holiday-photo.jpg"), b"x").unwrap();
        assert!(!only_previous_output(&dir, "game+v1"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn zip_name_includes_every_addon() {
        let labels = vec!["sxs-tlz1.nsp".to_string(), "sxs-tlz2.nsp".to_string()];
        assert_eq!(
            zip_name("the-legend-of-zelda-breath-of-the-wild", 1114112, &labels),
            "the-legend-of-zelda-breath-of-the-wild+v1114112+sxs-tlz1+sxs-tlz2.zip"
        );
    }
}

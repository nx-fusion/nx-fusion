//! The desktop UI.

use crate::download::{self, NSTOOL_VERSION};
use crate::nstool::Nstool;
use crate::pipeline::{self, Config, Event, Report};
use crate::probe::Probe;
use crate::settings::{self, Settings};
use eframe::egui;
use egui::{Color32, RichText, Stroke};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::sync::Arc;
use std::time::{Duration, Instant};

// ---------------------------------------------------------------------------
// Palette
// ---------------------------------------------------------------------------

const BG: Color32 = Color32::from_rgb(0x0A, 0x0E, 0x17);
const CARD: Color32 = Color32::from_rgb(0x13, 0x1B, 0x2A);
const CARD_DEEP: Color32 = Color32::from_rgb(0x0D, 0x13, 0x1F);
const LINE: Color32 = Color32::from_rgb(0x21, 0x2E, 0x42);
const TEXT: Color32 = Color32::from_rgb(0xE7, 0xEE, 0xF9);
const MUTED: Color32 = Color32::from_rgb(0x8D, 0x9F, 0xB8);
const CYAN: Color32 = Color32::from_rgb(0x22, 0xD3, 0xEE);
const VIOLET: Color32 = Color32::from_rgb(0xA7, 0x8B, 0xFA);
const PINK: Color32 = Color32::from_rgb(0xF4, 0x72, 0xB6);
const GREEN: Color32 = Color32::from_rgb(0x34, 0xD3, 0x99);
const RED: Color32 = Color32::from_rgb(0xF8, 0x71, 0x71);
const AMBER: Color32 = Color32::from_rgb(0xFB, 0xBF, 0x24);

fn human(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut v = bytes as f64;
    let mut u = 0;
    while v >= 1024.0 && u < UNITS.len() - 1 {
        v /= 1024.0;
        u += 1;
    }
    format!("{v:.2} {}", UNITS[u])
}

fn file_size(path: &PathBuf) -> u64 {
    std::fs::metadata(path).map(|m| m.len()).unwrap_or(0)
}

fn non_empty(value: &str) -> Option<String> {
    let trimmed = value.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_string())
}

fn push_unique(list: &mut Vec<PathBuf>, path: PathBuf) {
    if !list.iter().any(|p| p == &path) {
        list.push(path);
    }
}

fn theme(ctx: &egui::Context) {
    let mut visuals = egui::Visuals::dark();
    visuals.panel_fill = BG;
    visuals.window_fill = CARD;
    visuals.extreme_bg_color = CARD_DEEP;
    visuals.faint_bg_color = CARD;
    visuals.override_text_color = Some(TEXT);
    visuals.selection.bg_fill = CYAN.gamma_multiply(0.35);
    visuals.selection.stroke = Stroke::new(1.0, CYAN);
    visuals.widgets.noninteractive.bg_fill = CARD;
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0, LINE);
    visuals.widgets.inactive.bg_fill = Color32::from_rgb(0x1A, 0x24, 0x36);
    visuals.widgets.inactive.bg_stroke = Stroke::new(1.0, LINE);
    visuals.widgets.hovered.bg_fill = Color32::from_rgb(0x22, 0x30, 0x46);
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0, CYAN.gamma_multiply(0.6));
    visuals.widgets.active.bg_fill = Color32::from_rgb(0x2A, 0x3B, 0x55);
    visuals.widgets.active.bg_stroke = Stroke::new(1.0, CYAN);

    let mut style = egui::Style::default();
    style.visuals = visuals;
    style.spacing.item_spacing = egui::vec2(8.0, 8.0);
    style.spacing.button_padding = egui::vec2(12.0, 6.0);
    style
        .text_styles
        .insert(egui::TextStyle::Body, egui::FontId::proportional(13.5));
    style
        .text_styles
        .insert(egui::TextStyle::Button, egui::FontId::proportional(13.5));
    style
        .text_styles
        .insert(egui::TextStyle::Monospace, egui::FontId::monospace(11.5));
    ctx.set_global_style(style);
}

// ---------------------------------------------------------------------------
// State
// ---------------------------------------------------------------------------

struct CardOut {
    rect: egui::Rect,
    add: bool,
}

/// What a background file/folder dialog is being opened for.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Pick {
    Base,
    Updates,
    Addons,
    OutFolder,
    WorkFolder,
    Nstool,
    Keys,
}

pub struct App {
    base: Vec<PathBuf>,
    updates: Vec<PathBuf>,
    addons: Vec<PathBuf>,

    out: String,
    work: String,
    nstool: String,
    keys: String,

    atmosphere: bool,
    separate_addons: bool,
    zip: bool,
    verify: bool,
    keep_temp: bool,
    force: bool,
    auto_name: bool,

    saved: Settings,
    pick_rx: Option<Receiver<(Pick, Vec<PathBuf>)>>,
    downloading: bool,
    dl_rx: Option<Receiver<download::Progress>>,
    dl_status: String,

    running: bool,
    cancel: Arc<AtomicBool>,
    rx: Option<Receiver<Event>>,
    started: Option<Instant>,

    stage: String,
    done: u64,
    total: u64,
    log: Vec<String>,
    result: Option<Report>,
    error: Option<String>,

    base_rect: egui::Rect,
    updates_rect: egui::Rect,
    addons_rect: egui::Rect,
}

impl App {
    fn new(cc: &eframe::CreationContext<'_>, initial: Vec<PathBuf>) -> Self {
        theme(&cc.egui_ctx);

        let st = settings::load();
        let out = if !st.out_parent.trim().is_empty() {
            st.out_parent.clone()
        } else {
            std::env::current_dir()
                .map(|d| d.join("merged").to_string_lossy().into_owned())
                .unwrap_or_else(|_| "merged".to_string())
        };

        let mut app = Self {
            base: Vec::new(),
            updates: Vec::new(),
            addons: Vec::new(),
            out,
            work: st.work_dir.clone(),
            nstool: st.nstool.clone(),
            keys: st.keys.clone(),
            atmosphere: st.atmosphere,
            separate_addons: st.separate_addons,
            zip: st.zip,
            verify: st.verify,
            keep_temp: st.keep_temp,
            force: st.force,
            auto_name: st.auto_name,
            saved: st,
            pick_rx: None,
            downloading: false,
            dl_rx: None,
            dl_status: String::new(),
            running: false,
            cancel: Arc::new(AtomicBool::new(false)),
            rx: None,
            started: None,
            stage: String::new(),
            done: 0,
            total: 0,
            log: Vec::new(),
            result: None,
            error: None,
            base_rect: egui::Rect::NOTHING,
            updates_rect: egui::Rect::NOTHING,
            addons_rect: egui::Rect::NOTHING,
        };

        // Files passed on the command line are routed by their own metadata.
        app.add_paths(3, initial);
        app
    }

    fn snapshot(&self) -> Settings {
        Settings {
            out_parent: self.out.clone(),
            work_dir: self.work.clone(),
            nstool: self.nstool.clone(),
            keys: self.keys.clone(),
            atmosphere: self.atmosphere,
            separate_addons: self.separate_addons,
            zip: self.zip,
            verify: self.verify,
            keep_temp: self.keep_temp,
            force: self.force,
            auto_name: self.auto_name,
        }
    }

    fn persist_settings(&mut self) {
        let snap = self.snapshot();
        if snap != self.saved {
            settings::save(&snap);
            self.saved = snap;
        }
    }

    fn tool_pair(&self) -> Option<(PathBuf, PathBuf)> {
        pipeline::resolve_tools(
            non_empty(&self.nstool).map(PathBuf::from),
            non_empty(&self.keys).map(PathBuf::from),
        )
        .ok()
    }

    /// Ask nstool's metadata for the container type. Returns None when the
    /// probe is unavailable, so the caller can fall back to the drop target.
    fn probe_kind(&self, path: &Path) -> Option<String> {
        if pipeline::is_xci(path) {
            return Some("Application".to_string());
        }
        let (nt_exe, keys) = self.tool_pair()?;
        let nt = Nstool::new(nt_exe, keys);
        let root = non_empty(&self.work)
            .map(PathBuf::from)
            .unwrap_or_else(settings::default_work_dir);
        Probe::new(&nt, root)
            .classify(path)
            .ok()
            .map(|cnmt| cnmt.kind)
    }

    fn add_paths(&mut self, requested: usize, paths: Vec<PathBuf>) {
        for path in paths {
            let ext = path
                .extension()
                .map(|e| e.to_string_lossy().to_lowercase())
                .unwrap_or_default();
            if ext != "xci" && ext != "nsp" {
                continue;
            }
            let kind = self.probe_kind(&path).unwrap_or_default();
            match kind.as_str() {
                "Application" => self.base = vec![path],
                "Patch" => push_unique(&mut self.updates, path),
                "AddOnContent" => push_unique(&mut self.addons, path),
                _ => match requested {
                    0 => self.base = vec![path],
                    1 => push_unique(&mut self.updates, path),
                    2 => push_unique(&mut self.addons, path),
                    _ => {
                        if self.base.is_empty() || ext == "xci" {
                            self.base = vec![path];
                        } else {
                            push_unique(&mut self.updates, path);
                        }
                    }
                },
            }
        }
    }

    fn start_download(&mut self) {
        let (tx, rx) = mpsc::channel::<download::Progress>();
        self.dl_rx = Some(rx);
        self.downloading = true;
        self.dl_status = "downloading nstool...".to_string();
        std::thread::spawn(move || download::download(&tx));
    }

    fn poll_download(&mut self) {
        let Some(rx) = self.dl_rx.as_ref() else { return };
        let mut finished = false;
        while let Ok(event) = rx.try_recv() {
            match event {
                download::Progress::Status(s) => self.dl_status = s,
                download::Progress::Bytes(done, total) => {
                    self.dl_status = if total > 0 {
                        format!("nstool: {} / {}", human(done), human(total))
                    } else {
                        format!("nstool: {}", human(done))
                    };
                }
                download::Progress::Done(path) => {
                    self.nstool = path.to_string_lossy().into_owned();
                    self.dl_status = format!("nstool ready: {}", path.display());
                    self.downloading = false;
                    finished = true;
                }
                download::Progress::Failed(error) => {
                    self.dl_status = error;
                    self.downloading = false;
                    finished = true;
                }
            }
        }
        if finished {
            self.dl_rx = None;
        }
    }

    fn picker_open(&self) -> bool {
        self.pick_rx.is_some()
    }

    /// Show a native dialog on a worker thread so the compositor never marks
    /// the window as "not responding" while the picker is open.
    fn spawn_picker<F>(&mut self, pick: Pick, f: F)
    where
        F: FnOnce() -> Vec<PathBuf> + Send + 'static,
    {
        if self.pick_rx.is_some() {
            return;
        }
        let (tx, rx) = mpsc::channel();
        self.pick_rx = Some(rx);
        #[cfg(not(target_os = "macos"))]
        std::thread::spawn(move || {
            let _ = tx.send((pick, f()));
        });
        #[cfg(target_os = "macos")]
        {
            // AppKit dialogs must run on the main thread.
            let _ = tx.send((pick, f()));
        }
    }

    fn pick_files(&mut self, pick: Pick, title: &'static str) {
        self.spawn_picker(pick, move || {
            rfd::FileDialog::new()
                .set_title(title)
                .add_filter("Switch dump", &["xci", "nsp", "XCI", "NSP"])
                .pick_files()
                .unwrap_or_default()
        });
    }

    fn pick_any_file(&mut self, pick: Pick, title: &'static str) {
        self.spawn_picker(pick, move || {
            rfd::FileDialog::new()
                .set_title(title)
                .pick_file()
                .into_iter()
                .collect()
        });
    }

    fn pick_folder(&mut self, pick: Pick, title: &'static str) {
        self.spawn_picker(pick, move || {
            rfd::FileDialog::new()
                .set_title(title)
                .pick_folder()
                .into_iter()
                .collect()
        });
    }

    fn poll_pick(&mut self) {
        let Some(rx) = self.pick_rx.as_ref() else { return };
        if let Ok((pick, paths)) = rx.try_recv() {
            self.pick_rx = None;
            self.apply_pick(pick, paths);
        }
    }

    fn apply_pick(&mut self, pick: Pick, paths: Vec<PathBuf>) {
        match pick {
            Pick::Base => self.add_paths(0, paths.into_iter().take(1).collect()),
            Pick::Updates => self.add_paths(1, paths),
            Pick::Addons => self.add_paths(2, paths),
            Pick::OutFolder => {
                if let Some(p) = paths.into_iter().next() {
                    self.out = p.to_string_lossy().into_owned();
                }
            }
            Pick::WorkFolder => {
                if let Some(p) = paths.into_iter().next() {
                    self.work = p.to_string_lossy().into_owned();
                }
            }
            Pick::Nstool => {
                if let Some(p) = paths.into_iter().next() {
                    self.nstool = p.to_string_lossy().into_owned();
                }
            }
            Pick::Keys => {
                if let Some(p) = paths.into_iter().next() {
                    self.keys = p.to_string_lossy().into_owned();
                }
            }
        }
    }

    fn poll(&mut self) {
        let Some(rx) = self.rx.as_ref() else { return };
        let mut finished = false;
        while let Ok(event) = rx.try_recv() {
            match event {
                Event::Stage(s) => {
                    self.stage = s;
                    self.log.push(String::new());
                }
                Event::Log(l) => self.log.push(l),
                Event::Progress { done, total, label } => {
                    self.done = done;
                    self.total = total;
                    if !label.is_empty() {
                        self.stage = label;
                    }
                }
                Event::Finished(report) => {
                    self.result = Some(report);
                    self.running = false;
                    finished = true;
                }
                Event::Failed(error) => {
                    self.error = Some(error);
                    self.running = false;
                    finished = true;
                }
            }
        }
        if finished {
            self.rx = None;
        }
        if self.log.len() > 900 {
            self.log.drain(0..300);
        }
    }

    fn start(&mut self) {
        self.error = None;
        self.result = None;
        self.log.clear();
        self.done = 0;
        self.total = 0;
        self.stage = "Preparing".to_string();
        self.cancel.store(false, Ordering::Relaxed);

        let mut cfg = Config {
            base: self.base.clone(),
            updates: self.updates.clone(),
            addons: self.addons.clone(),
            out: PathBuf::from(self.out.trim()),
            auto_name: self.auto_name,
            work: non_empty(&self.work).map(PathBuf::from),
            nstool: non_empty(&self.nstool).map(PathBuf::from),
            keys: non_empty(&self.keys).map(PathBuf::from),
            atmosphere: self.atmosphere,
            separate_addons: self.separate_addons,
            zip: self.zip,
            verify: self.verify,
            keep_temp: self.keep_temp,
            force: self.force,
            ..Default::default()
        };
        cfg.cancel = self.cancel.clone();
        settings::save(&self.snapshot());
        self.saved = self.snapshot();

        let (tx, rx) = mpsc::channel::<Event>();
        self.rx = Some(rx);
        self.running = true;
        self.started = Some(Instant::now());

        std::thread::spawn(move || {
            let sink_tx = tx.clone();
            let sink = move |event: Event| {
                let _ = sink_tx.send(event);
            };
            match pipeline::run(&cfg, &sink) {
                Ok(report) => {
                    let _ = tx.send(Event::Finished(report));
                }
                Err(error) => {
                    let _ = tx.send(Event::Failed(error));
                }
            }
        });
    }

    fn can_build(&self) -> bool {
        !self.base.is_empty() && !self.out.trim().is_empty() && !self.running
    }

    // -----------------------------------------------------------------------
    // Sections
    // -----------------------------------------------------------------------

    fn header(&self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            let (bar, _) = ui.allocate_exact_size(egui::vec2(7.0, 42.0), egui::Sense::hover());
            ui.painter().rect_filled(bar, 3.5, CYAN);
            ui.add_space(4.0);
            ui.vertical(|ui| {
                ui.label(
                    RichText::new("NX FUSION")
                        .size(31.0)
                        .strong()
                        .color(Color32::WHITE),
                );
                ui.label(
                    RichText::new(
                        "base game + updates + add-ons  ->  one merged exefs/ + romfs/ tree",
                    )
                    .size(12.5)
                    .color(MUTED),
                );
            });
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                self.pill(ui, "nstool engine", VIOLET);
                self.pill(ui, "any base / update / DLC", CYAN);
            });
        });
        ui.add_space(4.0);
        let width = ui.available_width();
        let (rect, _) = ui.allocate_exact_size(egui::vec2(width, 2.0), egui::Sense::hover());
        ui.painter().rect_filled(rect, 1.0, CYAN.gamma_multiply(0.55));
        ui.add_space(10.0);
    }

    fn pill(&self, ui: &mut egui::Ui, text: &str, color: Color32) {
        let galley =
            ui.painter()
                .layout_no_wrap(text.to_string(), egui::FontId::proportional(11.0), color);
        let pad = egui::vec2(9.0, 4.0);
        let (rect, _) = ui.allocate_exact_size(galley.size() + pad * 2.0, egui::Sense::hover());
        ui.painter()
            .rect_filled(rect, 9.0, color.gamma_multiply(0.12));
        ui.painter().galley(rect.min + pad, galley, color);
    }

    fn inputs(&mut self, ui: &mut egui::Ui) {
        let base = input_card(
            ui,
            "1   BASE GAME",
            "the .xci or .nsp you own",
            CYAN,
            &mut self.base,
            true,
        );
        self.base_rect = base.rect;
        if base.add && !self.picker_open() {
            self.pick_files(Pick::Base, "Select the base game dump");
        }

        ui.add_space(4.0);
        let updates = input_card(
            ui,
            "2   UPDATES",
            "add every update .nsp you have - newest wins",
            VIOLET,
            &mut self.updates,
            false,
        );
        self.updates_rect = updates.rect;
        if updates.add && !self.picker_open() {
            self.pick_files(Pick::Updates, "Select update .nsp files");
        }

        ui.add_space(4.0);
        let addons = input_card(
            ui,
            "3   ADD-ON CONTENT",
            "DLC .nsp files - add as many as you need",
            PINK,
            &mut self.addons,
            false,
        );
        self.addons_rect = addons.rect;
        if addons.add && !self.picker_open() {
            self.pick_files(Pick::Addons, "Select add-on / DLC .nsp files");
        }
    }

    fn handle_drops(&mut self, ui: &egui::Ui) {
        let dropped: Vec<PathBuf> = ui.ctx().input(|i| {
            i.raw
                .dropped_files
                .iter()
                .map(|f| f.path().to_path_buf())
                .collect()
        });
        if dropped.is_empty() {
            return;
        }

        let pointer = ui.ctx().input(|i| i.pointer.hover_pos());
        let target = pointer.and_then(|p| {
            if self.base_rect.contains(p) {
                Some(0)
            } else if self.updates_rect.contains(p) {
                Some(1)
            } else if self.addons_rect.contains(p) {
                Some(2)
            } else {
                None
            }
        });

        // Even when dropped on "updates", the CNMT decides: DLC goes to add-ons,
        // a base goes to base, an update goes to updates.
        self.add_paths(target.unwrap_or(3), dropped);
    }

    fn output_section(&mut self, ui: &mut egui::Ui) {
        egui::Frame::group(ui.style())
            .fill(CARD)
            .stroke(Stroke::new(1.0, LINE))
            .corner_radius(12)
            .inner_margin(egui::Margin::symmetric(14, 12))
            .show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                ui.label(RichText::new("4   OUTPUT").size(13.0).strong().color(AMBER));
                ui.add_space(2.0);

                ui.horizontal(|ui| {
                    let label = if self.auto_name {
                        "Base folder"
                    } else {
                        "Output folder"
                    };
                    ui.label(RichText::new(label).size(12.0).color(MUTED));
                    ui.add(
                        egui::TextEdit::singleline(&mut self.out)
                            .hint_text(if self.auto_name {
                                "the game folder is created inside this folder"
                            } else {
                                "where exefs/ and romfs/ will be written"
                            })
                            .desired_width((ui.available_width() - 105.0).max(140.0)),
                    );
                    if ui.button("Browse").clicked() && !self.picker_open() {
                        self.pick_folder(Pick::OutFolder, "Choose the output folder");
                    }
                });

                ui.add_space(4.0);
                ui.checkbox(
                    &mut self.auto_name,
                    RichText::new("Name the output folder after the game").size(12.5),
                );
                ui.label(
                    RichText::new(if self.auto_name {
                        "      e.g.  <base folder>/the-legend-of-zelda-breath-of-the-wild"
                    } else {
                        "      exefs/ and romfs/ are written directly in the folder above."
                    })
                    .size(11.0)
                    .color(MUTED),
                );
                ui.add_space(2.0);
                ui.label(
                    RichText::new("exefs/ + romfs/ are always written - that is the merged game.")
                        .size(11.5)
                        .color(MUTED),
                );
                ui.add_space(2.0);

                ui.checkbox(
                    &mut self.atmosphere,
                    RichText::new(
                        "Also write an Atmosphere / emulator mod  ->  contents/<TITLE ID>/exefs|romfs",
                    )
                    .size(12.5),
                );
                ui.label(
                    RichText::new(
                        "      This is the layout Breath of the Wild mods expect on an SD card or in Ryujinx.",
                    )
                    .size(11.0)
                    .color(MUTED),
                );
                ui.checkbox(
                    &mut self.separate_addons,
                    RichText::new(
                        "Write add-ons as separate aoc1, aoc2, ... folders",
                    )
                    .size(12.5),
                );
                ui.label(
                    RichText::new(
                        "      Use this when another tool expects  exefs/ romfs/ aoc1/ aoc2/  (Savage Wind layout).",
                    )
                    .size(11.0)
                    .color(MUTED),
                );
                ui.checkbox(
                    &mut self.zip,
                    RichText::new("Also pack the merged tree into one .zip").size(12.5),
                );
                ui.label(
                    RichText::new(
                        "      <title>+v<version>+<add-on>+<add-on>.zip, e.g. the-legend-of-zelda-breath-of-the-wild+v1114112+sxs-tlz1+sxs-tlz2.zip",
                    )
                    .size(11.0)
                    .color(MUTED),
                );
            });
    }

    fn advanced_section(&mut self, ui: &mut egui::Ui) {
        egui::CollapsingHeader::new(RichText::new("Advanced").size(12.5).color(MUTED))
            .default_open(false)
            .show(ui, |ui| {
                egui::Frame::group(ui.style())
                    .fill(CARD_DEEP)
                    .stroke(Stroke::new(1.0, LINE))
                    .corner_radius(10)
                    .inner_margin(egui::Margin::symmetric(14, 10))
                    .show(ui, |ui| {
                        ui.set_min_width(ui.available_width());
                        ui.horizontal(|ui| {
                            ui.label(RichText::new("nstool").size(12.0).color(MUTED));
                            ui.add(
                                egui::TextEdit::singleline(&mut self.nstool)
                                    .hint_text("auto-detect: next to this app, bin/, PATH")
                                    .desired_width((ui.available_width() - 150.0).max(120.0)),
                            );
                            if ui.button("...").clicked() && !self.picker_open() {
                                self.pick_any_file(Pick::Nstool, "Select nstool executable");
                            }
                            let label = if self.downloading {
                                "Downloading..."
                            } else {
                                "Download"
                            };
                            if ui
                                .add_enabled(!self.downloading, egui::Button::new(label))
                                .on_hover_text(format!(
                                    "Download nstool {NSTOOL_VERSION} for this system"
                                ))
                                .clicked()
                            {
                                self.start_download();
                            }
                        });
                        if !self.downloading && !self.dl_status.is_empty() {
                            ui.label(
                                RichText::new(&self.dl_status).size(11.0).color(MUTED),
                            );
                        }
                        ui.horizontal(|ui| {
                            ui.label(RichText::new("prod.keys").size(12.0).color(MUTED));
                            ui.add(
                                egui::TextEdit::singleline(&mut self.keys)
                                    .hint_text("auto-detect: switch/prod.keys, .switch/prod.keys")
                                    .desired_width((ui.available_width() - 40.0).max(140.0)),
                            );
                            if ui.button("...").clicked() && !self.picker_open() {
                                self.pick_any_file(Pick::Keys, "Select prod.keys");
                            }
                        });
                        ui.horizontal(|ui| {
                            ui.label(RichText::new("temp folder").size(12.0).color(MUTED));
                            ui.add(
                                egui::TextEdit::singleline(&mut self.work)
                                    .hint_text("empty = the system temp folder")
                                    .desired_width((ui.available_width() - 105.0).max(140.0)),
                            );
                            if ui.button("Browse").clicked() && !self.picker_open() {
                                self.pick_folder(Pick::WorkFolder, "Choose the temporary work folder");
                            }
                        });
                        ui.label(
                            RichText::new(
                                "      Unpacked NCAs are written here; use a fast disk with enough room (the game plus its update and DLC).",
                            )
                            .size(11.0)
                            .color(MUTED),
                        );
                        ui.add_space(4.0);
                        ui.horizontal_wrapped(|ui| {
                            ui.checkbox(&mut self.verify, "Verify every file against nstool");
                            ui.checkbox(&mut self.force, "Overwrite output folder");
                            ui.checkbox(&mut self.keep_temp, "Keep temp files");
                        });
                        ui.label(
                            RichText::new(
                                "Verification re-reads nstool's merged file list and refuses to call the job done if a single file is missing or extra.",
                            )
                            .size(11.0)
                            .color(MUTED),
                        );
                    });
            });
    }

    fn build_section(&mut self, ui: &mut egui::Ui) {
        ui.add_space(2.0);
        ui.horizontal(|ui| {
            let label = if self.running {
                "WORKING..."
            } else {
                "BUILD MERGED TREE"
            };
            let enabled = self.can_build();
            let color = if enabled {
                CYAN
            } else {
                Color32::from_rgb(0x2A, 0x36, 0x48)
            };
            let text_color = if enabled {
                Color32::from_rgb(0x03, 0x0B, 0x14)
            } else {
                MUTED
            };

            let button = egui::Button::new(RichText::new(label).size(17.0).strong().color(text_color))
                .fill(color)
                .stroke(Stroke::NONE)
                .corner_radius(10);

            if ui.add_sized([260.0, 44.0], button).clicked() && !self.running {
                if self.base.is_empty() {
                    self.error = Some("Add the base game first.".to_string());
                } else if self.out.trim().is_empty() {
                    self.error = Some("Choose an output folder.".to_string());
                } else {
                    self.start();
                }
            }

            if self.running {
                if ui
                    .add_sized(
                        [110.0, 44.0],
                        egui::Button::new(RichText::new("Cancel").size(13.0).color(RED))
                            .fill(Color32::from_rgb(0x2A, 0x14, 0x18))
                            .stroke(Stroke::new(1.0, RED.gamma_multiply(0.5)))
                            .corner_radius(10),
                    )
                    .clicked()
                {
                    self.cancel.store(true, Ordering::Relaxed);
                    self.stage = "Cancelling...".to_string();
                }
            } else {
                let n = self.base.len() + self.updates.len() + self.addons.len();
                ui.label(
                    RichText::new(format!(
                        "{} input file{}",
                        n,
                        if n == 1 { "" } else { "s" }
                    ))
                    .size(12.0)
                    .color(MUTED),
                );
            }

            if self.running {
                if let Some(started) = self.started {
                    ui.label(
                        RichText::new(format!("{:.0}s", started.elapsed().as_secs_f64()))
                            .size(12.0)
                            .color(MUTED),
                    );
                }
            }
        });

        if self.running || !self.stage.is_empty() {
            ui.add_space(2.0);
            let frac = if self.total > 0 {
                (self.done as f32 / self.total as f32).clamp(0.0, 1.0)
            } else {
                0.0
            };
            let text = if self.total > 0 {
                format!("{}   {}/{} files", self.stage, self.done, self.total)
            } else {
                self.stage.clone()
            };
            ui.add(
                egui::ProgressBar::new(frac)
                    .desired_width(ui.available_width())
                    .fill(if self.running { CYAN } else { GREEN })
                    .text(RichText::new(text).size(11.5)),
            );
        }

        if let Some(error) = &self.error {
            ui.add_space(4.0);
            egui::Frame::group(ui.style())
                .fill(Color32::from_rgb(0x2A, 0x12, 0x16))
                .stroke(Stroke::new(1.0, RED.gamma_multiply(0.6)))
                .corner_radius(10)
                .inner_margin(egui::Margin::symmetric(12, 10))
                .show(ui, |ui| {
                    ui.horizontal_top(|ui| {
                        ui.label(RichText::new("!").size(15.0).strong().color(RED));
                        ui.label(
                            RichText::new(error)
                                .size(12.0)
                                .color(Color32::from_rgb(0xFF, 0xD5, 0xD5)),
                        );
                    });
                });
        }

        if let Some(report) = &self.result {
            ui.add_space(4.0);
            egui::Frame::group(ui.style())
                .fill(Color32::from_rgb(0x0C, 0x24, 0x1E))
                .stroke(Stroke::new(1.0, GREEN.gamma_multiply(0.55)))
                .corner_radius(10)
                .inner_margin(egui::Margin::symmetric(14, 12))
                .show(ui, |ui| {
                    ui.set_min_width(ui.available_width());
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new("MERGE COMPLETE")
                                .size(15.0)
                                .strong()
                                .color(GREEN),
                        );
                        ui.with_layout(
                            egui::Layout::right_to_left(egui::Align::Center),
                            |ui| {
                                if ui.button(RichText::new("Open folder").size(12.0)).clicked() {
                                    open_path(&report.out_dir);
                                }
                            },
                        );
                    });
                    ui.label(
                        RichText::new(format!(
                            "{} files in exefs/  |  {} files in romfs/  |  {}  |  {:.1}s",
                            report.exefs_files,
                            report.romfs_files,
                            human(report.bytes),
                            report.seconds
                        ))
                        .size(12.0)
                        .color(TEXT),
                    );
                    ui.label(
                        RichText::new(format!(
                            "title {}   |   v{}   |   base {}",
                            report.title_id, report.version, report.base_label
                        ))
                        .size(11.5)
                        .color(MUTED),
                    );
                    for extra in &report.extras {
                        ui.label(
                            RichText::new(format!("also: {extra}"))
                                .size(11.5)
                                .color(MUTED),
                        );
                    }
                });
        }

        if !self.log.is_empty() {
            ui.add_space(6.0);
            egui::Frame::group(ui.style())
                .fill(CARD_DEEP)
                .stroke(Stroke::new(1.0, LINE))
                .corner_radius(10)
                .inner_margin(egui::Margin::symmetric(10, 8))
                .show(ui, |ui| {
                    egui::ScrollArea::vertical()
                        .max_height(660.0)
                        .auto_shrink([false, false])
                        .stick_to_bottom(true)
                        .show(ui, |ui| {
                            for line in &self.log {
                                let color = if line.starts_with("    !") {
                                    AMBER
                                } else if line.starts_with("==>") {
                                    CYAN
                                } else {
                                    MUTED
                                };
                                ui.label(
                                    RichText::new(if line.is_empty() { " " } else { line })
                                        .monospace()
                                        .size(11.0)
                                        .color(color),
                                );
                            }
                        });
                });
        }
    }

    fn footer(&self, ui: &mut egui::Ui) {
        ui.add_space(6.0);
        ui.separator();
        ui.horizontal_wrapped(|ui| {
            ui.label(
                RichText::new(
                    "Drop .xci / .nsp files anywhere: onto a section to place them, otherwise base first then updates.",
                )
                .size(11.0)
                .color(MUTED),
            );
            ui.label(RichText::new("|").size(11.0).color(MUTED));
            ui.label(
                RichText::new(
                    "Uses nstool for BKTR/update reconstruction. Your dumps and keys never leave this machine.",
                )
                .size(11.0)
                .color(MUTED),
            );
        });
    }
}

fn open_path(path: &std::path::Path) {
    #[cfg(target_os = "windows")]
    let _ = std::process::Command::new("explorer").arg(path).spawn();
    #[cfg(target_os = "macos")]
    let _ = std::process::Command::new("open").arg(path).spawn();
    #[cfg(all(unix, not(target_os = "macos")))]
    let _ = std::process::Command::new("xdg-open").arg(path).spawn();
}

// ---------------------------------------------------------------------------
// Input card
// ---------------------------------------------------------------------------

fn input_card(
    ui: &mut egui::Ui,
    title: &str,
    hint: &str,
    accent: Color32,
    files: &mut Vec<PathBuf>,
    single: bool,
) -> CardOut {
    let mut add = false;
    let mut remove: Option<usize> = None;

    let response = egui::Frame::group(ui.style())
        .fill(CARD)
        .stroke(Stroke::new(1.0, LINE))
        .corner_radius(12)
        .inner_margin(egui::Margin::symmetric(14, 10))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.label(RichText::new(title).size(12.5).strong().color(accent));
                ui.label(RichText::new(hint).size(11.0).color(MUTED));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let button = egui::Button::new(RichText::new("+ Add").size(12.0).color(accent))
                        .fill(accent.gamma_multiply(0.10))
                        .stroke(Stroke::new(1.0, accent.gamma_multiply(0.55)))
                        .corner_radius(8);
                    if ui.add(button).clicked() {
                        add = true;
                    }
                    if !files.is_empty() {
                        ui.label(
                            RichText::new(format!("{}", files.len()))
                                .size(11.5)
                                .color(MUTED),
                        );
                    }
                });
            });

            if files.is_empty() {
                ui.add_space(2.0);
                ui.label(
                    RichText::new("drop files here, or use + Add")
                        .size(11.0)
                        .color(MUTED.gamma_multiply(0.8)),
                );
            } else {
                ui.add_space(2.0);
                for (i, path) in files.iter().enumerate() {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(">").size(12.0).color(accent));
                        let name = path
                            .file_name()
                            .map(|n| n.to_string_lossy().into_owned())
                            .unwrap_or_else(|| path.display().to_string());
                        ui.label(RichText::new(name).size(12.5).color(TEXT));
                        ui.label(
                            RichText::new(human(file_size(path)))
                                .size(11.0)
                                .color(MUTED),
                        );
                        if !single {
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    if ui
                                        .add(
                                            egui::Button::new(
                                                RichText::new("x").size(11.0).color(MUTED),
                                            )
                                            .fill(Color32::TRANSPARENT)
                                            .stroke(Stroke::NONE),
                                        )
                                        .clicked()
                                    {
                                        remove = Some(i);
                                    }
                                },
                            );
                        }
                    });
                }
                if single {
                    ui.label(
                        RichText::new("one base only - adding another replaces it")
                            .size(10.5)
                            .color(MUTED.gamma_multiply(0.75)),
                    );
                }
            }
        });

    if let Some(i) = remove {
        files.remove(i);
    }

    CardOut {
        rect: response.response.rect,
        add,
    }
}

// ---------------------------------------------------------------------------
// eframe glue
// ---------------------------------------------------------------------------

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.poll();
        self.poll_pick();
        self.poll_download();
        self.persist_settings();

        egui::CentralPanel::default().show(ui, |ui| {
            // The header stays put; only the settings/log below it scroll.
            ui.add_space(6.0);
            self.header(ui);

            egui::ScrollArea::vertical()
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    self.inputs(ui);
                    ui.add_space(6.0);
                    self.output_section(ui);
                    ui.add_space(4.0);
                    self.advanced_section(ui);
                    ui.add_space(6.0);
                    self.build_section(ui);
                    self.footer(ui);
                    ui.add_space(8.0);
                });
        });

        self.handle_drops(ui);

        if self.running {
            ui.ctx()
                .request_repaint_after(Duration::from_millis(90));
        }
        if self.downloading || self.picker_open() {
            ui.ctx()
                .request_repaint_after(Duration::from_millis(120));
        }
    }

    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        [0.039, 0.055, 0.090, 1.0]
    }
}

pub fn run(initial: Vec<PathBuf>) {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1060.0, 880.0])
            .with_min_inner_size([720.0, 520.0])
            .with_title("NX Fusion - base + update + DLC merger"),
        ..Default::default()
    };
    let _ = eframe::run_native(
        "NX Fusion",
        options,
        Box::new(move |cc| Ok(Box::new(App::new(cc, initial)))),
    );
}

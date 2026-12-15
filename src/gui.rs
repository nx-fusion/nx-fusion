//! The desktop UI, built on GPUI (Zed's GPU-accelerated UI framework).
//!
//! GPUI has no text field, checkbox or progress widget of its own, so the few
//! controls this app needs are small helpers at the bottom of this file.
//! Anything slow (file dialogs, nstool probing, the merge itself) runs on a
//! worker thread and reports back through a channel that the UI polls.

use crate::download::{self, NSTOOL_VERSION};
use crate::nstool::Nstool;
use crate::pipeline::{self, Config, Event, Report};
use crate::probe::Probe;
use crate::settings::{self, Settings};
use gpui::{
    div, prelude::*, px, relative, rgb, rgb_to_hsla, size, Bounds, ClickEvent, Context,
    ExternalPaths, FocusHandle, FontWeight, Hsla, KeyDownEvent, ScrollHandle, Stateful,
    TitlebarOptions, Window, WindowBounds, WindowOptions,
};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;
use std::time::{Duration, Instant};

// ---------------------------------------------------------------------------
// Palette
// ---------------------------------------------------------------------------

const BG: u32 = 0x0A0E17;
const CARD: u32 = 0x131B2A;
const CARD_DEEP: u32 = 0x0D131F;
const LINE: u32 = 0x212E42;
const TEXT: u32 = 0xE7EEF9;
const MUTED: u32 = 0x8D9FB8;
const CYAN: u32 = 0x22D3EE;
const VIOLET: u32 = 0xA78BFA;
const PINK: u32 = 0xF472B6;
const GREEN: u32 = 0x34D399;
const RED: u32 = 0xF87171;
const AMBER: u32 = 0xFBBF24;

fn c(hex: u32) -> Hsla {
    rgb_to_hsla(rgb(hex))
}

fn alpha(hex: u32, a: f32) -> Hsla {
    Hsla { alpha: a, ..c(hex) }
}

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

fn file_size(path: &Path) -> u64 {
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

// ---------------------------------------------------------------------------
// State
// ---------------------------------------------------------------------------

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

/// The single-line text fields.
#[derive(Clone, Copy, PartialEq, Eq)]
enum FieldId {
    Out,
    Work,
    Nstool,
    Keys,
}

/// The checkboxes.
#[derive(Clone, Copy)]
enum Toggle {
    AutoName,
    Atmosphere,
    Separate,
    Zip,
    Verify,
    Force,
    KeepTemp,
}

/// Which input card a path belongs to. `Any` = dropped outside every card.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Slot {
    Base,
    Updates,
    Addons,
    Any,
}

impl Slot {
    fn index(self) -> usize {
        match self {
            Slot::Base => 0,
            Slot::Updates => 1,
            Slot::Addons => 2,
            Slot::Any => 3,
        }
    }
}

/// A path whose content type has been checked on a worker thread.
struct Classified {
    path: PathBuf,
    kind: String,
    requested: usize,
}

pub struct App {
    base: Vec<PathBuf>,
    updates: Vec<PathBuf>,
    addons: Vec<PathBuf>,

    out: String,
    work: String,
    nstool: String,
    keys: String,
    fields: [FocusHandle; 4],

    atmosphere: bool,
    separate_addons: bool,
    zip: bool,
    verify: bool,
    keep_temp: bool,
    force: bool,
    auto_name: bool,
    advanced_open: bool,

    saved: Settings,
    pick_rx: Option<Receiver<(Pick, Vec<PathBuf>)>>,
    probe_tx: Sender<Classified>,
    probe_rx: Receiver<Classified>,
    pending_probes: usize,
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

    body_scroll: ScrollHandle,
    log_scroll: ScrollHandle,
}

impl App {
    fn new(cx: &mut Context<Self>, initial: Vec<PathBuf>) -> Self {
        let st = settings::load();
        let out = if !st.out_parent.trim().is_empty() {
            st.out_parent.clone()
        } else {
            std::env::current_dir()
                .map(|d| d.join("merged").to_string_lossy().into_owned())
                .unwrap_or_else(|_| "merged".to_string())
        };
        let (probe_tx, probe_rx) = mpsc::channel();

        let mut app = Self {
            base: Vec::new(),
            updates: Vec::new(),
            addons: Vec::new(),
            out,
            work: st.work_dir.clone(),
            nstool: st.nstool.clone(),
            keys: st.keys.clone(),
            fields: [
                cx.focus_handle(),
                cx.focus_handle(),
                cx.focus_handle(),
                cx.focus_handle(),
            ],
            atmosphere: st.atmosphere,
            separate_addons: st.separate_addons,
            zip: st.zip,
            verify: st.verify,
            keep_temp: st.keep_temp,
            force: st.force,
            auto_name: st.auto_name,
            advanced_open: false,
            saved: st,
            pick_rx: None,
            probe_tx,
            probe_rx,
            pending_probes: 0,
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
            body_scroll: ScrollHandle::new(),
            log_scroll: ScrollHandle::new(),
        };

        // Files passed on the command line are routed by their own metadata.
        app.queue_paths(Slot::Any, initial);

        // Drive background channels roughly 11 times a second for as long as the window lives.
        cx.spawn(async move |this, cx| loop {
            cx.background_executor()
                .timer(Duration::from_millis(90))
                .await;
            if this.update(cx, |app, cx| app.tick(cx)).is_err() {
                break;
            }
        })
        .detach();

        app
    }

    // -----------------------------------------------------------------------
    // Settings and text fields
    // -----------------------------------------------------------------------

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

    fn field(&self, id: FieldId) -> &String {
        match id {
            FieldId::Out => &self.out,
            FieldId::Work => &self.work,
            FieldId::Nstool => &self.nstool,
            FieldId::Keys => &self.keys,
        }
    }

    fn field_mut(&mut self, id: FieldId) -> &mut String {
        match id {
            FieldId::Out => &mut self.out,
            FieldId::Work => &mut self.work,
            FieldId::Nstool => &mut self.nstool,
            FieldId::Keys => &mut self.keys,
        }
    }

    fn on_key(&mut self, id: FieldId, ev: &KeyDownEvent, cx: &mut Context<Self>) {
        let m = &ev.keystroke.modifiers;
        let key = ev.keystroke.key.as_str();
        if (m.control || m.platform) && key == "v" {
            if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
                self.field_mut(id).push_str(text.trim());
            }
        } else if key == "backspace" {
            self.field_mut(id).pop();
        } else if !(m.control || m.platform || m.alt) {
            if let Some(ch) = ev.keystroke.key_char.as_ref() {
                self.field_mut(id).push_str(ch);
            }
        }
        cx.notify();
    }

    fn toggle(&mut self, t: Toggle) {
        let flag = match t {
            Toggle::AutoName => &mut self.auto_name,
            Toggle::Atmosphere => &mut self.atmosphere,
            Toggle::Separate => &mut self.separate_addons,
            Toggle::Zip => &mut self.zip,
            Toggle::Verify => &mut self.verify,
            Toggle::Force => &mut self.force,
            Toggle::KeepTemp => &mut self.keep_temp,
        };
        *flag = !*flag;
    }

    fn work_dir(&self) -> PathBuf {
        non_empty(&self.work)
            .map(PathBuf::from)
            .unwrap_or_else(settings::default_work_dir)
    }

    fn tool_pair(&self) -> Option<(PathBuf, PathBuf)> {
        pipeline::resolve_tools(
            non_empty(&self.nstool).map(PathBuf::from),
            non_empty(&self.keys).map(PathBuf::from),
        )
        .ok()
    }

    // -----------------------------------------------------------------------
    // Adding files
    // -----------------------------------------------------------------------

    /// Check each path's content type on a worker thread. nstool can take a
    /// while on a big NSP, so the UI never waits for it.
    fn queue_paths(&mut self, slot: Slot, paths: Vec<PathBuf>) {
        let tools = self.tool_pair();
        let work = self.work_dir();
        for path in paths {
            let ext = path
                .extension()
                .map(|e| e.to_string_lossy().to_lowercase())
                .unwrap_or_default();
            if ext != "xci" && ext != "nsp" {
                continue;
            }
            let tx = self.probe_tx.clone();
            let tools = tools.clone();
            let work = work.clone();
            self.pending_probes += 1;
            std::thread::spawn(move || {
                let kind = classify(tools, work, &path, ext == "xci");
                let _ = tx.send(Classified {
                    path,
                    kind,
                    requested: slot.index(),
                });
            });
        }
    }

    fn place(&mut self, item: Classified) {
        let Classified {
            path,
            kind,
            requested,
        } = item;
        let is_xci = path
            .extension()
            .map(|e| e.to_string_lossy().eq_ignore_ascii_case("xci"))
            .unwrap_or(false);
        match kind.as_str() {
            "Application" => self.base = vec![path],
            "Patch" => push_unique(&mut self.updates, path),
            "AddOnContent" => push_unique(&mut self.addons, path),
            _ => match requested {
                0 => self.base = vec![path],
                1 => push_unique(&mut self.updates, path),
                2 => push_unique(&mut self.addons, path),
                _ => {
                    if self.base.is_empty() || is_xci {
                        self.base = vec![path];
                    } else {
                        push_unique(&mut self.updates, path);
                    }
                }
            },
        }
    }

    fn remove(&mut self, slot: Slot, i: usize) {
        match slot {
            Slot::Updates if i < self.updates.len() => {
                self.updates.remove(i);
            }
            Slot::Addons if i < self.addons.len() => {
                self.addons.remove(i);
            }
            _ => {}
        }
    }

    // -----------------------------------------------------------------------
    // Native dialogs (worker thread; macOS needs the main thread)
    // -----------------------------------------------------------------------

    fn open_dialog(&mut self, pick: Pick) {
        if self.pick_rx.is_some() {
            return;
        }
        let (tx, rx) = mpsc::channel();
        self.pick_rx = Some(rx);
        let run = move || {
            let dialog = rfd::FileDialog::new();
            let paths: Vec<PathBuf> = match pick {
                Pick::Base => dialog
                    .set_title("Select the base game dump")
                    .add_filter("Switch dump", &["xci", "nsp", "XCI", "NSP"])
                    .pick_files()
                    .unwrap_or_default(),
                Pick::Updates => dialog
                    .set_title("Select update .nsp files")
                    .add_filter("NSP", &["nsp", "NSP"])
                    .pick_files()
                    .unwrap_or_default(),
                Pick::Addons => dialog
                    .set_title("Select add-on / DLC .nsp files")
                    .add_filter("NSP", &["nsp", "NSP"])
                    .pick_files()
                    .unwrap_or_default(),
                Pick::OutFolder => dialog
                    .set_title("Choose the output folder")
                    .pick_folder()
                    .into_iter()
                    .collect(),
                Pick::WorkFolder => dialog
                    .set_title("Choose the temporary work folder")
                    .pick_folder()
                    .into_iter()
                    .collect(),
                Pick::Nstool => dialog
                    .set_title("Select nstool executable")
                    .pick_file()
                    .into_iter()
                    .collect(),
                Pick::Keys => dialog
                    .set_title("Select prod.keys")
                    .pick_file()
                    .into_iter()
                    .collect(),
            };
            (pick, paths)
        };
        if cfg!(target_os = "macos") {
            let _ = tx.send(run());
        } else {
            std::thread::spawn(move || {
                let _ = tx.send(run());
            });
        }
    }

    fn apply_pick(&mut self, pick: Pick, paths: Vec<PathBuf>) {
        let first = || paths.first().map(|p| p.to_string_lossy().into_owned());
        match pick {
            Pick::Base => self.queue_paths(Slot::Base, paths.into_iter().take(1).collect()),
            Pick::Updates => self.queue_paths(Slot::Updates, paths),
            Pick::Addons => self.queue_paths(Slot::Addons, paths),
            Pick::OutFolder => self.out = first().unwrap_or(self.out.clone()),
            Pick::WorkFolder => self.work = first().unwrap_or(self.work.clone()),
            Pick::Nstool => self.nstool = first().unwrap_or(self.nstool.clone()),
            Pick::Keys => self.keys = first().unwrap_or(self.keys.clone()),
        }
    }

    // -----------------------------------------------------------------------
    // Background work
    // -----------------------------------------------------------------------

    fn start_download(&mut self) {
        let (tx, rx) = mpsc::channel::<download::Progress>();
        self.dl_rx = Some(rx);
        self.downloading = true;
        self.dl_status = "downloading nstool...".to_string();
        std::thread::spawn(move || download::download(&tx));
    }

    fn poll_download(&mut self) {
        let Some(rx) = self.dl_rx.as_ref() else {
            return;
        };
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

    fn poll_pick(&mut self) {
        let Some(rx) = self.pick_rx.as_ref() else {
            return;
        };
        if let Ok((pick, paths)) = rx.try_recv() {
            self.pick_rx = None;
            self.apply_pick(pick, paths);
        }
    }

    fn poll(&mut self) {
        let Some(rx) = self.rx.as_ref() else { return };
        let mut finished = false;
        let mut scrolled = false;
        while let Ok(event) = rx.try_recv() {
            match event {
                Event::Stage(s) => {
                    self.stage = s;
                    self.log.push(String::new());
                    scrolled = true;
                }
                Event::Log(l) => {
                    self.log.push(l);
                    scrolled = true;
                }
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
        if scrolled {
            self.log_scroll.scroll_to_bottom();
        }
    }

    /// Runs every 90 ms: drains worker channels and redraws.
    fn tick(&mut self, cx: &mut Context<Self>) {
        while let Ok(item) = self.probe_rx.try_recv() {
            self.pending_probes = self.pending_probes.saturating_sub(1);
            self.place(item);
        }
        self.poll_pick();
        self.poll();
        self.poll_download();
        self.persist_settings();
        cx.notify();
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

    fn header(&self) -> impl IntoElement {
        div()
            .flex()
            .flex_col()
            .px(px(20.))
            .pt(px(14.))
            .pb(px(6.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(div().w(px(7.)).h(px(42.)).rounded(px(3.5)).bg(c(CYAN)))
                    .child(
                        div()
                            .flex_1()
                            .flex()
                            .flex_col()
                            .child(
                                div()
                                    .text_size(px(31.))
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(c(0xFFFFFF))
                                    .child("NX FUSION"),
                            )
                            .child(
                                div()
                                    .text_size(px(12.5))
                                    .text_color(c(MUTED))
                                    .child("base game + updates + add-ons  ->  one merged exefs/ + romfs/ tree"),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .gap_2()
                            .child(pill(concat!("v", env!("CARGO_PKG_VERSION")), AMBER))
                            .child(pill("nstool engine", VIOLET))
                            .child(pill("any base / update / DLC", CYAN)),
                    ),
            )
            .child(
                div()
                    .mt(px(8.))
                    .h(px(2.))
                    .w_full()
                    .rounded(px(1.))
                    .bg(alpha(CYAN, 0.55)),
            )
    }

    fn inputs(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let base = self.input_card(
            cx,
            Slot::Base,
            "1   BASE GAME",
            "the .xci or .nsp you own",
            CYAN,
            &self.base,
            true,
        );
        let updates = self.input_card(
            cx,
            Slot::Updates,
            "2   UPDATES",
            "add every update .nsp you have - newest wins",
            VIOLET,
            &self.updates,
            false,
        );
        let addons = self.input_card(
            cx,
            Slot::Addons,
            "3   ADD-ON CONTENT",
            "DLC .nsp files - add as many as you need",
            PINK,
            &self.addons,
            false,
        );
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(base)
            .child(updates)
            .child(addons)
    }

    fn input_card(
        &self,
        cx: &mut Context<Self>,
        slot: Slot,
        title: &'static str,
        hint: &'static str,
        accent: u32,
        files: &[PathBuf],
        single: bool,
    ) -> impl IntoElement {
        let add = self
            .btn(("add", slot.index()), "+ Add", accent, accent, 0.10, 0.55)
            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                let pick = match slot {
                    Slot::Base => Pick::Base,
                    Slot::Updates => Pick::Updates,
                    _ => Pick::Addons,
                };
                this.open_dialog(pick);
                cx.notify();
            }));

        let mut body = div().flex().flex_col().gap_1().mt(px(4.));
        if files.is_empty() {
            body = body.child(
                div()
                    .text_size(px(11.))
                    .text_color(alpha(MUTED, 0.8))
                    .child("drop files here, or use + Add"),
            );
        } else {
            for (i, path) in files.iter().enumerate() {
                let name = path
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| path.display().to_string());
                let mut row = div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(div().text_size(px(12.)).text_color(c(accent)).child(">"))
                    .child(div().text_size(px(12.5)).text_color(c(TEXT)).child(name))
                    .child(
                        div()
                            .text_size(px(11.))
                            .text_color(c(MUTED))
                            .child(human(file_size(path))),
                    );
                if !single {
                    row = row.child(div().flex_1()).child(
                        div()
                            .id(("remove", slot.index() * 1000 + i))
                            .px(px(6.))
                            .rounded(px(4.))
                            .text_size(px(11.))
                            .text_color(c(MUTED))
                            .cursor_pointer()
                            .hover(|s| s.text_color(c(RED)))
                            .child("x")
                            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                this.remove(slot, i);
                                cx.notify();
                            })),
                    );
                }
                body = body.child(row);
            }
            if single {
                body = body.child(
                    div()
                        .text_size(px(10.5))
                        .text_color(alpha(MUTED, 0.75))
                        .child("one base only - adding another replaces it"),
                );
            }
        }

        let count = if files.is_empty() {
            None
        } else {
            Some(files.len().to_string())
        };

        div()
            .flex()
            .flex_col()
            .rounded(px(12.))
            .border_1()
            .border_color(c(LINE))
            .bg(c(CARD))
            .px(px(14.))
            .py(px(10.))
            .on_drop(cx.listener(move |this, paths: &ExternalPaths, _, cx| {
                this.queue_paths(slot, paths.0.to_vec());
                cx.notify();
            }))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .text_size(px(12.5))
                            .font_weight(FontWeight::BOLD)
                            .text_color(c(accent))
                            .child(title),
                    )
                    .child(div().text_size(px(11.)).text_color(c(MUTED)).child(hint))
                    .child(div().flex_1())
                    .children(
                        count.map(|n| div().text_size(px(11.5)).text_color(c(MUTED)).child(n)),
                    )
                    .child(add),
            )
            .child(body)
    }

    fn output_section(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let out_hint = if self.auto_name {
            "the game folder is created inside this folder"
        } else {
            "where exefs/ and romfs/ will be written"
        };
        let out_label = if self.auto_name {
            "Base folder"
        } else {
            "Output folder"
        };

        let browse = self
            .btn(("browse", 0usize), "Browse", CYAN, CYAN, 0.10, 0.55)
            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                this.open_dialog(Pick::OutFolder);
                cx.notify();
            }));

        card(
            "4   OUTPUT",
            AMBER,
            div()
                .flex()
                .flex_col()
                .gap_2()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(label(out_label))
                        .child(self.text_field(cx, FieldId::Out, out_hint))
                        .child(browse),
                )
                .child(self.check(cx, Toggle::AutoName, "Name the output folder after the game", self.auto_name))
                .child(note(if self.auto_name {
                    "      e.g.  <base folder>/the-legend-of-zelda-breath-of-the-wild"
                } else {
                    "      exefs/ and romfs/ are written directly in the folder above."
                }))
                .child(note("exefs/ + romfs/ are always written - that is the merged game."))
                .child(self.check(
                    cx,
                    Toggle::Atmosphere,
                    "Also write an Atmosphere / emulator mod  ->  contents/<TITLE ID>/exefs|romfs",
                    self.atmosphere,
                ))
                .child(note(
                    "      This is the layout Breath of the Wild mods expect on an SD card or in Ryujinx.",
                ))
                .child(self.check(
                    cx,
                    Toggle::Separate,
                    "Write add-ons as separate aoc1, aoc2, ... folders",
                    self.separate_addons,
                ))
                .child(note(
                    "      Use this when another tool expects  exefs/ romfs/ aoc1/ aoc2/  (Savage Wind layout).",
                ))
                .child(self.check(cx, Toggle::Zip, "Also pack the merged tree into one .zip", self.zip))
                .child(note(
                    "      <title>+v<version>+<add-on>+<add-on>.zip, e.g. the-legend-of-zelda-breath-of-the-wild+v1114112+sxs-tlz1+sxs-tlz2.zip",
                )),
        )
    }

    fn advanced_section(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let toggle = self
            .btn(
                "advanced",
                if self.advanced_open {
                    "Advanced  v"
                } else {
                    "Advanced  >"
                },
                MUTED,
                LINE,
                0.0,
                0.8,
            )
            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                this.advanced_open = !this.advanced_open;
                cx.notify();
            }));

        let mut col = div().flex().flex_col().gap_2().child(toggle);
        if self.advanced_open {
            let nstool_browse = self
                .btn(("nstool-browse", 0usize), "...", MUTED, LINE, 0.0, 0.8)
                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                    this.open_dialog(Pick::Nstool);
                    cx.notify();
                }));
            let download_label = if self.downloading {
                "Downloading..."
            } else {
                "Download"
            };
            let mut download_btn =
                self.btn(("download", 0usize), download_label, CYAN, CYAN, 0.10, 0.55);
            if !self.downloading {
                download_btn = download_btn.on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                    this.start_download();
                    cx.notify();
                }));
            }

            let keys_browse = self
                .btn(("keys-browse", 0usize), "...", MUTED, LINE, 0.0, 0.8)
                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                    this.open_dialog(Pick::Keys);
                    cx.notify();
                }));
            let work_browse = self
                .btn(("work-browse", 0usize), "Browse", MUTED, LINE, 0.0, 0.8)
                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                    this.open_dialog(Pick::WorkFolder);
                    cx.notify();
                }));

            let mut status = div();
            if !self.downloading && !self.dl_status.is_empty() {
                status = status.child(note(&self.dl_status));
            }
            let status = status.child(note(&format!(
                "Download fetches nstool {NSTOOL_VERSION} for this system."
            )));

            let body = div()
                .flex()
                .flex_col()
                .gap_2()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(label("nstool"))
                        .child(self.text_field(
                            cx,
                            FieldId::Nstool,
                            "auto-detect: next to this app, bin/, PATH",
                        ))
                        .child(nstool_browse)
                        .child(download_btn),
                )
                .child(status)
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(label("prod.keys"))
                        .child(self.text_field(
                            cx,
                            FieldId::Keys,
                            "auto-detect: switch/prod.keys, .switch/prod.keys",
                        ))
                        .child(keys_browse),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(label("temp folder"))
                        .child(self.text_field(cx, FieldId::Work, "empty = the system temp folder"))
                        .child(work_browse),
                )
                .child(note(
                    "      Unpacked NCAs are written here; use a fast disk with enough room (the game plus its update and DLC).",
                ))
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .gap_4()
                        .child(self.check(cx, Toggle::Verify, "Verify every file against nstool", self.verify))
                        .child(self.check(cx, Toggle::Force, "Overwrite output folder", self.force))
                        .child(self.check(cx, Toggle::KeepTemp, "Keep temp files", self.keep_temp)),
                )
                .child(note(
                    "Verification re-reads nstool's merged file list and refuses to call the job done if a single file is missing or extra.",
                ));

            col = col.child(
                div()
                    .flex()
                    .flex_col()
                    .rounded(px(10.))
                    .border_1()
                    .border_color(c(LINE))
                    .bg(c(CARD_DEEP))
                    .px(px(14.))
                    .py(px(10.))
                    .child(body),
            );
        }
        col
    }

    fn build_section(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let enabled = self.can_build();
        let label_text = if self.running {
            "WORKING..."
        } else {
            "BUILD MERGED TREE"
        };
        let build_bg = if enabled { c(CYAN) } else { c(0x2A3648) };
        let build_fg = if enabled { c(0x030B14) } else { c(MUTED) };

        let mut build = div()
            .id("build")
            .flex()
            .items_center()
            .justify_center()
            .w(px(260.))
            .h(px(44.))
            .rounded(px(10.))
            .bg(build_bg)
            .text_size(px(17.))
            .font_weight(FontWeight::BOLD)
            .text_color(build_fg)
            .child(label_text);
        if !self.running {
            build = build
                .cursor_pointer()
                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                    if this.running {
                        return;
                    }
                    if this.base.is_empty() {
                        this.error = Some("Add the base game first.".to_string());
                    } else if this.out.trim().is_empty() {
                        this.error = Some("Choose an output folder.".to_string());
                    } else {
                        this.start();
                    }
                    cx.notify();
                }));
        }

        let mut row = div().flex().items_center().gap_3().child(build);
        if self.running {
            let cancel = div()
                .id("cancel")
                .flex()
                .items_center()
                .justify_center()
                .w(px(110.))
                .h(px(44.))
                .rounded(px(10.))
                .border_1()
                .border_color(alpha(RED, 0.5))
                .bg(c(0x2A1418))
                .text_size(px(13.))
                .text_color(c(RED))
                .cursor_pointer()
                .child("Cancel")
                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                    this.cancel.store(true, Ordering::Relaxed);
                    this.stage = "Cancelling...".to_string();
                    cx.notify();
                }));
            row = row.child(cancel);
            if let Some(started) = self.started {
                row = row.child(note(&format!("{:.0}s", started.elapsed().as_secs_f64())));
            }
        } else {
            let n = self.base.len() + self.updates.len() + self.addons.len();
            row = row.child(note(&format!(
                "{} input file{}",
                n,
                if n == 1 { "" } else { "s" }
            )));
        }
        if self.pending_probes > 0 {
            row = row.child(note(&format!(
                "checking {} file(s)...",
                self.pending_probes
            )));
        }

        let mut col = div().flex().flex_col().gap_2().mt(px(4.)).child(row);

        if self.running || !self.stage.is_empty() {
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
            col = col.child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(div().text_size(px(11.5)).text_color(c(TEXT)).child(text))
                    .child(
                        div().h(px(8.)).w_full().rounded(px(4.)).bg(c(LINE)).child(
                            div()
                                .h_full()
                                .w(relative(frac))
                                .rounded(px(4.))
                                .bg(c(if self.running { CYAN } else { GREEN })),
                        ),
                    ),
            );
        }

        if let Some(error) = &self.error {
            col = col.child(
                div()
                    .flex()
                    .gap_2()
                    .rounded(px(10.))
                    .border_1()
                    .border_color(alpha(RED, 0.6))
                    .bg(c(0x2A1216))
                    .px(px(12.))
                    .py(px(10.))
                    .child(
                        div()
                            .text_size(px(15.))
                            .font_weight(FontWeight::BOLD)
                            .text_color(c(RED))
                            .child("!"),
                    )
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(c(0xFFD5D5))
                            .child(error.clone()),
                    ),
            );
        }

        if let Some(report) = &self.result {
            let open = self
                .btn(("open", 0usize), "Open folder", TEXT, LINE, 0.0, 0.8)
                .on_click({
                    let out_dir = report.out_dir.clone();
                    move |_: &ClickEvent, _, _| open_path(&out_dir)
                });
            let mut result = div()
                .flex()
                .flex_col()
                .gap_1()
                .rounded(px(10.))
                .border_1()
                .border_color(alpha(GREEN, 0.55))
                .bg(c(0x0C241E))
                .px(px(14.))
                .py(px(12.))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .child(
                            div()
                                .text_size(px(15.))
                                .font_weight(FontWeight::BOLD)
                                .text_color(c(GREEN))
                                .child("MERGE COMPLETE"),
                        )
                        .child(div().flex_1())
                        .child(open),
                )
                .child(div().text_size(px(12.)).text_color(c(TEXT)).child(format!(
                    "{} files in exefs/  |  {} files in romfs/  |  {}  |  {:.1}s",
                    report.exefs_files,
                    report.romfs_files,
                    human(report.bytes),
                    report.seconds
                )))
                .child(
                    div()
                        .text_size(px(11.5))
                        .text_color(c(MUTED))
                        .child(format!(
                            "title {}   |   v{}   |   base {}",
                            report.title_id, report.version, report.base_label
                        )),
                );
            for extra in &report.extras {
                result = result.child(
                    div()
                        .text_size(px(11.5))
                        .text_color(c(MUTED))
                        .child(format!("also: {extra}")),
                );
            }
            col = col.child(result);
        }

        if !self.log.is_empty() {
            let mut lines = div().flex().flex_col();
            for line in &self.log {
                let color = if line.starts_with("    !") {
                    AMBER
                } else if line.starts_with("==>") {
                    CYAN
                } else {
                    MUTED
                };
                lines = lines.child(
                    div()
                        .font_family("monospace")
                        .text_size(px(11.))
                        .text_color(c(color))
                        .child(if line.is_empty() {
                            " ".to_string()
                        } else {
                            line.clone()
                        }),
                );
            }
            col = col.child(
                div()
                    .id("log")
                    .mt(px(6.))
                    .h(px(660.))
                    .rounded(px(10.))
                    .border_1()
                    .border_color(c(LINE))
                    .bg(c(CARD_DEEP))
                    .px(px(10.))
                    .py(px(8.))
                    .overflow_y_scroll()
                    .track_scroll(&self.log_scroll)
                    .child(lines),
            );
        }
        col
    }

    fn footer(&self) -> impl IntoElement {
        div()
            .mt(px(6.))
            .pt(px(8.))
            .border_t_1()
            .border_color(c(LINE))
            .flex()
            .flex_wrap()
            .gap_2()
            .child(note(
                "Drop .xci / .nsp files anywhere: onto a section to place them, otherwise base first then updates.",
            ))
            .child(note("|"))
            .child(note(
                "Uses nstool for BKTR/update reconstruction. Your dumps and keys never leave this machine.",
            ))
    }

    // -----------------------------------------------------------------------
    // Small widgets
    // -----------------------------------------------------------------------

    fn btn(
        &self,
        id: impl Into<gpui::ElementId>,
        text: &str,
        fg: u32,
        accent: u32,
        fill: f32,
        border: f32,
    ) -> Stateful<gpui::Div> {
        div()
            .id(id)
            .px(px(12.))
            .py(px(6.))
            .rounded(px(8.))
            .border_1()
            .border_color(alpha(accent, border))
            .bg(alpha(accent, fill))
            .text_size(px(12.5))
            .text_color(c(fg))
            .cursor_pointer()
            .hover(|s| s.opacity(0.85))
            .child(text.to_string())
    }

    fn text_field(&self, cx: &mut Context<Self>, id: FieldId, hint: &str) -> impl IntoElement {
        let index = id as usize;
        let value = self.field(id);
        let shown = if value.is_empty() {
            div().text_color(alpha(MUTED, 0.7)).child(hint.to_string())
        } else {
            div().text_color(c(TEXT)).child(value.clone())
        };
        div()
            .id(("field", index))
            .track_focus(&self.fields[index])
            .flex_1()
            .min_w(px(120.))
            .h(px(30.))
            .px(px(8.))
            .flex()
            .items_center()
            .rounded(px(6.))
            .border_1()
            .border_color(c(LINE))
            .bg(c(CARD_DEEP))
            .text_size(px(12.5))
            .overflow_hidden()
            .focus(|s| s.border_color(c(CYAN)))
            .on_key_down(cx.listener(move |this, ev: &KeyDownEvent, _, cx| {
                this.on_key(id, ev, cx);
            }))
            .child(shown)
    }

    fn check(&self, cx: &mut Context<Self>, t: Toggle, text: &str, on: bool) -> impl IntoElement {
        let key = t as usize;
        div()
            .id(("toggle", key))
            .flex()
            .items_center()
            .gap_2()
            .cursor_pointer()
            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                this.toggle(t);
                cx.notify();
            }))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_center()
                    .size(px(16.))
                    .rounded(px(4.))
                    .border_1()
                    .border_color(if on { c(CYAN) } else { c(LINE) })
                    .bg(if on { alpha(CYAN, 0.2) } else { c(CARD_DEEP) })
                    .text_size(px(12.))
                    .text_color(c(CYAN))
                    .child(if on { "✓" } else { "" }),
            )
            .child(
                div()
                    .text_size(px(12.5))
                    .text_color(c(TEXT))
                    .child(text.to_string()),
            )
    }
}

impl Render for App {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut body = div()
            .id("body")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .track_scroll(&self.body_scroll)
            .px(px(20.))
            .pb(px(8.))
            .flex()
            .flex_col()
            .gap_3()
            .child(self.inputs(cx))
            .child(self.output_section(cx))
            .child(self.advanced_section(cx))
            .child(self.build_section(cx));
        body = body.child(self.footer());

        // Cards claim drops that land on them, so this only sees the rest.
        div()
            .id("root")
            .size_full()
            .flex()
            .flex_col()
            .bg(c(BG))
            .text_color(c(TEXT))
            .text_size(px(13.5))
            .on_drop(cx.listener(|this, paths: &ExternalPaths, _, cx| {
                this.queue_paths(Slot::Any, paths.0.to_vec());
                cx.notify();
            }))
            .child(self.header())
            .child(body)
    }
}

// ---------------------------------------------------------------------------
// Content-type check (runs on a worker thread)
// ---------------------------------------------------------------------------

/// The metadata-driven kind of a dump: "Application", "Patch", "AddOnContent",
/// or "" when it cannot be determined. XCI is always the base game.
fn classify(tools: Option<(PathBuf, PathBuf)>, work: PathBuf, path: &Path, is_xci: bool) -> String {
    if is_xci {
        return "Application".to_string();
    }
    let Some((nt_exe, keys)) = tools else {
        return String::new();
    };
    let nt = Nstool::new(nt_exe, keys);
    Probe::new(&nt, work)
        .classify(path)
        .ok()
        .map(|cnmt| cnmt.kind)
        .unwrap_or_default()
}

fn open_path(path: &Path) {
    #[cfg(target_os = "windows")]
    let _ = std::process::Command::new("explorer").arg(path).spawn();
    #[cfg(target_os = "macos")]
    let _ = std::process::Command::new("open").arg(path).spawn();
    #[cfg(all(unix, not(target_os = "macos")))]
    let _ = std::process::Command::new("xdg-open").arg(path).spawn();
}

// ---------------------------------------------------------------------------
// Free-standing building blocks
// ---------------------------------------------------------------------------

fn pill(text: &str, color: u32) -> impl IntoElement {
    div()
        .px(px(9.))
        .py(px(4.))
        .rounded(px(9.))
        .bg(alpha(color, 0.12))
        .text_size(px(11.))
        .text_color(c(color))
        .child(text.to_string())
}

fn label(text: &str) -> impl IntoElement {
    div()
        .text_size(px(12.))
        .text_color(c(MUTED))
        .child(text.to_string())
}

fn note(text: &str) -> impl IntoElement {
    div()
        .text_size(px(11.))
        .text_color(c(MUTED))
        .child(text.to_string())
}

fn card(title: &'static str, accent: u32, content: impl IntoElement) -> impl IntoElement {
    div()
        .flex()
        .flex_col()
        .gap_2()
        .rounded(px(12.))
        .border_1()
        .border_color(c(LINE))
        .bg(c(CARD))
        .px(px(14.))
        .py(px(12.))
        .child(
            div()
                .text_size(px(13.))
                .font_weight(FontWeight::BOLD)
                .text_color(c(accent))
                .child(title),
        )
        .child(content)
}

// ---------------------------------------------------------------------------
// Entry point
// ---------------------------------------------------------------------------

pub fn run(initial: Vec<PathBuf>) {
    gpui_ce_platform::application().run(move |cx: &mut gpui::App| {
        cx.set_app_identity("com.nxfusion.app", "NX Fusion");
        #[cfg(target_os = "linux")]
        let icon = match image::load_from_memory(include_bytes!("../assets/icon.png")) {
            Ok(image) => Some(std::sync::Arc::new(image.to_rgba8())),
            Err(error) => {
                eprintln!("failed to load application icon: {error}");
                None
            }
        };
        let bounds = Bounds::centered(None, size(px(1060.), px(880.)), cx);
        let options = WindowOptions {
            app_id: Some("com.nxfusion.app".into()),
            #[cfg(target_os = "linux")]
            icon,
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            window_min_size: Some(size(px(720.), px(520.))),
            titlebar: Some(TitlebarOptions {
                title: Some("NX Fusion - base + update + DLC merger".into()),
                ..Default::default()
            }),
            ..Default::default()
        };
        let opened = cx.open_window(options, move |_window, cx| {
            cx.new(|cx| App::new(cx, initial))
        });
        if let Err(error) = opened {
            eprintln!("failed to open window: {error}");
            cx.quit();
        }
        cx.on_window_closed(|cx, _| {
            if cx.windows().is_empty() {
                cx.quit();
            }
        })
        .detach();
        cx.activate(true);
    });
}

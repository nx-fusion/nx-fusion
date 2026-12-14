//! Thin wrapper around the `nstool` executable.
//!
//! nstool does the actual Nintendo container parsing, ticket handling and the
//! Patch RomFS (BKTR) reconstruction.  Everything here is just process
//! orchestration plus text parsing of nstool's human readable output.

use std::io::{BufRead, BufReader};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};

pub struct Nstool {
    pub exe: PathBuf,
    pub keys: PathBuf,
}

pub struct RunOutput {
    pub code: i32,
    pub text: String,
    /// True when nstool died on a signal (segfault, abort) instead of exiting.
    pub crashed: bool,
}

impl RunOutput {
    pub fn ok(&self) -> bool {
        self.code == 0
    }

    /// Hint shown when nstool segfaults. 1.9.2 dereferences an empty BKTR
    /// subsection table, which some update NCAs legitimately have.
    pub fn crash_hint(&self) -> Option<&'static str> {
        if !self.crashed {
            return None;
        }
        Some(
            "nstool crashed instead of reporting an error.\n\
             nstool 1.9.2 has a known bug with update NCAs that have an empty RomFS patch table.\n\
             Press Download next to the nstool field to fetch the patched build, or pick it under Advanced.",
        )
    }

    pub fn tail(&self, lines: usize) -> String {
        let all: Vec<&str> = self.text.lines().collect();
        let start = all.len().saturating_sub(lines);
        all[start..].join("\n")
    }
}

impl Nstool {
    pub fn new(exe: PathBuf, keys: PathBuf) -> Self {
        Self { exe, keys }
    }

    fn full_args(&self, args: &[&str]) -> Vec<String> {
        let mut v = vec!["-k".to_string(), self.keys.to_string_lossy().into_owned()];
        v.extend(args.iter().map(|s| (*s).to_string()));
        v
    }

    pub fn run(&self, args: &[&str]) -> Result<RunOutput, String> {
        self.run_stream(args, None, |_| {})
    }

    /// Run nstool, streaming every stdout line to `on_line`.
    /// If `cancel` is set, the child process is killed as soon as possible.
    pub fn run_stream(
        &self,
        args: &[&str],
        cancel: Option<&AtomicBool>,
        mut on_line: impl FnMut(&str),
    ) -> Result<RunOutput, String> {
        let full = self.full_args(args);

        let mut cmd = Command::new(&self.exe);
        cmd.args(&full)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());

        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            // CREATE_NO_WINDOW
            cmd.creation_flags(0x0800_0000);
        }

        let mut child = cmd.spawn().map_err(|e| {
            format!(
                "could not start nstool at {}: {e}\nHint: put nstool next to this app or pick it in Advanced.",
                self.exe.display()
            )
        })?;

        let stderr = child.stderr.take();
        let err_thread = std::thread::spawn(move || {
            let mut s = String::new();
            if let Some(se) = stderr {
                for line in BufReader::new(se).lines().map_while(Result::ok) {
                    s.push_str(&line);
                    s.push('\n');
                }
            }
            s
        });

        let mut text = String::new();
        if let Some(out) = child.stdout.take() {
            for line in BufReader::new(out).lines() {
                let line = match line {
                    Ok(l) => l,
                    Err(_) => break,
                };
                on_line(&line);
                if text.len() < 8 * 1024 * 1024 {
                    text.push_str(&line);
                    text.push('\n');
                }
                if let Some(flag) = cancel {
                    if flag.load(Ordering::Relaxed) {
                        let _ = child.kill();
                        let _ = child.wait();
                        let _ = err_thread.join();
                        return Err("cancelled".to_string());
                    }
                }
            }
        }

        let status = child.wait().map_err(|e| e.to_string())?;
        let err = err_thread.join().unwrap_or_default();
        if text.len() < 8 * 1024 * 1024 {
            text.push_str(&err);
        }

        if let Some(flag) = cancel {
            if flag.load(Ordering::Relaxed) {
                return Err("cancelled".to_string());
            }
        }

        #[cfg(unix)]
        let crashed = {
            use std::os::unix::process::ExitStatusExt;
            status.signal().is_some()
        };
        // STATUS_ACCESS_VIOLATION, STATUS_CONTROL_C_EXIT, STATUS_STACK_BUFFER_OVERRUN.
        #[cfg(windows)]
        let crashed = matches!(
            status.code(),
            Some(-1073741819) | Some(-1073741510) | Some(-1073740791)
        );
        #[cfg(not(any(unix, windows)))]
        let crashed = false;

        Ok(RunOutput {
            code: status.code().unwrap_or(-1),
            text,
            crashed,
        })
    }
}

// ---------------------------------------------------------------------------
// Text parsing helpers
// ---------------------------------------------------------------------------

fn value_after<'a>(text: &'a str, key: &str) -> Option<&'a str> {
    for line in text.lines() {
        let t = line.trim();
        if let Some(rest) = t.strip_prefix(key) {
            return Some(rest.trim());
        }
    }
    None
}

#[derive(Clone, Debug, Default)]
pub struct NcaInfo {
    pub content_type: String,
    pub prog_id: String,
    pub rights_id: String,
    pub key_generation: String,
}

pub fn parse_nca_info(text: &str) -> NcaInfo {
    let mut info = NcaInfo::default();

    if let Some(v) = value_after(text, "Content Type:") {
        info.content_type = v.split_whitespace().next().unwrap_or("").to_string();
    }
    if let Some(v) = value_after(text, "ProgID:") {
        info.prog_id = v.trim_start_matches("0x").to_uppercase();
    }
    if let Some(v) = value_after(text, "RightsId:") {
        let v = v.split_whitespace().next().unwrap_or("");
        info.rights_id = v.to_uppercase();
    }
    if let Some(v) = value_after(text, "Key Generation:") {
        info.key_generation = v.to_string();
    }
    info
}

#[derive(Clone, Debug, Default)]
pub struct Cnmt {
    pub title_id: String,
    pub version: u64,
    pub kind: String,
    pub app_id: String,
    pub contents: Vec<(String, String)>,
}

impl Cnmt {
    pub fn content_id(&self, kind: &str) -> Option<String> {
        self.contents
            .iter()
            .find(|(t, _)| t.eq_ignore_ascii_case(kind))
            .map(|(_, id)| id.clone())
    }

    pub fn content_ids(&self, kind: &str) -> Vec<String> {
        self.contents
            .iter()
            .filter(|(t, _)| t.eq_ignore_ascii_case(kind))
            .map(|(_, id)| id.clone())
            .collect()
    }
}

pub fn parse_cnmt(text: &str) -> Cnmt {
    let mut c = Cnmt::default();

    if let Some(v) = value_after(text, "TitleId:") {
        c.title_id = v.trim_start_matches("0x").to_uppercase();
    }
    if let Some(v) = value_after(text, "Version:") {
        if let Some(open) = v.find("(v") {
            let rest = &v[open + 2..];
            let digits: String = rest.chars().take_while(|ch| ch.is_ascii_digit()).collect();
            c.version = digits.parse().unwrap_or(0);
        }
    }
    if let Some(v) = value_after(text, "Type:") {
        c.kind = v.split_whitespace().next().unwrap_or("").to_string();
    }
    if let Some(v) = value_after(text, "ApplicationId:") {
        c.app_id = v.trim_start_matches("0x").to_uppercase();
    }

    let mut in_contents = false;
    let mut cur_type = String::new();
    for line in text.lines() {
        let t = line.trim();
        if t.starts_with("ContentInfo") {
            in_contents = true;
            continue;
        }
        if !in_contents {
            continue;
        }
        if t.starts_with("Digest:") || t.starts_with('[') {
            in_contents = false;
            continue;
        }
        if let Some(rest) = t.strip_prefix("Type:") {
            cur_type = rest
                .trim()
                .split_whitespace()
                .next()
                .unwrap_or("")
                .to_string();
        } else if let Some(rest) = t.strip_prefix("Id:") {
            let id = rest.trim().split_whitespace().next().unwrap_or("");
            if !cur_type.is_empty() && !id.is_empty() {
                c.contents.push((cur_type.clone(), id.to_lowercase()));
            }
            cur_type.clear();
        }
    }

    c
}

/// Parsed `[ContentArchive/Tree]` block from `nstool --fstree`.
///
/// Returns paths as `prefix:/partition/relative/path` so callers can decide
/// which output folder each partition belongs to.
pub fn parse_fstree(text: &str) -> Vec<String> {
    let mut result = Vec::new();
    let mut in_tree = false;
    let mut stack: Vec<(usize, String)> = Vec::new();

    for raw in text.lines() {
        let line = raw.trim_end();
        if line.starts_with("[ContentArchive/Tree]") {
            in_tree = true;
            continue;
        }
        if !in_tree {
            continue;
        }
        if line.starts_with('[') {
            break;
        }
        if line.trim().is_empty() {
            continue;
        }

        let indent = line.len() - line.trim_start_matches(' ').len();
        let name = line[indent..].trim_end();
        let is_dir = name.ends_with('/');
        let clean = name.trim_end_matches('/');

        while stack.last().map(|(i, _)| *i >= indent).unwrap_or(false) {
            stack.pop();
        }
        if is_dir {
            stack.push((indent, clean.to_string()));
        } else {
            let mut parts: Vec<&str> = stack.iter().map(|(_, s)| s.as_str()).collect();
            parts.push(clean);
            result.push(parts.join("/"));
        }
    }

    result
}

#[cfg(test)]
mod tests {
    use super::RunOutput;

    fn out(code: i32, crashed: bool) -> RunOutput {
        RunOutput {
            code,
            text: String::new(),
            crashed,
        }
    }

    #[test]
    fn crash_hint_only_for_abnormal_exit() {
        assert!(out(1, false).crash_hint().is_none());
        assert!(out(0, false).crash_hint().is_none());
        let hint = out(-1, true).crash_hint().expect("crashed runs get a hint");
        assert!(hint.contains("Download"), "hint should point at the Download button: {hint}");
    }
}

//! Fast metadata probe used by the UI (without unpacking a whole container).
//!
//! `nstool -t pfs --fstree <nsp>` lists the NSP contents in milliseconds; the
//! CNMT NCA inside is only a few KB, so it can be extracted and read on its
//! own. That is enough to tell a base game, an update and an add-on apart and
//! to read the game name from the base's Control NCA.

use crate::nstool::{parse_cnmt, Cnmt, Nstool};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

/// nstool writes the CNMT into a numbered subfolder (`0/AddOnContent_....cnmt`),
/// so look at every level of the extraction folder.
fn cnmt_files(dir: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut pending = vec![dir.to_path_buf()];
    while let Some(current) = pending.pop() {
        let Ok(entries) = fs::read_dir(&current) else {
            continue;
        };
        for entry in entries.flatten() {
            let p = entry.path();
            if p.is_dir() {
                pending.push(p);
            } else if p
                .extension()
                .map(|e| e.eq_ignore_ascii_case("cnmt"))
                .unwrap_or(false)
            {
                found.push(p);
            }
        }
    }
    found.sort();
    found
}

pub struct Probe<'a> {
    pub nt: &'a Nstool,
    pub work: PathBuf,
}

impl<'a> Probe<'a> {
    pub fn new(nt: &'a Nstool, work: impl Into<PathBuf>) -> Self {
        Self {
            nt,
            work: work.into(),
        }
    }

    fn scratch(&self, label: &str) -> PathBuf {
        let n = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = self
            .work
            .join(format!("probe-{}-{}-{n}", std::process::id(), label));
        let _ = fs::create_dir_all(&dir);
        dir
    }

    /// Classify an NSP without unpacking it. Returns its primary CNMT.
    pub fn classify(&self, path: &Path) -> Result<Cnmt, String> {
        let names = self.pfs_entries(path)?;
        let mut candidates: Vec<String> = names
            .into_iter()
            .filter(|n| n.to_ascii_lowercase().ends_with(".cnmt.nca"))
            .collect();
        candidates.sort();
        candidates.dedup();

        let mut found: Vec<Cnmt> = Vec::new();
        for name in candidates.iter().take(4) {
            if let Some(cnmt) = self.cnmt_from_nsp(path, name)? {
                if !cnmt.title_id.is_empty() {
                    found.push(cnmt);
                }
            }
        }
        if found.is_empty() {
            return Err("no CNMT metadata in this NSP".to_string());
        }

        let primary = ["Application", "Patch", "AddOnContent"]
            .iter()
            .find_map(|kind| {
                let mut group: Vec<&Cnmt> = found.iter().filter(|c| c.kind == *kind).collect();
                group.sort_by_key(|c| std::cmp::Reverse(c.version));
                group.first().map(|c| (*c).clone())
            })
            .unwrap_or_else(|| found[0].clone());
        Ok(primary)
    }

    fn pfs_entries(&self, path: &Path) -> Result<Vec<String>, String> {
        let p = path.to_string_lossy().into_owned();
        let out = self.nt.run(&["-t", "pfs", "--fstree", &p])?;
        if !out.ok() {
            return Err(format!(
                "nstool could not list {}: {}",
                path.display(),
                out.tail(6)
            ));
        }

        let mut entries = Vec::new();
        let mut inside = false;
        for raw in out.text.lines() {
            let line = raw.trim_end();
            if line.starts_with("[PartitionFs/Tree]") {
                inside = true;
                continue;
            }
            if !inside {
                continue;
            }
            if line.starts_with('[') {
                break;
            }
            let name = line.trim();
            if name.is_empty() || name.starts_with("Root:") || name.ends_with('/') {
                continue;
            }
            entries.push(name.to_string());
        }
        Ok(entries)
    }

    fn cnmt_from_nsp(&self, nsp: &Path, name: &str) -> Result<Option<Cnmt>, String> {
        let dir = self.scratch("cnmt-nca");
        let out_path = dir.to_string_lossy().into_owned();
        let nsp_s = nsp.to_string_lossy().into_owned();
        let virtual_path = format!("/{name}");
        let out = self.nt.run(&["-x", &virtual_path, &out_path, &nsp_s])?;
        if !out.ok() {
            let _ = fs::remove_dir_all(&dir);
            return Ok(None);
        }

        let nca = fs::read_dir(&dir)
            .ok()
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path())
            .find(|p| p.is_file());
        let Some(nca) = nca else {
            let _ = fs::remove_dir_all(&dir);
            return Ok(None);
        };

        let parsed = self.cnmt_from_nca(&nca);
        let _ = fs::remove_dir_all(&dir);
        parsed
    }

    fn cnmt_from_nca(&self, nca: &Path) -> Result<Option<Cnmt>, String> {
        let dir = self.scratch("cnmt");
        let dir_s = dir.to_string_lossy().into_owned();
        let nca_s = nca.to_string_lossy().into_owned();
        let out = self.nt.run(&["-x", &dir_s, &nca_s])?;
        if !out.ok() {
            let _ = fs::remove_dir_all(&dir);
            return Ok(None);
        }

        let mut result = None;
        for p in cnmt_files(&dir) {
            let p_s = p.to_string_lossy().into_owned();
            let parsed = self.nt.run(&["-t", "cnmt", &p_s])?;
            if parsed.ok() {
                let cnmt = parse_cnmt(&parsed.text);
                if !cnmt.title_id.is_empty() {
                    result = Some(cnmt);
                    break;
                }
            }
        }
        let _ = fs::remove_dir_all(&dir);
        Ok(result)
    }

    /// Read the human readable game name from the base's Control NCA.
    pub fn title_name(&self, container_dir: &Path, cnmt: &Cnmt) -> Option<String> {
        let control_id = cnmt.content_id("Control")?;
        let wanted = format!("{control_id}.nca");
        let nca = fs::read_dir(container_dir)
            .ok()?
            .flatten()
            .map(|e| e.path())
            .find(|p| {
                p.file_name()
                    .map(|n| n.to_string_lossy().eq_ignore_ascii_case(&wanted))
                    .unwrap_or(false)
            })?;

        let dir = self.scratch("control");
        let dir_s = dir.to_string_lossy().into_owned();
        let nca_s = nca.to_string_lossy().into_owned();
        let out = self.nt.run(&["-x", "/0", &dir_s, &nca_s]).ok()?;
        if !out.ok() {
            let _ = fs::remove_dir_all(&dir);
            return None;
        }

        let nacp = fs::read_dir(&dir)
            .ok()?
            .flatten()
            .map(|e| e.path())
            .find(|p| {
                p.file_name()
                    .map(|n| n.to_string_lossy().eq_ignore_ascii_case("control.nacp"))
                    .unwrap_or(false)
            });
        let Some(nacp) = nacp else {
            let _ = fs::remove_dir_all(&dir);
            return None;
        };

        let nacp_s = nacp.to_string_lossy().into_owned();
        let parsed = self.nt.run(&["-t", "nacp", &nacp_s]).ok();
        let _ = fs::remove_dir_all(&dir);

        let text = parsed?.text;
        for line in text.lines() {
            let t = line.trim();
            if let Some(rest) = t.strip_prefix("Name:") {
                let name = rest.trim();
                if !name.is_empty() {
                    return Some(name.to_string());
                }
            }
        }
        None
    }
}

/// Lowercase, ASCII-ish slug: spaces and punctuation become single dashes.
pub fn slug(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut dash = false;
    for ch in text.chars() {
        if ch.is_alphanumeric() {
            for lower in ch.to_lowercase() {
                out.push(lower);
            }
            dash = false;
        } else if !out.is_empty() && !dash {
            out.push('-');
            dash = true;
        }
    }
    while out.ends_with('-') {
        out.pop();
    }
    if out.len() > 90 {
        out.truncate(90);
        while out.ends_with('-') {
            out.pop();
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::slug;

    #[test]
    fn slugs_titles() {
        assert_eq!(
            slug("The Legend of Zelda: Breath of the Wild"),
            "the-legend-of-zelda-breath-of-the-wild"
        );
        assert_eq!(slug("  Metroid Dread  "), "metroid-dread");
        assert_eq!(slug("Pokémon™ Scarlet"), "pokémon-scarlet");
    }
}

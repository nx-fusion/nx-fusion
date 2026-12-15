//! Download the matching nstool release from GitHub into the app's tools dir.

use crate::settings;
use std::fs;
use std::io::{Read, Write};
use std::path::PathBuf;
use std::sync::mpsc::Sender;

/// nx-fusion build of nstool: upstream 1.9.2 plus the empty-BKTR-subsection fix.
pub const NSTOOL_VERSION: &str = "1.9.2-nxf1";

pub enum Progress {
    Status(String),
    Bytes(u64, u64),
    Done(PathBuf),
    Failed(String),
}

// Assets from https://github.com/nx-fusion/nstool/releases/tag/v1.9.2-nxf1.
// The fork carries one fix on top of official 1.9.2 (see libpietendo
// commit 478b65a); the name keeps the upstream version so the UI stays honest.
fn asset_url() -> Result<&'static str, String> {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("linux", "x86_64") => Ok(concat!(
            "https://github.com/nx-fusion/nstool/releases/download/v1.9.2-nxf1/",
            "nstool-v1.9.2-nxf1-ubuntu_x86_64.zip"
        )),
        ("windows", "x86_64") => Ok(concat!(
            "https://github.com/nx-fusion/nstool/releases/download/v1.9.2-nxf1/",
            "nstool-v1.9.2-nxf1-win_x64.zip"
        )),
        ("macos", "aarch64") => Ok(concat!(
            "https://github.com/nx-fusion/nstool/releases/download/v1.9.2-nxf1/",
            "nstool-v1.9.2-nxf1-macos_arm64.zip"
        )),
        ("macos", "x86_64") => Ok(concat!(
            "https://github.com/nx-fusion/nstool/releases/download/v1.9.2-nxf1/",
            "nstool-v1.9.2-nxf1-macos_x86_64.zip"
        )),
        (os, arch) => Err(format!("no nstool build for {os}/{arch}")),
    }
}

fn exe_name() -> &'static str {
    if cfg!(windows) {
        "nstool.exe"
    } else {
        "nstool"
    }
}

pub fn download(tx: &Sender<Progress>) {
    let result = run(tx);
    match result {
        Ok(path) => {
            let _ = tx.send(Progress::Done(path));
        }
        Err(error) => {
            let _ = tx.send(Progress::Failed(error));
        }
    }
}

fn run(tx: &Sender<Progress>) -> Result<PathBuf, String> {
    let dir = settings::tools_dir().join(format!("nstool-{NSTOOL_VERSION}"));
    fs::create_dir_all(&dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
    let exe = dir.join(exe_name());

    if exe.is_file() {
        let _ = tx.send(Progress::Status("already downloaded".into()));
        return Ok(exe);
    }

    let url = asset_url()?;
    let _ = tx.send(Progress::Status("downloading nstool...".into()));

    let response = ureq::get(url)
        .call()
        .map_err(|e| format!("download failed: {e}"))?;
    let total = response
        .header("Content-Length")
        .and_then(|v| v.parse::<u64>().ok())
        .unwrap_or(0);

    let zip_path = dir.join("nstool.zip");
    {
        let mut reader = response.into_reader();
        let mut file =
            fs::File::create(&zip_path).map_err(|e| format!("cannot create {}: {e}", zip_path.display()))?;
        let mut buf = vec![0u8; 64 * 1024];
        let mut done = 0u64;
        loop {
            let n = reader
                .read(&mut buf)
                .map_err(|e| format!("download interrupted: {e}"))?;
            if n == 0 {
                break;
            }
            file.write_all(&buf[..n])
                .map_err(|e| format!("cannot write {}: {e}", zip_path.display()))?;
            done += n as u64;
            let _ = tx.send(Progress::Bytes(done, total));
        }
    }

    let _ = tx.send(Progress::Status("extracting nstool...".into()));
    let file = fs::File::open(&zip_path).map_err(|e| format!("cannot read zip: {e}"))?;
    let mut archive = zip::ZipArchive::new(file).map_err(|e| format!("bad zip: {e}"))?;
    let mut extracted = false;
    for i in 0..archive.len() {
        let mut entry = archive
            .by_index(i)
            .map_err(|e| format!("cannot read zip entry: {e}"))?;
        let name = entry.name().map(|n| n.into_owned()).unwrap_or_default();
        let base = name.rsplit(['/', '\\']).next().unwrap_or(&name);
        if base.eq_ignore_ascii_case(exe_name()) || base == "nstool" || base == "nstool.exe" {
            let mut out = fs::File::create(&exe)
                .map_err(|e| format!("cannot create {}: {e}", exe.display()))?;
            std::io::copy(&mut entry, &mut out)
                .map_err(|e| format!("cannot write {}: {e}", exe.display()))?;
            extracted = true;
            break;
        }
    }
    let _ = fs::remove_file(&zip_path);
    if !extracted {
        return Err("the nstool archive did not contain a nstool binary".to_string());
    }

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&exe, fs::Permissions::from_mode(0o755));
    }

    Ok(exe)
}

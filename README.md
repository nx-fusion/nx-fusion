# NX Fusion

One click: take a Switch **base game** dump (`.xci` or `.nsp`), any number of
**update** NSPs and any number of **add-on / DLC** NSPs, and produce a single
merged tree:

```
<output>/
  exefs/
  romfs/
```

Optionally it also writes the **Atmosphere / emulator layout**
`contents/<TITLE ID>/exefs|romfs` (the layout Breath of the Wild mods expect)
and/or a single `.zip` of the merged tree.

The app is a native desktop GUI (Rust + egui/eframe) with a matching
command-line mode in the same binary. It runs on Windows, Linux and macOS.
All decryption, CNMT inspection and the Patch RomFS (BKTR) reconstruction is
delegated to **nstool 1.9.2**, which is bundled next to the app.

Everything happens locally. Dumps and keys never leave the machine.

---

## Quick start (Windows, prebuilt)

1. Put the folder anywhere, for example `C:\Switch\nx-fusion\`.
2. The folder should contain:
   - `nx-fusion.exe`
   - `nstool.exe`
   - `switch\prod.keys` (your own keyset)
3. Double-click `nx-fusion.exe`.
4. Fill the three sections:
   - **1 BASE GAME** - the clean base dump (`.xci` preferred)
   - **2 UPDATES** - every update `.nsp` you have (newest wins)
   - **3 ADD-ON CONTENT** - every DLC `.nsp` you have (add as many as needed)
5. Pick an **output folder**.
6. Press **BUILD MERGED TREE**.

You can also drag and drop `.xci` / `.nsp` files onto the window: drop on a
card to put the file in that section, or anywhere else to auto-place it (an
`.xci` becomes the base, `.nsp` files become updates). Inputs are classified
from their own metadata, so a DLC dropped into the update box still ends up
merged as a DLC.

When it finishes, the green panel shows the file counts, and **Open folder**
takes you to `exefs/` and `romfs/`.

### Why no "version" setting?

The update NSP already carries its version (for Metroid Dread 2.1.0 that is
`v327680`). The app reads it from the update's CNMT, picks the newest update
per title, and the update also supplies the correct title key / ticket. You do
not have to type a version number anywhere.

---

## What the output means

| Output | What it is | Use it for |
| --- | --- | --- |
| `exefs/` + `romfs/` | The fully merged game: base files with the update's patched files applied on top, plus DLC overlays | LayeredFS folders, extracting assets, comparing, repacking |
| `contents/<TITLE ID>/exefs|romfs/` (optional) | Same tree in Atmosphere's per-title mod layout | SD card `/atmosphere/contents/<TITLE ID>/`, Ryujinx mods, "the layout BotW mods need" |
| `merged_<TITLE ID>_v<version>.zip` (optional) | One archive of `exefs/` + `romfs/` | Moving the result around, archiving |

`exefs/` and `romfs/` are always written; the other two are opt-in checkboxes.

If the output folder already contains a previous NX Fusion result
(`exefs/`, `romfs/`, `contents/`, `merged_*.zip`), it is replaced
automatically. Any other non-empty folder is refused unless you tick
**Overwrite output folder** under Advanced, so an unrelated folder cannot be
wiped by accident.

The app writes its temp work folder **inside the output folder**
(`.nxfusion-work`), then removes it. Keeping it beside the output avoids
copying multi-GB NCAs across drives. Tick **Keep temp files** under Advanced
if you want to inspect intermediate NCAs.

---

## How it works

1. **Unpack** every input with nstool (`--secure` inside an XCI, `-x` for an
   NSP / NCA). This yields the container's NCAs, tickets and CNMT metadata.
2. **Classify** each container from its CNMT: `Application` = base,
   `Patch` = update, `AddOnContent` = DLC. A base XCI that also embeds a patch
   CNMT is still treated as the base.
3. **Match titles**: updates and DLCs are accepted only if their
   `ApplicationId` matches the base title id. The newest version of each title
   wins; everything else is reported and ignored.
4. **Read the merged file list** with `nstool --fstree` on the update's
   Program NCA using `--basenca <base Program NCA>`. That list is both the
   progress total and the verification truth.
5. **Reconstruct** the merged tree with
   `nstool --basenca <base Program NCA> -x /0 exefs/ -x /1 romfs/ <update Program NCA>`.
   nstool applies the BKTR patch sections against the base and writes the
   complete merged partition - no `--onlyupdated`, no manual overlay of the
   base afterwards.
6. **Overlay DLC**: every add-on Data NCA is extracted straight into `romfs/`.
   DLC file lists are added to the expected set.
7. **Verify** (on by default): re-walk `exefs/` and `romfs/` and compare them
   file-by-file with the lists nstool reported. A missing or extra file fails
   the job instead of producing a quietly broken tree.
8. **Package** the optional Atmosphere layout and ZIP.

### Assumptions and edge cases

- **Base from an XCI is strongly preferred.** XCI Program NCAs are normally
  plaintext, so `--basenca` can read them. An encrypted base NSP needs its
  ticket, which the app finds in the container, but base-NSP + update is the
  less-tested combination; if merging fails, use the XCI base.
- **Tickets**: update and DLC NCAs are decrypted with the `.tik` found in the
  same container. Missing ticket/key produces a clear error instead of a
  silent partial tree.
- **nstool warnings matter.** nstool can exit `0` while printing
  `[WARNING] NCA Partition N not readable`. The app treats that text as
  failure.
- **Supported containers**: `.xci`, `.nsp` and loose `.nca` sets. Compressed
  formats (`.xcz`, `.nsz`) are not supported; decompress them first.
- Keys must come from your own console and only your own dumps may be used.

---

## Command line mode

The same executable has a CLI:

```
nx-fusion --cli -b <base.xci|base.nsp> [-u <update.nsp>]... [-a <addon.nsp>]... -o <folder>
             [--atmosphere] [--zip] [--no-verify] [--keep-temp] [--force]
             [--nstool <path>] [--keys <path>]
```

Examples:

```bat
nx-fusion --cli -b Metroid\ Dread.xci -u "Metroid Dread v65536.nsp" -u "Metroid Dread v327680.nsp" -o .\out\metroid --force

nx-fusion --cli -b game.xci -u update.nsp -a dlc1.nsp -a dlc2.nsp -o .\out\game --atmosphere --zip
```

`-u` and `-a` are only labels for the user - inputs are classified from their
metadata, so order and bucket do not affect the result. Use `--help` for the
full list.

Exit code `0` means the tree was produced **and verified**.

---

## Building from source

Requirements: Rust stable (1.80+; tested with 1.100), and on Windows the MSVC
build tools.

```bat
cd nx-fusion
cargo build --release
```

The binary lands in `target\release\nx-fusion.exe`. Copy `nstool.exe` next to
it (or into a `bin\` folder) and put `prod.keys` in `switch\prod.keys`.

Linux/macOS additionally need the usual egui windowing packages (X11 or
Wayland + GL). `cargo build --release` produces `target/release/nx-fusion`.

To run from source without building a release:

```bat
cargo run --release -- --cli --help
cargo run --release            :: GUI
cargo run --release -- --gui "base.xci" "update.nsp"
```

### Where the app looks for its helpers

1. Paths given in **Advanced** / `--nstool` / `--keys`.
2. Next to the executable, then `bin\` next to it, then the current folder.
3. `PATH` for nstool; `switch\prod.keys`, `prod.keys`, `%USERPROFILE%\.switch\prod.keys`
   (or `$HOME/.switch/prod.keys`) for keys.

---

## Troubleshooting

| Message | Meaning / fix |
| --- | --- |
| `nstool was not found` | Put `nstool.exe` next to `nx-fusion.exe`, or select it under Advanced. |
| `prod.keys was not found` | Put your keyset in `switch\prod.keys` next to the app. |
| `No base Application found` | You only added updates/DLC. Add the base `.xci`/`.nsp`. |
| `no CNMT metadata found` | The file is not a complete dump (e.g. an `.nsp` with only an update?) or is compressed. |
| `NCA ... is encrypted ... no matching .tik` | The update/DLC NSP is missing its ticket, or the key for that key generation is absent from `prod.keys`. |
| `verification failed` | nstool produced a different file set than it reported. Keep temp files and inspect; please report with the log. |
| Merge is slow on the first run | The base Program NCA is 4+ GB and the merged RomFS can be tens of GB. Progress and elapsed time are shown. |

---

## Project layout

```
nx-fusion/
  Cargo.toml
  src/
    main.rs       entry point, console hiding, --gui / --cli dispatch
    cli.rs        argument parsing and terminal UI
    gui.rs        egui interface (cards, drag & drop, progress, log)
    pipeline.rs   unpack -> classify -> reconstruct -> overlay -> verify -> package
    nstool.rs     nstool process wrapper + CNMT / NCA / fstree parsers
  README.md
```

The legacy PowerShell implementation lives beside this folder as
`combine-xci-nsp.ps1` for reference; the Rust app replaces it.

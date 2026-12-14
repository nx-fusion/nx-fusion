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

The app is a native desktop GUI (Rust + GPUI CE, the GPU-accelerated UI
framework from Zed) with a matching
command-line mode in the same binary. It runs on Windows, Linux and macOS.
All decryption, CNMT inspection and the Patch RomFS (BKTR) reconstruction is
delegated to **nstool 1.9.2**, which can be bundled next to the app or
downloaded with one click. nx-fusion ships its own build of nstool: upstream
1.9.2 plus one fix for update NCAs that carry an empty BKTR patch table, where
upstream 1.9.2 segfaults.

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
5. Pick an **output folder** (the merged game gets its own folder inside it).
6. Press **BUILD MERGED TREE**.

The merged folder is named after the game automatically; uncheck
**Name the output folder after the game** if you would rather use the selected
folder directly.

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
| `contents/<TITLE ID>/exefs\|romfs/` (optional) | Same tree in Atmosphere's per-title mod layout | SD card `/atmosphere/contents/<TITLE ID>/`, Ryujinx mods, "the layout BotW mods need" |
| `aoc1/`, `aoc2/`, ... (optional) | Each DLC extracted into its own folder instead of overlaid on `romfs/` | Build pipelines that expect `exefs/ romfs/ aoc1/ aoc2/` (Savage Wind layout) |
| `<title>+v<version>+<add-on>+<add-on>.zip` (optional) | One archive of `exefs/`, `romfs/` and any `aocN/` folders | Moving the result around, archiving |

`exefs/` and `romfs/` are always written; the other outputs are opt-in checkboxes.

**Separate add-on folders.** Tick **Write add-ons as separate aoc1, aoc2, ...
folders** when another tool expects the extraction-style layout
`exefs/ romfs/ aoc1/ aoc2/` instead of a DLC-merged `romfs/` (this is what
Savage Wind uses). Each add-on is written to `aoc1`, `aoc2`, ... in ascending
add-on title-id order (so BotW's `01007EF00011F001` becomes `aoc1`, `F002`
becomes `aoc2`), and is verified against its own nstool file list. In this
mode `romfs/` contains the base + update only.

The merged folder and the ZIP are **named after the game**, read from the
base's Control metadata. Spaces become dashes, so *The Legend of Zelda: Breath
of the Wild* becomes `the-legend-of-zelda-breath-of-the-wild`. The ZIP adds
`+v<version>` and one `+<add-on>` token per merged DLC, e.g.
`the-legend-of-zelda-breath-of-the-wild+v1114112+sxs-tlz1+sxs-tlz2.zip`. Tick
**Name the output folder after the game** under Output to turn this off and
write directly into the chosen folder.

If the output folder already contains a previous NX Fusion result
(`exefs/`, `romfs/`, `contents/`, `<title>+v*.zip`), it is replaced
automatically. Any other non-empty folder is refused unless you tick
**Overwrite output folder** under Advanced, so an unrelated folder cannot be
wiped by accident.

Unpacked NCAs go to a temporary work folder, which is deleted afterwards.
By default this is the system temp folder (`$TMPDIR` / `TEMP` / `/tmp`); pick
another fast disk under **Advanced -> temp folder** or with `--work` if the
system temp is too small. Tick **Keep temp files** to inspect the intermediate
NCAs.

### Remembered settings and the nstool download

The app remembers the output base folder, temp folder, nstool path,
`prod.keys` path and all checkboxes in
`%APPDATA%\nx-fusion\settings.json` (Linux: `~/.config/nx-fusion/`). No keys
or game data are stored there, only paths.

If nstool is missing, press **Download** next to the nstool field. It fetches
the matching **nx-fusion** nstool 1.9.2 build for Windows / Linux / macOS from
the fork's GitHub releases into the app's own tools folder and fills in the
path for you. The official 1.9.2 build also works, but it segfaults on updates
with an empty BKTR patch table; the app detects that crash and points you at
the Download button.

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
6. **Overlay DLC**: the DLC `.nsp` is a PFS0 container, so it is unpacked to
   its NCAs first. Each add-on Data NCA is a `PublicData` NCA, and its RomFS
   is extracted with `-x /0` straight into `romfs/` - no BKTR merge is
   involved for DLC. DLC file lists are added to the expected set. With
   **separate add-ons**, each DLC is extracted into `aoc1/`, `aoc2/`, ... and
   verified against its own list instead.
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
             [--auto-name] [--work <dir>] [--separate-addons] [--atmosphere] [--zip]
             [--no-verify] [--keep-temp] [--force] [--nstool <path>] [--keys <path>]
```

Examples:

```bat
nx-fusion --cli -b Metroid\ Dread.xci -u "Metroid Dread v65536.nsp" -u "Metroid Dread v327680.nsp" -o .\out\metroid --force

nx-fusion --cli -b game.xci -u update.nsp -a dlc1.nsp -a dlc2.nsp -o .\out --auto-name --atmosphere --zip

nx-fusion --cli -b game.xci -u update.nsp -a dlc1.nsp -o .\out\game --work D:\scratch --zip
```

`-u` and `-a` are only labels for the user - inputs are classified from their
metadata, so order and bucket do not affect the result. `--auto-name` treats
`-o` as the parent folder and creates the game-named folder inside it.
`--work` chooses the temporary work folder (default: the system temp folder).
`--separate-addons` writes `aoc1/`, `aoc2/`, ... instead of merging DLC into
`romfs/` (the Savage Wind layout).
`--version` prints the version. Use `--help` for the full list.

Exit code `0` means the tree was produced **and verified**.

---

## Releases and prebuilt downloads

Each version tag (`v1.2.1`, ...) makes GitLab CI build the app for every
supported platform and upload the zips to the `nx-fusion-builds` bucket:

| File | Platform |
|---|---|
| `nx-fusion-win-x64-v<version>.zip` | Windows 10/11, 64-bit |
| `nx-fusion-linux-x64-v<version>.zip` | Linux, 64-bit |
| `nx-fusion-osx-arm64-v<version>.zip` | Apple silicon Macs (M1 and later) |
| `nx-fusion-osx-x64-v<version>.zip` | Intel Macs |

macOS archives include both the command-line executable and `NX Fusion.app`.
To use automatic tool discovery with the app, put `nstool` and your `switch/`
keys folder next to the `.app`, or select their paths under Advanced.

On Linux, the window icon is built in. To also add NX Fusion to your desktop
application launcher, install the executable and the included desktop entry
and icon into your user directory (ensure `~/.local/bin` is on your `PATH`):

```sh
mkdir -p ~/.local/bin ~/.local/share/applications ~/.local/share/icons/hicolor/512x512/apps
install -m 755 nx-fusion ~/.local/bin/nx-fusion
install -m 644 com.nxfusion.app.desktop ~/.local/share/applications/
install -m 644 com.nxfusion.app.png ~/.local/share/icons/hicolor/512x512/apps/
```

The version shown in the app header (`v1.2.1`) is the same number as the
file name. Pushes to `main` also build all four so breakage shows early, but
only tags upload.

To publish a release: bump `version` in `Cargo.toml`, commit, then
`git tag v<version>` and `git push origin main --tags`.

The CI variables `AWS_ACCESS_KEY_ID` and `AWS_SECRET_ACCESS_KEY` (masked) must
be set in GitLab for the upload job. The macOS jobs need a runner tagged
`macos` on a Mac with Xcode installed.

## Building from source

Requirements: Rust stable 1.95+ (the minimum for GPUI CE; tested with 1.98), and
on Windows the MSVC build tools.

```bat
cd nx-fusion
cargo build --release
```

The binary lands in `target\release\nx-fusion.exe`. Copy `nstool.exe` next to
it (or into a `bin\` folder) and put `prod.keys` in `switch\prod.keys`.

The GUI is drawn on the GPU, so Linux needs a window system (Wayland or X11)
and a working Vulkan or OpenGL driver; macOS and Windows need nothing extra.
`cargo build --release` produces `target/release/nx-fusion`.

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
    main.rs       entry point, console handling, --gui / --cli dispatch
    cli.rs        argument parsing and terminal UI
    gui.rs        GPUI interface (cards, drag & drop, progress, log)
    pipeline.rs   unpack -> classify -> reconstruct -> overlay -> verify -> package
    probe.rs      fast CNMT probe (classify a dropped file, read the game title)
    settings.rs   remembered paths/toggles (settings.json)
    download.rs   nstool download from GitHub releases
    nstool.rs     nstool process wrapper + CNMT / NCA / fstree parsers
  README.md
```

The legacy PowerShell implementation lives beside this folder as
`combine-xci-nsp.ps1` for reference; the Rust app replaces it.

# `meta-cleaner`

A privacy-first, non-destructive, **100% pure-Rust** terminal application (`ratatui` + `crossterm`) for inspecting and stripping identifying metadata from image and video files.

- **Zero external runtime dependencies:** No `ffmpeg`, `exiftool`, or system binaries required.
- **Strictly non-destructive:** Source files are opened read-only and are never modified, moved, or deleted.
- **Atomic output writes:** Cleaned copies are written to a unique temporary file in the target directory, flushed (`sync_all`), and atomically renamed—leaving zero partial or corrupted outputs on failure or cancellation.
- **Responsive TUI:** Background worker thread keeps navigation, live metadata inspection, progress tracking, and cancellation smooth and non-blocking.

---

## Requirements & Building

### Prerequisites
- **Rust toolchain** supporting **Rust Edition 2024** (verified with `rustc 1.99.1` / `cargo 1.99.1`).
- No external C libraries or runtime CLI tools are needed.

### Build & Run from Source

```bash
# Run directly in debug mode
cargo run

# Run with ASCII-only borders/badges (useful on limited terminals/fonts)
cargo run -- --ascii

# Launch focused on a specific directory
cargo run -- --path /path/to/media
```

### Build Optimized Release Binary

```bash
cargo build --release
```

Run the compiled binary:
- **Windows (PowerShell / CMD):**
  ```powershell
  .\target\release\meta-cleaner.exe
  ```
- **Linux / macOS:**
  ```bash
  ./target/release/meta-cleaner
  ```

---

## CLI Options

```text
Usage: meta-cleaner [OPTIONS]

Options:
      --ascii       Use ASCII-only box drawing and badges instead of Unicode symbols
  -p, --path <DIR>  Optional starting directory path to focus on launch
  -h, --help        Print help
  -V, --version     Print version
```

---

## Supported Formats & Metadata Engine

Files are identified primarily via **magic bytes / container signatures** (with extension fallback only for disambiguating TIFF-based Camera RAW formats or unknown blobs).

### Images
| Format | What Gets Stripped | Visual Integrity & Color Handling |
| :--- | :--- | :--- |
| **JPEG / JPG** | `APP1` (EXIF & XMP), `APP13` (IPTC / Photoshop IRB), `COM` comments, `APP0` (`JFXX` embedded thumbnails), non-essential `APP*` markers (preserves `JFIF` and `Adobe` `APP14`) | **Auto-Orientation (ON):** rotates/flips pixels upright for EXIF orientations `2..=8` before stripping EXIF.<br>**ICC (Keep by default):** retains `APP2` `ICC_PROFILE` unless strict strip is toggled. |
| **PNG** | `eXIf`, `tEXt`, `zTXt`, `iTXt`, `tIME` chunks (preserves `IHDR`, `PLTE`, `IDAT`, `IEND`, APNG, and rendering chunks) | Applies `eXIf` orientation `2..=8` if enabled; retains `iCCP` chunk when ICC preservation is ON. |
| **WebP (RIFF)** | `EXIF` and `XMP ` chunks; updates `RIFF` size and clears `EXIF`/`XMP` flags in `VP8X` | Applies `EXIF` orientation `2..=8` if enabled; retains `ICCP` chunk & `VP8X` flag when ICC preservation is ON. |
| **GIF** | Comment extensions (`0x21 0xFE`) and metadata application extensions (`XMP DataXMP`, etc.); preserves animation extensions (`NETSCAPE2.0`, `ANIMEXTS1.0`) | Lossless block-level stripping. |
| **TIFF** | Identifying IFD tags (`Make`, `Model`, `Software`, `DateTime`, `Artist`, `HostComputer`, `ImageDescription`, `Copyright`, `XMP`, `IPTC`, `Photoshop`) and `ExifIFD` / `GPSInfoIFD` / `InteropIFD` sub-IFDs; recalculates strip/tile offsets | Applies IFD0 orientation `2..=8` if enabled; retains ICC tag (`0x8773`) when ICC preservation is ON. |
| **BMP** | Trailing non-pixel metadata bytes beyond declared pixel data; updates `bfSize` | Strips `BITMAPV5HEADER` embedded ICC profile when ICC preservation is OFF. |

### Videos (Lossless Container Stripping — Zero Re-Encoding)
| Format | What Gets Stripped | Container Integrity |
| :--- | :--- | :--- |
| **MP4 / M4V / MOV** (ISOBMFF) | `udta`, `meta`, `ilst`, `cprt`, `loci`, `usmt`, QuickTime `©*` atoms (e.g., `©xyz` GPS, `©too`, `©day`), and `uuid` metadata boxes (including XMP); zeroes `creation_time` & `modification_time` in `mvhd`, `tkhd`, `mdhd` | Remaps `stco` (32-bit) and `co64` (64-bit) chunk offsets so `mdat` media streams stay playable. |
| **MKV / WebM** (EBML / Matroska) | `Tags` top-level element and `WritingApp`, `MuxingApp`, `DateUTC`, `Title` inside `Info` | Preserves `SeekHead` / `Cues` / `Cluster` offsets via EBML `Void` padding (or drops trailing `Tags` and blanks its `Seek` entry). |
| **AVI** (RIFF) | `LIST INFO` chunks (top-level and inside `hdrl`) and `EXIF` / `XMP ` / `IDIT` chunks | Updates `RIFF`/`LIST` sizes and preserves `movi`/`idx1` offsets. |

### Safely Skipped (Unsupported) Formats
To prevent data corruption, formats without safe pure-Rust lossless container writers are classified and explicitly reported as **Skipped (Unsupported)** without touching the files:
- **Images / RAW:** `HEIC` / `HEIF`, `AVIF`, Camera RAW (`DNG`, `CR2`, `CR3`, `NEF`, `NRW`, `ARW`, `SR2`, `SRF`, `ORF`, `RW2`, `PEF`, `SRW`, `RAF`)
- **Videos:** `FLV`, `3GP` / `3G2`, `MTS` / `M2TS`

---

## Cleaning Workflows & Output Rules

### Single File Mode (when a file is selected)
- Writes the cleaned copy **next to the original file** in the same directory.
- Naming: `<stem>_cleaned.<ext>`.
- On collision, increments automatically: `<stem>_cleaned_1.<ext>`, `<stem>_cleaned_2.<ext>`, etc.

### Folder (Batch) Mode (when a directory is selected)
- **Strictly non-recursive:** Processes **only direct child files** in the selected directory (subdirectories are skipped and reported).
- Creates `cleaned_<YYYYMMDDHHMMSS>` inside the selected folder (appending `_1`, `_2`, ... if run multiple times in the same second).
- Press `o` to specify an optional custom base output directory (creates `cleaned_<YYYYMMDDHHMMSS>` there instead).
- Ignores existing `cleaned_*` directories so prior outputs are never re-processed.
- Writes cleaned supported files using their original filenames inside the timestamped output folder.
- Skips unsupported files and subdirectories without copying or modifying them, logging each outcome.

---

## Interactive TUI Controls

### Startup Roots
- **Windows:** Enumerates all available logical drives (`C:\`, `D:\`, etc.) with volume labels when available.
- **Linux / macOS:** Starts at `~` (`$HOME`), with a shortcut to jump to `/`.

### Keyboard Shortcuts
| Key | Action |
| :--- | :--- |
| `↑` / `↓` or `j` / `k` | Move selection up / down |
| `PageUp` / `PageDown` | Jump 10 items in Explorer (or scroll Inspector/Log when focused) |
| `→` / `Enter` | Expand directory (`Enter` toggles expand/collapse) |
| `←` | Collapse directory or jump to parent directory |
| `c` | Start cleaning selected file (Single Mode) or folder (Batch Mode) |
| `o` | Set custom base output directory for Folder Mode (empty resets to default) |
| `h` | Toggle hidden files visibility |
| `/` | Incremental filename filter (`Enter` apply, `Esc` clear) |
| `r` | Toggle **Auto-Apply EXIF Orientation** (default: **ON**) |
| `i` | Toggle **Preserve ICC Color Profiles** (default: **ON**) |
| `~` | Jump to Home directory (`~`) |
| `\` | Jump to system root (`/` on Unix, logical drives on Windows) |
| `Tab` | Switch pane focus between Explorer and Live Inspector / Log |
| `?` | Open / close Help modal |
| `Esc` / `Ctrl+C` | Cancel active cleaning batch (or close results / modal) |
| `q` | Quit (or cancel active batch if running) |

### Mouse Support
- **Left-click** an item in the Explorer pane to select it (clicking an already-selected directory toggles expand/collapse).
- **Scroll wheel** scrolls the Explorer tree or Inspector/Status Log depending on pointer position.

---

## Project Structure

```text
meta-cleaner/
├── Cargo.toml
├── src/
│   ├── main.rs                  # Binary entry point
│   ├── lib.rs                   # Library exports
│   ├── cli/mod.rs               # Clap CLI arguments (--ascii, --path)
│   ├── engine/
│   │   ├── mod.rs               # Inspection & cleaning orchestration
│   │   ├── types.rs             # Cleaner / Inspector traits & core types
│   │   ├── detect.rs            # Magic-byte format detection
│   │   ├── atomic.rs            # Read-only input & RAII atomic writes
│   │   ├── naming.rs            # Output paths, collisions, non-recursive scan
│   │   ├── images/              # JPEG, PNG, WebP, GIF, TIFF, BMP, orientation
│   │   └── videos/              # ISOBMFF (MP4/M4V/MOV), EBML (MKV/WebM), AVI
│   ├── fs_tree/
│   │   ├── roots.rs             # Platform startup roots (Windows drives / ~ / /)
│   │   └── tree.rs              # Lazy tree, hidden toggle, filter, symlink loop guard
│   └── tui/
│       ├── mod.rs               # Crossterm terminal lifecycle & event loop
│       ├── app.rs               # Testable application state & reducer
│       ├── ui.rs                # Ratatui split view, inspector, progress & help UI
│       └── worker.rs            # Background worker thread & mpsc channels
└── tests/
    └── qa_suite.rs              # End-to-end QA & regression test suite
```

---

## Development & Testing

```bash
# Run lints (zero warnings enforced)
cargo clippy --all-targets -- -D warnings

# Run the automated unit & integration QA suite
cargo test

# Build debug binary
cargo build
```

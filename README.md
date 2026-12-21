# IronTree

**Open-source, single-binary disk space analyzer written in Rust.**  
IronTree combines a direct raw **NTFS `$MFT`** streaming reader (Windows Admin), a **Windows NT Kernel `NtQueryDirectoryFile`** parallel walker (non-admin), and a cross-platform parallel walker (Linux / macOS) with a **64-byte cache-line node arena**, a **Van Wijk 3D Cushion GPU Treemap (`wgpu`)**, an instant flat **File View**, **Smart Dev/Cache Insights**, a hardlink-safe **3-stage BLAKE3 duplicate finder**, **Snapshot Diff**, and a **headless CLI** — packaged into a single ~12.6 MB native executable with zero telemetry.

[![CI](https://github.com/HAYKIR/irontree/actions/workflows/ci.yml/badge.svg)](https://github.com/HAYKIR/irontree/actions/workflows/ci.yml)
[![Release](https://img.shields.io/github/v/release/HAYKIR/irontree?label=release)](https://github.com/HAYKIR/irontree/releases/latest)
[![License: MIT](https://img.shields.io/badge/License-MIT-blue.svg)](LICENSE)
[![Rust](https://img.shields.io/badge/Rust-Edition%202024-orange.svg)](https://www.rust-lang.org/)
[![Buy Me a Coffee](https://img.shields.io/badge/Buy%20Me%20a%20Coffee-haykir-FFDD00?logo=buy-me-a-coffee&logoColor=black)](https://buymeacoffee.com/haykir)
![Discord](https://img.shields.io/badge/Discord-%40haykir-5865F2?logo=discord&logoColor=white)

![IronTree 3-Pane Command Center scanning C:\Windows\System32](docs/screenshots/gui_3pane.png)
*IronTree 3-pane GPU interface scanning `C:\Windows\System32` (`25,668` entries in `0.07 s`, `2.44 MB` arena RAM): virtualized Tree View with `[N Files]` loose-file grouping, docked File Types side panel, and Van Wijk 3D Cushion Treemap with folder frames and headers.*

---

## Download & Quick Install

### Prebuilt Portable Binaries
Download the latest standalone release for **Windows x64**, **Linux x64**, or **macOS Apple Silicon**:

- **[Latest GitHub Releases](https://github.com/HAYKIR/irontree/releases/latest)** — single portable executable (~12.6 MB uncompressed / ~5.7 MB zipped on Windows), no installer required.

### Package Manager Manifests (Windows)
Ready-to-use manifests are included in [`packaging/`](packaging/):
- **Scoop:** [`packaging/scoop/irontree.json`](packaging/scoop/irontree.json)
- **Winget:** [`packaging/winget/irontree.yaml`](packaging/winget/irontree.yaml)

### Build from Source
Requires Rust stable (Edition 2024 / Rust 1.85+). On Linux, install GUI system libraries first (`libxcb-render0-dev libxcb-shape0-dev libxcb-xfixes0-dev libxkbcommon-dev libssl-dev libgtk-3-dev`).

```bash
git clone https://github.com/HAYKIR/irontree.git
cd irontree
cargo build --release --bin irontree
```

The binary is built at `target/release/irontree` (`target\release\irontree.exe` on Windows).

### Windows SmartScreen & Verification
> **Note:** `v0.1.0` binaries are **not yet EV code-signed**, so Windows Defender SmartScreen may display an *"Unknown publisher"* warning on first launch. To verify any binary before running:
> 1. Inspect the reproducible public GitHub Actions build logs at [Actions](https://github.com/HAYKIR/irontree/actions).
> 2. Verify archive integrity against `SHA256SUMS.txt` (generated automatically for releases by [`.github/workflows/release.yml`](.github/workflows/release.yml); for `v0.1.0`, `irontree-windows-x86_64.zip` SHA-256 is `DD638F1EEA4A3D8C3461DAA1A5AE378FD4F7B4BA13FE8B9304DEC1E32CC773DC`).
> 3. Or compile locally from source with `cargo build --release --bin irontree`.

---

## Platform Support Matrix

| Target / Engine | Implementation | Physical Allocation & Hardlinks | Current Limitations |
| :--- | :--- | :--- | :--- |
| **Windows (Admin — Raw NTFS `$MFT`)** | Direct sequential volume read (`\\.\X:`, `FSCTL_GET_NTFS_VOLUME_DATA`, 6 × 16 MiB ring buffer, Rayon USA fixup & attribute parsing) | Exact physical clusters for NTFS compression, CompactOS/WOF (`WofCompressedData`), sparse streams, ADS, Cloud-Only placeholders, and MFT hardlink dedup | Requires Administrator elevation (UAC); local NTFS volumes only (non-NTFS falls back automatically) |
| **Windows (Non-Admin — NT Kernel)** | Parallel `NtQueryDirectoryFile` (`FileIdFullDirectoryInformation`, automatic `FileFullDirectoryInformation` fallback for FAT32/exFAT/SMB) with thread-local 64 KiB aligned buffers | Exact `AllocationSize`, WOF/Cloud/Reparse flags, and 64-way sharded `FileId` hardlink dedup on NTFS | Speed depends on Windows metadata cache & drive random IOPS; Alternate Data Streams (ADS) require Admin `$MFT` mode; restricted system folders (e.g. `System Volume Information`) are skipped |
| **Linux (`x86_64`)** | Parallel Rayon walk via `read_dir` + `symlink_metadata`, `/proc/mounts` volume enumeration | `st_blocks * 512` physical allocation and `(st_dev, st_ino)` hardlink dedup | No raw ext4/XFS/Btrfs inode-table reader yet; source builds require X11/Wayland/GTK3 dev headers |
| **macOS (`arm64`)** | Parallel Rayon walk via `read_dir` + `symlink_metadata`, `/` + `/Volumes` discovery | `st_blocks * 512` physical allocation and `(st_dev, st_ino)` hardlink dedup | APFS copy-on-write clones and firmlinks are not yet deduplicated like NTFS hardlinks |

---

## Feature Comparison (vs. WizTree & WinDirStat)

| Capability | **IronTree** | **WizTree** | **WinDirStat** |
| :--- | :---: | :---: | :---: |
| **License & Commercial Use** | **MIT (Free & Open Source)** | Proprietary (Paid for Business) | GPLv2 |
| **Raw NTFS `$MFT` Streaming (Windows Admin)** | **Yes** (fragmented MFT & `$ATTRIBUTE_LIST`) | Yes | No |
| **Non-Admin Windows Scanner** | **NT Kernel `NtQueryDirectoryFile`** | Win32 Directory Walk | Win32 Directory Walk |
| **Cross-Platform (Windows / Linux / macOS)** | **Yes** | Windows only | Windows only |
| **Compact Arena (`64 B/node`, flat CSR + `StringArena`)** | **Yes** | Proprietary | No |
| **Hardlink Deduplication (No WinSxS Inflation)** | **Admin MFT & Non-Admin `FileId`** | Admin MFT only | Partial |
| **CompactOS / WOF, Sparse & NTFS Compression** | **Yes** | Yes | Partial |
| **Alternate Data Streams (ADS)** | **Yes (Admin MFT) + Insights Tab** | Partial | No |
| **OneDrive / Cloud-Only Safe (Zero Hydration)** | **Yes** | Yes | Partial |
| **All Local Drives Combined Scan** | **Yes** (GUI & `--all-drives` CLI) | Yes | No |
| **Live In-Place "Rescan This Folder"** | **Yes** | Yes | Yes |
| **`[N Files]` Loose-File Grouping & Resizable Columns** | **Yes** | Yes | Yes |
| **Van Wijk 3D Cushion Treemap** | **`wgpu` GPU Texture + Folder Headers + 2K PNG** | CPU GDI | CPU GDI |
| **Reclaimable Space Dashboard & Dev/Cache Insights** | **Built-in + Multi-Select Trash** | No | No |
| **3-Stage Hardlink-Safe BLAKE3 Duplicate Finder** | **Built-in + Auto-Select Trash** | No | No |
| **Historical Snapshot Diff (`.irontree.json`)** | **Built-in + Filters** | No | No |
| **Headless CLI (CSV / JSON / 2K PNG / Diff / Dups)** | **Built-in (MIT)** | Paid Commercial Only | No |

---

## Benchmarks

### Hardware & Environment
- **CPU:** Intel Core i7-8700K @ 3.70 GHz (6 cores / 12 threads)
- **RAM:** 16 GB
- **OS:** Microsoft Windows 11 Pro (Build 26300)
- **Storage:**
  - `C:\` — Samsung SSD 850 EVO 250 GB (**SATA SSD**)
  - `D:\` — Crucial P3 500 GB / `CT500P3SSD8` (**NVMe SSD**)
- **Binary:** Release build (`12.59 MB`, `opt-level = 3`, `lto = "thin"`, `codegen-units = 1`, `strip = "symbols"`)

### Measured Results (Non-Admin `Windows NT Kernel` Mode)

| Target | Storage | Entries (Files + Dirs) | Cache State | Elapsed | Throughput | Hardlinks Deduped | Arena RAM |
| :--- | :--- | :---: | :---: | :---: | :---: | :---: | :---: |
| `C:\Windows\System32` (`10.89 GB`) | SATA SSD | 25,668 | Warm (Run 2) | **0.04 s** | **680,142 files/s** | 295 (`-462.5 MB`) | **2.44 MB** |
| `C:\Windows\System32` (`10.89 GB`) | SATA SSD | 25,668 | First run | **0.07 s** | **321,689 files/s** | 295 (`-462.5 MB`) | **2.44 MB** |
| **Full `D:\`** (`384.74 GB`) | **NVMe SSD** | **577,708** | **Warm** | **2.92 s** | **174,869 files/s** | 48 (`-532.9 MB`) | **50.19 MB** |
| **Full `C:\`** (`150–154 GB`, incl. `WinSxS`) | SATA SSD | 1,226,521–1,237,778 | **Warm** | **7.57 s** | **117,392 files/s** | 61,868 (`-16.21 GB`) | **112.9 MB** |
| **Full `C:\`** (`154.44 GB`, incl. `WinSxS`) | SATA SSD | 1,237,778 | **Mixed / Cold** | **25.93 s** | **34,662 files/s** | 62,804 (`-17.32 GB`) | **113.9 MB** |
| *Reference: WizTree v4.31 x64 (Non-Admin, `C:\`)* | SATA SSD | 1,226,521 | Warm | 24.75 s | 35,905 files/s | Missed (`165.8 GB` reported) | — |

### Benchmark Methodology & Caveats
- **Cache sensitivity:** Non-admin directory traversal (`NtQueryDirectoryFile`) opens every directory handle individually, so latency varies substantially between warm OS metadata cache and cold random IOPS — especially on older SATA SSDs scanning `C:\Windows\WinSxS` (209,600+ small directories). In the cold/mixed SATA run of `C:\Windows` alone (`397,369` entries), cold traversal took `31–49 s` versus `< 6 s` warm.
- **Why Raw `$MFT` mode exists:** Running as Administrator bypasses per-directory traversal and reads `$MFT` sequentially in 16 MiB chunks, removing random directory IOPS from cold-cache full-volume scans. (No synthetic admin `$MFT` number is claimed in the table above because this release benchmark pass was executed in a non-elevated shell; run `irontree --scan C:\ --top 10` from an elevated terminal to measure `$MFT` directly on your own drive.)
- **Reproduce locally:**
  ```bash
  # Warm-cache System32 benchmark (non-admin)
  irontree --scan C:\Windows\System32 --no-mft --top 10
  irontree --scan C:\Windows\System32 --no-mft --top 10

  # Full drive benchmark (uses Raw $MFT if elevated, Windows NT Kernel if non-admin)
  irontree --scan C:\ --top 10
  ```

---

## Architecture Highlights

### 1. Memory Layout (`64 B/node`, Zero Per-File Heap Allocations)
- **`Node` (`#[repr(C)]`, 64 bytes — enforced by unit test `test_node_is_cache_line_sized`):** Stores logical size, allocated size, mtime, parent index, CSR child range, filename offset/length, recursive file/dir counts, interned extension ID, ADS count, hardlink count, and bitflags in exactly one CPU cache line.
- **`StringArena`:** All filenames are packed contiguously into a single `String` buffer indexed by `(u32 offset, u16 len)` — zero `Vec<String>` allocations.
- **Flat CSR Children:** All directory child edges live in one flat `Vec<u32>` sorted in parallel by size via Rayon (`split_at_mut`). Full paths are reconstructed on demand from parent indices.
- **Measured Footprint:** `1,237,778` entries occupy `113.91 MB` of arena RAM (~96 bytes/entry including all filenames and CSR child indices).

### 2. Scanning Engines
- **Raw NTFS `$MFT` Streaming (`crates/irontree-core/src/ntfs.rs`):** Queries `FSCTL_GET_NTFS_VOLUME_DATA`, resolves all `$MFT` data runs (including `$ATTRIBUTE_LIST` extension records), streams **6 × 16 MiB** recycled buffers from a dedicated I/O thread, and parses records in parallel with Rayon (USA fixup, stack-buffered UTF-16LE decoding, `RecordNames` inline enum avoiding heap `Vec` for single-name records, extension-record merging, CompactOS/WOF, sparse `compressed_size`, ADS, and hardlink dedup). Optional `--mft-subtree` filters the stream to a target directory's 48-bit MFT ID.
- **Windows NT Kernel (`crates/irontree-core/src/fallback.rs`):** Uses `NtQueryDirectoryFile` (`FileIdFullDirectoryInformation`, falling back to `FileFullDirectoryInformation` on FAT32/exFAT/SMB) with thread-local reusable **64 KiB** 8-byte-aligned buffers, `iosb.Information` bounds clamping, exact pre-`FileName` header parsing (`offset_of!`), fast ASCII UTF-16 decoding, and 64-way sharded `FileId` hardlink deduplication.

### 3. Native GPU GUI & 2K Treemap Export
- **3-Pane Command Center (`eframe` / `egui` / `wgpu`):** Virtualized Tree View (`[N Files]` virtual grouping, drag-resizable `Folder / File` column, full NTFS attribute badges, live **Rescan This Folder**, keyboard navigation) + docked **File Types** panel (click to highlight in Treemap, double-click to filter File View) + full-width **Van Wijk 3D Cushion Treemap** (HiDPI Rayon-parallel Lambertian shading uploaded to a cached GPU texture, `O(1)` pixel hit-map, toggleable **Folder Headers**, breadcrumbs, and `Mouse4` back navigation).
- **HD 2K Treemap PNG Export:** Render any scanned drive or zoomed folder to a crisp `2560×1440` PNG from either the GUI (**Export / PNG**) or CLI (`--treemap-png`).

![IronTree 2K Van Wijk 3D Cushion Treemap PNG Export](docs/screenshots/treemap_2k_demo.png)
*Native 2K (`2560×1440`) Van Wijk 3D Cushion Treemap rendered directly by `irontree --scan C:\Windows\System32 --treemap-png`.*

- **Analysis & Cleanup Tools:**
  - **Instant File View:** Pre-populated largest-first flat file table with async debounced wildcard (`*.mp4`, `*cache*`), extension, min-size, full-path, and NTFS flag (`CMP`, `SPR`, `Hardlink`, `ADS`, `Cloud`) filters.
  - **Smart Insights + Reclaimable Space Dashboard:** Surfaces `node_modules`, Rust/Maven `target`, `.venv`, `.gradle`, `.cargo`, `.nuget`, WSL/Docker `.vhdx`, GPU/Steam/Update caches, large logs/dumps, and ADS with multi-select Recycle Bin cleanup.
  - **3-Stage BLAKE3 Duplicate Finder:** Exact size grouping → parallel 4 KiB head+tail BLAKE3 + OS inode/`FileIndex` hardlink exclusion → full SIMD BLAKE3 verification, with *"Keep Shortest Path / Keep Oldest"* auto-select.
  - **Snapshot Diff:** Save compact `.irontree.json` baselines and diff growth/shrinkage over time.
  - **Windows Ergonomics:** Embedded multi-resolution `.ico` and PE version metadata (`build.rs`), zero-admin per-user Explorer right-click menu (`Tools → Add 'Scan with IronTree' to Explorer Menu` under `HKCU`), Drag & Drop folder scanning, Dark/Light themes, and instant English / Turkish (`EN`/`TR`) toggle.

---

## CLI Usage

```bash
# Launch interactive GUI (or immediately scan a path)
irontree
irontree C:\Windows\System32

# Headless CLI scan showing top 20 space consumers
irontree --scan C:\ --top 20

# Scan all connected local drives into one combined report
irontree --all-drives --top 25

# Render a 2K (2560x1440) 3D Cushion Treemap PNG
irontree --scan C:\Windows\System32 --treemap-png treemap_2k.png

# Export full scan tree to CSV and structured JSON summary
irontree --scan D:\Projects --csv report.csv --json summary.json

# Save a baseline snapshot today, then diff it later
irontree --scan C:\ --snapshot baseline.irontree.json
irontree --scan C:\ --diff baseline.irontree.json --top 25

# Find exact duplicate files >= 5 MB across all drives using SIMD BLAKE3
irontree --all-drives --duplicates --min-size 5MB
```

---

## Workspace Structure

```text
irontree/
├── assets/
│   └── irontree.ico               # Multi-resolution (16–128 px) Windows application icon
├── crates/
│   ├── irontree-core/             # Core Rust library ($MFT, NT Kernel, search, BLAKE3 dups, insights, export)
│   └── irontree-app/              # Native GPU GUI (eframe/egui/wgpu) + headless CLI + build.rs PE resources
├── docs/
│   └── screenshots/               # 3-pane GUI & 2K Treemap showcase PNGs
├── packaging/
│   ├── scoop/irontree.json        # Scoop manifest
│   └── winget/irontree.yaml       # Winget portable manifest
├── .github/
│   ├── FUNDING.yml                # GitHub Sponsor link
│   ├── ISSUE_TEMPLATE/            # Bug report & feature request templates
│   └── workflows/                 # Cross-platform CI & two-stage SHA256SUMS Release pipeline
├── CHANGELOG.md
├── CONTRIBUTING.md
├── SECURITY.md
└── LICENSE                        # MIT
```

---

## Support & Community

IronTree is free and open-source under the MIT License. If it helps you reclaim disk space or fits your workflow:

- **Buy Me a Coffee:** [buymeacoffee.com/haykir](https://buymeacoffee.com/haykir)
- **Discord:** `@haykir`
- **Issues & Security:** [GitHub Issues](https://github.com/HAYKIR/irontree/issues) · [Security Policy](SECURITY.md)

---

## License

Licensed under the [MIT License](LICENSE) — free for personal, open-source, commercial, and enterprise use.

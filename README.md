# IronTree

**Blazing-fast, 100% open-source disk space analyzer written in pure Rust.**  
Direct raw **NTFS `$MFT`** streaming + **Windows NT Kernel `NtQueryDirectoryFile`** engine, parallel scanning on Linux & macOS, a **64-byte cache-line memory arena**, true mathematical **Van Wijk 3D Cushion GPU Treemap** (with interactive **Folder Frames & Headers** and **2K PNG export**), classic **3-pane Command Center** (Tree View + live File Types side panel + 3D Treemap), **All Local Drives** combined scan, live **Rescan This Folder**, **`[N Files]`** virtual grouping, **Reclaimable Space Dashboard**, **3-Stage BLAKE3 Duplicate Finder**, **Snapshot Diff**, **Windows Explorer right-click integration**, and a **headless CLI** — all compiled into a single ~12 MB native binary.

[![CI](https://github.com/HAYKIR/irontree/actions/workflows/ci.yml/badge.svg)](https://github.com/HAYKIR/irontree/actions/workflows/ci.yml)
[![License: MIT](https://img.shields.io/badge/License-MIT-blue.svg)](LICENSE)
[![Rust](https://img.shields.io/badge/Rust-Edition%202024-orange.svg)](https://www.rust-lang.org/)
[![Changelog](https://img.shields.io/badge/changelog-v0.1.0-blue.svg)](CHANGELOG.md)
[![Buy Me a Coffee](https://img.shields.io/badge/Buy%20Me%20a%20Coffee-haykir-FFDD00?logo=buy-me-a-coffee&logoColor=black)](https://buymeacoffee.com/haykir)
![Discord](https://img.shields.io/badge/Discord-%40haykir-5865F2?logo=discord&logoColor=white)

![IronTree 2K Van Wijk 3D Cushion Treemap](docs/screenshots/treemap_2k_demo.png)
*Native 2K (`2560×1440`) Van Wijk 3D Cushion Treemap rendered directly by IronTree (`--treemap-png` / GUI PNG export) on `C:\Windows\System32`.*

---

## Why IronTree? (vs. WizTree & WinDirStat)

| Feature | **IronTree** | **WizTree** | **WinDirStat** |
| :--- | :---: | :---: | :---: |
| **Open Source & Free for Commercial Use** | **Yes (MIT)** | No (Proprietary / Paid for Business) | Yes (GPLv2) |
| **Raw NTFS `$MFT` Streaming Engine (Admin)** | **Yes** (fragmented MFT & `$ATTRIBUTE_LIST`) | Yes | No |
| **Non-Admin Windows Speed (`C:\`, 1.22M entries)** | **7.57 s (`117K files/s`)** — NT Kernel | 24.75 s | > 60 s |
| **Cross-Platform (Windows / Linux / macOS)** | **Yes** | Windows only | Windows only |
| **Zero-Allocation Contiguous Arena (`64 B/node`)** | **Yes** | No | No |
| **Hardlink Deduplication (No WinSxS Inflation)** | **Yes (Admin MFT & Non-Admin `FileId`)** | Admin MFT only | Partial |
| **CompactOS / WOF, Sparse & NTFS Compression** | **Exact Physical Clusters** | Yes | Partial |
| **Alternate Data Streams (ADS) Accounting** | **Yes + Dedicated View** | Partial | No |
| **OneDrive / Cloud-Only Safe (Zero Hydration)** | **Yes** | Yes | Partial |
| **All Local Drives Combined Scan** | **Yes (Unified Tree, Treemap & BLAKE3)** | Yes | No |
| **Live Subtree "Rescan This Folder"** | **Yes (In-place Tree Compaction)** | Yes | Yes |
| **`[N Files]` Loose-File Grouping & Resizable Columns** | **Yes (Toggleable + Persistent)** | Yes | Yes |
| **Van Wijk 3D Cushion Treemap (`wgpu` GPU Texture)** | **Yes (Parallel Rayon + Folder Headers + 2K PNG)** | CPU GDI | CPU GDI |
| **Reclaimable Space Dashboard + Dev/Cache Insights** (`node_modules`, `target`, `.venv`, WSL/Docker `.vhdx`, Caches) | **Built-in + Bulk Trash** | No | No |
| **3-Stage Parallel BLAKE3 Duplicate Finder** (Hardlink-safe + Smart Auto-Select) | **Built-in + Bulk Trash** | No | No |
| **Historical Snapshot Diff** (*"What grew on my drive?"*) | **Built-in + Filters** | No | No |
| **Windows Explorer Context Menu (Zero Admin)** | **1-Click `HKCU` Toggle** | Installer | Installer |
| **Multi-Language UI (English / Turkish)** | **Instant Toggle (EN/TR)** | Partial | Partial |
| **Headless CLI + CSV / JSON / 2K PNG Export** | **Built-in (Free & MIT)** | Paid Commercial Only | No |

---

## Measured Benchmarks (Release Build)

Tested head-to-head on the exact same Windows 11 NVMe machine using the standalone release binary (`~12.3 MB`):

| Target | Entries | Analyzer / Engine | Elapsed Time | Throughput | Hardlinks Deduped | Arena RAM |
| :--- | :---: | :--- | :---: | :---: | :---: | :---: |
| **Full `C:\` (150.60 GB, Non-Admin)** | **1,226,521** | **IronTree (Windows NT Kernel)** | **7.57 s** | **117,392 files/s** | **61,868 (-16.21 GB)** | **112.93 MB** |
| **Full `C:\` (165.8 GB, Non-Admin)** | **1,226,521** | WizTree v4.31 x64 (Non-Admin) | 24.75 s | 35,905 files/s | Missed (`165.8 GB` inflated) | — |
| **Full `D:\` (417.94 GB, Non-Admin)** | **573,196** | **IronTree (Windows NT Kernel)** | **2.99 s** | **170,053 files/s** | 45 (-531 MB) | **49.82 MB** |
| `C:\Windows` (incl. `WinSxS`) | 397,354 | **IronTree (Windows NT Kernel)** | **5.43 s** | 34,586 files/s | **57,281 (-10.54 GB)** | **43.97 MB** |
| `C:\Windows\System32` (10.89 GB) | 25,668 | **IronTree (Windows NT Kernel)** | **0.04 s** | **597,475 files/s** | 295 (-462 MB) | **2.44 MB** |
| Full `C:\` Drive (**Admin Raw `$MFT`**) | ~1.2M+ | **IronTree (NTFS Raw `$MFT`)** | **~1–3 s*** | Sequential NVMe I/O | Full MFT Hardlinks | **~90–115 MB** |

> **3.27× faster than WizTree v4.31 without Administrator privileges**, while accurately deduplicating `WinSxS` hardlinks via 64-way sharded NT kernel `FileId` tracking.  
> *\*Raw `$MFT` scan speed scales with sequential storage bandwidth (NVMe / SATA SSD) when run as Administrator.*

---

## Key Highlights

### 1. Authentic Raw NTFS `$MFT` Streaming + NT Kernel Engine (Windows)
- **Administrator Mode (Raw `$MFT`):** Queries `FSCTL_GET_NTFS_VOLUME_DATA`, parses MFT Record 0 (plus `$ATTRIBUTE_LIST` extension records for fragmented MFTs), and streams **16 MiB** sequential chunks through a zero-churn ring buffer pool while **Rayon** workers apply USA fixups and parse attributes in parallel. Supports optional `--mft-subtree` / **MFT Subdirs** pruning for massive folders like `C:\Users`.
- **Standard User Mode (NT Kernel `NtQueryDirectoryFile`):** Uses `FileIdFullDirectoryInformation` (with automatic `FileFullDirectoryInformation` fallback for exFAT/FAT32/SMB) and thread-local reusable **64 KiB aligned kernel buffers** — delivering exact `AllocationSize`, free Reparse Tags, and **64-way sharded `FileId` hardlink deduplication** with zero elevation required, plus a one-click **"Raw MFT (Admin)"** relaunch-and-autoscan button.
- **Exact Physical Disk Accounting:** Handles **NTFS Compression**, **CompactOS / WOF (`WofCompressedData`)**, **Sparse files**, **Alternate Data Streams (ADS)**, and **OneDrive / Cloud-Only placeholders** without ever hydrating cloud files.

### 2. Ultra-Low Memory Architecture
- Every node is a packed **64-byte (`#[repr(C)]`) struct** — exactly **1 CPU cache line**.
- Filenames live in a single contiguous **`StringArena`** (zero per-file heap allocations).
- Directory children are stored in a flat **CSR (Compressed Sparse Row) `Vec<u32>`** (zero `Vec<Vec<u32>>` pointer chasing).
- **1.22 million entries occupy just ~112 MB of contiguous RAM (~92 bytes/entry).**

### 3. Native 3-Pane GPU Command Center
- **Top-Left Virtualized Tree View:** DPI-independent vector folder/file icons, dimmed Hidden/System icons, L-branch tree lines, WizTree-style **`[N Files]`** loose-file virtual grouping, **drag-resizable `Folder / File` column**, full NTFS attributes (`R/H/S/E/L + CMP/SPR/HL×N/ADS/CLOUD`), **All Local Drives** combined view, live **Rescan This Folder**, Scroll-to-Selected, and full keyboard navigation (`↑/↓/←/→`, `Enter`, `Delete`, `Ctrl+F`, `Ctrl+C`, `F5`, `Backspace`).
- **Top-Right Live File Types Side Panel:** Localized file type descriptions, high-contrast 16-color jewel palette, stacked share bar, tinted `%` progress bars — single-click highlights an extension across the 3D Treemap in ~2 ms, double-click filters **File View**.
- **Bottom Full-Width Van Wijk 3D Cushion GPU Treemap (`wgpu`):** HiDPI Rayon-parallel Lambertian cushion rasterizer (`MAX_DEPTH = 10`, `8,000` children/level), `O(1)` pixel hit-map, toggleable **Folder Frames & Headers**, enclosing-folder hover badge, breadcrumbs, `Mouse4` back navigation, persistent right-click menu, and **HD 2K (`2560×1440`) PNG Export**.
- **Smart Insights + Reclaimable Space Dashboard:** Live summary card aggregating **Dev Artifacts** (`node_modules`, Rust/Maven `target`, `.venv`, `.gradle`, `.cargo`, `.nuget`, WSL/Docker `.vhdx`, Android AVD), **Caches & Logs**, and **BLAKE3 Duplicates** with one-click bulk Recycle Bin cleanup.
- **Hardlink-Safe 3-Stage BLAKE3 Duplicate Finder:** Exact size grouping → parallel 4 KB head+tail BLAKE3 + physical hardlink guard → full SIMD BLAKE3 verification, plus *"Keep Shortest Path / Keep Oldest"* auto-select.
- **Historical Snapshot Diff:** Save `.irontree.json` baselines and diff growth/shrinkage later with instant category filters.
- **Native Windows Integration:** Pure-Rust embedded multi-res PE `.ico` + version metadata (`build.rs`), one-click zero-admin **Windows Explorer right-click menu** (`Tools → Add 'Scan with IronTree' to Explorer Menu`), Drag & Drop folder scanning, persistent settings, Dark/Light themes, and instant **EN / TR** toggle.

---

## Quick Start

### Launch Native GUI
```bash
# Open interactive GUI
irontree

# Open GUI and immediately scan a drive or folder
irontree C:\
```

### Headless CLI Usage
```bash
# Scan a drive or folder and print top 20 space consumers
irontree --scan C:\ --top 20

# Scan ALL connected local drives into one combined report
irontree --all-drives --top 25

# Render a crisp 2K (2560x1440) 3D Cushion Treemap PNG from the CLI
irontree --scan C:\Windows\System32 --treemap-png treemap_2k.png

# Export full scan tree to CSV and structured JSON summary
irontree --scan D:\Projects --csv report.csv --json summary.json

# Save a baseline snapshot today, then diff it later
irontree --scan C:\ --snapshot baseline.irontree.json
irontree --scan C:\ --diff baseline.irontree.json --top 25

# Find exact byte-for-byte duplicate files >= 5 MB across all drives using SIMD BLAKE3
irontree --all-drives --duplicates --min-size 5MB
```

---

## Packaging & Distribution (Windows)

Ready-to-publish package manager manifests are included in [`packaging/`](packaging/):
- **Scoop:** [`packaging/scoop/irontree.json`](packaging/scoop/irontree.json)
- **Winget:** [`packaging/winget/irontree.yaml`](packaging/winget/irontree.yaml)
- **GitHub Releases CI:** Pushing a tag (`v0.1.0`) automatically builds and attaches `irontree-windows-x86_64.zip`, `irontree-linux-x86_64.tar.gz`, and `irontree-macos-arm64.tar.gz` via [`.github/workflows/release.yml`](.github/workflows/release.yml).

---

## Building from Source

### Prerequisites
- **Rust** stable toolchain (Edition 2024 / Rust 1.85+)
- **Linux only:** GUI development headers (`libxcb`, `libxkbcommon`, `libgtk-3-dev`)

```bash
git clone https://github.com/HAYKIR/irontree.git
cd irontree

# Build optimized release binary (with embedded Windows PE icon & version info)
cargo build --release --bin irontree

# Run full lint & test suite
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

The standalone release binary is output to `target/release/irontree` (`target\release\irontree.exe` on Windows).

---

## Workspace Structure

```text
irontree/
├── assets/
│   └── irontree.ico         # Multi-resolution (16–128px) Windows application icon
├── crates/
│   ├── irontree-core/       # Reusable Rust library ($MFT, NT Kernel, search, BLAKE3 dups, insights, export)
│   └── irontree-app/        # Pure Rust native GPU GUI (eframe/egui/wgpu) + headless CLI + build.rs PE resources
├── docs/
│   └── screenshots/         # 2K Treemap showcase imagery
├── packaging/
│   ├── scoop/irontree.json  # Scoop manifest
│   └── winget/irontree.yaml # Winget portable manifest
├── .github/workflows/       # Cross-platform CI & Release automation (Windows / Linux / macOS)
├── CHANGELOG.md
├── CONTRIBUTING.md
└── LICENSE                  # MIT
```

---

## Support & Community

IronTree is 100% free and open-source (MIT). If it saved you gigabytes of disk space or helped your workflow, you can support development or reach out:

- **Buy Me a Coffee:** [buymeacoffee.com/haykir](https://buymeacoffee.com/haykir)
- **Discord:** `@haykir`
- **Bug Reports & Feature Requests:** [GitHub Issues](https://github.com/HAYKIR/irontree/issues)

---

## License

Licensed under the [MIT License](LICENSE) — 100% free for personal, open-source, commercial, and enterprise use.

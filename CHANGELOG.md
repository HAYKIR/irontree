# Changelog

All notable changes to **IronTree** are documented in this file.
The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and [Semantic Versioning](https://semver.org/).

## [0.1.1] — Polish, Safety Audit & Release Automation

### Fixed
- **Windows `NtQueryDirectoryFile` buffer bounds & alignment hardening (`crates/irontree-core/src/fallback.rs`):** Clamped kernel buffer slices to `iosb.Information`, replaced direct struct pointer casts with safe `offset_of!` + little-endian reads (`u32::from_le_bytes` / `i64::from_le_bytes`), checked 2-byte alignment before UTF-16 slice decoding, and fixed a struct tail-padding edge case (`80 B` pre-`FileName` header vs `88 B` padded `size_of`) that could drop trailing 1–3 character entries (`bin`, `src`, `x64`, `en`). Added regression test `test_short_1_to_3_char_names_not_dropped_by_nt_dir_buffer`.
- **Cross-platform Clippy cleanliness:** Resolved all Linux (`x86_64-unknown-linux-gnu`) and macOS (`aarch64-apple-darwin`) Clippy warnings (`-D warnings`) and scoped `crossbeam-channel` to `[target.'cfg(windows)'.dependencies]`.

### Added
- **Unified `SHA256SUMS.txt` Release Pipeline:** Split `.github/workflows/release.yml` into least-privilege build (`contents: read`) and publish (`contents: write`) jobs that generate and attach `SHA256SUMS.txt` for all release archives.
- **Full `unsafe` Audit:** Added explicit `// SAFETY:` invariant comments to every `unsafe` block and `unsafe impl` across the workspace.
- **Help / About Menu & Community Files:** Upgraded the top-bar `?` button into an interactive Help & About menu (shortcuts, version, GitHub, Discord `@haykir`, Buy Me a Coffee), added `.github/FUNDING.yml`, `SECURITY.md`, issue templates, verified hardware benchmark methodology, and an automated privacy-safe 3-pane GUI screenshot (`docs/screenshots/gui_3pane.png`).

## [0.1.0] — Initial Public Release

### Core Scanning & Storage Engine (`irontree-core`)
- **Authentic Raw NTFS `$MFT` Streaming Engine (Windows Admin):**
  - Reads `FSCTL_GET_NTFS_VOLUME_DATA`, maps `$MFT` data runs (including `$ATTRIBUTE_LIST` extension records for fragmented MFTs), and streams **16 MiB** sequential ring-buffer chunks with parallel **Rayon** USA fixup & stack-buffered UTF-16LE attribute parsing.
  - Exact physical cluster accounting for **NTFS Compression**, **CompactOS / WOF (`WofCompressedData`)**, **Sparse files**, **Alternate Data Streams (ADS)**, and **Cloud-Only placeholders** (OneDrive / iCloud / Dropbox — zero accidental hydration).
  - Optional raw `$MFT` subtree pruning (`--mft-subtree` / Admin **MFT Subdirs** toggle) for large subdirectories.
- **High-Speed Windows NT Kernel Scanner (`NtQueryDirectoryFile`, Zero Admin Required):**
  - Uses `FileIdFullDirectoryInformation` (with automatic `FileFullDirectoryInformation` fallback for exFAT/FAT32/SMB) and thread-local reusable **64 KiB aligned kernel buffers**.
  - Provides exact `AllocationSize`, free Reparse Tag inspection, and **64-way sharded `FileId` hardlink deduplication** even without Administrator privileges — measured at **7.57 s (`117K files/sec`)** on a 1.22M-entry `C:\` drive (**3.27× faster** than WizTree non-admin on the same machine, while deduplicating **61,868 hardlinks / 16.21 GB**).
- **Cross-Platform Parallel Walker (Linux & macOS):**
  - Multi-threaded `Rayon` traversal with exact `st_blocks * 512` physical allocation and `(st_dev, st_ino)` hardlink deduplication.
- **Zero-Allocation Contiguous Memory Arena:**
  - Packed **64-byte (`#[repr(C)]`) `Node`** struct (1 CPU cache line), single contiguous `StringArena`, and flat **CSR (Compressed Sparse Row)** child index array (~92 bytes/entry total RAM).
- **Multi-Drive Merge & Live Subtree Rescan:**
  - `scan_multiple_paths` + `merge_scan_trees` combine all connected drives into one unified tree, treemap, extension index, and cross-drive BLAKE3 duplicate view.
  - `rebuild_with_replaced_subtree` updates a single rescanned directory in place without rescanning the entire volume.
- **3-Stage Hardlink-Safe BLAKE3 Duplicate Finder:**
  - Exact size grouping → parallel 4 KB head+tail BLAKE3 + OS hardlink exclusion → full SIMD BLAKE3 verification.
- **Smart Insights & Snapshot Diff:**
  - Automatically detects reclaimable developer artifacts (`node_modules`, `target`, `.venv`, `.gradle`, `.cargo`, `.nuget`, WSL/Docker `.vhdx`, Android AVD), GPU/Steam/Update caches, giant logs/dumps, largest files, and ADS.
  - Compact `.irontree.json` baseline snapshots with `Added / Grew / Shrank / Removed` diffing.

### Native GPU GUI & Headless CLI (`irontree-app`)
- **Iconic 3-Pane GPU Command Center (`eframe` / `egui` / `wgpu`):**
  - **Top-Left Virtualized Tree View:** DPI-independent vector folder/file icons, dimmed hidden/system styling, L-branch guide lines, WizTree-style **`[N Files]`** virtual loose-file grouping, drag-resizable `Folder / File` column header, full NTFS attribute badges (`R/H/S/E/L + CMP/SPR/HL×N/ADS/CLOUD`), live **Rescan This Folder**, and full keyboard navigation.
  - **Top-Right Docked File Types Side Panel:** Localized extension descriptions, high-contrast 16-color jewel palette, stacked share bar, tinted `%` progress bars, single-click Treemap highlight (~2 ms GPU re-shade), and double-click File View filter.
  - **Bottom Full-Width Van Wijk 3D Cushion Treemap:** HiDPI Rayon parallel Lambertian cushion rasterizer uploaded to GPU texture, `O(1)` pixel hit-map, toggleable **Folder Frames & Headers**, enclosing-folder hover badge, persistent right-click context menu, breadcrumbs, `Mouse4` back navigation, and **2K (`2560×1440`) PNG Export**.
- **Beyond-WizTree Workspace Tabs:**
  - **Instant File View:** Pre-populated largest-first flat table with debounced wildcard (`*.mp4`), extension, min-size, full-path, and NTFS flag filters.
  - **Smart Insights + Reclaimable Space Dashboard:** Instant summary card aggregating Dev Artifacts + Caches & Logs + BLAKE3 Duplicates with multi-select Recycle Bin cleanup.
  - **Duplicates (BLAKE3)** with *"Keep Shortest Path"* / *"Keep Oldest"* smart auto-selection.
  - **Snapshot Diff** with interactive category & direction filters.
- **Native Windows Integration:**
  - Embedded multi-resolution (`16–128 px`) PE `.ico` + Windows executable version metadata via pure-Rust `build.rs`.
  - One-click per-user **Windows Explorer right-click menu** (`"Scan with IronTree"` / `"IronTree ile Tara"` on folders, folder backgrounds, and drives under `HKCU` — zero Admin required).
  - Instant **English / Turkish (EN/TR)** toggle, Dark/Light themes, Drag & Drop scanning, persistent settings, and one-click **Raw MFT (Admin)** relaunch-and-autoscan.
- **Headless CLI:**
  - `--scan`, `--all-drives`, `--mft-subtree`, `--csv`, `--json`, `--treemap-png`, `--snapshot`, `--diff`, and `--duplicates` in the exact same ~12 MB binary.

# Contributing to IronTree

Thank you for your interest in contributing to **IronTree**!

## Architecture Overview

IronTree is organized as a Cargo workspace with two crates:

- `crates/irontree-core` — Zero-GUI scanning, analysis, search, duplicate detection, and export library:
  - `model.rs` — 64-byte cache-line `Node` struct, contiguous `StringArena`, flat CSR `children` array, lock-free `ScanProgress`.
  - `ntfs.rs` — Windows raw NTFS `$MFT` streaming reader with USA fixup, `$ATTRIBUTE_LIST` fragmented MFT support, extension record merging, hardlink deduplication, CompactOS/WOF & sparse `compressed_size` parsing, Alternate Data Streams (ADS), and Cloud-Only placeholder awareness.
  - `fallback.rs` — Cross-platform high-speed parallel directory walker (Windows NT Kernel `NtQueryDirectoryFile` with 64 KiB thread-local buffers & 64-way sharded `FileId` hardlink dedup; `symlink_metadata` + `st_blocks` + `(dev, ino)` hardlink dedup on Unix).
  - `insights.rs` — Instant single-pass detector for developer bloat (`node_modules`, `target`, `.venv`, etc.), caches, largest files, and ADS.
  - `duplicates.rs` — 3-stage parallel BLAKE3 duplicate file detector.
  - `export.rs` — RFC-4180 CSV export, JSON summary, and historical Snapshot Diff.
  - `search.rs` — Parallel wildcard/extension/size/flag search engine.
- `crates/irontree-app` — Pure Rust native GPU desktop GUI (`eframe`/`egui` + `wgpu`) and headless CLI mode.

## Local Development

```bash
# Run unit tests
cargo test --workspace

# Run GUI in release mode (recommended for real-world speed)
cargo run --release --bin irontree

# Run headless CLI benchmark on a folder
cargo run --release --bin irontree -- --scan . --top 20
```

## Pull Request Checklist

1. Run `cargo fmt --all`
2. Run `cargo test --workspace`
3. Run `cargo clippy --workspace --all-targets`
4. Ensure both Windows NTFS MFT and cross-platform fallback paths remain warning-free.

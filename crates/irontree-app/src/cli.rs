use crate::treemap::export_treemap_png;
use clap::Parser;
use irontree_core::drives::list_drives;
use irontree_core::duplicates::{DuplicateProgress, find_duplicates};
use irontree_core::export::{
    diff_snapshot_against_tree, export_csv, export_json_summary, load_snapshot, save_snapshot,
};
use irontree_core::format::{format_bytes, format_count, format_signed_bytes, parse_size_filter};
use irontree_core::model::{ScanProgress, SizeMode};
use irontree_core::{ScanOptions, scan_multiple_paths, scan_path_with_options};
use std::path::PathBuf;
use std::sync::Arc;

#[derive(Parser, Debug, Clone)]
#[command(
    name = "irontree",
    version,
    about = "IronTree — Open-source NTFS MFT, Windows NT Kernel, and cross-platform disk space analyzer"
)]
pub struct CliArgs {
    /// Optional path to scan on startup (opens GUI unless --cli / export flags are provided)
    pub path: Option<PathBuf>,

    /// Run headless CLI scan without opening the GUI window
    #[arg(long)]
    pub cli: bool,

    /// Target drive or directory to scan in CLI mode
    #[arg(long, short = 's')]
    pub scan: Option<PathBuf>,

    /// Scan all connected local drives into one combined report
    #[arg(long)]
    pub all_drives: bool,

    /// Disable raw NTFS MFT reader and force parallel directory walk
    #[arg(long)]
    pub no_mft: bool,

    /// Use raw NTFS MFT + subtree pruning even when scanning a subdirectory (Admin only)
    #[arg(long)]
    pub mft_subtree: bool,

    /// Number of top entries to display in CLI summary
    #[arg(long, default_value_t = 15)]
    pub top: usize,

    /// Export full scan tree to CSV
    #[arg(long)]
    pub csv: Option<PathBuf>,

    /// Export structured JSON summary report
    #[arg(long)]
    pub json: Option<PathBuf>,

    /// Render a 2K (2560x1440) 3D Van Wijk Cushion Treemap PNG
    #[arg(long)]
    pub treemap_png: Option<PathBuf>,

    /// Save compact baseline snapshot (.irontree.json) for future diffing
    #[arg(long)]
    pub snapshot: Option<PathBuf>,

    /// Compare scan against a previously saved snapshot file
    #[arg(long)]
    pub diff: Option<PathBuf>,

    /// Run BLAKE3 duplicate file analysis after scanning
    #[arg(long)]
    pub duplicates: bool,

    /// Minimum file size for duplicates (e.g. "1MB", "10MB")
    #[arg(long, default_value = "1MB")]
    pub min_size: String,
}

impl CliArgs {
    pub fn should_run_headless(&self) -> bool {
        self.cli
            || self.all_drives
            || self.scan.is_some()
            || self.csv.is_some()
            || self.json.is_some()
            || self.treemap_png.is_some()
            || self.snapshot.is_some()
            || self.diff.is_some()
            || self.duplicates
    }
}

pub fn run_cli(args: &CliArgs) -> Result<(), String> {
    let progress = Arc::new(ScanProgress::new());
    let opts = ScanOptions {
        prefer_raw_mft: !args.no_mft,
        mft_for_subdirs: args.mft_subtree,
    };

    let tree = if args.all_drives {
        let drives: Vec<PathBuf> = list_drives().into_iter().map(|d| d.root).collect();
        println!(
            "IronTree v{} — Scanning All Local Drives ({} volumes)...",
            env!("CARGO_PKG_VERSION"),
            drives.len()
        );
        scan_multiple_paths(&drives, "All Local Drives", &opts, Arc::clone(&progress))?
    } else {
        let target = args
            .scan
            .clone()
            .or_else(|| args.path.clone())
            .unwrap_or_else(|| PathBuf::from("."));

        println!(
            "IronTree v{} — Scanning: {}",
            env!("CARGO_PKG_VERSION"),
            target.display()
        );
        scan_path_with_options(&target, &opts, Arc::clone(&progress))?
    };
    let s = &tree.stats;

    println!();
    println!("Engine           : {}", tree.engine.label());
    if let Some(reason) = &tree.fallback_reason {
        println!("Note             : {}", reason);
    }
    println!(
        "Elapsed          : {:.2} s ({} files/sec)",
        s.elapsed_ms as f64 / 1000.0,
        format_count(s.files_per_sec() as u64)
    );
    println!(
        "Entries          : {} files, {} folders",
        format_count(s.total_files),
        format_count(s.total_dirs)
    );
    println!(
        "Allocated / Log. : {} / {}",
        format_bytes(s.total_allocated_bytes),
        format_bytes(s.total_logical_bytes)
    );
    if s.compression_saved_bytes > 0 {
        println!(
            "Compressed       : {} files (saved {})",
            format_count(s.compressed_files_count),
            format_bytes(s.compression_saved_bytes)
        );
    }
    if s.hardlink_deduped_count > 0 {
        println!(
            "Hardlinks Dedup. : {} links (avoided {} double-count)",
            format_count(s.hardlink_deduped_count),
            format_bytes(s.hardlink_saved_bytes)
        );
    }
    if s.ads_files_count > 0 {
        println!(
            "Alternate Streams: {} files ({})",
            format_count(s.ads_files_count),
            format_bytes(s.ads_total_bytes)
        );
    }
    if s.cloud_only_count > 0 {
        println!(
            "Cloud-Only       : {} placeholders ({} logical)",
            format_count(s.cloud_only_count),
            format_bytes(s.cloud_only_logical_bytes)
        );
    }
    println!("Arena Memory     : {}", format_bytes(s.arena_memory_bytes));

    println!("\nTop {} items:", args.top);
    let root_alloc = s.total_allocated_bytes.max(1) as f64;
    for &idx in tree.children_of(tree.root_index).iter().take(args.top) {
        let n = &tree.nodes[idx as usize];
        let pct = (n.allocated_size as f64 / root_alloc) * 100.0;
        let kind = if n.flags.is_dir() { "DIR " } else { "FILE" };
        println!(
            "  {:>6.2}%  {:>10}  [{}]  {}",
            pct,
            format_bytes(n.allocated_size),
            kind,
            tree.node_name(idx)
        );
    }

    if !tree.insights.dev_bloat.is_empty() {
        println!(
            "\nDev Artifacts Detected ({} total):",
            format_bytes(tree.insights.dev_bloat_total_bytes)
        );
        for item in tree.insights.dev_bloat.iter().take(5) {
            println!(
                "  {:>10}  [{}]  {}",
                format_bytes(item.allocated_size),
                item.tag,
                tree.full_path_string(item.node_idx)
            );
        }
    }

    if let Some(csv_path) = &args.csv {
        let rows = export_csv(&tree, csv_path)?;
        println!(
            "\nExported {} rows to CSV: {}",
            format_count(rows),
            csv_path.display()
        );
    }

    if let Some(json_path) = &args.json {
        export_json_summary(&tree, json_path, args.top)?;
        println!("Exported JSON summary: {}", json_path.display());
    }

    if let Some(png_path) = &args.treemap_png {
        export_treemap_png(
            &tree,
            tree.root_index,
            SizeMode::Allocated,
            None,
            true,
            2560,
            1440,
            png_path,
        )?;
        println!(
            "Saved 2K 3D Cushion Treemap PNG (2560x1440): {}",
            png_path.display()
        );
    }

    if let Some(snap_path) = &args.snapshot {
        let count = save_snapshot(&tree, snap_path, 1024 * 1024)?;
        println!(
            "Saved snapshot ({} entries >= 1 MB): {}",
            format_count(count as u64),
            snap_path.display()
        );
    }

    if let Some(diff_path) = &args.diff {
        let baseline = load_snapshot(diff_path)?;
        let report = diff_snapshot_against_tree(&baseline, &tree, 1024 * 1024);
        println!(
            "\nSnapshot Diff vs {}: net {}",
            diff_path.display(),
            format_signed_bytes(report.net_delta_allocated)
        );
        for item in report.items.iter().take(args.top) {
            println!(
                "  [{:<7}] {:>11}  {}",
                item.kind.label(),
                format_signed_bytes(item.delta_allocated),
                item.path
            );
        }
    }

    if args.duplicates {
        let min_bytes = parse_size_filter(&args.min_size).unwrap_or(1024 * 1024);
        println!(
            "\nRunning BLAKE3 duplicate scan (min size >= {})...",
            format_bytes(min_bytes)
        );
        let dp = Arc::new(DuplicateProgress::new());
        let dup = find_duplicates(&tree, min_bytes, dp);
        println!(
            "Found {} duplicate groups ({} redundant files, {} wasted{}) in {:.2} s",
            format_count(dup.groups.len() as u64),
            format_count(dup.total_duplicate_files),
            format_bytes(dup.total_wasted_bytes),
            if dup.hardlinks_skipped > 0 {
                format!(
                    ", {} hardlinks excluded",
                    format_count(dup.hardlinks_skipped)
                )
            } else {
                String::new()
            },
            dup.elapsed_ms as f64 / 1000.0
        );
        for g in dup.groups.iter().take(10) {
            println!(
                "  Wasted {:>10} ({} copies x {})  blake3:{}...",
                format_bytes(g.wasted_bytes),
                g.node_indices.len(),
                format_bytes(g.file_size),
                &g.blake3_hex[..12.min(g.blake3_hex.len())]
            );
            for &idx in &g.node_indices {
                println!("      - {}", tree.full_path_string(idx));
            }
        }
    }

    Ok(())
}

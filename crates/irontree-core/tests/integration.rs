use irontree_core::duplicates::{DuplicateProgress, find_duplicates};
use irontree_core::export::{
    DiffKind, diff_snapshot_against_tree, export_csv, export_json_summary, load_snapshot,
    save_snapshot,
};
use irontree_core::format::parse_size_filter;
use irontree_core::model::{Node, ScanProgress, SizeMode};
use irontree_core::search::{SearchQuery, SearchSort, search_tree};
use irontree_core::tree_builder::rebuild_with_replaced_subtree;
use irontree_core::{ScanOptions, scan_multiple_paths, scan_path_with_options};
use std::fs;
use std::path::PathBuf;
use std::sync::Arc;

fn make_temp_dir(name: &str) -> PathBuf {
    let mut dir = std::env::temp_dir();
    dir.push(format!("irontree_test_{}_{}", name, std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

#[test]
fn test_node_is_cache_line_sized() {
    assert_eq!(std::mem::size_of::<Node>(), 64);
}

#[test]
fn test_size_filter_parsing() {
    assert_eq!(parse_size_filter("512"), Some(512));
    assert_eq!(parse_size_filter("1KB"), Some(1024));
    assert_eq!(parse_size_filter("10mb"), Some(10 * 1024 * 1024));
    assert_eq!(
        parse_size_filter("1.5GB"),
        Some((1.5 * 1024.0 * 1024.0 * 1024.0) as u64)
    );
    assert_eq!(parse_size_filter(""), None);
}

#[test]
fn test_end_to_end_scan_search_duplicates_export_and_diff() {
    let root = make_temp_dir("e2e");
    let sub_a = root.join("alpha");
    let sub_b = root.join("beta");
    let node_mods = root.join("node_modules");
    fs::create_dir_all(&sub_a).unwrap();
    fs::create_dir_all(&sub_b).unwrap();
    fs::create_dir_all(&node_mods).unwrap();

    // Two exact duplicate 64 KB files
    let dup_payload = vec![0x5Au8; 64 * 1024];
    fs::write(sub_a.join("video_copy_1.mp4"), &dup_payload).unwrap();
    fs::write(sub_b.join("video_copy_2.mp4"), &dup_payload).unwrap();

    // Same size (64 KB) but different content -> MUST NOT be flagged as duplicate
    let diff_payload = vec![0xA5u8; 64 * 1024];
    fs::write(sub_b.join("unique_same_size.mp4"), &diff_payload).unwrap();

    // Distinct text file
    fs::write(sub_a.join("notes.txt"), b"hello irontree").unwrap();

    let progress = Arc::new(ScanProgress::new());
    let mut tree = scan_path_with_options(
        &root,
        &ScanOptions {
            prefer_raw_mft: false,
            mft_for_subdirs: false,
        },
        progress,
    )
    .expect("scan succeeded");

    assert_eq!(tree.stats.total_files, 4);
    assert_eq!(tree.stats.total_dirs, 3);
    assert!(tree.stats.total_logical_bytes >= 3 * 64 * 1024 + 14);
    assert!(tree.stats.total_allocated_bytes >= 3 * 64 * 1024);

    // Wildcard filename search test
    let q = SearchQuery {
        text: "*.mp4".to_string(),
        files_only: true,
        max_results: 100,
        ..Default::default()
    };
    let (matches, total) = search_tree(&tree, &q, SearchSort::AllocatedDesc, SizeMode::Allocated);
    assert_eq!(total, 3);
    assert_eq!(matches.len(), 3);

    // Full-path search test (matching parent folder `alpha`)
    let q_path = SearchQuery {
        text: "alpha".to_string(),
        match_full_path: true,
        files_only: true,
        max_results: 100,
        ..Default::default()
    };
    let (path_matches, path_total) =
        search_tree(&tree, &q_path, SearchSort::NameAsc, SizeMode::Allocated);
    assert_eq!(path_total, 2);
    assert_eq!(path_matches.len(), 2);

    // BLAKE3 Duplicate test
    let dp = Arc::new(DuplicateProgress::new());
    let dup_rep = find_duplicates(&tree, 1024, dp);
    assert_eq!(dup_rep.groups.len(), 1);
    assert_eq!(dup_rep.groups[0].node_indices.len(), 2);
    assert_eq!(dup_rep.total_duplicate_files, 1);
    assert_eq!(dup_rep.total_wasted_bytes, 64 * 1024);

    // Export CSV & JSON & Snapshot
    let csv_path = root.join("_out.csv");
    let json_path = root.join("_out.json");
    let snap_path = root.join("_base.irontree.json");

    let csv_rows = export_csv(&tree, &csv_path).expect("export csv");
    assert!(csv_rows >= 7);
    export_json_summary(&tree, &json_path, 10).expect("export json");
    save_snapshot(&tree, &snap_path, 1).expect("save snapshot");

    // In-memory delete propagation test
    let before_files = tree.stats.total_files;
    let first_mp4 = matches[0];
    tree.mark_deleted(first_mp4);
    assert_eq!(tree.stats.total_files, before_files - 1);

    // Mutate disk & test Snapshot Diff
    let big_new = vec![0x33u8; 256 * 1024];
    fs::write(sub_a.join("brand_new.bin"), &big_new).unwrap();
    let _ = fs::remove_file(sub_b.join("unique_same_size.mp4"));

    let baseline = load_snapshot(&snap_path).expect("load snapshot");
    let tree2 = scan_path_with_options(
        &root,
        &ScanOptions {
            prefer_raw_mft: false,
            mft_for_subdirs: false,
        },
        Arc::new(ScanProgress::new()),
    )
    .expect("second scan");

    let diff = diff_snapshot_against_tree(&baseline, &tree2, 1024);
    assert!(
        diff.items
            .iter()
            .any(|i| i.kind == DiffKind::Added && i.path.ends_with("brand_new.bin")),
        "Expected brand_new.bin to appear as Added in diff"
    );
    assert!(
        diff.items
            .iter()
            .any(|i| i.kind == DiffKind::Removed && i.path.ends_with("unique_same_size.mp4")),
        "Expected unique_same_size.mp4 to appear as Removed in diff"
    );

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn test_duplicate_finder_excludes_physical_hardlinks() {
    let root = make_temp_dir("hardlink_dup_guard");
    let orig = root.join("original.bin");
    let link = root.join("hardlink_alias.bin");

    let payload = vec![0x77u8; 32 * 1024];
    fs::write(&orig, &payload).unwrap();

    // Create a real OS hardlink pointing to the exact same physical inode/FileIndex
    if fs::hard_link(&orig, &link).is_ok() {
        let tree = scan_path_with_options(
            &root,
            &ScanOptions {
                prefer_raw_mft: false,
                mft_for_subdirs: false,
            },
            Arc::new(ScanProgress::new()),
        )
        .expect("scan succeeded");

        let dp = Arc::new(DuplicateProgress::new());
        let dup_rep = find_duplicates(&tree, 1024, dp);
        assert!(
            dup_rep.groups.is_empty(),
            "Two hardlinks to the same physical file must NOT be reported as duplicates"
        );
        #[cfg(windows)]
        {
            assert!(
                tree.stats.hardlink_deduped_count >= 1,
                "Expected NtQueryDirectoryFile scanner to deduplicate physical hardlink at scan time"
            );
            assert!(
                dup_rep.hardlinks_skipped >= 1,
                "Expected hardlink guard to skip identical FileIndex"
            );
        }
    }

    #[cfg(windows)]
    {
        if irontree_core::drives::ntfs_drive_letter_for_path(&root).is_some() {
            let mft_id =
                irontree_core::ntfs::resolve_ntfs_mft_id(&root).expect("resolve NTFS MFT ID");
            assert!(mft_id > 5, "Subdirectory MFT ID should be > 5");
        }
    }

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn test_multi_path_scan_and_live_subtree_rescan() {
    let dir_a = make_temp_dir("multi_a");
    let dir_b = make_temp_dir("multi_b");
    let sub_a = dir_a.join("sub");
    fs::create_dir_all(&sub_a).unwrap();

    fs::write(sub_a.join("alpha.bin"), vec![1u8; 16 * 1024]).unwrap();
    fs::write(dir_b.join("beta.bin"), vec![2u8; 32 * 1024]).unwrap();

    let opts = ScanOptions {
        prefer_raw_mft: false,
        mft_for_subdirs: false,
    };

    // 1. Combined multi-root scan
    let combined = scan_multiple_paths(
        &[dir_a.clone(), dir_b.clone()],
        "All Test Drives",
        &opts,
        Arc::new(ScanProgress::new()),
    )
    .expect("multi-path scan");

    assert!(combined.is_multi_root());
    assert_eq!(combined.stats.total_files, 2);
    assert!(combined.stats.total_logical_bytes >= 48 * 1024);

    // Locate `sub` node inside combined tree and verify full path resolution across virtual root!
    let sub_idx = combined
        .nodes
        .iter()
        .enumerate()
        .find(|(i, n)| n.flags.is_dir() && combined.node_name(*i as u32) == "sub")
        .map(|(i, _)| i as u32)
        .expect("find sub dir");
    assert_eq!(combined.full_path(sub_idx), sub_a);

    // 2. Mutate ONLY `sub_a` on disk & run live Rescan Folder subtree replacement
    fs::write(sub_a.join("extra_big.bin"), vec![3u8; 64 * 1024]).unwrap();
    let fresh = scan_path_with_options(&sub_a, &opts, Arc::new(ScanProgress::new()))
        .expect("fresh subtree scan");

    let (rebuilt, new_sub_idx) =
        rebuild_with_replaced_subtree(&combined, sub_idx, &fresh, &ScanProgress::new());

    assert_eq!(rebuilt.stats.total_files, 3);
    assert!(rebuilt.stats.total_logical_bytes >= (16 + 32 + 64) * 1024);
    assert_eq!(rebuilt.full_path(new_sub_idx), sub_a);

    let _ = fs::remove_dir_all(&dir_a);
    let _ = fs::remove_dir_all(&dir_b);
}

#[test]
fn test_short_1_to_3_char_names_not_dropped_by_nt_dir_buffer() {
    // Regression test: NtQueryDirectoryFile FILE_ID_FULL_DIR_INFORMATION ends at offset 80 + name_bytes,
    // which is < size_of (88) for 1..=3 UTF-16 char filenames (e.g. `z`, `en`, `x64`, `bin`, `src`).
    let root = make_temp_dir("short_names");
    let z_dir = root.join("z");
    fs::create_dir_all(&z_dir).unwrap();
    fs::write(z_dir.join("a"), b"1").unwrap();
    fs::write(root.join("zz"), b"22").unwrap();
    fs::write(root.join("zzz"), b"333").unwrap();

    let tree = scan_path_with_options(
        &root,
        &ScanOptions {
            prefer_raw_mft: false,
            mft_for_subdirs: false,
        },
        Arc::new(ScanProgress::new()),
    )
    .expect("short-name scan succeeded");

    assert_eq!(
        tree.stats.total_dirs, 1,
        "short 1-char subdir `z` must be scanned"
    );
    assert_eq!(
        tree.stats.total_files, 3,
        "all 1/2/3-char files must be scanned"
    );
    let _ = fs::remove_dir_all(&root);
}

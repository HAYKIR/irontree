use crate::model::{InsightCategory, InsightItem, InsightsReport, NO_NODE, NodeFlags, ScanTree};
use std::cmp::Reverse;
use std::collections::BinaryHeap;

const MIN_BLOAT_BYTES: u64 = 10 * 1024 * 1024; // 10 MB threshold for dev/cache directories
const MIN_LOG_DUMP_BYTES: u64 = 50 * 1024 * 1024; // 50 MB threshold for giant .log/.dmp/.tmp files
const MIN_VDISK_BYTES: u64 = 200 * 1024 * 1024; // 200 MB threshold for WSL/Docker/VM virtual disks
const MAX_ITEMS_PER_CATEGORY: usize = 120;

/// Computes actionable cleanup insights, largest files, and notable ADS entries directly
/// from the in-memory arena in a single fast pass.
pub fn compute_insights(tree: &ScanTree, bfs_order: &[u32]) -> InsightsReport {
    let mut report = InsightsReport::default();

    let mut matched_bloat_ancestor = vec![false; tree.nodes.len()];
    let mut largest_heap: BinaryHeap<Reverse<(u64, u32)>> =
        BinaryHeap::with_capacity(MAX_ITEMS_PER_CATEGORY + 1);
    let mut ads_items: Vec<InsightItem> = Vec::new();

    for &idx in bfs_order {
        if idx == tree.root_index {
            continue;
        }
        let node = &tree.nodes[idx as usize];
        if node.flags.is_deleted() {
            continue;
        }
        let name = tree.node_name(idx);

        // Propagate matched bloat ancestor flag so nested node_modules aren't double-counted
        if node.parent != NO_NODE && matched_bloat_ancestor[node.parent as usize] {
            matched_bloat_ancestor[idx as usize] = true;
        }

        if node.flags.is_dir() {
            if !matched_bloat_ancestor[idx as usize] && node.allocated_size >= MIN_BLOAT_BYTES {
                if let Some(tag) = classify_dev_bloat_dir(name, idx, tree) {
                    matched_bloat_ancestor[idx as usize] = true;
                    report.dev_bloat_total_bytes = report
                        .dev_bloat_total_bytes
                        .saturating_add(node.allocated_size);
                    report.dev_bloat.push(InsightItem {
                        node_idx: idx,
                        category: InsightCategory::DevBloat,
                        tag: tag.to_string(),
                        allocated_size: node.allocated_size,
                        logical_size: node.logical_size,
                        file_count: node.file_count,
                    });
                } else if let Some(tag) = classify_cache_dir(name, idx, tree) {
                    matched_bloat_ancestor[idx as usize] = true;
                    report.cache_total_bytes =
                        report.cache_total_bytes.saturating_add(node.allocated_size);
                    report.cache_and_temp.push(InsightItem {
                        node_idx: idx,
                        category: InsightCategory::CacheAndTemp,
                        tag: tag.to_string(),
                        allocated_size: node.allocated_size,
                        logical_size: node.logical_size,
                        file_count: node.file_count,
                    });
                }
            }
        } else {
            // Top-K largest real files (ignore deduped hardlink duplicates)
            if node.allocated_size > 0 && !node.flags.is_hardlink_deduped() {
                if largest_heap.len() < MAX_ITEMS_PER_CATEGORY {
                    largest_heap.push(Reverse((node.allocated_size, idx)));
                } else if let Some(&Reverse((min_sz, _))) = largest_heap.peek()
                    && node.allocated_size > min_sz
                {
                    largest_heap.pop();
                    largest_heap.push(Reverse((node.allocated_size, idx)));
                }

                // Detect large WSL/Docker/VM virtual disks and giant logs/crash dumps
                if !matched_bloat_ancestor[idx as usize] {
                    let ext = tree.node_ext(idx);
                    if node.allocated_size >= MIN_VDISK_BYTES
                        && matches!(ext, "vhdx" | "vhd" | "vmdk" | "vdi")
                    {
                        report.dev_bloat_total_bytes = report
                            .dev_bloat_total_bytes
                            .saturating_add(node.allocated_size);
                        report.dev_bloat.push(InsightItem {
                            node_idx: idx,
                            category: InsightCategory::DevBloat,
                            tag: "Virtual Disk (WSL/Docker/VM)".to_string(),
                            allocated_size: node.allocated_size,
                            logical_size: node.logical_size,
                            file_count: 1,
                        });
                    } else if node.allocated_size >= MIN_LOG_DUMP_BYTES
                        && matches!(ext, "log" | "dmp" | "tmp" | "bak" | "etl")
                    {
                        let tag = match ext {
                            "dmp" => "Crash Dump File",
                            "log" | "etl" => "Large Log / Trace",
                            _ => "Large Temp / Backup",
                        };
                        report.cache_total_bytes =
                            report.cache_total_bytes.saturating_add(node.allocated_size);
                        report.cache_and_temp.push(InsightItem {
                            node_idx: idx,
                            category: InsightCategory::CacheAndTemp,
                            tag: tag.to_string(),
                            allocated_size: node.allocated_size,
                            logical_size: node.logical_size,
                            file_count: 1,
                        });
                    }
                }
            }

            // Notable Alternate Data Streams (ADS)
            if node.flags.contains(NodeFlags::HAS_ADS) && node.ads_count > 0 {
                ads_items.push(InsightItem {
                    node_idx: idx,
                    category: InsightCategory::AlternateDataStream,
                    tag: format!("{} ADS", node.ads_count),
                    allocated_size: node.allocated_size,
                    logical_size: node.logical_size,
                    file_count: 1,
                });
            }
        }
    }

    report
        .dev_bloat
        .sort_unstable_by_key(|a| std::cmp::Reverse(a.allocated_size));
    report.dev_bloat.truncate(MAX_ITEMS_PER_CATEGORY);

    report
        .cache_and_temp
        .sort_unstable_by_key(|a| std::cmp::Reverse(a.allocated_size));
    report.cache_and_temp.truncate(MAX_ITEMS_PER_CATEGORY);

    let mut largest: Vec<InsightItem> = largest_heap
        .into_iter()
        .map(|Reverse((alloc, idx))| {
            let n = &tree.nodes[idx as usize];
            let ext = tree.node_ext(idx);
            let tag = if ext.is_empty() {
                "File".to_string()
            } else {
                format!(".{}", ext.to_ascii_uppercase())
            };
            InsightItem {
                node_idx: idx,
                category: InsightCategory::LargestFile,
                tag,
                allocated_size: alloc,
                logical_size: n.logical_size,
                file_count: 1,
            }
        })
        .collect();
    largest.sort_unstable_by_key(|a| std::cmp::Reverse(a.allocated_size));
    report.largest_files = largest;

    ads_items.sort_unstable_by_key(|a| std::cmp::Reverse(a.allocated_size));
    ads_items.truncate(50);
    report.top_ads_files = ads_items;

    report
}

fn parent_name(tree: &ScanTree, idx: u32) -> &str {
    let p = tree.nodes[idx as usize].parent;
    if p != NO_NODE { tree.node_name(p) } else { "" }
}

fn classify_dev_bloat_dir(name: &str, idx: u32, tree: &ScanTree) -> Option<&'static str> {
    if name.eq_ignore_ascii_case("node_modules") {
        return Some("Node.js Dependencies");
    }
    if name.eq_ignore_ascii_case(".venv")
        || name.eq_ignore_ascii_case("venv")
        || name.eq_ignore_ascii_case("__pycache__")
    {
        return Some("Python Environment");
    }
    if name.eq_ignore_ascii_case(".gradle") {
        return Some("Gradle Cache");
    }
    if name.eq_ignore_ascii_case(".m2") {
        return Some("Maven Cache");
    }
    if name.eq_ignore_ascii_case(".next")
        || name.eq_ignore_ascii_case(".nuxt")
        || name.eq_ignore_ascii_case(".dart_tool")
    {
        return Some("Build Output");
    }
    if name.eq_ignore_ascii_case(".pnpm-store")
        || name.eq_ignore_ascii_case("npm-cache")
        || name.eq_ignore_ascii_case(".npm")
        || name.eq_ignore_ascii_case(".yarn")
    {
        return Some("JS Package Cache");
    }
    if name.eq_ignore_ascii_case(".nuget") {
        return Some("NuGet Cache");
    }
    if name.eq_ignore_ascii_case(".cargo") {
        return Some("Cargo Registry");
    }
    if name.eq_ignore_ascii_case("Pods") {
        return Some("CocoaPods Dependencies");
    }
    if name.eq_ignore_ascii_case("avd") && parent_name(tree, idx).eq_ignore_ascii_case(".android") {
        return Some("Android Emulator AVD");
    }
    if name.eq_ignore_ascii_case("pip") && parent_name(tree, idx).eq_ignore_ascii_case("Cache") {
        return Some("Python pip Cache");
    }
    if name.eq_ignore_ascii_case("target") {
        let parent = tree.nodes[idx as usize].parent;
        if parent != NO_NODE {
            for &sib in tree.children_of(parent) {
                let sname = tree.node_name(sib);
                if sname.eq_ignore_ascii_case("Cargo.toml") || sname.eq_ignore_ascii_case("pom.xml")
                {
                    return Some("Rust / Maven Build Target");
                }
            }
        }
    }
    if name.eq_ignore_ascii_case("DerivedData") {
        return Some("Xcode DerivedData");
    }
    None
}

fn classify_cache_dir(name: &str, idx: u32, tree: &ScanTree) -> Option<&'static str> {
    if name.eq_ignore_ascii_case("Temp") || name.eq_ignore_ascii_case("tmp") {
        return Some("Temp Folder");
    }
    if name.eq_ignore_ascii_case("CrashDumps") {
        return Some("Crash Dumps");
    }
    if name.eq_ignore_ascii_case("ShaderCache")
        || name.eq_ignore_ascii_case("DXCache")
        || name.eq_ignore_ascii_case("GLCache")
        || name.eq_ignore_ascii_case("D3DSCache")
        || name.eq_ignore_ascii_case("GPUCache")
        || name.eq_ignore_ascii_case("NV_Cache")
        || name.eq_ignore_ascii_case("GrShaderCache")
        || name.eq_ignore_ascii_case("DawnCache")
    {
        return Some("GPU Shader Cache");
    }
    if name.eq_ignore_ascii_case("Code Cache") || name.eq_ignore_ascii_case("Cache_Data") {
        return Some("Browser / App Cache");
    }
    if name.eq_ignore_ascii_case("Download")
        && parent_name(tree, idx).eq_ignore_ascii_case("SoftwareDistribution")
    {
        return Some("Windows Update Cache");
    }
    if (name.eq_ignore_ascii_case("downloading") || name.eq_ignore_ascii_case("shadercache"))
        && parent_name(tree, idx).eq_ignore_ascii_case("steamapps")
    {
        return Some("Steam Download / Shader Cache");
    }
    if name.eq_ignore_ascii_case("$Recycle.Bin") {
        return Some("Recycle Bin");
    }
    if name.eq_ignore_ascii_case("Windows.old") {
        return Some("Previous Windows Install");
    }
    None
}

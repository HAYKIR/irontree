use crate::format::parse_size_filter;
use crate::model::{NodeFlags, ScanTree, SizeMode};
use rayon::prelude::*;
use std::cmp::Ordering;
use std::sync::atomic::{AtomicBool, Ordering as AtomicOrdering};

#[derive(Clone, Debug, Default)]
pub struct SearchQuery {
    pub text: String,
    pub extension_filter: String,
    pub min_size_text: String,
    pub match_full_path: bool,
    pub files_only: bool,
    pub dirs_only: bool,
    pub only_compressed: bool,
    pub only_sparse: bool,
    pub only_hardlinks: bool,
    pub only_ads: bool,
    pub only_cloud: bool,
    pub max_results: usize,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum SearchSort {
    AllocatedDesc,
    LogicalDesc,
    NameAsc,
    ModifiedDesc,
}

/// Instant parallel search across the entire in-memory `ScanTree`.
pub fn search_tree(
    tree: &ScanTree,
    query: &SearchQuery,
    sort: SearchSort,
    size_mode: SizeMode,
) -> (Vec<u32>, usize) {
    let never_cancel = AtomicBool::new(false);
    search_tree_cancellable(tree, query, sort, size_mode, &never_cancel)
}

/// Parallel search that supports instant cooperative cancellation for responsive async GUI typing.
pub fn search_tree_cancellable(
    tree: &ScanTree,
    query: &SearchQuery,
    sort: SearchSort,
    _size_mode: SizeMode,
    cancel: &AtomicBool,
) -> (Vec<u32>, usize) {
    let needle = query.text.trim().to_ascii_lowercase();
    let is_glob = needle.contains('*') || needle.contains('?');
    let ext_filter = query
        .extension_filter
        .trim()
        .trim_start_matches('.')
        .to_ascii_lowercase();
    let min_bytes = parse_size_filter(&query.min_size_text).unwrap_or(0);

    // Pre-split pattern chars once outside the parallel loop for glob matching
    let pattern_chars: Vec<char> = if is_glob {
        needle.chars().collect()
    } else {
        Vec::new()
    };

    let mut matches: Vec<u32> = (0..tree.nodes.len() as u32)
        .into_par_iter()
        .filter(|&idx| {
            // Cheap periodic cancellation check without hammering cache lines
            if (idx & 0x3FF) == 0 && cancel.load(AtomicOrdering::Relaxed) {
                return false;
            }
            if idx == tree.root_index {
                return false;
            }
            let node = &tree.nodes[idx as usize];
            if node.flags.is_deleted() {
                return false;
            }
            if query.files_only && node.flags.is_dir() {
                return false;
            }
            if query.dirs_only && !node.flags.is_dir() {
                return false;
            }
            if min_bytes > 0 && node.allocated_size < min_bytes && node.logical_size < min_bytes {
                return false;
            }
            if query.only_compressed && !node.flags.contains(NodeFlags::IS_COMPRESSED) {
                return false;
            }
            if query.only_sparse && !node.flags.contains(NodeFlags::IS_SPARSE) {
                return false;
            }
            if query.only_hardlinks && node.hardlink_count <= 1 {
                return false;
            }
            if query.only_ads && !node.flags.contains(NodeFlags::HAS_ADS) {
                return false;
            }
            if query.only_cloud && !node.flags.contains(NodeFlags::IS_CLOUD_ONLY) {
                return false;
            }
            if !ext_filter.is_empty() {
                if node.flags.is_dir() {
                    return false;
                }
                let ext = tree.node_ext(idx);
                if ext != ext_filter {
                    return false;
                }
            }
            if !needle.is_empty() {
                if query.match_full_path {
                    let path_lower = tree.full_path_string(idx).to_ascii_lowercase();
                    if is_glob {
                        if !glob_match_chars(&pattern_chars, &path_lower) {
                            return false;
                        }
                    } else if !path_lower.contains(&needle) {
                        return false;
                    }
                } else {
                    let name = tree.node_name(idx);
                    if is_glob {
                        let name_lower = name.to_ascii_lowercase();
                        if !glob_match_chars(&pattern_chars, &name_lower) {
                            return false;
                        }
                    } else if !contains_ascii_case_insensitive(name, &needle) {
                        return false;
                    }
                }
            }
            true
        })
        .collect();

    if cancel.load(AtomicOrdering::Relaxed) {
        return (Vec::new(), 0);
    }

    let total_matched = matches.len();

    match sort {
        SearchSort::AllocatedDesc => {
            matches.par_sort_unstable_by(|&a, &b| {
                let na = &tree.nodes[a as usize];
                let nb = &tree.nodes[b as usize];
                nb.allocated_size
                    .cmp(&na.allocated_size)
                    .then_with(|| nb.logical_size.cmp(&na.logical_size))
            });
        }
        SearchSort::LogicalDesc => {
            matches.par_sort_unstable_by(|&a, &b| {
                let na = &tree.nodes[a as usize];
                let nb = &tree.nodes[b as usize];
                nb.logical_size
                    .cmp(&na.logical_size)
                    .then_with(|| nb.allocated_size.cmp(&na.allocated_size))
            });
        }
        SearchSort::NameAsc => {
            matches.par_sort_unstable_by(|&a, &b| {
                cmp_ascii_case_insensitive(tree.node_name(a), tree.node_name(b))
            });
        }
        SearchSort::ModifiedDesc => {
            matches.par_sort_unstable_by(|&a, &b| {
                tree.nodes[b as usize]
                    .modified_unix
                    .cmp(&tree.nodes[a as usize].modified_unix)
            });
        }
    }

    if query.max_results > 0 && matches.len() > query.max_results {
        matches.truncate(query.max_results);
    }

    (matches, total_matched)
}

/// Zero-allocation ASCII case-insensitive substring check (`needle_lower` must already be lowercase).
/// Falls back to full Unicode lowercase only when `needle_lower` contains non-ASCII characters.
#[inline]
fn contains_ascii_case_insensitive(haystack: &str, needle_lower: &str) -> bool {
    if !needle_lower.is_ascii() {
        return haystack.to_lowercase().contains(needle_lower);
    }
    let h = haystack.as_bytes();
    let n = needle_lower.as_bytes();
    if n.is_empty() {
        return true;
    }
    if n.len() > h.len() {
        return false;
    }
    let first = n[0];
    let limit = h.len() - n.len();
    for i in 0..=limit {
        if h[i].to_ascii_lowercase() == first {
            let mut matched = true;
            for j in 1..n.len() {
                if h[i + j].to_ascii_lowercase() != n[j] {
                    matched = false;
                    break;
                }
            }
            if matched {
                return true;
            }
        }
    }
    false
}

/// Zero-allocation ASCII case-insensitive lexicographical comparison.
#[inline]
pub fn cmp_ascii_case_insensitive(a: &str, b: &str) -> Ordering {
    for (&ba, &bb) in a.as_bytes().iter().zip(b.as_bytes().iter()) {
        let ca = ba.to_ascii_lowercase();
        let cb = bb.to_ascii_lowercase();
        if ca != cb {
            return ca.cmp(&cb);
        }
    }
    a.len().cmp(&b.len())
}

/// Fast iterative glob matcher supporting `*` and `?`.
pub fn glob_match(pattern: &str, text: &str) -> bool {
    let p: Vec<char> = pattern.chars().collect();
    glob_match_chars(&p, text)
}

fn glob_match_chars(p: &[char], text: &str) -> bool {
    let t: Vec<char> = text.chars().collect();
    let (mut pi, mut ti) = (0usize, 0usize);
    let mut star_pi: Option<usize> = None;
    let mut star_ti = 0usize;

    while ti < t.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == t[ti]) {
            pi += 1;
            ti += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star_pi = Some(pi);
            star_ti = ti;
            pi += 1;
        } else if let Some(sp) = star_pi {
            pi = sp + 1;
            star_ti += 1;
            ti = star_ti;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}

#[cfg(test)]
mod tests {
    use super::{cmp_ascii_case_insensitive, contains_ascii_case_insensitive, glob_match};
    use std::cmp::Ordering;

    #[test]
    fn test_glob_match() {
        assert!(glob_match("*.mp4", "vacation.mp4"));
        assert!(!glob_match("*.mp4", "vacation.mkv"));
        assert!(glob_match("*cache*", "shader_cache_01.bin"));
        assert!(glob_match("log_??.txt", "log_42.txt"));
        assert!(!glob_match("log_??.txt", "log_420.txt"));
    }

    #[test]
    fn test_zero_alloc_search_helpers() {
        assert!(contains_ascii_case_insensitive("Program Files", "gram"));
        assert!(!contains_ascii_case_insensitive("Program Files", "xyz"));
        assert_eq!(
            cmp_ascii_case_insensitive("alpha.txt", "Beta.txt"),
            Ordering::Less
        );
        assert_eq!(
            cmp_ascii_case_insensitive("README.md", "readme.md"),
            Ordering::Equal
        );
    }
}

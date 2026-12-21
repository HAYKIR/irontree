use crate::i18n::Lang;
use irontree_core::model::SizeMode;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::PathBuf;

const MAX_RECENT_PATHS: usize = 8;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct AppSettings {
    pub lang: Lang,
    pub dark_mode: bool,
    pub size_mode: SizeMode,
    pub show_treemap: bool,
    pub show_treemap_headers: bool,
    pub treemap_height: f32,
    pub show_file_types_panel: bool,
    pub file_types_width: f32,
    pub tree_name_col_width: f32,
    pub group_loose_files: bool,
    pub pct_of_drive: bool,
    pub mft_for_subdirs: bool,
    pub dup_min_size: String,
    pub diff_min_delta: String,
    pub recent_paths: Vec<PathBuf>,
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            lang: Lang::detect_system(),
            dark_mode: true,
            size_mode: SizeMode::Allocated,
            show_treemap: true,
            show_treemap_headers: true,
            treemap_height: 300.0,
            show_file_types_panel: true,
            file_types_width: 390.0,
            tree_name_col_width: 300.0,
            group_loose_files: true,
            pct_of_drive: false,
            mft_for_subdirs: false,
            dup_min_size: "1MB".to_string(),
            diff_min_delta: "1MB".to_string(),
            recent_paths: Vec::new(),
        }
    }
}

impl AppSettings {
    pub fn config_path() -> Option<PathBuf> {
        #[cfg(windows)]
        {
            std::env::var_os("APPDATA").map(|dir| {
                let mut p = PathBuf::from(dir);
                p.push("IronTree");
                p.push("settings.json");
                p
            })
        }
        #[cfg(not(windows))]
        {
            std::env::var_os("XDG_CONFIG_HOME")
                .map(PathBuf::from)
                .or_else(|| {
                    std::env::var_os("HOME").map(|h| {
                        let mut p = PathBuf::from(h);
                        p.push(".config");
                        p
                    })
                })
                .map(|mut p| {
                    p.push("irontree");
                    p.push("settings.json");
                    p
                })
        }
    }

    pub fn load() -> Self {
        let Some(path) = Self::config_path() else {
            return Self::default();
        };
        let Ok(raw) = fs::read_to_string(&path) else {
            return Self::default();
        };
        serde_json::from_str(&raw).unwrap_or_default()
    }

    pub fn save(&self) {
        let Some(path) = Self::config_path() else {
            return;
        };
        if let Some(parent) = path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        if let Ok(json) = serde_json::to_string_pretty(self) {
            let _ = fs::write(&path, json);
        }
    }

    pub fn record_recent(&mut self, path: &PathBuf) {
        self.recent_paths.retain(|p| p != path);
        self.recent_paths.insert(0, path.clone());
        self.recent_paths.truncate(MAX_RECENT_PATHS);
        self.save();
    }
}

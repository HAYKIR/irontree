use irontree_core::duplicates::DuplicateStage;
use irontree_core::model::ScanPhase;
use serde::{Deserialize, Serialize};

#[derive(Copy, Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Lang {
    En,
    Tr,
}

impl Lang {
    /// Detects default language from system locale (`tr*` -> Turkish, otherwise English).
    pub fn detect_system() -> Self {
        #[cfg(windows)]
        {
            if let Ok(lang) = std::env::var("LANG")
                && lang.to_ascii_lowercase().starts_with("tr")
            {
                return Self::Tr;
            }
        }
        #[cfg(not(windows))]
        {
            for var in ["LC_ALL", "LC_MESSAGES", "LANG"] {
                if let Ok(v) = std::env::var(var)
                    && v.to_ascii_lowercase().starts_with("tr")
                {
                    return Self::Tr;
                }
            }
        }
        Self::En
    }

    pub fn code(self) -> &'static str {
        match self {
            Self::En => "EN",
            Self::Tr => "TR",
        }
    }

    pub fn toggle(self) -> Self {
        match self {
            Self::En => Self::Tr,
            Self::Tr => Self::En,
        }
    }

    #[inline]
    pub fn t(self, en: &'static str, tr: &'static str) -> &'static str {
        match self {
            Self::En => en,
            Self::Tr => tr,
        }
    }

    pub fn scan_phase(self, phase: ScanPhase) -> &'static str {
        match (self, phase) {
            (Self::En, ScanPhase::Initializing) => "Initializing volume...",
            (Self::Tr, ScanPhase::Initializing) => "Disk bölümü hazırlanıyor...",
            (Self::En, ScanPhase::ReadingMft) => "Reading NTFS Master File Table ($MFT)...",
            (Self::Tr, ScanPhase::ReadingMft) => "Ham NTFS Ana Dosya Tablosu ($MFT) okunuyor...",
            (Self::En, ScanPhase::WalkingFilesystem) => "Scanning directories in parallel...",
            (Self::Tr, ScanPhase::WalkingFilesystem) => "Klasörler paralel taranıyor...",
            (Self::En, ScanPhase::BuildingTree) => "Assembling & aggregating directory tree...",
            (Self::Tr, ScanPhase::BuildingTree) => "Klasör ağacı birleştiriliyor...",
            (Self::En, ScanPhase::AnalyzingInsights) => "Computing extension & cleanup insights...",
            (Self::Tr, ScanPhase::AnalyzingInsights) => {
                "Uzantı ve temizlik analizleri hesaplanıyor..."
            }
            (Self::En, ScanPhase::Complete) => "Scan complete",
            (Self::Tr, ScanPhase::Complete) => "Tarama tamamlandı",
        }
    }

    pub fn dup_stage(self, stage: DuplicateStage) -> &'static str {
        match (self, stage) {
            (Self::En, DuplicateStage::GroupingBySize) => "Stage 1/3: Grouping by exact size...",
            (Self::Tr, DuplicateStage::GroupingBySize) => "Aşama 1/3: Boyuta göre gruplanıyor...",
            (Self::En, DuplicateStage::PartialHash) => "Stage 2/3: Quick 4KB head+tail BLAKE3...",
            (Self::Tr, DuplicateStage::PartialHash) => "Aşama 2/3: Hızlı 4KB baş+son BLAKE3...",
            (Self::En, DuplicateStage::FullHash) => "Stage 3/3: Full SIMD BLAKE3 verification...",
            (Self::Tr, DuplicateStage::FullHash) => "Aşama 3/3: Tam SIMD BLAKE3 doğrulama...",
            (Self::En, DuplicateStage::Done) => "Done",
            (Self::Tr, DuplicateStage::Done) => "Tamamlandı",
        }
    }
}

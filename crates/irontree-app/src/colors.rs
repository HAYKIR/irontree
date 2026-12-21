use crate::i18n::Lang;
use egui::Color32;

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum FileCategory {
    Video,
    Audio,
    Image,
    Archive,
    Executable,
    Code,
    Document,
    DataAndLog,
    Other,
}

impl FileCategory {
    pub fn label(self) -> &'static str {
        match self {
            Self::Video => "Video",
            Self::Audio => "Audio",
            Self::Image => "Image",
            Self::Archive => "Archive/VM",
            Self::Executable => "App/Sys",
            Self::Code => "Code/Build",
            Self::Document => "Docs",
            Self::DataAndLog => "Game/Data",
            Self::Other => "Other",
        }
    }

    pub fn color(self) -> Color32 {
        match self {
            Self::Video => Color32::from_rgb(236, 58, 108), // Crimson Rose
            Self::Audio => Color32::from_rgb(238, 182, 26), // Burnished Gold
            Self::Image => Color32::from_rgb(22, 186, 152), // Vivid Teal
            Self::Archive => Color32::from_rgb(156, 86, 244), // Royal Violet
            Self::Executable => Color32::from_rgb(244, 146, 28), // Vivid Amber-Orange
            Self::Code => Color32::from_rgb(122, 202, 46),  // Fresh Lime
            Self::Document => Color32::from_rgb(44, 178, 224), // Bright Cyan
            Self::DataAndLog => Color32::from_rgb(234, 88, 66), // Vibrant Coral
            Self::Other => Color32::from_rgb(96, 128, 236), // Cobalt
        }
    }
}

/// High-contrast 16-color jewel palette (WizTree-grade chromatic separation — zero monochrome walls!).
const JEWEL_PALETTE: [Color32; 16] = [
    Color32::from_rgb(245, 148, 28), // Vivid Amber-Orange
    Color32::from_rgb(34, 196, 108), // Crisp Emerald Green
    Color32::from_rgb(56, 134, 242), // Rich Sapphire Blue
    Color32::from_rgb(234, 68, 156), // Electric Magenta
    Color32::from_rgb(158, 86, 244), // Royal Violet
    Color32::from_rgb(26, 196, 212), // Bright Turquoise
    Color32::from_rgb(238, 194, 28), // Luminous Gold
    Color32::from_rgb(236, 68, 88),  // Vivid Crimson
    Color32::from_rgb(134, 206, 40), // Fresh Lime Green
    Color32::from_rgb(246, 106, 46), // Deep Tangerine
    Color32::from_rgb(20, 184, 166), // Deep Teal
    Color32::from_rgb(198, 82, 228), // Vivid Orchid
    Color32::from_rgb(84, 114, 248), // Electric Indigo
    Color32::from_rgb(228, 102, 74), // Warm Coral
    Color32::from_rgb(54, 184, 240), // Sky Cyan
    Color32::from_rgb(218, 154, 52), // Ochre Gold
];

/// High-contrast deterministic extension color.
/// Common Windows & developer extensions get radically contrasting jewel hues (like WizTree:
/// `.dll` warm orange, `.exe` vivid emerald, `(no ext)` sapphire blue, `.msi` magenta,
/// `.zip/.rar` purple, `.lib/.pdb` lime, `.sys` turquoise, `.jar` crimson) so drives like
/// `C:\` and `D:\` never collapse into a monochrome blue wall!
pub fn color_for_ext(ext: &str) -> Color32 {
    let clean = ext.trim_start_matches('.').to_ascii_lowercase();
    match clean.as_str() {
        "dll" => Color32::from_rgb(245, 146, 28), // Warm Amber-Orange (WinSxS & System32 pop!)
        "exe" => Color32::from_rgb(34, 196, 108), // Crisp Emerald Green
        "" | "(no ext)" => Color32::from_rgb(56, 134, 242), // Rich Sapphire Blue
        "msi" | "msix" => Color32::from_rgb(234, 68, 156), // Electric Magenta
        "jar" | "class" => Color32::from_rgb(236, 68, 88), // Vivid Crimson
        "zip" | "7z" | "rar" => Color32::from_rgb(156, 86, 244), // Royal Violet
        "lib" | "obj" | "a" | "o" => Color32::from_rgb(134, 206, 40), // Fresh Lime
        "rlib" | "rmeta" => Color32::from_rgb(104, 198, 72), // Rust Build Green
        "pak" => Color32::from_rgb(244, 114, 34), // Vibrant Tangerine
        "vpk" => Color32::from_rgb(238, 174, 24), // Bright Gold
        "ucas" | "utoc" | "rpf" => Color32::from_rgb(228, 84, 68), // Coral Red
        "wad" => Color32::from_rgb(232, 74, 118), // Rose Crimson
        "vsix" | "nupkg" => Color32::from_rgb(238, 196, 30), // Luminous Yellow-Gold
        "onnx" | "safetensors" | "gguf" | "pt" | "pb" => Color32::from_rgb(212, 74, 224), // Vivid Orchid
        "bin" => Color32::from_rgb(44, 172, 238), // Vivid Sky Blue
        "dat" | "db" | "sqlite" => Color32::from_rgb(186, 118, 242), // Soft Amethyst
        "sys" => Color32::from_rgb(26, 196, 212), // Bright Turquoise
        "vhdx" | "vhd" | "vmdk" | "iso" | "wim" => Color32::from_rgb(168, 72, 242), // Deep Violet
        "png" | "jpg" | "jpeg" | "webp" | "gif" => Color32::from_rgb(22, 184, 156), // Emerald-Teal
        "xml" | "json" | "yaml" | "yml" | "toml" => Color32::from_rgb(52, 211, 153), // Fresh Mint
        "mp4" | "mkv" | "mov" | "avi" | "bk2" => Color32::from_rgb(240, 56, 110), // Hot Rose
        "mp3" | "flac" | "wav" | "ogg" => Color32::from_rgb(246, 186, 36), // Golden Amber
        "client" => Color32::from_rgb(92, 116, 248), // Electric Indigo
        "bank" | "bnk" => Color32::from_rgb(38, 192, 128), // Jade Green
        "assetbundle" | "bundle" => Color32::from_rgb(206, 88, 224), // Bright Orchid
        "pdb" | "so" | "dylib" => Color32::from_rgb(228, 134, 62), // Copper Orange
        "log" | "txt" | "md" | "csv" | "dmp" => Color32::from_rgb(218, 108, 82), // Warm Terracotta
        "js" | "ts" | "tsx" | "jsx" | "py" | "rs" => Color32::from_rgb(96, 168, 246), // Clean Azure
        other => {
            let mut h: u32 = 2166136261;
            for b in other.as_bytes() {
                h ^= *b as u32;
                h = h.wrapping_mul(16777619);
            }
            let base = JEWEL_PALETTE[(h as usize) % JEWEL_PALETTE.len()];
            let dr = ((h & 0x0F) as i32 - 8) as f32 * 1.1;
            let dg = (((h >> 4) & 0x0F) as i32 - 8) as f32 * 1.1;
            let db = (((h >> 8) & 0x0F) as i32 - 8) as f32 * 1.1;
            Color32::from_rgb(
                (base.r() as f32 + dr).clamp(28.0, 248.0) as u8,
                (base.g() as f32 + dg).clamp(28.0, 248.0) as u8,
                (base.b() as f32 + db).clamp(32.0, 248.0) as u8,
            )
        }
    }
}

/// Human-readable localized file-type description (WizTree-style "Dosya Türü" column!).
pub fn describe_ext(ext: &str, lang: Lang) -> String {
    let clean = ext.trim_start_matches('.').to_ascii_lowercase();
    let known = match clean.as_str() {
        "" | "(no ext)" => Some(lang.t("(No Extension)", "(Uzantı Yok)")),
        "dll" => Some(lang.t("Application Extension", "Uygulama Uzantısı")),
        "exe" => Some(lang.t("Application", "Uygulama")),
        "sys" => Some(lang.t("System File", "Sistem Dosyası")),
        "msi" | "msix" => Some(lang.t("Windows Installer", "Windows Yükleyici")),
        "zip" => Some(lang.t("Compressed Archive", "Sıkıştırılmış Klasör")),
        "7z" => Some(lang.t("7-Zip Archive", "7-Zip Arşivi")),
        "rar" => Some(lang.t("WinRAR Archive", "WinRAR Arşivi")),
        "iso" | "img" => Some(lang.t("Disk Image", "Disk Kalıbı")),
        "vhdx" | "vhd" | "vmdk" => Some(lang.t("Virtual Disk Image", "Sanal Disk Kalıbı")),
        "wim" | "esd" => Some(lang.t("Windows Image", "Windows Kalıbı")),
        "jar" => Some(lang.t("Java Archive", "Java Arşivi")),
        "lib" | "a" => Some(lang.t("Static Library", "Kitaplık Dosyası")),
        "rlib" | "rmeta" => Some(lang.t("Rust Build Artifact", "Rust Derleme Çıktısı")),
        "obj" | "o" => Some(lang.t("Object File", "Nesne Dosyası")),
        "pdb" => Some(lang.t("Debug Symbols", "Hata Ayıklama Sembolü")),
        "so" | "dylib" => Some(lang.t("Shared Library", "Paylaşımlı Kitaplık")),
        "pak" | "vpk" | "ucas" | "utoc" | "wad" | "rpf" => {
            Some(lang.t("Game Data Package", "Oyun Veri Paketi"))
        }
        "bank" | "bnk" => Some(lang.t("Audio Bank", "Ses Bankası")),
        "assetbundle" | "bundle" => Some(lang.t("Asset Bundle", "Varlık Paketi")),
        "client" => Some(lang.t("Game Client Data", "Oyun İstemci Verisi")),
        "vsix" => Some(lang.t("VS Extension", "VS Eklentisi")),
        "nupkg" => Some(lang.t("NuGet Package", "NuGet Paketi")),
        "onnx" | "safetensors" | "gguf" | "pt" | "ckpt" | "pb" => {
            Some(lang.t("AI Model Weights", "Yapay Zeka Modeli"))
        }
        "bin" => Some(lang.t("Binary Data", "İkili Veri Dosyası")),
        "dat" => Some(lang.t("Data File", "Veri Dosyası")),
        "db" | "sqlite" | "sqlite3" => Some(lang.t("Database File", "Veritabanı Dosyası")),
        "png" => Some(lang.t("PNG Image", "PNG Görseli")),
        "jpg" | "jpeg" => Some(lang.t("JPEG Image", "JPEG Görseli")),
        "webp" => Some(lang.t("WebP Image", "WebP Görseli")),
        "svg" => Some(lang.t("SVG Vector", "SVG Vektör")),
        "psd" => Some(lang.t("Photoshop Document", "Photoshop Belgesi")),
        "mp4" | "mkv" | "mov" | "avi" | "webm" | "bk2" => {
            Some(lang.t("Video Clip", "Video Dosyası"))
        }
        "mp3" | "flac" | "wav" | "ogg" | "m4a" => Some(lang.t("Audio File", "Ses Dosyası")),
        "pdf" => Some(lang.t("PDF Document", "PDF Belgesi")),
        "docx" | "doc" => Some(lang.t("Word Document", "Word Belgesi")),
        "xlsx" | "xls" => Some(lang.t("Excel Spreadsheet", "Excel Tablosu")),
        "txt" | "md" => Some(lang.t("Text Document", "Metin Belgesi")),
        "log" | "etl" => Some(lang.t("Log File", "Günlük Dosyası")),
        "dmp" => Some(lang.t("Crash Dump", "Çökme Dökümü")),
        "xml" => Some(lang.t("XML Document", "XML Belgesi")),
        "json" => Some(lang.t("JSON Data", "JSON Kaynak Dosyası")),
        "js" | "mjs" => Some(lang.t("JavaScript Source", "JavaScript Kaynağı")),
        "ts" | "tsx" => Some(lang.t("TypeScript Source", "TypeScript Kaynağı")),
        "rs" => Some(lang.t("Rust Source", "Rust Kaynak Dosyası")),
        "py" | "pyc" => Some(lang.t("Python Script", "Python Dosyası")),
        "html" | "htm" => Some(lang.t("HTML Document", "HTML Belgesi")),
        "css" | "scss" => Some(lang.t("Stylesheet", "Stil Dosyası")),
        _ => None,
    };
    if let Some(lbl) = known {
        lbl.to_string()
    } else {
        match lang {
            Lang::En => format!("{} File", clean.to_ascii_uppercase()),
            Lang::Tr => format!("{} Dosyası", clean.to_ascii_uppercase()),
        }
    }
}

pub fn all_categories() -> [FileCategory; 9] {
    [
        FileCategory::Video,
        FileCategory::DataAndLog,
        FileCategory::Archive,
        FileCategory::Executable,
        FileCategory::Code,
        FileCategory::Image,
        FileCategory::Audio,
        FileCategory::Document,
        FileCategory::Other,
    ]
}

#[derive(Copy, Clone)]
pub struct Palette {
    pub bg_panel: Color32,
    pub bg_row_alt: Color32,
    pub bg_row_hover: Color32,
    pub bg_row_selected: Color32,
    pub bg_card: Color32,
    pub header_bg: Color32,
    pub border_subtle: Color32,
    pub tree_line: Color32,
    pub text_primary: Color32,
    pub text_muted: Color32,
    pub accent: Color32,
    pub folder_gold: Color32,
    pub green: Color32,
    pub amber: Color32,
    pub red: Color32,
    pub purple: Color32,
    pub bar_bg: Color32,
}

impl Palette {
    pub fn dark() -> Self {
        Self {
            bg_panel: Color32::from_rgb(16, 19, 25),
            bg_row_alt: Color32::from_rgb(20, 24, 32),
            bg_row_hover: Color32::from_rgb(30, 38, 54),
            bg_row_selected: Color32::from_rgb(30, 58, 98),
            bg_card: Color32::from_rgb(23, 27, 36),
            header_bg: Color32::from_rgb(26, 31, 42),
            border_subtle: Color32::from_rgb(44, 51, 66),
            tree_line: Color32::from_rgb(56, 66, 86),
            text_primary: Color32::from_rgb(236, 241, 249),
            text_muted: Color32::from_rgb(142, 156, 178),
            accent: Color32::from_rgb(56, 189, 248),
            folder_gold: Color32::from_rgb(245, 185, 66),
            green: Color32::from_rgb(34, 197, 94),
            amber: Color32::from_rgb(245, 158, 11),
            red: Color32::from_rgb(239, 68, 68),
            purple: Color32::from_rgb(168, 85, 247),
            bar_bg: Color32::from_rgb(36, 42, 56),
        }
    }

    pub fn light() -> Self {
        Self {
            bg_panel: Color32::from_rgb(248, 250, 252),
            bg_row_alt: Color32::from_rgb(241, 245, 249),
            bg_row_hover: Color32::from_rgb(226, 234, 244),
            bg_row_selected: Color32::from_rgb(214, 232, 254),
            bg_card: Color32::from_rgb(255, 255, 255),
            header_bg: Color32::from_rgb(236, 241, 247),
            border_subtle: Color32::from_rgb(203, 213, 225),
            tree_line: Color32::from_rgb(196, 206, 220),
            text_primary: Color32::from_rgb(15, 23, 42),
            text_muted: Color32::from_rgb(100, 116, 139),
            accent: Color32::from_rgb(2, 132, 199),
            folder_gold: Color32::from_rgb(217, 148, 20),
            green: Color32::from_rgb(22, 163, 74),
            amber: Color32::from_rgb(217, 119, 6),
            red: Color32::from_rgb(220, 38, 38),
            purple: Color32::from_rgb(147, 51, 234),
            bar_bg: Color32::from_rgb(226, 232, 240),
        }
    }
}

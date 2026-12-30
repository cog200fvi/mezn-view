//! Settings and last-read positions, stored as JSON.

use std::collections::HashMap;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// Settings schema version, for one-time migrations. Missing in
    /// older config files, where it must read as 0 (not the current
    /// version) so migrations run.
    #[serde(default)]
    pub config_version: u32,
    pub double_page: bool,
    pub right_to_left: bool,
    pub loop_on: bool,
    /// Legacy field, no longer read: zoom mode is per-document state
    /// and every document opens in fit-page. Kept so older config
    /// files still parse.
    pub zoom_mode: String,
    pub custom_scale: f32,
    /// Legacy preset value, kept so older config files still parse;
    /// migrated into `background_mode` / `background_color`.
    pub background: [u8; 3],
    /// Background choice from the menu: "dark-grey" (default),
    /// "black", or "custom" (uses `background_color`).
    pub background_mode: String,
    /// Custom background color as hex, edited by hand in the config
    /// file. See `_background_color_options`.
    pub background_color: String,
    /// Explanation of `background_color` written into the config
    /// file (JSON has no comments); ignored on load.
    #[serde(default = "background_color_options")]
    pub _background_color_options: String,
    /// Downscale filter name, edited by hand in the config file and
    /// read once at startup. See `_resize_filter_options`.
    pub resize_filter: String,
    /// Explanation of `resize_filter` written into the config file
    /// (JSON has no comments); ignored on load.
    #[serde(default = "resize_filter_options")]
    pub _resize_filter_options: String,
    pub auto_interval_secs: f32,
    pub always_on_top: bool,
    /// Fit-page upscales small images to fill the window.
    pub fit_page_upscale: bool,
    /// Adapt the window size to the image when a document opens.
    pub auto_adapt_window: bool,
    pub window_size: Option<[f32; 2]>,
    pub window_pos: Option<[f32; 2]>,
    pub last_pages: HashMap<String, usize>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            config_version: CURRENT_CONFIG_VERSION,
            double_page: false,
            right_to_left: false,
            loop_on: true,
            zoom_mode: "fit-page".into(),
            custom_scale: 1.0,
            background: DEFAULT_BACKGROUND,
            background_mode: "dark-grey".into(),
            background_color: "#181818".into(),
            _background_color_options: background_color_options(),
            resize_filter: "lanczos3".into(),
            _resize_filter_options: resize_filter_options(),
            auto_interval_secs: 5.0,
            always_on_top: false,
            fit_page_upscale: false,
            auto_adapt_window: false,
            window_size: None,
            window_pos: None,
            last_pages: HashMap::new(),
        }
    }
}

/// Config file location: beside the executable when one already exists
/// there (portable mode), otherwise the platform config directory.
pub fn config_path() -> PathBuf {
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let portable = dir.join("mezn-view.json");
            if portable.exists() {
                return portable;
            }
        }
    }
    dirs::config_dir()
        .map(|d| d.join("mezn-view").join("settings.json"))
        .unwrap_or_else(|| PathBuf::from("mezn-view.json"))
}

/// Input diagnostic log location, next to the config file.
pub fn debug_log_path() -> PathBuf {
    config_path()
        .parent()
        .map(|d| d.join("input-debug.log"))
        .unwrap_or_else(|| PathBuf::from("input-debug.log"))
}

pub const CURRENT_CONFIG_VERSION: u32 = 2;

/// Default background: dark grey.
pub const DEFAULT_BACKGROUND: [u8; 3] = [24, 24, 24];

pub fn background_color_options() -> String {
    "hex color like \"#202020\" — used when the background menu is set to custom; \
     invalid values fall back to the default dark grey; restart to apply edits"
        .into()
}

/// Parse a hex color ("#RRGGBB", "RRGGBB", or "#RGB").
/// Returns None for anything else.
pub fn parse_hex_color(value: &str) -> Option<[u8; 3]> {
    let hex = value.trim().strip_prefix('#').unwrap_or(value.trim());
    let digit = |c: u8| (c as char).to_digit(16).map(|d| d as u8);
    let bytes = hex.as_bytes();
    match bytes.len() {
        6 => Some([
            digit(bytes[0])? * 16 + digit(bytes[1])?,
            digit(bytes[2])? * 16 + digit(bytes[3])?,
            digit(bytes[4])? * 16 + digit(bytes[5])?,
        ]),
        3 => Some([
            digit(bytes[0])? * 17,
            digit(bytes[1])? * 17,
            digit(bytes[2])? * 17,
        ]),
        _ => None,
    }
}

/// Background choice from the menu.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum BackgroundMode {
    #[default]
    DarkGrey,
    Black,
    Custom,
}

impl BackgroundMode {
    pub fn parse(value: &str) -> Self {
        match value.trim().to_ascii_lowercase().as_str() {
            "black" => Self::Black,
            "custom" => Self::Custom,
            _ => Self::DarkGrey,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::DarkGrey => "dark-grey",
            Self::Black => "black",
            Self::Custom => "custom",
        }
    }
}

pub fn resize_filter_options() -> String {
    "lanczos3 (default) | mitchell | catmullrom | hamming | bilinear | box | nearest \
     — downscale filter, restart to apply"
        .into()
}

/// Downscale filter chosen in the config file.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ResizeFilter {
    #[default]
    Lanczos3,
    Mitchell,
    CatmullRom,
    Hamming,
    Bilinear,
    Box,
    Nearest,
}

impl ResizeFilter {
    /// Parse a config value, case-insensitively. Unknown values fall
    /// back to the default instead of failing.
    pub fn parse(value: &str) -> Self {
        match value.trim().to_ascii_lowercase().as_str() {
            "mitchell" => Self::Mitchell,
            "catmullrom" | "catmull-rom" => Self::CatmullRom,
            "hamming" => Self::Hamming,
            "bilinear" => Self::Bilinear,
            "box" => Self::Box,
            "nearest" => Self::Nearest,
            _ => Self::Lanczos3,
        }
    }
}

impl Settings {
    pub fn resize_filter(&self) -> ResizeFilter {
        ResizeFilter::parse(&self.resize_filter)
    }

    pub fn background_mode(&self) -> BackgroundMode {
        BackgroundMode::parse(&self.background_mode)
    }

    /// Effective background color. A missing or invalid custom value
    /// falls back to the default dark grey.
    pub fn background_rgb(&self) -> [u8; 3] {
        match self.background_mode() {
            BackgroundMode::DarkGrey => DEFAULT_BACKGROUND,
            BackgroundMode::Black => [0, 0, 0],
            BackgroundMode::Custom => {
                parse_hex_color(&self.background_color).unwrap_or(DEFAULT_BACKGROUND)
            }
        }
    }
}

/// Apply one-time migrations to loaded settings. Returns true when
/// anything changed and the settings should be saved back.
pub fn migrate(settings: &mut Settings) -> bool {
    let mut changed = false;
    if settings.config_version < 1 {
        // The window stays where the user put it: adapting the window
        // to each opened image is opt-in, not the default. Configs
        // written before this version carry the old default-on value,
        // so force it off once; the menu toggle can re-enable it.
        settings.auto_adapt_window = false;
        settings.config_version = 1;
        changed = true;
    }
    if settings.config_version < 2 {
        // The background preset array becomes a menu mode plus a
        // hand-edited hex color. Preserve the previous choice:
        // black stays black, the default stays dark grey, and any
        // other preset becomes the custom color.
        let mode = match settings.background {
            [0, 0, 0] => BackgroundMode::Black,
            DEFAULT_BACKGROUND => BackgroundMode::DarkGrey,
            [r, g, b] => {
                settings.background_color = format!("#{r:02x}{g:02x}{b:02x}");
                BackgroundMode::Custom
            }
        };
        settings.background_mode = mode.as_str().into();
        settings.config_version = 2;
        changed = true;
    }
    changed
}

pub fn load() -> Settings {
    let text = std::fs::read_to_string(config_path()).ok();
    let mut settings: Settings = text
        .as_deref()
        .and_then(|s| serde_json::from_str(s).ok())
        .unwrap_or_default();
    // The explanation field is documentation, not state: always write
    // the canonical text back, whatever the file contained.
    settings._resize_filter_options = resize_filter_options();
    settings._background_color_options = background_color_options();
    // Write the config on first run (and after migrations) so every
    // option, including the hand-edited ones, is discoverable in it.
    if text.is_none() || migrate(&mut settings) {
        save(&settings);
    }
    settings
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adapt_window_defaults_off() {
        assert!(!Settings::default().auto_adapt_window);
    }

    #[test]
    fn migration_forces_adapt_off_once() {
        // A pre-versioning config with the old default-on value.
        let mut settings: Settings =
            serde_json::from_str(r#"{"auto_adapt_window": true}"#).unwrap();
        assert!(settings.auto_adapt_window);
        assert!(migrate(&mut settings));
        assert!(!settings.auto_adapt_window);
        assert_eq!(settings.config_version, CURRENT_CONFIG_VERSION);
        // The user re-enables it in the menu: later loads keep it on.
        settings.auto_adapt_window = true;
        assert!(!migrate(&mut settings));
        assert!(settings.auto_adapt_window);
    }

    #[test]
    fn resize_filter_parsing() {
        assert_eq!(ResizeFilter::parse("lanczos3"), ResizeFilter::Lanczos3);
        assert_eq!(ResizeFilter::parse("mitchell"), ResizeFilter::Mitchell);
        assert_eq!(ResizeFilter::parse("catmullrom"), ResizeFilter::CatmullRom);
        assert_eq!(ResizeFilter::parse("hamming"), ResizeFilter::Hamming);
        assert_eq!(ResizeFilter::parse("bilinear"), ResizeFilter::Bilinear);
        assert_eq!(ResizeFilter::parse("box"), ResizeFilter::Box);
        assert_eq!(ResizeFilter::parse("nearest"), ResizeFilter::Nearest);
        // Case-insensitive, surrounding whitespace tolerated.
        assert_eq!(ResizeFilter::parse("Mitchell"), ResizeFilter::Mitchell);
        assert_eq!(ResizeFilter::parse(" LANCZOS3 "), ResizeFilter::Lanczos3);
        assert_eq!(ResizeFilter::parse("CatmullRom"), ResizeFilter::CatmullRom);
        // Unknown or empty values fall back to the default.
        assert_eq!(ResizeFilter::parse("sinc"), ResizeFilter::Lanczos3);
        assert_eq!(ResizeFilter::parse(""), ResizeFilter::Lanczos3);
    }

    #[test]
    fn resize_filter_round_trip_preserves_manual_value() {
        // A hand-edited value survives a load/save cycle (menu saves
        // serialize the whole settings struct), and the explanation
        // field is present in the written config.
        let mut settings: Settings =
            serde_json::from_str(r#"{"resize_filter": "mitchell"}"#).unwrap();
        settings._resize_filter_options = resize_filter_options();
        settings._background_color_options = background_color_options();
        let text = serde_json::to_string_pretty(&settings).unwrap();
        assert!(text.contains(r#""resize_filter": "mitchell""#));
        assert!(text.contains("_resize_filter_options"));
        assert!(text.contains("restart to apply"));
        let reloaded: Settings = serde_json::from_str(&text).unwrap();
        assert_eq!(reloaded.resize_filter(), ResizeFilter::Mitchell);
        // Defaults: lanczos3, with the explanation present.
        let text = serde_json::to_string_pretty(&Settings::default()).unwrap();
        assert!(text.contains(r#""resize_filter": "lanczos3""#));
        assert!(text.contains("_resize_filter_options"));
    }

    #[test]
    fn background_color_parsing_and_fallback() {
        assert_eq!(parse_hex_color("#202020"), Some([32, 32, 32]));
        assert_eq!(parse_hex_color("1a2B3c"), Some([26, 43, 60]));
        assert_eq!(parse_hex_color("#abc"), Some([170, 187, 204]));
        assert_eq!(parse_hex_color(" #000000 "), Some([0, 0, 0]));
        assert_eq!(parse_hex_color("red"), None);
        assert_eq!(parse_hex_color("#12345"), None);
        assert_eq!(parse_hex_color("#gggggg"), None);
        assert_eq!(parse_hex_color(""), None);

        let mut settings = Settings::default();
        assert_eq!(settings.background_rgb(), DEFAULT_BACKGROUND);
        settings.background_mode = "black".into();
        assert_eq!(settings.background_rgb(), [0, 0, 0]);
        settings.background_mode = "custom".into();
        settings.background_color = "#123456".into();
        assert_eq!(settings.background_rgb(), [0x12, 0x34, 0x56]);
        // Invalid custom values fall back to the default dark grey.
        settings.background_color = "not-a-color".into();
        assert_eq!(settings.background_rgb(), DEFAULT_BACKGROUND);
        settings.background_color = String::new();
        assert_eq!(settings.background_rgb(), DEFAULT_BACKGROUND);
        // Unknown mode names read as the default.
        settings.background_mode = "plaid".into();
        assert_eq!(settings.background_rgb(), DEFAULT_BACKGROUND);
    }

    #[test]
    fn background_migration_preserves_preset() {
        // Old preset: white becomes the custom color.
        let mut settings: Settings =
            serde_json::from_str(r#"{"config_version": 1, "background": [255, 255, 255]}"#)
                .unwrap();
        assert!(migrate(&mut settings));
        assert_eq!(settings.background_mode(), BackgroundMode::Custom);
        assert_eq!(settings.background_rgb(), [255, 255, 255]);
        assert_eq!(settings.config_version, CURRENT_CONFIG_VERSION);

        let mut settings: Settings =
            serde_json::from_str(r#"{"config_version": 1, "background": [0, 0, 0]}"#).unwrap();
        assert!(migrate(&mut settings));
        assert_eq!(settings.background_mode(), BackgroundMode::Black);

        // A hand-edited custom color survives a load/save cycle and
        // the explanation field is written with it.
        let mut settings: Settings = serde_json::from_str(
            r##"{"config_version": 2, "background_mode": "custom", "background_color": "#334455"}"##,
        )
        .unwrap();
        settings._background_color_options = background_color_options();
        let text = serde_json::to_string_pretty(&settings).unwrap();
        assert!(text.contains(r##""background_color": "#334455""##));
        assert!(text.contains("_background_color_options"));
        let reloaded: Settings = serde_json::from_str(&text).unwrap();
        assert_eq!(reloaded.background_rgb(), [0x33, 0x44, 0x55]);
    }

    #[test]
    fn fresh_config_needs_no_migration() {
        let mut settings = Settings::default();
        assert!(!migrate(&mut settings));
        assert!(!settings.auto_adapt_window);
    }
}

pub fn save(settings: &Settings) {
    let path = config_path();
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Ok(text) = serde_json::to_string_pretty(settings) {
        let _ = std::fs::write(path, text);
    }
}

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ModifierKey {
    #[default]
    Cmd,
    Opt,
    Ctrl,
}

impl ModifierKey {
    pub fn symbol(self) -> &'static str {
        match self {
            ModifierKey::Cmd => "⌘",
            ModifierKey::Opt => "⌥",
            ModifierKey::Ctrl => "⌃",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum CaptureBackend {
    #[default]
    Auto,
    SkyLight,
    ScreenCaptureKit,
    IconOnly,
}

pub fn key_name_to_keycode(name: &str) -> Option<u16> {
    let trimmed = name.trim();
    if let Ok(code) = trimmed.parse::<u16>() {
        return Some(code);
    }
    match trimmed.to_ascii_lowercase().as_str() {
        "tab" => Some(48),
        "grave" | "backtick" | "`" => Some(50),
        "space" => Some(49),
        "." | "period" => Some(47),
        "," | "comma" => Some(43),
        "r" => Some(15),
        "escape" | "esc" => Some(53),
        _ => None,
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub hold_modifier: ModifierKey,
    pub trigger_key: String,
    pub reload_key: String,
    pub max_columns: usize,
    pub thumbnail_width: f64,
    pub thumbnail_height: f64,
    pub capture_concurrency: usize,
    pub show_other_spaces: bool,
    pub show_minimized: bool,
    pub capture_backend: CaptureBackend,
    pub ax_timeout_secs: f32,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            hold_modifier: ModifierKey::Cmd,
            trigger_key: "tab".to_string(),
            reload_key: ".".to_string(),
            max_columns: 5,
            thumbnail_width: 240.0,
            thumbnail_height: 150.0,
            capture_concurrency: 4,
            show_other_spaces: true,
            show_minimized: true,
            capture_backend: CaptureBackend::Auto,
            ax_timeout_secs: 0.25,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct ConfigSearchReport {
    pub searched_paths: Vec<PathBuf>,
    pub loaded_paths: Vec<PathBuf>,
    pub errors: Vec<String>,
    pub config: Config,
}

/// Builds the ordered list of config file paths from **lowest → highest precedence**.
pub fn config_search_paths_from(
    home: Option<&Path>,
    xdg_config_home: Option<&Path>,
    explicit_override: Option<&Path>,
) -> Vec<PathBuf> {
    let mut paths = vec![PathBuf::from("/etc/alttab-rs/config.toml")];

    if let Some(xdg) = xdg_config_home.filter(|p| !p.as_os_str().is_empty()) {
        paths.push(xdg.join("alttab-rs").join("config.toml"));
    } else if let Some(h) = home.filter(|p| !p.as_os_str().is_empty()) {
        paths.push(h.join(".config").join("alttab-rs").join("config.toml"));
    }

    if let Some(h) = home.filter(|p| !p.as_os_str().is_empty()) {
        paths.push(
            h.join("Library")
                .join("Application Support")
                .join("alttab-rs")
                .join("config.toml"),
        );
        paths.push(
            h.join("Library")
                .join("Application Support")
                .join("com.local.alttab-rs")
                .join("config.toml"),
        );
    }

    if let Some(explicit) = explicit_override.filter(|p| !p.as_os_str().is_empty()) {
        paths.push(explicit.to_path_buf());
    }

    paths
}

impl Config {
    pub fn from_toml_str(input: &str) -> Result<Self, toml::de::Error> {
        toml::from_str(input)
    }

    pub fn trigger_keycode(&self) -> u16 {
        key_name_to_keycode(&self.trigger_key).unwrap_or(48)
    }

    pub fn reload_keycode(&self) -> u16 {
        key_name_to_keycode(&self.reload_key).unwrap_or(47)
    }

    pub fn shortcut_label(&self) -> String {
        let key_label = match self.trigger_key.trim().to_ascii_lowercase().as_str() {
            "tab" => "Tab".to_string(),
            "space" => "Space".to_string(),
            "grave" | "backtick" | "`" => "`".to_string(),
            other => other.to_uppercase(),
        };
        format!("{}+{key_label}", self.hold_modifier.symbol())
    }

    pub fn search_paths() -> Vec<PathBuf> {
        let home = std::env::var_os("HOME").map(PathBuf::from);
        let xdg = std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from);
        let explicit = std::env::var_os("ALTTAB_RS_CONFIG").map(PathBuf::from);
        config_search_paths_from(home.as_deref(), xdg.as_deref(), explicit.as_deref())
    }

    /// Loads and layers existing TOML config files from `paths` (lowest → highest precedence).
    /// Fails atomically if any existing file cannot be read, parsed, or contains an invalid key name.
    pub fn load_from_paths(paths: &[PathBuf]) -> Result<ConfigSearchReport, Vec<String>> {
        let base_str = toml::to_string(&Config::default())
            .map_err(|e| vec![format!("Failed to serialize default config: {e}")])?;
        let mut merged: toml::Table =
            toml::from_str(&base_str).map_err(|e| vec![format!("Default config table error: {e}")])?;

        let mut loaded_paths = Vec::new();
        let mut errors = Vec::new();

        for path in paths {
            if !path.exists() {
                continue;
            }
            match std::fs::read_to_string(path) {
                Ok(contents) => match toml::from_str::<toml::Table>(&contents) {
                    Ok(table) => {
                        for (k, v) in table {
                            merged.insert(k, v);
                        }
                        loaded_paths.push(path.clone());
                    }
                    Err(err) => {
                        errors.push(format!("Parse error in {}: {err}", path.display()));
                    }
                },
                Err(err) => {
                    errors.push(format!("Read error in {}: {err}", path.display()));
                }
            }
        }

        if !errors.is_empty() {
            return Err(errors);
        }

        let config: Config = toml::Value::Table(merged)
            .try_into()
            .map_err(|e| vec![format!("Invalid merged config: {e}")])?;

        if key_name_to_keycode(&config.trigger_key).is_none() {
            return Err(vec![format!("Invalid trigger_key: '{}'", config.trigger_key)]);
        }
        if key_name_to_keycode(&config.reload_key).is_none() {
            return Err(vec![format!("Invalid reload_key: '{}'", config.reload_key)]);
        }

        Ok(ConfigSearchReport {
            searched_paths: paths.to_vec(),
            loaded_paths,
            errors: Vec::new(),
            config,
        })
    }

    pub fn load_with_report() -> ConfigSearchReport {
        let paths = Self::search_paths();
        match Self::load_from_paths(&paths) {
            Ok(report) => report,
            Err(errors) => {
                for err in &errors {
                    log::warn!("{err}");
                }
                ConfigSearchReport {
                    searched_paths: paths,
                    loaded_paths: Vec::new(),
                    errors,
                    config: Self::default(),
                }
            }
        }
    }

    pub fn load_default() -> Self {
        Self::load_with_report().config
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn unique_temp_dir(label: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("alttab_rs_cfg_{label}_{nanos}"));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn default_values_are_sane() {
        let cfg = Config::default();
        assert_eq!(cfg.hold_modifier, ModifierKey::Cmd);
        assert_eq!(cfg.trigger_key, "tab");
        assert_eq!(cfg.reload_key, ".");
        assert_eq!(cfg.trigger_keycode(), 48);
        assert_eq!(cfg.reload_keycode(), 47);
        assert_eq!(cfg.shortcut_label(), "⌘+Tab");
        assert_eq!(cfg.max_columns, 5);
        assert_eq!(cfg.capture_concurrency, 4);
        assert!(cfg.show_other_spaces);
        assert!(cfg.show_minimized);
        assert_eq!(cfg.capture_backend, CaptureBackend::Auto);
        assert!((cfg.ax_timeout_secs - 0.25).abs() < f32::EPSILON);
    }

    #[test]
    fn partial_toml_overrides_only_specified_fields() {
        let raw = r#"
            hold_modifier = "opt"
            max_columns = 3
            capture_backend = "screen_capture_kit"
        "#;
        let cfg = Config::from_toml_str(raw).expect("valid toml");
        assert_eq!(cfg.hold_modifier, ModifierKey::Opt);
        assert_eq!(cfg.max_columns, 3);
        assert_eq!(cfg.capture_backend, CaptureBackend::ScreenCaptureKit);
        assert_eq!(cfg.thumbnail_width, 240.0);
        assert!(cfg.show_other_spaces);
    }

    #[test]
    fn invalid_toml_returns_error() {
        let raw = r#"hold_modifier = "super_invalid""#;
        assert!(Config::from_toml_str(raw).is_err());
    }

    #[test]
    fn key_name_mapping_handles_names_and_numbers() {
        assert_eq!(key_name_to_keycode("tab"), Some(48));
        assert_eq!(key_name_to_keycode("TAB"), Some(48));
        assert_eq!(key_name_to_keycode("."), Some(47));
        assert_eq!(key_name_to_keycode("period"), Some(47));
        assert_eq!(key_name_to_keycode(","), Some(43));
        assert_eq!(key_name_to_keycode("comma"), Some(43));
        assert_eq!(key_name_to_keycode("grave"), Some(50));
        assert_eq!(key_name_to_keycode("space"), Some(49));
        assert_eq!(key_name_to_keycode("47"), Some(47));
        assert_eq!(key_name_to_keycode("not_a_key"), None);
    }

    #[test]
    fn search_paths_respect_xdg_and_explicit_override_order() {
        let home = Path::new("/Users/tester");
        let without_xdg = config_search_paths_from(Some(home), None, None);
        assert_eq!(
            without_xdg,
            vec![
                PathBuf::from("/etc/alttab-rs/config.toml"),
                PathBuf::from("/Users/tester/.config/alttab-rs/config.toml"),
                PathBuf::from("/Users/tester/Library/Application Support/alttab-rs/config.toml"),
                PathBuf::from(
                    "/Users/tester/Library/Application Support/com.local.alttab-rs/config.toml"
                ),
            ]
        );

        let with_xdg = config_search_paths_from(
            Some(home),
            Some(Path::new("/custom/xdg")),
            Some(Path::new("/tmp/override.toml")),
        );
        assert_eq!(
            with_xdg,
            vec![
                PathBuf::from("/etc/alttab-rs/config.toml"),
                PathBuf::from("/custom/xdg/alttab-rs/config.toml"),
                PathBuf::from("/Users/tester/Library/Application Support/alttab-rs/config.toml"),
                PathBuf::from(
                    "/Users/tester/Library/Application Support/com.local.alttab-rs/config.toml"
                ),
                PathBuf::from("/tmp/override.toml"),
            ]
        );
    }

    #[test]
    fn layered_merge_overrides_keys_and_preserves_untouched_ones() {
        let dir = unique_temp_dir("merge");
        let low = dir.join("low.toml");
        let mid = dir.join("mid.toml");
        let high = dir.join("high.toml");
        let missing = dir.join("missing.toml");

        std::fs::write(
            &low,
            "hold_modifier = \"ctrl\"\nmax_columns = 3\nshow_minimized = false\n",
        )
        .unwrap();
        std::fs::write(&mid, "hold_modifier = \"opt\"\nthumbnail_width = 300.0\n").unwrap();
        std::fs::write(&high, "trigger_key = \"grave\"\n").unwrap();

        let report =
            Config::load_from_paths(&[low.clone(), missing, mid.clone(), high.clone()]).unwrap();
        assert_eq!(report.loaded_paths, vec![low, mid, high]);
        assert_eq!(report.config.hold_modifier, ModifierKey::Opt);
        assert_eq!(report.config.trigger_key, "grave");
        assert_eq!(report.config.trigger_keycode(), 50);
        assert_eq!(report.config.max_columns, 3);
        assert_eq!(report.config.thumbnail_width, 300.0);
        assert!(!report.config.show_minimized);

        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn invalid_override_file_returns_err_atomically() {
        let dir = unique_temp_dir("err");
        let good = dir.join("good.toml");
        let bad_syntax = dir.join("bad_syntax.toml");
        let bad_key = dir.join("bad_key.toml");

        std::fs::write(&good, "hold_modifier = \"opt\"\n").unwrap();
        std::fs::write(&bad_syntax, "hold_modifier = [unclosed").unwrap();
        std::fs::write(&bad_key, "trigger_key = \"nonexistent_key\"\n").unwrap();

        assert!(Config::load_from_paths(&[good.clone(), bad_syntax]).is_err());
        assert!(Config::load_from_paths(&[good, bad_key]).is_err());

        let _ = std::fs::remove_dir_all(dir);
    }
}

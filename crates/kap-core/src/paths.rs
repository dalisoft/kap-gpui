use std::path::PathBuf;

fn home() -> PathBuf {
    dirs::home_dir().unwrap_or_else(std::env::temp_dir)
}

/// Settings, history and plugins. `KAP_DATA_DIR` overrides it for tests and portable installs.
/// Deliberately separate from the Electron app's folder so both versions can coexist.
pub fn data_dir() -> PathBuf {
    std::env::var_os("KAP_DATA_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            dirs::data_dir()
                .unwrap_or_else(home)
                .join("com.wulkano.kap.native")
        })
}

/// `config.json` written by Kap 3.x, read once to seed the new settings.
pub fn legacy_settings_file() -> Option<PathBuf> {
    dirs::config_dir().map(|dir| dir.join("Kap").join("config.json"))
}

pub fn settings_file() -> PathBuf {
    data_dir().join("settings.json")
}

pub fn history_file() -> PathBuf {
    data_dir().join("history.json")
}

pub fn plugins_dir() -> PathBuf {
    data_dir().join("plugins")
}

pub fn default_kaptures_dir() -> PathBuf {
    dirs::video_dir()
        .unwrap_or_else(|| home().join("Videos"))
        .join("Kaptures")
}

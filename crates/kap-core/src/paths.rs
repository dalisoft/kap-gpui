use std::path::PathBuf;

/// Also the bundle identifier in `packaging/Info.plist`.
pub const APP_ID: &str = "com.dalisoft.kap.gpui";
/// Version 4.0.0 had this one, which belongs to the original project.
pub const FORMER_APP_ID: &str = "com.wulkano.kap.native";

fn home() -> PathBuf {
    dirs::home_dir().unwrap_or_else(std::env::temp_dir)
}

/// Settings, history and plugins. `KAP_DATA_DIR` overrides it for tests and portable installs.
/// Deliberately separate from the Electron app's folder so both versions can coexist.
pub fn data_dir() -> PathBuf {
    std::env::var_os("KAP_DATA_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| dirs::data_dir().unwrap_or_else(home).join(APP_ID))
}

/// Where version 4.0.0 kept its data. None with `KAP_DATA_DIR`, which stays the same.
pub fn former_data_dir() -> Option<PathBuf> {
    match std::env::var_os("KAP_DATA_DIR") {
        Some(_) => None,
        None => Some(dirs::data_dir()?.join(FORMER_APP_ID)),
    }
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

#[cfg(test)]
mod tests {
    #[test]
    fn the_bundle_has_the_same_id() {
        let plist = include_str!("../../../packaging/Info.plist");
        let id = format!(
            "<key>CFBundleIdentifier</key><string>{}</string>",
            super::APP_ID
        );
        assert!(plist.contains(&id));
    }
}

//! The only thing FramePulse keeps on disk by itself: which findings the user marked as intentional.
//! It stores the finding's key (an id plus its title), never hardware details, in %LOCALAPPDATA%\FramePulse.
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

fn default_path() -> Option<PathBuf> {
    std::env::var_os("LOCALAPPDATA").map(|d| PathBuf::from(d).join("FramePulse").join("settings.json"))
}

fn load_at(path: &Path) -> BTreeSet<String> {
    let Ok(text) = std::fs::read_to_string(path) else { return BTreeSet::new() };
    serde_json::from_str::<serde_json::Value>(&text).ok()
        .and_then(|v| v["intentional"].as_array().map(|a| a.iter().filter_map(|s| s.as_str().map(String::from)).collect()))
        .unwrap_or_default()
}

fn save_at(path: &Path, keys: &BTreeSet<String>) {
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let _ = std::fs::write(path, serde_json::json!({ "intentional": keys }).to_string());
}

pub fn load_intentional() -> BTreeSet<String> {
    default_path().map(|p| load_at(&p)).unwrap_or_default()
}

pub fn save_intentional(keys: &BTreeSet<String>) {
    if let Some(p) = default_path() {
        save_at(&p, keys);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_and_missing_or_broken_files() {
        let dir = std::env::temp_dir().join(format!("framepulse-test-{}", std::process::id()));
        let file = dir.join("sub").join("settings.json");
        assert!(load_at(&file).is_empty(), "missing file means nothing marked");
        let keys: BTreeSet<String> = ["refresh_DISPLAY1|DISPLAY1 at 144 Hz, supports 180 Hz".to_string()].into();
        save_at(&file, &keys);
        assert_eq!(load_at(&file), keys);
        std::fs::write(&file, "{ not json").unwrap();
        assert!(load_at(&file).is_empty(), "a broken file must not crash the app");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_changed_situation_is_not_hidden() {
        use crate::findings::{Finding, Severity::Warning};
        let at_144 = Finding::new("refresh_DISPLAY1", Warning, "Display", "DISPLAY1 at 144 Hz, supports 180 Hz");
        let at_60 = Finding::new("refresh_DISPLAY1", Warning, "Display", "DISPLAY1 at 60 Hz, supports 180 Hz");
        let marked: BTreeSet<String> = [at_144.key()].into();
        assert!(marked.contains(&at_144.key()));
        assert!(!marked.contains(&at_60.key()), "dropping to 60 Hz must show up again");
    }
}

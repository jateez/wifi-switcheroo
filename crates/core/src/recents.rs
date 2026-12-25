//! Recently and frequently focused foreground apps, recorded by the agent so
//! the settings window can suggest the user's real everyday apps immediately.

use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};
use std::{fs, io};

use serde::{Deserialize, Serialize};

use crate::config::without_versions;

const MAX_RECENT_APPS: usize = 40;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct RecentApps {
    #[serde(rename = "app")]
    pub entries: Vec<RecentApp>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecentApp {
    pub path: String,
    pub uses: u32,
    pub last_seen: u64,
}

impl RecentApps {
    pub fn load(path: &Path) -> io::Result<Self> {
        match fs::read_to_string(path) {
            Ok(text) => toml::from_str(&text).map_err(io::Error::other),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e),
        }
    }

    pub fn save(&self, path: &Path) -> io::Result<()> {
        let text = toml::to_string_pretty(self).map_err(io::Error::other)?;
        if let Some(folder) = path.parent() {
            fs::create_dir_all(folder)?;
        }
        let temporary = path.with_extension("toml.tmp");
        fs::write(&temporary, text)?;
        fs::rename(&temporary, path)
    }

    /// Records a foreground app activation at the current Unix timestamp.
    pub fn record_now(&mut self, path: &str) {
        let now = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
        self.record(path, now);
    }

    pub fn record(&mut self, path: &str, now_secs: u64) {
        let key = without_versions(path);
        if let Some(entry) = self.entries.iter_mut().find(|e| without_versions(&e.path) == key) {
            entry.path = path.to_owned();
            entry.uses = entry.uses.saturating_add(1);
            entry.last_seen = entry.last_seen.max(now_secs);
        } else {
            self.entries.push(RecentApp { path: path.to_owned(), uses: 1, last_seen: now_secs });
        }
        // Sort most-used and most-recent first.
        self.entries
            .sort_by(|a, b| b.uses.cmp(&a.uses).then_with(|| b.last_seen.cmp(&a.last_seen)));
        self.entries.truncate(MAX_RECENT_APPS);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn records_deduplicates_versioned_paths_and_ranks_by_use() {
        let mut recents = RecentApps::default();
        recents.record(r"C:\Users\me\AppData\Local\Discord\app-1.0.9\Discord.exe", 100);
        recents.record(r"C:\Program Files\Zed\Zed.exe", 110);
        recents.record(r"C:\Users\me\AppData\Local\Discord\app-1.0.10\Discord.exe", 120);

        assert_eq!(recents.entries.len(), 2);
        assert_eq!(recents.entries[0].uses, 2);
        assert!(recents.entries[0].path.contains("1.0.10"));
        assert_eq!(recents.entries[1].uses, 1);
    }

    #[test]
    fn caps_entries_and_round_trips() {
        let mut recents = RecentApps::default();
        for i in 0..60u64 {
            let a = (b'a' + (i / 26) as u8) as char;
            let b = (b'a' + (i % 26) as u8) as char;
            recents.record(&format!(r"C:\Apps\App{a}{b}\app{a}{b}.exe"), i);
        }
        assert_eq!(recents.entries.len(), MAX_RECENT_APPS);

        let folder =
            std::env::temp_dir().join(format!("switcheroo-recents-{}", std::process::id()));
        let path = folder.join("recent_apps.toml");
        recents.save(&path).unwrap();
        assert_eq!(RecentApps::load(&path).unwrap(), recents);
        fs::remove_dir_all(&folder).unwrap();
    }
}

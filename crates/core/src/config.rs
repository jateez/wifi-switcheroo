//! The settings file.

use std::path::Path;
use std::time::Duration;
use std::{fs, io};

use serde::{Deserialize, Serialize};

const MIN_CHECK_SECONDS: u64 = 5;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Appearance {
    #[default]
    System,
    Light,
    Dark,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    /// Keep checking the network while a paired app stays in front.
    pub periodic_check: bool,
    pub check_every_seconds: u64,
    pub appearance: Appearance,
    #[serde(rename = "rule")]
    pub rules: Vec<Rule>,
}

/// Pairs one app with one saved Wi-Fi network.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rule {
    /// Path of the program.
    pub app: String,
    /// Name of the saved Wi-Fi network.
    pub network: String,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            periodic_check: true,
            check_every_seconds: 30,
            appearance: Appearance::System,
            rules: Vec::new(),
        }
    }
}

impl Config {
    /// Reads the settings, or returns the defaults if the file does not exist yet.
    pub fn load(path: &Path) -> io::Result<Self> {
        match fs::read_to_string(path) {
            Ok(text) => toml::from_str(&text).map_err(io::Error::other),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e),
        }
    }

    /// Writes to a temporary file first, so a crash cannot leave a half-written one.
    pub fn save(&self, path: &Path) -> io::Result<()> {
        let text = toml::to_string_pretty(self).map_err(io::Error::other)?;
        if let Some(folder) = path.parent() {
            fs::create_dir_all(folder)?;
        }
        let temporary = path.with_extension("toml.tmp");
        fs::write(&temporary, text)?;
        fs::rename(&temporary, path)
    }

    pub fn check_interval(&self) -> Duration {
        Duration::from_secs(self.check_every_seconds.max(MIN_CHECK_SECONDS))
    }

    /// The network paired with this app, if any.
    pub fn network_for(&self, app: &str) -> Option<&str> {
        let app = without_versions(app);
        self.rules
            .iter()
            .find(|rule| without_versions(&rule.app) == app)
            .map(|rule| rule.network.as_str())
    }
}

/// Lowercases a path and replaces each run of digits and dots with `#`.
///
/// Many apps have their version in the path (`app-1.0.9\Discord.exe`), so an
/// exact comparison would break the rule on every update.
fn without_versions(path: &str) -> String {
    let mut result = String::with_capacity(path.len());
    let mut chars = path.chars().peekable();
    while let Some(c) = chars.next() {
        if c.is_ascii_digit() {
            while chars.next_if(|c| c.is_ascii_digit() || *c == '.').is_some() {}
            result.push('#');
        } else {
            result.extend(c.to_lowercase());
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config(app: &str) -> Config {
        Config {
            rules: vec![Rule { app: app.into(), network: "Office".into() }],
            ..Config::default()
        }
    }

    #[test]
    fn matches_regardless_of_case() {
        let config = config(r"C:\Apps\Mail.exe");
        assert_eq!(config.network_for(r"c:\apps\MAIL.EXE"), Some("Office"));
        assert_eq!(config.network_for(r"C:\Other\Mail.exe"), None);
    }

    #[test]
    fn still_matches_after_an_update() {
        let config = config(r"C:\Discord\app-1.0.9\Discord.exe");
        assert_eq!(config.network_for(r"C:\Discord\app-1.0.10\Discord.exe"), Some("Office"));
        assert_eq!(config.network_for(r"C:\Discord\app-1.0.9\Update.exe"), None);
    }

    #[test]
    fn survives_a_round_trip_to_disk() {
        let folder = std::env::temp_dir().join(format!("switcheroo-test-{}", std::process::id()));
        let path = folder.join("config.toml");
        assert_eq!(Config::load(&path).unwrap(), Config::default());

        let saved = Config {
            periodic_check: false,
            appearance: Appearance::Dark,
            ..config(r"C:\Apps\Mail.exe")
        };
        saved.save(&path).unwrap();
        saved.save(&path).unwrap(); // overwriting works too
        assert_eq!(Config::load(&path).unwrap(), saved);

        fs::write(&path, "check_every_seconds = 60").unwrap();
        let partial = Config::load(&path).unwrap();
        assert!(partial.periodic_check);
        assert_eq!(partial.check_every_seconds, 60);
        assert_eq!(partial.appearance, Appearance::System);

        fs::write(&path, "not toml at all").unwrap();
        assert!(Config::load(&path).is_err());
        fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn interval_has_a_floor() {
        let config = Config { check_every_seconds: 0, ..Config::default() };
        assert_eq!(config.check_interval(), Duration::from_secs(5));
    }
}

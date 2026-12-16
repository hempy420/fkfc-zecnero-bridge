//! FKFC: the settings that can change while the bridge runs (from the
//! screen's settings page), and the configuration they are written back to.

use std::path::PathBuf;
use std::sync::RwLock;

use crate::config::Config;

/// The settings sessions read on every share, behind one lock.
#[derive(Clone, Debug, PartialEq)]
pub struct Settings {
    /// Auto-tune on.
    pub var_diff: bool,
    /// Auto-tune aim.
    pub shares_per_minute: f64,
    /// Start difficulty for a new rig.
    pub start_share_difficulty: u64,
    /// Lowest auto-tune difficulty.
    pub min_share_difficulty: u64,
    /// Fixed share difficulty for everyone (auto-tune off).
    pub share_difficulty: Option<u64>,
    /// Network target for everyone.
    pub solo_difficulty: bool,
    /// 24 h share counts.
    pub rolling_stats: bool,
    /// Drop disconnected rigs from the table.
    pub remove_disconnected: bool,
    /// Colours on screen.
    pub color: bool,
    /// Developer fee percent (applies at the next start).
    pub dev_fee_percent: f64,
}

/// The live settings and where to save them.
#[derive(Debug)]
pub struct Live {
    settings: RwLock<Settings>,
    config: RwLock<Config>,
    /// The file `W` writes, if the bridge was started with one.
    pub path: Option<PathBuf>,
}

/// Whether colour is wanted for `setting` ("auto", "true", "false").
pub fn color_wanted(setting: &str, terminal: bool) -> bool {
    match setting.trim().to_ascii_lowercase().as_str() {
        "true" | "yes" | "on" | "1" => true,
        "false" | "no" | "off" | "0" => false,
        _ => terminal && std::env::var_os("NO_COLOR").is_none(),
    }
}

impl Live {
    /// From the configuration the bridge started with.
    pub fn new(config: &Config, path: Option<PathBuf>, terminal: bool) -> Self {
        let settings = Settings {
            var_diff: config.stratum.var_diff,
            shares_per_minute: config.stratum.shares_per_minute,
            start_share_difficulty: config.stratum.start_share_difficulty,
            min_share_difficulty: config.stratum.min_share_difficulty,
            share_difficulty: config.stratum.share_difficulty,
            solo_difficulty: config.mining.solo_difficulty,
            rolling_stats: config.display.rolling_stats,
            remove_disconnected: config.display.remove_disconnected,
            color: color_wanted(&config.display.color, terminal),
            dev_fee_percent: config.mining.dev_fee_percent,
        };
        Self {
            settings: RwLock::new(settings),
            config: RwLock::new(config.clone()),
            path,
        }
    }

    /// A copy of the settings.
    pub fn get(&self) -> Settings {
        self.settings
            .read()
            .expect("settings lock is never poisoned")
            .clone()
    }

    /// Changes the settings.
    pub fn update(&self, change: impl FnOnce(&mut Settings)) {
        let mut settings = self.settings.write().expect("settings lock is never poisoned");
        change(&mut settings);
    }

    /// The configuration with the live settings in it.
    pub fn config(&self) -> Config {
        let s = self.get();
        let mut config = self.config.read().expect("config lock is never poisoned").clone();
        config.stratum.var_diff = s.var_diff;
        config.stratum.shares_per_minute = s.shares_per_minute;
        config.stratum.start_share_difficulty = s.start_share_difficulty;
        config.stratum.min_share_difficulty = s.min_share_difficulty;
        config.stratum.share_difficulty = s.share_difficulty;
        config.mining.solo_difficulty = s.solo_difficulty;
        config.mining.dev_fee_percent = s.dev_fee_percent;
        config.display.rolling_stats = s.rolling_stats;
        config.display.remove_disconnected = s.remove_disconnected;
        config.display.color = if s.color { "true" } else { "false" }.to_string();
        config
    }

    /// Writes the configuration with the live settings to [`Self::path`]:
    /// mode 0600, the old file kept once as `.bak`.
    pub fn save(&self) -> Result<PathBuf, String> {
        let path = self
            .path
            .clone()
            .ok_or_else(|| "no config file path (start with --config FILE)".to_string())?;
        let body = toml::to_string_pretty(&self.config())
            .map_err(|e| format!("could not write the settings: {e}"))?;
        let text = format!(
            "# Written by fkfc-zecnero-bridge from its settings screen.\n\
             # `fkfc-zecnero-bridge generate` prints every setting with what it does.\n\n{body}"
        );

        if path.exists() {
            let mut backup = path.clone().into_os_string();
            backup.push(".bak");
            std::fs::copy(&path, &backup).map_err(|e| format!("could not keep the old file: {e}"))?;
        }

        let tmp = path.with_extension("tmp");
        write_private(&tmp, &text).map_err(|e| format!("could not write {}: {e}", tmp.display()))?;
        std::fs::rename(&tmp, &path).map_err(|e| format!("could not replace {}: {e}", path.display()))?;
        Ok(path)
    }
}

#[cfg(unix)]
fn write_private(path: &std::path::Path, text: &str) -> std::io::Result<()> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(path)?;
    file.write_all(text.as_bytes())
}

#[cfg(not(unix))]
fn write_private(path: &std::path::Path, text: &str) -> std::io::Result<()> {
    std::fs::write(path, text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colour_follows_the_setting_and_the_terminal() {
        assert!(color_wanted("true", false));
        assert!(!color_wanted("false", true));
        assert!(!color_wanted("auto", false));
    }

    #[test]
    fn saved_settings_read_back_as_the_same_config() {
        let dir = std::env::temp_dir().join(format!("fkfc-live-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("bridge.toml");

        let live = Live::new(&Config::default(), Some(path.clone()), false);
        live.update(|s| {
            s.var_diff = false;
            s.share_difficulty = Some(5000);
        });
        live.save().unwrap();
        live.save().unwrap();

        let read = Config::load(&path).unwrap();
        assert_eq!(read, live.config());
        assert!(!read.stratum.var_diff);
        assert!(dir.join("bridge.toml.bak").exists());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }
}

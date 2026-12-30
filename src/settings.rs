//! 利用者が設定画面で変える項目。

use crate::scope::Rules;
use serde::{Deserialize, Serialize};
use std::fs;
use std::io;
use std::path::Path;

/// 更新の間隔に選べる最短の分数。
pub const SHORTEST_INTERVAL: u32 = 1;

/// 更新の間隔に選べる最長の分数（1 日）。
pub const LONGEST_INTERVAL: u32 = 1440;

/// 設定のすべての項目。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// 検索する場所と除外するもの。
    pub rules: Rules,
    /// C: などの固定ドライブの索引を更新する間隔（分）。
    pub local_interval: u32,
    /// Google ドライブなど、ほかのドライブの索引を更新する間隔（分）。
    pub other_interval: u32,
    /// 検索バーを開くキー。
    pub hotkey: Hotkey,
}

/// ショートカットキー。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Hotkey {
    /// 修飾キー（`RegisterHotKey` の値）。
    pub modifiers: u32,
    /// 仮想キーコード。
    pub key: u32,
}

impl Default for Settings {
    fn default() -> Self {
        let list = |items: &[&str]| items.iter().map(|s| s.to_string()).collect();
        Settings {
            rules: Rules {
                roots: list(&["C:\\", "D:\\", "G:\\マイドライブ"]),
                folder_names: list(&[
                    "node_modules",
                    ".git",
                    ".svn",
                    "$RECYCLE.BIN",
                    "System Volume Information",
                    "__pycache__",
                    ".venv",
                    "AppData",
                    "target",
                    "out",
                    "dist",
                    "obj",
                ]),
                folder_paths: list(&["C:\\Windows", "C:\\ProgramData", "D:\\cache", "D:\\caches"]),
                extensions: list(&["pyc", "pyi", "obj", "pdb", "tmp", "manifest", "mui", "cat"]),
            },
            local_interval: 20,
            other_interval: 60,
            hotkey: Hotkey {
                modifiers: 1,
                key: 0x20,
            },
        }
    }
}

impl Settings {
    /// 設定の読み込み。
    ///
    /// ファイルがなければ初期値を返し、読めない場合はエラーを返す。
    pub fn load(path: &Path) -> io::Result<Self> {
        let text = match fs::read_to_string(path) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Settings::default()),
            text => text?,
        };
        let mut settings: Settings = toml::from_str(&text).map_err(io::Error::other)?;
        for interval in [&mut settings.local_interval, &mut settings.other_interval] {
            *interval = (*interval).clamp(SHORTEST_INTERVAL, LONGEST_INTERVAL);
        }
        Ok(settings)
    }

    /// 設定の保存。
    pub fn save(&self, path: &Path) -> io::Result<()> {
        let working = path.with_extension("new");
        fs::write(&working, toml::to_string(self).map_err(io::Error::other)?)?;
        fs::rename(working, path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn set_2_saved_settings_come_back() {
        let path = std::env::temp_dir().join(format!("rapiq-settings-{}.toml", std::process::id()));
        assert_eq!(Settings::load(&path).unwrap(), Settings::default());
        let mut settings = Settings {
            local_interval: 5,
            ..Settings::default()
        };
        settings.rules.extensions.push("bak".into());
        settings.save(&path).unwrap();
        assert_eq!(Settings::load(&path).unwrap(), settings);
        fs::write(&path, "local_interval = 0").unwrap();
        let loaded = Settings::load(&path).unwrap();
        assert_eq!(
            loaded,
            Settings {
                local_interval: 1,
                ..Settings::default()
            }
        );
        fs::write(&path, "local_interval = \"x\"").unwrap();
        assert!(Settings::load(&path).is_err());
        fs::remove_file(&path).unwrap();
    }
}

//! 検索バーから開いたものの履歴。

use serde::{Deserialize, Serialize};
use std::fs::{self, File};
use std::io::{self, Write};
use std::path::Path;

const LIMIT: usize = 500;
const HALF_LIFE_DAYS: f64 = 14.0;
const DAY: f64 = 86_400.0;

/// 開いたもの 1 件。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Opened {
    path: String,
    weight: f64,
    last: u64,
}

/// 開いたものの履歴。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct History {
    opened: Vec<Opened>,
    /// 保存先に、読めなかったファイルが残っているかどうか。
    #[serde(skip)]
    is_unread: bool,
}

impl History {
    /// 履歴の読み込み。
    ///
    /// ファイルがないか、読めない場合は空の履歴を返す。
    pub fn load(path: &Path) -> Self {
        let text = match fs::read_to_string(path) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => return History::default(),
            text => text,
        };
        let history = text.and_then(|text| toml::from_str(&text).map_err(io::Error::other));
        history.unwrap_or_else(|_| History {
            is_unread: true,
            ..History::default()
        })
    }

    /// 履歴の保存。
    ///
    /// 読み込みで読めなかったファイルは、拡張子を `bad.toml` に変えて残す。
    /// 残せない場合は、保存せずにエラーを返す。
    pub fn save(&mut self, path: &Path) -> io::Result<()> {
        if self.is_unread && path.try_exists()? {
            fs::rename(path, path.with_extension("bad.toml"))?;
        }
        self.is_unread = false;
        let working = path.with_extension("new");
        let mut file = File::create(&working)?;
        file.write_all(toml::to_string(self).map_err(io::Error::other)?.as_bytes())?;
        file.sync_all()?;
        drop(file);
        fs::rename(working, path)
    }

    /// 開いたことの記録。
    ///
    /// `now` は 1970 年からの秒数とする。
    pub fn record(&mut self, path: &str, now: u64) {
        let weight = match self.opened.iter().position(|o| o.path == path) {
            Some(at) => weight_at(&self.opened.remove(at), now),
            None => 0.0,
        };
        self.opened.push(Opened {
            path: path.to_owned(),
            weight: weight + 1.0,
            last: now,
        });
        if self.opened.len() > LIMIT {
            self.opened
                .sort_by(|a, b| weight_at(b, now).total_cmp(&weight_at(a, now)));
            self.opened.truncate(LIMIT);
        }
    }

    /// 開いたもののパスの、回数が多く新しい順の一覧。
    pub fn ranked(&self, now: u64) -> Vec<&str> {
        let mut opened: Vec<&Opened> = self.opened.iter().collect();
        opened.sort_by(|a, b| weight_at(b, now).total_cmp(&weight_at(a, now)));
        opened.into_iter().map(|o| o.path.as_str()).collect()
    }

    /// 開いたもののうち、ドライブの中にあるもののパス。
    pub fn paths_in(&self, drive: &str) -> Vec<String> {
        self.opened
            .iter()
            .filter(|o| starts_with_drive(&o.path, drive))
            .map(|o| o.path.clone())
            .collect()
    }
}

/// 時間の経過で減らした、開いた回数の重み。
fn weight_at(opened: &Opened, now: u64) -> f64 {
    let days = now.saturating_sub(opened.last) as f64 / DAY;
    opened.weight * 0.5f64.powf(days / HALF_LIFE_DAYS)
}

/// パスがドライブの中を指すかの判定。
pub fn starts_with_drive(path: &str, drive: &str) -> bool {
    path.get(..drive.len())
        .is_some_and(|head| head.eq_ignore_ascii_case(drive))
}

#[cfg(test)]
mod tests {
    use super::*;

    const START: u64 = 1_800_000_000;

    #[test]
    fn fnd_3_orders_by_count_and_recency() {
        let mut history = History::default();
        for _ in 0..3 {
            history.record("often", START);
        }
        history.record("once", START + 10);
        assert_eq!(history.ranked(START + 20), ["often", "once"]);
        let later = START + 90 * DAY as u64;
        history.record("recent", later);
        assert_eq!(history.ranked(later), ["recent", "often", "once"]);
    }

    #[test]
    fn keeps_a_bounded_number() {
        let mut history = History::default();
        for n in 0..LIMIT + 5 {
            history.record(&n.to_string(), START + n as u64);
        }
        assert_eq!(history.ranked(START + 1000).len(), LIMIT);
        assert_eq!(history.ranked(START + 1000)[0], (LIMIT + 4).to_string());
    }

    #[test]
    fn survives_a_restart() {
        let path = std::env::temp_dir().join(format!("alcedo-history-{}.toml", std::process::id()));
        let mut history = History::default();
        history.record("C:\\営業\\見積.xlsx", START);
        history.save(&path).unwrap();
        assert_eq!(History::load(&path), history);
        fs::remove_file(&path).unwrap();
        assert_eq!(History::load(&path), History::default());
    }

    #[test]
    fn fnd_14_a_broken_history_is_kept_under_another_name() {
        let folder = std::env::temp_dir().join(format!("alcedo-broken-{}", std::process::id()));
        fs::create_dir_all(&folder).unwrap();
        let (path, kept) = (folder.join("history.toml"), folder.join("history.bad.toml"));
        fs::write(&path, "[[opened]]\npath = ").unwrap();
        let mut history = History::load(&path);
        history.record("C:\\a.txt", START);

        fs::create_dir(&kept).unwrap();
        assert!(history.save(&path).is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), "[[opened]]\npath = ");

        fs::remove_dir(&kept).unwrap();
        history.save(&path).unwrap();
        history.save(&path).unwrap();
        let (left, loaded) = (fs::read_to_string(&kept), History::load(&path));
        fs::remove_dir_all(&folder).unwrap();
        assert_eq!(left.unwrap(), "[[opened]]\npath = ");
        assert_eq!(loaded.ranked(START), ["C:\\a.txt"]);
    }
}

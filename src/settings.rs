//! 利用者が変える設定の項目。

use crate::google::MY_DRIVE;
use crate::scope::Rules;
use serde::{Deserialize, Deserializer, Serialize};
use std::fs::{self, File};
use std::io::{self, Write};
use std::ops::RangeInclusive;
use std::path::Path;

/// 更新の間隔に選べる最短の分数。
pub const SHORTEST_INTERVAL: u32 = 1;

/// 更新の間隔に選べる最長の分数（1 日）。
pub const LONGEST_INTERVAL: u32 = 1440;

/// 一度に見せる結果に選べる最小の件数。
pub const FEWEST_ROWS: u32 = 3;

/// 一度に見せる結果に選べる最大の件数。
pub const MOST_ROWS: u32 = 30;

/// 検索バーを閉じている間の CPU の上限に選べる最小の割合（%）。
pub const LOWEST_CPU: i64 = 1;

/// 検索バーを閉じている間の CPU の上限に選べる最大の割合（%）。
pub const HIGHEST_CPU: i64 = 100;

/// 結果の隙間に選べる最大の幅（拡大率 100% での画素数）。
pub const WIDEST_GAP: u32 = 40;

/// 入力してから検索を始めるまでの時間に選べる最長のミリ秒数。
pub const LONGEST_DELAY: u32 = 1000;

/// 検索バーの文字に選べる大きさ（1/10 ポイント）。
pub const BAR_SIZES: RangeInclusive<u32> = 100..=300;

/// 一覧の名前の文字に選べる大きさ（1/10 ポイント）。
pub const LIST_SIZES: RangeInclusive<u32> = 80..=200;

/// 文字の種類の初期値。
pub const FACE: &str = "Yu Gothic UI";

/// C: などの固定ドライブの変更を、索引に反映する方法。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Reflect {
    /// 変更を検知して、まとめて反映する。
    #[default]
    Detect,
    /// 一定の間隔で反映する。
    Interval,
}

/// 検索バーを閉じる操作。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CloseAfter {
    /// 結果へのすべての操作。
    #[default]
    Any,
    /// 開く操作だけ。
    Open,
    /// なし。
    Never,
}

impl CloseAfter {
    /// 操作の後に閉じるかの判定。`opens` は開く操作かどうかとする。
    pub fn closes(self, opens: bool) -> bool {
        match self {
            CloseAfter::Any => true,
            CloseAfter::Open => opens,
            CloseAfter::Never => false,
        }
    }
}

/// 画面の配色。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Color {
    /// Windows の設定に合わせる。
    #[default]
    System,
    /// ライトモード。
    Light,
    /// ダークモード。
    Dark,
}

/// 検索バーを出すモニタ。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Monitor {
    /// マウスポインターのあるモニタ。
    #[default]
    Pointer,
    /// プライマリモニタ。
    Primary,
}

impl Monitor {
    /// 検索バーを出すモニタに含まれる座標。`pointer` はマウスポインターの座標とする。
    pub fn point(self, pointer: (i32, i32)) -> (i32, i32) {
        match self {
            Monitor::Pointer => pointer,
            Monitor::Primary => (0, 0),
        }
    }
}

/// 範囲外の値も受け取る、0 以上の整数の読み取り。
fn whole<'de, D: Deserializer<'de>>(from: D) -> Result<u32, D::Error> {
    Ok(i64::deserialize(from)?.clamp(0, u32::MAX.into()) as u32)
}

/// 文字の種類と大きさ。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Font {
    /// フォントの名前。
    pub face: String,
    /// 大きさ（1/10 ポイント）。
    #[serde(deserialize_with = "whole")]
    pub size: u32,
}

impl Font {
    /// 検索バーの文字の初期値。
    pub fn bar() -> Self {
        Font {
            face: FACE.to_owned(),
            size: 165,
        }
    }

    /// 一覧の名前の文字の初期値。
    pub fn list() -> Self {
        Font {
            face: FACE.to_owned(),
            size: 120,
        }
    }

    /// 拡大率 100% での高さ（画素数）。
    pub fn height(&self) -> i32 {
        (self.size as i32 * 96 + 360) / 720
    }
}

/// 設定のすべての項目。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// 検索する場所と除外するもの。
    pub rules: Rules,
    /// C: などの固定ドライブの変更を反映する方法。
    pub reflect: Reflect,
    /// 変更の検知に使う CPU の平均の上限（PC 全体に対する %）。
    pub idle_cpu_limit: i64,
    /// C: などの固定ドライブの索引を更新する間隔（分）。
    #[serde(deserialize_with = "whole")]
    pub local_interval: u32,
    /// Google ドライブなど、ほかのドライブの索引を更新する間隔（分）。
    #[serde(deserialize_with = "whole")]
    pub other_interval: u32,
    /// 検索バーを閉じる操作。
    pub close_after: CloseAfter,
    /// ほかのウィンドウへ移ったときに検索バーを閉じるかどうか。
    pub close_on_blur: bool,
    /// スクロールせずに見せる結果の件数。
    #[serde(deserialize_with = "whole")]
    pub visible_rows: u32,
    /// 結果の隙間（拡大率 100% での画素数）。
    #[serde(deserialize_with = "whole")]
    pub row_gap: u32,
    /// 最後に入力してから検索を始めるまでの時間（ミリ秒）。
    #[serde(deserialize_with = "whole")]
    pub search_delay: u32,
    /// 検索条件の下線に、種類を示す小さな文字を添えるかどうか。
    pub show_marks: bool,
    /// 検索バーの文字。
    pub bar_font: Font,
    /// 一覧の名前の文字。
    pub list_font: Font,
    /// 画面の配色。
    pub color: Color,
    /// 検索バーを出すモニタ。
    pub monitor: Monitor,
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
                    "bower_components",
                    ".pnpm-store",
                    ".next",
                    ".nuxt",
                    ".svelte-kit",
                    ".parcel-cache",
                    ".turbo",
                    ".git",
                    ".svn",
                    "$RECYCLE.BIN",
                    "System Volume Information",
                    "__pycache__",
                    ".venv",
                    "venv",
                    "site-packages",
                    ".eggs",
                    ".tox",
                    ".nox",
                    ".mypy_cache",
                    ".pytest_cache",
                    ".ruff_cache",
                    ".ipynb_checkpoints",
                    ".gradle",
                    ".m2",
                    ".rustup",
                    ".vs",
                    "CMakeFiles",
                    "AppData",
                    "target",
                    "out",
                    "dist",
                    "obj",
                ]),
                folder_paths: list(&["C:\\Windows", "C:\\ProgramData", "D:\\cache", "D:\\caches"]),
                extensions: list(&[
                    "pyc",
                    "pyo",
                    "pyi",
                    "class",
                    "obj",
                    "o",
                    "pdb",
                    "idb",
                    "ilk",
                    "iobj",
                    "ipdb",
                    "pch",
                    "gch",
                    "exp",
                    "tlog",
                    "lastbuildstate",
                    "suo",
                    "rlib",
                    "rmeta",
                    "tsbuildinfo",
                    "wbk",
                    "xlk",
                    "laccdb",
                    "ldb",
                    "tmp",
                    "manifest",
                    "mui",
                    "cat",
                ]),
                file_names: list(&[
                    "~$*",
                    ".~lock.*#",
                    "Thumbs.db",
                    "desktop.ini",
                    ".DS_Store",
                    "*.js.map",
                    "*.css.map",
                ]),
            },
            reflect: Reflect::default(),
            idle_cpu_limit: LOWEST_CPU,
            local_interval: 20,
            other_interval: 60,
            close_after: CloseAfter::default(),
            close_on_blur: true,
            visible_rows: 10,
            row_gap: 10,
            search_delay: 100,
            show_marks: true,
            bar_font: Font::bar(),
            list_font: Font::list(),
            color: Color::default(),
            monitor: Monitor::default(),
            hotkey: Hotkey {
                modifiers: 1,
                key: 0x20,
            },
        }
    }
}

impl Settings {
    /// 初めて起動したときの設定。
    ///
    /// `google` は見つけた Google ドライブのドライブ名（例：`G:`）、`home` は利用者のフォルダーとする。
    pub fn initial(google: Option<&str>, home: Option<&str>) -> Self {
        let mut settings = Settings::default();
        if let Some(drive) = google {
            settings.rules.roots.pop();
            settings.rules.roots.push(format!("{drive}\\{MY_DRIVE}"));
        }
        if let Some(home) = home {
            let places = ["go\\pkg\\mod", ".cargo\\registry", ".cargo\\git"];
            let paths = places.map(|place| format!("{home}\\{place}"));
            settings.rules.folder_paths.extend(paths);
        }
        settings
    }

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
        settings.idle_cpu_limit = settings.idle_cpu_limit.clamp(LOWEST_CPU, HIGHEST_CPU);
        settings.visible_rows = settings.visible_rows.clamp(FEWEST_ROWS, MOST_ROWS);
        settings.row_gap = settings.row_gap.min(WIDEST_GAP);
        settings.search_delay = settings.search_delay.min(LONGEST_DELAY);
        for (font, sizes) in [
            (&mut settings.bar_font, BAR_SIZES),
            (&mut settings.list_font, LIST_SIZES),
        ] {
            font.size = font.size.clamp(*sizes.start(), *sizes.end());
        }
        Ok(settings)
    }

    /// 設定の保存。
    ///
    /// ディスクへ書き切ってから置き換えるため、途中で電源が切れても、前か後の設定が残る。
    pub fn save(&self, path: &Path) -> io::Result<()> {
        let working = path.with_extension("new");
        let text = toml::to_string(self).map_err(io::Error::other)?;
        let mut file = File::create(&working)?;
        file.write_all(text.as_bytes())?;
        file.sync_all()?;
        drop(file);
        fs::rename(working, path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::normalize::normalize;
    use crate::scope::{Folder, Scope};

    #[test]
    fn fnt_1_fnt_4_reads_sizes_within_range() {
        let folder = std::env::temp_dir().join(format!("alcedo-fonts-{}", std::process::id()));
        fs::create_dir_all(&folder).unwrap();
        let path = folder.join("settings.toml");
        let read = |text: &str| {
            fs::write(&path, text).unwrap();
            let settings = Settings::load(&path).unwrap();
            (settings.bar_font, settings.list_font)
        };
        let fonts = |bar: u32, list: u32| {
            let text = format!(
                "[bar_font]\nface = \"Meiryo\"\nsize = {bar}\n[list_font]\nface = \"Arial\"\nsize = {list}\n"
            );
            let (bar, list) = read(&text);
            assert_eq!((&*bar.face, &*list.face), ("Meiryo", "Arial"));
            (bar.size, list.size)
        };
        assert_eq!(read("row_gap = 5\n"), (Font::bar(), Font::list()));
        assert_eq!(fonts(99, 79), (100, 80));
        assert_eq!(fonts(100, 80), (100, 80));
        assert_eq!(fonts(300, 200), (300, 200));
        assert_eq!(fonts(301, 201), (300, 200));
        fs::remove_dir_all(&folder).unwrap();
        assert_eq!((Font::bar().height(), Font::list().height()), (22, 16));
    }

    #[test]
    fn fnt_1_set_16_out_of_range_numbers_are_limited() {
        let folder = std::env::temp_dir().join(format!("alcedo-numbers-{}", std::process::id()));
        fs::create_dir_all(&folder).unwrap();
        let path = folder.join("settings.toml");
        let text = "local_interval = -1\nsearch_delay = 5000000000\n[bar_font]\nface = \"Meiryo\"\nsize = -1\n";
        fs::write(&path, text).unwrap();
        let settings = Settings::load(&path).unwrap();
        fs::remove_dir_all(&folder).unwrap();
        assert_eq!(settings.bar_font.size, *BAR_SIZES.start());
        assert_eq!((settings.search_delay, settings.local_interval), (1000, 1));
    }

    #[test]
    fn ggl_5_starts_with_the_mounted_google_drive() {
        let roots = |google| Settings::initial(google, None).rules.roots;
        assert_eq!(roots(Some("H:")), ["C:\\", "D:\\", "H:\\マイドライブ"]);
        assert_eq!(roots(None), ["C:\\", "D:\\", "G:\\マイドライブ"]);
    }

    #[test]
    fn exc_8_starts_without_leftovers_of_apps_and_languages() {
        let scope = Scope::new(&Settings::initial(None, Some("C:\\Users\\me")).rules);
        for path in [
            "D:\\app\\node_modules",
            "D:\\app\\.next",
            "C:\\Python\\Lib\\site-packages",
            "D:\\app\\.ruff_cache",
            "D:\\app\\.gradle",
            "D:\\app\\CMakeFiles",
            "D:\\app\\target",
            "C:\\Users\\me\\.rustup",
            "C:\\Users\\me\\.cargo\\registry",
            "C:\\Users\\me\\go\\pkg\\mod",
        ] {
            assert_eq!(scope.place(path), Folder::Dropped, "{path}");
        }
        for path in [
            "C:\\Users\\me\\.cargo\\bin",
            "D:\\app\\build",
            "D:\\app\\bin",
        ] {
            assert!(matches!(scope.place(path), Folder::Inside(_)), "{path}");
        }
        let keeps = |name: &str| scope.keeps_file(scope.place("D:\\資料"), &normalize(name));
        for name in [
            "~$報告.docx",
            "報告.wbk",
            "Thumbs.db",
            "A.class",
            "a.o",
            "a.rlib",
        ] {
            assert!(!keeps(name), "{name}");
        }
        for name in ["報告.docx", "A.java", "a.bak", "a.lib", "地図.map"] {
            assert!(keeps(name), "{name}");
        }
    }

    #[test]
    fn bar_13_opens_on_the_chosen_monitor() {
        assert_eq!(Monitor::Pointer.point((-1500, 300)), (-1500, 300));
        assert_eq!(Monitor::Primary.point((-1500, 300)), (0, 0));
        assert_eq!(Settings::default().monitor, Monitor::Pointer);
    }

    #[test]
    fn cls_1_closes_after_the_chosen_operations() {
        let closes = |after: CloseAfter| [after.closes(true), after.closes(false)];
        assert_eq!(closes(CloseAfter::Any), [true, true]);
        assert_eq!(closes(CloseAfter::Open), [true, false]);
        assert_eq!(closes(CloseAfter::Never), [false, false]);
    }

    #[test]
    fn set_13_the_cpu_limit_stays_in_range() {
        let path = std::env::temp_dir().join(format!("alcedo-cpu-{}.toml", std::process::id()));
        let limit = |text: &str| {
            fs::write(&path, text).unwrap();
            Settings::load(&path).unwrap().idle_cpu_limit
        };
        let limits = [
            "",
            "idle_cpu_limit = -1",
            "idle_cpu_limit = 0",
            "idle_cpu_limit = 30",
            "idle_cpu_limit = 101",
        ]
        .map(limit);
        fs::remove_file(&path).unwrap();
        assert_eq!(limits, [1, 1, 1, 30, 100]);
    }

    #[test]
    fn bar_15_the_delay_starts_at_100_and_stays_in_range() {
        let path = std::env::temp_dir().join(format!("alcedo-delay-{}.toml", std::process::id()));
        let delay = |text: &str| {
            fs::write(&path, text).unwrap();
            Settings::load(&path).unwrap().search_delay
        };
        let delays = [
            "row_gap = 5",
            "search_delay = 0",
            "search_delay = 1000",
            "search_delay = 1001",
        ]
        .map(delay);
        fs::remove_file(&path).unwrap();
        assert_eq!(delays, [100, 0, 1000, 1000]);
    }

    #[test]
    fn idx_12_the_way_to_reflect_changes_is_saved() {
        let path = std::env::temp_dir().join(format!("alcedo-reflect-{}.toml", std::process::id()));
        fs::write(&path, "local_interval = 5").unwrap();
        let mut settings = Settings::load(&path).unwrap();
        let older = settings.reflect;
        settings.reflect = Reflect::Interval;
        settings.save(&path).unwrap();
        let chosen = Settings::load(&path).unwrap().reflect;
        fs::remove_file(&path).unwrap();
        assert_eq!((older, chosen), (Reflect::Detect, Reflect::Interval));
    }

    #[test]
    fn set_2_older_settings_keep_the_behavior() {
        let path = std::env::temp_dir().join(format!("alcedo-older-{}.toml", std::process::id()));
        fs::write(&path, "visible_rows = 99\nrow_gap = 99\nlocal_interval = 5").unwrap();
        let loaded = Settings::load(&path).unwrap();
        fs::write(
            &path,
            "color = \"dark\"\nclose_after = \"open\"\nvisible_rows = 0",
        )
        .unwrap();
        let chosen = Settings::load(&path).unwrap();
        fs::remove_file(&path).unwrap();
        assert_eq!((loaded.visible_rows, loaded.row_gap), (30, 40));
        assert_eq!(
            (loaded.close_after, loaded.close_on_blur),
            (CloseAfter::Any, true)
        );
        assert_eq!(loaded.color, Color::System);
        assert_eq!(
            (chosen.close_after, chosen.color),
            (CloseAfter::Open, Color::Dark)
        );
        assert_eq!((chosen.visible_rows, chosen.row_gap), (3, 10));
    }

    #[test]
    fn set_2_saved_settings_come_back() {
        let path =
            std::env::temp_dir().join(format!("alcedo-settings-{}.toml", std::process::id()));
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

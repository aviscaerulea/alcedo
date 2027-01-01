//! Google ドライブの識別と、検索の対象にする共有ドライブの選択。

use crate::scope::{Rules, parts};
use std::env;
use std::fs;
use std::io;
use std::path::Path;
use windows::Win32::Storage::FileSystem::{GetDriveTypeW, GetLogicalDrives, GetVolumeInformationW};
use windows::Win32::System::WindowsProgramming::DRIVE_FIXED;
use windows::core::HSTRING;

/// マイドライブのフォルダーの名前。
pub const MY_DRIVE: &str = "マイドライブ";

/// 共有ドライブの入るフォルダーの名前。
pub const SHARED_DRIVES: &str = "共有ドライブ";

/// Google ドライブのうち、検索の対象にするもの。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Choice {
    /// マイドライブを検索するかどうか。
    pub my_drive: bool,
    /// 後から増えた共有ドライブも検索するかどうか。
    pub automatic: bool,
    /// 共有ドライブの名前と、検索するかどうか。
    pub shared: Vec<(String, bool)>,
}

/// Google ドライブのドライブ名（例：`G:`）。
///
/// 環境変数 `ALCEDO_GOOGLE_DRIVE` があればその値を（空なら `None`）、なければボリュームの名前から見つけて返す。
pub fn find() -> Option<String> {
    if let Ok(drive) = env::var("ALCEDO_GOOGLE_DRIVE") {
        return Some(drive).filter(|drive| !drive.is_empty());
    }
    // SAFETY: ポインタを渡さない。
    let present = unsafe { GetLogicalDrives() };
    ('A'..='Z')
        .enumerate()
        .filter(|(at, _)| present >> at & 1 == 1)
        .map(|(_, letter)| format!("{letter}:"))
        .find(|drive| label(drive).is_some_and(|label| label.contains("Google Drive")))
}

/// 固定ドライブとして見えるボリュームの名前。
fn label(drive: &str) -> Option<String> {
    let top = HSTRING::from(format!("{drive}\\"));
    let mut name = [0u16; 261];
    // SAFETY: 文字列と受け取り先は呼び出しの間有効である。
    unsafe {
        if GetDriveTypeW(&top) != DRIVE_FIXED {
            return None;
        }
        GetVolumeInformationW(&top, Some(&mut name), None, None, None, None).ok()?;
    }
    let length = name.iter().position(|&unit| unit == 0)?;
    Some(String::from_utf16_lossy(&name[..length]))
}

/// 共有ドライブの名前の一覧。
pub fn shared_drives(drive: &str) -> io::Result<Vec<String>> {
    let mut names = Vec::new();
    let entries = match fs::read_dir(format!("{drive}\\{SHARED_DRIVES}")) {
        Err(e)
            if e.kind() == io::ErrorKind::NotFound && Path::new(&format!("{drive}\\")).is_dir() =>
        {
            return Ok(Vec::new());
        }
        other => other?,
    };
    for entry in entries {
        let entry = entry?;
        if entry.file_type()?.is_dir() {
            names.push(entry.file_name().to_string_lossy().into_owned());
        }
    }
    names.sort();
    Ok(names)
}

impl Choice {
    /// 今の指定からの読み取り。
    ///
    /// `drive` は `G:` のようなドライブ名、`names` は今ある共有ドライブの名前とする。
    /// 指定にだけ残っている共有ドライブも含めて返す。
    pub fn read(rules: &Rules, drive: &str, names: Vec<String>) -> Self {
        let has = |list: &[String], path: &str| list.iter().any(|item| is_same(item, path));
        let whole = has(&rules.roots, drive);
        let is_searched =
            |path: &str| (whole || has(&rules.roots, path)) && !has(&rules.folder_paths, path);
        let shared = format!("{drive}\\{SHARED_DRIVES}");
        let automatic = is_searched(&shared);
        let mut names = names;
        for path in rules.roots.iter().chain(&rules.folder_paths) {
            if let Some(name) = child(path, &shared)
                && !names.iter().any(|known| is_same(known, name))
            {
                names.push(name.to_owned());
            }
        }
        let is_chosen = |name: &str| {
            let path = format!("{shared}\\{name}");
            (automatic || has(&rules.roots, &path)) && !has(&rules.folder_paths, &path)
        };
        Choice {
            my_drive: is_searched(&format!("{drive}\\{MY_DRIVE}")),
            automatic,
            shared: names
                .into_iter()
                .map(|name| {
                    let chosen = is_chosen(&name);
                    (name, chosen)
                })
                .collect(),
        }
    }

    /// 指定への書き込み。
    ///
    /// 共有ドライブの中のフォルダーを指す指定と、ほかのドライブの指定は変えない。
    pub fn write(&self, rules: &mut Rules, drive: &str) {
        let my_drive = format!("{drive}\\{MY_DRIVE}");
        let shared = format!("{drive}\\{SHARED_DRIVES}");
        for list in [&mut rules.roots, &mut rules.folder_paths] {
            list.retain(|path| {
                ![drive, &my_drive, &shared]
                    .iter()
                    .any(|own| is_same(path, own))
                    && child(path, &shared).is_none()
            });
        }
        if self.my_drive {
            rules.roots.push(my_drive);
        }
        if self.automatic {
            rules.roots.push(shared.clone());
        }
        let list = if self.automatic {
            &mut rules.folder_paths
        } else {
            &mut rules.roots
        };
        let differing = self.shared.iter().filter(|(_, on)| *on != self.automatic);
        list.extend(differing.map(|(name, _)| format!("{shared}\\{name}")));
    }

    /// 自動追加の切り替え。
    ///
    /// 有効にしたときは、すべての共有ドライブを検索するものとする。
    pub fn set_automatic(&mut self, automatic: bool) {
        if automatic && !self.automatic {
            self.shared.iter_mut().for_each(|(_, on)| *on = true);
        }
        self.automatic = automatic;
    }
}

/// 同じ場所を指すパスかの判定。
fn is_same(a: &str, b: &str) -> bool {
    parts(a).eq(parts(b))
}

/// `path` が `folder` の直下を指すときの、その名前。
fn child<'p>(path: &'p str, folder: &str) -> Option<&'p str> {
    let (parent, name) = path
        .trim_end_matches(['\\', '/'])
        .rsplit_once(['\\', '/'])?;
    is_same(parent, folder).then_some(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rules(roots: &[&str], paths: &[&str]) -> Rules {
        let list = |items: &[&str]| items.iter().map(|s| s.to_string()).collect();
        Rules {
            roots: list(roots),
            folder_paths: list(paths),
            ..Rules::default()
        }
    }

    fn names() -> Vec<String> {
        ["営業", "開発"].map(str::to_owned).to_vec()
    }

    fn choice(my_drive: bool, automatic: bool, shared: &[(&str, bool)]) -> Choice {
        Choice {
            my_drive,
            automatic,
            shared: shared.iter().map(|(n, on)| (n.to_string(), *on)).collect(),
        }
    }

    #[test]
    fn ggl_1_reads_what_is_searched() {
        let read = |rules| Choice::read(&rules, "H:", names());
        assert_eq!(
            read(rules(
                &["C:\\", "h:\\マイドライブ", "H:\\共有ドライブ\\開発\\"],
                &[]
            )),
            choice(true, false, &[("営業", false), ("開発", true)])
        );
        assert_eq!(
            read(rules(&["H:\\共有ドライブ"], &["H:\\共有ドライブ\\開発"])),
            choice(false, true, &[("営業", true), ("開発", false)])
        );
        assert_eq!(
            read(rules(&["H:\\"], &["H:\\マイドライブ"])),
            choice(false, true, &[("営業", true), ("開発", true)])
        );
        assert_eq!(
            read(rules(
                &["H:\\共有ドライブ\\退会済み", "H:\\共有ドライブ\\開発\\設計"],
                &[]
            )),
            choice(
                false,
                false,
                &[("営業", false), ("開発", false), ("退会済み", true)]
            )
        );
        assert_eq!(
            read(rules(&["h:/マイドライブ", "H:/共有ドライブ/開発/"], &[])),
            choice(true, false, &[("営業", false), ("開発", true)])
        );
        assert_eq!(
            read(rules(&["H:/共有ドライブ"], &["H:/共有ドライブ/開発"])),
            choice(false, true, &[("営業", true), ("開発", false)])
        );
    }

    #[test]
    fn ggl_2_searches_only_the_chosen_ones() {
        let mut rules = rules(
            &["C:\\", "H:\\共有ドライブ", "H:\\共有ドライブ\\開発\\設計"],
            &[
                "C:\\Windows",
                "H:\\共有ドライブ\\営業",
                "H:\\共有ドライブ\\開発\\古い",
            ],
        );
        choice(true, false, &[("営業", true), ("開発", false)]).write(&mut rules, "H:");
        assert_eq!(
            rules.roots,
            [
                "C:\\",
                "H:\\共有ドライブ\\開発\\設計",
                "H:\\マイドライブ",
                "H:\\共有ドライブ\\営業"
            ]
        );
        assert_eq!(
            rules.folder_paths,
            ["C:\\Windows", "H:\\共有ドライブ\\開発\\古い"]
        );
    }

    #[test]
    fn ggl_2_replaces_paths_written_with_slashes() {
        let mut rules = rules(
            &[
                "C:/",
                "H:/マイドライブ",
                "H:/共有ドライブ/開発",
                "H:/共有ドライブ/開発/設計",
            ],
            &["H:/共有ドライブ/営業", "H:/共有ドライブ/開発/古い"],
        );
        choice(false, false, &[("営業", true), ("開発", false)]).write(&mut rules, "H:");
        assert_eq!(
            rules.roots,
            ["C:/", "H:/共有ドライブ/開発/設計", "H:\\共有ドライブ\\営業"]
        );
        assert_eq!(rules.folder_paths, ["H:/共有ドライブ/開発/古い"]);
    }

    #[test]
    fn ggl_3_searches_everything_but_the_unchecked_ones() {
        let mut rules = rules(&["H:\\マイドライブ", "H:\\共有ドライブ\\営業", "D:\\"], &[]);
        let chosen = choice(false, true, &[("営業", true), ("開発", false)]);
        chosen.write(&mut rules, "H:");
        assert_eq!(rules.roots, ["D:\\", "H:\\共有ドライブ"]);
        assert_eq!(rules.folder_paths, ["H:\\共有ドライブ\\開発"]);
        assert_eq!(Choice::read(&rules, "H:", names()), chosen);
    }

    #[test]
    fn ggl_3_a_drive_searched_as_a_whole_is_split() {
        let mut rules = rules(&["H:\\"], &["H:\\マイドライブ"]);
        choice(true, true, &[("営業", true), ("開発", false)]).write(&mut rules, "H:");
        assert_eq!(rules.roots, ["H:\\マイドライブ", "H:\\共有ドライブ"]);
        assert_eq!(rules.folder_paths, ["H:\\共有ドライブ\\開発"]);
    }

    #[test]
    fn ggl_4_switching_keeps_a_sensible_choice() {
        let mut chosen = choice(true, false, &[("営業", false), ("開発", true)]);
        chosen.set_automatic(true);
        assert_eq!(
            chosen,
            choice(true, true, &[("営業", true), ("開発", true)])
        );
        chosen.shared[0].1 = false;
        chosen.set_automatic(false);
        assert_eq!(
            chosen,
            choice(true, false, &[("営業", false), ("開発", true)])
        );
    }

    #[test]
    fn ggl_1_no_shared_drives_is_an_empty_list() {
        let top = std::env::temp_dir().join(format!("alcedo-google-none-{}", std::process::id()));
        fs::create_dir_all(&top).unwrap();
        let found = shared_drives(top.to_str().unwrap());
        fs::remove_dir_all(&top).unwrap();
        assert!(found.unwrap().is_empty());
        assert!(shared_drives(top.to_str().unwrap()).is_err());
    }

    #[test]
    fn ggl_1_lists_only_folders() {
        let top = std::env::temp_dir().join(format!("alcedo-google-{}", std::process::id()));
        for name in ["開発", "営業"] {
            fs::create_dir_all(top.join(SHARED_DRIVES).join(name)).unwrap();
        }
        fs::write(top.join(SHARED_DRIVES).join("desktop.ini"), "").unwrap();
        let found = shared_drives(top.to_str().unwrap());
        fs::remove_dir_all(&top).unwrap();
        assert_eq!(found.unwrap(), names());
        assert!(shared_drives(top.to_str().unwrap()).is_err());
    }
}

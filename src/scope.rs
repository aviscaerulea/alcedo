//! 検索する場所と、除外するものの判定。

use crate::normalize::normalize;
use std::collections::{HashMap, HashSet};

/// 検索する場所と除外の指定。
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Rules {
    /// 検索するドライブかフォルダーのパス。
    pub roots: Vec<String>,
    /// どこにあっても除外するフォルダー名。
    pub folder_names: Vec<String>,
    /// 除外するフォルダーのパス。
    pub folder_paths: Vec<String>,
    /// 除外する拡張子（先頭の `.` は付けても付けなくてもよい）。
    pub extensions: Vec<String>,
    /// 除外するファイル名（`*` は、どんな文字の並びにも当てはまる）。
    pub file_names: Vec<String>,
}

/// フォルダーの扱い。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Folder {
    /// 検索の対象外。
    Dropped,
    /// 対象のフォルダーへ至る途中で、自身は結果に出さない。
    Passage(u32),
    /// 検索の対象。
    Inside(Option<u32>),
}

/// 指定に出てくるパスの木の節。
#[derive(Default)]
struct Node {
    children: HashMap<String, u32>,
    root: bool,
    excluded: bool,
}

/// 除外の判定に使う、指定の検索しやすい形。
pub struct Scope {
    nodes: Vec<Node>,
    folder_names: HashSet<String>,
    extensions: HashSet<String>,
    file_names: Vec<String>,
}

impl Scope {
    /// 指定からの作成。
    pub fn new(rules: &Rules) -> Self {
        let mut scope = Scope {
            nodes: vec![Node::default()],
            folder_names: rules
                .folder_names
                .iter()
                .map(|n| normalize(n.trim()).into_owned())
                .collect(),
            extensions: rules
                .extensions
                .iter()
                .map(|e| normalize(e.trim().trim_start_matches('.')).into_owned())
                .collect(),
            file_names: rules
                .file_names
                .iter()
                .map(|n| normalize(n.trim()).into_owned())
                .collect(),
        };
        for path in &rules.roots {
            let node = scope.insert(path);
            scope.nodes[node].root = true;
        }
        for path in &rules.folder_paths {
            let node = scope.insert(path);
            scope.nodes[node].excluded = true;
        }
        scope
    }

    /// パスの木への追加。
    fn insert(&mut self, path: &str) -> usize {
        let mut at = 0;
        for part in path.split(['\\', '/']).filter(|p| !p.is_empty()) {
            let key = normalize(part).into_owned();
            at = match self.nodes[at].children.get(&key) {
                Some(&next) => next as usize,
                None => {
                    let next = self.nodes.len();
                    self.nodes.push(Node::default());
                    self.nodes[at].children.insert(key, next as u32);
                    next
                }
            };
        }
        at
    }

    /// ドライブ（例：`C:`）の扱い。
    pub fn drive(&self, name: &str) -> Folder {
        self.enter(Some(0), false, &normalize(name))
    }

    /// 子フォルダーの扱い。
    ///
    /// `parent` は親フォルダーの扱い、`name` は正規化したフォルダー名とする。
    pub fn folder(&self, parent: Folder, name: &str) -> Folder {
        match parent {
            Folder::Dropped => Folder::Dropped,
            Folder::Passage(node) => self.enter(Some(node), false, name),
            Folder::Inside(node) => self.enter(node, true, name),
        }
    }

    /// フォルダーのパスの扱い。
    ///
    /// `path` は `G:\共有ドライブ` のように、ドライブ名から書く。
    pub fn place(&self, path: &str) -> Folder {
        let mut parts = path.split('\\').filter(|part| !part.is_empty());
        let drive = self.drive(parts.next().unwrap_or_default());
        parts.fold(drive, |at, part| self.folder(at, &normalize(part)))
    }

    /// 木の節と名前からの、フォルダーの扱いの決定。
    fn enter(&self, node: Option<u32>, inside: bool, name: &str) -> Folder {
        let next = node.and_then(|n| self.nodes[n as usize].children.get(name).copied());
        let (root, excluded) = next.map_or((false, false), |n| {
            let node = &self.nodes[n as usize];
            (node.root, node.excluded)
        });
        if excluded || (!root && self.folder_names.contains(name)) {
            Folder::Dropped
        } else if inside || root {
            Folder::Inside(next)
        } else {
            next.map_or(Folder::Dropped, Folder::Passage)
        }
    }

    /// ファイルが検索の対象かの判定。
    ///
    /// `parent` は親フォルダーの扱い、`name` は正規化したファイル名とする。
    pub fn keeps_file(&self, parent: Folder, name: &str) -> bool {
        matches!(parent, Folder::Inside(_))
            && extension(name).is_none_or(|e| !self.extensions.contains(e))
            && !self.file_names.iter().any(|p| matches_name(p, name))
    }
}

/// ファイル名が、`*` を含む指定に当たるかの判定。
///
/// どちらも正規化した文字列とする。
pub fn matches_name(pattern: &str, name: &str) -> bool {
    let mut parts = pattern.split('*');
    let first = parts.next().unwrap_or_default();
    let Some(mut rest) = name.strip_prefix(first) else {
        return false;
    };
    let Some(last) = parts.next_back() else {
        return rest.is_empty();
    };
    for part in parts {
        let Some(at) = rest.find(part) else {
            return false;
        };
        rest = &rest[at + part.len()..];
    }
    rest.ends_with(last)
}

/// ファイル名の拡張子。
///
/// `.` で始まるだけの名前（例：`.gitignore`）は拡張子なしとして `None` を返す。
pub fn extension(name: &str) -> Option<&str> {
    match name.rfind('.') {
        Some(at) if at > 0 && at + 1 < name.len() => Some(&name[at + 1..]),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn list(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| s.to_string()).collect()
    }

    fn walk(scope: &Scope, path: &str) -> Folder {
        let mut parts = path.split('\\');
        let mut at = scope.drive(parts.next().unwrap());
        for part in parts {
            at = scope.folder(at, &normalize(part));
        }
        at
    }

    #[test]
    fn exc_1_drops_names_paths_and_extensions() {
        let scope = Scope::new(&Rules {
            roots: list(&["C:\\", "D:\\"]),
            folder_names: list(&["node_modules"]),
            folder_paths: list(&["C:\\Windows"]),
            extensions: list(&[".TMP", "obj"]),
            ..Rules::default()
        });
        assert_eq!(walk(&scope, "C:\\Windows\\System32"), Folder::Dropped);
        assert!(matches!(walk(&scope, "D:\\Windows"), Folder::Inside(_)));
        assert_eq!(walk(&scope, "D:\\app\\Node_Modules"), Folder::Dropped);
        let folder = walk(&scope, "D:\\app");
        assert!(!scope.keeps_file(folder, "a.tmp"));
        assert!(!scope.keeps_file(folder, "a.obj"));
        assert!(scope.keeps_file(folder, "obj"));
        assert!(scope.keeps_file(folder, ".tmp"));
    }

    #[test]
    fn exc_1_drops_file_names() {
        let scope = Scope::new(&Rules {
            roots: list(&["D:\\"]),
            file_names: list(&["~$*", ".~lock.*#", "Thumbs.db", "*.js.map"]),
            ..Rules::default()
        });
        let folder = walk(&scope, "D:\\資料");
        let keeps = |name: &str| scope.keeps_file(folder, &normalize(name));
        for name in ["~$報告.docx", ".~lock.表.ods#", "thumbs.DB", "app.JS.map"] {
            assert!(!keeps(name), "{name}");
        }
        for name in [
            "報告~$.docx",
            ".~lock.表.ods",
            "Thumbs.db.txt",
            "my-Thumbs.db",
            "js.map",
        ] {
            assert!(keeps(name), "{name}");
        }
    }

    #[test]
    fn exc_1_a_star_stands_for_any_text() {
        assert!(matches_name("a*b*c", "abc") && matches_name("a*b*c", "a-b-b-c"));
        assert!(matches_name("*", "") && matches_name("ab*", "ab"));
        assert!(!matches_name("a*b*c", "acb") && !matches_name("ab*ba", "aba"));
        assert!(!matches_name("ab", "abc"));
    }

    #[test]
    fn exc_7_a_shared_drive_can_be_dropped_from_the_whole() {
        let scope = Scope::new(&Rules {
            roots: list(&["G:\\マイドライブ", "G:\\共有ドライブ"]),
            folder_paths: list(&["G:\\共有ドライブ\\要らない"]),
            ..Rules::default()
        });
        assert!(matches!(
            scope.place("G:\\共有ドライブ\\誰かが足した\\資料"),
            Folder::Inside(_)
        ));
        assert_eq!(
            scope.place("g:\\共有ドライブ\\要らない\\資料\\"),
            Folder::Dropped
        );
        assert_eq!(scope.place("G:\\$RECYCLE.BIN"), Folder::Dropped);
        assert!(matches!(scope.place("G:"), Folder::Passage(_)));
    }

    #[test]
    fn set_1_limits_to_chosen_folder() {
        let scope = Scope::new(&Rules {
            roots: list(&["D:\\work\\docs"]),
            ..Rules::default()
        });
        assert!(matches!(walk(&scope, "D:"), Folder::Passage(_)));
        assert_eq!(walk(&scope, "D:\\other"), Folder::Dropped);
        assert!(!scope.keeps_file(walk(&scope, "D:\\work"), "a.txt"));
        assert!(matches!(
            walk(&scope, "D:\\WORK\\docs\\sub"),
            Folder::Inside(_)
        ));
        assert_eq!(walk(&scope, "C:"), Folder::Dropped);
    }
}

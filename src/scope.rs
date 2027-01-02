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

impl Rules {
    /// 検索する場所のうち、無効でないもの。
    pub fn active_roots(&self) -> Vec<&String> {
        let idle = idle_roots(self);
        let roots = self.roots.iter().zip(idle);
        roots
            .filter(|(_, idle)| idle.is_none())
            .map(|(root, _)| root)
            .collect()
    }

    /// 無効でない検索する場所そのものか、その上のフォルダーかの判定。
    pub fn leads_to_root(&self, path: &str) -> bool {
        let path: Vec<String> = parts(path).collect();
        let roots = self.active_roots();
        let mut roots = roots.iter().map(|root| parts(root).collect::<Vec<_>>());
        roots.any(|root| root.starts_with(&path))
    }
}

/// 検索する場所が無効になる理由。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Idle {
    /// ほかの場所に含まれるか、先の行と同じ。値はその場所とする。
    Duplicate(String),
    /// 除外するフォルダー名に当たる。
    Name(String),
    /// 除外するパスに含まれる。
    Path(String),
}

/// 検索する場所ごとの、無効になる理由。
///
/// `rules.roots` と同じ並びで返し、有効な場所は `None` とする。
pub fn idle_roots(rules: &Rules) -> Vec<Option<Idle>> {
    let split = |path: &String| -> Vec<String> { parts(path).collect() };
    let roots: Vec<_> = rules.roots.iter().map(split).collect();
    let paths: Vec<_> = rules.folder_paths.iter().map(split).collect();
    let names: Vec<_> = rules
        .folder_names
        .iter()
        .map(|name| normalize(name))
        .collect();
    let excluded = |root: &Vec<String>| {
        (1..=root.len()).find_map(|depth| {
            let path = paths.iter().position(|path| *path == root[..depth]);
            let name = names.iter().position(|name| *name == root[depth - 1]);
            path.map(|at| Idle::Path(rules.folder_paths[at].clone()))
                .or_else(|| name.map(|at| Idle::Name(rules.folder_names[at].clone())))
        })
    };
    let mut idle: Vec<_> = roots.iter().map(excluded).collect();
    let searched: Vec<usize> = (0..roots.len())
        .filter(|&at| idle[at].is_none() && !roots[at].is_empty())
        .collect();
    for &at in &searched {
        let above = searched
            .iter()
            .filter(|&&other| {
                let is_above = roots[other].len() < roots[at].len();
                (is_above || (other < at && roots[other].len() == roots[at].len()))
                    && roots[at].starts_with(&roots[other])
            })
            .min_by_key(|&&other| roots[other].len());
        idle[at] = above.map(|&other| Idle::Duplicate(rules.roots[other].clone()));
    }
    idle
}

/// パスの、正規化した階層ごとの名前。
pub(crate) fn parts(path: &str) -> impl Iterator<Item = String> {
    path.split(['\\', '/'])
        .filter(|part| !part.is_empty())
        .map(|part| normalize(part).into_owned())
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
                .map(|n| normalize(n).into_owned())
                .collect(),
            extensions: rules
                .extensions
                .iter()
                .map(|e| normalize(e.trim_start_matches('.')).into_owned())
                .collect(),
            file_names: rules
                .file_names
                .iter()
                .map(|n| normalize(n.trim_matches(' ')).into_owned())
                .collect(),
        };
        for path in rules.active_roots() {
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
        for key in parts(path) {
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
        if excluded || self.folder_names.contains(name) {
            Folder::Dropped
        } else if inside || root {
            Folder::Inside(next)
        } else {
            next.map_or(Folder::Dropped, Folder::Passage)
        }
    }

    /// 扱いが変わったとき、索引にない中身が対象に加わりうるかの判定。
    pub fn reveals(&self, old: Folder, new: Folder) -> bool {
        matches!(old, Folder::Passage(_) | Folder::Inside(Some(_)))
            && new != Folder::Dropped
            && new != old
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
    fn exc_14_a_full_width_space_is_part_of_a_file_name() {
        let scope = Scope::new(&Rules {
            roots: list(&["D:\\"]),
            file_names: list(&["\u{3000}控え*"]),
            ..Rules::default()
        });
        let folder = walk(&scope, "D:\\資料");
        let keeps = |name: &str| scope.keeps_file(folder, &normalize(name));
        assert!(!keeps("\u{3000}控え.txt"));
        assert!(keeps("控え.txt"));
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

    fn idle(roots: &[&str], names: &[&str], paths: &[&str]) -> Vec<Option<Idle>> {
        idle_roots(&Rules {
            roots: list(roots),
            folder_names: list(names),
            folder_paths: list(paths),
            ..Rules::default()
        })
    }

    #[test]
    fn set_8_a_place_inside_another_is_a_duplicate() {
        let duplicate = |of: &str| Some(Idle::Duplicate(of.into()));
        assert_eq!(
            idle(&["D:\\work\\a", "D:\\", "d:\\WORK", "C:\\"], &[], &[]),
            [duplicate("D:\\"), None, duplicate("D:\\"), None]
        );
        assert_eq!(
            idle(
                &["D:\\work", "D:/Work/", "D:\\work2", "D:\\ｗｏｒｋ\\a"],
                &[],
                &[]
            ),
            [None, duplicate("D:\\work"), None, duplicate("D:\\work")]
        );
    }

    #[test]
    fn set_9_a_place_under_an_exclusion_is_excluded() {
        let name = |of: &str| Some(Idle::Name(of.into()));
        let path = |of: &str| Some(Idle::Path(of.into()));
        assert_eq!(
            idle(
                &[
                    "D:\\app\\Out",
                    "D:\\out\\a",
                    "D:\\Data\\x",
                    "D:\\data2",
                    "E:\\"
                ],
                &["out", "e:"],
                &["d:\\data\\"]
            ),
            [
                name("out"),
                name("out"),
                path("d:\\data\\"),
                None,
                name("e:")
            ]
        );
        assert_eq!(
            idle(&["D:\\", "D:\\out"], &["out"], &["D:\\out"]),
            [None, path("D:\\out")]
        );
        assert_eq!(
            idle(&["D:\\out\\a\\b"], &["out"], &["D:\\out\\a"]),
            [name("out")]
        );
    }

    #[test]
    fn set_8_an_excluded_place_does_not_hide_the_places_inside() {
        assert_eq!(
            idle(&["D:\\a", "D:\\a", "D:\\a\\b"], &[], &["D:\\a"]),
            vec![Some(Idle::Path("D:\\a".into())); 3]
        );
        assert_eq!(idle(&["", "D:\\a"], &[], &[]), [None, None]);
    }

    #[test]
    fn set_10_idle_places_are_not_searched() {
        let rules = Rules {
            roots: list(&["D:\\app\\out", "D:\\work", "D:\\work\\a"]),
            folder_names: list(&["out"]),
            ..Rules::default()
        };
        assert_eq!(rules.active_roots(), ["D:\\work"]);
        let scope = Scope::new(&rules);
        assert_eq!(scope.place("D:\\app\\out"), Folder::Dropped);
        assert_eq!(scope.place("D:\\app"), Folder::Dropped);
        assert!(matches!(scope.place("D:\\work\\a"), Folder::Inside(_)));
    }

    #[test]
    fn limits_to_chosen_folder() {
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

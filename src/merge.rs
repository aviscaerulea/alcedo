//! 全件からの索引の作成と、変更分の取り込み。

use crate::index::{Builder, Index, Item, NO_PARENT};
use crate::normalize::normalize;
use crate::protocol::{Entry, Node, read_entry};
use crate::scope::{Folder, Rules, Scope};
use std::collections::{HashMap, HashSet};
use std::io::{self, Read};

/// 前回からの変更。
#[derive(Debug, Default)]
pub struct Changes {
    /// 変更か削除のあった識別番号。
    pub changed: HashSet<u32>,
    /// 変更後のフォルダーと、前回より後に作られたかどうか。
    pub folders: Vec<(Node, bool)>,
    /// 変更後のファイル。
    pub files: Vec<Node>,
}

/// 変更分を取り込んだ結果。
#[derive(Debug, PartialEq, Eq)]
pub enum Merged {
    /// 索引に関わる変更がなかった。
    Same,
    /// 変更後の索引。
    Updated(Box<Index>),
    /// 中身の分からないフォルダーが対象に加わり、全件の読み取りが要る。
    NeedsFull,
}

/// 全件の読み取りと、索引の作成。
///
/// フォルダーをすべて先に、続けてファイルを受け取る。
pub fn read_full(from: &mut impl Read, scope: &Scope, drive: &str, root: u32) -> io::Result<Index> {
    let mut folders = Vec::new();
    let first_file = loop {
        match read_entry(from)? {
            Some(Entry::Folder(node, _)) => folders.push(node),
            Some(Entry::File(node)) => break Some(node),
            Some(Entry::Changed(_)) => return Err(io::ErrorKind::InvalidData.into()),
            None => break None,
        }
    };
    let mut builder = Builder::new(scope, drive, root);
    for item in parents_first(folders.iter().map(Node::item).collect(), root) {
        builder.folder(item);
    }
    drop(folders);
    let mut builder = builder.files();
    if let Some(node) = first_file {
        builder.file(node.item());
        while let Some(entry) = read_entry(from)? {
            let Entry::File(node) = entry else {
                return Err(io::ErrorKind::InvalidData.into());
            };
            builder.file(node.item());
        }
    }
    Ok(builder.finish())
}

/// 変更分の読み取り。
pub fn read_changes(from: &mut impl Read) -> io::Result<Changes> {
    let mut changes = Changes::default();
    while let Some(entry) = read_entry(from)? {
        match entry {
            Entry::Changed(record) => {
                changes.changed.insert(record);
            }
            Entry::Folder(node, new) => changes.folders.push((node, new)),
            Entry::File(node) => changes.files.push(node),
        }
    }
    Ok(changes)
}

/// 変更分の、今の索引への取り込み。
pub fn merge(index: &Index, scope: &Scope, drive: &str, changes: &Changes) -> Merged {
    match combine(index, scope, drive, changes) {
        None => Merged::Same,
        Some((_, true)) => Merged::NeedsFull,
        Some((index, false)) => Merged::Updated(Box::new(index)),
    }
}

/// 変更分を取り込んだ索引と、全件の読み取りが要るか。関わる変更がなければ `None`。
fn combine(index: &Index, scope: &Scope, drive: &str, changes: &Changes) -> Option<(Index, bool)> {
    let root = *index.records.first()?;
    let known: HashMap<u32, u32> = index.records[..index.folder_count as usize]
        .iter()
        .copied()
        .zip(0..)
        .collect();
    let place = |node: &Node| {
        let parent = known.get(&node.parent);
        parent.map_or(Folder::Dropped, |&id| scope.place(&index.path(id)))
    };
    let adds_folder =
        |node: &Node| scope.folder(place(node), &normalize(&node.name)) != Folder::Dropped;
    let adds_file = |node: &Node| scope.keeps_file(place(node), &normalize(&node.name));
    let touches = index.records.iter().any(|r| changes.changed.contains(r))
        || changes.folders.iter().any(|(node, _)| adds_folder(node))
        || changes.files.iter().any(adds_file);
    if !touches {
        return None;
    }

    let kept = |id: &u32| !changes.changed.contains(&index.records[*id as usize]);
    let mut folders: Vec<Item> = (1..index.folder_count)
        .filter(kept)
        .map(|id| index.item(id))
        .collect();
    folders.extend(changes.folders.iter().map(|(node, _)| node.item()));
    let mut builder = Builder::new(scope, drive, root);
    for item in parents_first(folders, root) {
        builder.folder(item);
    }
    let needs_full = changes
        .folders
        .iter()
        .any(|(n, new)| match known.get(&n.record) {
            None => !new && builder.has_folder(n.record),
            Some(&id) => builder
                .state(n.record)
                .is_some_and(|now| scope.reveals(scope.place(&index.path(id)), now)),
        });
    let mut builder = builder.files();
    for id in (index.folder_count..index.len() as u32).filter(kept) {
        builder.file(index.item(id));
    }
    for node in &changes.files {
        builder.file(node.item());
    }
    Some((builder.finish(), needs_full))
}

/// 利用者の操作による、パス 1 つの変更。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Change {
    /// 削除。
    Removed(String),
    /// 改名か移動。
    Renamed {
        /// 前のパス。
        from: String,
        /// 後のパス。
        to: String,
    },
}

impl Change {
    /// 変更の前のパス。
    pub fn from(&self) -> &str {
        match self {
            Change::Removed(from) | Change::Renamed { from, .. } => from,
        }
    }

    /// 改名で現れた、検索する場所かその上のフォルダー。
    pub fn returned_root(&self, rules: &Rules) -> Option<&str> {
        match self {
            Change::Renamed { to, .. } if rules.leads_to_root(to) => Some(to),
            _ => None,
        }
    }
}

/// パス 1 つの変更の、今の索引への取り込み。
///
/// 索引にないパスの変更では `None` を返す。
pub fn edit(index: &Index, scope: &Scope, drive: &str, change: &Change) -> Option<Index> {
    let target = match change {
        Change::Removed(_) => None,
        Change::Renamed { to, .. } => to.rsplit_once('\\'),
    };
    let paths: Vec<&str> = [change.from()]
        .into_iter()
        .chain(target.map(|(parent, _)| parent))
        .collect();
    let found = index.locate_exact(&paths);
    let find = |path: &str| found.iter().find(|(p, _)| *p == path).map(|&(_, id)| id);
    let id = find(change.from()).filter(|&id| id != 0)?;
    let record = index.records[id as usize];
    let mut changes = Changes {
        changed: HashSet::from([record]),
        files: other_names(index, id),
        ..Changes::default()
    };
    if let Some((parent, name)) = target
        && let Some(parent) = find(parent)
    {
        let node = Node {
            record,
            parent: index.records[parent as usize],
            modified: index.modified(id),
            name: name.to_owned(),
        };
        if index.is_folder(id) {
            changes.folders.push((node, true));
        } else {
            changes.files.push(node);
        }
    }
    combine(index, scope, drive, &changes).map(|(index, _)| index)
}

/// 同じファイルを指す、ほかの名前（ハードリンク）。
fn other_names(index: &Index, id: u32) -> Vec<Node> {
    (index.folder_count..index.len() as u32)
        .filter(|&other| other != id && index.records[other as usize] == index.records[id as usize])
        .map(|other| {
            let item = index.item(other);
            Node {
                record: item.record,
                parent: item.parent,
                modified: item.modified,
                name: item.name.to_owned(),
            }
        })
        .collect()
}

/// 指定を変えたときの、今の索引からの作り直し。
///
/// 今の索引にないものは増えないため、対象を減らす変更にだけ使える。
pub fn narrow(index: &Index, scope: &Scope, drive: &str) -> Index {
    let Some(&root) = index.records.first() else {
        return Index::default();
    };
    let mut builder = Builder::new(scope, drive, root);
    for id in 1..index.folder_count {
        builder.folder(index.item(id));
    }
    let mut builder = builder.files();
    for id in index.folder_count..index.len() as u32 {
        builder.file(index.item(id));
    }
    builder.finish()
}

impl Node {
    /// 索引に入れる形への変換。
    pub fn item(&self) -> Item<'_> {
        Item {
            record: self.record,
            parent: self.parent,
            modified: self.modified,
            name: &self.name,
        }
    }
}

impl Index {
    /// 識別番号で親を指す形での、項目の取り出し。
    fn item(&self, id: u32) -> Item<'_> {
        let parent = self.parents[id as usize];
        Item {
            record: self.records[id as usize],
            parent: if parent == NO_PARENT {
                NO_PARENT
            } else {
                self.records[parent as usize]
            },
            modified: self.modified[id as usize],
            name: self.name(id),
        }
    }
}

/// 親が子より前に来る並べ替え。
///
/// `root` から親子関係でたどれないフォルダーは除く。
fn parents_first(folders: Vec<Item<'_>>, root: u32) -> Vec<Item<'_>> {
    let mut children: HashMap<u32, Vec<u32>> = HashMap::with_capacity(folders.len() / 2);
    for (at, folder) in folders.iter().enumerate() {
        if folder.record != root {
            children.entry(folder.parent).or_default().push(at as u32);
        }
    }
    let mut ordered: Vec<Item> = Vec::with_capacity(folders.len());
    let mut next = children.remove(&root).unwrap_or_default();
    let mut at = 0;
    loop {
        ordered.extend(next.iter().map(|&i| folders[i as usize]));
        let Some(folder) = ordered.get(at) else {
            return ordered;
        };
        next = children.remove(&folder.record).unwrap_or_default();
        at += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::{write_end, write_file, write_folder};

    const ROOT: u32 = 5;

    fn scope(names: &[&str]) -> Scope {
        Scope::new(&Rules {
            roots: vec!["C:\\".into()],
            folder_names: names.iter().map(|s| s.to_string()).collect(),
            ..Rules::default()
        })
    }

    fn node(record: u32, parent: u32, name: &str) -> Node {
        Node {
            record,
            parent,
            modified: 0,
            name: name.into(),
        }
    }

    fn full(scope: &Scope) -> Index {
        let mut bytes = Vec::new();
        for n in [
            node(31, 30, "子"),
            node(30, ROOT, "Parent"),
            node(40, ROOT, "out"),
            node(41, 40, "inner"),
        ] {
            write_folder(&mut bytes, n.item(), false).unwrap();
        }
        for n in [
            node(50, 31, "a.txt"),
            node(51, 41, "b.txt"),
            node(52, 99, "lost.txt"),
            node(50, 30, "link.txt"),
        ] {
            write_file(&mut bytes, n.item()).unwrap();
        }
        write_end(&mut bytes).unwrap();
        read_full(&mut bytes.as_slice(), scope, "C:", ROOT).unwrap()
    }

    fn paths(index: &Index) -> Vec<String> {
        let mut paths: Vec<String> = (1..index.len() as u32).map(|id| index.path(id)).collect();
        paths.sort();
        paths
    }

    fn updated(merged: Merged) -> Vec<String> {
        match merged {
            Merged::Updated(index) => paths(&index),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn full_read_accepts_any_folder_order() {
        assert_eq!(
            paths(&full(&scope(&["out"]))),
            [
                "C:\\Parent",
                "C:\\Parent\\link.txt",
                "C:\\Parent\\子",
                "C:\\Parent\\子\\a.txt"
            ]
        );
    }

    #[test]
    fn idx_1_applies_create_rename_and_delete() {
        let scope = scope(&["out"]);
        let changes = Changes {
            changed: [30, 50, 60, 61].into(),
            folders: vec![
                (node(61, 60, "deep"), true),
                (node(60, 31, "New"), true),
                (node(30, ROOT, "Moved"), false),
            ],
            files: vec![node(62, 61, "c.txt")],
        };
        assert_eq!(
            updated(merge(&full(&scope), &scope, "C:", &changes)),
            [
                "C:\\Moved",
                "C:\\Moved\\子",
                "C:\\Moved\\子\\New",
                "C:\\Moved\\子\\New\\deep",
                "C:\\Moved\\子\\New\\deep\\c.txt"
            ]
        );
    }

    #[test]
    fn idx_1_folder_above_a_root_coming_back_needs_everything() {
        let scope = Scope::new(&Rules {
            roots: vec!["C:\\Parent\\子".into()],
            ..Rules::default()
        });
        let renamed = |name: &str| Changes {
            changed: [30].into(),
            folders: vec![(node(30, ROOT, name), false)],
            ..Changes::default()
        };
        let Merged::Updated(gone) = merge(&full(&scope), &scope, "C:", &renamed("Other")) else {
            panic!("改名を取り込まない");
        };
        assert_eq!(
            merge(&gone, &scope, "C:", &renamed("Parent")),
            Merged::NeedsFull
        );
    }

    #[test]
    fn exc_1_folder_renamed_to_an_excluded_name_disappears_with_contents() {
        let scope = scope(&["out"]);
        let changes = Changes {
            changed: [31].into(),
            folders: vec![(node(31, 30, "OUT"), false)],
            ..Changes::default()
        };
        assert_eq!(
            updated(merge(&full(&scope), &scope, "C:", &changes)),
            ["C:\\Parent", "C:\\Parent\\link.txt"]
        );
    }

    #[test]
    fn idx_7_folder_that_leaves_the_exclusion_needs_a_full_read() {
        let scope = scope(&["out"]);
        let changes = Changes {
            changed: [40].into(),
            folders: vec![(node(40, ROOT, "src"), false)],
            ..Changes::default()
        };
        assert_eq!(
            merge(&full(&scope), &scope, "C:", &changes),
            Merged::NeedsFull
        );
    }

    #[test]
    fn changes_inside_excluded_folders_are_ignored() {
        let scope = scope(&["out"]);
        let changes = Changes {
            changed: [51].into(),
            files: vec![node(51, 41, "b2.txt")],
            ..Changes::default()
        };
        assert_eq!(merge(&full(&scope), &scope, "C:", &changes), Merged::Same);
    }

    #[test]
    fn idx_11_applies_one_rename_or_removal() {
        let scope = scope(&["out"]);
        let index = full(&scope);
        let edited = |change| edit(&index, &scope, "C:", &change).map(|index| paths(&index));
        let renamed = |from: &str, to: &str| Change::Renamed {
            from: from.into(),
            to: to.into(),
        };
        let link = Change::Removed("C:\\Parent\\link.txt".into());
        let single = edit(&index, &scope, "C:", &link).unwrap();
        assert_eq!(
            paths(&single),
            ["C:\\Parent", "C:\\Parent\\子", "C:\\Parent\\子\\a.txt"]
        );
        let file = Change::Removed("c:\\parent\\子\\A.txt".into());
        assert_eq!(
            paths(&edit(&single, &scope, "C:", &file).unwrap()),
            ["C:\\Parent", "C:\\Parent\\子"]
        );
        assert_eq!(
            edited(Change::Removed("C:\\Parent\\子".into())).unwrap(),
            ["C:\\Parent", "C:\\Parent\\link.txt"]
        );
        assert_eq!(
            edited(renamed("C:\\Parent", "C:\\New")).unwrap(),
            [
                "C:\\New",
                "C:\\New\\link.txt",
                "C:\\New\\子",
                "C:\\New\\子\\a.txt"
            ]
        );
        assert_eq!(
            edited(renamed("C:\\Parent\\link.txt", "D:\\link.txt")).unwrap(),
            ["C:\\Parent", "C:\\Parent\\子", "C:\\Parent\\子\\a.txt"]
        );
        assert_eq!(edited(Change::Removed("C:\\none.txt".into())), None);
    }

    #[test]
    fn act_6_kana_variants_are_different_files() {
        let scope = scope(&[]);
        let mut bytes = Vec::new();
        for n in [node(50, ROOT, "メモ.txt"), node(51, ROOT, "めも.txt")] {
            write_file(&mut bytes, n.item()).unwrap();
        }
        write_end(&mut bytes).unwrap();
        let index = read_full(&mut bytes.as_slice(), &scope, "C:", ROOT).unwrap();
        for (removed, left) in [("メモ.txt", "めも.txt"), ("めも.txt", "メモ.txt")] {
            let change = Change::Removed(format!("C:\\{removed}"));
            let once = edit(&index, &scope, "C:", &change).unwrap();
            assert_eq!(paths(&once), [format!("C:\\{left}")]);
            assert_eq!(edit(&once, &scope, "C:", &change), None);
        }
    }

    #[test]
    fn idx_1_moves_that_reveal_unindexed_contents_need_everything() {
        let rules = |roots: &[&str], paths: &[&str]| {
            let list = |items: &[&str]| items.iter().map(|s| s.to_string()).collect();
            Scope::new(&Rules {
                roots: list(roots),
                folder_paths: list(paths),
                ..Rules::default()
            })
        };
        let moved = |parent, name| Changes {
            changed: [30].into(),
            folders: vec![(node(30, parent, name), false)],
            ..Changes::default()
        };

        let scope = rules(&["C:\\Parent\\子", "C:\\out"], &[]);
        let merged = merge(&full(&scope), &scope, "C:", &moved(40, "Parent"));
        assert_eq!(merged, Merged::NeedsFull);

        let scope = rules(&["C:\\"], &["C:\\Parent\\子"]);
        let index = full(&scope);
        let merged = merge(&index, &scope, "C:", &moved(ROOT, "New"));
        assert_eq!(merged, Merged::NeedsFull);
        let renamed = Change::Renamed {
            from: "C:\\Parent".into(),
            to: "C:\\New".into(),
        };
        let edited = paths(&edit(&index, &scope, "C:", &renamed).unwrap());
        assert!(edited.contains(&"C:\\New".to_owned()), "{edited:?}");
    }

    #[test]
    fn exc_3_narrowing_removes_without_reading_the_disk() {
        let index = full(&scope(&[]));
        assert!(paths(&index).contains(&"C:\\out\\inner\\b.txt".to_owned()));
        assert_eq!(
            narrow(&index, &scope(&["out"]), "C:"),
            full(&scope(&["out"]))
        );
    }
}

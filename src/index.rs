//! 1 ドライブ分の名前の索引。

use crate::normalize::normalize;
use crate::scope::{Folder, Scope};
use std::collections::HashMap;

/// 親を持たない項目（ドライブ）の親番号。
pub const NO_PARENT: u32 = u32::MAX;

/// 名前と名前の間の区切り。
pub const SEPARATOR: u8 = 0;

/// 索引に入れる 1 項目。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Item<'a> {
    /// ドライブの中でファイルを識別する番号。
    pub record: u32,
    /// 親フォルダーの識別番号。
    pub parent: u32,
    /// 更新日時（1970 年からの秒数）。
    pub modified: u32,
    /// 元の表記の名前。
    pub name: &'a str,
}

/// 検索できる形に並べた索引。
///
/// 項目はフォルダー、ファイルの順に並び、親フォルダーは必ず子より前にある。
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Index {
    pub(crate) names: Vec<u8>,
    pub(crate) starts: Vec<u32>,
    pub(crate) parents: Vec<u32>,
    pub(crate) records: Vec<u32>,
    pub(crate) modified: Vec<u32>,
    pub(crate) folder_count: u32,
    pub(crate) hidden: Vec<u32>,
    pub(crate) originals: Vec<u8>,
    pub(crate) original_ids: Vec<u32>,
    pub(crate) original_starts: Vec<u32>,
}

impl Index {
    /// 項目の数。
    pub fn len(&self) -> usize {
        self.parents.len()
    }

    /// 項目がないかの判定。
    pub fn is_empty(&self) -> bool {
        self.parents.is_empty()
    }

    /// フォルダーかの判定。
    pub fn is_folder(&self, id: u32) -> bool {
        id < self.folder_count
    }

    /// 結果に出さない項目かの判定。
    pub fn is_hidden(&self, id: u32) -> bool {
        self.hidden.binary_search(&id).is_ok()
    }

    /// 更新日時（1970 年からの秒数）。
    pub fn modified(&self, id: u32) -> u32 {
        self.modified[id as usize]
    }

    /// 照合用に正規化した名前。
    pub fn normalized_name(&self, id: u32) -> &str {
        let range = self.starts[id as usize] as usize..self.starts[id as usize + 1] as usize - 1;
        std::str::from_utf8(&self.names[range]).unwrap_or_default()
    }

    /// 元の表記の名前。
    pub fn name(&self, id: u32) -> &str {
        match self.original_ids.binary_search(&id) {
            Ok(at) => {
                let range =
                    self.original_starts[at] as usize..self.original_starts[at + 1] as usize;
                std::str::from_utf8(&self.originals[range]).unwrap_or_default()
            }
            Err(_) => self.normalized_name(id),
        }
    }

    /// ドライブ名から始まるフルパス。
    pub fn path(&self, id: u32) -> String {
        let mut parts = vec![self.name(id)];
        let mut at = self.parents[id as usize];
        while at != NO_PARENT {
            parts.push(self.name(at));
            at = self.parents[at as usize];
        }
        parts.reverse();
        parts.join("\\")
    }

    /// 親フォルダーの番号（ドライブでは `None`）。
    pub fn parent(&self, id: u32) -> Option<u32> {
        Some(self.parents[id as usize]).filter(|&p| p != NO_PARENT)
    }

    /// パスに当たる項目の番号。
    ///
    /// 渡したパスのうち、索引にあるものだけを、パスと番号の組で返す。
    /// 正規化すると同じになるものをすべて返す。
    pub fn locate<'p>(&self, paths: &[&'p str]) -> Vec<(&'p str, u32)> {
        let mut wanted: HashMap<String, Vec<&'p str>> = HashMap::new();
        for path in paths {
            let name = path
                .trim_end_matches('\\')
                .rsplit('\\')
                .next()
                .unwrap_or_default();
            wanted
                .entry(normalize(name).into_owned())
                .or_default()
                .push(path);
        }
        if wanted.is_empty() {
            return Vec::new();
        }
        let mut found = Vec::new();
        for id in 0..self.len() as u32 {
            for path in wanted.get(self.normalized_name(id)).into_iter().flatten() {
                if normalize(&self.path(id)) == normalize(path.trim_end_matches('\\')) {
                    found.push((*path, id));
                }
            }
        }
        found
    }

    /// パスの位置。大文字と小文字の違いだけを無視する。
    pub fn locate_exact<'p>(&self, paths: &[&'p str]) -> Vec<(&'p str, u32)> {
        let mut found = self.locate(paths);
        found.retain(|&(path, id)| {
            self.path(id).to_lowercase() == path.trim_end_matches('\\').to_lowercase()
        });
        found
    }

    /// 除外を足したときに減る件数。
    ///
    /// `folder` は除外するフォルダーかを番号で判定する関数、`file` は除外するファイルかを正規化した名前で判定する関数とする。
    pub fn count_removed(
        &self,
        folder: impl Fn(u32) -> bool,
        file: impl Fn(&str) -> bool,
    ) -> usize {
        let folders = self.folder_count as usize;
        let mut removed = vec![false; folders];
        for id in 0..folders {
            let parent = self.parents[id];
            removed[id] = (parent != NO_PARENT && removed[parent as usize]) || folder(id as u32);
        }
        let files = (folders..self.len())
            .filter(|&id| {
                removed[self.parents[id] as usize] || file(self.normalized_name(id as u32))
            })
            .count();
        removed.iter().filter(|&&r| r).count() + files
    }

    /// 索引が使うメモリのバイト数。
    pub fn bytes(&self) -> usize {
        self.names.capacity()
            + self.originals.capacity()
            + 4 * (self.starts.capacity()
                + self.parents.capacity()
                + self.records.capacity()
                + self.modified.capacity()
                + self.hidden.capacity()
                + self.original_ids.capacity()
                + self.original_starts.capacity())
    }
}

/// 索引の組み立て。
///
/// ドライブ、フォルダー（親が先）、ファイルの順に受け取る。
pub struct Builder<'s> {
    scope: &'s Scope,
    index: Index,
    folders: HashMap<u32, (u32, Folder)>,
}

impl<'s> Builder<'s> {
    /// ドライブだけを持つ索引からの開始。
    ///
    /// `drive` は `C:` の形のドライブ名、`record` はその識別番号とする。
    pub fn new(scope: &'s Scope, drive: &str, record: u32) -> Self {
        let mut builder = Builder {
            scope,
            index: Index::default(),
            folders: HashMap::new(),
        };
        let state = scope.drive(drive);
        if state != Folder::Dropped {
            let root = Item {
                record,
                parent: record,
                modified: 0,
                name: drive,
            };
            builder.append(&root, &normalize(drive), NO_PARENT);
            builder.index.hidden.push(0);
            builder.folders.insert(record, (0, state));
        }
        builder
    }

    /// フォルダーの追加。
    ///
    /// 検索の対象でも対象へ至る途中でもないか、親が索引にないフォルダーは入れず、`false` を返す。
    pub fn folder(&mut self, item: Item<'_>) -> bool {
        let Some(&(parent, state)) = self.folders.get(&item.parent) else {
            return false;
        };
        let name = normalize(item.name);
        let state = self.scope.folder(state, &name);
        if state == Folder::Dropped {
            return false;
        }
        let id = self.append(&item, &name, parent);
        if matches!(state, Folder::Passage(_)) {
            self.index.hidden.push(id);
        }
        self.folders.insert(item.record, (id, state));
        true
    }

    /// フォルダーが、対象か、対象へ至る途中として入っているかの判定。
    pub fn has_folder(&self, record: u32) -> bool {
        matches!(
            self.folders.get(&record),
            Some((_, Folder::Inside(_) | Folder::Passage(_)))
        )
    }

    /// 入れたフォルダーの扱い。
    pub fn state(&self, record: u32) -> Option<Folder> {
        self.folders.get(&record).map(|&(_, state)| state)
    }

    /// フォルダーの追加の終了と、ファイルの追加の開始。
    pub fn files(self) -> FileBuilder<'s> {
        let mut builder = self;
        builder.index.folder_count = builder.index.len() as u32;
        FileBuilder(builder)
    }

    /// 項目の書き込み。
    fn append(&mut self, item: &Item<'_>, name: &str, parent: u32) -> u32 {
        let index = &mut self.index;
        let id = index.len() as u32;
        index.starts.push(index.names.len() as u32);
        index.names.extend_from_slice(name.as_bytes());
        index.names.push(SEPARATOR);
        index.parents.push(parent);
        index.records.push(item.record);
        index.modified.push(item.modified);
        if name != item.name {
            index.original_ids.push(id);
            index.original_starts.push(index.originals.len() as u32);
            index.originals.extend_from_slice(item.name.as_bytes());
        }
        id
    }
}

/// ファイルを受け取る段階の、索引の組み立て。
pub struct FileBuilder<'s>(Builder<'s>);

impl FileBuilder<'_> {
    /// ファイルの追加。
    ///
    /// 検索の対象でないか、親が索引にないファイルは入れない。
    pub fn file(&mut self, item: Item<'_>) {
        let Some(&(parent, state)) = self.0.folders.get(&item.parent) else {
            return;
        };
        let name = normalize(item.name);
        if self.0.scope.keeps_file(state, &name) {
            self.0.append(&item, &name, parent);
        }
    }

    /// 組み立てた索引の取り出し。
    pub fn finish(self) -> Index {
        let mut index = self.0.index;
        index.starts.push(index.names.len() as u32);
        index.original_starts.push(index.originals.len() as u32);
        for list in [
            &mut index.starts,
            &mut index.parents,
            &mut index.records,
            &mut index.modified,
            &mut index.original_ids,
            &mut index.original_starts,
        ] {
            list.shrink_to_fit();
        }
        index.names.shrink_to_fit();
        index.originals.shrink_to_fit();
        index
    }
}

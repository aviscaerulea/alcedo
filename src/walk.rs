//! フォルダーの一覧をたどる索引の作成。
//!
//! MFT を読めないドライブ（Google ドライブなど）に使い、ファイルは開かない。

use crate::index::{Builder, Index};
use crate::mft::ROOT_RECORD;
use crate::normalize::normalize;
use crate::protocol::Node;
use crate::scope::Scope;
use rayon::prelude::*;
use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::fs;
use std::io;
use std::os::windows::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;
use windows::Win32::Storage::FileSystem::FILE_ATTRIBUTE_DIRECTORY;
use windows::Win32::System::Threading::{
    GetCurrentThread, SetThreadPriority, THREAD_MODE_BACKGROUND_BEGIN,
};

/// 一覧の取得に並列で使うスレッドの数。
const THREADS: usize = 8;

/// 読み直すフォルダー。パスは `G:\資料` のように、ドライブ名から書く。
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Stale {
    trees: HashSet<String>,
    folders: HashSet<String>,
}

impl Stale {
    /// `path` の中のすべての読み直し。
    ///
    /// 前回の索引に `path` がなくても見つかるように、途中のフォルダーの直下も読み直す。
    pub fn tree(&mut self, path: &str) {
        let path = path.replace('/', "\\");
        let path = path.trim_end_matches('\\');
        for (at, _) in path.match_indices('\\') {
            self.folder(&path[..at]);
        }
        self.replaced(path);
    }

    /// 別のものに替わったかもしれない `path` の、中のすべての読み直し。
    ///
    /// 親フォルダーは、別に `folder` で指定する。
    pub fn replaced(&mut self, path: &str) {
        self.trees.insert(normalize(path).into_owned());
    }

    /// `path` の直下だけの読み直し。
    pub fn folder(&mut self, path: &str) {
        self.folders
            .insert(normalize(path.trim_end_matches('\\')).into_owned());
    }

    /// 読み直すものがないかの判定。
    pub fn is_empty(&self) -> bool {
        self.trees.is_empty() && self.folders.is_empty()
    }
}

/// たどっている途中のフォルダー。
struct Place {
    path: String,
    record: u32,
    old: Option<u32>,
    whole: bool,
}

/// フォルダーの直下の 1 項目。
struct Entry {
    name: String,
    modified: u32,
    folder: bool,
    enters: bool,
    old: Option<u32>,
}

/// ドライブの一覧の取得と、索引の作成。
///
/// 除外に当たるフォルダーの中と、リンク先のフォルダーはたどらない。
/// ドライブの直下でないフォルダーは、アクセスを拒まれた場合と見つからない場合に飛ばす。
/// ほかの理由の失敗と、ドライブの直下の失敗では、エラーを返す。
/// `top` はドライブの直下のパス、`stop` は中断するかどうかを返す関数とする。
pub fn read_folders(
    top: PathBuf,
    drive: &str,
    scope: &Scope,
    stop: impl Fn() -> bool,
) -> io::Result<Index> {
    let mut stale = Stale::default();
    stale.tree(drive);
    reread(&Index::default(), &stale, top, drive, scope, stop)
}

/// 前回の索引と、読み直したフォルダーからの、索引の作成。
///
/// `stale` に当たるフォルダーと、前回の索引にないフォルダーだけを読む。
/// ほかの引数とエラーの条件は `read_folders` と同じとする。
pub fn reread(
    old: &Index,
    stale: &Stale,
    top: PathBuf,
    drive: &str,
    scope: &Scope,
    stop: impl Fn() -> bool,
) -> io::Result<Index> {
    let readers = rayon::ThreadPoolBuilder::new()
        .num_threads(THREADS)
        .start_handler(|_| {
            // SAFETY: 自分のスレッドの優先度を変えるだけで、ポインタを渡さない。
            let _ = unsafe { SetThreadPriority(GetCurrentThread(), THREAD_MODE_BACKGROUND_BEGIN) };
        })
        .build()
        .map_err(io::Error::other)?;
    // 通常のパスでは、Windows がフォルダー名の末尾のピリオドと空白を落とす。
    let top = if top.as_os_str().as_encoded_bytes().starts_with(br"\\?\") {
        top
    } else {
        let mut whole = OsString::from(r"\\?\");
        whole.push(&top);
        PathBuf::from(whole)
    };
    let contents = Contents::new(old);
    let list = |place: &Place| match place.old.filter(|_| !place.whole) {
        Some(id) if !stale.folders.contains(&*normalize(&place.path)) => Ok(contents.of(id)),
        old => {
            let folder = top.join(place.path[drive.len()..].trim_start_matches('\\'));
            match read_folder(&folder) {
                Ok(mut entries) => {
                    if let Some(id) = old {
                        contents.link(id, &mut entries);
                    }
                    Ok(entries)
                }
                Err(e) if place.record != ROOT_RECORD && may_skip(&e) => Ok(Vec::new()),
                Err(e) => Err(e),
            }
        }
    };

    let mut builder = Builder::new(scope, drive, ROOT_RECORD);
    let mut files: Vec<Node> = Vec::new();
    let mut record = ROOT_RECORD;
    let mut level = vec![Place {
        path: drive.to_owned(),
        record,
        old: (!old.is_empty()).then_some(0),
        whole: stale.trees.contains(&*normalize(drive)),
    }];
    while !level.is_empty() {
        let mut next = Vec::new();
        for part in level.chunks(THREADS * 64) {
            if stop() {
                return Err(io::ErrorKind::Interrupted.into());
            }
            let lists: Vec<_> = readers.install(|| part.par_iter().map(&list).collect());
            for (place, entries) in part.iter().zip(lists) {
                for entry in entries? {
                    record += 1;
                    let node = Node {
                        record,
                        parent: place.record,
                        modified: entry.modified,
                        name: entry.name,
                    };
                    if !entry.folder {
                        files.push(node);
                    } else if builder.folder(node.item()) && entry.enters {
                        let path = format!("{}\\{}", place.path, node.name);
                        next.push(Place {
                            whole: place.whole || stale.trees.contains(&*normalize(&path)),
                            path,
                            record,
                            old: entry.old,
                        });
                    }
                }
            }
        }
        level = next;
    }
    fs::metadata(&top)?;
    let mut builder = builder.files();
    for file in &files {
        builder.file(file.item());
    }
    Ok(builder.finish())
}

/// 前回の索引の、フォルダーごとの直下の項目。
struct Contents<'i> {
    index: &'i Index,
    starts: Vec<u32>,
    ids: Vec<u32>,
}

impl<'i> Contents<'i> {
    /// 索引からの作成。
    fn new(index: &'i Index) -> Self {
        let mut starts = vec![0u32; index.folder_count as usize + 1];
        for parent in (0..index.len() as u32).filter_map(|id| index.parent(id)) {
            starts[parent as usize + 1] += 1;
        }
        for at in 1..starts.len() {
            starts[at] += starts[at - 1];
        }
        let mut free = starts.clone();
        let mut ids = vec![0; starts.last().copied().unwrap_or_default() as usize];
        for id in 0..index.len() as u32 {
            if let Some(parent) = index.parent(id) {
                ids[free[parent as usize] as usize] = id;
                free[parent as usize] += 1;
            }
        }
        Contents { index, starts, ids }
    }

    /// 直下の項目の番号。
    fn ids(&self, folder: u32) -> &[u32] {
        let folder = folder as usize;
        &self.ids[self.starts[folder] as usize..self.starts[folder + 1] as usize]
    }

    /// 直下の項目。
    fn of(&self, folder: u32) -> Vec<Entry> {
        let entry = |&id: &u32| {
            let folder = self.index.is_folder(id);
            Entry {
                name: self.index.name(id).to_owned(),
                modified: self.index.modified(id),
                folder,
                enters: folder,
                old: folder.then_some(id),
            }
        };
        self.ids(folder).iter().map(entry).collect()
    }

    /// 読み直した項目への、前回の番号の書き込み。
    fn link(&self, folder: u32, entries: &mut [Entry]) {
        let known: HashMap<&str, u32> = self
            .ids(folder)
            .iter()
            .filter(|&&id| self.index.is_folder(id))
            .map(|&id| (self.index.name(id), id))
            .collect();
        for entry in entries.iter_mut().filter(|entry| entry.folder) {
            entry.old = known.get(entry.name.as_str()).copied();
        }
    }
}

/// フォルダー直下の一覧の取得。
fn read_folder(folder: &Path) -> io::Result<Vec<Entry>> {
    fs::read_dir(folder)?
        .map(|entry| {
            let entry = entry?;
            let data = entry.metadata()?;
            Ok(Entry {
                name: entry.file_name().to_string_lossy().into_owned(),
                modified: data
                    .modified()
                    .ok()
                    .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                    .map_or(0, |d| d.as_secs().min(u32::MAX as u64) as u32),
                folder: data.file_attributes() & FILE_ATTRIBUTE_DIRECTORY.0 != 0,
                enters: data.is_dir(),
                old: None,
            })
        })
        .collect()
}

/// 飛ばして続けてよい失敗かの判定。
fn may_skip(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::PermissionDenied | io::ErrorKind::NotFound
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scope::Rules;

    fn scope() -> Scope {
        Scope::new(&Rules {
            roots: vec!["X:\\".into()],
            folder_names: vec!["skip".into()],
            extensions: vec!["tmp".into()],
            ..Rules::default()
        })
    }

    #[test]
    fn idx_3_lists_names_without_excluded_ones() {
        let top = std::env::temp_dir().join(format!("alcedo-walk-{}", std::process::id()));
        fs::create_dir_all(top.join("資料/深い")).unwrap();
        fs::create_dir_all(top.join("skip/in")).unwrap();
        for file in ["資料/深い/見積.xlsx", "資料/a.tmp", "skip/in/b.txt"] {
            fs::write(top.join(file), "").unwrap();
        }
        let index = read_folders(top.clone(), "X:", &scope(), || false).unwrap();
        let mut paths: Vec<String> = (1..index.len() as u32).map(|id| index.path(id)).collect();
        paths.sort();
        fs::remove_dir_all(&top).unwrap();
        assert_eq!(
            paths,
            ["X:\\資料", "X:\\資料\\深い", "X:\\資料\\深い\\見積.xlsx"]
        );
    }

    #[test]
    fn idx_3_a_trailing_period_is_part_of_the_folder_name() {
        let top = std::env::temp_dir().join(format!("alcedo-period-{}", std::process::id()));
        let mut whole = OsString::from(r"\\?\");
        whole.push(&top);
        let whole = PathBuf::from(whole);
        for (folder, file) in [("資料", "a.txt"), ("資料.", "b.txt")] {
            fs::create_dir_all(whole.join(folder)).unwrap();
            fs::write(whole.join(folder).join(file), "").unwrap();
        }
        let index = read_folders(top, "X:", &scope(), || false);
        fs::remove_dir_all(&whole).unwrap();
        assert_eq!(
            paths(&index.unwrap()),
            [
                "X:\\資料",
                "X:\\資料.",
                "X:\\資料.\\b.txt",
                "X:\\資料\\a.txt"
            ]
        );
    }

    #[test]
    fn idx_6_does_not_follow_links() {
        let top = std::env::temp_dir().join(format!("alcedo-link-{}", std::process::id()));
        fs::create_dir_all(top.join("real")).unwrap();
        fs::write(top.join("real/a.txt"), "").unwrap();
        let made = std::process::Command::new("cmd")
            .args(["/c", "mklink", "/J"])
            .args([top.join("link"), top.join("real")])
            .output()
            .unwrap();
        assert!(made.status.success());
        let index = read_folders(top.clone(), "X:", &scope(), || false).unwrap();
        let mut paths: Vec<String> = (1..index.len() as u32).map(|id| index.path(id)).collect();
        paths.sort();
        fs::remove_dir(top.join("link")).unwrap();
        fs::remove_dir_all(&top).unwrap();
        assert_eq!(paths, ["X:\\link", "X:\\real", "X:\\real\\a.txt"]);
    }

    fn paths(index: &Index) -> Vec<String> {
        let mut paths: Vec<String> = (1..index.len() as u32).map(|id| index.path(id)).collect();
        paths.sort();
        paths
    }

    fn stale(trees: &[&str], folders: &[&str]) -> Stale {
        let mut stale = Stale::default();
        trees.iter().for_each(|path| stale.tree(path));
        folders.iter().for_each(|path| stale.folder(path));
        stale
    }

    #[test]
    fn idx_8_rereads_only_changed_folders() {
        let top = std::env::temp_dir().join(format!("alcedo-reread-{}", std::process::id()));
        fs::create_dir_all(top.join("変わる/中")).unwrap();
        fs::create_dir_all(top.join("静か")).unwrap();
        for file in ["変わる/old.txt", "変わる/中/keep.txt", "静か/a.txt"] {
            fs::write(top.join(file), "").unwrap();
        }
        let old = read_folders(top.clone(), "X:", &scope(), || false).unwrap();
        fs::remove_file(top.join("変わる/old.txt")).unwrap();
        fs::create_dir_all(top.join("変わる/新しい/深い")).unwrap();
        fs::write(top.join("変わる/新しい/深い/new.txt"), "").unwrap();
        fs::write(top.join("変わる/中/unseen.txt"), "").unwrap();
        fs::write(top.join("静か/unseen.txt"), "").unwrap();
        let read = |stale: &Stale| {
            paths(&reread(&old, stale, top.clone(), "X:", &scope(), || false).unwrap())
        };
        let nothing = read(&stale(&[], &[]));
        let folder = read(&stale(&[], &["x:\\変わる"]));
        let tree = read(&stale(&["X:\\変わる\\"], &[]));
        let all = read(&stale(&["X:"], &[]));
        fs::remove_dir_all(&top).unwrap();
        assert_eq!(nothing, paths(&old));
        let kept = ["X:\\変わる", "X:\\変わる\\中", "X:\\変わる\\中\\keep.txt"];
        let new = [
            "X:\\変わる\\新しい",
            "X:\\変わる\\新しい\\深い",
            "X:\\変わる\\新しい\\深い\\new.txt",
        ];
        let quiet = ["X:\\静か", "X:\\静か\\a.txt"];
        let sorted = |parts: &[&[&str]]| {
            let mut all: Vec<String> = parts.concat().iter().map(|s| s.to_string()).collect();
            all.sort();
            all
        };
        assert_eq!(folder, sorted(&[&kept, &new, &quiet]));
        let inner = ["X:\\変わる\\中\\unseen.txt"];
        assert_eq!(tree, sorted(&[&kept, &new, &quiet, &inner]));
        let rest = ["X:\\静か\\unseen.txt"];
        assert_eq!(all, sorted(&[&kept, &new, &quiet, &inner, &rest]));
    }

    #[test]
    fn idx_10_a_place_with_slashes_is_read_again() {
        let stale = |path| {
            let mut stale = Stale::default();
            stale.tree(path);
            (stale.trees, stale.folders)
        };
        assert_eq!(stale("G:/資料/"), stale("G:\\資料"));
        assert_eq!(stale("G:/"), stale("G:\\"));
    }

    #[test]
    fn idx_10_a_place_that_appeared_later_is_found() {
        let top = std::env::temp_dir().join(format!("alcedo-place-{}", std::process::id()));
        fs::create_dir_all(&top).unwrap();
        let scope = Scope::new(&Rules {
            roots: vec!["X:\\共有\\設計".into()],
            ..Rules::default()
        });
        let old = read_folders(top.clone(), "X:", &scope, || false).unwrap();
        fs::create_dir_all(top.join("共有/設計")).unwrap();
        fs::write(top.join("共有/設計/a.txt"), "").unwrap();
        let place = stale(&["X:\\共有\\設計"], &[]);
        let index = reread(&old, &place, top.clone(), "X:", &scope, || false).unwrap();
        fs::remove_dir_all(&top).unwrap();
        assert!(paths(&index).contains(&"X:\\共有\\設計\\a.txt".to_owned()));
    }

    #[test]
    fn idx_4_missing_drive_is_an_error() {
        assert!(read_folders("Q:\\alcedo-missing".into(), "X:", &scope(), || false).is_err());
    }
}

//! 管理者権限を使わない、NTFS の変更履歴の読み取り。

use crate::index::Index;
use crate::merge::Changes;
use crate::mft::{self, FIRST_USER_RECORD};
use crate::normalize::normalize;
use crate::protocol::{Node, Position};
use crate::scope::{Folder, Scope};
use crate::volume::{self, CHANGES_LIMIT};
use std::collections::{HashMap, HashSet};
use std::ffi::{OsStr, OsString};
use std::fs::{File, OpenOptions};
use std::io;
use std::os::windows::ffi::OsStringExt;
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle};
use windows::Win32::Foundation::{
    ERROR_FILE_NOT_FOUND, ERROR_INVALID_PARAMETER, ERROR_PATH_NOT_FOUND, HANDLE,
};
use windows::Win32::Storage::FileSystem::*;
use windows::Win32::System::Ioctl::*;
use windows::core::{HSTRING, PWSTR};

/// `FSCTL_READ_UNPRIVILEGED_USN_JOURNAL`（`winioctl.h` の定義。`windows` クレートにはない）。
const READ_WITHOUT_PRIVILEGE: u32 = 0x0009_03AB;

const LONGEST_PATH: usize = 1 << 15;
const TRIES: usize = 3;
const SEPARATOR: u16 = b'\\' as u16;
const SHARE_ALL: u32 = FILE_SHARE_READ.0 | FILE_SHARE_WRITE.0 | FILE_SHARE_DELETE.0;
const OPEN_ITSELF: u32 = FILE_FLAG_BACKUP_SEMANTICS.0 | FILE_FLAG_OPEN_REPARSE_POINT.0;
const LEAVES_A_NAME: u32 = USN_REASON_FILE_DELETE
    | USN_REASON_RENAME_OLD_NAME
    | USN_REASON_RENAME_NEW_NAME
    | USN_REASON_HARD_LINK_CHANGE;

/// 開いた変更履歴。
pub struct Journal {
    file: File,
    drive: String,
    id: u64,
    end: i64,
}

/// 変更履歴の続きを読んだ結果。
pub enum Caught {
    /// 次に読む位置と、索引に関わる変更。
    Changes(Position, Changes),
    /// 変更を追えず、全件の読み取りが要る。
    Lost,
}

/// 1 つの番号について、変更履歴に残っていたこと。
struct Seen {
    reference: u64,
    parents: Vec<u32>,
    created: bool,
    leaves_a_name: bool,
}

/// 変更履歴に出てきた番号のうち、索引にあるもの。
#[derive(Default)]
struct Known {
    names: HashMap<u32, usize>,
    folders: HashSet<u32>,
}

/// 番号から引いた、今の内容。
struct Now {
    folder: bool,
    names: Vec<Node>,
}

/// 開けなかった番号の扱い。
#[derive(Debug, PartialEq, Eq)]
enum Fate {
    /// 索引から消す。
    Gone,
    /// 索引の内容を保つ。
    Kept,
    /// 全件の読み取りが要る。
    Unclear,
}

impl Journal {
    /// ドライブ（例：`C:`）の変更履歴の開始。
    ///
    /// NTFS でないドライブと、変更履歴が無効なドライブではエラーを返す。
    pub fn open(drive: &str) -> io::Result<Self> {
        let file = OpenOptions::new()
            .access_mode(FILE_TRAVERSE.0)
            .share_mode(SHARE_ALL)
            .open(format!(r"\\.\{drive}"))?;
        let mut data = USN_JOURNAL_DATA_V0::default();
        volume::control(
            &file,
            FSCTL_QUERY_USN_JOURNAL,
            &(),
            volume::as_bytes_mut(&mut data),
        )?;
        Ok(Journal {
            file,
            drive: drive.to_owned(),
            id: data.UsnJournalID,
            end: data.NextUsn,
        })
    }

    /// 開いたときの、変更履歴の末尾の位置。
    pub fn end(&self) -> Position {
        Position {
            journal: self.id,
            next: self.end,
        }
    }

    /// 前回の位置から、開いたときの末尾までの変更のうち、索引に関わるものの読み取り。
    ///
    /// 読んでいる間に親フォルダーが別のものに入れ替わった場合は、内容を引き直す。
    pub fn read(&self, since: Position, index: &Index, scope: &Scope) -> io::Result<Caught> {
        if since.journal != self.id {
            return Ok(Caught::Lost);
        }
        let mut seen = HashMap::new();
        let next = volume::visit(
            &self.file,
            READ_WITHOUT_PRIVILEGE,
            self.id,
            since.next..self.end,
            |record| {
                note(
                    &mut seen,
                    record.FileReferenceNumber,
                    record.ParentFileReferenceNumber as u32,
                    record.Reason,
                )
            },
        )?;
        let Some(next) = next else {
            return Ok(Caught::Lost);
        };
        let known = Known::new(index, &seen);
        let related = related(&seen, &known);
        if related.len() > CHANGES_LIMIT {
            return Ok(Caught::Lost);
        }
        let mut reader = Reader {
            journal: self,
            scope,
            parents: HashMap::new(),
            path: vec![0; LONGEST_PATH],
        };
        for _ in 0..TRIES {
            let Some(changes) = reader.changes(&related, &seen, &known) else {
                return Ok(Caught::Lost);
            };
            if reader.is_settled() {
                let position = Position {
                    journal: self.id,
                    next,
                };
                return Ok(Caught::Changes(position, changes));
            }
            reader.parents.clear();
        }
        Ok(Caught::Lost)
    }
}

/// 変更履歴の記録 1 件の取り込み。
///
/// 番号が別のファイルに再利用されたときは、前のファイルの記録を捨てる。
fn note(seen: &mut HashMap<u32, Seen>, reference: u64, parent: u32, reason: u32) {
    let number = reference as u32;
    if number < FIRST_USER_RECORD {
        return;
    }
    let new = || Seen {
        reference,
        parents: Vec::new(),
        created: false,
        leaves_a_name: false,
    };
    let entry = seen.entry(number).or_insert_with(new);
    if entry.reference != reference {
        *entry = new();
    }
    if !entry.parents.contains(&parent) {
        entry.parents.push(parent);
    }
    entry.created |= reason & USN_REASON_FILE_CREATE != 0;
    entry.leaves_a_name |= reason & LEAVES_A_NAME != 0;
}

impl Known {
    /// 変更履歴に出てきた番号の、索引からの検索。
    fn new(index: &Index, seen: &HashMap<u32, Seen>) -> Self {
        let mut known = Known::default();
        if seen.is_empty() {
            return known;
        }
        let parents: HashSet<u32> = seen
            .values()
            .flat_map(|s| s.parents.iter().copied())
            .collect();
        for (id, &record) in index.records.iter().enumerate() {
            if seen.contains_key(&record) {
                *known.names.entry(record).or_default() += 1;
            }
            let is_folder = index.is_folder(id as u32);
            if is_folder && (parents.contains(&record) || seen.contains_key(&record)) {
                known.folders.insert(record);
            }
        }
        known
    }
}

/// 索引に関わる番号の選び出し。
///
/// 対象の外で作って中身を入れたフォルダーが、後から対象の中に移ることがあるため、選んだ番号の子も選ぶ。
fn related(seen: &HashMap<u32, Seen>, known: &Known) -> HashSet<u32> {
    let mut children: HashMap<u32, Vec<u32>> = HashMap::new();
    for (&number, seen) in seen {
        for &parent in &seen.parents {
            children.entry(parent).or_default().push(number);
        }
    }
    let mut waiting: Vec<u32> = seen
        .iter()
        .filter(|(number, seen)| {
            known.names.contains_key(number)
                || seen.parents.iter().any(|p| known.folders.contains(p))
        })
        .map(|(&number, _)| number)
        .collect();
    let mut related = HashSet::new();
    while let Some(number) = waiting.pop() {
        if related.insert(number) {
            waiting.extend(children.get(&number).into_iter().flatten());
        }
    }
    related
}

/// 開けなかった番号の扱いの決定。
fn fate(error: &io::Error, seen: &Seen, number: u32, known: &Known) -> Fate {
    let is_gone = volume::is_error(error, ERROR_INVALID_PARAMETER.0) || is_missing(error);
    if is_gone || seen.created {
        return Fate::Gone;
    }
    match known.names.get(&number) {
        Some(_) if !seen.leaves_a_name => Fate::Kept,
        None => Fate::Kept,
        Some(1) if !known.folders.contains(&number) => Fate::Gone,
        Some(_) => Fate::Unclear,
    }
}

/// パスが見つからないエラーかの判定。
fn is_missing(error: &io::Error) -> bool {
    volume::is_error(error, ERROR_FILE_NOT_FOUND.0)
        || volume::is_error(error, ERROR_PATH_NOT_FOUND.0)
}

/// 番号から今の内容を引く処理。1 回の読み取りの間、親フォルダーの番号を使い回す。
///
/// 名前は対にならないサロゲートを含みうるため、開くためのパスは UTF-16 のまま扱う。
struct Reader<'a> {
    journal: &'a Journal,
    scope: &'a Scope,
    parents: HashMap<Vec<u16>, u32>,
    path: Vec<u16>,
}

impl Reader<'_> {
    /// 選んだ番号の、今の内容。変更を追えない場合は `None` を返す。
    fn changes(
        &mut self,
        related: &HashSet<u32>,
        seen: &HashMap<u32, Seen>,
        known: &Known,
    ) -> Option<Changes> {
        let mut changes = Changes::default();
        for &number in related {
            let seen = &seen[&number];
            let now = match self.now(number, seen.reference) {
                Ok(now) => now?,
                Err(error) => match fate(&error, seen, number, known) {
                    Fate::Gone => Now {
                        folder: false,
                        names: Vec::new(),
                    },
                    Fate::Kept => continue,
                    Fate::Unclear => return None,
                },
            };
            if now.names.is_empty() && !known.names.contains_key(&number) {
                continue;
            }
            changes.changed.insert(number);
            if now.folder {
                let folders = now.names.into_iter().map(|name| (name, seen.created));
                changes.folders.extend(folders);
            } else {
                changes.files.extend(now.names);
            }
        }
        Some(changes)
    }

    /// 使い回した番号が、今も同じパスのフォルダーを指すかの判定。
    ///
    /// 開けなくなったパスは、別のフォルダーに入れ替わったとはみなさない。
    fn is_settled(&self) -> bool {
        let mut parents = self.parents.iter();
        !parents.any(|(path, &number)| self.number(path).is_ok_and(|now| now != number))
    }

    /// 番号から引いた今の内容。検索の対象に入らない名前は含めない。
    ///
    /// 引いている間に改名が続いて定まらない場合は `None` を返す。
    fn now(&mut self, number: u32, reference: u64) -> io::Result<Option<Now>> {
        for _ in 0..TRIES {
            let file = self.open(reference)?;
            match self.names(number, &file) {
                Ok(None) => {}
                Err(error) if is_missing(&error) => {}
                now => return now,
            }
        }
        Ok(None)
    }

    /// 番号で指すファイルかフォルダーを、中身を読まずに開く処理。
    fn open(&self, reference: u64) -> io::Result<File> {
        let target = FILE_ID_DESCRIPTOR {
            dwSize: size_of::<FILE_ID_DESCRIPTOR>() as u32,
            Type: FileIdType,
            Anonymous: FILE_ID_DESCRIPTOR_0 {
                FileId: reference as i64,
            },
        };
        // SAFETY: 構造体は呼び出しの間有効で、返ったハンドルにはほかに所有者がいない。
        unsafe {
            OpenFileById(
                HANDLE(self.journal.file.as_raw_handle()),
                &target,
                0,
                FILE_SHARE_MODE(SHARE_ALL),
                None,
                FILE_FLAGS_AND_ATTRIBUTES(OPEN_ITSELF),
            )
            .map(|handle| File::from_raw_handle(handle.0))
        }
        .map_err(|_| io::Error::last_os_error())
    }

    /// 開いたファイルかフォルダーの、対象に入る名前。
    ///
    /// 対象に入る名前があり、親の番号を引く間にパスが変わった場合は `None` を返す。
    fn names(&mut self, number: u32, file: &File) -> io::Result<Option<Now>> {
        let information = information(file)?;
        let folder = information.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY.0 != 0;
        let written = information.ftLastWriteTime;
        let modified =
            mft::unix_seconds((written.dwHighDateTime as u64) << 32 | written.dwLowDateTime as u64);
        let path = self.path(file)?;
        let paths = if information.nNumberOfLinks > 1 {
            self.links(&path)?
        } else {
            vec![path.clone()]
        };
        let mut names = Vec::new();
        for path in &paths {
            let Some(end) = path.iter().rposition(|&unit| unit == SEPARATOR) else {
                continue;
            };
            let parent = &path[..end];
            let [whole, above, name] =
                [path, parent, &path[end + 1..]].map(String::from_utf16_lossy);
            if self.is_target(&whole, &above, &name, folder) {
                names.push(Node {
                    record: number,
                    parent: self.parent(parent)?,
                    modified,
                    name,
                });
            }
        }
        let is_same = names.is_empty() || self.path(file)? == path;
        Ok(is_same.then_some(Now { folder, names }))
    }

    /// 検索の対象に入るかの判定。
    fn is_target(&self, path: &str, parent: &str, name: &str, folder: bool) -> bool {
        let place = |path: &str| self.scope.place(&format!("{}{path}", self.journal.drive));
        // NTFS は、使用中に削除されたファイルを `$Extend` の中へ移す。
        if name.is_empty() || path.starts_with("\\$Extend\\") {
            false
        } else if folder {
            place(path) != Folder::Dropped
        } else {
            self.scope.keeps_file(place(parent), &normalize(name))
        }
    }

    /// 親フォルダーの番号。`path` は、ドライブ名のない `\` 始まりのパスか、空（ドライブ）とする。
    fn parent(&mut self, path: &[u16]) -> io::Result<u32> {
        if let Some(&number) = self.parents.get(path) {
            return Ok(number);
        }
        let number = self.number(path)?;
        self.parents.insert(path.to_owned(), number);
        Ok(number)
    }

    /// フォルダーを開いて引いた番号。`path` は `parent` と同じ形とする。
    fn number(&self, path: &[u16]) -> io::Result<u32> {
        let mut folder = OsString::from(&self.journal.drive);
        folder.push(OsString::from_wide(path));
        folder.push("\\");
        record(&folder)
    }

    /// 開いたファイルの、ドライブ名のないパス。
    fn path(&mut self, file: &File) -> io::Result<Vec<u16>> {
        // SAFETY: 受け取り先の長さはスライスが持つ。
        let length = unsafe {
            GetFinalPathNameByHandleW(
                HANDLE(file.as_raw_handle()),
                &mut self.path,
                VOLUME_NAME_NONE,
            )
        } as usize;
        if length == 0 || length > self.path.len() {
            return Err(io::Error::last_os_error());
        }
        Ok(self.path[..length].to_vec())
    }

    /// 同じファイルを指すすべての名前（ハードリンク）の、ドライブ名のないパス。
    fn links(&mut self, path: &[u16]) -> io::Result<Vec<Vec<u16>>> {
        let mut first: Vec<u16> = format!(r"\\?\{}", self.journal.drive)
            .encode_utf16()
            .collect();
        first.extend_from_slice(path);
        let first = HSTRING::from_wide(&first);
        let mut found = Vec::new();
        let mut length = self.path.len() as u32;
        // SAFETY: 受け取り先は `length` の長さを持ち、開いた検索はここで 1 回だけ閉じる。
        unsafe {
            let search = FindFirstFileNameW(&first, 0, &mut length, PWSTR(self.path.as_mut_ptr()))
                .map_err(|_| io::Error::last_os_error())?;
            loop {
                let end = (length as usize).min(self.path.len());
                let name = self.path[..end].split(|&unit| unit == 0).next();
                found.push(name.unwrap_or_default().to_vec());
                length = self.path.len() as u32;
                if FindNextFileNameW(search, &mut length, PWSTR(self.path.as_mut_ptr())).is_err() {
                    break;
                }
            }
            let _ = FindClose(search);
        }
        Ok(found)
    }
}

/// 開いたファイルの情報。
fn information(file: &File) -> io::Result<BY_HANDLE_FILE_INFORMATION> {
    let mut information = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: ハンドルは `file` が所有し、受け取り先は呼び出しの間有効である。
    unsafe { GetFileInformationByHandle(HANDLE(file.as_raw_handle()), &mut information) }
        .map_err(|_| io::Error::last_os_error())?;
    Ok(information)
}

/// ドライブ名から始まるパスの、ドライブの中での識別番号。
pub fn record(path: impl AsRef<OsStr>) -> io::Result<u32> {
    let mut whole = OsString::from(r"\\?\");
    whole.push(path);
    let file = OpenOptions::new()
        .access_mode(0)
        .share_mode(SHARE_ALL)
        .custom_flags(OPEN_ITSELF)
        .open(whole)?;
    Ok(information(&file)?.nFileIndexLow)
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::index::{Builder, Item};
    use crate::merge::{Merged, merge};
    use crate::scope::Rules;
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicBool, Ordering};

    /// 実物の NTFS のドライブに作った作業用フォルダーと、その索引。
    pub struct Place {
        pub work: PathBuf,
        pub drive: String,
        pub rules: Rules,
        pub index: Index,
        pub position: Position,
    }

    impl Drop for Place {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.work);
        }
    }

    /// 中身を渡して作った作業用フォルダー。末尾が `/` のものはフォルダーとする。
    ///
    /// `対象` を検索する場所とし、`対象の外` は索引に入れない。
    pub fn place(name: &str, items: &[&str]) -> Place {
        let temporary = fs::canonicalize(std::env::temp_dir()).unwrap();
        let work = PathBuf::from(temporary.to_str().unwrap().trim_start_matches(r"\\?\"))
            .join(format!("alcedo-journal-{name}-{}", std::process::id()));
        for folder in ["対象", "対象の外"] {
            fs::create_dir_all(work.join(folder)).unwrap();
        }
        for item in items {
            put(&work, item);
        }
        let drive = work.to_str().unwrap()[..2].to_owned();
        let position = Journal::open(&drive).unwrap().end();
        let root = work.join("対象");
        let rules = Rules {
            roots: vec![root.to_str().unwrap().to_owned()],
            folder_names: vec!["out".into()],
            extensions: vec!["tmp".into()],
            ..Rules::default()
        };
        let index = seed(&rules, &drive, &root);
        Place {
            work,
            drive,
            rules,
            index,
            position,
        }
    }

    /// 作業用フォルダーの中の、ファイルかフォルダーの作成。
    fn put(work: &Path, item: &str) {
        let path = work.join(item);
        if item.ends_with('/') {
            fs::create_dir_all(path).unwrap();
        } else {
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, "").unwrap();
        }
    }

    /// 管理者権限を使わない、フォルダー 1 つの索引の作成。
    fn seed(rules: &Rules, drive: &str, root: &Path) -> Index {
        let scope = Scope::new(rules);
        let number = |path: &Path| record(path.to_str().unwrap()).unwrap();
        let top = PathBuf::from(format!("{drive}\\"));
        let mut builder = Builder::new(&scope, drive, number(&top));
        let mut folders: Vec<PathBuf> = root.ancestors().map(Path::to_owned).collect();
        folders.pop();
        folders.reverse();
        let mut files = Vec::new();
        let mut at = 0;
        while let Some(path) = folders.get(at).cloned() {
            builder.folder(Item {
                record: number(&path),
                parent: number(path.parent().unwrap()),
                modified: 0,
                name: path.file_name().unwrap().to_str().unwrap(),
            });
            if path.starts_with(root) {
                for entry in fs::read_dir(&path).unwrap() {
                    let path = entry.unwrap().path();
                    let list = if path.is_dir() {
                        &mut folders
                    } else {
                        &mut files
                    };
                    list.push(path);
                }
            }
            at += 1;
        }
        let mut builder = builder.files();
        for path in files {
            builder.file(Item {
                record: number(&path),
                parent: number(path.parent().unwrap()),
                modified: 0,
                name: path.file_name().unwrap().to_str().unwrap(),
            });
        }
        builder.finish()
    }

    impl Place {
        /// 作業用フォルダーの中のパス。
        pub fn path(&self, name: &str) -> PathBuf {
            self.work.join(name)
        }

        /// ファイルかフォルダーの作成。末尾が `/` のものはフォルダーとする。
        fn put(&self, item: &str) {
            put(&self.work, item);
        }

        /// ファイルかフォルダーの改名と移動。
        fn rename(&self, from: &str, to: &str) {
            fs::rename(self.path(from), self.path(to)).unwrap();
        }

        /// 前回からの変更の取り込み。
        fn catch(&mut self) -> Merged {
            let scope = Scope::new(&self.rules);
            let journal = Journal::open(&self.drive).unwrap();
            let caught = journal.read(self.position, &self.index, &scope).unwrap();
            let Caught::Changes(position, changes) = caught else {
                panic!("変更を追えない");
            };
            self.position = position;
            let merged = merge(&self.index, &scope, &self.drive, &changes);
            if let Merged::Updated(index) = &merged {
                self.index = (**index).clone();
            }
            merged
        }

        /// 索引にある、`対象` の中のもの。
        fn found(&self) -> Vec<String> {
            let top = format!("{}\\", self.path("対象").to_str().unwrap());
            let mut found: Vec<String> = (0..self.index.len() as u32)
                .filter_map(|id| self.index.path(id).strip_prefix(&top).map(str::to_owned))
                .collect();
            found.sort();
            found
        }
    }

    #[test]
    fn idx_13_reading_ends_at_the_end_seen_when_opened() {
        let place = place("bounded", &["対象/0.txt"]);
        let journal = Journal::open(&place.drive).unwrap();
        for at in 0..8000 {
            place.rename(&format!("対象/{at}.txt"), &format!("対象/{}.txt", at + 1));
        }
        let written = Journal::open(&place.drive).unwrap().end;
        let scope = Scope::new(&place.rules);
        let caught = journal.read(place.position, &place.index, &scope).unwrap();
        let Caught::Changes(position, _) = caught else {
            panic!("変更を追えない");
        };
        assert!((journal.end..written).contains(&position.next));
    }

    #[test]
    fn idx_14_catches_create_rename_move_and_delete() {
        let items = [
            "対象/残る.txt",
            "対象/前.txt",
            "対象/消す.txt",
            "対象/出す.txt",
            "対象/束/中.txt",
            "対象の外/入れる.txt",
        ];
        let mut place = place("basic", &items);
        assert_eq!(
            place.found(),
            [
                "出す.txt",
                "前.txt",
                "束",
                "束\\中.txt",
                "残る.txt",
                "消す.txt"
            ]
        );
        place.put("対象/新しい/深い/作る.txt");
        place.rename("対象/前.txt", "対象/後.txt");
        place.rename("対象/束", "対象/新しい/束2");
        place.rename("対象/出す.txt", "対象の外/出す.txt");
        place.rename("対象の外/入れる.txt", "対象/入れる.txt");
        fs::remove_file(place.path("対象/消す.txt")).unwrap();
        assert!(matches!(place.catch(), Merged::Updated(_)));
        assert_eq!(
            place.found(),
            [
                "入れる.txt",
                "後.txt",
                "新しい",
                "新しい\\束2",
                "新しい\\束2\\中.txt",
                "新しい\\深い",
                "新しい\\深い\\作る.txt",
                "残る.txt"
            ]
        );
        assert_eq!(place.catch(), Merged::Same);
        fs::remove_dir_all(place.path("対象/新しい")).unwrap();
        place.catch();
        assert_eq!(place.found(), ["入れる.txt", "後.txt", "残る.txt"]);
    }

    #[test]
    fn idx_14_catches_every_name_of_a_hard_link() {
        let mut place = place("link", &["対象/元.txt", "対象/束/"]);
        fs::hard_link(place.path("対象/元.txt"), place.path("対象/束/別名.txt")).unwrap();
        fs::hard_link(place.path("対象/元.txt"), place.path("対象の外/外.txt")).unwrap();
        place.catch();
        assert_eq!(place.found(), ["元.txt", "束", "束\\別名.txt"]);
        fs::remove_file(place.path("対象/元.txt")).unwrap();
        place.catch();
        assert_eq!(place.found(), ["束", "束\\別名.txt"]);
    }

    #[test]
    fn idx_13_catches_changes_under_a_name_with_a_broken_surrogate() {
        let mut place = place("surrogate", &["対象/残る.txt"]);
        let name = |end: &str| {
            let mut units = vec![u16::from(b'a'), 0xD800];
            units.extend(end.encode_utf16());
            OsString::from_wide(&units)
        };
        let folder = place.path("対象").join(name(""));
        fs::create_dir(&folder).unwrap();
        fs::write(folder.join("中.txt"), "").unwrap();
        place.catch();
        fs::write(folder.join(name(".txt")), "").unwrap();
        fs::hard_link(folder.join(name(".txt")), folder.join("別名.txt")).unwrap();
        place.catch();
        assert_eq!(
            place.found(),
            [
                "a\u{FFFD}",
                "a\u{FFFD}\\a\u{FFFD}.txt",
                "a\u{FFFD}\\中.txt",
                "a\u{FFFD}\\別名.txt",
                "残る.txt"
            ]
        );
    }

    #[test]
    fn idx_13_a_folder_swapped_while_reading_is_noticed() {
        let place = place("swapped", &["対象/一/a.txt", "対象/二/b.txt"]);
        let journal = Journal::open(&place.drive).unwrap();
        let scope = Scope::new(&place.rules);
        let mut reader = Reader {
            journal: &journal,
            scope: &scope,
            parents: HashMap::new(),
            path: vec![0; LONGEST_PATH],
        };
        let one = place.path("対象").join("一");
        let units: Vec<u16> = one.to_str().unwrap()[2..].encode_utf16().collect();
        let former = reader.parent(&units).unwrap();
        assert!(reader.is_settled());
        place.rename("対象/一", "対象/古い");
        assert!(reader.is_settled());
        place.rename("対象/二", "対象/一");
        assert!(!reader.is_settled());
        reader.parents.clear();
        assert_ne!(reader.parent(&units).unwrap(), former);
        assert!(reader.is_settled());
    }

    #[test]
    fn idx_14_catches_a_folder_filled_before_moving_in() {
        let mut place = place("filled", &["対象/残る.txt"]);
        place.put("対象の外/新しい/中/作る.txt");
        place.rename("対象の外/新しい", "対象/新しい");
        assert!(matches!(place.catch(), Merged::Updated(_)));
        assert_eq!(
            place.found(),
            ["新しい", "新しい\\中", "新しい\\中\\作る.txt", "残る.txt"]
        );
    }

    #[test]
    fn idx_16_an_unknown_folder_moving_in_needs_everything() {
        let mut place = place("unknown", &["対象の外/前から/中.txt"]);
        place.rename("対象の外/前から", "対象/前から");
        assert_eq!(place.catch(), Merged::NeedsFull);
    }

    #[test]
    fn idx_15_changes_outside_the_target_are_ignored() {
        let mut place = place("outside", &["対象/残る.txt", "対象/out/中.txt"]);
        place.put("対象の外/a.txt");
        place.put("対象/b.tmp");
        place.put("対象/out/c.txt");
        place.put("対象/d.txt");
        fs::remove_file(place.path("対象/d.txt")).unwrap();
        assert_eq!(place.catch(), Merged::Same);
        place.put("対象/b.txt");
        assert!(matches!(place.catch(), Merged::Updated(_)));
        assert_eq!(place.found(), ["b.txt", "残る.txt"]);
    }

    #[test]
    fn idx_15_renames_outside_the_target_do_not_lose_the_changes() {
        let place = place("restless", &["対象/残る.txt", "0.txt"]);
        let scope = Scope::new(&place.rules);
        let is_done = AtomicBool::new(false);
        let mut since = place.position;
        let mut lost = 0;
        let mut failed = 0;
        std::thread::scope(|threads| {
            threads.spawn(|| {
                while !is_done.load(Ordering::Relaxed) {
                    place.rename("0.txt", "1.txt");
                    place.rename("1.txt", "0.txt");
                }
            });
            for _ in 0..1000 {
                let Ok(journal) = Journal::open(&place.drive) else {
                    failed += 1;
                    continue;
                };
                match journal.read(since, &place.index, &scope) {
                    Ok(Caught::Changes(..)) => {}
                    Ok(Caught::Lost) => lost += 1,
                    Err(_) => failed += 1,
                }
                since = journal.end();
            }
            is_done.store(true, Ordering::Relaxed);
        });
        assert_eq!((lost, failed), (0, 0));
    }

    #[test]
    fn idx_16_a_broken_history_needs_everything() {
        let place = place("broken", &[]);
        let journal = Journal::open(&place.drive).unwrap();
        let scope = Scope::new(&place.rules);
        for position in [
            Position {
                journal: place.position.journal.wrapping_add(1),
                ..place.position
            },
            Position {
                next: 1,
                ..place.position
            },
        ] {
            let caught = journal.read(position, &place.index, &scope).unwrap();
            assert!(matches!(caught, Caught::Lost), "{position:?}");
        }
    }

    const CREATE: u32 = USN_REASON_FILE_CREATE;
    const RENAME: u32 = USN_REASON_RENAME_NEW_NAME;

    #[test]
    fn idx_14_a_reused_number_forgets_the_former_file() {
        let mut seen = HashMap::new();
        note(&mut seen, 1 << 48 | 30, 100, CREATE | RENAME);
        note(&mut seen, 2 << 48 | 30, 200, 0);
        note(&mut seen, 2 << 48 | 30, 201, RENAME);
        note(&mut seen, 5, 5, 0);
        assert_eq!(seen.len(), 1);
        let seen = &seen[&30];
        assert_eq!((seen.reference, seen.created), (2 << 48 | 30, false));
        assert_eq!(seen.parents, [200, 201]);
        assert!(seen.leaves_a_name);
    }

    #[test]
    fn idx_14_unreadable_files_keep_the_index_unless_a_name_may_be_gone() {
        let known = Known {
            names: [(30, 1), (31, 2), (32, 1)].into(),
            folders: [32].into(),
        };
        let fate = |code: u32, number, reason| {
            let mut seen = HashMap::new();
            note(&mut seen, number as u64, 100, reason);
            super::fate(
                &io::Error::from_raw_os_error(code as i32),
                &seen[&number],
                number,
                &known,
            )
        };
        assert_eq!(fate(87, 31, 0), Fate::Gone);
        assert_eq!(fate(2, 32, 0), Fate::Gone);
        assert_eq!(fate(5, 30, 0), Fate::Kept);
        assert_eq!(fate(5, 30, RENAME), Fate::Gone);
        assert_eq!(fate(5, 31, RENAME), Fate::Unclear);
        assert_eq!(fate(5, 32, RENAME), Fate::Unclear);
        assert_eq!(fate(5, 32, CREATE), Fate::Gone);
        assert_eq!(fate(5, 33, RENAME), Fate::Kept);
    }
}

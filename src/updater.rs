//! 決まった間隔での索引の更新。

use crate::engine::{Drive, Engine, now, widens};
use crate::index::Index;
use crate::merge::{Merged, merge, read_changes, read_full};
use crate::mft::ROOT_RECORD;
use crate::pipe;
use crate::protocol::{Position, Reply, Request, read_reply, write_requests};
use crate::scope::{Folder, Rules, Scope};
use crate::walk::{Stale, reread};
use crate::watch::Watch;
use std::collections::HashMap;
use std::io::{self, BufReader};
use std::sync::Arc;
use std::time::Duration;
use windows::Win32::Storage::FileSystem::{GetDriveTypeW, GetVolumeInformationW, QueryDosDeviceW};
use windows::Win32::System::Threading::{
    GetCurrentThread, SetThreadPriority, THREAD_MODE_BACKGROUND_BEGIN,
};
use windows::Win32::System::WindowsProgramming::{DRIVE_FIXED, DRIVE_REMOVABLE};
use windows::core::HSTRING;

const CONNECT_LIMIT: Duration = Duration::from_secs(30);
const LONGEST_SLEEP: Duration = Duration::from_secs(3600);
const DAY: u64 = 86_400;

/// 更新で使う、アプリの外とのやり取り。
pub struct Outside {
    /// 索引役が接続するパイプの名前。
    pub pipe: String,
    /// 索引役の起動。
    pub launch: Box<dyn Fn() -> io::Result<()> + Send>,
    /// 更新が 1 回終わるたびに呼ぶ処理。
    pub updated: Box<dyn Fn() + Send>,
}

/// 一覧をすべて読んだ後の、変更の監視。
struct Listing {
    watch: Watch,
    read: u64,
}

/// 索引の更新の繰り返し。
///
/// 専用のスレッドで呼び、戻らない。
pub fn run(engine: &Engine, outside: &Outside) -> ! {
    // SAFETY: 自分のスレッドの優先度を変えるだけで、ポインタを渡さない。
    let _ = unsafe { SetThreadPriority(GetCurrentThread(), THREAD_MODE_BACKGROUND_BEGIN) };
    let mut listings: HashMap<String, Listing> = HashMap::new();
    loop {
        let (rules, drives) = wait_for_due(engine);
        let status = engine.status();
        listings.retain(|name, _| status.iter().any(|status| status.drive == *name));
        let (local, others): (Vec<Drive>, Vec<Drive>) =
            drives.into_iter().partition(|d| is_ntfs(&d.name));
        if !local.is_empty() {
            update_local(engine, outside, &rules, &local);
            (outside.updated)();
        }
        for drive in &others {
            update_other(engine, &rules, drive, &mut listings);
            (outside.updated)();
        }
    }
}

/// 更新の時刻が来たドライブが出るまでの待機。
fn wait_for_due(engine: &Engine) -> (Rules, Vec<Drive>) {
    let mut state = engine.lock();
    loop {
        let (local, other) = (state.settings.local_interval, state.settings.other_interval);
        let now = now();
        let mut shortest = LONGEST_SLEEP;
        let mut due = Vec::new();
        for drive in &mut state.drives {
            let minutes = if is_ntfs(&drive.name) { local } else { other };
            let next = drive.checked + minutes as u64 * 60;
            drive.due |= next <= now;
            if drive.due || !drive.places.is_empty() {
                due.push(drive.clone());
                if drive.due {
                    drive.checked = now;
                }
                drive.due = false;
                drive.places.clear();
                drive.edits.clear();
            } else {
                shortest = shortest.min(Duration::from_secs(next - now));
            }
        }
        if !due.is_empty() {
            return (state.settings.rules.clone(), due);
        }
        state = engine.wait(state, shortest);
    }
}

/// 索引役を使う、NTFS のドライブの更新。
fn update_local(engine: &Engine, outside: &Outside, rules: &Rules, drives: &[Drive]) {
    let mut waiting: Vec<(Drive, bool)> =
        drives.iter().map(|d| (d.clone(), d.wants_full)).collect();
    while !waiting.is_empty() {
        match ask(engine, outside, rules, &waiting) {
            Ok(again) => waiting = again,
            Err(error) => {
                for (drive, _) in &waiting {
                    fail(engine, &drive.name, &error);
                }
                return;
            }
        }
    }
}

/// 索引役への 1 回の依頼。
///
/// 全件の読み直しが要ると分かったドライブを返す。
fn ask(
    engine: &Engine,
    outside: &Outside,
    rules: &Rules,
    drives: &[(Drive, bool)],
) -> io::Result<Vec<(Drive, bool)>> {
    let pipe = pipe::create(&outside.pipe)?;
    (outside.launch)()?;
    pipe::accept(&pipe, CONNECT_LIMIT)?;
    let requests: Vec<Request> = drives
        .iter()
        .map(|(drive, full)| Request {
            drive: drive.name.as_bytes()[0],
            since: if *full {
                Position::default()
            } else {
                drive.position
            },
        })
        .collect();
    write_requests(&mut &pipe, &requests)?;
    let mut from = BufReader::with_capacity(1 << 20, &pipe);
    let scope = Scope::new(rules);
    let mut again = Vec::new();
    for (drive, _) in drives {
        match read_reply(&mut from)? {
            Reply::Failed(reason) => fail(engine, &drive.name, &io::Error::other(reason)),
            Reply::Full(position) => {
                let index = read_full(&mut from, &scope, &drive.name, ROOT_RECORD)?;
                succeed(engine, rules, &drive.name, Some(index), position, true);
            }
            Reply::Changes(position) => {
                let changes = read_changes(&mut from)?;
                match merge(&drive.index, &scope, &drive.name, &changes) {
                    Merged::Same => succeed(engine, rules, &drive.name, None, position, false),
                    Merged::Updated(index) => {
                        let index = *index;
                        succeed(engine, rules, &drive.name, Some(index), position, false)
                    }
                    Merged::NeedsFull => again.push((drive.clone(), true)),
                }
            }
        }
    }
    Ok(again)
}

/// フォルダーの一覧をたどる、ほかのドライブの更新。
///
/// 前にすべてを読んだ後の変更が分かるときは、変わったフォルダーと、利用者が選んだ場所だけを読む。
fn update_other(
    engine: &Engine,
    rules: &Rules,
    drive: &Drive,
    listings: &mut HashMap<String, Listing>,
) {
    let top = format!("{}\\", drive.name);
    let scope = Scope::new(rules);
    let mut stale = Stale::default();
    drive.places.iter().for_each(|place| stale.tree(place));
    let known = listings
        .remove(&drive.name)
        .filter(|listing| now() < listing.read + DAY)
        .and_then(|mut listing| Some((listing.watch.take()?, listing)));
    let (seen, mut listing) = known.unzip();
    let appeared = listing.as_mut().map(|listing| listing.watch.appeared());
    for name in appeared.iter().flatten() {
        stale.replaced(&format!("{top}{name}"));
    }
    let everything =
        drive.wants_full || drive.places.contains(&drive.name) || (drive.due && listing.is_none());
    if everything {
        stale.tree(&drive.name);
        listing = Listing::start(&top);
    }
    let changed = seen.unwrap_or_default().into_iter();
    changed
        .map(|folder| format!("{top}{folder}"))
        .filter(|folder| scope.place(folder) != Folder::Dropped)
        .for_each(|folder| stale.folder(&folder));

    let outdated = || engine.lock().settings.rules != *rules;
    let index = if stale.is_empty() {
        Ok(None)
    } else {
        reread(
            &drive.index,
            &stale,
            top.into(),
            &drive.name,
            &scope,
            outdated,
        )
        .map(|index| Some(index).filter(|index| *index != *drive.index))
    };
    match index {
        Ok(index) => {
            let save = everything && index.is_some();
            succeed(engine, rules, &drive.name, index, Position::default(), save);
            listings.extend(listing.map(|listing| (drive.name.clone(), listing)));
        }
        Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
        Err(error) => fail(engine, &drive.name, &error),
    }
}

impl Listing {
    /// すべてを読む前の、監視の開始。
    ///
    /// 開いている間は取り外せなくなるため、取り外せるドライブは監視しない。
    fn start(top: &str) -> Option<Self> {
        // SAFETY: 渡した文字列は呼び出しの間有効である。
        let removable = unsafe { GetDriveTypeW(&HSTRING::from(top)) } == DRIVE_REMOVABLE;
        let watch = (!removable).then(|| Watch::open(top).ok()).flatten()?;
        Some(Listing { watch, read: now() })
    }
}

/// 更新の成功の記録。
///
/// `index` が `None` のとき、今の索引を保つ。
fn succeed(
    engine: &Engine,
    rules: &Rules,
    name: &str,
    index: Option<Index>,
    position: Position,
    save: bool,
) {
    if let Some(index) = index {
        engine.commit(name, index, rules);
        engine.catch_up(name);
    }
    let saved = {
        let mut state = engine.lock();
        let current = state.settings.rules == *rules;
        let widened = widens(rules, &state.settings.rules);
        let Some(drive) = state.drives.iter_mut().find(|d| d.name == name) else {
            return;
        };
        drive.position = position;
        drive.updated = now();
        drive.error = None;
        if current {
            drive.wants_full = false;
        } else if widened {
            drive.wants_full = true;
            drive.due = true;
        }
        (save && current).then(|| drive.clone())
    };
    if let Some(drive) = saved
        && let Err(error) = engine.save_drive(rules, &drive)
    {
        fail(engine, name, &error);
    }
}

/// 更新の失敗の記録。
fn fail(engine: &Engine, name: &str, error: &io::Error) {
    if let Some(drive) = engine.lock().drives.iter_mut().find(|d| d.name == name) {
        drive.error = Some(error.to_string());
    }
}

/// MFT を読める固定ドライブかの判定。
fn is_ntfs(drive: &str) -> bool {
    let top = HSTRING::from(format!("{drive}\\"));
    let mut system = [0u16; 16];
    let mut device = [0u16; 512];
    // SAFETY: 渡した文字列とバッファは呼び出しの間有効で、長さはスライスが持つ。
    unsafe {
        GetDriveTypeW(&top) == DRIVE_FIXED
            && GetVolumeInformationW(&top, None, None, None, None, Some(&mut system)).is_ok()
            && system.starts_with(&"NTFS\0".encode_utf16().collect::<Vec<u16>>())
            && QueryDosDeviceW(&HSTRING::from(drive), Some(&mut device)) > 0
            && !device.starts_with(&"\\??\\".encode_utf16().collect::<Vec<u16>>())
    }
}

/// 専用のスレッドでの、更新の開始。
pub fn start(engine: Arc<Engine>, outside: Outside) {
    std::thread::spawn(move || run(&engine, &outside));
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::engine::{Change, Exclusion, Found};
    use crate::settings::Settings;
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::process::Command;

    /// `X:` に `files` があるものとした検索の中心。
    pub(crate) fn sample(work: &Path, files: &[&str]) -> Engine {
        let _ = fs::remove_dir_all(work);
        for file in files {
            let path = work.join("files").join(file);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, "").unwrap();
        }
        let mut settings = Settings::default();
        settings.rules.roots = vec!["X:\\".into()];
        fs::create_dir_all(work.join("data")).unwrap();
        settings.save(&work.join("data/settings.toml")).unwrap();
        let engine = Engine::open(&work.join("data")).unwrap();
        let scope = Scope::new(&settings.rules);
        let top = work.join("files");
        let index = crate::walk::read_folders(top, "X:", &scope, || false).unwrap();
        engine.commit("X:", index, &settings.rules);
        engine
    }

    /// 一時フォルダーに割り当てたドライブと、その更新。
    struct Rig {
        work: PathBuf,
        drive: String,
        engine: Engine,
        listings: HashMap<String, Listing>,
    }

    impl Rig {
        fn new(test: &str, places: &[&str]) -> Self {
            let work =
                std::env::temp_dir().join(format!("alcedo-rig-{test}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&work);
            let files = work.join("files");
            fs::create_dir_all(&files).unwrap();
            let drive = ('H'..='Z')
                .map(|letter| format!("{letter}:"))
                .find(|drive| {
                    let mut subst = Command::new("subst");
                    subst
                        .arg(drive)
                        .arg(&files)
                        .output()
                        .unwrap()
                        .status
                        .success()
                })
                .unwrap();
            let mut settings = Settings::default();
            settings.rules.roots = places.iter().map(|p| format!("{drive}\\{p}")).collect();
            fs::create_dir_all(work.join("data")).unwrap();
            settings.save(&work.join("data/settings.toml")).unwrap();
            let engine = Engine::open(&work.join("data")).unwrap();
            Rig {
                work,
                drive,
                engine,
                listings: HashMap::new(),
            }
        }

        fn put(&self, name: &str) {
            let path = self.work.join("files").join(name);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, "").unwrap();
        }

        fn update(&mut self) {
            let (rules, drives) = wait_for_due(&self.engine);
            update_other(&self.engine, &rules, &drives[0], &mut self.listings);
        }

        fn update_on_time(&mut self) {
            self.engine.lock().drives[0].due = true;
            self.update();
        }

        fn found(&self, text: &str) -> Vec<String> {
            let mut names: Vec<String> = self
                .engine
                .search(text, 50)
                .iter()
                .map(|found| found.name().to_owned())
                .collect();
            names.sort();
            names
        }

        /// 監視が検知しない形での、古い内容への巻き戻し。
        fn forget(&self, name: &str) {
            let path = format!("{}\\{name}", self.drive);
            self.engine.change(&Change::Removed(path));
        }
    }

    impl Drop for Rig {
        fn drop(&mut self) {
            self.listings.clear();
            let _ = Command::new("subst").args([&self.drive, "/d"]).output();
            let _ = fs::remove_dir_all(&self.work);
        }
    }

    #[test]
    fn idx_8_reads_only_changed_folders_on_time() {
        let mut rig = Rig::new("changed", &[""]);
        rig.put("quiet/quiet-1.txt");
        rig.put("busy/busy-1.txt");
        rig.update();
        assert_eq!(rig.found("txt"), ["busy-1.txt", "quiet-1.txt"]);
        rig.forget("quiet\\quiet-1.txt");
        rig.put("busy/busy-2.txt");
        rig.update_on_time();
        assert_eq!(rig.found("txt"), ["busy-1.txt", "busy-2.txt"]);
        rig.update_on_time();
        assert_eq!(rig.found("txt"), ["busy-1.txt", "busy-2.txt"]);
        rig.engine.update_now();
        rig.update();
        assert_eq!(
            rig.found("txt"),
            ["busy-1.txt", "busy-2.txt", "quiet-1.txt"]
        );
    }

    #[test]
    fn idx_8_follows_folders_that_swapped_names() {
        let mut rig = Rig::new("swapped", &[""]);
        rig.put("one/in/a-1.txt");
        rig.put("two/in/a-2.txt");
        rig.update();
        let files = rig.work.join("files");
        for (from, to) in [("one", "old"), ("two", "one")] {
            fs::rename(files.join(from), files.join(to)).unwrap();
        }
        rig.update_on_time();
        let place = |text: &str| match &rig.engine.search(text, 50)[..] {
            [Found::File { path, .. }] => path[2..].to_owned(),
            other => panic!("{other:?}"),
        };
        assert_eq!(place("a-1"), "\\old\\in\\a-1.txt");
        assert_eq!(place("a-2"), "\\one\\in\\a-2.txt");
    }

    #[test]
    fn idx_9_reads_everything_after_a_day_or_a_loss() {
        let mut rig = Rig::new("lost", &[""]);
        rig.put("quiet/quiet-1.txt");
        rig.update();
        rig.forget("quiet\\quiet-1.txt");
        let drive = rig.drive.clone();
        rig.listings.get_mut(&drive).unwrap().read -= DAY;
        rig.update_on_time();
        assert_eq!(rig.found("quiet txt"), ["quiet-1.txt"]);
        rig.forget("quiet\\quiet-1.txt");
        rig.listings.clear();
        rig.update_on_time();
        assert_eq!(rig.found("quiet txt"), ["quiet-1.txt"]);
    }

    #[test]
    fn idx_10_updates_only_the_chosen_place() {
        let mut rig = Rig::new("place", &["one", "two"]);
        rig.put("one/a-1.txt");
        rig.put("two/a-2.txt");
        rig.update();
        rig.forget("one\\a-1.txt");
        rig.forget("two\\a-2.txt");
        assert!(rig.found("txt").is_empty());
        let place = format!("{}\\two", rig.drive);
        rig.engine.update_place(&place);
        rig.update();
        assert_eq!(rig.found("txt"), ["a-2.txt"]);
    }

    #[test]
    fn exc_4_rereads_when_an_update_started_before_the_undo() {
        let folder = std::env::temp_dir().join(format!("alcedo-updater-{}", std::process::id()));
        let engine = Engine::open(&folder).unwrap();
        engine.exclude(&Exclusion::Extension("bak".into())).unwrap();
        let rules = engine.settings().rules;
        let name = engine.status()[0].drive.clone();
        let reserved = |index| {
            {
                let drive = &mut engine.lock().drives[0];
                (drive.wants_full, drive.due) = (false, false);
            }
            succeed(&engine, &rules, &name, index, Position::default(), false);
            let drive = &engine.lock().drives[0];
            drive.wants_full && drive.due
        };
        let before = reserved(None);
        engine.undo_exclusion().unwrap();
        let after = [reserved(None), reserved(Some(Index::default()))];
        std::fs::remove_dir_all(&folder).unwrap();
        assert_eq!((before, after), (false, [true, true]));
    }
}

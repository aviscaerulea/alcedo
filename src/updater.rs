//! 変更の検知か、決まった間隔での索引の更新。

use crate::engine::{Drive, Engine, now, widens};
use crate::index::Index;
use crate::journal::{Caught, Journal};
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
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{ERROR_JOURNAL_NOT_ACTIVE, FILETIME};
use windows::Win32::Storage::FileSystem::{GetDriveTypeW, GetVolumeInformationW, QueryDosDeviceW};
use windows::Win32::System::Threading::{
    GetCurrentThread, GetThreadTimes, SetThreadPriority, THREAD_MODE_BACKGROUND_BEGIN,
    THREAD_MODE_BACKGROUND_END,
};
use windows::Win32::System::WindowsProgramming::{DRIVE_FIXED, DRIVE_REMOVABLE};
use windows::core::HSTRING;

const CONNECT_LIMIT: Duration = Duration::from_secs(30);
const LONGEST_SLEEP: Duration = Duration::from_secs(3600);
const SHORTEST_PACE: Duration = Duration::from_secs(60);
const SHOWN_PACE: Duration = Duration::from_secs(2);
const DAY: u64 = 86_400;

/// 更新で使う、アプリの外とのやり取り。
pub struct Outside {
    /// 索引役が接続するパイプの名前。
    pub pipe: String,
    /// 索引役の起動。
    pub launch: Box<dyn Fn() -> io::Result<()> + Send + Sync>,
    /// 更新が 1 回終わるたびに呼ぶ処理。索引が変わったかどうかを渡す。
    pub updated: Box<dyn Fn(bool) + Send + Sync>,
}

/// 更新の時刻が来たドライブ。
struct Batch {
    rules: Rules,
    drives: Vec<Drive>,
    /// 変更を検知する設定かどうか。
    detects: bool,
    /// 検索のために急ぐかどうか。
    is_urgent: bool,
}

/// 一覧をすべて読んだ後の、変更の監視。
struct Listing {
    watch: Watch,
    read: u64,
}

/// 固定ドライブ（NTFS）の更新の繰り返し。
///
/// 専用のスレッドで呼び、戻らない。
fn run_fixed(engine: &Engine, outside: &Outside) -> ! {
    use_background(true);
    loop {
        let batch = wait_for_due(engine, true);
        update_fixed(engine, outside, &batch);
    }
}

/// ほかのドライブの更新の繰り返し。
///
/// 専用のスレッドで呼び、戻らない。
fn run_others(engine: &Engine, outside: &Outside) -> ! {
    use_background(true);
    let mut listings: HashMap<String, Listing> = HashMap::new();
    loop {
        let batch = wait_for_due(engine, false);
        let status = engine.status();
        listings.retain(|name, _| status.iter().any(|status| status.drive == *name));
        for drive in &batch.drives {
            update_other(engine, &batch.rules, drive, &mut listings);
            (outside.updated)(engine.has_changed(std::slice::from_ref(drive)));
        }
    }
}

/// 自分のスレッドの、低優先度への切り替えと解除。
fn use_background(is_low: bool) {
    let mode = if is_low {
        THREAD_MODE_BACKGROUND_BEGIN
    } else {
        THREAD_MODE_BACKGROUND_END
    };
    // SAFETY: 自分のスレッドの優先度を変えるだけで、ポインタを渡さない。
    let _ = unsafe { SetThreadPriority(GetCurrentThread(), mode) };
}

/// 自分のスレッドが使った CPU 時間。
fn thread_time() -> Duration {
    let mut times = [FILETIME::default(); 4];
    let [created, ended, kernel, user] = &mut times;
    // SAFETY: 受け取り先は呼び出しの間有効である。
    let _ = unsafe { GetThreadTimes(GetCurrentThread(), created, ended, kernel, user) };
    let ticks = |time: &FILETIME| (time.dwHighDateTime as u64) << 32 | time.dwLowDateTime as u64;
    Duration::from_nanos((ticks(kernel) + ticks(user)) * 100)
}

/// 検知した変更を次に取り込むまでの間隔。
///
/// `costs` はドライブごとの前回の取り込みに使った CPU 時間、`limit` は PC 全体に対する割合（%）の上限とする。
fn pace(
    shown: bool,
    costs: impl Iterator<Item = Duration>,
    limit: u32,
    processors: u32,
) -> Duration {
    if shown {
        return SHOWN_PACE;
    }
    let cost: Duration = costs.sum();
    SHORTEST_PACE.max(cost * 100 / (limit * processors))
}

/// 次に更新する時刻までの残り。
///
/// `every` は設定の更新の間隔、`pace` は変更を検知する設定で取り込む間隔とする。
fn remaining(drive: &Drive, every: Duration, pace: Option<Duration>) -> Duration {
    let limit = match pace {
        _ if drive.due => Duration::ZERO,
        Some(_) if drive.error.is_some() => every,
        Some(_) if drive.wants_full || drive.asked > drive.served => Duration::ZERO,
        Some(pace) => pace,
        None => every,
    };
    let checked = drive.checked;
    checked.map_or(Duration::ZERO, |at| limit.saturating_sub(at.elapsed()))
}

/// 更新の時刻が来たドライブが出るまでの待機。
///
/// `fixed` が `true` のとき固定ドライブ（NTFS）だけを、`false` のときほかのドライブだけを扱う。
fn wait_for_due(engine: &Engine, fixed: bool) -> Batch {
    let processors = std::thread::available_parallelism().map_or(1, |count| count.get() as u32);
    loop {
        let mut kinds: HashMap<String, bool> = HashMap::new();
        for status in engine.status() {
            let kind = is_ntfs(&status.drive);
            kinds.insert(status.drive, kind);
        }
        let mut state = engine.lock();
        if state.drives.iter().any(|d| !kinds.contains_key(&d.name)) {
            continue;
        }
        for drive in &mut state.drives {
            drive.fixed = kinds[&drive.name];
        }
        let detects = fixed && state.detects();
        let minutes = if fixed {
            state.settings.local_interval
        } else {
            state.settings.other_interval
        };
        let every = Duration::from_secs(minutes as u64 * 60);
        let costs = state.drives.iter().filter(|d| d.fixed).map(|d| d.cost);
        let pace = pace(
            state.shown,
            costs,
            state.settings.idle_cpu_limit as u32,
            processors,
        );
        let mut shortest = LONGEST_SLEEP;
        let mut due = Vec::new();
        for drive in state.drives.iter_mut().filter(|d| d.fixed == fixed) {
            let left = remaining(drive, every, detects.then_some(pace));
            if !left.is_zero() && drive.places.is_empty() {
                shortest = shortest.min(left);
                continue;
            }
            drive.due = left.is_zero();
            due.push(drive.clone());
            if drive.due || detects {
                drive.checked = Some(Instant::now());
            }
            drive.due = false;
            drive.places.clear();
            drive.edits.clear();
            drive.started += 1;
        }
        if !due.is_empty() {
            return Batch {
                rules: state.settings.rules.clone(),
                is_urgent: detects && due.iter().any(|d| d.asked > d.served),
                drives: due,
                detects,
            };
        }
        drop(engine.wait(state, shortest));
    }
}

/// 固定ドライブの更新。
///
/// 変更を検知する設定では、変更履歴を自分で読み、読めないものと、全件の読み直しが要るものだけを索引役に任せる。
fn update_fixed(engine: &Engine, outside: &Outside, batch: &Batch) {
    let mut rest = Vec::new();
    let mut unreadable = Vec::new();
    if batch.is_urgent {
        use_background(false);
    }
    for drive in &batch.drives {
        if !batch.detects || drive.wants_full {
            rest.push(drive.clone());
            continue;
        }
        let start = thread_time();
        match update_detected(engine, &batch.rules, drive) {
            Ok(true) => {
                let cost = thread_time().saturating_sub(start);
                set(engine, &drive.name, |drive| drive.cost = cost);
                let done = std::slice::from_ref(drive);
                engine.serve(done);
                (outside.updated)(engine.has_changed(done));
            }
            Ok(false) => {
                set(engine, &drive.name, |drive| drive.wants_full = true);
                rest.push(Drive {
                    wants_full: true,
                    ..drive.clone()
                });
            }
            Err(error) => {
                rest.push(drive.clone());
                if error.raw_os_error() != Some(ERROR_JOURNAL_NOT_ACTIVE.0 as i32) {
                    unreadable.push((&drive.name, error));
                }
            }
        }
    }
    if batch.is_urgent {
        use_background(true);
    }
    if rest.is_empty() {
        return;
    }
    update_local(engine, outside, &batch.rules, &rest);
    for (name, error) in unreadable {
        set(engine, name, |drive| {
            let reason = || format!("変更を検知できません：{error}");
            drive.error.get_or_insert_with(reason);
        });
    }
    engine.serve(&rest);
    (outside.updated)(engine.has_changed(&rest));
}

/// 変更履歴の続きの取り込み。
///
/// 全件の読み直しが要る場合は `false` を返す。
fn update_detected(engine: &Engine, rules: &Rules, drive: &Drive) -> io::Result<bool> {
    let scope = Scope::new(rules);
    let read = Some(Instant::now());
    let caught = Journal::open(&drive.name)?.read(drive.position, &drive.index)?;
    let Caught::Changes(position, changes) = caught else {
        return Ok(false);
    };
    let index = match merge(&drive.index, &scope, &drive.name, &changes) {
        Merged::Same => None,
        Merged::Updated(index) => Some(*index),
        Merged::NeedsFull => return Ok(false),
    };
    succeed(engine, rules, drive, index, position, read, false);
    Ok(true)
}

/// 索引役を使う、NTFS のドライブの更新。
fn update_local(engine: &Engine, outside: &Outside, rules: &Rules, drives: &[Drive]) {
    let mut waiting: Vec<(Drive, bool)> =
        drives.iter().map(|d| (d.clone(), d.wants_full)).collect();
    while !waiting.is_empty() {
        if let Err(error) = ask(engine, outside, rules, &mut waiting) {
            for (drive, _) in &waiting {
                fail(engine, &drive.name, &error);
            }
            return;
        }
    }
}

/// 索引役への 1 回の依頼。
///
/// 成功か失敗を記録したドライブを `waiting` から除き、全件の読み直しが要ると分かったものを残す。
fn ask(
    engine: &Engine,
    outside: &Outside,
    rules: &Rules,
    waiting: &mut Vec<(Drive, bool)>,
) -> io::Result<()> {
    let pipe = pipe::create(&outside.pipe)?;
    (outside.launch)()?;
    pipe::accept(&pipe, CONNECT_LIMIT)?;
    let requests: Vec<Request> = waiting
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
    // 索引役は依頼を受けてから読むため、起動と接続を待つ間の変更も、返答にすべて入る。
    let read = Some(Instant::now());
    write_requests(&mut &pipe, &requests)?;
    let mut from = BufReader::with_capacity(1 << 20, &pipe);
    let scope = Scope::new(rules);
    let mut at = 0;
    while let Some((drive, full)) = waiting.get_mut(at) {
        match read_reply(&mut from)? {
            Reply::Failed(reason) => fail(engine, &drive.name, &io::Error::other(reason)),
            Reply::Full(position) => {
                let index = read_full(&mut from, &scope, &drive.name, ROOT_RECORD)?;
                succeed(engine, rules, drive, Some(index), position, read, true);
            }
            Reply::Changes(position) => {
                let changes = read_changes(&mut from)?;
                match merge(&drive.index, &scope, &drive.name, &changes) {
                    Merged::Same => succeed(engine, rules, drive, None, position, read, false),
                    Merged::Updated(index) => {
                        let index = *index;
                        succeed(engine, rules, drive, Some(index), position, read, false)
                    }
                    Merged::NeedsFull => {
                        *full = true;
                        at += 1;
                        continue;
                    }
                }
            }
        }
        waiting.remove(at);
    }
    Ok(())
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
    let start = Instant::now();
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
    // 監視のないドライブで場所を選んだだけの更新は、ほかの場所の変更を読まない。
    let read = (everything || seen.is_some()).then_some(start);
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
            succeed(engine, rules, drive, index, Position::default(), read, save);
            listings.extend(listing.map(|listing| (drive.name.clone(), listing)));
        }
        // 途中で指定が変わったため、消した依頼を戻し、今の指定ですぐにやり直す。
        Err(error) if error.kind() == io::ErrorKind::Interrupted => {
            set(engine, &drive.name, |current| {
                current.due |= drive.due;
                current.places.extend_from_slice(&drive.places);
            });
        }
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
/// `drive` は更新を始めたときの状態とし、`index` が `None` のとき、そのときの索引のままとする。
/// `None` でも、更新の途中で差し替わった索引は始めたときのものに戻し、途中の削除と改名を反映し直す。
/// ただし、途中で対象が増える指定に変わった場合は、今の索引を保ち、全件の読み直しを予約する。
/// 反映済みの変更を二重に反映すると、削除の後に同じ名前へ改名したものが消えるため、反映し直さない。
/// `None` で、途中に新しい更新の依頼（場所 1 つだけのものを除く）が入っていた場合は、全件の読み直しの予約を残す。
/// `read` は、その時刻より前の変更をすべて読んだことを表し、すべては読んでいなければ `None` とする。
/// 前に索引を保存できなかった場合は、`save` にかかわらず保存する。
fn succeed(
    engine: &Engine,
    rules: &Rules,
    drive: &Drive,
    index: Option<Index>,
    position: Position,
    read: Option<Instant>,
    save: bool,
) {
    let name = &drive.name;
    let is_new = index.is_some();
    let index = index.map_or_else(|| drive.index.clone(), Arc::new);
    let is_behind = engine.commit(name, index, is_new, rules, |after, current| {
        after.position = position;
        after.read = read.or(after.read);
        after.updated = now();
        after.error = None;
        let is_widened = widens(rules, current);
        if is_widened {
            after.wants_full = true;
            after.due = true;
        } else if is_new || (current == rules && !after.due) {
            after.wants_full = false;
        }
    });
    if is_behind {
        engine.catch_up(name);
    }
    let saved = {
        let state = engine.lock();
        let is_current = state.settings.rules == *rules;
        let mut drives = state.drives.iter();
        let after = drives.find(|d| is_current && d.name == *name && !d.wants_full);
        after.filter(|d| save || d.unsaved.is_some()).cloned()
    };
    if let Some(drive) = saved {
        let _ = engine.save_drive(rules, &drive);
    }
}

/// 更新の失敗の記録。
fn fail(engine: &Engine, name: &str, error: &io::Error) {
    set(engine, name, |drive| drive.error = Some(error.to_string()));
}

/// ドライブの状態の書き換え。
fn set(engine: &Engine, name: &str, change: impl FnOnce(&mut Drive)) {
    let mut state = engine.lock();
    if let Some(drive) = state.drives.iter_mut().find(|d| d.name == name) {
        change(drive);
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
///
/// 一覧の取得に時間のかかるドライブが固定ドライブを待たせないように、スレッドを分ける。
pub fn start(engine: Arc<Engine>, outside: Outside) {
    let outside = Arc::new(outside);
    for run in [run_fixed, run_others] {
        let (engine, outside) = (engine.clone(), outside.clone());
        std::thread::spawn(move || run(&engine, &outside));
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::engine::{Change, Exclusion, Found};
    use crate::index::Item;
    use crate::journal::tests::{Place, place};
    use crate::protocol::{read_requests, write_end, write_file, write_reply};
    use crate::settings::{Reflect, Settings};
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::process::Command;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicUsize, Ordering};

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
        engine.commit("X:", index, true, &settings.rules, |_, _| ());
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
            // `subst` は空きの確認と割り当てを分けて行うため、同時に実行すると 2 つが同じ文字を取れる。
            static ASSIGNING: Mutex<()> = Mutex::new(());
            let assigning = ASSIGNING.lock().unwrap();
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
                });
            drop(assigning);
            let drive = drive.unwrap();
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
            let batch = wait_for_due(&self.engine, false);
            update_other(
                &self.engine,
                &batch.rules,
                &batch.drives[0],
                &mut self.listings,
            );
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
            self.engine.change(&Change::Removed(path), Instant::now());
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
    fn idx_18_a_place_that_comes_back_is_read_again() {
        for (place, moved) in [("one", "one"), ("top\\one", "top")] {
            let mut rig = Rig::new(&format!("back-{moved}"), &[place]);
            rig.put(&format!("{place}/a-1.txt"));
            rig.put("other/b-1.txt");
            rig.update();
            let rename = |rig: &Rig, from: &str, to: &str| {
                let files = rig.work.join("files");
                fs::rename(files.join(from), files.join(to)).unwrap();
                let [from, to] = [from, to].map(|name| format!("{}\\{name}", rig.drive));
                let change = Change::Renamed { from, to };
                let concerns = rig.engine.concerns(&change);
                rig.engine.change(&change, Instant::now());
                (concerns, !rig.engine.lock().drives[0].places.is_empty())
            };
            assert_eq!(rename(&rig, moved, "away"), (true, false));
            assert!(rig.found("txt").is_empty());
            assert_eq!(rename(&rig, "away", moved), (true, true), "{moved}");
            rig.update();
            assert_eq!(rig.found("txt"), ["a-1.txt"]);
            let inside = format!("{place}\\other");
            assert_eq!(rename(&rig, "other", &inside), (false, false));
        }
    }

    #[test]
    fn idx_9_idx_10_an_update_stopped_by_an_exclusion_starts_again() {
        let mut rig = Rig::new("stopped", &["one", "two"]);
        rig.put("one/a-1.txt");
        rig.put("two/a-2.txt");
        let stop = |rig: &mut Rig, extension: &str| {
            let batch = wait_for_due(&rig.engine, false);
            let exclusion = Exclusion::Extension(extension.into());
            rig.engine.exclude(&exclusion).unwrap();
            let drive = &batch.drives[0];
            update_other(&rig.engine, &batch.rules, drive, &mut rig.listings);
        };
        stop(&mut rig, "bak");
        assert!(rig.engine.lock().drives[0].due);
        rig.update();
        assert_eq!(rig.found("txt"), ["a-1.txt", "a-2.txt"]);
        rig.forget("one\\a-1.txt");
        rig.forget("two\\a-2.txt");
        let place = format!("{}\\two", rig.drive);
        rig.engine.update_place(&place);
        stop(&mut rig, "old");
        let drive = rig.engine.lock().drives[0].clone();
        assert_eq!((drive.due, drive.places), (false, vec![place]));
        rig.update();
        assert_eq!(rig.found("txt"), ["a-2.txt"]);
    }

    #[test]
    fn exc_5_an_exclusion_added_and_removed_during_an_update_reads_everything() {
        let work = std::env::temp_dir().join(format!("alcedo-readded-{}", std::process::id()));
        let engine = sample(&work, &["a.txt", "b.bak"]);
        let started = {
            let drive = &mut engine.lock().drives[0];
            (drive.wants_full, drive.due) = (false, false);
            drive.clone()
        };
        let before = engine.settings();
        let mut settings = before.clone();
        settings.rules.extensions.push("bak".into());
        engine.apply(settings).unwrap();
        engine.apply(before.clone()).unwrap();
        let position = Position::default();
        succeed(
            &engine,
            &before.rules,
            &started,
            None,
            position,
            None,
            false,
        );
        let drive = engine.lock().drives[0].clone();
        fs::remove_dir_all(&work).unwrap();
        assert!(drive.wants_full && drive.due);
    }

    #[test]
    fn act_7_an_old_notice_keeps_what_a_later_update_read() {
        let mut rig = Rig::new("notice", &[""]);
        rig.put("a-1.txt");
        rig.update();
        let path = |name: &str| format!("{}\\{name}", rig.drive);
        let removed = Change::Removed(path("a-1.txt"));
        let renamed = Change::Renamed {
            from: path("a-1.txt"),
            to: path("a-2.txt"),
        };
        let noticed = Instant::now();
        rig.update_on_time();
        rig.engine.change(&removed, noticed);
        rig.engine.change(&renamed, noticed);
        assert_eq!(rig.found("txt"), ["a-1.txt"]);
        rig.engine.change(&renamed, Instant::now());
        assert_eq!(rig.found("txt"), ["a-2.txt"]);
    }

    #[test]
    fn act_7_a_notice_before_an_update_is_not_applied_to_its_result() {
        let mut rig = Rig::new("notice-during", &[""]);
        rig.put("a-1.txt");
        rig.update();
        let removed = Change::Removed(format!("{}\\a-1.txt", rig.drive));
        let noticed = Instant::now();
        rig.engine.lock().drives[0].due = true;
        let batch = wait_for_due(&rig.engine, false);
        let (rules, started) = (&batch.rules, &batch.drives[0]);
        let recreated = (*started.index).clone();
        let read = Some(Instant::now());
        rig.engine.change(&removed, noticed);
        assert!(rig.found("txt").is_empty());
        let position = Position::default();
        succeed(
            &rig.engine,
            rules,
            started,
            Some(recreated),
            position,
            read,
            false,
        );
        assert_eq!(rig.found("txt"), ["a-1.txt"]);
    }

    #[test]
    fn act_7_a_notice_before_an_update_that_changes_nothing_is_dropped() {
        let mut rig = Rig::new("notice-same", &[""]);
        rig.put("a-1.txt");
        rig.update();
        let removed = Change::Removed(format!("{}\\a-1.txt", rig.drive));
        let noticed = Instant::now();
        rig.put("b-1.txt");
        fs::remove_file(rig.work.join("files/b-1.txt")).unwrap();
        rig.engine.lock().drives[0].due = true;
        let batch = wait_for_due(&rig.engine, false);
        rig.engine.change(&removed, noticed);
        assert!(rig.found("txt").is_empty());
        let drive = &batch.drives[0];
        update_other(&rig.engine, &batch.rules, drive, &mut rig.listings);
        assert_eq!(rig.found("txt"), ["a-1.txt"]);
    }

    #[test]
    fn ins_3_a_removal_during_a_full_read_ends_the_reservation() {
        let work = std::env::temp_dir().join(format!("alcedo-reserved-{}", std::process::id()));
        let engine = sample(&work, &["a.txt", "b.txt"]);
        let started = {
            let drive = &mut engine.lock().drives[0];
            (drive.wants_full, drive.due) = (true, false);
            drive.clone()
        };
        let rules = engine.settings().rules;
        engine.change(&Change::Removed("X:\\a.txt".into()), Instant::now());
        let position = Position::default();
        succeed(&engine, &rules, &started, None, position, None, false);
        let wants_full = engine.lock().drives[0].wants_full;
        let found = engine.search("txt", 10).len();
        fs::remove_dir_all(&work).unwrap();
        assert_eq!((wants_full, found), (false, 1));
    }

    #[test]
    fn ins_3_an_exclusion_during_a_full_read_ends_the_reservation() {
        let work = std::env::temp_dir().join(format!("alcedo-narrowed-{}", std::process::id()));
        let engine = sample(&work, &["a.txt", "b.bak"]);
        let started = {
            let drive = &mut engine.lock().drives[0];
            (drive.wants_full, drive.due) = (true, false);
            drive.clone()
        };
        let rules = engine.settings().rules;
        engine.exclude(&Exclusion::Extension("bak".into())).unwrap();
        let index = Some((*started.index).clone());
        let position = Position::default();
        succeed(&engine, &rules, &started, index, position, None, false);
        let wants_full = engine.lock().drives[0].wants_full;
        fs::remove_dir_all(&work).unwrap();
        assert!(!wants_full);
    }

    #[test]
    fn exc_4_an_undo_right_after_the_new_index_keeps_its_own_state() {
        let work = std::env::temp_dir().join(format!("alcedo-undone-{}", std::process::id()));
        let position = |next| Position { journal: 1, next };
        for fixed in [true, false] {
            let engine = sample(&work, &["a.txt", "b.bak"]);
            let rules = engine.settings().rules;
            let started = {
                let drive = &mut engine.lock().drives[0];
                (drive.fixed, drive.position, drive.due) = (fixed, position(10), false);
                drive.clone()
            };
            engine.exclude(&Exclusion::Extension("bak".into())).unwrap();
            let excluded = {
                let drive = &mut engine.lock().drives[0];
                // 索引を差し替えてから更新が終わるまでの間を延ばす。
                let missing = Change::Removed("X:\\none".into());
                drive.edits = vec![(missing, Instant::now()); 20_000];
                drive.index.clone()
            };
            std::thread::scope(|scope| {
                scope.spawn(|| {
                    while Arc::ptr_eq(&engine.lock().drives[0].index, &excluded) {
                        std::thread::yield_now();
                    }
                    assert!(engine.undo_exclusion().unwrap());
                });
                let index = Some((*started.index).clone());
                succeed(&engine, &rules, &started, index, position(20), None, false);
            });
            let drive = engine.lock().drives[0].clone();
            assert!(drive.due);
            assert_eq!(drive.wants_full, !fixed);
            if fixed {
                assert_eq!(drive.position, position(10));
            }
        }
        fs::remove_dir_all(&work).unwrap();
    }

    #[test]
    fn act_7_an_old_notice_keeps_what_an_update_of_a_place_read() {
        let mut rig = Rig::new("notice-place", &["one", "two"]);
        rig.put("one/a-1.txt");
        rig.put("two/a-2.txt");
        rig.update();
        let removed = Change::Removed(format!("{}\\one\\a-1.txt", rig.drive));
        let noticed = Instant::now();
        rig.engine.update_place(&format!("{}\\two", rig.drive));
        rig.update();
        rig.engine.change(&removed, noticed);
        assert_eq!(rig.found("txt"), ["a-1.txt", "a-2.txt"]);
        rig.engine.change(&removed, Instant::now());
        assert_eq!(rig.found("txt"), ["a-2.txt"]);
    }

    #[test]
    fn act_7_a_notice_before_the_indexer_reads_keeps_a_recreated_file() {
        let work = std::env::temp_dir().join(format!("alcedo-recreated-{}", std::process::id()));
        let engine = Arc::new(sample(&work, &["a.txt"]));
        let pipe = format!(r"\\.\pipe\alcedo-recreated-{}", std::process::id());
        let (name, notified) = (pipe.clone(), engine.clone());
        let outside = Outside {
            pipe,
            launch: Box::new(move || {
                notified.change(&Change::Removed("X:\\a.txt".into()), Instant::now());
                let name = name.clone();
                std::thread::spawn(move || {
                    let mut options = fs::OpenOptions::new();
                    let mut to = options.read(true).write(true).open(name).unwrap();
                    read_requests(&mut to).unwrap();
                    write_reply(&mut to, &Reply::Full(Position::default())).unwrap();
                    let recreated = Item {
                        record: 100,
                        parent: ROOT_RECORD,
                        modified: 0,
                        name: "a.txt",
                    };
                    write_file(&mut to, recreated).unwrap();
                    write_end(&mut to).unwrap();
                });
                Ok(())
            }),
            updated: Box::new(|_| ()),
        };
        let drives = engine.lock().drives.clone();
        update_local(&engine, &outside, &engine.settings().rules, &drives);
        let found = engine.search("a.txt", 10).len();
        fs::remove_dir_all(&work).unwrap();
        assert_eq!(found, 1);
    }

    #[test]
    fn exc_4_idx_8_an_undo_reads_what_an_update_passed_over() {
        let mut rig = Rig::new("passed", &[""]);
        rig.put("a-1.txt");
        rig.update();
        let exclusion = Exclusion::Extension("bak".into());
        rig.engine.exclude(&exclusion).unwrap();
        rig.put("b-1.bak");
        rig.update_on_time();
        assert!(rig.engine.undo_exclusion().unwrap());
        let drive = rig.engine.lock().drives[0].clone();
        assert!(drive.wants_full && drive.due);
        rig.update();
        assert_eq!(rig.found("1"), ["a-1.txt", "b-1.bak"]);
    }

    #[test]
    fn exc_4_idx_10_an_undo_reads_what_an_update_of_a_place_passed_over() {
        let mut rig = Rig::new("passed-place", &[""]);
        rig.put("a-1.txt");
        rig.update();
        rig.listings.clear();
        let exclusion = Exclusion::Extension("bak".into());
        rig.engine.exclude(&exclusion).unwrap();
        rig.put("b-1.bak");
        rig.engine.update_place(&format!("{}\\", rig.drive));
        rig.update();
        assert!(rig.engine.undo_exclusion().unwrap());
        let drive = rig.engine.lock().drives[0].clone();
        assert!(drive.wants_full && drive.due);
        rig.update();
        assert_eq!(rig.found("1"), ["a-1.txt", "b-1.bak"]);
    }

    #[test]
    fn exc_4_rereads_when_an_update_started_before_the_undo() {
        let folder = std::env::temp_dir().join(format!("alcedo-updater-{}", std::process::id()));
        let engine = Engine::open(&folder).unwrap();
        engine.exclude(&Exclusion::Extension("bak".into())).unwrap();
        let rules = engine.settings().rules;
        let reserved = |index| {
            let started = {
                let drive = &mut engine.lock().drives[0];
                (drive.wants_full, drive.due) = (false, false);
                drive.clone()
            };
            succeed(
                &engine,
                &rules,
                &started,
                index,
                Position::default(),
                None,
                false,
            );
            let drive = &engine.lock().drives[0];
            drive.wants_full && drive.due
        };
        let before = reserved(None);
        engine.undo_exclusion().unwrap();
        let after = [reserved(None), reserved(Some(Index::default()))];
        std::fs::remove_dir_all(&folder).unwrap();
        assert_eq!((before, after), (false, [true, true]));
    }

    #[test]
    fn exc_4_an_undo_during_an_update_that_changes_nothing_keeps_the_files() {
        let work = std::env::temp_dir().join(format!("alcedo-kept-{}", std::process::id()));
        let engine = sample(&work, &["a.txt", "b.bak"]);
        engine.exclude(&Exclusion::Extension("bak".into())).unwrap();
        let rules = engine.settings().rules;
        let started = {
            let drive = &mut engine.lock().drives[0];
            (drive.wants_full, drive.due) = (false, false);
            drive.clone()
        };
        assert!(engine.undo_exclusion().unwrap());
        let position = Position::default();
        succeed(&engine, &rules, &started, None, position, None, false);
        let found = engine.search("bak", 10).len();
        let drive = engine.lock().drives[0].clone();
        fs::remove_dir_all(&work).unwrap();
        assert_eq!((found, drive.wants_full, drive.due), (1, true, true));
    }

    #[test]
    fn act_6_exc_4_an_undo_during_an_update_applies_each_change_once() {
        let found = ["txt", "bak"].map(|extension| {
            let id = std::process::id();
            let work = std::env::temp_dir().join(format!("alcedo-once-{extension}-{id}"));
            let [kept, old] = ["report", "old"].map(|name| format!("{name}.{extension}"));
            let engine = sample(&work, &[&kept, &old]);
            engine.exclude(&Exclusion::Extension("bak".into())).unwrap();
            let rules = engine.settings().rules;
            let started = {
                let drive = &mut engine.lock().drives[0];
                (drive.wants_full, drive.due) = (false, false);
                drive.clone()
            };
            let [from, to] = [old, kept].map(|name| format!("X:\\{name}"));
            engine.change(&Change::Removed(to.clone()), Instant::now());
            engine.change(&Change::Renamed { from, to }, Instant::now());
            assert!(engine.undo_exclusion().unwrap());
            let position = Position::default();
            succeed(&engine, &rules, &started, None, position, None, false);
            let found = engine.search("report", 10);
            fs::remove_dir_all(&work).unwrap();
            found
                .iter()
                .map(|found| found.name().to_owned())
                .collect::<Vec<_>>()
        });
        assert_eq!(found, [["report.txt"], ["report.bak"]]);
    }

    #[test]
    fn idx_5_a_broken_answer_fails_only_the_unfinished_drives() {
        let work = std::env::temp_dir().join(format!("alcedo-broken-{}", std::process::id()));
        let engine = sample(&work, &["a.txt"]);
        let mut settings = engine.settings();
        settings.rules.roots.push("Y:\\".into());
        engine.apply(settings).unwrap();
        let pipe = format!(r"\\.\pipe\alcedo-broken-{}", std::process::id());
        let name = pipe.clone();
        let outside = Outside {
            pipe,
            launch: Box::new(move || {
                let name = name.clone();
                std::thread::spawn(move || {
                    let mut options = fs::OpenOptions::new();
                    let mut to = options.read(true).write(true).open(name).unwrap();
                    read_requests(&mut to).unwrap();
                    write_reply(&mut to, &Reply::Full(Position::default())).unwrap();
                    write_end(&mut to).unwrap();
                });
                Ok(())
            }),
            updated: Box::new(|_| ()),
        };
        let drives = engine.lock().drives.clone();
        update_local(&engine, &outside, &engine.settings().rules, &drives);
        let status = engine.status().into_iter();
        let failed: Vec<(String, bool)> = status.map(|s| (s.drive, s.error.is_some())).collect();
        fs::remove_dir_all(&work).unwrap();
        assert_eq!(failed, [("X:".into(), false), ("Y:".into(), true)]);
    }

    /// 実物の NTFS のドライブにある作業用フォルダーと、その更新。
    struct Detecting {
        place: Place,
        engine: Arc<Engine>,
        outside: Outside,
        launched: Arc<AtomicUsize>,
        changed: Arc<Mutex<Vec<bool>>>,
    }

    impl Detecting {
        fn new(test: &str, items: &[&str]) -> Self {
            let place = place(&format!("updater-{test}"), items);
            let data = place.path("data");
            fs::create_dir_all(&data).unwrap();
            let settings = Settings {
                rules: place.rules.clone(),
                ..Settings::default()
            };
            settings.save(&data.join("settings.toml")).unwrap();
            let engine = Arc::new(Engine::open(&data).unwrap());
            engine.commit(
                &place.drive,
                place.index.clone(),
                true,
                &place.rules,
                |_, _| (),
            );
            {
                let drive = &mut engine.lock().drives[0];
                (drive.position, drive.updated) = (place.position, 1);
            }
            let (launched, changed) = (
                Arc::<AtomicUsize>::default(),
                Arc::<Mutex<Vec<bool>>>::default(),
            );
            let (launches, changes) = (launched.clone(), changed.clone());
            let outside = Outside {
                pipe: format!(r"\\.\pipe\alcedo-updater-{test}-{}", std::process::id()),
                launch: Box::new(move || {
                    launches.fetch_add(1, Ordering::SeqCst);
                    Err(io::Error::other("索引役を起動できない"))
                }),
                updated: Box::new(move |changed| changes.lock().unwrap().push(changed)),
            };
            Detecting {
                place,
                engine,
                outside,
                launched,
                changed,
            }
        }

        fn put(&self, name: &str) {
            fs::write(self.place.path("対象").join(name), "").unwrap();
        }

        fn update(&self) {
            let batch = wait_for_due(&self.engine, true);
            update_fixed(&self.engine, &self.outside, &batch);
        }

        fn found(&self, name: &str) -> bool {
            !self.engine.search(name, 10).is_empty()
        }

        fn launched(&self) -> usize {
            self.launched.load(Ordering::SeqCst)
        }

        /// 設定の更新の間隔と、変更を検知するときの間隔での、次の更新までの残り。
        fn left(&self, pace: Option<Duration>) -> Duration {
            remaining(&self.engine.lock().drives[0], EVERY, pace)
        }
    }

    const EVERY: Duration = Duration::from_secs(1200);
    const PACE: Duration = Duration::from_secs(60);

    #[test]
    fn idx_13_changes_are_taken_together_without_the_indexer() {
        let rig = Detecting::new("together", &["対象/alcedo-a.txt"]);
        rig.put("alcedo-b.txt");
        rig.put("alcedo-c.txt");
        rig.update();
        assert!(rig.found("alcedo-b") && rig.found("alcedo-c"));
        assert_eq!(*rig.changed.lock().unwrap(), [true]);
        assert_eq!(rig.launched(), 0);
        let left = rig.left(Some(PACE));
        assert!(
            left > PACE - Duration::from_secs(20) && left <= PACE,
            "{left:?}"
        );
    }

    #[test]
    fn idx_13_the_pace_follows_the_bar() {
        let none = || std::iter::empty();
        assert_eq!(pace(false, none(), 1, 16), Duration::from_secs(60));
        assert_eq!(pace(true, none(), 1, 16), Duration::from_secs(2));
    }

    #[test]
    fn idx_17_the_pace_keeps_the_cpu_under_the_limit() {
        let costs = [6, 10].map(Duration::from_secs);
        assert_eq!(
            pace(false, costs.into_iter(), 1, 16),
            Duration::from_secs(100)
        );
        assert_eq!(
            pace(false, costs.into_iter(), 1, 4),
            Duration::from_secs(400)
        );
        assert_eq!(
            pace(false, costs.into_iter(), 100, 4),
            Duration::from_secs(60)
        );
        let small = Duration::from_millis(100);
        assert_eq!(pace(false, [small].into_iter(), 1, 1), SHORTEST_PACE);
    }

    #[test]
    fn idx_12_only_the_chosen_way_starts_an_update() {
        let rig = Detecting::new("chosen", &[]);
        rig.update();
        let checked = |seconds| {
            rig.engine.lock().drives[0].checked =
                Some(Instant::now() - Duration::from_secs(seconds));
        };
        checked(1300);
        assert_eq!(rig.left(None), Duration::ZERO);
        let slow = Duration::from_secs(3000);
        assert!(!rig.left(Some(slow)).is_zero());
        checked(100);
        assert!(!rig.left(None).is_zero());
        assert_eq!(rig.left(Some(PACE)), Duration::ZERO);
    }

    #[test]
    fn idx_15_unrelated_changes_keep_the_index() {
        let rig = Detecting::new("unrelated", &["対象/alcedo-a.txt"]);
        let before = rig.engine.lock().drives[0].index.clone();
        rig.put("alcedo-b.tmp");
        fs::write(rig.place.path("対象の外/alcedo-c.txt"), "").unwrap();
        rig.update();
        let drive = rig.engine.lock().drives[0].clone();
        assert!(Arc::ptr_eq(&drive.index, &before));
        assert!(drive.position.next > rig.place.position.next);
        assert_eq!(*rig.changed.lock().unwrap(), [false]);
    }

    #[test]
    fn idx_14_a_search_from_outside_waits_for_the_changes() {
        let rig = Detecting::new("urgent", &["対象/alcedo-a.txt"]);
        rig.update();
        rig.put("alcedo-b.txt");
        std::thread::scope(|scope| {
            scope.spawn(|| rig.update());
            rig.engine.catch_up_within(Duration::from_secs(30));
            assert!(rig.found("alcedo-b"));
        });
        rig.put("alcedo-c.txt");
        rig.engine.set_shown(true);
        rig.update();
        assert!(rig.found("alcedo-c"));
        let start = Instant::now();
        rig.engine.catch_up_within(Duration::from_millis(100));
        assert!(start.elapsed() >= Duration::from_millis(100));
    }

    #[test]
    fn idx_16_a_broken_history_reads_everything_and_waits_after_a_failure() {
        let rig = Detecting::new("broken", &["対象/alcedo-a.txt"]);
        rig.engine.lock().drives[0].position.journal ^= 1;
        rig.update();
        assert_eq!(rig.launched(), 1);
        assert!(rig.found("alcedo-a"));
        {
            let state = rig.engine.lock();
            let drive = &state.drives[0];
            assert!(drive.wants_full);
            assert_eq!(drive.error.as_deref(), Some("索引役を起動できない"));
        }
        assert!(rig.left(Some(PACE)) > PACE);
        let start = Instant::now();
        rig.engine.catch_up_within(Duration::from_secs(30));
        assert!(start.elapsed() < Duration::from_secs(10));
        assert!(rig.left(Some(PACE)) > PACE);
    }

    #[test]
    fn idx_16_an_unreadable_history_goes_to_the_indexer() {
        let rig = Detecting::new("unreadable", &["対象/alcedo-a.txt"]);
        let mut batch = wait_for_due(&rig.engine, true);
        rig.engine.lock().drives[0].name = "?:".into();
        batch.drives[0].name = "?:".into();
        let index = batch.drives[0].index.clone();
        update_fixed(&rig.engine, &rig.outside, &batch);
        let drive = rig.engine.lock().drives[0].clone();
        assert!(Arc::ptr_eq(&drive.index, &index) && !drive.wants_full);
        assert!(drive.error.is_some());
        assert_eq!(*rig.changed.lock().unwrap(), [false]);
    }

    #[test]
    fn exc_12_an_undo_on_the_interval_updates_what_an_update_passed_over() {
        let rig = Detecting::new("interval-undo", &["対象/alcedo-a.bak"]);
        let reflect = |way| rig.engine.lock().settings.reflect = way;
        reflect(Reflect::Interval);
        let exclude = || {
            let exclusion = Exclusion::Extension("bak".into());
            rig.engine.exclude(&exclusion).unwrap();
        };
        let due = || {
            let drive = &rig.engine.lock().drives[0];
            (drive.due, drive.wants_full)
        };
        rig.engine.lock().drives[0].due = false;
        exclude();
        assert!(rig.engine.undo_exclusion().unwrap());
        assert_eq!(due(), (false, false));

        exclude();
        rig.engine.lock().drives[0].due = true;
        let batch = wait_for_due(&rig.engine, true);
        fs::remove_file(rig.place.path("対象/alcedo-a.bak")).unwrap();
        let position = Journal::open(&rig.place.drive).unwrap().end();
        let (rules, drive) = (&batch.rules, &batch.drives[0]);
        let read = Some(Instant::now());
        succeed(&rig.engine, rules, drive, None, position, read, false);
        assert!(rig.engine.undo_exclusion().unwrap());
        assert_eq!(due(), (true, false));
        reflect(Reflect::Detect);
        rig.update();
        assert!(!rig.found("alcedo-a"));
    }

    #[test]
    fn idx_19_a_failed_save_keeps_detecting_and_is_tried_again() {
        let rig = Detecting::new("unsaved", &["対象/alcedo-a.txt"]);
        let blocker = format!("data/index-{}.new", &rig.place.drive[..1]);
        let blocker = rig.place.path(&blocker);
        fs::create_dir(&blocker).unwrap();
        let started = rig.engine.lock().drives[0].clone();
        let (rules, position) = (&rig.place.rules, rig.place.position);
        let index = Some(rig.place.index.clone());
        succeed(&rig.engine, rules, &started, index, position, None, true);
        let shown = || rig.engine.status()[0].error.clone();
        assert!(shown().is_some());

        rig.put("alcedo-b.txt");
        rig.engine.set_shown(true);
        rig.update();
        assert!(rig.found("alcedo-b") && shown().is_some());
        assert!(rig.left(Some(PACE)) <= PACE);

        fs::remove_dir(&blocker).unwrap();
        rig.engine.set_shown(true);
        rig.update();
        assert_eq!(shown(), None);
        let again = Engine::open(&rig.place.path("data")).unwrap();
        assert!(!again.search("alcedo-b", 10).is_empty());
    }

    #[test]
    fn exc_10_a_drive_that_wants_everything_goes_to_the_indexer() {
        let rig = Detecting::new("wants", &["対象/alcedo-a.txt"]);
        rig.engine.lock().drives[0].wants_full = true;
        rig.update();
        assert_eq!(rig.launched(), 1);
        assert!(rig.engine.lock().drives[0].wants_full);
    }
}

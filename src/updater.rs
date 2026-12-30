//! 決まった間隔での索引の更新。

use crate::engine::{Drive, Engine, now, widens};
use crate::index::Index;
use crate::merge::{Merged, merge, read_changes, read_full};
use crate::mft::ROOT_RECORD;
use crate::pipe;
use crate::protocol::{Position, Reply, Request, read_reply, write_requests};
use crate::scope::{Rules, Scope};
use crate::walk::read_folders;
use std::io::{self, BufReader};
use std::sync::Arc;
use std::time::Duration;
use windows::Win32::Storage::FileSystem::{GetDriveTypeW, GetVolumeInformationW, QueryDosDeviceW};
use windows::Win32::System::Threading::{
    GetCurrentThread, SetThreadPriority, THREAD_MODE_BACKGROUND_BEGIN,
};
use windows::Win32::System::WindowsProgramming::DRIVE_FIXED;
use windows::core::HSTRING;

const CONNECT_LIMIT: Duration = Duration::from_secs(30);
const LONGEST_SLEEP: Duration = Duration::from_secs(3600);

/// 更新で使う、アプリの外とのやり取り。
pub struct Outside {
    /// 索引役が接続するパイプの名前。
    pub pipe: String,
    /// 索引役の起動。
    pub launch: Box<dyn Fn() -> io::Result<()> + Send>,
    /// 更新が 1 回終わるたびに呼ぶ処理。
    pub updated: Box<dyn Fn() + Send>,
}

/// 索引の更新の繰り返し。
///
/// 専用のスレッドで呼び、戻らない。
pub fn run(engine: &Engine, outside: &Outside) -> ! {
    // SAFETY: 自分のスレッドの優先度を変えるだけで、ポインタを渡さない。
    let _ = unsafe { SetThreadPriority(GetCurrentThread(), THREAD_MODE_BACKGROUND_BEGIN) };
    loop {
        let (rules, drives) = wait_for_due(engine);
        let (local, others): (Vec<Drive>, Vec<Drive>) =
            drives.into_iter().partition(|d| is_ntfs(&d.name));
        if !local.is_empty() {
            update_local(engine, outside, &rules, &local);
            (outside.updated)();
        }
        for drive in &others {
            update_other(engine, &rules, drive);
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
            if drive.due || next <= now {
                drive.due = false;
                drive.checked = now;
                due.push(drive.clone());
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
fn update_other(engine: &Engine, rules: &Rules, drive: &Drive) {
    let changed = || engine.lock().settings.rules != *rules;
    match read_folders(
        format!("{}\\", drive.name).into(),
        &drive.name,
        &Scope::new(rules),
        changed,
    ) {
        Ok(index) if index == *drive.index => {
            succeed(engine, rules, &drive.name, None, Position::default(), false)
        }
        Ok(index) => succeed(
            engine,
            rules,
            &drive.name,
            Some(index),
            Position::default(),
            true,
        ),
        Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
        Err(error) => fail(engine, &drive.name, &error),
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
mod tests {
    use super::*;
    use crate::engine::Exclusion;

    #[test]
    fn exc_4_rereads_when_an_update_started_before_the_undo() {
        let folder = std::env::temp_dir().join(format!("rapiq-updater-{}", std::process::id()));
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

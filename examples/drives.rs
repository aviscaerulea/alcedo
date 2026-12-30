//! 実物の NTFS ドライブでの、索引の更新の確認（管理者権限が要る）。
//!
//! 使い方：drives <作業用の空のフォルダー> <結果を書くファイル>
//!
//! 作業用のフォルダーのあるドライブを対象に、rapiq-indexer.exe を直接起動して確かめる。
//! 検査の番号は spec.md の要件に対応する。

use rapiq::engine::{Engine, Found};
use rapiq::protocol::Position;
use rapiq::settings::Settings;
use rapiq::store;
use rapiq::updater::{self, Outside};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

const LIMIT: Duration = Duration::from_secs(120);

fn main() {
    let mut arguments = std::env::args().skip(1).map(PathBuf::from);
    let (work, report) = (arguments.next().unwrap(), arguments.next().unwrap());
    rapiq::priority::favor_speed().unwrap();
    let failure = report.clone();
    std::panic::set_hook(Box::new(move |panic| {
        let _ = fs::write(&failure, format!("NG {panic}\n"));
    }));
    fs::write(report, check(&work).join("\n") + "\n").unwrap();
}

/// すべての検査。結果の行を返す。
fn check(work: &Path) -> Vec<String> {
    let (files, data) = (work.join("files"), work.join("data"));
    fs::create_dir_all(files.join("before")).unwrap();
    fs::create_dir_all(&data).unwrap();
    let put = |name: &str| fs::write(files.join(name), "").unwrap();
    for name in [
        "rapiqcheck-keep.txt",
        "rapiqcheck-old.txt",
        "rapiqcheck-gone.txt",
        "before/rapiqcheck-in.txt",
    ] {
        put(name);
    }
    let drive = work.to_str().unwrap()[..2].to_owned();
    let mut settings = Settings::default();
    settings.rules.roots = vec![format!("{drive}\\")];
    settings.save(&data.join("settings.toml")).unwrap();

    let mut lines = Vec::new();
    let (engine, updated) = start(&data);
    let begin = Instant::now();
    updated.recv_timeout(LIMIT).expect("更新が終わらない");
    lines.push(format!(
        "OK 全件：{} 件、{:?}",
        count(&engine),
        begin.elapsed()
    ));
    expect(
        &engine,
        &files,
        &[
            "before\\rapiqcheck-in.txt",
            "rapiqcheck-gone.txt",
            "rapiqcheck-keep.txt",
            "rapiqcheck-old.txt",
        ],
    );

    put("rapiqcheck-new.txt");
    fs::rename(
        files.join("rapiqcheck-old.txt"),
        files.join("rapiqcheck-renamed.txt"),
    )
    .unwrap();
    fs::remove_file(files.join("rapiqcheck-gone.txt")).unwrap();
    fs::rename(files.join("before"), files.join("after")).unwrap();
    let begin = Instant::now();
    engine.update_now();
    updated.recv_timeout(LIMIT).expect("更新が終わらない");
    lines.push(format!("OK 変更分だけ：{:?}", begin.elapsed()));
    let now = [
        "after\\rapiqcheck-in.txt",
        "rapiqcheck-keep.txt",
        "rapiqcheck-new.txt",
        "rapiqcheck-renamed.txt",
    ];
    expect(&engine, &files, &now);

    engine.save().unwrap();
    let index = data.join(format!("index-{}.bin", &drive[..1]));
    let saved = store::load(&index, &settings.rules).unwrap();
    put("rapiqcheck-later.txt");
    let lost = Position {
        journal: saved.position.journal.wrapping_add(1),
        ..saved.position
    };
    store::save(&index, &settings.rules, &saved.index, lost, saved.updated).unwrap();
    let (again, updated) = start(&data);
    let mut times = Vec::new();
    while updated.try_recv().is_err() {
        let begin = Instant::now();
        assert!(
            !again.search("rapiqcheck-keep", 200).is_empty(),
            "IDX-2: 更新中に見つからない"
        );
        times.push(begin.elapsed());
        std::thread::sleep(Duration::from_millis(30));
    }
    let after: Vec<&str> = now[..2]
        .iter()
        .chain(&["rapiqcheck-later.txt"])
        .chain(&now[2..])
        .copied()
        .collect();
    expect(&again, &files, &after);
    lines.push("OK IDX-7 変更履歴が途切れたときの作り直し".to_owned());
    times.sort();
    let (middle, slowest) = (times[times.len() / 2], times[times.len() - 1]);
    let late = times.iter().filter(|time| time.as_millis() >= 50).count();
    let mark = if middle.as_millis() < 50 { "OK" } else { "NG" };
    let total = times.len();
    lines.push(format!("{mark} IDX-2 更新中の検索：{total} 回、中央 {middle:?}、最大 {slowest:?}、50ms 超え {late} 回"));
    lines
}

/// 検索の中心と、更新の開始。更新が終わるたびに受け取れる合図を返す。
fn start(data: &Path) -> (Arc<Engine>, Receiver<()>) {
    let engine = Arc::new(Engine::open(data).unwrap());
    let (sender, updated) = channel();
    let pipe = format!(
        r"\\.\pipe\rapiq-drives-{}-{:p}",
        std::process::id(),
        Arc::as_ptr(&engine)
    );
    let indexer = std::env::current_exe()
        .unwrap()
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .join("rapiq-indexer.exe");
    let argument = pipe.clone();
    let launch = Box::new(move || Command::new(&indexer).arg(&argument).spawn().map(drop));
    let updated_once = Box::new(move || {
        let _ = sender.send(());
    });
    updater::start(
        engine.clone(),
        Outside {
            pipe,
            launch,
            updated: updated_once,
        },
    );
    (engine, updated)
}

/// 索引の件数。
fn count(engine: &Engine) -> usize {
    engine.status().iter().map(|status| status.count).sum()
}

/// 検査用のファイルが、期待どおりに見つかることの確認。
fn expect(engine: &Engine, files: &Path, names: &[&str]) {
    let errors: Vec<_> = engine
        .status()
        .into_iter()
        .filter_map(|status| status.error)
        .collect();
    assert!(errors.is_empty(), "更新に失敗：{errors:?}");
    let top = files.to_str().unwrap().replace('/', "\\");
    let mut found: Vec<String> = engine
        .search("rapiqcheck-", 200)
        .into_iter()
        .filter_map(|found| match found {
            Found::File { path, .. } => path.strip_prefix(&format!("{top}\\")).map(str::to_owned),
            Found::App(_) => None,
        })
        .collect();
    found.sort();
    assert_eq!(found, names, "見つかったものが違う");
}

//! 実物の NTFS ドライブでの、索引の更新の確認（管理者権限が要る）。
//!
//! 使い方：drives <作業用の空のフォルダー> <結果を書くファイル>
//!
//! 作業用のフォルダーのあるドライブを対象に、alcedo-indexer.exe を直接起動して確かめる。
//! 検査の番号は spec.md の要件に対応する。

use alcedo::engine::{Engine, Found};
use alcedo::protocol::Position;
use alcedo::settings::{Reflect, Settings};
use alcedo::store;
use alcedo::updater::{self, Outside};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

const LIMIT: Duration = Duration::from_secs(120);
const MANY: usize = 900;

fn main() {
    let mut arguments = std::env::args().skip(1).map(PathBuf::from);
    let (work, report) = (arguments.next().unwrap(), arguments.next().unwrap());
    alcedo::priority::favor_speed().unwrap();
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
        "alcedocheck-keep.txt",
        "alcedocheck-old.txt",
        "alcedocheck-gone.txt",
        "before/alcedocheck-in.txt",
    ] {
        put(name);
    }
    let many = files.join("links");
    fs::create_dir(&many).unwrap();
    fs::write(many.join("alcedolinks-0.txt"), "").unwrap();
    let link = |at: usize| {
        let name = format!("alcedolinks-{at}-{}.txt", "x".repeat(100));
        fs::hard_link(many.join("alcedolinks-0.txt"), many.join(name)).unwrap();
    };
    (1..MANY).for_each(link);
    let drive = work.to_str().unwrap()[..2].to_owned();
    let mut settings = Settings::default();
    settings.rules.roots = vec![format!("{drive}\\")];
    settings.reflect = Reflect::Interval;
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
            "before\\alcedocheck-in.txt",
            "alcedocheck-gone.txt",
            "alcedocheck-keep.txt",
            "alcedocheck-old.txt",
        ],
    );

    put("alcedocheck-new.txt");
    fs::rename(
        files.join("alcedocheck-old.txt"),
        files.join("alcedocheck-renamed.txt"),
    )
    .unwrap();
    fs::remove_file(files.join("alcedocheck-gone.txt")).unwrap();
    fs::rename(files.join("before"), files.join("after")).unwrap();
    link(MANY);
    let begin = Instant::now();
    engine.update_now();
    updated.recv_timeout(LIMIT).expect("更新が終わらない");
    lines.push(format!("OK 変更分だけ：{:?}", begin.elapsed()));
    let now = [
        "after\\alcedocheck-in.txt",
        "alcedocheck-keep.txt",
        "alcedocheck-new.txt",
        "alcedocheck-renamed.txt",
    ];
    expect(&engine, &files, &now);
    let linked = engine.search("alcedolinks-", 2 * MANY).len();
    assert_eq!(linked, MANY + 1, "IDX-11: ハードリンクの名前が欠ける");
    lines.push(format!("OK IDX-11 ハードリンクの名前：{linked} 件"));

    engine.save().unwrap();
    let index = data.join(format!("index-{}.bin", &drive[..1]));
    let saved = store::load(&index, &settings.rules).unwrap();
    put("alcedocheck-later.txt");
    let lost = Position {
        journal: saved.position.journal.wrapping_add(1),
        next: alcedo::journal::Journal::open(&drive).unwrap().end().next,
    };
    store::save(&index, &settings.rules, &saved.index, lost, saved.updated).unwrap();
    let (again, updated) = start(&data);
    let mut times = Vec::new();
    let deadline = Instant::now() + LIMIT;
    while updated.try_recv().is_err() {
        assert!(Instant::now() < deadline, "更新が終わらない");
        let begin = Instant::now();
        assert!(
            !again.search("alcedocheck-keep", 200).is_empty(),
            "IDX-2: 更新中に見つからない"
        );
        times.push(begin.elapsed());
        std::thread::sleep(Duration::from_millis(30));
    }
    let after: Vec<&str> = now[..2]
        .iter()
        .chain(&["alcedocheck-later.txt"])
        .chain(&now[2..])
        .copied()
        .collect();
    expect(&again, &files, &after);
    lines.push("OK IDX-7 変更履歴が途切れたときの作り直し".to_owned());
    drop(again);

    settings.reflect = Reflect::Detect;
    settings.save(&data.join("settings.toml")).unwrap();
    store::save(&index, &settings.rules, &saved.index, lost, saved.updated).unwrap();
    let (detecting, updated) = start(&data);
    updated.recv_timeout(LIMIT).expect("更新が終わらない");
    expect(&detecting, &files, &after);
    put("alcedocheck-soon.txt");
    let begin = Instant::now();
    detecting.catch_up_within(LIMIT);
    let caught = begin.elapsed();
    let soon: Vec<&str> = after
        .iter()
        .chain(&["alcedocheck-soon.txt"])
        .copied()
        .collect();
    expect(&detecting, &files, &soon);
    lines.push(format!(
        "OK IDX-14、IDX-16 途切れた後の全件の読み直しと、検知：{caught:?}"
    ));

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
        r"\\.\pipe\alcedo-drives-{}-{:p}",
        std::process::id(),
        Arc::as_ptr(&engine)
    );
    let indexer = std::env::current_exe()
        .unwrap()
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .join("alcedo-indexer.exe");
    let argument = pipe.clone();
    let launch = Box::new(move || Command::new(&indexer).arg(&argument).spawn().map(drop));
    let updated_once = Box::new(move |_| {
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
        .search("alcedocheck-", 200)
        .into_iter()
        .filter_map(|found| match found {
            Found::File { path, .. } => path.strip_prefix(&format!("{top}\\")).map(str::to_owned),
            Found::App(_) => None,
        })
        .collect();
    found.sort();
    let mut names = names.to_vec();
    names.sort();
    assert_eq!(found, names, "見つかったものが違う");
}

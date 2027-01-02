//! ドライブごとの索引、アプリ、履歴をまとめた検索。

use crate::google;
use crate::history::{History, starts_with_drive};
use crate::index::Index;
pub use crate::merge::Change;
use crate::merge::{edit, narrow};
use crate::normalize::normalize;
use crate::protocol::Position;
use crate::scope::{self, Folder, Rules, Scope, extension, matches_name};
use crate::search::{Query, search};
use crate::settings::{Reflect, Settings};
use crate::store::{self, Saved};
use rayon::{ThreadPool, ThreadPoolBuilder};
use std::collections::{HashMap, HashSet};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// 検索に並列で使うスレッドの数。
const THREADS: usize = 4;

/// スタートメニューのアプリ。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct App {
    /// 表示する名前。
    pub name: String,
    /// アプリを見分ける Windows の識別子。
    pub id: String,
}

/// 検索で見つかったもの。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Found {
    /// アプリ。
    App(App),
    /// ファイルかフォルダー。
    File {
        /// フルパス。
        path: String,
        /// フォルダーかどうか。
        folder: bool,
    },
}

impl Found {
    /// 表示する名前。
    pub fn name(&self) -> &str {
        match self {
            Found::App(app) => &app.name,
            Found::File { path, .. } => path.rsplit('\\').next().unwrap_or(path),
        }
    }

    /// 履歴で見分けるための文字列。
    fn key(&self) -> String {
        match self {
            Found::App(app) => app_key(&app.id),
            Found::File { path, .. } => path.clone(),
        }
    }
}

/// 除外に足すもの。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Exclusion {
    /// フォルダーのパス。
    Path(String),
    /// どこにあっても除外するフォルダー名。
    Name(String),
    /// 拡張子。
    Extension(String),
    /// ファイル名（`*` は、どんな文字の並びにも当てはまる）。
    File(String),
}

/// ドライブの索引の状態。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Status {
    /// ドライブ名（例：`C:`）。
    pub drive: String,
    /// 索引にある件数。
    pub count: usize,
    /// 最後に更新した日時（1970 年からの秒数、まだなら 0）。
    pub updated: u64,
    /// 最後の更新か、最後の索引の保存が失敗したときの理由。
    pub error: Option<String>,
}

/// 1 つのドライブの索引。
#[derive(Clone)]
pub(crate) struct Drive {
    pub(crate) name: String,
    pub(crate) index: Arc<Index>,
    pub(crate) position: Position,
    pub(crate) updated: u64,
    pub(crate) error: Option<String>,
    /// 索引を保存できていないときの理由。
    pub(crate) unsaved: Option<String>,
    pub(crate) wants_full: bool,
    pub(crate) due: bool,
    pub(crate) places: Vec<String>,
    pub(crate) edits: Vec<(Change, Instant)>,
    /// 索引が、いつまでの変更をすべて含むか。
    pub(crate) read: Option<Instant>,
    pub(crate) checked: Option<Instant>,
    pub(crate) fixed: bool,
    pub(crate) asked: u64,
    pub(crate) served: u64,
    pub(crate) started: u64,
    pub(crate) cost: Duration,
    pub(crate) opened: Vec<(String, u32)>,
}

/// 直前の除外の取り消しに要る情報。
struct Undo {
    rules: Rules,
    before: Vec<Drive>,
    after: Vec<Arc<Index>>,
}

/// 書き換わる状態のすべて。
pub(crate) struct State {
    pub(crate) settings: Settings,
    pub(crate) drives: Vec<Drive>,
    pub(crate) shown: bool,
    apps: Arc<Vec<App>>,
    history: History,
    undo: Option<Undo>,
}

/// 検索の中心。
pub struct Engine {
    folder: PathBuf,
    state: Mutex<State>,
    saving: Mutex<()>,
    wake: Condvar,
    searchers: ThreadPool,
}

impl Engine {
    /// 設定、履歴、保存した索引の読み込み。
    ///
    /// `folder` はそれらを置くフォルダーで、なければ作る。
    pub fn open(folder: &Path) -> io::Result<Self> {
        std::fs::create_dir_all(folder)?;
        let path = folder.join("settings.toml");
        let settings = if path.exists() {
            Settings::load(&path)?
        } else {
            let home = std::env::var("USERPROFILE").ok();
            Settings::initial(google::find().as_deref(), home.as_deref())
        };
        let history = History::load(&folder.join("history.toml"));
        let mut is_current = true;
        let drives = drive_names(&settings.rules)
            .into_iter()
            .map(|name| {
                let saved = store::load(&index_path(folder, &name), &settings.rules);
                let wants_full = saved.as_ref().is_some_and(|saved| !saved.current);
                is_current &= !wants_full;
                Drive {
                    wants_full,
                    ..Drive::new(name, saved.unwrap_or_default(), &history)
                }
            })
            .collect();
        let mut state = State {
            settings,
            drives,
            shown: false,
            apps: Arc::default(),
            history,
            undo: None,
        };
        if !is_current {
            state.narrow();
        }
        Ok(Engine {
            folder: folder.to_owned(),
            state: Mutex::new(state),
            saving: Mutex::new(()),
            wake: Condvar::new(),
            searchers: ThreadPoolBuilder::new()
                .num_threads(THREADS)
                .build()
                .map_err(io::Error::other)?,
        })
    }

    /// 検索。
    ///
    /// 開いたことのあるもの、アプリ、名前の一致の良さと更新日時の順に、`limit` 件まで返す。
    /// 名前に当たらず、フォルダー名だけに当たるものは後ろに置く。
    pub fn search(&self, text: &str, limit: usize) -> Vec<Found> {
        let query = Query::new(text);
        if query.is_empty() {
            return Vec::new();
        }
        let (drives, apps, ranked) = {
            let state = self.lock();
            let ranked: Vec<String> = state
                .history
                .ranked(now())
                .into_iter()
                .map(str::to_owned)
                .collect();
            (state.drives.clone(), state.apps.clone(), ranked)
        };

        let mut by_name = Vec::new();
        let mut by_folder = Vec::new();
        let mut shown: HashSet<(usize, u32)> = HashSet::new();
        let mut shown_apps: HashSet<&str> = HashSet::new();
        let places: HashMap<&str, (usize, u32)> = drives
            .iter()
            .enumerate()
            .flat_map(|(at, drive)| {
                drive
                    .opened
                    .iter()
                    .map(move |(path, id)| (path.as_str(), (at, *id)))
            })
            .collect();
        let apps_by_key: HashMap<String, &App> =
            apps.iter().map(|app| (app_key(&app.id), app)).collect();
        for key in &ranked {
            if let Some(app) = apps_by_key.get(key) {
                if query.grade(&normalize(&app.name)).is_some() {
                    shown_apps.insert(&app.id);
                    by_name.push(Found::App((*app).clone()));
                }
            } else if let Some(&(at, id)) = places.get(key.as_str())
                && !drives[at].index.is_hidden(id)
                && let Some(grade) = drives[at].index.grade(&query, id)
                && shown.insert((at, id))
            {
                let list = if grade > 0 {
                    &mut by_name
                } else {
                    &mut by_folder
                };
                list.push(found(&drives[at].index, id));
            }
        }

        let mut graded: Vec<(u8, &App)> = apps
            .iter()
            .filter(|app| !shown_apps.contains(app.id.as_str()))
            .filter_map(|app| Some((query.grade(&normalize(&app.name))?, app)))
            .collect();
        graded.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.name.cmp(&b.1.name)));
        by_name.extend(graded.into_iter().map(|(_, app)| Found::App(app.clone())));

        let mut hits: Vec<_> = drives
            .iter()
            .enumerate()
            .flat_map(|(at, drive)| {
                self.searchers
                    .install(|| search(&drive.index, &query, limit + ranked.len(), THREADS))
                    .into_iter()
                    .map(move |hit| (hit, at))
            })
            .filter(|(hit, at)| !shown.contains(&(*at, hit.id)))
            .collect();
        hits.sort_unstable_by(|a, b| b.cmp(a));
        for (hit, at) in hits.into_iter().take(limit) {
            let list = if hit.in_name() {
                &mut by_name
            } else {
                &mut by_folder
            };
            list.push(found(&drives[at].index, hit.id));
        }
        by_name.append(&mut by_folder);
        by_name.truncate(limit);
        by_name
    }

    /// ファイルとフォルダーだけの検索。
    pub fn search_files(&self, text: &str, limit: usize) -> Vec<Found> {
        let apps = self.lock().apps.len();
        self.search(text, limit + apps)
            .into_iter()
            .filter(|found| matches!(found, Found::File { .. }))
            .take(limit)
            .collect()
    }

    /// 開いたことの記録。
    pub fn opened(&self, found: &Found) -> io::Result<()> {
        let mut state = self.lock();
        let key = found.key();
        state.history.record(&key, now());
        if let Found::File { path, .. } = found
            && let Some(drive) = state
                .drives
                .iter_mut()
                .find(|d| starts_with_drive(path, &d.name))
            && !drive.opened.iter().any(|(p, _)| p == path)
        {
            let place = drive.index.locate_exact(&[path]);
            drive
                .opened
                .extend(place.into_iter().map(|(p, id)| (p.to_owned(), id)));
        }
        state.history.save(&self.folder.join("history.toml"))
    }

    /// 見つかったものから選べる除外と、それぞれで減る件数。
    pub fn exclusions(&self, found: &Found) -> Vec<(Exclusion, usize)> {
        let Found::File { path, folder } = found else {
            return Vec::new();
        };
        let target = if *folder {
            Some(path.as_str())
        } else {
            path.rsplit_once('\\').map(|(parent, _)| parent)
        };
        let mut choices = Vec::new();
        if let Some(target) = target.filter(|t| t.contains('\\')) {
            choices.push(Exclusion::Path(target.to_owned()));
            choices.push(Exclusion::Name(
                target.rsplit('\\').next().unwrap_or(target).to_owned(),
            ));
        }
        if !folder && let Some(extension) = extension(found.name()) {
            choices.push(Exclusion::Extension(extension.to_owned()));
        }
        choices
            .into_iter()
            .map(|choice| {
                let count = self.count(&choice);
                (choice, count)
            })
            .collect()
    }

    /// 除外を足したときに減る件数。
    pub fn count(&self, exclusion: &Exclusion) -> usize {
        let indexes: Vec<Arc<Index>> = self.lock().drives.iter().map(|d| d.index.clone()).collect();
        let count = |index: &Index| match exclusion {
            Exclusion::Path(path) => {
                let targets: Vec<u32> = index
                    .locate(&[path])
                    .into_iter()
                    .map(|(_, id)| id)
                    .filter(|&id| index.is_folder(id))
                    .collect();
                index.count_removed(|id| targets.contains(&id), |_| false)
            }
            Exclusion::Name(name) => {
                let name = normalize(name);
                index.count_removed(|id| index.normalized_name(id) == name, |_| false)
            }
            Exclusion::Extension(extension) => {
                let extension = normalize(extension.trim_start_matches('.'));
                index.count_removed(|_| false, |name| scope::extension(name) == Some(&extension))
            }
            Exclusion::File(pattern) => {
                let pattern = normalize(pattern.trim_matches(' '));
                index.count_removed(|_| false, |name| matches_name(&pattern, name))
            }
        };
        indexes.iter().map(|index| count(index)).sum()
    }

    /// 除外の追加。
    ///
    /// 当たるものをすぐに索引から消し、設定を保存する。
    pub fn exclude(&self, exclusion: &Exclusion) -> io::Result<()> {
        let mut state = self.lock();
        let mut settings = state.settings.clone();
        let (list, text) = match exclusion {
            Exclusion::Path(path) => (&mut settings.rules.folder_paths, path),
            Exclusion::Name(name) => (&mut settings.rules.folder_names, name),
            Exclusion::Extension(extension) => (&mut settings.rules.extensions, extension),
            Exclusion::File(pattern) => (&mut settings.rules.file_names, pattern),
        };
        list.push(text.clone());
        settings.save(&self.settings_path())?;
        let rules = std::mem::replace(&mut state.settings, settings).rules;
        let before = state.drives.clone();
        state.narrow();
        let after = state.drives.iter().map(|d| d.index.clone()).collect();
        state.undo = Some(Undo {
            rules,
            before,
            after,
        });
        Ok(())
    }

    /// 直前の除外の取り消し。
    ///
    /// 取り消せるものがなければ何もせず、`None` を返す。
    /// 設定の保存に失敗した場合は、もう一度取り消せる。
    /// 除外の追加より後にあった削除と改名のうち、戻した索引に入っていないものを、古い順に返す。
    /// その反映は、件数に比例して時間がかかるため含めず、呼び出し元が `change` で行う。
    pub fn undo_exclusion(&self) -> io::Result<Option<Vec<(Change, Instant)>>> {
        let mut state = self.lock();
        let Some(rules) = state.undo.as_ref().map(|undo| undo.rules.clone()) else {
            return Ok(None);
        };
        let settings = Settings {
            rules,
            ..state.settings.clone()
        };
        settings.save(&self.settings_path())?;
        state.settings = settings;
        let detects = state.detects();
        let undo = state.undo.take().into_iter();
        let before = undo.flat_map(|undo| undo.before.into_iter().zip(undo.after));
        let mut missed = Vec::new();
        for (drive, (before, after)) in state.drives.iter_mut().zip(before) {
            let is_followed = detects
                && drive.fixed
                && !before.wants_full
                && before.position != Position::default();
            let is_same = Arc::ptr_eq(&drive.index, &after);
            let is_passed = drive.started != before.started;
            if is_same && !is_followed {
                missed.extend(
                    drive
                        .edits
                        .extract_if(.., |edit| !before.edits.contains(edit)),
                );
            }
            if is_followed || is_same {
                drive.index = before.index;
                drive.position = before.position;
                drive.read = before.read;
                let mut opened = before.opened;
                let added: Vec<String> = drive
                    .opened
                    .iter()
                    .map(|(path, _)| path)
                    .filter(|path| !opened.iter().any(|(p, _)| p == *path))
                    .cloned()
                    .collect();
                if !added.is_empty() {
                    opened.extend(places(&drive.index, &added));
                }
                drive.opened = opened;
                drive.due |= is_followed || is_passed;
            }
            // ほかのドライブの変更の通知は 1 回しか受け取れず、除外中に始めた更新が読み飛ばした分は戻らない。
            if !is_followed && (!is_same || (is_passed && !drive.fixed)) {
                drive.wants_full = true;
                drive.due = true;
            }
        }
        self.wake.notify_all();
        Ok(Some(missed))
    }

    /// 取り消せる除外があるかの判定。
    pub fn can_undo(&self) -> bool {
        self.lock().undo.is_some()
    }

    /// 取り消しに使う情報の破棄。
    pub fn forget_undo(&self) {
        self.lock().undo = None;
    }

    /// 今の設定。
    pub fn settings(&self) -> Settings {
        self.lock().settings.clone()
    }

    /// 設定の保存と反映。
    ///
    /// 対象が増える変更のときは、索引の更新をすぐに始める。
    pub fn apply(&self, settings: Settings) -> io::Result<()> {
        settings.save(&self.settings_path())?;
        let mut state = self.lock();
        let old = std::mem::replace(&mut state.settings, settings);
        state.undo = None;
        if state.settings.rules != old.rules {
            let widened = widens(&old.rules, &state.settings.rules);
            let names = drive_names(&state.settings.rules);
            let mut drives = std::mem::take(&mut state.drives);
            state.drives = names
                .into_iter()
                .map(|name| match drives.iter().position(|d| d.name == name) {
                    Some(at) => drives.swap_remove(at),
                    None => Drive::new(name, Saved::default(), &state.history),
                })
                .collect();
            state.narrow();
            if widened {
                state.want_full();
            }
        }
        self.wake.notify_all();
        Ok(())
    }

    /// 検索する場所すべての更新の依頼。
    pub fn update_now(&self) {
        for drive in &mut self.lock().drives {
            drive.due = true;
            drive.places = vec![drive.name.clone()];
        }
        self.wake.notify_all();
    }

    /// 検索する場所 1 つの更新の依頼。
    ///
    /// `place` は `G:\マイドライブ` のように、ドライブ名から書く。
    /// 固定ドライブ（NTFS）では、そのドライブの変わった分をすべて読む。
    pub fn update_place(&self, place: &str) {
        if let Some(drive) = self
            .lock()
            .drives
            .iter_mut()
            .find(|d| starts_with_drive(place, &d.name))
        {
            drive.places.push(place.to_owned());
        }
        self.wake.notify_all();
    }

    /// 前回から変わった分の更新の依頼。
    ///
    /// 変更を検知している固定ドライブには依頼しない。
    pub fn update_soon(&self) {
        let mut state = self.lock();
        let detects = state.detects();
        for drive in state.drives.iter_mut().filter(|d| !(detects && d.fixed)) {
            drive.due = true;
        }
        drop(state);
        self.wake.notify_all();
    }

    /// 検索バーを開いたか閉じたかの記録。
    ///
    /// 開いたとき、検知した変更の取り込みをすぐに始める。
    pub fn set_shown(&self, shown: bool) {
        let mut state = self.lock();
        state.shown = shown;
        if shown {
            state.ask();
            self.wake.notify_all();
        }
    }

    /// 検知した変更の取り込みの依頼と、終わるまでの待機。
    ///
    /// `limit` を過ぎた場合は、取り込みを待たずに戻る。
    pub fn catch_up_within(&self, limit: Duration) {
        let start = Instant::now();
        let mut state = self.lock();
        let asked = state.ask();
        self.wake.notify_all();
        let is_waiting = |state: &State| {
            asked.iter().any(|(name, asked)| {
                let mut drives = state.drives.iter();
                drives.any(|d| d.name == *name && d.served < *asked && d.error.is_none())
            })
        };
        while is_waiting(&state) {
            let Some(left) = limit.checked_sub(start.elapsed()) else {
                return;
            };
            state = self.wait(state, left);
        }
    }

    /// 取り込みの依頼に応えたことの記録。`drives` は、更新を始めたときの状態とする。
    pub(crate) fn serve(&self, drives: &[Drive]) {
        let mut state = self.lock();
        for done in drives {
            if let Some(drive) = state.drives.iter_mut().find(|d| d.name == done.name) {
                drive.served = drive.served.max(done.asked);
            }
        }
        self.wake.notify_all();
    }

    /// 更新を始めたときから、索引が変わったかの判定。
    pub(crate) fn has_changed(&self, drives: &[Drive]) -> bool {
        let state = self.lock();
        drives.iter().any(|before| {
            let mut now = state.drives.iter();
            now.any(|now| now.name == before.name && !Arc::ptr_eq(&now.index, &before.index))
        })
    }

    /// 削除か改名が索引に関わりうるかの判定。
    ///
    /// 前のパスが `covers` に当たるか、検索する場所かその上のフォルダーが戻ってきたとき `true` を返す。
    pub fn concerns(&self, change: &Change) -> bool {
        self.covers(change.from()) || change.returned_root(&self.lock().settings.rules).is_some()
    }

    /// 削除か改名が索引に関わりうるパスかの判定。
    ///
    /// 検索の対象のフォルダーの直下、対象のフォルダー自身、そこへ至る途中のフォルダーのとき `true` を返す。
    /// ファイル名と拡張子の除外は見ない。
    pub fn covers(&self, path: &str) -> bool {
        let rules = self.lock().settings.rules.clone();
        let scope = Scope::new(&rules);
        let parent = path.rsplit_once('\\').map_or("", |(parent, _)| parent);
        matches!(scope.place(parent), Folder::Inside(_)) || scope.place(path) != Folder::Dropped
    }

    /// 削除と改名の反映。
    ///
    /// `at` は変更を知った時刻とし、それより前の変更をすべて読んだ索引には反映しない。
    /// 更新の途中のときは、更新した索引にも反映する。
    /// 検索する場所かその上のフォルダーが、索引にないパスから戻ってきたときは、その場所の更新を依頼する。
    /// 検索を待たせないように、時間のかかる処理は状態を占有せずに行う。
    pub fn change(&self, change: &Change, at: Instant) {
        self.edit(change, at);
    }

    /// 索引への、削除と改名の取り込み。
    ///
    /// 同じパスに後から作ったものを消さないように、索引が既に含む時刻の変更は取り込まない。
    /// 後で差し替わった索引に反映し直せるように、今の索引にないパスの変更も `edits` に残す。
    fn edit(&self, change: &Change, at: Instant) {
        let find = |state: &State| {
            let mut drives = state.drives.iter();
            drives.position(|drive| starts_with_drive(change.from(), &drive.name))
        };
        loop {
            let (name, before, rules, known) = {
                let state = self.lock();
                let Some(place) = find(&state) else { return };
                let drive = &state.drives[place];
                if drive.read.is_some_and(|read| at < read) {
                    return;
                }
                let rules = state.settings.rules.clone();
                let known = state.history.paths_in(&drive.name);
                (drive.name.clone(), drive.index.clone(), rules, known)
            };
            let scope = Scope::new(&rules);
            let reveals = match change {
                Change::Renamed { from, to } => {
                    starts_with_drive(to, &name)
                        && scope.reveals(scope.place(from), scope.place(to))
                }
                Change::Removed(_) => false,
            };
            let edited = edit(&before, &scope, &name, change)
                .map(|index| (places(&index, &known), Arc::new(index)));
            let returned = change.returned_root(&rules).filter(|_| edited.is_none());
            let mut state = self.lock();
            let Some(place) = find(&state) else { return };
            let State {
                drives, history, ..
            } = &mut *state;
            let drive = &mut drives[place];
            let is_read = drive.read.is_some_and(|read| at < read);
            if !is_read && Arc::ptr_eq(&drive.index, &before) {
                if let Some((opened, index)) = edited {
                    drive.use_index(index, &known, opened, history);
                    if reveals && drive.fixed {
                        drive.wants_full = true;
                        drive.due = true;
                        self.wake.notify_all();
                    }
                }
                drive.edits.push((change.clone(), at));
                drop(state);
                if let Some(place) = returned {
                    self.update_place(place);
                }
                return;
            }
        }
    }

    /// ドライブごとの索引の状態。
    pub fn status(&self) -> Vec<Status> {
        self.lock()
            .drives
            .iter()
            .map(|d| Status {
                drive: d.name.clone(),
                count: d.index.len(),
                updated: d.updated,
                error: d.error.clone().or_else(|| d.unsaved.clone()),
            })
            .collect()
    }

    /// アプリの一覧の差し替え。前の一覧と違うとき `true` を返す。
    pub fn set_apps(&self, apps: Vec<App>) -> bool {
        let mut state = self.lock();
        let is_new = *state.apps != apps;
        state.apps = Arc::new(apps);
        is_new
    }

    /// 索引の保存。
    pub fn save(&self) -> io::Result<()> {
        let (rules, drives) = {
            let state = self.lock();
            (state.settings.rules.clone(), state.drives.clone())
        };
        for drive in drives.iter().filter(|d| d.updated > 0 && !d.wants_full) {
            self.save_drive(&rules, drive)?;
        }
        Ok(())
    }

    /// 1 つのドライブの索引の保存と、その成否の記録。
    ///
    /// 終了時の保存と更新の後の保存は同じ作業用のファイルを使うため、1 つずつ行う。
    pub(crate) fn save_drive(&self, rules: &Rules, drive: &Drive) -> io::Result<()> {
        let _saving = self.saving.lock().unwrap_or_else(PoisonError::into_inner);
        let saved = store::save(
            &index_path(&self.folder, &drive.name),
            rules,
            &drive.index,
            drive.position,
            drive.updated,
        );
        let mut state = self.lock();
        if let Some(drive) = state.drives.iter_mut().find(|d| d.name == drive.name) {
            let error = saved.as_ref().err();
            drive.unsaved = error.map(|error| format!("索引を保存できません：{error}"));
        }
        saved
    }

    /// 更新した索引の取り込み。
    ///
    /// `rules` は更新を始めたときの指定で、途中で変わっていれば今の指定に合わせる。
    /// `is_new` は、`index` が読み直したものかどうかとする。
    /// 読み直していない間に対象が増える指定へ変わった場合は、増えたものを消さないように、今の索引を保つ。
    /// `record` は、索引に合わせたドライブの状態の書き換えとし、今の指定を渡す。
    /// 戻り値は、途中の削除と改名の反映し直しが要るかで、今の索引を保つかドライブがなければ `false` とする。
    /// 間に除外の取り消しが入ると索引と状態が食い違うため、索引の差し替えと同じ占有の中で呼ぶ。
    /// 検索を待たせないように、時間のかかる処理は状態を占有せずに行う。
    pub(crate) fn commit(
        &self,
        name: &str,
        index: impl Into<Arc<Index>>,
        is_new: bool,
        rules: &Rules,
        record: impl FnOnce(&mut Drive, &Rules),
    ) -> bool {
        let index = index.into();
        loop {
            let (current, known) = {
                let mut state = self.lock();
                let State {
                    settings,
                    drives,
                    history,
                    ..
                } = &mut *state;
                let Some(drive) = drives.iter_mut().find(|d| d.name == name) else {
                    return false;
                };
                let is_widened = !is_new && widens(rules, &settings.rules);
                if is_widened || Arc::ptr_eq(&drive.index, &index) {
                    record(drive, &settings.rules);
                    return !is_widened;
                }
                (settings.rules.clone(), history.paths_in(name))
            };
            let narrowed = if current == *rules {
                index.clone()
            } else {
                Arc::new(narrow(&index, &Scope::new(&current), name))
            };
            let opened = places(&narrowed, &known);

            let mut state = self.lock();
            let State {
                settings,
                drives,
                history,
                ..
            } = &mut *state;
            let Some(drive) = drives.iter_mut().find(|d| d.name == name) else {
                return false;
            };
            if settings.rules == current {
                drive.use_index(narrowed, &known, opened, history);
                record(drive, &current);
                return true;
            }
        }
    }

    /// 更新している間にあった削除と改名の、更新した索引への反映。
    pub(crate) fn catch_up(&self, name: &str) {
        let edits = {
            let mut state = self.lock();
            let drive = state.drives.iter_mut().find(|d| d.name == name);
            drive.map(|d| std::mem::take(&mut d.edits))
        };
        for (change, at) in edits.iter().flatten() {
            self.edit(change, *at);
        }
    }

    /// 状態の占有。
    pub(crate) fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// 更新の合図か、`limit` の経過までの待機。
    pub(crate) fn wait<'a>(
        &self,
        state: MutexGuard<'a, State>,
        limit: Duration,
    ) -> MutexGuard<'a, State> {
        self.wake
            .wait_timeout(state, limit)
            .unwrap_or_else(PoisonError::into_inner)
            .0
    }

    /// 設定ファイルのパス。
    fn settings_path(&self) -> PathBuf {
        self.folder.join("settings.toml")
    }
}

impl Drive {
    /// 保存した索引からの作成。
    fn new(name: String, saved: Saved, history: &History) -> Self {
        let mut drive = Drive {
            name,
            wants_full: false,
            due: true,
            places: Vec::new(),
            edits: Vec::new(),
            read: None,
            checked: None,
            fixed: false,
            asked: 0,
            served: 0,
            started: 0,
            cost: Duration::ZERO,
            index: Arc::default(),
            position: saved.position,
            updated: saved.updated,
            error: None,
            unsaved: None,
            opened: Vec::new(),
        };
        drive.set_index(saved.index, history);
        drive
    }

    /// 索引の差し替え。
    fn set_index(&mut self, index: Index, history: &History) {
        self.use_index(Arc::new(index), &[], Vec::new(), history);
    }

    /// 履歴の位置を先に調べた索引への差し替え。
    fn use_index(
        &mut self,
        index: Arc<Index>,
        known: &[String],
        opened: Vec<(String, u32)>,
        history: &History,
    ) {
        let mut added = history.paths_in(&self.name);
        added.retain(|path| !known.contains(path));
        self.opened = opened;
        self.opened.extend(places(&index, &added));
        self.index = index;
    }
}

/// 索引の中での、パスの位置。
fn places(index: &Index, paths: &[String]) -> Vec<(String, u32)> {
    let paths: Vec<&str> = paths.iter().map(String::as_str).collect();
    let found = index.locate_exact(&paths).into_iter();
    found.map(|(path, id)| (path.to_owned(), id)).collect()
}

impl State {
    /// 今の指定から外れたものの、索引からの除去。
    fn narrow(&mut self) {
        let scope = Scope::new(&self.settings.rules);
        let history = &self.history;
        thread::scope(|s| {
            for drive in &mut self.drives {
                let scope = &scope;
                s.spawn(move || {
                    let index = narrow(&drive.index, scope, &drive.name);
                    if index != *drive.index {
                        drive.set_index(index, history);
                    }
                });
            }
        });
    }

    /// 固定ドライブの変更を検知する設定かの判定。
    pub(crate) fn detects(&self) -> bool {
        self.settings.reflect == Reflect::Detect
    }

    /// 検知した変更の、急ぎの取り込みの依頼。依頼したドライブと、依頼の番号を返す。
    fn ask(&mut self) -> Vec<(String, u64)> {
        if !self.detects() {
            return Vec::new();
        }
        let drives = self.drives.iter_mut();
        drives
            .filter(|drive| drive.fixed && drive.error.is_none())
            .map(|drive| {
                drive.asked += 1;
                (drive.name.clone(), drive.asked)
            })
            .collect()
    }

    /// すべてのドライブの、全件の読み直しの予約。
    fn want_full(&mut self) {
        for drive in &mut self.drives {
            drive.wants_full = true;
            drive.due = true;
        }
    }
}

/// 索引の項目の、表示する形への変換。
fn found(index: &Index, id: u32) -> Found {
    Found::File {
        path: index.path(id),
        folder: index.is_folder(id),
    }
}

/// 検索する場所に出てくるドライブ名。
fn drive_names(rules: &Rules) -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    for root in rules.active_roots() {
        if let Some(name) = root
            .get(..2)
            .filter(|n| n.as_bytes()[0].is_ascii_alphabetic() && n.ends_with(':'))
        {
            let name = name.to_ascii_uppercase();
            if !names.contains(&name) {
                names.push(name);
            }
        }
    }
    names
}

/// 指定の変更で、対象が増えうるかの判定。
pub(crate) fn widens(old: &Rules, new: &Rules) -> bool {
    let missing = |from: &[String], to: &[String]| from.iter().any(|text| !to.contains(text));
    let roots = new.active_roots();
    roots.iter().any(|root| !old.roots.contains(root))
        || missing(&old.folder_names, &new.folder_names)
        || missing(&old.folder_paths, &new.folder_paths)
        || missing(&old.extensions, &new.extensions)
        || missing(&old.file_names, &new.file_names)
}

/// ドライブの索引を保存するファイル。
fn index_path(folder: &Path, drive: &str) -> PathBuf {
    folder.join(format!("index-{}.bin", drive.trim_end_matches(':')))
}

/// アプリを履歴で見分けるための文字列。
fn app_key(id: &str) -> String {
    format!("app:{id}")
}

/// 今の日時（1970 年からの秒数）。
pub(crate) fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::index::{Builder, Item};

    /// 直前の除外の取り消しと、戻した索引への削除と改名の反映。
    pub(crate) fn undo(engine: &Engine) -> bool {
        let missed = engine.undo_exclusion().unwrap();
        for (change, at) in missed.iter().flatten() {
            engine.change(change, *at);
        }
        missed.is_some()
    }

    struct Place(PathBuf);

    impl Drop for Place {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn engine(test: &str) -> (Engine, Place) {
        let place = Place(
            std::env::temp_dir().join(format!("alcedo-engine-{test}-{}", std::process::id())),
        );
        let _ = std::fs::remove_dir_all(&place.0);
        let rules = Rules {
            roots: vec!["D:\\".into()],
            ..Rules::default()
        };
        let settings = Settings {
            rules: rules.clone(),
            ..Settings::default()
        };
        std::fs::create_dir_all(&place.0).unwrap();
        settings.save(&place.0.join("settings.toml")).unwrap();
        let engine = Engine::open(&place.0).unwrap();
        let scope = Scope::new(&rules);
        let mut b = Builder::new(&scope, "D:", 5);
        for (record, parent, name) in [(10, 5, "report"), (11, 5, "log"), (12, 11, "log")] {
            b.folder(Item {
                record,
                parent,
                modified: 0,
                name,
            });
        }
        let mut b = b.files();
        for (record, parent, modified, name) in [
            (20, 10, 9, "memo.txt"),
            (21, 5, 1, "report.txt"),
            (22, 5, 2, "old-report.txt"),
            (23, 11, 3, "a.bak"),
            (24, 12, 4, "b.bak"),
            (25, 5, 5, "c.bak"),
        ] {
            b.file(Item {
                record,
                parent,
                modified,
                name,
            });
        }
        engine.commit("D:", b.finish(), true, &rules, |_, _| ());
        engine.set_apps(vec![App {
            name: "Report Viewer".into(),
            id: "viewer".into(),
        }]);
        (engine, place)
    }

    fn names(engine: &Engine, text: &str) -> Vec<String> {
        engine
            .search(text, 50)
            .iter()
            .map(|f| f.name().to_owned())
            .collect()
    }

    #[test]
    fn fnd_3_puts_opened_then_apps_then_matches_then_folder_only() {
        let (engine, _place) = engine("order");
        assert_eq!(
            names(&engine, "report"),
            [
                "Report Viewer",
                "report.txt",
                "report",
                "old-report.txt",
                "memo.txt"
            ]
        );
        let old = Found::File {
            path: "D:\\old-report.txt".into(),
            folder: false,
        };
        engine.opened(&old).unwrap();
        assert_eq!(
            names(&engine, "report")[..2],
            ["old-report.txt", "Report Viewer"]
        );
        engine
            .opened(&Found::File {
                path: "D:\\report\\memo.txt".into(),
                folder: false,
            })
            .unwrap();
        assert_eq!(names(&engine, "report").last().unwrap(), "memo.txt");
    }

    #[test]
    fn fnd_3_history_survives_a_restart_and_an_update() {
        let (engine, place) = engine("restart");
        engine
            .opened(&Found::App(App {
                name: "Report Viewer".into(),
                id: "viewer".into(),
            }))
            .unwrap();
        engine
            .opened(&Found::File {
                path: "D:\\old-report.txt".into(),
                folder: false,
            })
            .unwrap();
        engine.lock().drives[0].updated = 1;
        engine.save().unwrap();
        let again = Engine::open(&place.0).unwrap();
        assert_eq!(names(&again, "report")[0], "old-report.txt");
    }

    #[test]
    fn ins_3_saving_twice_at_once_keeps_the_index_readable() {
        let (engine, place) = engine("saving");
        let rules = engine.settings().rules;
        let drive = engine.lock().drives[0].clone();
        let other = Drive {
            index: Arc::default(),
            ..drive.clone()
        };
        thread::scope(|s| {
            for drive in [&drive, &other] {
                let (engine, rules) = (&engine, &rules);
                s.spawn(move || {
                    for _ in 0..30 {
                        engine.save_drive(rules, drive).unwrap();
                    }
                });
            }
        });
        assert!(store::load(&index_path(&place.0, "D:"), &rules).is_some());
    }

    #[test]
    fn exc_2_offers_exclusions_with_counts() {
        let (engine, _place) = engine("offer");
        let file = Found::File {
            path: "D:\\log\\log\\b.bak".into(),
            folder: false,
        };
        assert_eq!(
            engine.exclusions(&file),
            [
                (Exclusion::Path("D:\\log\\log".into()), 2),
                (Exclusion::Name("log".into()), 4),
                (Exclusion::Extension("bak".into()), 3),
            ]
        );
        let top = Found::File {
            path: "D:\\c.bak".into(),
            folder: false,
        };
        assert_eq!(
            engine.exclusions(&top),
            [(Exclusion::Extension("bak".into()), 3)]
        );
        assert!(
            engine
                .exclusions(&Found::App(App {
                    name: "x".into(),
                    id: "x".into()
                }))
                .is_empty()
        );
    }

    #[test]
    fn exc_3_exc_4_exclusion_applies_at_once_and_can_be_undone() {
        let (engine, place) = engine("undo");
        assert_eq!(names(&engine, "bak").len(), 3);
        engine.exclude(&Exclusion::Name("LOG".into())).unwrap();
        assert_eq!(names(&engine, "bak"), ["c.bak"]);
        assert_eq!(
            Engine::open(&place.0)
                .unwrap()
                .settings()
                .rules
                .folder_names,
            ["LOG"]
        );
        assert!(undo(&engine));
        assert_eq!(names(&engine, "bak").len(), 3);
        assert!(
            Engine::open(&place.0)
                .unwrap()
                .settings()
                .rules
                .folder_names
                .is_empty()
        );
        assert!(!undo(&engine));
    }

    #[test]
    fn exc_1_exc_3_a_leading_space_is_part_of_the_name() {
        let (engine, _place) = engine("space");
        let rules = engine.settings().rules;
        let scope = Scope::new(&rules);
        let mut b = Builder::new(&scope, "D:", 5);
        for (record, name) in [(10, "\u{3000}資料"), (11, "資料")] {
            b.folder(Item {
                record,
                parent: 5,
                modified: 0,
                name,
            });
        }
        let mut b = b.files();
        for (record, parent, name) in [(20, 10, "a.txt"), (21, 11, "b.txt")] {
            b.file(Item {
                record,
                parent,
                modified: 0,
                name,
            });
        }
        engine.commit("D:", b.finish(), true, &rules, |_, _| ());
        let exclusion = Exclusion::Name("\u{3000}資料".into());
        let len = || engine.lock().drives[0].index.len();
        let (counted, before) = (engine.count(&exclusion), len());
        engine.exclude(&exclusion).unwrap();
        assert_eq!(counted, before - len());
        assert_eq!(names(&engine, "資料"), ["資料", "b.txt"]);
    }

    #[test]
    fn exc_2_exc_6_a_path_counts_every_folder_it_removes() {
        let (engine, _place) = engine("same-path");
        let rules = engine.settings().rules;
        let scope = Scope::new(&rules);
        let mut b = Builder::new(&scope, "D:", 5);
        for (record, name) in [(10, "メモ"), (11, "めも")] {
            b.folder(Item {
                record,
                parent: 5,
                modified: 0,
                name,
            });
        }
        let mut b = b.files();
        for (record, parent, name) in [(20, 10, "a.txt"), (21, 11, "b.txt")] {
            b.file(Item {
                record,
                parent,
                modified: 0,
                name,
            });
        }
        engine.commit("D:", b.finish(), true, &rules, |_, _| ());
        let exclusion = Exclusion::Path("D:\\メモ".into());
        let len = || engine.lock().drives[0].index.len();
        let (counted, before) = (engine.count(&exclusion), len());
        engine.exclude(&exclusion).unwrap();
        assert_eq!(counted, before - len());
        assert_eq!(counted, 4);
    }

    #[test]
    fn idx_13_detected_drives_are_not_updated_by_an_operation() {
        let (engine, _place) = engine("soon");
        let due = |reflect| {
            let mut state = engine.lock();
            state.settings.reflect = reflect;
            (state.drives[0].fixed, state.drives[0].due) = (true, false);
            drop(state);
            engine.update_soon();
            engine.lock().drives[0].due
        };
        assert_eq!(
            (due(Reflect::Detect), due(Reflect::Interval)),
            (false, true)
        );
    }

    #[test]
    fn fnd_3_only_the_opened_kana_variant_comes_first() {
        let (engine, _place) = engine("kana");
        let rules = engine.settings().rules;
        let scope = Scope::new(&rules);
        let mut b = Builder::new(&scope, "D:", 5).files();
        for (record, modified, name) in [(20, 1, "メモ.txt"), (21, 9, "めも.txt")] {
            b.file(Item {
                record,
                parent: 5,
                modified,
                name,
            });
        }
        engine.commit("D:", b.finish(), true, &rules, |_, _| ());
        engine
            .opened(&Found::File {
                path: "D:\\メモ.txt".into(),
                folder: false,
            })
            .unwrap();
        assert_eq!(names(&engine, "メモ"), ["メモ.txt", "めも.txt"]);
    }

    #[test]
    fn fnd_3_an_opened_folder_outside_the_places_is_not_shown() {
        let (engine, _place) = engine("outside");
        engine
            .opened(&Found::File {
                path: "D:\\log".into(),
                folder: true,
            })
            .unwrap();
        let mut settings = engine.settings();
        settings.rules.roots = vec!["D:\\log\\log".into()];
        engine.apply(settings).unwrap();
        let found: Vec<String> = engine
            .search("log", 50)
            .iter()
            .filter_map(|found| match found {
                Found::File { path, .. } => Some(path.clone()),
                Found::App(_) => None,
            })
            .collect();
        assert!(found.contains(&"D:\\log\\log".to_owned()), "{found:?}");
        assert!(!found.contains(&"D:\\log".to_owned()), "{found:?}");
    }

    #[test]
    fn fnd_3_a_file_opened_under_two_cases_is_shown_once() {
        let (engine, _place) = engine("cases");
        for path in ["D:\\report.txt", "D:\\Report.txt"] {
            engine
                .opened(&Found::File {
                    path: path.into(),
                    folder: false,
                })
                .unwrap();
        }
        let found = names(&engine, "report");
        let times = found.iter().filter(|name| *name == "report.txt").count();
        assert_eq!(times, 1, "{found:?}");
    }

    #[test]
    fn fnd_3_exc_4_a_file_opened_before_the_undo_stays_first() {
        let (engine, _place) = engine("opened-undo");
        engine.exclude(&Exclusion::Extension("bak".into())).unwrap();
        engine
            .opened(&Found::File {
                path: "D:\\old-report.txt".into(),
                folder: false,
            })
            .unwrap();
        assert!(undo(&engine));
        assert_eq!(names(&engine, "report")[0], "old-report.txt");
    }

    #[test]
    fn act_7_covers_the_places_and_the_folders_above_them() {
        let (engine, _place) = engine("covers");
        engine.lock().settings.rules.roots = vec!["D:\\work\\docs".into()];
        for path in ["D:\\work", "D:\\work\\docs", "D:\\work\\docs\\a.txt"] {
            assert!(engine.covers(path), "{path}");
        }
        for path in ["D:\\other", "D:\\work\\a.txt"] {
            assert!(!engine.covers(path), "{path}");
        }
    }

    #[test]
    fn act_6_a_rename_that_reveals_contents_reads_everything_again() {
        for (test, excludes) in [("reveals", true), ("reveals-nothing", false)] {
            let (engine, _place) = engine(test);
            if excludes {
                engine
                    .exclude(&Exclusion::Path("D:\\log\\log".into()))
                    .unwrap();
            }
            {
                let drive = &mut engine.lock().drives[0];
                (drive.fixed, drive.due) = (true, false);
            }
            let renamed = Change::Renamed {
                from: "D:\\log".into(),
                to: "D:\\logs".into(),
            };
            engine.change(&renamed, Instant::now());
            assert_eq!(names(&engine, "logs")[0], "logs");
            let state = engine.lock();
            let drive = &state.drives[0];
            assert_eq!((drive.wants_full, drive.due), (excludes, excludes));
        }
    }

    #[test]
    fn exc_4_undo_works_again_after_a_failed_save() {
        let (engine, place) = engine("failed-undo");
        engine.exclude(&Exclusion::Extension("bak".into())).unwrap();
        let blocker = place.0.join("settings.new");
        std::fs::create_dir(&blocker).unwrap();
        assert!(engine.undo_exclusion().is_err());
        assert!(engine.can_undo() && names(&engine, "bak").is_empty());
        std::fs::remove_dir(&blocker).unwrap();
        assert!(undo(&engine));
        assert_eq!(names(&engine, "bak").len(), 3);
    }

    #[test]
    fn exc_4_saving_the_settings_ends_the_undo() {
        let (engine, _place) = engine("saved-undo");
        engine.exclude(&Exclusion::Extension("bak".into())).unwrap();
        assert!(engine.can_undo());
        engine.apply(engine.settings()).unwrap();
        assert!(!engine.can_undo());
    }

    #[test]
    fn exc_4_undo_after_an_update_reads_everything_again() {
        let (engine, _place) = engine("late-undo");
        let rules = engine.settings().rules;
        let index = (*engine.lock().drives[0].index).clone();
        engine.exclude(&Exclusion::Extension("bak".into())).unwrap();
        engine.commit("D:", index, true, &rules, |_, _| ());
        assert!(names(&engine, "bak").is_empty());
        assert!(undo(&engine));
        assert!(engine.lock().drives[0].wants_full);
    }

    #[test]
    fn exc_4_undo_restores_a_followed_drive_after_an_update() {
        let (engine, _place) = engine("followed-undo");
        let position = Position {
            journal: 1,
            next: 10,
        };
        {
            let drive = &mut engine.lock().drives[0];
            (drive.fixed, drive.position, drive.due) = (true, position, false);
        }
        let rules = engine.settings().rules;
        let index = (*engine.lock().drives[0].index).clone();
        engine.exclude(&Exclusion::Extension("bak".into())).unwrap();
        engine.commit("D:", index, true, &rules, |_, _| ());
        engine.lock().drives[0].position.next = 20;
        assert!(undo(&engine));
        assert_eq!(names(&engine, "bak").len(), 3);
        let state = engine.lock();
        let drive = &state.drives[0];
        assert_eq!(drive.position, position);
        assert_eq!((drive.wants_full, drive.due), (false, true));
    }

    #[test]
    fn act_6_exc_4_an_undo_keeps_the_changes_made_while_excluded() {
        let (engine, _place) = engine("undo-edits");
        let removed = |path: &str| Change::Removed(path.into());
        let renamed = |from: &str, to: &str| Change::Renamed {
            from: from.into(),
            to: to.into(),
        };
        engine.change(&removed("D:\\report.txt"), Instant::now());
        engine.change(
            &renamed("D:\\old-report.txt", "D:\\report.txt"),
            Instant::now(),
        );
        engine.exclude(&Exclusion::Extension("bak".into())).unwrap();
        engine.change(&removed("D:\\c.bak"), Instant::now());
        engine.change(&renamed("D:\\log\\a.bak", "D:\\log\\d.bak"), Instant::now());
        assert!(undo(&engine));
        let mut found = names(&engine, "bak");
        found.sort();
        assert_eq!(found, ["b.bak", "d.bak"]);
        assert!(names(&engine, "report").contains(&"report.txt".to_owned()));
    }

    #[test]
    fn exc_9_an_exclusion_added_during_an_update_stays() {
        let (engine, _place) = engine("exclude-during");
        let rules = engine.settings().rules;
        let read_before = (*engine.lock().drives[0].index).clone();
        let mut settings = engine.settings();
        settings.rules.extensions.push("bak".into());
        engine.apply(settings).unwrap();
        assert!(names(&engine, "bak").is_empty());
        engine.commit("D:", read_before, true, &rules, |_, _| ());
        assert!(names(&engine, "bak").is_empty());
        assert_eq!(names(&engine, "old report"), ["old-report.txt"]);
    }

    #[test]
    fn exc_10_an_index_saved_with_other_rules_is_narrowed_and_read_again() {
        let (engine, place) = engine("stale");
        engine.lock().drives[0].updated = 1;
        engine.save().unwrap();
        let wants_full = |engine: &Engine| engine.lock().drives[0].wants_full;
        assert!(!wants_full(&Engine::open(&place.0).unwrap()));
        let mut settings = engine.settings();
        settings.rules.extensions.push("bak".into());
        settings.save(&place.0.join("settings.toml")).unwrap();
        let again = Engine::open(&place.0).unwrap();
        assert!(names(&again, "bak").is_empty());
        assert!(names(&again, "report").contains(&"old-report.txt".to_owned()));
        assert!(wants_full(&again));
    }

    #[test]
    fn set_10_a_drive_with_only_idle_places_is_not_read() {
        let (engine, _place) = engine("idle");
        let mut settings = engine.settings();
        settings.rules.roots = vec!["D:\\".into(), "D:\\log".into(), "E:\\out".into()];
        settings.rules.folder_names = vec!["out".into()];
        engine.apply(settings.clone()).unwrap();
        let drives = |engine: &Engine| -> Vec<String> {
            engine.status().into_iter().map(|s| s.drive).collect()
        };
        assert_eq!(drives(&engine), ["D:"]);
        assert!(!engine.lock().drives[0].wants_full);
        assert_eq!(engine.settings(), settings);
        settings.rules.folder_names.clear();
        engine.apply(settings).unwrap();
        assert_eq!(drives(&engine), ["D:", "E:"]);
    }

    #[test]
    fn exc_5_removing_an_exclusion_starts_an_update() {
        let (engine, _place) = engine("widen");
        engine.lock().drives[0].due = false;
        let mut settings = engine.settings();
        settings.rules.extensions.push("bak".into());
        engine.apply(settings.clone()).unwrap();
        assert!(names(&engine, "bak").is_empty());
        assert!(!engine.lock().drives[0].due);
        settings.rules.extensions.clear();
        engine.apply(settings).unwrap();
        let state = engine.lock();
        assert!(state.drives[0].due && state.drives[0].wants_full);
    }

    #[test]
    fn exc_3_exc_5_exc_6_file_names_work_like_the_others() {
        let (engine, _place) = engine("file-name");
        let exclusion = Exclusion::File("B.*".into());
        assert_eq!(engine.count(&exclusion), names(&engine, "b.bak").len());
        assert!(engine.count(&exclusion) > 0);
        engine.exclude(&exclusion).unwrap();
        assert!(names(&engine, "b.bak").is_empty());
        engine.lock().drives[0].due = false;
        let mut settings = engine.settings();
        settings.rules.file_names.clear();
        engine.apply(settings).unwrap();
        assert!(engine.lock().drives[0].due);
    }

    #[test]
    fn act_7_a_change_during_an_update_survives_it() {
        let (engine, _place) = engine("edit");
        let rules = engine.settings().rules;
        let read_before = (*engine.lock().drives[0].index).clone();
        let renamed = Change::Renamed {
            from: "D:\\report.txt".into(),
            to: "D:\\report-final.txt".into(),
        };
        engine.change(&renamed, Instant::now());
        engine.change(&Change::Removed("D:\\log".into()), Instant::now());
        let expected = ["report-final.txt"];
        assert_eq!(names(&engine, "report final"), expected);
        assert_eq!(names(&engine, "bak"), ["c.bak"]);
        engine.commit("D:", read_before, true, &rules, |_, _| ());
        engine.catch_up("D:");
        assert_eq!(names(&engine, "report final"), expected);
        assert_eq!(names(&engine, "bak"), ["c.bak"]);
    }

    #[test]
    fn act_7_a_removal_applied_after_an_update_started_survives_it() {
        let (engine, _place) = engine("late-edit");
        let rules = engine.settings().rules;
        let read_before = (*engine.lock().drives[0].index).clone();
        engine.edit(&Change::Removed("D:\\c.bak".into()), Instant::now());
        assert_eq!(names(&engine, "bak").len(), 2);
        engine.commit("D:", read_before, true, &rules, |_, _| ());
        engine.catch_up("D:");
        assert_eq!(names(&engine, "bak").len(), 2);
    }

    #[test]
    fn set_2_places_are_added_and_removed() {
        let (engine, _place) = engine("places");
        let mut settings = engine.settings();
        settings.rules.roots = vec!["e:\\work".into()];
        engine.apply(settings).unwrap();
        assert!(
            names(&engine, "report")
                .iter()
                .all(|n| n == "Report Viewer")
        );
        assert_eq!(
            engine
                .status()
                .iter()
                .map(|s| s.drive.as_str())
                .collect::<Vec<_>>(),
            ["E:"]
        );
    }
}

//! 検索バー。

use crate::ui::help::Help;
use crate::ui::icons::{Icons, Loaded};
use crate::ui::menu::{self, Action};
use crate::ui::shell::{self, IconKey, SystemMenu};
use crate::ui::theme::{Theme, available, buffered, dashes, draw, fill, font, text_width};
use crate::ui::tray::{self, Tray};
use crate::ui::{Target, settings, take, wide, window_text};
use alcedo::engine::{Change, Engine, Exclusion, Found};
use alcedo::notices::{self, Notices};
use alcedo::release;
use alcedo::scope::extension;
use alcedo::search::{Input, Mark, MarkKind};
use alcedo::settings::{Font, Hotkey, Settings};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::mpsc::{Sender, channel};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{ERROR_CANCELLED, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::{
    GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_BELOW_NORMAL,
};
use windows::Win32::UI::Controls::*;
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::Shell::{DefSubclassProc, NIN_SELECT, NINF_KEY, SetWindowSubclass};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{PCWSTR, Result, w};

/// 検索バーのウィンドウクラスの名前。
pub const CLASS: PCWSTR = w!("alcedo-bar");

/// 起動済みの alcedo に検索バーを開かせるメッセージ。
pub const WM_OPEN: u32 = WM_APP + 1;
/// 起動済みの alcedo を終了させるメッセージ。
pub const WM_QUIT_APP: u32 = WM_APP + 2;
/// 索引の更新が終わり、内容は変わらなかったことを知らせるメッセージ。
pub const WM_UPDATED: u32 = WM_APP + 3;
/// 索引かアプリの一覧の内容が変わったことを知らせるメッセージ。
pub const WM_CHANGED: u32 = WM_APP + 8;
const WM_RESULTS: u32 = WM_APP + 4;
const WM_ICON: u32 = WM_APP + 5;
const WM_TRAY: u32 = WM_APP + 6;
const WM_WARN: u32 = WM_APP + 7;
const WM_NOTICE: u32 = WM_APP + 9;
const WM_APPLIED: u32 = WM_APP + 10;
const WM_DELETED: u32 = WM_APP + 11;

const HOTKEY: i32 = 1;
const EDIT_ID: i32 = 100;
const LIST_ID: i32 = 101;
const RENAME_ID: i32 = 102;
const SEARCH_TIMER: usize = 1;
const LIMIT: usize = 200;
const MOST_CHANGES: usize = 20;
const FRONTING_LIMIT: Duration = Duration::from_secs(10);
const NIN_KEYSELECT: u32 = NIN_SELECT | NINF_KEY;
/// キーを押し続けたときの、2 回目からのメッセージに付くビット。
const REPEATED: isize = 1 << 30;

const WIDTH: i32 = 760;
const NOTE_HEIGHT: i32 = 32;
const MARGIN: i32 = 20;
const TEXT_LEFT: i32 = 60;
const ICON_SIZE: i32 = 28;
const GLYPH_FONT: i32 = 20;
const MARK_FONT: i32 = 9;
const MARK_LINE: i32 = 2;
const HELP_SIZE: i32 = 28;
const HELP_RIGHT: i32 = 14;
const HELP_GAP: i32 = 8;

const MENU_SETTINGS: usize = 1;
const MENU_QUIT: usize = 2;
const MENU_VERSION: usize = 3;

/// 検索の依頼。
struct Request {
    number: u64,
    text: String,
}

/// 検索の結果。
struct Results {
    number: u64,
    found: Vec<Found>,
}

/// 設定と画面の拡大率に合わせて作った文字。
struct Fonts {
    dpi: u32,
    bar_font: Font,
    list_font: Font,
    input: HFONT,
    name: HFONT,
    path: HFONT,
    glyph: HFONT,
    mark: HFONT,
}

/// 検索バーの状態。
pub struct Bar {
    window: HWND,
    edit: HWND,
    list: HWND,
    rename: HWND,
    engine: Arc<Engine>,
    requests: Sender<Request>,
    number: Cell<u64>,
    shown_number: Cell<u64>,
    waits: Cell<bool>,
    open_when_ready: Cell<bool>,
    pressed: RefCell<Option<(Found, RECT)>>,
    results: RefCell<Vec<Found>>,
    note: RefCell<Option<String>>,
    name_problem: Cell<Option<&'static str>>,
    marks: RefCell<Vec<Mark>>,
    shows_marks: Cell<bool>,
    text_left: Cell<i32>,
    help: &'static Help,
    is_on_help: Cell<bool>,
    undoable: RefCell<Option<Exclusion>>,
    key_handled: Cell<bool>,
    icons: Icons,
    fonts: RefCell<Fonts>,
    theme: Cell<Theme>,
    brushes: Cell<(HBRUSH, HBRUSH)>,
    tray: RefCell<Option<Tray>>,
    shown: Cell<bool>,
    active: Cell<bool>,
    busy: Cell<bool>,
    operated: Cell<Option<Instant>>,
    rows: Cell<i32>,
    gap: Cell<i32>,
    keeps: Cell<bool>,
    renaming: RefCell<Option<String>>,
    system: RefCell<Option<Rc<SystemMenu>>>,
    changes: RefCell<Vec<(Change, Instant)>>,
    applying: Cell<bool>,
    missed: Cell<bool>,
    _notices: Notices,
    name: String,
    latest: Arc<OnceLock<String>>,
}

impl Bar {
    /// 隠した検索バーの作成。
    ///
    /// `name` は、並べて動かす alcedo どうしを見分ける名前とし、`latest` には、最新の版が違うと分かったときに値が入る。
    pub fn create(
        engine: Arc<Engine>,
        name: &str,
        latest: Arc<OnceLock<String>>,
    ) -> Result<&'static Bar> {
        // SAFETY: このスレッドのウィンドウだけを作り、状態は終了まで解放しない。
        unsafe {
            let instance = GetModuleHandleW(None)?;
            let class = WNDCLASSEXW {
                cbSize: size_of::<WNDCLASSEXW>() as u32,
                lpfnWndProc: Some(window_proc),
                hInstance: instance.into(),
                hCursor: LoadCursorW(None, IDC_ARROW)?,
                hIcon: LoadIconW(Some(instance.into()), PCWSTR(1 as _)).unwrap_or_default(),
                lpszClassName: CLASS,
                ..Default::default()
            };
            RegisterClassExW(&class);
            let title = wide(name);
            let window = CreateWindowExW(
                WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
                CLASS,
                PCWSTR(title.as_ptr()),
                WS_POPUP | WS_CLIPCHILDREN,
                0,
                0,
                0,
                0,
                None,
                None,
                Some(instance.into()),
                None,
            )?;
            let child = |class, text, style: WINDOW_STYLE, id: i32| {
                CreateWindowExW(
                    WINDOW_EX_STYLE(0),
                    class,
                    text,
                    WS_CHILD | WS_VISIBLE | style,
                    0,
                    0,
                    0,
                    0,
                    Some(window),
                    Some(HMENU(id as _)),
                    Some(instance.into()),
                    None,
                )
            };
            let edit = child(
                w!("EDIT"),
                w!(""),
                WINDOW_STYLE(ES_AUTOHSCROLL as u32),
                EDIT_ID,
            )?;
            let list_style =
                LBS_OWNERDRAWFIXED | LBS_HASSTRINGS | LBS_NOINTEGRALHEIGHT | LBS_NOTIFY;
            let list = child(
                w!("LISTBOX"),
                w!("検索結果"),
                WINDOW_STYLE(list_style as u32) | WS_VSCROLL | WS_CLIPSIBLINGS,
                LIST_ID,
            )?;
            let rename = child(
                w!("EDIT"),
                w!(""),
                WINDOW_STYLE(ES_AUTOHSCROLL as u32) | WS_BORDER,
                RENAME_ID,
            )?;
            let _ = ShowWindow(rename, SW_HIDE);
            let _ = SetWindowPos(rename, Some(HWND_TOP), 0, 0, 0, 0, SWP_NOACTIVATE);
            let cue = wide("ファイル、フォルダー、アプリを検索");
            SendMessageW(
                edit,
                EM_SETCUEBANNER,
                Some(WPARAM(1)),
                Some(LPARAM(cue.as_ptr() as isize)),
            );

            let target = Target::new(window);
            let settings = engine.settings();
            let theme = Theme::of(settings.color);
            BufferedPaintInit()?;
            let bar: &'static Bar = Box::leak(Box::new(Bar {
                window,
                edit,
                list,
                rename,
                requests: start_searching(engine.clone(), target),
                engine,
                number: Cell::new(0),
                shown_number: Cell::new(0),
                waits: Cell::new(false),
                open_when_ready: Cell::new(false),
                pressed: RefCell::default(),
                results: RefCell::default(),
                note: RefCell::default(),
                name_problem: Cell::new(None),
                marks: RefCell::default(),
                shows_marks: Cell::new(settings.show_marks),
                text_left: Cell::new(0),
                help: Help::create(window, theme)?,
                is_on_help: Cell::new(false),
                undoable: RefCell::new(None),
                key_handled: Cell::new(false),
                icons: Icons::new(target, WM_ICON),
                fonts: RefCell::new(Fonts::new(
                    96,
                    settings.bar_font.clone(),
                    settings.list_font.clone(),
                )),
                theme: Cell::new(theme),
                brushes: Cell::new((
                    CreateSolidBrush(theme.background),
                    CreateSolidBrush(theme.selected),
                )),
                tray: RefCell::default(),
                shown: Cell::new(false),
                active: Cell::new(false),
                busy: Cell::new(false),
                operated: Cell::new(None),
                rows: Cell::new(settings.visible_rows as i32),
                gap: Cell::new(settings.row_gap as i32),
                keeps: Cell::new(false),
                renaming: RefCell::default(),
                system: RefCell::default(),
                changes: RefCell::default(),
                applying: Cell::new(false),
                missed: Cell::new(false),
                _notices: Notices::start(window, WM_NOTICE),
                name: name.to_owned(),
                latest,
            }));
            SetWindowLongPtrW(window, GWLP_USERDATA, std::ptr::from_ref(bar) as isize);
            let _ = SetWindowSubclass(edit, Some(edit_proc), 0, std::ptr::from_ref(bar) as usize);
            let _ = SetWindowSubclass(list, Some(list_proc), 0, std::ptr::from_ref(bar) as usize);
            let _ = SetWindowSubclass(
                rename,
                Some(rename_proc),
                0,
                std::ptr::from_ref(bar) as usize,
            );
            let round = DWMWCP_ROUND;
            let _ = DwmSetWindowAttribute(
                window,
                DWMWA_WINDOW_CORNER_PREFERENCE,
                (&raw const round).cast(),
                size_of_val(&round) as u32,
            );
            bar.use_theme();
            *bar.tray.borrow_mut() = Some(Tray::new(window, WM_TRAY, class.hIcon));
            Ok(bar)
        }
    }

    /// ほかのスレッドからのメッセージの送り先。
    pub fn target(&self) -> Target {
        Target::new(self.window)
    }

    /// ショートカットキーの登録。
    ///
    /// ほかのアプリが使っている場合は、通知を出して設定画面を開く。
    pub fn use_hotkey(&'static self, hotkey: Hotkey) {
        if self.resume_hotkey(hotkey).is_err() {
            let text = format!(
                "ショートカットキー「{}」は、ほかのアプリが使っています。別のキーを選んでください。",
                settings::hotkey_text(hotkey)
            );
            self.warn(&text);
            settings::open(self);
        }
    }

    /// 通知を伴わない、ショートカットキーの登録。
    ///
    /// ほかのアプリが使っている場合は、エラーを返す。
    pub fn resume_hotkey(&self, hotkey: Hotkey) -> Result<()> {
        self.suspend_hotkey();
        // SAFETY: 自分のウィンドウだけを渡す。
        unsafe {
            RegisterHotKey(
                Some(self.window),
                HOTKEY,
                HOT_KEY_MODIFIERS(hotkey.modifiers) | MOD_NOREPEAT,
                hotkey.key,
            )
        }
    }

    /// ショートカットキーの登録の解除。
    pub fn suspend_hotkey(&self) {
        // SAFETY: 自分のウィンドウだけを渡す。
        let _ = unsafe { UnregisterHotKey(Some(self.window), HOTKEY) };
    }

    /// 検索の中心。
    pub fn engine(&self) -> &Arc<Engine> {
        &self.engine
    }

    /// 並べて動かす alcedo どうしを見分ける名前。
    pub fn name(&self) -> &str {
        &self.name
    }

    /// 通知領域からの通知。
    pub fn warn(&self, text: &str) {
        if let Some(tray) = &*self.tray.borrow() {
            tray.warn(text);
        }
    }

    /// 検索バーの表示。
    fn show(&self) {
        self.reset();
        self.use_changes();
        self.use_settings();
        self.shown.set(true);
        self.engine.set_shown(true);
        self.refresh_apps();
        // SAFETY: 自分のウィンドウだけを渡す。
        unsafe {
            let _ = ShowWindow(self.window, SW_SHOW);
        }
        self.focus();
        if let Some(tray) = &*self.tray.borrow() {
            tray.add_if_missing();
        }
    }

    /// 別のスレッドでの、アプリの一覧の読み直し。
    pub fn refresh_apps(&self) {
        let (engine, target) = (self.engine.clone(), self.target());
        std::thread::spawn(move || {
            // SAFETY: 自分のスレッドの優先度を変えるだけで、ポインタを渡さない。
            let _ = unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL) };
            shell::initialize();
            if shell::list_apps().is_ok_and(|apps| engine.set_apps(apps)) {
                target.post(WM_CHANGED);
            }
        });
    }

    /// 検索バーを前に出す処理。
    fn focus(&self) {
        // SAFETY: 自分のウィンドウだけを渡す。
        unsafe {
            let _ = SetForegroundWindow(self.window);
            let _ = SetFocus(Some(self.edit));
        }
    }

    /// 設定の、見た目と位置への反映。
    fn use_settings(&self) {
        let settings = self.engine.settings();
        self.refresh_theme();
        // SAFETY: 受け取り先は呼び出しの間有効である。
        let monitor = unsafe {
            let mut cursor = POINT::default();
            let _ = GetCursorPos(&mut cursor);
            let (x, y) = settings.monitor.point((cursor.x, cursor.y));
            MonitorFromPoint(POINT { x, y }, MONITOR_DEFAULTTOPRIMARY)
        };
        self.arrange(monitor, &settings);
    }

    /// モニタの拡大率と作業領域に合わせた、大きさと位置の決定。
    fn arrange(&self, monitor: HMONITOR, settings: &Settings) {
        // SAFETY: 自分のウィンドウと、呼び出しの間有効な受け取り先だけを渡す。
        unsafe {
            let mut info = MONITORINFO {
                cbSize: size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            let _ = GetMonitorInfoW(monitor, &mut info);
            let (mut dpi, mut dpi_y) = (96, 96);
            let _ = GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi, &mut dpi_y);
            self.gap.set(settings.row_gap as i32);
            self.shows_marks.set(settings.show_marks);
            self.use_fonts(dpi, settings);
            let work = info.rcWork;
            let width = self.scale(WIDTH).min(work.right - work.left);
            let x = work.left + (work.right - work.left - width) / 2;
            let (top, rows) = fit(
                work.bottom - work.top,
                self.scale(self.bar_height() + NOTE_HEIGHT),
                self.row_height(),
                settings.visible_rows as i32,
            );
            self.rows.set(rows);
            let _ = SetWindowPos(
                self.window,
                Some(HWND_TOPMOST),
                x,
                work.top + top,
                width,
                self.height(),
                SWP_NOACTIVATE,
            );
            self.layout();
        }
    }

    /// 表示中に画面の構成が変わったときの、大きさと位置の合わせ直し。
    fn screen_changed(&self) {
        if !self.is_visible() {
            return;
        }
        self.close_help();
        self.end_rename();
        // SAFETY: 自分のウィンドウだけを渡す。
        let monitor = unsafe { MonitorFromWindow(self.window, MONITOR_DEFAULTTONEAREST) };
        self.arrange(monitor, &self.engine.settings());
        self.resize();
    }

    /// 設定の変更の、表示中の検索バーへの反映。
    pub fn settings_changed(&self) {
        if self.is_visible() {
            self.end_rename();
            if !self.engine.can_undo() && self.undoable.take().is_some() {
                self.note.replace(None);
            }
            self.use_settings();
            self.redraw_inputs();
            self.resize();
            self.search_again();
        }
    }

    /// 今の配色への切り替え。
    fn refresh_theme(&self) {
        let theme = Theme::of(self.engine.settings().color);
        if theme != self.theme.get() {
            self.theme.set(theme);
            self.use_theme();
            self.redraw_inputs();
            self.redraw();
            if self.help.is_open() {
                self.open_help();
            }
        }
    }

    /// 検索バーを閉じる処理。
    fn hide(&self) {
        self.help.close();
        self.shown.set(false);
        self.engine.set_shown(false);
        // SAFETY: 自分のウィンドウだけを渡す。
        let _ = unsafe { ShowWindow(self.window, SW_HIDE) };
        self.reset();
    }

    /// 入力と結果の消去。
    fn reset(&self) {
        self.end_rename();
        self.stop_waiting();
        self.operated.set(None);
        self.missed.set(false);
        self.keeps.set(false);
        self.engine.forget_undo();
        self.undoable.replace(None);
        self.open_when_ready.set(false);
        if self.pressed.take().is_some() {
            // SAFETY: ポインタを渡さない。
            let _ = unsafe { ReleaseCapture() };
        }
        self.note.replace(None);
        // SAFETY: 自分の子ウィンドウと、定数の文字列だけを渡す。
        let _ = unsafe { SetWindowTextW(self.edit, w!("")) };
        self.number.set(self.number.get() + 1);
        self.fill(Vec::new());
    }

    /// 表示中かの判定。
    fn is_visible(&self) -> bool {
        self.shown.get()
    }

    /// 入力欄の文字列。
    fn text(&self) -> String {
        window_text(self.edit)
    }

    /// 入力が変わった後の、設定した時間を置いた検索。
    ///
    /// 待っている間に入力が変わると、時間を数え直す。
    fn search_later(&self) {
        let delay = self.engine.settings().search_delay;
        if delay == 0 || self.text().trim().is_empty() {
            self.search();
            return;
        }
        self.number.set(self.number.get() + 1);
        self.waits.set(true);
        // SAFETY: 自分のウィンドウだけを渡す。
        unsafe { SetTimer(Some(self.window), SEARCH_TIMER, delay, None) };
    }

    /// 検索を始めるまでの待ちの取り消し。
    fn stop_waiting(&self) {
        if self.waits.take() {
            // SAFETY: 自分のウィンドウだけを渡す。
            let _ = unsafe { KillTimer(Some(self.window), SEARCH_TIMER) };
        }
    }

    /// 今の入力での検索の依頼。
    fn search(&self) {
        self.stop_waiting();
        let number = self.number.get() + 1;
        self.number.set(number);
        let text = self.text();
        if text.trim().is_empty() {
            self.note.replace(None);
            self.fill(Vec::new());
        } else {
            let _ = self.requests.send(Request { number, text });
        }
    }

    /// 索引が変わった後の、選んでいる結果を保った検索のやり直し。
    ///
    /// 検索を始める前なら、待った後の検索が新しい索引を使うため、何もしない。
    fn search_again(&self) {
        if !self.is_visible() || self.waits.get() {
            return;
        }
        if self.is_choosing() {
            self.missed.set(true);
        } else {
            if self.shown_number.get() == self.number.get() {
                self.keeps.set(true);
            }
            self.search();
        }
    }

    /// 選択中の結果をメニューか名前の入力欄で扱っていて、一覧を差し替えられないかの判定。
    fn is_choosing(&self) -> bool {
        self.busy.get() || self.renaming.borrow().is_some()
    }

    /// 一覧を差し替えられない間に見送った検索のやり直し。
    fn search_missed(&self) {
        if !self.is_choosing() && self.missed.take() {
            self.search_again();
        }
    }

    /// 検索の結果の受け取り。
    fn receive(&self, results: Results) {
        if results.number != self.number.get() {
            return;
        }
        if self.is_choosing() {
            self.missed.set(true);
            return;
        }
        if self.undoable.borrow().is_none() {
            self.note.replace(
                results
                    .found
                    .is_empty()
                    .then(|| "見つかりません".to_owned()),
            );
        }
        self.fill(results.found);
        if self.open_when_ready.take() {
            self.open_selected();
        }
    }

    /// 一覧の差し替え。
    fn fill(&self, found: Vec<Found>) {
        self.shown_number.set(self.number.get());
        self.end_rename();
        let keeps = self.keeps.take();
        let row = if keeps {
            kept_row(&self.results.borrow(), self.selected_row(), &found)
        } else {
            0
        };
        let is_same = *self.results.borrow() == found;
        // SAFETY: 自分の子ウィンドウと、呼び出しの間有効な文字列だけを渡す。
        unsafe {
            if !is_same {
                let top = SendMessageW(self.list, LB_GETTOPINDEX, None, None).0 as usize;
                let shown = top..top + self.rows.get() as usize;
                let is_away = self.selected_row().is_some_and(|row| !shown.contains(&row));
                SendMessageW(self.list, WM_SETREDRAW, Some(WPARAM(0)), None);
                SendMessageW(self.list, LB_RESETCONTENT, None, None);
                for item in &found {
                    let text = wide(match item {
                        Found::App(app) => &app.name,
                        Found::File { path, .. } => path,
                    });
                    SendMessageW(
                        self.list,
                        LB_ADDSTRING,
                        None,
                        Some(LPARAM(text.as_ptr() as isize)),
                    );
                }
                self.results.replace(found);
                if keeps {
                    SendMessageW(self.list, LB_SETTOPINDEX, Some(WPARAM(top)), None);
                }
                SendMessageW(self.list, LB_SETCURSEL, Some(WPARAM(row)), None);
                // `LB_SETCURSEL` は選んだ行までスクロールするため、離れた行を見ていたときは戻す。
                if keeps && is_away {
                    SendMessageW(self.list, LB_SETTOPINDEX, Some(WPARAM(top)), None);
                }
                SendMessageW(self.list, WM_SETREDRAW, Some(WPARAM(1)), None);
            } else if self.selected_row() != Some(row) {
                SendMessageW(self.list, LB_SETCURSEL, Some(WPARAM(row)), None);
            }
        }
        self.resize();
    }

    /// 結果の数に合わせた、高さの変更と描き直し。
    fn resize(&self) {
        // SAFETY: 自分のウィンドウと、呼び出しの間有効な受け取り先だけを渡す。
        unsafe {
            let mut place = RECT::default();
            let _ = GetWindowRect(self.window, &mut place);
            let height = self.height();
            if place.bottom - place.top != height {
                let _ = SetWindowPos(
                    self.window,
                    None,
                    0,
                    0,
                    place.right - place.left,
                    height,
                    SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOREDRAW,
                );
            }
        }
        self.layout();
        self.redraw();
    }

    /// 枠と一覧の、その場での描き直し。
    fn redraw(&self) {
        let flags = RDW_INVALIDATE | RDW_UPDATENOW | RDW_NOERASE | RDW_NOCHILDREN;
        // SAFETY: 自分のウィンドウだけを渡す。
        unsafe {
            let _ = RedrawWindow(Some(self.list), None, None, flags | RDW_FRAME);
            let _ = RedrawWindow(Some(self.window), None, None, flags);
        }
    }

    /// 入力欄と改名の欄の、背景からの描き直し。
    fn redraw_inputs(&self) {
        for input in [self.edit, self.rename] {
            // SAFETY: 自分の部品だけを渡す。
            let _ = unsafe { InvalidateRect(Some(input), None, true) };
        }
    }

    /// 今の結果を収める高さ。
    fn height(&self) -> i32 {
        let note = if self.name_problem.get().is_some() || self.note.borrow().is_some() {
            self.scale(NOTE_HEIGHT)
        } else {
            0
        };
        self.scale(self.bar_height()) + self.list_height() + note
    }

    /// 一覧の高さ。
    fn list_height(&self) -> i32 {
        (self.results.borrow().len() as i32).min(self.rows.get()) * self.row_height()
    }

    /// 拡大率 100% での、結果を除いた検索バーの高さ。
    fn bar_height(&self) -> i32 {
        self.fonts.borrow().bar_font.height() * 3 / 2 + 25
    }

    /// 拡大率 100% での、隙間を除いた結果 1 つの高さ。
    fn item_height(&self) -> i32 {
        (self.fonts.borrow().list_font.height() * 42 / 16).max(ICON_SIZE)
    }

    /// 一覧の 1 行の高さ。
    fn row_height(&self) -> i32 {
        self.scale(self.item_height() + self.gap.get())
    }

    /// 入力欄と一覧の配置。
    fn layout(&self) {
        // SAFETY: 自分のウィンドウと、呼び出しの間有効な受け取り先だけを渡す。
        unsafe {
            let mut area = RECT::default();
            let _ = GetClientRect(self.window, &mut area);
            let input = self.input_place(area.right);
            place(
                self.edit,
                input.left,
                input.top,
                input.right - input.left,
                input.bottom - input.top,
            );
            let top = self.scale(self.bar_height());
            place(self.list, 0, top, area.right, self.list_height());
        }
    }

    /// 入力欄の位置。`right` は検索バーの右端とする。
    fn input_place(&self, right: i32) -> RECT {
        let height = self.scale(self.fonts.borrow().bar_font.height()) * 3 / 2;
        let top = (self.scale(self.bar_height()) - height) / 2;
        RECT {
            left: self.scale(TEXT_LEFT),
            top,
            right: self.help_place(right).left - self.scale(HELP_GAP),
            bottom: top + height,
        }
    }

    /// ヘルプのアイコンの位置。`right` は検索バーの右端とする。
    fn help_place(&self, right: i32) -> RECT {
        let size = self.scale(HELP_SIZE);
        let top = (self.scale(self.bar_height()) - size) / 2;
        let right = right - self.scale(HELP_RIGHT);
        RECT {
            left: right - size,
            top,
            right,
            bottom: top + size,
        }
    }

    /// 検索バーの中の範囲の、次の描画での描き直し。
    fn repaint(&self, area: RECT) {
        let flags = RDW_INVALIDATE | RDW_NOERASE | RDW_NOCHILDREN;
        // SAFETY: 自分のウィンドウと、呼び出しの間有効な値だけを渡す。
        let _ = unsafe { RedrawWindow(Some(self.window), Some(&area), None, flags) };
    }

    /// 検索バーの幅。
    fn width(&self) -> i32 {
        let mut area = RECT::default();
        // SAFETY: 自分のウィンドウと、呼び出しの間有効な受け取り先だけを渡す。
        let _ = unsafe { GetClientRect(self.window, &mut area) };
        area.right
    }

    /// 入力に合わせた、検索条件の下線の差し替え。
    fn use_marks(&self) {
        let mut marks = Input::new(&self.text()).marks;
        marks.retain(|mark| mark.kind == MarkKind::Exclude);
        if !marks.is_empty() || !self.marks.borrow().is_empty() {
            self.marks.replace(marks);
            self.repaint_marks();
        }
    }

    /// 入力欄が横に流れた後の、検索条件の下線の描き直し。
    fn follow_text(&self) {
        if !self.marks.borrow().is_empty() {
            let left = self.letter_left(0);
            if self.text_left.replace(left) != left {
                self.repaint_marks();
            }
        }
    }

    /// 検索条件の下線の描き直し。
    fn repaint_marks(&self) {
        let input = self.input_place(self.width());
        self.repaint(RECT {
            top: input.bottom,
            bottom: self.scale(self.bar_height()),
            ..input
        });
    }

    /// 入力欄の `at` 番目の文字の、入力欄の中での左端。
    fn letter_left(&self, at: usize) -> i32 {
        // SAFETY: 自分の子ウィンドウだけを渡す。
        let place = unsafe { SendMessageW(self.edit, EM_POSFROMCHAR, Some(WPARAM(at)), None) };
        point(LPARAM(place.0)).x
    }

    /// ヘルプの表示。
    fn open_help(&self) {
        self.end_rename();
        let dpi = self.fonts.borrow().dpi;
        self.help
            .open(self.window, self.bar_height(), dpi, self.theme.get());
        self.repaint(self.help_place(self.width()));
    }

    /// ヘルプを閉じる処理。閉じたとき `true` を返す。
    fn close_help(&self) -> bool {
        let is_open = self.help.is_open();
        if is_open {
            self.help.close();
            self.repaint(self.help_place(self.width()));
        }
        is_open
    }

    /// ヘルプの開閉。
    fn toggle_help(&self) {
        if !self.close_help() {
            self.open_help();
        }
    }

    /// 検索バーの中の `at` がヘルプのアイコンの上かの判定。
    fn is_help_at(&self, at: POINT) -> bool {
        let place = self.help_place(self.width());
        // SAFETY: 呼び出しの間有効な値だけを渡す。
        unsafe { PtInRect(&place, at) }.as_bool()
    }

    /// マウスがヘルプのアイコンに載ったか離れたかの反映。
    fn hover(&self, is_on_help: bool) {
        if self.is_on_help.replace(is_on_help) != is_on_help {
            self.repaint(self.help_place(self.width()));
        }
    }

    /// 画面の拡大率に合わせた長さ。
    fn scale(&self, length: i32) -> i32 {
        length * self.fonts.borrow().dpi as i32 / 96
    }

    /// 画面の拡大率と設定に合わせた、文字と行の高さの反映。
    fn use_fonts(&self, dpi: u32, settings: &Settings) {
        let Settings {
            bar_font,
            list_font,
            ..
        } = settings;
        let is_same = {
            let fonts = self.fonts.borrow();
            (fonts.dpi, &fonts.bar_font, &fonts.list_font) == (dpi, bar_font, list_font)
        };
        if !is_same {
            self.fonts
                .replace(Fonts::new(dpi, bar_font.clone(), list_font.clone()));
        }
        let fonts = self.fonts.borrow();
        let row = self.row_height();
        // SAFETY: 自分の子ウィンドウと、`self` が持つフォントだけを渡す。
        unsafe {
            SendMessageW(
                self.edit,
                WM_SETFONT,
                Some(WPARAM(fonts.input.0 as usize)),
                None,
            );
            SendMessageW(
                self.rename,
                WM_SETFONT,
                Some(WPARAM(fonts.name.0 as usize)),
                None,
            );
            SendMessageW(
                self.list,
                LB_SETITEMHEIGHT,
                Some(WPARAM(0)),
                Some(LPARAM(row as isize)),
            );
        }
    }

    /// 配色の反映。
    fn use_theme(&self) {
        let theme = self.theme.get();
        // SAFETY: 自分のウィンドウと、呼び出しの間有効な値だけを渡す。
        unsafe {
            let (background, selected) = self.brushes.replace((
                CreateSolidBrush(theme.background),
                CreateSolidBrush(theme.selected),
            ));
            let _ = DeleteObject(background.into());
            let _ = DeleteObject(selected.into());
            let dark = windows::core::BOOL::from(theme.dark);
            let _ = DwmSetWindowAttribute(
                self.window,
                DWMWA_USE_IMMERSIVE_DARK_MODE,
                (&raw const dark).cast(),
                size_of_val(&dark) as u32,
            );
            let style = if theme.dark {
                w!("DarkMode_Explorer")
            } else {
                w!("Explorer")
            };
            let _ = SetWindowTheme(self.list, style, None);
        }
    }

    /// 選択中の行。
    fn selected_row(&self) -> Option<usize> {
        // SAFETY: 自分の子ウィンドウだけを渡す。
        let at = unsafe { SendMessageW(self.list, LB_GETCURSEL, None, None) }.0;
        usize::try_from(at).ok()
    }

    /// 一覧の一番上に見えている行。
    fn top_row(&self) -> isize {
        // SAFETY: 自分の子ウィンドウだけを渡す。
        unsafe { SendMessageW(self.list, LB_GETTOPINDEX, None, None) }.0
    }

    /// 選択中の行が見える位置までのスクロール。
    fn scroll_to_selection(&self) {
        if let Some(row) = self.selected_row() {
            // SAFETY: 自分の子ウィンドウだけを渡す。
            unsafe { SendMessageW(self.list, LB_SETCURSEL, Some(WPARAM(row)), None) };
        }
    }

    /// 選択中の結果。
    fn selected(&self) -> Option<Found> {
        self.results.borrow().get(self.selected_row()?).cloned()
    }

    /// 選択中のファイルかフォルダーのパス。
    fn selected_path(&self) -> Option<String> {
        match self.selected()? {
            Found::File { path, .. } => Some(path),
            Found::App(_) => None,
        }
    }

    /// 選択の移動。
    fn move_selection(&self, by: i32) {
        let count = self.results.borrow().len() as i32;
        if count == 0 {
            return;
        }
        // SAFETY: 自分の子ウィンドウだけを渡す。
        unsafe {
            let now = SendMessageW(self.list, LB_GETCURSEL, None, None).0 as i32;
            let next = (now + by).clamp(0, count - 1);
            SendMessageW(self.list, LB_SETCURSEL, Some(WPARAM(next as usize)), None);
        }
    }

    /// 選択中のものを開く処理。
    ///
    /// 今の入力の結果がまだなら、届いてから開く。検索を始める前なら、待たずに始める。
    /// 索引が変わった後の検索のやり直しは待たずに、表示中の選択をそのまま開く。
    fn open_selected(&self) {
        if self.shown_number.get() != self.number.get() && !self.keeps.get() {
            self.open_when_ready.set(true);
            if self.waits.get() {
                self.search();
            }
            return;
        }
        if let Some(found) = self.selected() {
            self.open(found);
        }
    }

    /// 一覧の `at` にある行の選択。行があったとき `true` を返す。
    ///
    /// 別の行を選んだときは、名前の入力をやめる。
    fn select_at(&self, at: LPARAM) -> bool {
        // SAFETY: 自分の子ウィンドウだけを渡す。
        unsafe {
            let row = SendMessageW(self.list, LB_ITEMFROMPOINT, None, Some(at)).0;
            let is_row = row >> 16 == 0;
            if is_row {
                let row = low(row) as usize;
                if self.selected_row() != Some(row) {
                    self.end_rename();
                }
                SendMessageW(self.list, LB_SETCURSEL, Some(WPARAM(row)), None);
            }
            is_row
        }
    }

    /// 結果を開く処理。
    fn open(&self, found: Found) {
        let engine = self.engine.clone();
        self.operated.set(Some(Instant::now()));
        self.run(true, move || {
            if !shell::open(&found).map_err(|e| format!("「{}」を開けません：{e}", found.name()))?
            {
                return Ok(());
            }
            engine
                .opened(&found)
                .map_err(|e| format!("履歴を保存できません：{e}"))
        });
    }

    /// 選択中のファイルの、フォルダーの中での表示。
    fn reveal_selected(&self) {
        if let Some(path) = self.selected_path() {
            self.operated.set(Some(Instant::now()));
            self.run(false, move || {
                shell::reveal(&path).map_err(|e| format!("「{path}」を表示できません：{e}"))
            });
        }
    }

    /// 選択中のファイルの、ごみ箱への移動。
    fn delete_selected(&self) {
        let Some(path) = self.selected_path() else {
            return;
        };
        let (engine, target) = (self.engine.clone(), self.target());
        self.operated.set(Some(Instant::now()));
        self.run(false, move || {
            let deleted = shell::delete(target.window(), &path);
            target.post(WM_DELETED);
            if deleted.map_err(|e| format!("「{path}」を削除できません：{e}"))? {
                engine.change(&Change::Removed(path), Instant::now());
                target.post(WM_CHANGED);
            }
            Ok(())
        });
    }

    /// 選択中の行の上での、名前の入力の開始。
    fn start_rename(&self) {
        let Some(path) = self.selected_path() else {
            return;
        };
        self.close_help();
        if self.name_problem.take().is_some() {
            self.resize();
        }
        let name = path.rsplit('\\').next().unwrap_or(&path);
        let stem = match self.selected() {
            Some(Found::File { folder: false, .. }) => name.rsplit_once('.').map(|(stem, _)| stem),
            _ => None,
        };
        let stem = stem.filter(|stem| !stem.is_empty()).unwrap_or(name);
        self.scroll_to_selection();
        let row = self.row_place(self.selected_row().unwrap_or(0));
        // SAFETY: 自分の子ウィンドウと、呼び出しの間有効な文字列だけを渡す。
        unsafe {
            let mut area = RECT::default();
            let _ = GetClientRect(self.list, &mut area);
            let height = self.scale(self.fonts.borrow().list_font.height()) * 3 / 2 + self.scale(4);
            let left = self.scale(TEXT_LEFT) - self.scale(4);
            let top = self.scale(self.bar_height()) + (row.top + row.bottom - height) / 2;
            let width = area.right - left - self.scale(MARGIN);
            place(self.rename, left, top, width, height);
            let _ = SetWindowTextW(self.rename, PCWSTR(wide(name).as_ptr()));
            let end = stem.encode_utf16().count() as isize;
            SendMessageW(self.rename, EM_SETSEL, Some(WPARAM(0)), Some(LPARAM(end)));
            let _ = ShowWindow(self.rename, SW_SHOW);
            let _ = SetFocus(Some(self.rename));
        }
        self.renaming.replace(Some(path));
    }

    /// 名前の入力の終了。
    fn end_rename(&self) {
        if self.renaming.take().is_some() {
            // SAFETY: 自分のウィンドウだけを渡す。
            unsafe {
                let _ = ShowWindow(self.rename, SW_HIDE);
                if self.active.get() {
                    let _ = SetFocus(Some(self.edit));
                }
            }
            if self.name_problem.take().is_some() {
                self.resize();
            }
            self.search_missed();
        }
    }

    /// 入力した名前への変更。
    fn finish_rename(&self) {
        let Some(from) = self.renaming.borrow().clone() else {
            return;
        };
        let to = match renamed(&from, &window_text(self.rename)) {
            Ok(to) => to,
            Err(problem) => {
                self.name_problem.set(Some(problem));
                return self.resize();
            }
        };
        self.end_rename();
        if to == from {
            return;
        }
        let (engine, target) = (self.engine.clone(), self.target());
        self.run(false, move || {
            shell::rename(&from, &to)
                .map_err(|e| format!("「{from}」の名前を変更できません：{e}"))?;
            engine.change(&Change::Renamed { from, to }, Instant::now());
            target.post(WM_CHANGED);
            Ok(())
        });
    }

    /// 結果への操作の、裏での処理。
    ///
    /// `opens` は開く操作かどうかで、検索バーを閉じるかは設定に従う。
    fn run(
        &self,
        opens: bool,
        work: impl FnOnce() -> std::result::Result<(), String> + Send + 'static,
    ) {
        self.start(work);
        self.finish(opens);
    }

    /// 別のスレッドでの処理の開始。
    fn start(&self, work: impl FnOnce() -> std::result::Result<(), String> + Send + 'static) {
        // SAFETY: 前面に出る権利をほかのアプリへ譲るだけで、ポインタを渡さない。
        let _ = unsafe { AllowSetForegroundWindow(ASFW_ANY) };
        let target = self.target();
        std::thread::spawn(move || {
            shell::initialize();
            if let Err(text) = work() {
                target.send(WM_WARN, text);
            }
        });
    }

    /// 結果を操作した後の処理。設定に従って閉じたとき `true` を返す。
    fn finish(&self, opens: bool) -> bool {
        let closes = self.engine.settings().close_after.closes(opens);
        if closes {
            self.hide();
        }
        closes
    }

    /// 文字列のコピー。
    fn copy(&self, text: &str) {
        match shell::copy(self.window, text) {
            Ok(()) => {
                if !self.finish(false) {
                    self.set_note(format!("コピーしました：{text}"));
                }
            }
            Err(e) => self.set_note(format!("コピーできません：{e}")),
        }
    }

    /// 選択中のもののフルパスのコピー。
    fn copy_selected(&self) {
        if let Some(path) = self.selected_path() {
            self.copy(&path);
        }
    }

    /// 一覧の下に出す文の変更。
    fn set_note(&self, text: String) {
        self.name_problem.set(None);
        self.note.replace(Some(text));
        self.resize();
    }

    /// 選択中の結果への操作のメニュー。
    ///
    /// `at` は表示する位置（画面の座標）で、`None` のとき選択中の行の下とする。
    fn open_menu(&self, at: Option<POINT>) {
        let Some(found) = self.selected() else { return };
        let Ok(system) = SystemMenu::new(self.window, &found) else {
            return;
        };
        let system = Rc::new(system);
        let choices = self.engine.exclusions(&found);
        let at = at.unwrap_or_else(|| {
            self.scroll_to_selection();
            self.below_selection()
        });
        self.system.replace(Some(system.clone()));
        self.busy.set(true);
        let is_app = matches!(found, Found::App(_));
        let action = menu::choose(self.window, at, is_app, &choices, &system);
        self.system.replace(None);
        match action {
            Some(Action::Open) => self.open(found.clone()),
            Some(Action::Reveal) => self.reveal_selected(),
            Some(Action::CopyPath) => self.copy_selected(),
            Some(Action::CopyName) => self.copy(found.name()),
            Some(Action::Rename) => self.start_rename(),
            Some(Action::Delete) => self.delete_selected(),
            Some(Action::Exclude(at)) => {
                if let Some((choice, count)) = choices.get(at) {
                    self.exclude(choice, *count);
                }
            }
            Some(Action::System(id)) => {
                self.operated.set(Some(Instant::now()));
                if let Err(e) = system.invoke(id, at) {
                    self.operated.set(None);
                    if e.code() != ERROR_CANCELLED.to_hresult() {
                        self.warn(&format!("「{}」を操作できません：{e}", found.name()));
                    }
                }
                self.finish(false);
            }
            None => {}
        }
        self.busy.set(false);
        if action.is_none() && self.close_if_left() {
            return;
        }
        self.search_missed();
    }

    /// 前面を離れていた場合の、設定に従った終了。閉じたとき `true` を返す。
    fn close_if_left(&self) -> bool {
        let stays = self.active.get()
            || self.busy.get()
            || !self.is_visible()
            || !self.engine.settings().close_on_blur
            || is_fronting(self.operated.take(), Instant::now());
        if !stays {
            self.hide();
        }
        !stays
    }

    /// 除外の追加。
    fn exclude(&self, choice: &Exclusion, count: usize) {
        match self.engine.exclude(choice) {
            Ok(()) => {
                self.undoable.replace(Some(choice.clone()));
                settings::exclusion_added(choice);
                self.set_note(format!(
                    "{count} 件を除外しました。Ctrl + Z で取り消せます。"
                ));
                self.search();
            }
            Err(e) => self.set_note(format!("除外を保存できません：{e}")),
        }
    }

    /// 一覧の中での、行の位置。
    fn row_place(&self, row: usize) -> RECT {
        let mut place = RECT::default();
        // SAFETY: 自分の子ウィンドウと、呼び出しの間有効な受け取り先だけを渡す。
        unsafe {
            SendMessageW(
                self.list,
                LB_GETITEMRECT,
                Some(WPARAM(row)),
                Some(LPARAM((&raw mut place) as isize)),
            )
        };
        place
    }

    /// 選択中の行の下の位置（画面の座標）。
    fn below_selection(&self) -> POINT {
        let mut at = POINT {
            x: self.scale(TEXT_LEFT),
            y: self.row_place(self.selected_row().unwrap_or(0)).bottom,
        };
        // SAFETY: 自分の子ウィンドウと、呼び出しの間有効な受け取り先だけを渡す。
        let _ = unsafe { ClientToScreen(self.list, &mut at) };
        at
    }

    /// ほかのアプリでの改名と削除の受け取り。
    ///
    /// 閉じている間は CPU を使わないように、`MOST_CHANGES` 件までは、次に開くまで反映を待つ。
    fn notice(&self, change: Change) {
        if !self.engine.concerns(&change) {
            return;
        }
        self.changes.borrow_mut().push((change, Instant::now()));
        if self.is_visible() || self.changes.borrow().len() > MOST_CHANGES {
            self.use_changes();
        }
    }

    /// 受け取った改名と削除の、索引への反映。
    fn use_changes(&self) {
        if self.applying.get() {
            return;
        }
        let changes = self.changes.take();
        if changes.is_empty() {
            return;
        }
        if changes.len() > MOST_CHANGES {
            self.engine.update_soon();
            return;
        }
        let (engine, target) = (self.engine.clone(), self.target());
        self.applying.set(true);
        std::thread::spawn(move || {
            for (change, at) in &changes {
                engine.change(change, *at);
            }
            target.post(WM_APPLIED);
        });
    }

    /// 直前の除外の取り消し。
    fn undo(&self) {
        let Some(exclusion) = self.undoable.take() else {
            return;
        };
        match self.engine.undo_exclusion() {
            Ok(missed) => {
                if let Some(missed) = missed {
                    settings::exclusion_removed(&exclusion);
                    self.changes.borrow_mut().splice(..0, missed);
                    self.use_changes();
                }
                self.note.replace(None);
                self.search();
            }
            Err(e) => {
                self.undoable.replace(Some(exclusion));
                self.set_note(format!("除外を取り消せません：{e}"));
            }
        }
    }

    /// 入力欄で押されたキーの処理。処理したとき `true` を返す。
    fn key(&self, message: u32, key: u16) -> bool {
        let key = VIRTUAL_KEY(key);
        let control = is_down(VK_CONTROL);
        if message == WM_SYSKEYDOWN {
            match key {
                VK_C => self.copy_selected(),
                VK_X => self.open_menu(None),
                VK_DELETE => self.delete_selected(),
                _ => return false,
            }
            return true;
        }
        match key {
            VK_ESCAPE => {
                if !self.close_help() {
                    self.hide();
                }
            }
            VK_F1 => self.toggle_help(),
            VK_RETURN if control => self.reveal_selected(),
            VK_RETURN => self.open_selected(),
            VK_UP => self.move_selection(-1),
            VK_DOWN => self.move_selection(1),
            VK_PRIOR => self.move_selection(-self.rows.get()),
            VK_NEXT => self.move_selection(self.rows.get()),
            VK_F2 => self.start_rename(),
            VK_Z if control && self.undoable.borrow().is_some() => self.undo(),
            _ => return false,
        }
        true
    }

    /// 通知領域のアイコンのメニュー。
    fn tray_menu(&'static self) {
        let latest = self.latest.get().map(String::as_str);
        // SAFETY: 作ったメニューはここで破棄し、ほかは自分のウィンドウと定数だけを渡す。
        let chosen = unsafe {
            let Ok(menu) = CreatePopupMenu() else { return };
            let version = wide(&format!("{}(&V)", release::title(latest)));
            let _ = AppendMenuW(menu, MF_STRING, MENU_VERSION, PCWSTR(version.as_ptr()));
            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, None);
            let _ = AppendMenuW(menu, MF_STRING, MENU_SETTINGS, w!("設定(&S)"));
            let _ = AppendMenuW(menu, MF_STRING, MENU_QUIT, w!("alcedo を終了(&Q)"));
            let mut at = POINT::default();
            let _ = GetCursorPos(&mut at);
            let _ = SetForegroundWindow(self.window);
            let chosen = TrackPopupMenu(
                menu,
                TPM_RETURNCMD | TPM_NONOTIFY,
                at.x,
                at.y,
                None,
                self.window,
                None,
            )
            .0;
            let _ = DestroyMenu(menu);
            chosen
        };
        match chosen as usize {
            MENU_SETTINGS => settings::open(self),
            MENU_QUIT => self.quit(),
            MENU_VERSION => {
                let page = release::page(latest);
                self.start(move || {
                    shell::open_page(page).map_err(|e| format!("「{page}」を開けません：{e}"))
                })
            }
            _ => {}
        }
    }

    /// 索引を保存しての終了。
    fn quit(&self) {
        let _ = self.engine.save();
        self.tray.replace(None);
        // SAFETY: 自分のスレッドの繰り返しを終わらせるだけである。
        unsafe { PostQuitMessage(0) };
    }

    /// 検索バーの枠の中の描画。
    fn paint(&self) {
        // SAFETY: 描画の開始と終了の間だけ、受け取った描画先を使う。
        unsafe {
            let mut paint = PAINTSTRUCT::default();
            let screen = BeginPaint(self.window, &mut paint);
            let mut area = RECT::default();
            let _ = GetClientRect(self.window, &mut area);
            buffered(screen, &area, |canvas| self.paint_frame(canvas, area));
            let _ = EndPaint(self.window, &paint);
        }
    }

    /// 枠の中身の描画。
    fn paint_frame(&self, canvas: HDC, area: RECT) {
        let theme = self.theme.get();
        let fonts = self.fonts.borrow();
        // SAFETY: 渡された描画先に、枠の範囲だけを描く。
        unsafe {
            FillRect(canvas, &area, self.brushes.get().0);
            SetBkMode(canvas, TRANSPARENT);
            let bar = RECT {
                left: self.scale(MARGIN),
                bottom: self.scale(self.bar_height()),
                ..area
            };
            draw(canvas, "\u{E721}", bar, fonts.glyph, theme.muted, DT_LEFT);
            if area.bottom > bar.bottom {
                let line = RECT {
                    top: bar.bottom - 1,
                    bottom: bar.bottom,
                    ..area
                };
                fill(canvas, &line, theme.line);
            }
            self.paint_help_icon(canvas, self.help_place(area.right));
            self.paint_marks(canvas, self.input_place(area.right));
            let note = self.note.borrow();
            if let Some(note) = self.name_problem.get().or(note.as_deref()) {
                let top = bar.bottom + self.list_height();
                let place = RECT {
                    left: self.scale(TEXT_LEFT),
                    top,
                    right: area.right,
                    bottom: area.bottom,
                };
                draw(canvas, note, place, fonts.path, theme.muted, DT_LEFT);
            }
        }
    }

    /// ヘルプのアイコンの描画。
    fn paint_help_icon(&self, canvas: HDC, place: RECT) {
        // SAFETY: 渡された描画先に、アイコンの範囲だけを描き、選択したものは元に戻す。
        unsafe {
            if self.is_on_help.get() || self.help.is_open() {
                let pen = SelectObject(canvas, GetStockObject(NULL_PEN));
                let brush = SelectObject(canvas, self.brushes.get().1.into());
                let round = self.scale(8);
                // 枠線のない図形は、右と下が 1 画素ずつ狭くなる。
                let (right, bottom) = (place.right + 1, place.bottom + 1);
                let _ = RoundRect(canvas, place.left, place.top, right, bottom, round, round);
                SelectObject(canvas, brush);
                SelectObject(canvas, pen);
            }
            let glyph = self.fonts.borrow().glyph;
            let color = self.theme.get().muted;
            draw(canvas, "\u{E9CE}", place, glyph, color, DT_CENTER);
        }
    }

    /// 検索条件の下線と、種類を示す小さな文字の描画。`input` は入力欄の位置とする。
    fn paint_marks(&self, canvas: HDC, input: RECT) {
        let marks = self.marks.borrow();
        if marks.is_empty() {
            return;
        }
        let units: Vec<u16> = self.text().encode_utf16().collect();
        let fonts = self.fonts.borrow();
        let color = self.theme.get().exclude;
        let line = input.bottom + self.scale(MARK_LINE);
        self.text_left.set(self.letter_left(0));
        // SAFETY: 渡された描画先に、入力欄の左右の端の間だけを描き、切り取りは元に戻す。
        unsafe {
            let saved = SaveDC(canvas);
            IntersectClipRect(
                canvas,
                input.left,
                input.bottom,
                input.right,
                self.scale(self.bar_height()),
            );
            for Mark { range, .. } in &*marks {
                let right = if range.end < units.len() {
                    self.letter_left(range.end)
                } else {
                    let last = last_letter(&units);
                    let width = text_width(canvas, &units[last..], fonts.input);
                    self.letter_left(last) + width
                };
                let underline = RECT {
                    left: input.left + self.letter_left(range.start),
                    top: input.bottom,
                    right: input.left + right,
                    bottom: line,
                };
                dashes(canvas, underline, fonts.dpi, color);
                if self.shows_marks.get() {
                    let label = RECT {
                        top: line,
                        bottom: line + self.scale(MARK_FONT),
                        ..underline
                    };
                    draw(canvas, "除く", label, fonts.mark, color, DT_NOCLIP);
                }
            }
            let _ = RestoreDC(canvas, saved);
        }
    }

    /// 一覧の描画。
    fn paint_list(&self) {
        // SAFETY: 描画の開始と終了の間だけ、受け取った描画先を使う。
        unsafe {
            let mut paint = PAINTSTRUCT::default();
            let screen = BeginPaint(self.list, &mut paint);
            let mut area = RECT::default();
            let _ = GetClientRect(self.list, &mut area);
            let first = SendMessageW(self.list, LB_GETTOPINDEX, None, None).0 as usize;
            let height = self.row_height();
            let selected = self.selected_row();
            buffered(screen, &area, |canvas| {
                FillRect(canvas, &area, self.brushes.get().0);
                let rows = (area.bottom + height - 1) / height;
                for at in 0..rows {
                    let row = first + at as usize;
                    let place = RECT {
                        top: at * height,
                        bottom: (at + 1) * height,
                        ..area
                    };
                    self.paint_row(canvas, place, row, selected == Some(row));
                }
            });
            let _ = EndPaint(self.list, &paint);
        }
    }

    /// 一覧の 1 行の描画。
    fn paint_row(&self, canvas: HDC, place: RECT, row: usize, is_selected: bool) {
        let results = self.results.borrow();
        let Some(found) = results.get(row) else {
            return;
        };
        let theme = self.theme.get();
        let fonts = self.fonts.borrow();
        let (background, selected) = self.brushes.get();
        let (detail, key) = match found {
            Found::App(app) => ("アプリ", IconKey::App(app.id.clone())),
            Found::File { path, folder } => (
                path.rsplit_once('\\').map_or("", |(parent, _)| parent),
                if *folder {
                    IconKey::Folder
                } else {
                    IconKey::Extension(extension(found.name()).unwrap_or_default().to_lowercase())
                },
            ),
        };
        let middle = (place.top + place.bottom) / 2;
        let text = RECT {
            left: self.scale(TEXT_LEFT),
            right: place.right - self.scale(MARGIN),
            ..place
        };
        // SAFETY: 渡された描画先に、この行の範囲だけを描く。
        unsafe {
            FillRect(
                canvas,
                &place,
                if is_selected { selected } else { background },
            );
            SetBkMode(canvas, TRANSPARENT);
            if let Some(icon) = self.icons.get(key) {
                let size = self.scale(ICON_SIZE);
                let _ = DrawIconEx(
                    canvas,
                    self.scale(MARGIN),
                    middle - size / 2,
                    icon,
                    size,
                    size,
                    0,
                    None,
                    DI_NORMAL,
                );
            }
            let half = self.scale(self.item_height()) / 2;
            let border = self.scale(5) / 2;
            let name = RECT {
                top: middle - half,
                bottom: middle + border,
                ..text
            };
            draw(
                canvas,
                found.name(),
                name,
                fonts.name,
                theme.text,
                DT_END_ELLIPSIS,
            );
            let path = RECT {
                top: middle + border,
                bottom: middle + half,
                ..text
            };
            draw(
                canvas,
                detail,
                path,
                fonts.path,
                theme.muted,
                DT_PATH_ELLIPSIS,
            );
        }
    }
}

impl Fonts {
    /// 設定と拡大率に合わせた作成。
    fn new(dpi: u32, bar_font: Font, list_font: Font) -> Self {
        let size = |height: i32| height * dpi as i32 / 96;
        let (bar, list) = (available(&bar_font.face), available(&list_font.face));
        let name = list_font.height();
        Fonts {
            dpi,
            input: font(bar, size(bar_font.height()), FW_NORMAL),
            name: font(list, size(name), FW_NORMAL),
            path: font(list, size(name * 13 / 16), FW_NORMAL),
            glyph: font("Segoe Fluent Icons", size(GLYPH_FONT), FW_NORMAL),
            mark: font("Yu Gothic UI", size(MARK_FONT), FW_BOLD),
            bar_font,
            list_font,
        }
    }
}

impl Drop for Fonts {
    fn drop(&mut self) {
        for font in [self.input, self.name, self.path, self.glyph, self.mark] {
            // SAFETY: 自分で作ったフォントを、ここで 1 回だけ破棄する。
            let _ = unsafe { DeleteObject(font.into()) };
        }
    }
}

/// 検索バーの上端の位置と、一度に見せる件数。
///
/// 画面の下にはみ出すときは上へずらし、それでも収まらなければ件数を減らす。
fn fit(screen: i32, fixed: i32, row: i32, rows: i32) -> (i32, i32) {
    let bottom_margin = screen - fixed - row * rows;
    if bottom_margin < 0 {
        return (0, ((screen - fixed) / row).max(1));
    }
    ((screen * 3 / 10).min(bottom_margin), rows)
}

/// 名前を変えた後のパス。名前に使えない文字列の場合は、その理由を返す。
fn renamed(path: &str, name: &str) -> std::result::Result<String, &'static str> {
    let (parent, current) = path.rsplit_once('\\').unwrap_or(("", path));
    if name == current {
        return Ok(path.to_owned());
    }
    let name = name.trim_start_matches(' ').trim_end_matches([' ', '.']);
    if name.is_empty() {
        return Err("名前を入力してください。");
    }
    if name.contains(['\\', '/', ':', '*', '?', '"', '<', '>', '|']) {
        return Err("名前に \\ / : * ? \" < > | は使えません。");
    }
    if name.contains(|c: char| c < ' ') {
        return Err("名前に制御文字は使えません。");
    }
    if name.encode_utf16().count() > 255 {
        return Err("名前は 255 文字までにしてください。");
    }
    if name.eq_ignore_ascii_case("nul") {
        return Err("「NUL」という名前は使えません。");
    }
    Ok(format!("{parent}\\{name}"))
}

/// 部品の、描き直しを伴わない配置。
fn place(control: HWND, left: i32, top: i32, width: i32, height: i32) {
    let flags = SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOREDRAW;
    // SAFETY: 自分のウィンドウだけを渡す。
    let _ = unsafe { SetWindowPos(control, None, left, top, width, height, flags) };
}

/// 検索を行うスレッドの開始。
///
/// 依頼がたまったときは、最後の 1 件だけを処理する。
fn start_searching(engine: Arc<Engine>, target: Target) -> Sender<Request> {
    let (sender, requests) = channel::<Request>();
    std::thread::spawn(move || {
        while let Ok(first) = requests.recv() {
            let request = requests.try_iter().last().unwrap_or(first);
            let found = engine.search(&request.text, LIMIT);
            target.send(
                WM_RESULTS,
                Results {
                    number: request.number,
                    found,
                },
            );
        }
    });
    sender
}

/// 一覧を差し替えた後に選ぶ行。
///
/// 選んでいた結果が新しい一覧にあればその行、なければ同じ番号の行とする。
fn kept_row(before: &[Found], row: Option<usize>, after: &[Found]) -> usize {
    let chosen = row.and_then(|row| before.get(row));
    chosen
        .and_then(|chosen| after.iter().position(|found| found == chosen))
        .or(row)
        .unwrap_or(0)
        .min(after.len().saturating_sub(1))
}

/// `operated` にした操作が、ほかのウィンドウを前に出したとみなせるかの判定。
fn is_fronting(operated: Option<Instant>, now: Instant) -> bool {
    operated.is_some_and(|at| now.duration_since(at) <= FRONTING_LIMIT)
}

/// キーが押されているかの判定。
fn is_down(key: VIRTUAL_KEY) -> bool {
    // SAFETY: ポインタを渡さない。
    unsafe { GetKeyState(key.0 as i32) < 0 }
}

/// 押し続けたキーによる、開く操作、フォルダーの中での表示、削除、閉じる操作、ヘルプの開閉の繰り返しかの判定。
///
/// 1 件目の後に選ばれた別の結果や、ヘルプの下の検索バーまで操作しないように、繰り返しの分は実行しない。
fn is_held_action(message: u32, key: u16, lparam: isize) -> bool {
    let is_action = matches!(
        (message, VIRTUAL_KEY(key)),
        (WM_SYSKEYDOWN, VK_DELETE) | (WM_KEYDOWN, VK_RETURN | VK_ESCAPE | VK_F1)
    );
    is_action && lparam & REPEATED != 0
}

/// 最後の文字が始まる位置。2 つ分の単位で表す文字は、1 文字として数える。
fn last_letter(units: &[u16]) -> usize {
    let is_second = |unit: &u16| (0xDC00..0xE000).contains(unit);
    let size = if units.last().is_some_and(is_second) {
        2
    } else {
        1
    };
    units.len().saturating_sub(size)
}

/// 下位 16 ビットの値。
fn low(value: isize) -> u32 {
    value as u32 & 0xFFFF
}

/// 座標を表す値の取り出し。
fn point(lparam: LPARAM) -> POINT {
    POINT {
        x: lparam.0 as i16 as i32,
        y: (lparam.0 >> 16) as i16 as i32,
    }
}

/// 検索バーのメッセージの処理。
unsafe extern "system" fn window_proc(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    // SAFETY: 値は `Bar::create` が置いた、終了まで有効な参照か 0 である。
    let bar: Option<&'static Bar> =
        unsafe { (GetWindowLongPtrW(window, GWLP_USERDATA) as *const Bar).as_ref() };
    let Some(bar) = bar else {
        // SAFETY: 受け取った引数をそのまま渡す。
        return unsafe { DefWindowProcW(window, message, wparam, lparam) };
    };
    let system = bar.system.borrow().clone();
    if let Some(result) = system.and_then(|menu| menu.handle(message, wparam, lparam)) {
        return result;
    }
    match message {
        WM_HOTKEY if bar.is_visible() && bar.active.get() => bar.hide(),
        WM_HOTKEY | WM_OPEN => {
            if !bar.is_visible() {
                bar.show();
            } else {
                bar.focus();
            }
        }
        WM_ACTIVATE if low(wparam.0 as isize) == WA_INACTIVE => {
            bar.active.set(false);
            bar.close_help();
            bar.close_if_left();
        }
        WM_ACTIVATE => {
            bar.active.set(true);
            bar.operated.set(None);
            // SAFETY: 自分の子ウィンドウだけを渡す。
            let _ = unsafe { SetFocus(Some(bar.edit)) };
        }
        WM_COMMAND
            if low(wparam.0 as isize) == EDIT_ID as u32 && wparam.0 as u32 >> 16 == EN_CHANGE =>
        {
            bar.use_marks();
            bar.close_help();
            if bar.is_visible() {
                bar.undoable.replace(None);
                bar.keeps.set(false);
                bar.open_when_ready.set(false);
                bar.search_later();
            }
        }
        WM_TIMER if wparam.0 == SEARCH_TIMER => {
            if bar.waits.get() {
                bar.search();
            }
        }
        // SAFETY: `start_searching` が同じ型の値を送っている。
        WM_RESULTS => bar.receive(unsafe { take::<Results>(lparam) }),
        WM_ICON => {
            // SAFETY: `Icons` が同じ型の値を送っている。
            bar.icons.store(unsafe { take::<Loaded>(lparam) });
            // SAFETY: 自分の子ウィンドウだけを渡す。
            let _ = unsafe { InvalidateRect(Some(bar.list), None, false) };
        }
        WM_WARN => {
            bar.operated.set(None);
            // SAFETY: `Bar::start` が同じ型の値を送っている。
            bar.warn(&unsafe { take::<String>(lparam) });
        }
        WM_UPDATED => {
            settings::refresh();
            if bar.is_visible() && !bar.waits.get() && bar.results.borrow().is_empty() {
                bar.search();
            }
        }
        WM_CHANGED => {
            settings::refresh();
            bar.search_again();
        }
        WM_APPLIED => {
            bar.applying.set(false);
            settings::refresh();
            bar.search_again();
            if bar.is_visible() {
                bar.use_changes();
            }
        }
        WM_DELETED => bar.operated.set(None),
        WM_NOTICE => {
            // SAFETY: `Notices` に渡したメッセージの引数を、そのまま渡す。
            if let Some(change) = unsafe { notices::read(wparam, lparam) } {
                bar.notice(change);
            }
        }
        WM_MOUSEMOVE => {
            bar.hover(bar.is_help_at(point(lparam)));
            let mut track = TRACKMOUSEEVENT {
                cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                dwFlags: TME_LEAVE,
                hwndTrack: window,
                ..Default::default()
            };
            // SAFETY: 自分のウィンドウを指す、呼び出しの間有効な値だけを渡す。
            let _ = unsafe { TrackMouseEvent(&mut track) };
        }
        WM_MOUSELEAVE => bar.hover(false),
        WM_LBUTTONDOWN if bar.is_help_at(point(lparam)) => bar.toggle_help(),
        WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN => {
            bar.close_help();
        }
        WM_DPICHANGED | WM_DISPLAYCHANGE => {
            bar.screen_changed();
            return LRESULT(0);
        }
        WM_SETTINGCHANGE => bar.refresh_theme(),
        WM_TRAY => match low(lparam.0) {
            NIN_SELECT | NIN_KEYSELECT => settings::open(bar),
            WM_CONTEXTMENU => bar.tray_menu(),
            _ => {}
        },
        WM_QUIT_APP => bar.quit(),
        WM_CLOSE => bar.hide(),
        WM_ENDSESSION if wparam.0 != 0 => {
            let _ = bar.engine.save();
        }
        WM_PAINT => bar.paint(),
        WM_ERASEBKGND => return LRESULT(1),
        WM_SYSCOMMAND if wparam.0 as u32 & 0xFFF0 == SC_KEYMENU => {}
        WM_DRAWITEM => {
            // SAFETY: Windows は、このメッセージで有効な構造体と描画先を渡す。
            unsafe {
                let row = &*(lparam.0 as *const DRAWITEMSTRUCT);
                let is_selected = row.itemState.0 & ODS_SELECTED.0 != 0;
                buffered(row.hDC, &row.rcItem, |canvas| {
                    bar.paint_row(canvas, row.rcItem, row.itemID as usize, is_selected);
                });
            }
            return LRESULT(1);
        }
        WM_CTLCOLOREDIT | WM_CTLCOLORLISTBOX => {
            let theme = bar.theme.get();
            let canvas = HDC(wparam.0 as _);
            // SAFETY: Windows は、このメッセージで有効な描画先を渡す。
            unsafe {
                SetTextColor(canvas, theme.text);
                SetBkColor(canvas, theme.background);
            }
            return LRESULT(bar.brushes.get().0.0 as isize);
        }
        _ if tray::is_recreated(message) => {
            if let Some(tray) = &*bar.tray.borrow() {
                tray.add();
            }
        }
        // SAFETY: 受け取った引数をそのまま渡す。
        _ => return unsafe { DefWindowProcW(window, message, wparam, lparam) },
    }
    LRESULT(0)
}

/// 入力欄のメッセージの処理。
unsafe extern "system" fn edit_proc(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    _: usize,
    bar: usize,
) -> LRESULT {
    // SAFETY: 値は `Bar::create` が渡した、終了まで有効な参照である。
    let bar = unsafe { &*(bar as *const Bar) };
    const ENTER: usize = 0x0D;
    const ESCAPE: usize = 0x1B;
    const CONTROL_ENTER: usize = 0x0A;
    const UNDO: usize = 0x1A;
    match message {
        WM_KEYDOWN | WM_SYSKEYDOWN => {
            if lparam.0 & REPEATED == 0 {
                bar.operated.set(None);
            }
            let key = wparam.0 as u16;
            let keeps_undo = lparam.0 & REPEATED != 0 && key == VK_Z.0 && bar.key_handled.get();
            let handled =
                is_held_action(message, key, lparam.0) || keeps_undo || bar.key(message, key);
            bar.key_handled.set(handled);
            if handled {
                return LRESULT(0);
            }
            // SAFETY: 受け取った引数をそのまま渡す。
            let result = unsafe { DefSubclassProc(window, message, wparam, lparam) };
            bar.follow_text();
            result
        }
        WM_CONTEXTMENU if lparam.0 == -1 => {
            bar.open_menu(None);
            LRESULT(0)
        }
        WM_SYSCHAR => LRESULT(0),
        WM_CHAR if matches!(wparam.0, ENTER | ESCAPE | CONTROL_ENTER) => LRESULT(0),
        WM_CHAR if wparam.0 == UNDO && bar.key_handled.get() => LRESULT(0),
        WM_CHAR | WM_MOUSEMOVE | WM_TIMER | WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN => {
            if matches!(message, WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN) {
                bar.close_help();
            }
            // SAFETY: 受け取った引数をそのまま渡す。
            let result = unsafe { DefSubclassProc(window, message, wparam, lparam) };
            bar.follow_text();
            result
        }
        // SAFETY: 受け取った引数をそのまま渡す。
        _ => unsafe { DefSubclassProc(window, message, wparam, lparam) },
    }
}

/// 一覧のメッセージの処理。入力欄のフォーカスを保つため、クリックを自分で扱う。
unsafe extern "system" fn list_proc(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    _: usize,
    bar: usize,
) -> LRESULT {
    // SAFETY: 値は `Bar::create` が渡した、終了まで有効な参照である。
    let bar = unsafe { &*(bar as *const Bar) };
    match message {
        WM_LBUTTONDOWN => {
            bar.close_help();
            let found = bar.select_at(lparam).then(|| bar.selected()).flatten();
            let pressed = found.map(|found| {
                let mut area = RECT::default();
                // SAFETY: 自分の部品だけを渡し、受け取り先は呼び出しの間有効である。
                unsafe {
                    SetCapture(window);
                    let _ = GetClientRect(window, &mut area);
                }
                (found, area)
            });
            bar.pressed.replace(pressed);
            LRESULT(0)
        }
        WM_RBUTTONDOWN => {
            bar.close_help();
            bar.select_at(lparam);
            LRESULT(0)
        }
        WM_MBUTTONDOWN | WM_NCLBUTTONDOWN | WM_NCRBUTTONDOWN | WM_NCMBUTTONDOWN => {
            bar.close_help();
            // SAFETY: 受け取った引数をそのまま渡す。
            unsafe { DefSubclassProc(window, message, wparam, lparam) }
        }
        // 離すまでの間に一覧が変わっても、押したときの結果を開く。
        WM_LBUTTONUP => {
            if let Some((found, area)) = bar.pressed.take() {
                // SAFETY: ポインタは呼び出しの間有効な矩形だけを渡す。
                let is_inside = unsafe {
                    let _ = ReleaseCapture();
                    PtInRect(&area, point(lparam)).as_bool()
                };
                if is_inside {
                    bar.open(found);
                }
            }
            LRESULT(0)
        }
        WM_CAPTURECHANGED => {
            bar.pressed.replace(None);
            LRESULT(0)
        }
        WM_LBUTTONDBLCLK => LRESULT(0),
        // 標準の滑らかなスクロールは、1 段ごとに画面を 0.3 秒ほど止めるため、描画を止めて動かす。
        WM_MOUSEWHEEL | WM_VSCROLL => {
            let top = bar.top_row();
            // SAFETY: 自分の子ウィンドウと、受け取った引数だけを渡す。
            let result = unsafe {
                SendMessageW(window, WM_SETREDRAW, Some(WPARAM(0)), None);
                let result = DefSubclassProc(window, message, wparam, lparam);
                SendMessageW(window, WM_SETREDRAW, Some(WPARAM(1)), None);
                let _ = RedrawWindow(Some(window), None, None, RDW_INVALIDATE | RDW_FRAME);
                result
            };
            if bar.top_row() != top {
                bar.end_rename();
            }
            result
        }
        WM_ERASEBKGND => LRESULT(1),
        WM_PAINT => {
            bar.paint_list();
            LRESULT(0)
        }
        WM_RBUTTONUP => {
            let mut at = point(lparam);
            // SAFETY: 自分の子ウィンドウと、呼び出しの間有効な値だけを渡す。
            let _ = unsafe { ClientToScreen(window, &mut at) };
            bar.open_menu(Some(at));
            LRESULT(0)
        }
        // SAFETY: 受け取った引数をそのまま渡す。
        _ => unsafe { DefSubclassProc(window, message, wparam, lparam) },
    }
}

/// 名前の入力欄のメッセージの処理。
unsafe extern "system" fn rename_proc(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    _: usize,
    bar: usize,
) -> LRESULT {
    // SAFETY: 値は `Bar::create` が渡した、終了まで有効な参照である。
    let bar = unsafe { &*(bar as *const Bar) };
    const ENTER: usize = 0x0D;
    const ESCAPE: usize = 0x1B;
    match message {
        WM_KEYDOWN if wparam.0 == ENTER => bar.finish_rename(),
        WM_KEYDOWN if wparam.0 == ESCAPE => bar.end_rename(),
        WM_KEYDOWN if wparam.0 == VK_F1.0 as usize => bar.open_help(),
        WM_CHAR if matches!(wparam.0, ENTER | ESCAPE) => {}
        WM_KILLFOCUS => {
            // SAFETY: 受け取った引数をそのまま渡す。
            let result = unsafe { DefSubclassProc(window, message, wparam, lparam) };
            bar.end_rename();
            return result;
        }
        // SAFETY: 受け取った引数をそのまま渡す。
        _ => return unsafe { DefSubclassProc(window, message, wparam, lparam) },
    }
    LRESULT(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bar_9_moves_up_then_shows_fewer_rows() {
        assert_eq!(fit(1000, 90, 52, 10), (300, 10));
        assert_eq!(fit(800, 90, 52, 10), (190, 10));
        assert_eq!(fit(400, 90, 52, 10), (0, 5));
        assert_eq!(fit(50, 90, 52, 10), (0, 1));
    }

    #[test]
    fn idx_13_the_chosen_result_stays_chosen() {
        let list = |names: &[&str]| -> Vec<Found> {
            let file = |name: &&str| Found::File {
                path: format!("C:\\{name}"),
                folder: false,
            };
            names.iter().map(file).collect()
        };
        let before = list(&["a", "b", "c"]);
        assert_eq!(kept_row(&before, Some(1), &list(&["x", "a", "b"])), 2);
        assert_eq!(kept_row(&before, Some(1), &list(&["a", "c", "d"])), 1);
        assert_eq!(kept_row(&before, Some(2), &list(&["a"])), 0);
        assert_eq!(kept_row(&before, None, &list(&["a", "b"])), 0);
        assert_eq!(kept_row(&[], None, &[]), 0);
    }

    #[test]
    fn cls_3_an_operation_fronts_a_window_only_for_10_seconds() {
        let operated = Instant::now();
        let after = |seconds: f64| operated + Duration::from_secs_f64(seconds);
        assert!(is_fronting(Some(operated), after(0.0)));
        assert!(is_fronting(Some(operated), after(10.0)));
        assert!(!is_fronting(Some(operated), after(10.1)));
        assert!(!is_fronting(None, after(0.0)));
    }

    #[test]
    fn act_5_bar_4_a_held_key_acts_only_once() {
        let (delete, enter, down) = (VK_DELETE.0, VK_RETURN.0, VK_DOWN.0);
        assert!(is_held_action(WM_SYSKEYDOWN, delete, REPEATED | 1));
        assert!(is_held_action(WM_KEYDOWN, enter, REPEATED | 1));
        for key in [VK_ESCAPE.0, VK_F1.0] {
            assert!(is_held_action(WM_KEYDOWN, key, REPEATED | 1));
            assert!(!is_held_action(WM_KEYDOWN, key, 1));
        }
        assert!(!is_held_action(WM_SYSKEYDOWN, delete, 1));
        assert!(!is_held_action(WM_KEYDOWN, enter, 1));
        assert!(!is_held_action(WM_KEYDOWN, down, REPEATED | 1));
        assert!(!is_held_action(WM_KEYDOWN, delete, REPEATED | 1));
    }

    #[test]
    fn act_4_accepts_only_names_windows_allows() {
        let path = "C:\\資料\\a.txt";
        assert_eq!(renamed(path, "b.txt").unwrap(), "C:\\資料\\b.txt");
        assert_eq!(renamed(path, " b. ").unwrap(), "C:\\資料\\b");
        assert_eq!(
            renamed(path, "\u{3000}b.txt").unwrap(),
            "C:\\資料\\\u{3000}b.txt"
        );
        assert!(renamed(path, "..\\b.txt").is_err() && renamed(path, "a:b").is_err());
        assert!(renamed(path, " . ").is_err());
        for name in [" memo.txt", "\u{3000}資料.txt"] {
            let path = format!("C:\\資料\\{name}");
            assert_eq!(renamed(&path, name).unwrap(), path);
        }
        assert!(renamed(path, &"あ".repeat(255)).is_ok());
        for name in [&*"あ".repeat(256), "a\tb", "nul"] {
            assert!(renamed(path, name).is_err(), "{name}");
        }
    }
}

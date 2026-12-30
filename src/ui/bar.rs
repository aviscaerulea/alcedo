//! 検索バー。

use crate::ui::icons::{Icons, Loaded};
use crate::ui::shell::{self, IconKey};
use crate::ui::theme::{Theme, font};
use crate::ui::tray::{self, Tray};
use crate::ui::{Target, settings, take, wide};
use rapiq::engine::{Engine, Exclusion, Found};
use rapiq::scope::extension;
use rapiq::settings::Hotkey;
use std::cell::{Cell, RefCell};
use std::sync::Arc;
use std::sync::mpsc::{Sender, channel};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Controls::*;
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::Shell::{DefSubclassProc, NIN_SELECT, NINF_KEY, SetWindowSubclass};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{PCWSTR, Result, w};

/// 検索バーのウィンドウクラスの名前。
pub const CLASS: PCWSTR = w!("rapiq-bar");

/// 起動済みの rapiq に検索バーを開かせるメッセージ。
pub const WM_OPEN: u32 = WM_APP + 1;
/// 起動済みの rapiq を終了させるメッセージ。
pub const WM_QUIT_APP: u32 = WM_APP + 2;
/// 索引かアプリの一覧の更新が終わったことを知らせるメッセージ。
pub const WM_UPDATED: u32 = WM_APP + 3;
const WM_RESULTS: u32 = WM_APP + 4;
const WM_ICON: u32 = WM_APP + 5;
const WM_TRAY: u32 = WM_APP + 6;
const WM_WARN: u32 = WM_APP + 7;

const HOTKEY: i32 = 1;
const EDIT_ID: i32 = 100;
const LIST_ID: i32 = 101;
const LIMIT: usize = 200;
const VISIBLE_ROWS: i32 = 8;
const NIN_KEYSELECT: u32 = NIN_SELECT | NINF_KEY;

const WIDTH: i32 = 760;
const BAR_HEIGHT: i32 = 58;
const ROW_HEIGHT: i32 = 52;
const NOTE_HEIGHT: i32 = 32;
const MARGIN: i32 = 20;
const TEXT_LEFT: i32 = 60;
const ICON_SIZE: i32 = 28;
const INPUT_FONT: i32 = 22;
const NAME_FONT: i32 = 16;
const PATH_FONT: i32 = 13;
const GLYPH_FONT: i32 = 20;

const MENU_SETTINGS: usize = 1;
const MENU_QUIT: usize = 2;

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

/// 画面の拡大率に合わせて作った文字。
struct Fonts {
    dpi: u32,
    input: HFONT,
    name: HFONT,
    path: HFONT,
    glyph: HFONT,
}

/// 検索バーの状態。
pub struct Bar {
    window: HWND,
    edit: HWND,
    list: HWND,
    engine: Arc<Engine>,
    requests: Sender<Request>,
    number: Cell<u64>,
    shown_number: Cell<u64>,
    open_when_ready: Cell<bool>,
    results: RefCell<Vec<Found>>,
    note: RefCell<Option<String>>,
    undoable: RefCell<Option<Exclusion>>,
    key_handled: Cell<bool>,
    icons: Icons,
    fonts: RefCell<Fonts>,
    theme: Cell<Theme>,
    brushes: Cell<(HBRUSH, HBRUSH)>,
    tray: RefCell<Option<Tray>>,
    shown: Cell<bool>,
    busy: Cell<bool>,
    name: String,
}

impl Bar {
    /// 隠した検索バーの作成。
    ///
    /// `name` は、並べて動かす rapiq どうしを見分ける名前とする。
    pub fn create(engine: Arc<Engine>, name: &str) -> Result<&'static Bar> {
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
                WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_COMPOSITED,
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
                WINDOW_STYLE(list_style as u32) | WS_VSCROLL,
                LIST_ID,
            )?;
            let cue = wide("ファイル、フォルダー、アプリを検索");
            SendMessageW(
                edit,
                EM_SETCUEBANNER,
                Some(WPARAM(1)),
                Some(LPARAM(cue.as_ptr() as isize)),
            );

            let target = Target::new(window);
            let theme = Theme::current();
            let bar: &'static Bar = Box::leak(Box::new(Bar {
                window,
                edit,
                list,
                requests: start_searching(engine.clone(), target),
                engine,
                number: Cell::new(0),
                shown_number: Cell::new(0),
                open_when_ready: Cell::new(false),
                results: RefCell::default(),
                note: RefCell::default(),
                undoable: RefCell::new(None),
                key_handled: Cell::new(false),
                icons: Icons::new(target, WM_ICON),
                fonts: RefCell::new(Fonts::new(96)),
                theme: Cell::new(theme),
                brushes: Cell::new((
                    CreateSolidBrush(theme.background),
                    CreateSolidBrush(theme.selected),
                )),
                tray: RefCell::default(),
                shown: Cell::new(false),
                busy: Cell::new(false),
                name: name.to_owned(),
            }));
            SetWindowLongPtrW(window, GWLP_USERDATA, std::ptr::from_ref(bar) as isize);
            let _ = SetWindowSubclass(edit, Some(edit_proc), 0, std::ptr::from_ref(bar) as usize);
            let _ = SetWindowSubclass(list, Some(list_proc), 0, std::ptr::from_ref(bar) as usize);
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

    /// 並べて動かす rapiq どうしを見分ける名前。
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
        let theme = Theme::current();
        if theme != self.theme.get() {
            self.theme.set(theme);
            self.use_theme();
        }
        // SAFETY: 自分のウィンドウと、呼び出しの間有効な受け取り先だけを渡す。
        unsafe {
            let mut cursor = POINT::default();
            let _ = GetCursorPos(&mut cursor);
            let monitor = MonitorFromPoint(cursor, MONITOR_DEFAULTTOPRIMARY);
            let mut info = MONITORINFO {
                cbSize: size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            let _ = GetMonitorInfoW(monitor, &mut info);
            let (mut dpi, mut dpi_y) = (96, 96);
            let _ = GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi, &mut dpi_y);
            self.use_dpi(dpi);
            let work = info.rcWork;
            let width = self.scale(WIDTH).min(work.right - work.left);
            let x = work.left + (work.right - work.left - width) / 2;
            let y = work.top + (work.bottom - work.top) * 3 / 10;
            let _ = SetWindowPos(
                self.window,
                Some(HWND_TOPMOST),
                x,
                y,
                width,
                self.height(),
                SWP_NOACTIVATE,
            );
            self.layout();
            self.shown.set(true);
            let _ = ShowWindow(self.window, SW_SHOW);
            let _ = SetForegroundWindow(self.window);
            let _ = SetFocus(Some(self.edit));
        }
    }

    /// 検索バーを閉じる処理。
    fn hide(&self) {
        self.shown.set(false);
        // SAFETY: 自分のウィンドウだけを渡す。
        let _ = unsafe { ShowWindow(self.window, SW_HIDE) };
        self.reset();
    }

    /// 入力と結果の消去。
    fn reset(&self) {
        self.engine.forget_undo();
        self.undoable.replace(None);
        self.open_when_ready.set(false);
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
        let mut buffer = [0u16; 512];
        // SAFETY: バッファの長さはスライスが持つ。
        let length = unsafe { GetWindowTextW(self.edit, &mut buffer) };
        String::from_utf16_lossy(&buffer[..length as usize])
    }

    /// 今の入力での検索の依頼。
    fn search(&self) {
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

    /// 検索の結果の受け取り。
    fn receive(&self, results: Results) {
        if results.number != self.number.get() {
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
        // SAFETY: 自分の子ウィンドウと、呼び出しの間有効な文字列だけを渡す。
        unsafe {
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
            SendMessageW(self.list, LB_SETCURSEL, Some(WPARAM(0)), None);
            SendMessageW(self.list, WM_SETREDRAW, Some(WPARAM(1)), None);
        }
        self.resize();
    }

    /// 結果の数に合わせた、高さの変更と描き直し。
    fn resize(&self) {
        // SAFETY: 自分のウィンドウと、呼び出しの間有効な受け取り先だけを渡す。
        unsafe {
            let mut place = RECT::default();
            let _ = GetWindowRect(self.window, &mut place);
            let flags = SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE;
            let _ = SetWindowPos(
                self.window,
                None,
                0,
                0,
                place.right - place.left,
                self.height(),
                flags,
            );
            self.layout();
            let _ = InvalidateRect(Some(self.window), None, false);
            let _ = InvalidateRect(Some(self.list), None, false);
        }
    }

    /// 今の結果を収める高さ。
    fn height(&self) -> i32 {
        let note = if self.note.borrow().is_some() {
            self.scale(NOTE_HEIGHT)
        } else {
            0
        };
        self.scale(BAR_HEIGHT) + self.list_height() + note
    }

    /// 一覧の高さ。
    fn list_height(&self) -> i32 {
        (self.results.borrow().len() as i32).min(VISIBLE_ROWS) * self.scale(ROW_HEIGHT)
    }

    /// 入力欄と一覧の配置。
    fn layout(&self) {
        // SAFETY: 自分のウィンドウと、呼び出しの間有効な受け取り先だけを渡す。
        unsafe {
            let mut area = RECT::default();
            let _ = GetClientRect(self.window, &mut area);
            let height = self.scale(INPUT_FONT) * 3 / 2;
            let left = self.scale(TEXT_LEFT);
            let top = (self.scale(BAR_HEIGHT) - height) / 2;
            let _ = MoveWindow(
                self.edit,
                left,
                top,
                area.right - left - self.scale(MARGIN),
                height,
                true,
            );
            let _ = MoveWindow(
                self.list,
                0,
                self.scale(BAR_HEIGHT),
                area.right,
                self.list_height(),
                true,
            );
        }
    }

    /// 画面の拡大率に合わせた長さ。
    fn scale(&self, length: i32) -> i32 {
        length * self.fonts.borrow().dpi as i32 / 96
    }

    /// 画面の拡大率の変更。
    fn use_dpi(&self, dpi: u32) {
        if self.fonts.borrow().dpi != dpi {
            self.fonts.replace(Fonts::new(dpi));
        }
        let fonts = self.fonts.borrow();
        let row = ROW_HEIGHT * dpi as i32 / 96;
        // SAFETY: 自分の子ウィンドウと、`self` が持つフォントだけを渡す。
        unsafe {
            SendMessageW(
                self.edit,
                WM_SETFONT,
                Some(WPARAM(fonts.input.0 as usize)),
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

    /// 選択中の結果。
    fn selected(&self) -> Option<Found> {
        // SAFETY: 自分の子ウィンドウだけを渡す。
        let at = unsafe { SendMessageW(self.list, LB_GETCURSEL, None, None) }.0;
        self.results
            .borrow()
            .get(usize::try_from(at).ok()?)
            .cloned()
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
    /// 今の入力の結果がまだなら、届いてから開く。
    fn open_selected(&self) {
        if self.shown_number.get() != self.number.get() {
            self.open_when_ready.set(true);
            return;
        }
        let Some(found) = self.selected() else { return };
        let engine = self.engine.clone();
        self.run(move || {
            shell::open(&found).map_err(|e| format!("「{}」を開けません：{e}", found.name()))?;
            engine
                .opened(&found)
                .map_err(|e| format!("履歴を保存できません：{e}"))
        });
    }

    /// 選択中のファイルの、フォルダーの中での表示。
    fn reveal_selected(&self) {
        if let Some(Found::File { path, .. }) = self.selected() {
            self.run(move || {
                shell::reveal(&path).map_err(|e| format!("「{path}」を表示できません：{e}"))
            });
        }
    }

    /// 検索バーを閉じて行う、裏での処理。
    fn run(&self, work: impl FnOnce() -> std::result::Result<(), String> + Send + 'static) {
        // SAFETY: 前面に出る権利をほかのアプリへ譲るだけで、ポインタを渡さない。
        let _ = unsafe { AllowSetForegroundWindow(ASFW_ANY) };
        let target = self.target();
        std::thread::spawn(move || {
            shell::initialize();
            if let Err(text) = work() {
                target.send(WM_WARN, text);
            }
        });
        self.hide();
    }

    /// 選択中のもののフルパスのコピー。
    fn copy_selected(&self) {
        if let Some(Found::File { path, .. }) = self.selected() {
            match shell::copy(self.window, &path) {
                Ok(()) => self.hide(),
                Err(e) => self.set_note(format!("コピーできません：{e}")),
            }
        }
    }

    /// 一覧の下に出す文の変更。
    fn set_note(&self, text: String) {
        self.note.replace(Some(text));
        self.resize();
    }

    /// 除外の候補のメニュー。
    ///
    /// `at` は表示する位置（画面の座標）で、`None` のとき選択中の行の下とする。
    fn offer_exclusions(&self, at: Option<POINT>) {
        let Some(found) = self.selected() else { return };
        let choices = self.engine.exclusions(&found);
        if choices.is_empty() {
            return;
        }
        let at = at.unwrap_or_else(|| self.below_selection());
        // SAFETY: 作ったメニューはここで破棄し、文字列は呼び出しの間有効である。
        let chosen = unsafe {
            let Ok(menu) = CreatePopupMenu() else { return };
            let shown = |text: &str| text.replace('&', "&&");
            for (number, (choice, count)) in choices.iter().enumerate() {
                let text = match choice {
                    Exclusion::Path(path) => {
                        format!(
                            "&{} このフォルダーを除外：{}\t-{count} 件",
                            number + 1,
                            shown(path)
                        )
                    }
                    Exclusion::Name(name) => {
                        format!(
                            "&{} 「{}」という名前のフォルダーをすべて除外\t-{count} 件",
                            number + 1,
                            shown(name)
                        )
                    }
                    Exclusion::Extension(extension) => {
                        format!(
                            "&{} 拡張子「.{}」をすべて除外\t-{count} 件",
                            number + 1,
                            shown(extension)
                        )
                    }
                };
                let _ = AppendMenuW(menu, MF_STRING, number + 1, PCWSTR(wide(&text).as_ptr()));
            }
            self.busy.set(true);
            let flags = TPM_RETURNCMD | TPM_NONOTIFY;
            let chosen = TrackPopupMenu(menu, flags, at.x, at.y, None, self.window, None).0;
            self.busy.set(false);
            let _ = DestroyMenu(menu);
            chosen
        };
        let Some((choice, count)) = (chosen as usize)
            .checked_sub(1)
            .and_then(|n| choices.get(n))
        else {
            return;
        };
        match self.engine.exclude(choice) {
            Ok(()) => {
                self.undoable.replace(Some(choice.clone()));
                settings::exclusion_added(choice);
                self.note.replace(Some(format!(
                    "{count} 件を除外しました。Ctrl + Z で取り消せます。"
                )));
                self.search();
            }
            Err(e) => self.set_note(format!("除外を保存できません：{e}")),
        }
    }

    /// 選択中の行の下の位置（画面の座標）。
    fn below_selection(&self) -> POINT {
        let mut row = RECT::default();
        let mut at = POINT::default();
        // SAFETY: 自分の子ウィンドウと、呼び出しの間有効な受け取り先だけを渡す。
        unsafe {
            let selected = SendMessageW(self.list, LB_GETCURSEL, None, None).0 as usize;
            SendMessageW(
                self.list,
                LB_GETITEMRECT,
                Some(WPARAM(selected)),
                Some(LPARAM((&raw mut row) as isize)),
            );
            at.x = self.scale(TEXT_LEFT);
            at.y = row.bottom;
            let _ = ClientToScreen(self.list, &mut at);
        }
        at
    }

    /// 直前の除外の取り消し。
    fn undo(&self) {
        let Some(exclusion) = self.undoable.take() else {
            return;
        };
        match self.engine.undo_exclusion() {
            Ok(undone) => {
                if undone {
                    settings::exclusion_removed(&exclusion);
                }
                self.note.replace(None);
                self.search();
            }
            Err(e) => self.set_note(format!("除外を取り消せません：{e}")),
        }
    }

    /// 入力欄で押されたキーの処理。処理したとき `true` を返す。
    fn key(&self, message: u32, key: u16) -> bool {
        let key = VIRTUAL_KEY(key);
        let control = is_down(VK_CONTROL);
        if message == WM_SYSKEYDOWN {
            match key {
                VK_C => self.copy_selected(),
                VK_X => self.offer_exclusions(None),
                _ => return false,
            }
            return true;
        }
        match key {
            VK_ESCAPE => self.hide(),
            VK_RETURN if control => self.reveal_selected(),
            VK_RETURN => self.open_selected(),
            VK_UP => self.move_selection(-1),
            VK_DOWN => self.move_selection(1),
            VK_PRIOR => self.move_selection(-VISIBLE_ROWS),
            VK_NEXT => self.move_selection(VISIBLE_ROWS),
            VK_Z if control && self.undoable.borrow().is_some() => self.undo(),
            _ => return false,
        }
        true
    }

    /// 通知領域のアイコンのメニュー。
    fn tray_menu(&'static self) {
        // SAFETY: 作ったメニューはここで破棄し、ほかは自分のウィンドウと定数だけを渡す。
        let chosen = unsafe {
            let Ok(menu) = CreatePopupMenu() else { return };
            let _ = AppendMenuW(menu, MF_STRING, MENU_SETTINGS, w!("設定(&S)"));
            let _ = AppendMenuW(menu, MF_STRING, MENU_QUIT, w!("rapiq を終了(&Q)"));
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
        let theme = self.theme.get();
        let fonts = self.fonts.borrow();
        // SAFETY: 描画の開始と終了の間だけ、受け取った描画先を使う。
        unsafe {
            let mut paint = PAINTSTRUCT::default();
            let canvas = BeginPaint(self.window, &mut paint);
            let mut area = RECT::default();
            let _ = GetClientRect(self.window, &mut area);
            FillRect(canvas, &area, self.brushes.get().0);
            SetBkMode(canvas, TRANSPARENT);
            let bar = RECT {
                left: self.scale(MARGIN),
                bottom: self.scale(BAR_HEIGHT),
                ..area
            };
            draw(canvas, "\u{E721}", bar, fonts.glyph, theme.muted, DT_LEFT);
            if area.bottom > bar.bottom {
                let line = CreateSolidBrush(theme.line);
                FillRect(
                    canvas,
                    &RECT {
                        top: bar.bottom - 1,
                        bottom: bar.bottom,
                        ..area
                    },
                    line,
                );
                let _ = DeleteObject(line.into());
            }
            if let Some(note) = &*self.note.borrow() {
                let top = bar.bottom + self.list_height();
                let place = RECT {
                    left: self.scale(TEXT_LEFT),
                    top,
                    right: area.right,
                    bottom: area.bottom,
                };
                draw(canvas, note, place, fonts.path, theme.muted, DT_LEFT);
            }
            let _ = EndPaint(self.window, &paint);
        }
    }

    /// 一覧の 1 行の描画。
    fn paint_row(&self, row: &DRAWITEMSTRUCT) {
        let results = self.results.borrow();
        let Some(found) = results.get(row.itemID as usize) else {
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
        let place = row.rcItem;
        let middle = (place.top + place.bottom) / 2;
        let text = RECT {
            left: self.scale(TEXT_LEFT),
            right: place.right - self.scale(MARGIN),
            ..place
        };
        // SAFETY: 渡された描画先に、この行の範囲だけを描く。
        unsafe {
            let is_selected = row.itemState.0 & ODS_SELECTED.0 != 0;
            FillRect(
                row.hDC,
                &place,
                if is_selected { selected } else { background },
            );
            SetBkMode(row.hDC, TRANSPARENT);
            if let Some(icon) = self.icons.get(key) {
                let size = self.scale(ICON_SIZE);
                let _ = DrawIconEx(
                    row.hDC,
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
            let gap = self.scale(5);
            let name = RECT {
                top: place.top + gap,
                bottom: middle + gap / 2,
                ..text
            };
            draw(
                row.hDC,
                found.name(),
                name,
                fonts.name,
                theme.text,
                DT_END_ELLIPSIS,
            );
            let path = RECT {
                top: middle + gap / 2,
                bottom: place.bottom - gap,
                ..text
            };
            draw(
                row.hDC,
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
    /// 拡大率に合わせた作成。
    fn new(dpi: u32) -> Self {
        let size = |height: i32| height * dpi as i32 / 96;
        Fonts {
            dpi,
            input: font("Yu Gothic UI", size(INPUT_FONT)),
            name: font("Yu Gothic UI", size(NAME_FONT)),
            path: font("Yu Gothic UI", size(PATH_FONT)),
            glyph: font("Segoe Fluent Icons", size(GLYPH_FONT)),
        }
    }
}

impl Drop for Fonts {
    fn drop(&mut self) {
        for font in [self.input, self.name, self.path, self.glyph] {
            // SAFETY: 自分で作ったフォントを、ここで 1 回だけ破棄する。
            let _ = unsafe { DeleteObject(font.into()) };
        }
    }
}

/// 1 行の文字の描画。
fn draw(
    canvas: HDC,
    text: &str,
    mut place: RECT,
    font: HFONT,
    color: windows::Win32::Foundation::COLORREF,
    flags: DRAW_TEXT_FORMAT,
) {
    let mut units: Vec<u16> = text.encode_utf16().collect();
    // SAFETY: 呼び出し元が渡す有効な描画先とフォントだけを使い、選択したフォントは元に戻す。
    unsafe {
        let old = SelectObject(canvas, font.into());
        SetTextColor(canvas, color);
        DrawTextW(
            canvas,
            &mut units,
            &mut place,
            flags | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX,
        );
        SelectObject(canvas, old);
    }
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

/// キーが押されているかの判定。
fn is_down(key: VIRTUAL_KEY) -> bool {
    // SAFETY: ポインタを渡さない。
    unsafe { GetKeyState(key.0 as i32) < 0 }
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
    match message {
        WM_HOTKEY | WM_OPEN => {
            if bar.is_visible() {
                bar.hide();
            } else {
                bar.show();
            }
        }
        WM_ACTIVATE if low(wparam.0 as isize) == WA_INACTIVE => {
            if !bar.busy.get() && bar.is_visible() {
                bar.hide();
            }
        }
        WM_COMMAND
            if low(wparam.0 as isize) == EDIT_ID as u32 && wparam.0 as u32 >> 16 == EN_CHANGE =>
        {
            if bar.is_visible() {
                bar.undoable.replace(None);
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
        // SAFETY: `Bar::run` が同じ型の値を送っている。
        WM_WARN => bar.warn(&unsafe { take::<String>(lparam) }),
        WM_UPDATED => {
            settings::refresh();
            if bar.is_visible() && bar.results.borrow().is_empty() {
                bar.search();
            }
        }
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
            // SAFETY: Windows は、このメッセージで有効な構造体を渡す。
            bar.paint_row(unsafe { &*(lparam.0 as *const DRAWITEMSTRUCT) });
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
            let handled = bar.key(message, wparam.0 as u16);
            bar.key_handled.set(handled);
            if handled {
                return LRESULT(0);
            }
            // SAFETY: 受け取った引数をそのまま渡す。
            unsafe { DefSubclassProc(window, message, wparam, lparam) }
        }
        WM_SYSCHAR => LRESULT(0),
        WM_CHAR if matches!(wparam.0, ENTER | ESCAPE | CONTROL_ENTER) => LRESULT(0),
        WM_CHAR if wparam.0 == UNDO && bar.key_handled.get() => LRESULT(0),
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
        WM_LBUTTONDOWN | WM_RBUTTONDOWN => {
            // SAFETY: 自分の子ウィンドウだけを渡す。
            unsafe {
                let row = SendMessageW(window, LB_ITEMFROMPOINT, None, Some(lparam)).0;
                if row >> 16 == 0 {
                    SendMessageW(window, LB_SETCURSEL, Some(WPARAM(low(row) as usize)), None);
                }
            }
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            bar.open_selected();
            LRESULT(0)
        }
        WM_LBUTTONDBLCLK => LRESULT(0),
        WM_RBUTTONUP => {
            let mut at = point(lparam);
            // SAFETY: 自分の子ウィンドウと、呼び出しの間有効な値だけを渡す。
            let _ = unsafe { ClientToScreen(window, &mut at) };
            bar.offer_exclusions(Some(at));
            LRESULT(0)
        }
        // SAFETY: 受け取った引数をそのまま渡す。
        _ => unsafe { DefSubclassProc(window, message, wparam, lparam) },
    }
}

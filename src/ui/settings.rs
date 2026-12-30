//! 設定画面。

use crate::ui::bar::Bar;
use crate::ui::shell::pick_folder;
use crate::ui::theme::font;
use crate::ui::{startup, wide};
use rapiq::engine::{Exclusion, Status};
use rapiq::settings::{Hotkey, LONGEST_INTERVAL, SHORTEST_INTERVAL, Settings};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::SystemServices::SS_NOPREFIX;
use windows::Win32::System::Time::{FileTimeToSystemTime, SystemTimeToTzSpecificLocalTime};
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::Shell::{DefSubclassProc, SetWindowSubclass};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{PCWSTR, Result, w};

const CLASS: PCWSTR = w!("rapiq-settings");
const WIDTH: i32 = 640;
const HEIGHT: i32 = 624;
const COUNT_TIMER: usize = 1;
const COUNT_DELAY: u32 = 200;

const ROOTS: i32 = 10;
const ROOT_ADD: i32 = 11;
const ROOT_REMOVE: i32 = 12;
const STATUS: i32 = 13;
const UPDATE: i32 = 14;
const EXCLUSIONS: i32 = 20;
const EXCLUSION_REMOVE: i32 = 21;
const KIND: i32 = 22;
const TEXT: i32 = 23;
const EXCLUSION_ADD: i32 = 24;
const BROWSE: i32 = 25;
const COUNT: i32 = 26;
const LOCAL_INTERVAL: i32 = 30;
const OTHER_INTERVAL: i32 = 31;
const HOTKEY: i32 = 32;
const STARTUP: i32 = 33;
const MESSAGE: i32 = 34;
const LABEL: i32 = -1;

const KIND_NAME: usize = 0;
const KIND_PATH: usize = 1;

thread_local! {
    static OPEN: RefCell<Option<Rc<Form>>> = const { RefCell::new(None) };
}

/// 開いている設定画面。
struct Form {
    window: HWND,
    bar: &'static Bar,
    controls: Vec<(HWND, RECT)>,
    font: Cell<HFONT>,
    roots: RefCell<Vec<String>>,
    exclusions: RefCell<Vec<Exclusion>>,
    hotkey: Cell<Hotkey>,
}

/// 設定画面の表示。
///
/// 既に開いていれば、前に出す。
pub fn open(bar: &'static Bar) {
    let form = current().or_else(|| match Form::create(bar) {
        Ok(form) => Some(form),
        Err(e) => {
            bar.warn(&format!("設定画面を開けません：{e}"));
            None
        }
    });
    if let Some(form) = form {
        // SAFETY: 自分のウィンドウだけを渡す。
        unsafe {
            let _ = ShowWindow(form.window, SW_SHOWNORMAL);
            let _ = SetForegroundWindow(form.window);
        }
    }
}

/// 索引の状態の表示の更新。
pub fn refresh() {
    if let Some(form) = current() {
        form.show_status();
    }
}

/// 検索バーで足した除外の、開いている設定画面の一覧への反映。
pub fn exclusion_added(exclusion: &Exclusion) {
    if let Some(form) = current()
        && !form.exclusions.borrow().contains(exclusion)
    {
        form.exclusions.borrow_mut().push(exclusion.clone());
        form.show_exclusions();
    }
}

/// 検索バーで取り消した除外の、開いている設定画面の一覧からの除去。
pub fn exclusion_removed(exclusion: &Exclusion) {
    if let Some(form) = current() {
        form.exclusions.borrow_mut().retain(|e| e != exclusion);
        form.show_exclusions();
    }
}

/// 設定画面でのキー操作（Tab での移動など）の処理。処理したとき `true` を返す。
pub fn handles(message: &MSG) -> bool {
    // SAFETY: 自分のウィンドウと、呼び出しの間有効なメッセージを渡す。
    current().is_some_and(|form| unsafe { IsDialogMessageW(form.window, message) }.as_bool())
}

/// ショートカットキーの表示用の文字列。
pub fn hotkey_text(hotkey: Hotkey) -> String {
    let modifiers = HOT_KEY_MODIFIERS(hotkey.modifiers);
    let mut parts: Vec<String> = [
        (MOD_WIN, "Win"),
        (MOD_CONTROL, "Ctrl"),
        (MOD_ALT, "Alt"),
        (MOD_SHIFT, "Shift"),
    ]
    .into_iter()
    .filter(|(modifier, _)| modifiers.contains(*modifier))
    .map(|(_, name)| name.to_owned())
    .collect();
    parts.push(key_text(hotkey.key));
    parts.join(" + ")
}

/// キーの表示用の名前。
fn key_text(key: u32) -> String {
    let code = VIRTUAL_KEY(key as u16);
    if (VK_F1.0..=VK_F24.0).contains(&code.0) {
        return format!("F{}", code.0 - VK_F1.0 + 1);
    }
    if code == VK_SPACE {
        return "Space".to_owned();
    }
    let mut name = [0u16; 32];
    // SAFETY: ポインタは呼び出しの間有効なバッファだけを指す。
    let length = unsafe {
        let scan = MapVirtualKeyW(key, MAPVK_VK_TO_VSC_EX);
        let extended = if scan & 0xFF00 != 0 { 1 << 24 } else { 0 };
        GetKeyNameTextW(((scan & 0xFF) << 16 | extended) as i32, &mut name)
    };
    String::from_utf16_lossy(&name[..length as usize])
}

/// 開いている設定画面の取得。
fn current() -> Option<Rc<Form>> {
    OPEN.with_borrow(Clone::clone)
}

impl Form {
    /// 設定画面の作成。
    fn create(bar: &'static Bar) -> Result<Rc<Form>> {
        // SAFETY: このスレッドのウィンドウだけを作り、文字列は呼び出しの間有効である。
        unsafe {
            let instance = GetModuleHandleW(None)?;
            let class = WNDCLASSEXW {
                cbSize: size_of::<WNDCLASSEXW>() as u32,
                lpfnWndProc: Some(window_proc),
                hInstance: instance.into(),
                hCursor: LoadCursorW(None, IDC_ARROW)?,
                hIcon: LoadIconW(Some(instance.into()), PCWSTR(1 as _)).unwrap_or_default(),
                hbrBackground: HBRUSH((COLOR_BTNFACE.0 + 1) as _),
                lpszClassName: CLASS,
                ..Default::default()
            };
            RegisterClassExW(&class);
            let title = wide(&format!("{} の設定", bar.name()));
            let window = CreateWindowExW(
                WS_EX_CONTROLPARENT,
                CLASS,
                PCWSTR(title.as_ptr()),
                WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX,
                CW_USEDEFAULT,
                CW_USEDEFAULT,
                WIDTH,
                HEIGHT,
                None,
                None,
                Some(instance.into()),
                None,
            )?;
            let settings = bar.engine().settings();
            let form = Rc::new(Form {
                window,
                bar,
                controls: create_controls(window)?,
                font: Cell::new(HFONT::default()),
                roots: RefCell::new(settings.rules.roots.clone()),
                exclusions: RefCell::new(exclusions(&settings)),
                hotkey: Cell::new(settings.hotkey),
            });
            OPEN.set(Some(form.clone()));
            for name in ["フォルダー名", "フォルダーのパス", "拡張子"] {
                form.send(KIND, CB_ADDSTRING, 0, wide(name).as_ptr() as isize);
            }
            form.send(KIND, CB_SETCURSEL, KIND_NAME, 0);
            form.set_text(LOCAL_INTERVAL, &settings.local_interval.to_string());
            form.set_text(OTHER_INTERVAL, &settings.other_interval.to_string());
            form.set_text(HOTKEY, &hotkey_text(settings.hotkey));
            form.send(
                STARTUP,
                BM_SETCHECK,
                startup::is_enabled(bar.name()) as usize,
                0,
            );
            let _ = EnableWindow(form.control(BROWSE), false);
            let _ = SetWindowSubclass(form.control(HOTKEY), Some(hotkey_proc), 0, 0);
            form.show_roots();
            form.show_exclusions();
            form.show_status();
            form.fit(GetDpiForWindow(window), None);
            Ok(form)
        }
    }

    /// 画面の拡大率に合わせた配置。
    ///
    /// `place` は Windows が勧める位置で、`None` のとき画面の中央とする。
    fn fit(&self, dpi: u32, place: Option<RECT>) {
        let scale = |length: i32| length * dpi as i32 / 96;
        // SAFETY: 自分のウィンドウと、呼び出しの間有効な受け取り先だけを渡す。
        unsafe {
            let mut frame = RECT {
                left: 0,
                top: 0,
                right: scale(WIDTH),
                bottom: scale(HEIGHT),
            };
            let style = WINDOW_STYLE(GetWindowLongW(self.window, GWL_STYLE) as u32);
            let _ = windows::Win32::UI::HiDpi::AdjustWindowRectExForDpi(
                &mut frame,
                style,
                false,
                WS_EX_CONTROLPARENT,
                dpi,
            );
            let (width, height) = (frame.right - frame.left, frame.bottom - frame.top);
            let (x, y) = place.map_or_else(
                || {
                    let mut info = MONITORINFO {
                        cbSize: size_of::<MONITORINFO>() as u32,
                        ..Default::default()
                    };
                    let _ = GetMonitorInfoW(
                        MonitorFromWindow(self.window, MONITOR_DEFAULTTONEAREST),
                        &mut info,
                    );
                    let work = info.rcWork;
                    let y = work.top + ((work.bottom - work.top - height) / 2).max(0);
                    (work.left + (work.right - work.left - width) / 2, y)
                },
                |place| (place.left, place.top),
            );
            let _ = SetWindowPos(
                self.window,
                None,
                x,
                y,
                width,
                height,
                SWP_NOZORDER | SWP_NOACTIVATE,
            );
            let old = self.font.replace(font("Yu Gothic UI", scale(15)));
            for (control, area) in &self.controls {
                SendMessageW(
                    *control,
                    WM_SETFONT,
                    Some(WPARAM(self.font.get().0 as usize)),
                    None,
                );
                let (width, height) = (scale(area.right), scale(area.bottom));
                let _ = MoveWindow(
                    *control,
                    scale(area.left),
                    scale(area.top),
                    width,
                    height,
                    true,
                );
            }
            let _ = DeleteObject(old.into());
        }
    }

    /// 部品の取得。
    fn control(&self, id: i32) -> HWND {
        // SAFETY: 自分のウィンドウだけを渡す。
        unsafe { GetDlgItem(Some(self.window), id) }.unwrap_or_default()
    }

    /// 部品へのメッセージの送信。
    fn send(&self, id: i32, message: u32, wparam: usize, lparam: isize) -> isize {
        // SAFETY: 呼び出し元は、数値か、呼び出しの間有効な文字列のポインタだけを渡す。
        unsafe {
            SendMessageW(
                self.control(id),
                message,
                Some(WPARAM(wparam)),
                Some(LPARAM(lparam)),
            )
        }
        .0
    }

    /// 部品の文字列の変更。
    fn set_text(&self, id: i32, text: &str) {
        self.send(id, WM_SETTEXT, 0, wide(text).as_ptr() as isize);
    }

    /// 部品の文字列の取得。
    fn text(&self, id: i32) -> String {
        let mut buffer = [0u16; 1024];
        // SAFETY: バッファの長さはスライスが持つ。
        let length = unsafe { GetWindowTextW(self.control(id), &mut buffer) };
        String::from_utf16_lossy(&buffer[..length as usize])
            .trim()
            .to_owned()
    }

    /// 一覧の差し替え。
    fn fill(&self, id: i32, lines: impl Iterator<Item = String>) {
        self.send(id, LB_RESETCONTENT, 0, 0);
        for line in lines {
            self.send(id, LB_ADDSTRING, 0, wide(&line).as_ptr() as isize);
        }
    }

    /// 検索する場所の表示。
    fn show_roots(&self) {
        self.fill(ROOTS, self.roots.borrow().iter().cloned());
    }

    /// 除外するものの表示。
    fn show_exclusions(&self) {
        let line = |exclusion: &Exclusion| match exclusion {
            Exclusion::Name(name) => format!("フォルダー名：{name}"),
            Exclusion::Path(path) => format!("パス：{path}"),
            Exclusion::Extension(extension) => {
                format!("拡張子：.{}", extension.trim_start_matches('.'))
            }
        };
        self.fill(EXCLUSIONS, self.exclusions.borrow().iter().map(line));
    }

    /// 索引の状態の表示。
    fn show_status(&self) {
        let lines: Vec<String> = self.bar.engine().status().iter().map(status_line).collect();
        self.set_text(STATUS, &lines.join("\r\n"));
    }

    /// 選択中の行の、一覧からの除去。
    fn remove<T>(&self, id: i32, list: &RefCell<Vec<T>>) {
        let selected = self.send(id, LB_GETCURSEL, 0, 0);
        let mut list = list.borrow_mut();
        if let Ok(at) = usize::try_from(selected)
            && at < list.len()
        {
            list.remove(at);
        }
    }

    /// 入力中の除外。
    fn typed(&self) -> Option<Exclusion> {
        let text = self.text(TEXT);
        let text = text.trim_end_matches('\\');
        if text.is_empty() {
            return None;
        }
        match self.send(KIND, CB_GETCURSEL, 0, 0) as usize {
            KIND_NAME => Some(Exclusion::Name(text.to_owned())),
            KIND_PATH => Some(Exclusion::Path(text.to_owned())),
            _ => Some(Exclusion::Extension(
                text.trim_start_matches('.').to_owned(),
            )),
        }
    }

    /// 入力中の除外で減る件数の表示。
    fn show_count(&self) {
        let text = match self.typed() {
            Some(typed) => format!(
                "追加すると {} 件減ります。",
                grouped(self.bar.engine().count(&typed))
            ),
            None => String::new(),
        };
        self.set_text(COUNT, &text);
    }

    /// 入力中の除外の、一覧への追加。
    fn add_exclusion(&self) {
        let Some(typed) = self.typed() else { return };
        let problem = match &typed {
            Exclusion::Name(name) if name.contains('\\') => {
                Some("フォルダー名に「\\」は使えません。")
            }
            Exclusion::Path(path) if !is_full_path(path) => {
                Some("パスは「C:\\Users」のように、ドライブから書いてください。")
            }
            _ => None,
        };
        if let Some(problem) = problem {
            // SAFETY: 自分のウィンドウだけを渡す。
            let _ = unsafe { KillTimer(Some(self.window), COUNT_TIMER) };
            self.set_text(COUNT, problem);
            return;
        }
        if !self.exclusions.borrow().contains(&typed) {
            self.exclusions.borrow_mut().push(typed);
            self.show_exclusions();
            let last = self.exclusions.borrow().len() - 1;
            self.send(EXCLUSIONS, LB_SETCURSEL, last, 0);
        }
        self.set_text(TEXT, "");
        self.set_text(MESSAGE, "「保存」を押すと反映します。");
    }

    /// 検索する場所の追加。
    fn add_root(&self) {
        let Some(mut path) = pick_folder(self.window) else {
            return;
        };
        if !is_full_path(&path) {
            self.set_text(MESSAGE, "ドライブの中のフォルダーを選んでください。");
            return;
        }
        if path.ends_with(':') {
            path.push('\\');
        }
        if !self.roots.borrow().contains(&path) {
            self.roots.borrow_mut().push(path);
            self.show_roots();
        }
        self.set_text(MESSAGE, "「保存」を押すと反映します。");
    }

    /// 更新の間隔の読み取り。
    fn interval(&self, id: i32) -> Option<u32> {
        self.text(id)
            .parse()
            .ok()
            .filter(|minutes| (SHORTEST_INTERVAL..=LONGEST_INTERVAL).contains(minutes))
    }

    /// 設定の保存と反映。
    fn save(&self) {
        let (Some(local_interval), Some(other_interval)) =
            (self.interval(LOCAL_INTERVAL), self.interval(OTHER_INTERVAL))
        else {
            let text = format!(
                "更新の間隔は {SHORTEST_INTERVAL}〜{LONGEST_INTERVAL} の数字にしてください。"
            );
            self.set_text(MESSAGE, &text);
            return;
        };
        let mut settings = Settings {
            local_interval,
            other_interval,
            hotkey: self.hotkey.get(),
            ..self.bar.engine().settings()
        };
        settings.rules.roots = self.roots.borrow().clone();
        settings.rules.folder_names.clear();
        settings.rules.folder_paths.clear();
        settings.rules.extensions.clear();
        for exclusion in &*self.exclusions.borrow() {
            match exclusion.clone() {
                Exclusion::Name(name) => settings.rules.folder_names.push(name),
                Exclusion::Path(path) => settings.rules.folder_paths.push(path),
                Exclusion::Extension(extension) => settings.rules.extensions.push(extension),
            }
        }
        let start = self.send(STARTUP, BM_GETCHECK, 0, 0) == 1;
        let saved = self.bar.engine().apply(settings);
        let saved = saved.and_then(|()| {
            if start == startup::is_enabled(self.bar.name()) {
                Ok(())
            } else {
                startup::set(self.bar.name(), start)
            }
        });
        match saved {
            Ok(()) => self.set_text(MESSAGE, "保存しました。"),
            Err(e) => self.set_text(MESSAGE, &format!("保存できません：{e}")),
        }
        self.bar.use_hotkey(self.hotkey.get());
        self.show_status();
    }

    /// 部品の操作の処理。
    fn command(&self, id: i32, notice: u32) {
        match (id, notice) {
            (ROOT_ADD, BN_CLICKED) => self.add_root(),
            (ROOT_REMOVE, BN_CLICKED) => {
                self.remove(ROOTS, &self.roots);
                self.show_roots();
            }
            (UPDATE, BN_CLICKED) => {
                self.bar.engine().update_now();
                self.set_text(MESSAGE, "更新を始めました。");
            }
            (EXCLUSION_REMOVE, BN_CLICKED) => {
                self.remove(EXCLUSIONS, &self.exclusions);
                self.show_exclusions();
            }
            (EXCLUSION_ADD, BN_CLICKED) => self.add_exclusion(),
            (BROWSE, BN_CLICKED) => {
                if let Some(path) = pick_folder(self.window) {
                    self.set_text(TEXT, &path);
                }
            }
            (KIND, CBN_SELCHANGE) => {
                let is_path = self.send(KIND, CB_GETCURSEL, 0, 0) as usize == KIND_PATH;
                // SAFETY: 自分のウィンドウだけを渡す。
                let _ = unsafe { EnableWindow(self.control(BROWSE), is_path) };
                self.show_count();
            }
            (TEXT, EN_CHANGE) => {
                // SAFETY: 自分のウィンドウだけを渡す。
                unsafe { SetTimer(Some(self.window), COUNT_TIMER, COUNT_DELAY, None) };
            }
            (OK, BN_CLICKED) => self.save(),
            (CANCEL, BN_CLICKED) => {
                // SAFETY: 自分のウィンドウだけを渡す。
                let _ = unsafe { DestroyWindow(self.window) };
            }
            _ => {}
        }
    }
}

const OK: i32 = IDOK.0;
const CANCEL: i32 = IDCANCEL.0;

/// 部品の作成。
///
/// 返す位置は、拡大率 100% での左、上、幅、高さとする。
fn create_controls(window: HWND) -> Result<Vec<(HWND, RECT)>> {
    const LIST: i32 = LBS_NOTIFY | LBS_NOINTEGRALHEIGHT | WS_VSCROLL.0 as i32 | WS_BORDER.0 as i32;
    const FIELD: i32 = ES_AUTOHSCROLL | WS_BORDER.0 as i32;
    const NUMBER: i32 = FIELD | ES_NUMBER;
    const LINES: i32 = ES_MULTILINE | ES_READONLY | WS_VSCROLL.0 as i32;
    const NO_PREFIX: i32 = SS_NOPREFIX.0 as i32;
    const TAB: i32 = WS_TABSTOP.0 as i32;
    let edit = w!("EDIT");
    let button = w!("BUTTON");
    let label = w!("STATIC");
    let list = w!("LISTBOX");
    let parts = [
        (label, "検索する場所", LABEL, 0, 20, 14, 480, 22),
        (list, "", ROOTS, LIST | TAB, 20, 38, 480, 78),
        (button, "追加(&A)...", ROOT_ADD, TAB, 512, 38, 108, 30),
        (button, "外す(&R)", ROOT_REMOVE, TAB, 512, 74, 108, 30),
        (edit, "", STATUS, LINES, 20, 124, 480, 62),
        (button, "今すぐ更新(&U)", UPDATE, TAB, 512, 124, 108, 30),
        (
            label,
            "除外するもの（スタートメニューのアプリは除外しません）",
            LABEL,
            0,
            20,
            198,
            600,
            22,
        ),
        (list, "", EXCLUSIONS, LIST | TAB, 20, 222, 480, 116),
        (button, "外す(&D)", EXCLUSION_REMOVE, TAB, 512, 222, 108, 30),
        (
            w!("COMBOBOX"),
            "",
            KIND,
            CBS_DROPDOWNLIST | TAB,
            20,
            348,
            150,
            160,
        ),
        (edit, "", TEXT, FIELD | TAB, 178, 348, 322, 27),
        (button, "追加(&E)", EXCLUSION_ADD, TAB, 512, 346, 108, 30),
        (button, "参照(&B)...", BROWSE, TAB, 512, 382, 108, 30),
        (label, "", COUNT, NO_PREFIX, 20, 384, 480, 22),
        (
            label,
            "固定ドライブ（C: など）の更新の間隔",
            LABEL,
            0,
            20,
            426,
            290,
            22,
        ),
        (edit, "", LOCAL_INTERVAL, NUMBER | TAB, 320, 422, 70, 27),
        (label, "分", LABEL, 0, 398, 426, 40, 22),
        (
            label,
            "ほかのドライブ（G: など）の更新の間隔",
            LABEL,
            0,
            20,
            460,
            290,
            22,
        ),
        (edit, "", OTHER_INTERVAL, NUMBER | TAB, 320, 456, 70, 27),
        (label, "分", LABEL, 0, 398, 460, 40, 22),
        (
            label,
            "検索バーを開くキー（欄を選んでキーを押す）",
            LABEL,
            0,
            20,
            494,
            290,
            22,
        ),
        (
            edit,
            "",
            HOTKEY,
            FIELD | ES_READONLY | TAB,
            320,
            490,
            180,
            27,
        ),
        (
            button,
            "Windows の起動時に開始する(&W)",
            STARTUP,
            BS_AUTOCHECKBOX | TAB,
            20,
            528,
            400,
            26,
        ),
        (label, "", MESSAGE, NO_PREFIX, 20, 578, 360, 40),
        (
            button,
            "保存(&S)",
            OK,
            BS_DEFPUSHBUTTON | TAB,
            392,
            574,
            108,
            32,
        ),
        (button, "閉じる", CANCEL, TAB, 512, 574, 108, 32),
    ];
    parts
        .into_iter()
        .map(|(class, text, id, style, left, top, width, height)| {
            // SAFETY: 渡した文字列は呼び出しの間有効である。
            let control = unsafe {
                CreateWindowExW(
                    WINDOW_EX_STYLE(0),
                    class,
                    PCWSTR(wide(text).as_ptr()),
                    WS_CHILD | WS_VISIBLE | WINDOW_STYLE(style as u32),
                    0,
                    0,
                    0,
                    0,
                    Some(window),
                    Some(HMENU(id as isize as _)),
                    None,
                    None,
                )
            }?;
            Ok((
                control,
                RECT {
                    left,
                    top,
                    right: width,
                    bottom: height,
                },
            ))
        })
        .collect()
}

/// 設定にある除外の一覧。
fn exclusions(settings: &Settings) -> Vec<Exclusion> {
    let rules = &settings.rules;
    let names = rules.folder_names.iter().cloned().map(Exclusion::Name);
    let paths = rules.folder_paths.iter().cloned().map(Exclusion::Path);
    names
        .chain(paths)
        .chain(rules.extensions.iter().cloned().map(Exclusion::Extension))
        .collect()
}

/// ドライブから始まるパスかの判定。
fn is_full_path(path: &str) -> bool {
    let bytes = path.as_bytes();
    bytes.len() >= 2
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && matches!(bytes.get(2), None | Some(b'\\'))
}

/// 1 つのドライブの状態を示す文。
fn status_line(status: &Status) -> String {
    let count = grouped(status.count);
    let updated = match status.updated {
        0 => "まだ索引がありません".to_owned(),
        seconds => format!("{count} 件、{} に更新", local_time(seconds)),
    };
    match &status.error {
        Some(error) => format!("{} {updated}、更新に失敗：{error}", status.drive),
        None => format!("{} {updated}", status.drive),
    }
}

/// 3 桁ごとに区切った数。
fn grouped(number: usize) -> String {
    let digits = number.to_string();
    let mut text = String::new();
    for (at, digit) in digits.chars().enumerate() {
        if at > 0 && (digits.len() - at).is_multiple_of(3) {
            text.push(',');
        }
        text.push(digit);
    }
    text
}

/// 1970 年からの秒数の、この PC の時刻での表示。
fn local_time(seconds: u64) -> String {
    const EPOCH: u64 = 11_644_473_600;
    let ticks = (seconds + EPOCH) * 10_000_000;
    let file = FILETIME {
        dwLowDateTime: ticks as u32,
        dwHighDateTime: (ticks >> 32) as u32,
    };
    let mut world = SYSTEMTIME::default();
    let mut local = SYSTEMTIME::default();
    // SAFETY: 受け取り先は呼び出しの間有効である。
    unsafe {
        let _ = FileTimeToSystemTime(&file, &mut world);
        let _ = SystemTimeToTzSpecificLocalTime(None, &world, &mut local);
    }
    format!(
        "{}/{} {}:{:02}",
        local.wMonth, local.wDay, local.wHour, local.wMinute
    )
}

/// 設定画面のメッセージの処理。
unsafe extern "system" fn window_proc(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if let Some(form) = current().filter(|form| form.window == window) {
        match message {
            WM_COMMAND => {
                form.command(wparam.0 as i16 as i32, wparam.0 as u32 >> 16);
                return LRESULT(0);
            }
            WM_TIMER => {
                // SAFETY: 自分のウィンドウだけを渡す。
                let _ = unsafe { KillTimer(Some(window), COUNT_TIMER) };
                form.show_count();
                return LRESULT(0);
            }
            WM_DPICHANGED => {
                // SAFETY: Windows は、このメッセージで有効な矩形を渡す。
                form.fit(
                    wparam.0 as u32 & 0xFFFF,
                    Some(unsafe { *(lparam.0 as *const RECT) }),
                );
                return LRESULT(0);
            }
            WM_DESTROY => {
                OPEN.set(None);
                // SAFETY: 自分で作ったフォントを、ここで 1 回だけ破棄する。
                let _ = unsafe { DeleteObject(form.font.get().into()) };
            }
            _ => {}
        }
    }
    // SAFETY: 受け取った引数をそのまま渡す。
    unsafe { DefWindowProcW(window, message, wparam, lparam) }
}

/// ショートカットキーの欄のメッセージの処理。
///
/// 欄を選んでいる間は今のキーの登録を外し、同じキーも選べるようにする。
unsafe extern "system" fn hotkey_proc(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    _: usize,
    _: usize,
) -> LRESULT {
    if let Some(form) = current() {
        match message {
            WM_SETFOCUS => form.bar.suspend_hotkey(),
            WM_KILLFOCUS => {
                let _ = form.bar.resume_hotkey(form.bar.engine().settings().hotkey);
            }
            WM_GETDLGCODE if is_choosing(wparam.0) => return LRESULT(DLGC_WANTALLKEYS as isize),
            WM_KEYDOWN | WM_SYSKEYDOWN => {
                let key = wparam.0 as u16;
                if let Some(hotkey) = pressed(VIRTUAL_KEY(key)) {
                    form.hotkey.set(hotkey);
                    form.set_text(HOTKEY, &hotkey_text(hotkey));
                }
                return LRESULT(0);
            }
            WM_CHAR | WM_SYSCHAR => return LRESULT(0),
            _ => {}
        }
    }
    // SAFETY: 受け取った引数をそのまま渡す。
    unsafe { DefSubclassProc(window, message, wparam, lparam) }
}

/// 設定画面の操作（Tab での移動、Enter、Esc）でなく、欄への入力とみなすキーかの判定。
fn is_choosing(key: usize) -> bool {
    let key = VIRTUAL_KEY(key as u16);
    !matches!(key, VK_TAB | VK_RETURN | VK_ESCAPE) || !types_text(held_modifiers())
}

/// 押している修飾キーの取得。
fn held_modifiers() -> HOT_KEY_MODIFIERS {
    let keys = [
        (VK_CONTROL, MOD_CONTROL),
        (VK_MENU, MOD_ALT),
        (VK_SHIFT, MOD_SHIFT),
        (VK_LWIN, MOD_WIN),
        (VK_RWIN, MOD_WIN),
    ];
    let mut held = HOT_KEY_MODIFIERS(0);
    for (key, modifier) in keys {
        // SAFETY: ポインタを渡さない。
        if unsafe { GetKeyState(key.0 as i32) } < 0 {
            held |= modifier;
        }
    }
    held
}

/// 文字の入力になる修飾キー（なしか Shift だけ）かの判定。
fn types_text(held: HOT_KEY_MODIFIERS) -> bool {
    held.0 & !MOD_SHIFT.0 == 0
}

/// 押したキーに当たるショートカットキー。
///
/// 修飾キーだけのときと、文字の入力を妨げるもの（修飾なしと Shift だけ、F1〜F24 を除く）は `None` を返す。
fn pressed(key: VIRTUAL_KEY) -> Option<Hotkey> {
    let modifier_keys = [VK_CONTROL, VK_MENU, VK_SHIFT, VK_LWIN, VK_RWIN];
    let held = held_modifiers();
    let is_function = (VK_F1.0..=VK_F24.0).contains(&key.0);
    if modifier_keys.contains(&key) || (types_text(held) && !is_function) {
        return None;
    }
    Some(Hotkey {
        modifiers: held.0,
        key: key.0 as u32,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn set_1_names_hotkeys() {
        assert_eq!(hotkey_text(Settings::default().hotkey), "Alt + Space");
        assert_eq!(
            hotkey_text(Hotkey {
                modifiers: 6,
                key: 0x87
            }),
            "Ctrl + Shift + F24"
        );
        assert_eq!(
            hotkey_text(Hotkey {
                modifiers: 8,
                key: 0x51
            }),
            "Win + Q"
        );
    }

    #[test]
    fn groups_digits() {
        assert_eq!(
            [0, 999, 1000, 1234567].map(grouped),
            ["0", "999", "1,000", "1,234,567"]
        );
    }

    #[test]
    fn idx_5_shows_a_failed_update() {
        let failed = Status {
            drive: "C:".into(),
            count: 1200,
            updated: 1,
            error: Some("理由".into()),
        };
        let line = status_line(&failed);
        assert!(
            line.starts_with("C: 1,200 件") && line.ends_with("更新に失敗：理由"),
            "{line}"
        );
    }

    #[test]
    fn set_1_accepts_only_paths_with_a_drive() {
        assert!(is_full_path("C:\\Users") && is_full_path("D:"));
        assert!(
            !is_full_path("\\\\server\\share")
                && !is_full_path("Users")
                && !is_full_path("C:Users")
        );
    }
}

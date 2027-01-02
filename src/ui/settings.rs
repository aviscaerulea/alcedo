//! 設定画面。

use crate::ui::bar::Bar;
use crate::ui::dress::Dress;
use crate::ui::roots::Roots;
use crate::ui::shell::{pick_folder, pick_font};
use crate::ui::startup::{self, State};
use crate::ui::theme::{Theme, font};
use crate::ui::{google as google_form, wide, window_text};
use alcedo::engine::{Exclusion, Status};
use alcedo::google::{self, Choice};
use alcedo::scope::Rules;
use alcedo::settings::{
    BAR_SIZES, CloseAfter, Color, FEWEST_ROWS, Font, Hotkey, LIST_SIZES, LONGEST_DELAY,
    LONGEST_INTERVAL, MOST_ROWS, Monitor, Reflect, SHORTEST_INTERVAL, Settings, WIDEST_GAP,
};
use std::cell::{Cell, RefCell};
use std::io;
use std::ops::RangeInclusive;
use std::rc::Rc;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::SystemServices::{SS_ENDELLIPSIS, SS_NOPREFIX};
use windows::Win32::System::Time::{FileTimeToSystemTime, SystemTimeToTzSpecificLocalTime};
use windows::Win32::UI::Controls::DRAWITEMSTRUCT;
use windows::Win32::UI::HiDpi::{AdjustWindowRectExForDpi, GetDpiForWindow};
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::Shell::{DefSubclassProc, SetWindowSubclass};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{PCWSTR, Result, w};

const CLASS: PCWSTR = w!("alcedo-settings");
const WIDTH: i32 = 940;
const HEIGHT: i32 = 640;
const COUNT_TIMER: usize = 1;
const COUNT_DELAY: u32 = 200;

const ROOTS: i32 = 10;
const ROOT_ADD: i32 = 11;
const ROOT_REMOVE: i32 = 12;
const STATUS: i32 = 13;
const UPDATE: i32 = 14;
const UPDATE_PLACE: i32 = 15;
const GOOGLE: i32 = 16;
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
const VISIBLE_ROWS: i32 = 35;
const ROW_GAP: i32 = 36;
const COLOR: i32 = 37;
const CLOSE_AFTER: i32 = 38;
const CLOSE_ON_BLUR: i32 = 39;
const MONITOR: i32 = 44;
const REFLECT: i32 = 45;
const SEARCH_DELAY: i32 = 46;
const SHOW_MARKS: i32 = 47;
const BAR_FONT: i32 = 48;
const BAR_FONT_CHANGE: i32 = 49;
const LIST_FONT: i32 = 50;
const LIST_FONT_CHANGE: i32 = 51;
const FONT_RESET: i32 = 52;
const LABEL: i32 = -1;

const KIND_NAME: usize = 0;
const KIND_PATH: usize = 1;
const KIND_FILE: usize = 3;

const COLORS: [(Color, &str); 3] = [
    (Color::System, "システムに合わせる"),
    (Color::Light, "ライト"),
    (Color::Dark, "ダーク"),
];
const REFLECTS: [(Reflect, &str); 2] = [
    (Reflect::Detect, "検知してまとめて反映"),
    (Reflect::Interval, "一定の間隔で反映"),
];
const MONITORS: [(Monitor, &str); 2] = [
    (Monitor::Pointer, "マウスのあるモニタ"),
    (Monitor::Primary, "プライマリモニタ"),
];
const CLOSES: [(CloseAfter, &str); 3] = [
    (CloseAfter::Any, "閉じる"),
    (CloseAfter::Open, "開いたときだけ閉じる"),
    (CloseAfter::Never, "閉じずに残す"),
];

thread_local! {
    static OPEN: RefCell<Option<Rc<Form>>> = const { RefCell::new(None) };
}

/// 開いている設定画面。
struct Form {
    window: HWND,
    bar: &'static Bar,
    controls: Vec<(HWND, RECT)>,
    font: Cell<HFONT>,
    dress: RefCell<Dress>,
    google: Option<String>,
    list: Roots,
    roots: RefCell<Vec<String>>,
    exclusions: RefCell<Vec<Exclusion>>,
    /// 検索バーで足したもののうち、一覧に先からあった除外。
    kept: RefCell<Option<Exclusion>>,
    hotkey: Cell<Hotkey>,
    bar_font: RefCell<Font>,
    list_font: RefCell<Font>,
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
            let _ = SetForegroundWindow(GetLastActivePopup(form.window));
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
    let Some(form) = current() else { return };
    if form.exclusions.borrow().contains(exclusion) {
        form.kept.replace(Some(exclusion.clone()));
    } else {
        form.kept.replace(None);
        form.exclusions.borrow_mut().push(exclusion.clone());
        form.show_exclusions();
    }
}

/// 検索バーで取り消した除外の、開いている設定画面の一覧からの除去。
pub fn exclusion_removed(exclusion: &Exclusion) {
    if let Some(form) = current() {
        if form.kept.take().as_ref() == Some(exclusion) {
            return;
        }
        form.exclusions.borrow_mut().retain(|e| e != exclusion);
        form.show_exclusions();
    }
}

/// 設定画面でのキー操作（Tab での移動など）の処理。処理したとき `true` を返す。
pub fn handles(message: &MSG) -> bool {
    // SAFETY: 自分のウィンドウと、呼び出しの間有効なメッセージを渡す。
    google_form::handles(message)
        || current().is_some_and(|form| unsafe { IsDialogMessageW(form.window, message) }.as_bool())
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
    if code == VK_PAUSE {
        return "Pause".to_owned();
    }
    let is_extended = (VK_PRIOR.0..=VK_DOWN.0).contains(&code.0)
        || [VK_INSERT, VK_DELETE, VK_NUMLOCK].contains(&code);
    let mut name = [0u16; 32];
    // SAFETY: ポインタは呼び出しの間有効なバッファだけを指す。
    let length = unsafe {
        let scan = MapVirtualKeyW(key, MAPVK_VK_TO_VSC_EX);
        let extended = if is_extended || scan & 0xFF00 != 0 {
            1 << 24
        } else {
            0
        };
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
            let controls = create_controls(window, &parts())?;
            let form = Rc::new(Form {
                window,
                bar,
                controls,
                list: Roots::new(GetDlgItem(Some(window), ROOTS)?)?,
                font: Cell::new(HFONT::default()),
                dress: RefCell::new(Dress::new(window, Theme::of(settings.color))),
                google: google::find(),
                roots: RefCell::new(settings.rules.roots.clone()),
                exclusions: RefCell::new(exclusions(&settings.rules)),
                kept: RefCell::default(),
                hotkey: Cell::new(settings.hotkey),
                bar_font: RefCell::new(settings.bar_font.clone()),
                list_font: RefCell::new(settings.list_font.clone()),
            });
            OPEN.set(Some(form.clone()));
            for name in ["フォルダー名", "フォルダーのパス", "拡張子", "ファイル名"]
            {
                form.send(KIND, CB_ADDSTRING, 0, wide(name).as_ptr() as isize);
            }
            form.send(KIND, CB_SETCURSEL, KIND_NAME, 0);
            form.set_text(LOCAL_INTERVAL, &settings.local_interval.to_string());
            form.set_text(OTHER_INTERVAL, &settings.other_interval.to_string());
            form.set_text(VISIBLE_ROWS, &settings.visible_rows.to_string());
            form.set_text(ROW_GAP, &settings.row_gap.to_string());
            form.set_text(SEARCH_DELAY, &settings.search_delay.to_string());
            form.set_text(HOTKEY, &hotkey_text(settings.hotkey));
            form.offer(REFLECT, &REFLECTS, settings.reflect);
            form.offer(COLOR, &COLORS, settings.color);
            form.offer(MONITOR, &MONITORS, settings.monitor);
            form.offer(CLOSE_AFTER, &CLOSES, settings.close_after);
            form.send(
                CLOSE_ON_BLUR,
                BM_SETCHECK,
                settings.close_on_blur as usize,
                0,
            );
            form.send(SHOW_MARKS, BM_SETCHECK, settings.show_marks as usize, 0);
            let _ = EnableWindow(form.control(GOOGLE), form.google.is_some());
            form.show_startup();
            let _ = EnableWindow(form.control(BROWSE), false);
            let _ = SetWindowSubclass(form.control(HOTKEY), Some(hotkey_proc), 0, 0);
            let _ = SetWindowSubclass(form.control(ROOTS), Some(roots_proc), 0, 0);
            form.list.dress(form.dress.borrow().theme());
            form.fit(GetDpiForWindow(window), None);
            form.show_exclusions();
            form.show_status();
            form.show_reflect();
            form.show_fonts();
            Ok(form)
        }
    }

    /// 画面の拡大率に合わせた配置。
    ///
    /// `place` は Windows が勧める位置で、`None` のとき画面の中央とする。
    fn fit(&self, dpi: u32, place: Option<RECT>) {
        let dpi = place_form(self.window, (WIDTH, HEIGHT), dpi, place);
        let height = 15 * dpi as i32 / 96;
        let old = self.font.replace(font("Yu Gothic UI", height, FW_NORMAL));
        move_controls(&self.controls, self.font.get(), dpi);
        self.list.fit(dpi);
        // SAFETY: 自分で作ったフォントを、部品が新しいフォントに替わった後に、1 回だけ破棄する。
        let _ = unsafe { DeleteObject(old.into()) };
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
        window_text(self.control(id)).trim().to_owned()
    }

    /// 一覧の差し替え。
    fn fill(&self, id: i32, lines: impl Iterator<Item = String>) {
        self.send(id, LB_RESETCONTENT, 0, 0);
        for line in lines {
            self.send(id, LB_ADDSTRING, 0, wide(&line).as_ptr() as isize);
        }
    }

    /// 選択肢の表示。
    fn offer<T: PartialEq>(&self, id: i32, choices: &[(T, &str)], now: T) {
        for (at, (choice, name)) in choices.iter().enumerate() {
            self.send(id, CB_ADDSTRING, 0, wide(name).as_ptr() as isize);
            if *choice == now {
                self.send(id, CB_SETCURSEL, at, 0);
            }
        }
    }

    /// 選んだもの。
    fn chosen<T: Copy>(&self, id: i32, choices: &[(T, &str)]) -> T {
        choices[self.send(id, CB_GETCURSEL, 0, 0).max(0) as usize].0
    }

    /// 今の配色への切り替え。
    fn refresh_theme(&self) {
        let theme = Theme::of(self.bar.engine().settings().color);
        if theme != self.dress.borrow().theme() {
            let dress = Dress::new(self.window, theme);
            self.dress.replace(dress);
            self.list.dress(theme);
            google_form::dress(theme);
        }
    }

    /// 検索する場所の表示。
    fn show_roots(&self) {
        let mut rules = Rules::default();
        self.write_rules(&mut rules);
        self.list.show(&rules);
    }

    /// 変更を検知する設定での、更新の間隔の欄の無効化。
    fn show_reflect(&self) {
        let is_used = self.chosen(REFLECT, &REFLECTS) == Reflect::Interval;
        // SAFETY: 自分のウィンドウだけを渡す。
        let _ = unsafe { EnableWindow(self.control(LOCAL_INTERVAL), is_used) };
    }

    /// 自動起動の状態の表示。
    fn show_startup(&self) {
        let state = startup::state(self.bar.name());
        self.send(STARTUP, BM_SETCHECK, (state == State::On) as usize, 0);
        self.set_text(
            STARTUP,
            if state == State::Blocked {
                "Windows の起動時に開始する(&W)：Windows で無効"
            } else {
                "Windows の起動時に開始する(&W)"
            },
        );
    }

    /// 検索バーと一覧のフォントの表示。
    fn show_fonts(&self) {
        for (id, font) in [(BAR_FONT, &self.bar_font), (LIST_FONT, &self.list_font)] {
            let font = font.borrow();
            let size = f64::from(font.size) / 10.0;
            self.set_text(id, &format!("{} {size}pt", font.face));
        }
    }

    /// 選んだフォントの、画面への反映。
    fn set_fonts(&self, bar: Font, list: Font) {
        self.bar_font.replace(bar);
        self.list_font.replace(list);
        self.show_fonts();
        self.set_text(MESSAGE, "「保存」を押すと反映します。");
    }

    /// 除外するものと、それに合わせた検索する場所の表示。
    fn show_exclusions(&self) {
        let line = |exclusion: &Exclusion| match exclusion {
            Exclusion::Name(name) => format!("フォルダー名：{name}"),
            Exclusion::Path(path) => format!("パス：{path}"),
            Exclusion::Extension(extension) => {
                format!("拡張子：.{}", extension.trim_start_matches('.'))
            }
            Exclusion::File(pattern) => format!("ファイル名：{pattern}"),
        };
        self.fill(EXCLUSIONS, self.exclusions.borrow().iter().map(line));
        self.show_roots();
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
        let kind = self.send(KIND, CB_GETCURSEL, 0, 0) as usize;
        typed_exclusion(kind, &window_text(self.control(TEXT)))
    }

    /// 入力中の除外で減る件数の表示。
    fn show_count(&self) {
        let text = match self.typed() {
            Some(typed) => format!(
                "追加すると {} 件減ります。",
                grouped(self.bar.engine().count(&typed))
            ),
            None if self.send(KIND, CB_GETCURSEL, 0, 0) as usize == KIND_FILE => {
                "例：~$*（* はどんな文字にも当てはまる）".to_owned()
            }
            None => String::new(),
        };
        self.set_text(COUNT, &text);
    }

    /// 入力中の除外の、一覧への追加。
    fn add_exclusion(&self) {
        let Some(typed) = self.typed() else { return };
        let problem = match &typed {
            Exclusion::Name(name) if name.contains(['\\', '/']) => {
                Some("フォルダー名に「\\」と「/」は使えません。")
            }
            Exclusion::File(pattern) if pattern.contains(['\\', '/']) => {
                Some("ファイル名に「\\」と「/」は使えません。")
            }
            Exclusion::Name(name) if name.contains('*') => {
                Some("フォルダー名に「*」は使えません。")
            }
            Exclusion::Extension(extension) if extension.contains('/') => {
                Some("拡張子に「/」は使えません。")
            }
            Exclusion::Extension(extension) if extension.contains(['.', '*', '\\']) => {
                Some("「*.tar.gz」は種類「ファイル名」で指定します。")
            }
            Exclusion::Path(path) if !is_full_path(path) => {
                Some("パスは「C:\\Users」のように、ドライブから書いてください。")
            }
            Exclusion::Path(path) if path.contains('*') => Some("パスに「*」は使えません。"),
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

    /// 範囲の決まった数の読み取り。範囲外なら、`what` を添えて画面に示す。
    fn number(&self, id: i32, what: &str, range: RangeInclusive<u32>) -> Option<u32> {
        let number = self.text(id).parse().ok().filter(|n| range.contains(n));
        if number.is_none() {
            let (least, most) = (range.start(), range.end());
            self.set_text(
                MESSAGE,
                &format!("{what}は {least}〜{most} の数字にしてください。"),
            );
        }
        number
    }

    /// 選択中の場所だけの更新。
    fn update_place(&self) {
        let selected = usize::try_from(self.send(ROOTS, LB_GETCURSEL, 0, 0)).ok();
        let place = selected.and_then(|at| self.roots.borrow().get(at).cloned());
        let idle = selected.and_then(|at| self.list.reason(at));
        let text = match place {
            _ if idle.is_some() => idle.unwrap_or_default(),
            None => "更新する場所を、一覧から選んでください。".to_owned(),
            Some(place)
                if !self
                    .bar
                    .engine()
                    .settings()
                    .rules
                    .active_roots()
                    .contains(&&place) =>
            {
                "まだ保存していない場所です。先に「保存」を押してください。".to_owned()
            }
            Some(place) => {
                self.bar.engine().update_place(&place);
                format!("「{place}」の更新を始めました。")
            }
        };
        self.set_text(MESSAGE, &text);
    }

    /// Google ドライブのうち検索するものを選ぶ画面の表示。
    fn choose_google(&self) {
        let Some(drive) = self.google.clone() else {
            return;
        };
        let names = match google::shared_drives(&drive) {
            Ok(names) => names,
            Err(e) => {
                self.set_text(MESSAGE, &format!("共有ドライブの一覧を取れません：{e}"));
                return;
            }
        };
        let mut rules = self.bar.engine().settings().rules;
        self.write_rules(&mut rules);
        let known = rules.folder_paths.clone();
        let before = Choice::read(&rules, &drive, names);
        let theme = self.dress.borrow().theme();
        let opened = google_form::open(
            self.window,
            theme,
            before.clone(),
            Box::new(move |choice| {
                let Some(form) = current().filter(|_| choice != before) else {
                    return;
                };
                let mut rules = form.bar.engine().settings().rules;
                form.write_rules(&mut rules);
                let added: Vec<String> = rules
                    .folder_paths
                    .iter()
                    .filter(|path| !known.contains(path))
                    .cloned()
                    .collect();
                choice.write(&mut rules, &drive);
                for path in added {
                    if !rules.folder_paths.contains(&path) {
                        rules.folder_paths.push(path);
                    }
                }
                form.roots.replace(rules.roots.clone());
                form.exclusions.replace(exclusions(&rules));
                form.show_exclusions();
                form.set_text(MESSAGE, "「保存」を押すと反映します。");
            }),
        );
        if let Err(e) = opened {
            self.set_text(MESSAGE, &format!("画面を開けません：{e}"));
        }
    }

    /// 画面の一覧の、指定への書き込み。
    fn write_rules(&self, rules: &mut Rules) {
        rules.roots = self.roots.borrow().clone();
        rules.folder_names.clear();
        rules.folder_paths.clear();
        rules.extensions.clear();
        rules.file_names.clear();
        for exclusion in &*self.exclusions.borrow() {
            match exclusion.clone() {
                Exclusion::Name(name) => rules.folder_names.push(name),
                Exclusion::Path(path) => rules.folder_paths.push(path),
                Exclusion::Extension(extension) => rules.extensions.push(extension),
                Exclusion::File(pattern) => rules.file_names.push(pattern),
            }
        }
    }

    /// 設定の保存と反映。
    fn save(&self) {
        let minutes = SHORTEST_INTERVAL..=LONGEST_INTERVAL;
        let reflect = self.chosen(REFLECT, &REFLECTS);
        let local_interval = match reflect {
            Reflect::Detect => Some(self.bar.engine().settings().local_interval),
            Reflect::Interval => self.number(LOCAL_INTERVAL, "更新の間隔", minutes.clone()),
        };
        let Some(local_interval) = local_interval else {
            return;
        };
        let Some(other_interval) = self.number(OTHER_INTERVAL, "更新の間隔", minutes) else {
            return;
        };
        let rows = FEWEST_ROWS..=MOST_ROWS;
        let Some(visible_rows) = self.number(VISIBLE_ROWS, "見せる結果の件数", rows) else {
            return;
        };
        let Some(row_gap) = self.number(ROW_GAP, "結果どうしの隙間の広さ", 0..=WIDEST_GAP)
        else {
            return;
        };
        let delays = 0..=LONGEST_DELAY;
        let Some(search_delay) = self.number(SEARCH_DELAY, "検索を始めるまでの時間", delays)
        else {
            return;
        };
        let mut settings = Settings {
            reflect,
            local_interval,
            other_interval,
            visible_rows,
            row_gap,
            search_delay,
            color: self.chosen(COLOR, &COLORS),
            monitor: self.chosen(MONITOR, &MONITORS),
            close_after: self.chosen(CLOSE_AFTER, &CLOSES),
            close_on_blur: self.send(CLOSE_ON_BLUR, BM_GETCHECK, 0, 0) == 1,
            show_marks: self.send(SHOW_MARKS, BM_GETCHECK, 0, 0) == 1,
            hotkey: self.hotkey.get(),
            bar_font: self.bar_font.borrow().clone(),
            list_font: self.list_font.borrow().clone(),
            ..self.bar.engine().settings()
        };
        self.write_rules(&mut settings.rules);
        let start = self.send(STARTUP, BM_GETCHECK, 0, 0) == 1;
        let saved = self.bar.engine().apply(settings).map(|()| {
            if start == (startup::state(self.bar.name()) == State::On) {
                Ok(())
            } else {
                startup::set(self.bar.name(), start)
            }
        });
        if saved.is_ok() {
            self.show_startup();
        }
        self.set_text(MESSAGE, &saved_text(saved));
        self.bar.use_hotkey(self.bar.engine().settings().hotkey);
        // SAFETY: 引数を取らず、フォーカスのある部品を返すだけである。
        if unsafe { GetFocus() } == self.control(HOTKEY) {
            self.bar.suspend_hotkey();
        }
        self.bar.settings_changed();
        self.refresh_theme();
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
                self.set_text(MESSAGE, "すべての場所の更新を始めました。");
            }
            (UPDATE_PLACE, BN_CLICKED) => self.update_place(),
            (GOOGLE, BN_CLICKED) => self.choose_google(),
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
            (REFLECT, CBN_SELCHANGE) => self.show_reflect(),
            (BAR_FONT_CHANGE, BN_CLICKED) => {
                let (bar, list) = (
                    self.bar_font.borrow().clone(),
                    self.list_font.borrow().clone(),
                );
                if let Some(bar) = pick_font(self.window, &bar, BAR_SIZES) {
                    self.set_fonts(bar, list);
                }
            }
            (LIST_FONT_CHANGE, BN_CLICKED) => {
                let (bar, list) = (
                    self.bar_font.borrow().clone(),
                    self.list_font.borrow().clone(),
                );
                if let Some(list) = pick_font(self.window, &list, LIST_SIZES) {
                    self.set_fonts(bar, list);
                }
            }
            (FONT_RESET, BN_CLICKED) => self.set_fonts(Font::bar(), Font::list()),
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

/// 部品の種類、文字列、番号、形式と、拡大率 100% での左、上、幅、高さ。
pub type Part = (PCWSTR, &'static str, i32, i32, i32, i32, i32, i32);

/// 設定画面の部品。
fn parts() -> Vec<Part> {
    const LIST: i32 = LBS_NOTIFY | LBS_NOINTEGRALHEIGHT | WS_VSCROLL.0 as i32 | WS_BORDER.0 as i32;
    const OWN: i32 = LIST | LBS_OWNERDRAWFIXED | LBS_HASSTRINGS;
    const FIELD: i32 = ES_AUTOHSCROLL | WS_BORDER.0 as i32;
    const NUMBER: i32 = FIELD | ES_NUMBER | TAB;
    const KEY: i32 = FIELD | ES_READONLY | TAB;
    const LINES: i32 = ES_MULTILINE | ES_READONLY | WS_VSCROLL.0 as i32;
    const NO_PREFIX: i32 = SS_NOPREFIX.0 as i32;
    const VALUE: i32 = NO_PREFIX | SS_ENDELLIPSIS.0 as i32;
    const CHOICE: i32 = CBS_DROPDOWNLIST | TAB;
    const CHECK: i32 = BS_AUTOCHECKBOX | TAB;
    const TAB: i32 = WS_TABSTOP.0 as i32;
    let edit = w!("EDIT");
    let button = w!("BUTTON");
    let label = w!("STATIC");
    let list = w!("LISTBOX");
    let combo = w!("COMBOBOX");
    vec![
        (label, "検索する場所", LABEL, 0, 20, 14, 330, 22),
        (list, "", ROOTS, OWN | TAB, 20, 38, 330, 102),
        (button, "追加(&A)...", ROOT_ADD, TAB, 362, 38, 158, 30),
        (button, "外す(&R)", ROOT_REMOVE, TAB, 362, 74, 158, 30),
        (
            button,
            "Google ドライブ(&G)...",
            GOOGLE,
            TAB,
            362,
            110,
            158,
            30,
        ),
        (edit, "", STATUS, LINES, 20, 152, 330, 66),
        (
            button,
            "選んだ場所を更新(&P)",
            UPDATE_PLACE,
            TAB,
            362,
            152,
            158,
            30,
        ),
        (button, "すべて更新(&U)", UPDATE, TAB, 362, 188, 158, 30),
        (
            label,
            "除外するもの（アプリは除外しません）",
            LABEL,
            0,
            20,
            234,
            500,
            22,
        ),
        (list, "", EXCLUSIONS, LIST | TAB, 20, 258, 330, 116),
        (button, "外す(&D)", EXCLUSION_REMOVE, TAB, 362, 258, 158, 30),
        (combo, "", KIND, CHOICE, 20, 386, 130, 160),
        (edit, "", TEXT, FIELD | TAB, 158, 386, 192, 27),
        (button, "追加(&E)", EXCLUSION_ADD, TAB, 362, 384, 158, 30),
        (button, "参照(&B)...", BROWSE, TAB, 362, 420, 158, 30),
        (label, "", COUNT, NO_PREFIX, 20, 422, 330, 22),
        (label, "固定ドライブの変更", LABEL, 0, 556, 18, 190, 22),
        (combo, "", REFLECT, CHOICE, 750, 14, 170, 160),
        (
            label,
            "固定ドライブ（C: など）の更新の間隔",
            LABEL,
            0,
            556,
            54,
            270,
            22,
        ),
        (edit, "", LOCAL_INTERVAL, NUMBER, 830, 50, 60, 27),
        (label, "分", LABEL, 0, 896, 54, 30, 22),
        (
            label,
            "ほかのドライブ（G: など）の更新の間隔",
            LABEL,
            0,
            556,
            90,
            270,
            22,
        ),
        (edit, "", OTHER_INTERVAL, NUMBER, 830, 86, 60, 27),
        (label, "分", LABEL, 0, 896, 90, 30, 22),
        (
            label,
            "スクロールせずに見せる結果の件数",
            LABEL,
            0,
            556,
            126,
            270,
            22,
        ),
        (edit, "", VISIBLE_ROWS, NUMBER, 830, 122, 60, 27),
        (label, "件", LABEL, 0, 896, 126, 30, 22),
        (label, "結果どうしの隙間の広さ", LABEL, 0, 556, 162, 270, 22),
        (edit, "", ROW_GAP, NUMBER, 830, 158, 60, 27),
        (label, "px", LABEL, 0, 896, 162, 30, 22),
        (
            label,
            "入力してから検索を始めるまでの時間",
            LABEL,
            0,
            556,
            198,
            270,
            22,
        ),
        (edit, "", SEARCH_DELAY, NUMBER, 830, 194, 60, 27),
        (label, "ms", LABEL, 0, 896, 198, 30, 22),
        (
            label,
            "開くキー（欄を選んで押す）",
            LABEL,
            0,
            556,
            242,
            190,
            22,
        ),
        (edit, "", HOTKEY, KEY, 750, 238, 170, 27),
        (label, "画面の色", LABEL, 0, 556, 278, 190, 22),
        (combo, "", COLOR, CHOICE, 750, 274, 170, 160),
        (label, "検索バーを出すモニタ", LABEL, 0, 556, 314, 190, 22),
        (combo, "", MONITOR, CHOICE, 750, 310, 170, 160),
        (
            label,
            "結果を操作した後の検索バー",
            LABEL,
            0,
            556,
            350,
            190,
            22,
        ),
        (combo, "", CLOSE_AFTER, CHOICE, 750, 346, 170, 160),
        (
            button,
            "ほかのウィンドウに移ったら検索バーを閉じる(&F)",
            CLOSE_ON_BLUR,
            CHECK,
            556,
            388,
            364,
            26,
        ),
        (button, "", STARTUP, CHECK, 556, 420, 364, 26),
        (
            button,
            "検索条件の下に「除く」を表示する(&M)",
            SHOW_MARKS,
            CHECK,
            556,
            452,
            364,
            26,
        ),
        (label, "検索バーのフォント", LABEL, 0, 556, 490, 128, 22),
        (label, "", BAR_FONT, VALUE, 686, 490, 146, 22),
        (
            button,
            "変更(&H)...",
            BAR_FONT_CHANGE,
            TAB,
            836,
            486,
            84,
            30,
        ),
        (label, "一覧のフォント", LABEL, 0, 556, 524, 128, 22),
        (label, "", LIST_FONT, VALUE, 686, 524, 146, 22),
        (
            button,
            "変更(&L)...",
            LIST_FONT_CHANGE,
            TAB,
            836,
            520,
            84,
            30,
        ),
        (
            button,
            "フォントを初期値に戻す(&I)",
            FONT_RESET,
            TAB,
            692,
            554,
            228,
            30,
        ),
        (label, "", MESSAGE, NO_PREFIX, 20, 596, 640, 40),
        (
            button,
            "保存(&S)",
            OK,
            BS_DEFPUSHBUTTON | TAB,
            692,
            594,
            108,
            32,
        ),
        (button, "閉じる", CANCEL, TAB, 812, 594, 108, 32),
    ]
}

/// 部品の作成。
///
/// 返す位置は、拡大率 100% での左、上、幅、高さとする。
pub fn create_controls(window: HWND, parts: &[Part]) -> Result<Vec<(HWND, RECT)>> {
    parts
        .iter()
        .map(|&(class, text, id, style, left, top, width, height)| {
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

/// 作業領域に収まる大きさでの、画面の配置。中の部品に使う拡大率を返す。
///
/// `size` は拡大率 100% での中身の幅と高さ、`place` は Windows が勧める位置とする。
/// `place` がないときは、持ち主の画面の中央に置き、持ち主がなければ作業領域の中央に置く。
pub fn place_form(window: HWND, size: (i32, i32), dpi: u32, place: Option<RECT>) -> u32 {
    // SAFETY: 自分のウィンドウと、呼び出しの間有効な受け取り先だけを渡す。
    unsafe {
        let owner = GetWindow(window, GW_OWNER).ok();
        let near = owner.filter(|_| place.is_none()).unwrap_or(window);
        let mut info = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        let monitor = MonitorFromWindow(near, MONITOR_DEFAULTTONEAREST);
        let _ = GetMonitorInfoW(monitor, &mut info);
        let work = info.rcWork;
        let mut around = work;
        if let Some(owner) = owner {
            let _ = GetWindowRect(owner, &mut around);
        }
        let mut frame = RECT::default();
        let style = WINDOW_STYLE(GetWindowLongW(window, GWL_STYLE) as u32);
        let extended = WINDOW_EX_STYLE(GetWindowLongW(window, GWL_EXSTYLE) as u32);
        let _ = AdjustWindowRectExForDpi(&mut frame, style, false, extended, dpi);
        let (side, above) = (frame.right - frame.left, frame.bottom - frame.top);
        let room = (
            work.right - work.left - side,
            work.bottom - work.top - above,
        );
        let fitted = fitting_dpi(dpi, size, room);
        let width = size.0 * fitted as i32 / 96 + side;
        let height = size.1 * fitted as i32 / 96 + above;
        let (mut x, mut y) = match place {
            Some(place) => (place.left, place.top),
            None => (
                (around.left + around.right - width) / 2,
                (around.top + around.bottom - height) / 2,
            ),
        };
        if place.is_none() || fitted < dpi {
            x = x.min(work.right - width).max(work.left);
            y = y.min(work.bottom - height).max(work.top);
        }
        let flags = SWP_NOZORDER | SWP_NOACTIVATE;
        let _ = SetWindowPos(window, None, x, y, width, height, flags);
        fitted
    }
}

/// 拡大率 100% で `size` の中身が `room` に収まる、`dpi` 以下で最大の拡大率。
fn fitting_dpi(dpi: u32, size: (i32, i32), room: (i32, i32)) -> u32 {
    let most = (room.0 * 96 / size.0).min(room.1 * 96 / size.1);
    dpi.min(most.max(1) as u32)
}

/// 拡大率に合わせた、部品の文字と位置の変更。
pub fn move_controls(controls: &[(HWND, RECT)], font: HFONT, dpi: u32) {
    let scale = |length: i32| length * dpi as i32 / 96;
    for (control, area) in controls {
        // SAFETY: 自分の部品と、呼び出し元が持つフォントだけを渡す。
        unsafe {
            SendMessageW(*control, WM_SETFONT, Some(WPARAM(font.0 as usize)), None);
            let _ = MoveWindow(
                *control,
                scale(area.left),
                scale(area.top),
                scale(area.right),
                scale(area.bottom),
                true,
            );
        }
    }
}

/// 種類 `kind` の欄に入力した文字列が表す除外。
fn typed_exclusion(kind: usize, text: &str) -> Option<Exclusion> {
    let text = text.trim_matches(' ').trim_end_matches('\\');
    if text.is_empty() {
        return None;
    }
    match kind {
        KIND_NAME => Some(Exclusion::Name(text.to_owned())),
        KIND_PATH => {
            let path = full_path(text).unwrap_or_else(|| text.to_owned());
            Some(Exclusion::Path(path))
        }
        KIND_FILE => Some(Exclusion::File(text.to_owned())),
        _ => {
            let extension = text.trim_start_matches('.');
            (!extension.is_empty()).then(|| Exclusion::Extension(extension.to_owned()))
        }
    }
}

/// 設定にある除外の一覧。
fn exclusions(rules: &Rules) -> Vec<Exclusion> {
    let names = rules.folder_names.iter().cloned().map(Exclusion::Name);
    let paths = rules.folder_paths.iter().cloned().map(Exclusion::Path);
    names
        .chain(paths)
        .chain(rules.extensions.iter().cloned().map(Exclusion::Extension))
        .chain(rules.file_names.iter().cloned().map(Exclusion::File))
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

/// 区切りを 1 つずつの「\」にそろえたパス。ドライブから始まらない場合は `None`。
fn full_path(text: &str) -> Option<String> {
    let path = text.replace('/', "\\");
    is_full_path(&path).then(|| {
        let parts: Vec<&str> = path.split('\\').filter(|part| !part.is_empty()).collect();
        parts.join("\\")
    })
}

/// 保存の結果を示す文。
///
/// `saved` の内側は、保存した後の、自動起動の変更の結果とする。
fn saved_text(saved: io::Result<io::Result<()>>) -> String {
    match saved {
        Ok(Ok(())) => "保存しました。".to_owned(),
        Ok(Err(e)) => format!("設定は保存しましたが、自動起動は変更できません：{e}"),
        Err(e) => format!("保存できません：{e}"),
    }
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
        let colored = form.dress.borrow().handle(window, message, wparam, lparam);
        if let Some(result) = colored {
            return result;
        }
        match message {
            WM_SETTINGCHANGE => form.refresh_theme(),
            WM_COMMAND => {
                form.command(wparam.0 as i16 as i32, wparam.0 as u32 >> 16);
                return LRESULT(0);
            }
            WM_DRAWITEM if wparam.0 as i32 == ROOTS => {
                let theme = form.dress.borrow().theme();
                // SAFETY: Windows は、このメッセージで有効な構造体を渡す。
                form.list
                    .draw(unsafe { &*(lparam.0 as *const DRAWITEMSTRUCT) }, theme);
                return LRESULT(1);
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

/// 検索する場所の一覧のメッセージの処理。
unsafe extern "system" fn roots_proc(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    _: usize,
    _: usize,
) -> LRESULT {
    if message == WM_MOUSEMOVE
        && let Some(form) = current()
    {
        form.list.hover(POINT {
            x: lparam.0 as i16 as i32,
            y: (lparam.0 >> 16) as i16 as i32,
        });
    }
    // SAFETY: 受け取った引数をそのまま渡す。
    unsafe { DefSubclassProc(window, message, wparam, lparam) }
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
    fn names_hotkeys() {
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
        for (key, name) in [
            (VK_LEFT, "Left"),
            (VK_DELETE, "Delete"),
            (VK_NUMLOCK, "Num Lock"),
            (VK_PAUSE, "Pause"),
        ] {
            assert_eq!(key_text(key.0.into()), name);
        }
    }

    #[test]
    fn set_21_shrinks_only_a_form_larger_than_the_work_area() {
        let size = (WIDTH, HEIGHT);
        assert_eq!(fitting_dpi(96, size, (1900, 1000)), 96);
        assert_eq!(fitting_dpi(96, size, (WIDTH, HEIGHT)), 96);
        for (dpi, room) in [(120, (1350, 680)), (168, (1900, 980)), (192, (1200, 1500))] {
            let fitted = fitting_dpi(dpi, size, room);
            let fits =
                |dpi: u32| size.0 * dpi as i32 <= room.0 * 96 && size.1 * dpi as i32 <= room.1 * 96;
            assert!(fits(fitted) && !fits(fitted + 1) && fitted < dpi, "{dpi}");
        }
    }

    #[test]
    fn groups_digits() {
        assert_eq!(
            [0, 999, 1000, 1234567].map(grouped),
            ["0", "999", "1,000", "1,234,567"]
        );
    }

    #[test]
    fn set_18_a_failed_startup_change_is_not_a_failed_save() {
        let refused = || io::Error::other("理由");
        assert_eq!(saved_text(Ok(Ok(()))), "保存しました。");
        assert_eq!(saved_text(Err(refused())), "保存できません：理由");
        assert_eq!(
            saved_text(Ok(Err(refused()))),
            "設定は保存しましたが、自動起動は変更できません：理由"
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
    fn exc_14_keeps_full_width_spaces_around_a_name() {
        let name = |text: &str| typed_exclusion(KIND_NAME, text);
        assert_eq!(
            name("  \u{3000}資料\u{3000} "),
            Some(Exclusion::Name("\u{3000}資料\u{3000}".into()))
        );
        assert_eq!(name(" 資料 "), Some(Exclusion::Name("資料".into())));
        assert_eq!(name("   "), None);
        assert_eq!(
            typed_exclusion(KIND_PATH, " C:\\\u{3000}資料\u{3000}\\ "),
            Some(Exclusion::Path("C:\\\u{3000}資料\u{3000}".into()))
        );
        assert_eq!(
            typed_exclusion(KIND_FILE, " \u{3000}*.txt "),
            Some(Exclusion::File("\u{3000}*.txt".into()))
        );
    }

    #[test]
    fn accepts_only_paths_with_a_drive() {
        assert!(is_full_path("C:\\Users") && is_full_path("D:"));
        assert!(
            !is_full_path("\\\\server\\share")
                && !is_full_path("Users")
                && !is_full_path("C:Users")
        );
    }

    #[test]
    fn exc_6_treats_repeated_separators_as_one() {
        let same = |text: &str, path: &str| assert_eq!(full_path(text).as_deref(), Some(path));
        same("C:\\\\Users\\\\foo", "C:\\Users\\foo");
        same("C:/work//log/", "C:\\work\\log");
        same("D:", "D:");
        assert_eq!(full_path("\\\\server\\share"), None);
        assert_eq!(full_path("Users//foo"), None);
    }
}

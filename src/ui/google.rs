//! Google ドライブのうち、検索の対象にするものを選ぶ画面。

use crate::ui::dress::Dress;
use crate::ui::settings::{Part, create_controls, move_controls};
use crate::ui::theme::Theme;
use crate::ui::{theme::font, wide};
use alcedo::google::Choice;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Controls::*;
use windows::Win32::UI::HiDpi::{AdjustWindowRectExForDpi, GetDpiForWindow};
use windows::Win32::UI::Input::KeyboardAndMouse::EnableWindow;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{PCWSTR, PWSTR, Result, w};

const CLASS: PCWSTR = w!("alcedo-google");
const WIDTH: i32 = 480;
const HEIGHT: i32 = 520;
const STYLE: WINDOW_STYLE = WINDOW_STYLE(WS_POPUP.0 | WS_CAPTION.0 | WS_SYSMENU.0);

const MY_DRIVE: i32 = 40;
const AUTOMATIC: i32 = 41;
const SHARED: i32 = 42;
const NOTE: i32 = 43;
const OK: i32 = IDOK.0;
const CANCEL: i32 = IDCANCEL.0;

const CHECKED: isize = 2 << 12;
const UNCHECKED: isize = 1 << 12;

thread_local! {
    static OPEN: RefCell<Option<Rc<Form>>> = const { RefCell::new(None) };
}

/// 選び終えたときの処理。
type Done = Box<dyn FnOnce(Choice)>;

/// 開いている画面。
struct Form {
    window: HWND,
    owner: HWND,
    controls: Vec<(HWND, RECT)>,
    font: Cell<HFONT>,
    dress: RefCell<Dress>,
    choice: RefCell<Choice>,
    done: Cell<Option<Done>>,
}

/// 画面の表示。
///
/// 閉じるまで `owner` を操作できなくし、利用者が決めたときだけ `done` を呼ぶ。
pub fn open(owner: HWND, theme: Theme, choice: Choice, done: Done) -> Result<()> {
    let form = Form::create(owner, theme, choice, done)?;
    // SAFETY: 自分のウィンドウだけを渡す。
    unsafe {
        let _ = EnableWindow(owner, false);
        let _ = ShowWindow(form.window, SW_SHOWNORMAL);
    }
    Ok(())
}

/// 開いている画面の配色の変更。
pub fn dress(theme: Theme) {
    if let Some(form) = current() {
        let dress = Dress::new(form.window, theme);
        form.dress.replace(dress);
    }
}

/// キー操作（Tab での移動など）の処理。処理したとき `true` を返す。
pub fn handles(message: &MSG) -> bool {
    // SAFETY: 自分のウィンドウと、呼び出しの間有効なメッセージを渡す。
    current().is_some_and(|form| unsafe { IsDialogMessageW(form.window, message) }.as_bool())
}

/// 開いている画面の取得。
fn current() -> Option<Rc<Form>> {
    OPEN.with_borrow(Clone::clone)
}

impl Form {
    /// 画面の作成。
    fn create(owner: HWND, theme: Theme, choice: Choice, done: Done) -> Result<Rc<Form>> {
        const TAB: i32 = WS_TABSTOP.0 as i32;
        const LIST: i32 = (LVS_REPORT | LVS_NOCOLUMNHEADER | LVS_SINGLESEL | LVS_SHOWSELALWAYS)
            as i32
            | WS_BORDER.0 as i32
            | TAB;
        let button = w!("BUTTON");
        let label = w!("STATIC");
        let parts: [Part; 7] = [
            (
                button,
                "マイドライブを検索する(&M)",
                MY_DRIVE,
                BS_AUTOCHECKBOX | TAB,
                20,
                16,
                440,
                26,
            ),
            (
                button,
                "新しい共有ドライブも自動で検索する(&N)",
                AUTOMATIC,
                BS_AUTOCHECKBOX | TAB,
                20,
                46,
                440,
                26,
            ),
            (label, "検索する共有ドライブ", -1, 0, 20, 86, 440, 22),
            (
                WC_LISTVIEWW,
                "検索する共有ドライブ",
                SHARED,
                LIST,
                20,
                110,
                440,
                300,
            ),
            (label, "", NOTE, 0, 20, 418, 440, 44),
            (
                button,
                "決定(&O)",
                OK,
                BS_DEFPUSHBUTTON | TAB,
                232,
                472,
                108,
                32,
            ),
            (button, "キャンセル", CANCEL, TAB, 352, 472, 108, 32),
        ];
        // SAFETY: このスレッドのウィンドウだけを作り、文字列は呼び出しの間有効である。
        unsafe {
            let classes = INITCOMMONCONTROLSEX {
                dwSize: size_of::<INITCOMMONCONTROLSEX>() as u32,
                dwICC: ICC_LISTVIEW_CLASSES,
            };
            let _ = InitCommonControlsEx(&classes);
            let instance = GetModuleHandleW(None)?;
            let class = WNDCLASSEXW {
                cbSize: size_of::<WNDCLASSEXW>() as u32,
                lpfnWndProc: Some(window_proc),
                hInstance: instance.into(),
                hCursor: LoadCursorW(None, IDC_ARROW)?,
                lpszClassName: CLASS,
                ..Default::default()
            };
            RegisterClassExW(&class);
            let window = CreateWindowExW(
                WS_EX_CONTROLPARENT | WS_EX_DLGMODALFRAME,
                CLASS,
                w!("Google ドライブ"),
                STYLE,
                0,
                0,
                0,
                0,
                Some(owner),
                None,
                Some(instance.into()),
                None,
            )?;
            let controls = create_controls(window, &parts)?;
            let list = GetDlgItem(Some(window), SHARED)?;
            let checks = LVS_EX_CHECKBOXES | LVS_EX_DOUBLEBUFFER;
            SendMessageW(
                list,
                LVM_SETEXTENDEDLISTVIEWSTYLE,
                None,
                Some(LPARAM(checks as isize)),
            );
            let form = Rc::new(Form {
                window,
                owner,
                controls,
                font: Cell::default(),
                dress: RefCell::new(Dress::new(window, theme)),
                choice: RefCell::new(choice),
                done: Cell::new(Some(done)),
            });
            form.fill();
            form.fit(GetDpiForWindow(owner), None);
            // 配置の途中で届く WM_DPICHANGED を受けないように、登録は配置の後にする。
            OPEN.set(Some(form.clone()));
            Ok(form)
        }
    }

    /// 拡大率に合わせた、画面、文字、部品の大きさの反映。
    ///
    /// `place` がなければ、元の画面の中央に置く。
    fn fit(&self, dpi: u32, place: Option<RECT>) {
        let scale = |length: i32| length * dpi as i32 / 96;
        let mut frame = RECT {
            right: scale(WIDTH),
            bottom: scale(HEIGHT),
            ..Default::default()
        };
        // SAFETY: 自分のウィンドウと、呼び出しの間有効な受け取り先だけを渡し、
        // 古いフォントは部品が新しいフォントに替わった後に破棄する。
        unsafe {
            let _ = AdjustWindowRectExForDpi(&mut frame, STYLE, false, WS_EX_DLGMODALFRAME, dpi);
            let place = place.unwrap_or_else(|| {
                let mut around = RECT::default();
                let _ = GetWindowRect(self.owner, &mut around);
                let (width, height) = (frame.right - frame.left, frame.bottom - frame.top);
                let left = (around.left + around.right - width) / 2;
                let top = (around.top + around.bottom - height) / 2;
                RECT {
                    left,
                    top,
                    right: left + width,
                    bottom: top + height,
                }
            });
            let _ = SetWindowPos(
                self.window,
                None,
                place.left,
                place.top,
                place.right - place.left,
                place.bottom - place.top,
                SWP_NOZORDER | SWP_NOACTIVATE,
            );
            let old = self
                .font
                .replace(font("Yu Gothic UI", scale(15), FW_NORMAL));
            move_controls(&self.controls, self.font.get(), dpi);
            self.send(SHARED, LVM_SETCOLUMNWIDTH, 0, scale(410) as isize);
            if !old.is_invalid() {
                let _ = DeleteObject(old.into());
            }
        }
    }

    /// 部品へのメッセージの送信。
    fn send(&self, id: i32, message: u32, wparam: usize, lparam: isize) -> isize {
        // SAFETY: 呼び出し元は、数値か、呼び出しの間有効な値のポインタだけを渡す。
        unsafe {
            let control = GetDlgItem(Some(self.window), id).unwrap_or_default();
            SendMessageW(control, message, Some(WPARAM(wparam)), Some(LPARAM(lparam)))
        }
        .0
    }

    /// 今の選択の表示。
    fn fill(&self) {
        let column = LVCOLUMNW::default();
        self.send(SHARED, LVM_INSERTCOLUMNW, 0, &raw const column as isize);
        let choice = self.choice.borrow();
        for (at, (name, _)) in choice.shared.iter().enumerate() {
            let mut name = wide(name);
            let item = LVITEMW {
                mask: LVIF_TEXT,
                iItem: at as i32,
                pszText: PWSTR(name.as_mut_ptr()),
                ..Default::default()
            };
            self.send(SHARED, LVM_INSERTITEMW, 0, &raw const item as isize);
        }
        self.send(MY_DRIVE, BM_SETCHECK, choice.my_drive as usize, 0);
        self.send(AUTOMATIC, BM_SETCHECK, choice.automatic as usize, 0);
        drop(choice);
        self.show_checks();
    }

    /// 共有ドライブのチェックと、選び方の説明の表示。
    fn show_checks(&self) {
        let choice = self.choice.borrow();
        for (at, (_, on)) in choice.shared.iter().enumerate() {
            let state = LVITEMW {
                state: LIST_VIEW_ITEM_STATE_FLAGS(if *on { CHECKED } else { UNCHECKED } as u32),
                stateMask: LVIS_STATEIMAGEMASK,
                ..Default::default()
            };
            self.send(SHARED, LVM_SETITEMSTATE, at, &raw const state as isize);
        }
        let note = if choice.shared.is_empty() {
            "共有ドライブがありません。"
        } else if choice.automatic {
            "チェックを外したものだけを除外します。後から増えた共有ドライブも、自動で検索します。"
        } else {
            "チェックを付けたものだけを検索します。"
        };
        self.send(NOTE, WM_SETTEXT, 0, wide(note).as_ptr() as isize);
    }

    /// 画面のチェックの読み取り。
    fn read_checks(&self) {
        let mut choice = self.choice.borrow_mut();
        choice.my_drive = self.send(MY_DRIVE, BM_GETCHECK, 0, 0) == 1;
        for (at, (_, on)) in choice.shared.iter_mut().enumerate() {
            let mask = LVIS_STATEIMAGEMASK.0 as isize;
            *on = self.send(SHARED, LVM_GETITEMSTATE, at, mask) == CHECKED;
        }
    }

    /// 部品の操作の処理。
    fn command(&self, id: i32) {
        match id {
            AUTOMATIC => {
                self.read_checks();
                let automatic = self.send(AUTOMATIC, BM_GETCHECK, 0, 0) == 1;
                self.choice.borrow_mut().set_automatic(automatic);
                self.show_checks();
            }
            OK => {
                self.read_checks();
                if let Some(done) = self.done.take() {
                    done(self.choice.borrow().clone());
                }
                self.close();
            }
            CANCEL => self.close(),
            _ => {}
        }
    }

    /// 画面を閉じる処理。
    fn close(&self) {
        // SAFETY: 自分のウィンドウだけを渡す。元の画面は、前に出せるように先に戻す。
        unsafe {
            let _ = EnableWindow(self.owner, true);
            let _ = DestroyWindow(self.window);
        }
    }
}

/// 画面のメッセージの処理。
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
            WM_DPICHANGED => {
                // SAFETY: WM_DPICHANGED の lparam は、呼び出しの間有効な RECT を指す。
                let place = unsafe { *(lparam.0 as *const RECT) };
                form.fit(wparam.0 as u32 & 0xFFFF, Some(place));
                return LRESULT(0);
            }
            WM_COMMAND if wparam.0 as u32 >> 16 == BN_CLICKED => {
                form.command(wparam.0 as i16 as i32);
                return LRESULT(0);
            }
            WM_CLOSE => {
                form.close();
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

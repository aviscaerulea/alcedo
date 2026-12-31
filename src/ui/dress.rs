//! 部品を並べた画面の配色。

use crate::ui::theme::Theme;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{DWMWA_USE_IMMERSIVE_DARK_MODE, DwmSetWindowAttribute};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::UI::Controls::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{BOOL, w};

/// 1 つの画面に使う配色。
pub struct Dress {
    theme: Theme,
    background: HBRUSH,
    field: HBRUSH,
}

impl Dress {
    /// 画面とその部品への適用。
    pub fn new(window: HWND, theme: Theme) -> Self {
        // SAFETY: 自分のウィンドウと、呼び出しの間有効な値だけを渡す。
        unsafe {
            let dark = BOOL::from(theme.dark);
            let _ = DwmSetWindowAttribute(
                window,
                DWMWA_USE_IMMERSIVE_DARK_MODE,
                (&raw const dark).cast(),
                size_of_val(&dark) as u32,
            );
            let _ = EnumChildWindows(
                Some(window),
                Some(dress_control),
                LPARAM(&raw const theme as isize),
            );
            let _ = RedrawWindow(
                Some(window),
                None,
                None,
                RDW_INVALIDATE | RDW_ERASE | RDW_FRAME | RDW_ALLCHILDREN,
            );
            Dress {
                theme,
                background: CreateSolidBrush(theme.background),
                field: CreateSolidBrush(theme.field),
            }
        }
    }

    /// 今の配色。
    pub fn theme(&self) -> Theme {
        self.theme
    }

    /// 配色に関わるメッセージの処理。関わらないものは `None` を返す。
    pub fn handle(
        &self,
        window: HWND,
        message: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> Option<LRESULT> {
        let canvas = HDC(wparam.0 as _);
        match message {
            WM_ERASEBKGND => {
                let mut area = RECT::default();
                // SAFETY: Windows は、このメッセージで有効な描画先を渡す。
                unsafe {
                    let _ = GetClientRect(window, &mut area);
                    FillRect(canvas, &area, self.background);
                }
                Some(LRESULT(1))
            }
            WM_CTLCOLORSTATIC | WM_CTLCOLORBTN => {
                Some(self.color(canvas, self.theme.background, self.background))
            }
            WM_CTLCOLOREDIT | WM_CTLCOLORLISTBOX => {
                Some(self.color(canvas, self.theme.field, self.field))
            }
            // SAFETY: Windows は、このメッセージで有効な構造体を渡す。
            WM_NOTIFY if unsafe { (*(lparam.0 as *const NMHDR)).code } == NM_CUSTOMDRAW => {
                // SAFETY: 同上。この通知の構造体は `NMCUSTOMDRAW` で始まる。
                self.draw_check(unsafe { &*(lparam.0 as *const NMCUSTOMDRAW) })
            }
            _ => None,
        }
    }

    /// 部品の文字と背景の色の指定。
    fn color(
        &self,
        canvas: HDC,
        background: windows::Win32::Foundation::COLORREF,
        brush: HBRUSH,
    ) -> LRESULT {
        // SAFETY: 描画先は、呼び出し元が Windows から受け取った有効なものである。
        unsafe {
            SetTextColor(canvas, self.theme.text);
            SetBkColor(canvas, background);
        }
        LRESULT(brush.0 as isize)
    }

    /// チェックボックスの描画。
    fn draw_check(&self, part: &NMCUSTOMDRAW) -> Option<LRESULT> {
        let control = part.hdr.hwndFrom;
        // SAFETY: 渡された描画先に、部品の範囲だけを描く。テーマはここで 1 回だけ閉じる。
        unsafe {
            let style = GetWindowLongW(control, GWL_STYLE);
            if !self.theme.dark || !is_class(control, "Button") || style & 0xF != BS_AUTOCHECKBOX {
                return None;
            }
            if part.dwDrawStage != CDDS_PREPAINT {
                return Some(LRESULT(CDRF_DODEFAULT as isize));
            }
            let canvas = part.hdc;
            let area = part.rc;
            FillRect(canvas, &area, self.background);
            let is_checked = SendMessageW(control, BM_GETCHECK, None, None).0 == 1;
            let is_hot = part.uItemState.0 & CDIS_HOT.0 != 0;
            let state = match (is_checked, is_hot) {
                (true, true) => CBS_CHECKEDHOT,
                (true, false) => CBS_CHECKEDNORMAL,
                (false, true) => CBS_UNCHECKEDHOT,
                (false, false) => CBS_UNCHECKEDNORMAL,
            };
            let theme = OpenThemeData(Some(control), w!("Button"));
            let part_id = BP_CHECKBOX.0;
            let size = GetThemePartSize(theme, Some(canvas), part_id, state.0, None, TS_DRAW)
                .unwrap_or_default();
            let top = (area.top + area.bottom - size.cy) / 2;
            let glyph = RECT {
                left: area.left,
                top,
                right: area.left + size.cx,
                bottom: top + size.cy,
            };
            let _ = DrawThemeBackground(theme, canvas, part_id, state.0, &glyph, None);
            let _ = CloseThemeData(theme);
            let mut text = [0u16; 128];
            let length = GetWindowTextW(control, &mut text) as usize;
            let mut place = RECT {
                left: glyph.right + size.cx / 3,
                ..area
            };
            SetBkMode(canvas, TRANSPARENT);
            SetTextColor(canvas, self.theme.text);
            let flags = DT_SINGLELINE | DT_VCENTER | DT_LEFT;
            DrawTextW(canvas, &mut text[..length], &mut place, flags);
            if part.uItemState.0 & CDIS_FOCUS.0 != 0 {
                let _ = DrawFocusRect(canvas, &place);
            }
        }
        Some(LRESULT(CDRF_SKIPDEFAULT as isize))
    }
}

impl Drop for Dress {
    fn drop(&mut self) {
        // SAFETY: 自分で作ったブラシを、ここで 1 回だけ破棄する。
        unsafe {
            let _ = DeleteObject(self.background.into());
            let _ = DeleteObject(self.field.into());
        }
    }
}

/// 部品の種類の判定。
fn is_class(control: HWND, class: &str) -> bool {
    let mut name = [0u16; 32];
    // SAFETY: 受け取り先の長さはスライスが持つ。
    let length = unsafe { GetClassNameW(control, &mut name) } as usize;
    String::from_utf16_lossy(&name[..length]).eq_ignore_ascii_case(class)
}

/// 部品 1 つへの配色の適用。
unsafe extern "system" fn dress_control(control: HWND, theme: LPARAM) -> BOOL {
    // SAFETY: 値は `Dress::new` が渡した、呼び出しの間有効な参照である。
    let theme = unsafe { &*(theme.0 as *const Theme) };
    let style = match (theme.dark, is_class(control, "ComboBox")) {
        (true, true) => w!("DarkMode_CFD"),
        (true, false) => w!("DarkMode_Explorer"),
        (false, true) => w!("CFD"),
        (false, false) => w!("Explorer"),
    };
    // SAFETY: 自分の部品と、定数の文字列だけを渡す。
    unsafe {
        let _ = SetWindowTheme(control, style, None);
        if is_class(control, "SysListView32") {
            let color = |message, color: windows::Win32::Foundation::COLORREF| {
                SendMessageW(control, message, None, Some(LPARAM(color.0 as isize)));
            };
            color(LVM_SETBKCOLOR, theme.field);
            color(LVM_SETTEXTBKCOLOR, theme.field);
            color(LVM_SETTEXTCOLOR, theme.text);
        }
    }
    true.into()
}

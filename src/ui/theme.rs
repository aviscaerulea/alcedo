//! 配色と文字。

use alcedo::settings::{Color, FACE};
use windows::Win32::Foundation::RECT;
use windows::Win32::Foundation::{COLORREF, ERROR_SUCCESS, LPARAM, SIZE};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW};
use windows::Win32::UI::Controls::{BPBF_COMPATIBLEBITMAP, BeginBufferedPaint, EndBufferedPaint};
use windows::core::w;

/// 画面の配色。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Theme {
    /// 暗い配色かどうか。
    pub dark: bool,
    /// 背景。
    pub background: COLORREF,
    /// 入力欄と一覧の背景。
    pub field: COLORREF,
    /// 選択中の行の背景。
    pub selected: COLORREF,
    /// 主な文字。
    pub text: COLORREF,
    /// 補足の文字。
    pub muted: COLORREF,
    /// 区切り線。
    pub line: COLORREF,
    /// 除外の下線と文字。
    pub exclude: COLORREF,
}

impl Theme {
    /// 設定に当たる配色。
    pub fn of(color: Color) -> Self {
        let dark = match color {
            Color::System => is_system_dark(),
            Color::Light => false,
            Color::Dark => true,
        };
        if dark { Theme::dark() } else { Theme::light() }
    }

    /// ダークモードの配色。
    fn dark() -> Self {
        Theme {
            dark: true,
            background: rgb(0x24, 0x24, 0x26),
            field: rgb(0x2D, 0x2D, 0x30),
            selected: rgb(0x3A, 0x3D, 0x42),
            text: rgb(0xF2, 0xF2, 0xF2),
            muted: rgb(0xA6, 0xA9, 0xAE),
            line: rgb(0x3A, 0x3A, 0x3D),
            exclude: rgb(0xFF, 0x8F, 0x87),
        }
    }

    /// ライトモードの配色。
    fn light() -> Self {
        Theme {
            dark: false,
            background: rgb(0xFB, 0xFB, 0xFB),
            field: rgb(0xFF, 0xFF, 0xFF),
            selected: rgb(0xE3, 0xEA, 0xF3),
            text: rgb(0x1B, 0x1B, 0x1B),
            muted: rgb(0x5F, 0x63, 0x68),
            line: rgb(0xDE, 0xDE, 0xDE),
            exclude: rgb(0xC0, 0x2B, 0x26),
        }
    }
}

/// Windows のアプリの配色がダークモードかの判定。
fn is_system_dark() -> bool {
    let mut light = 1u32;
    let mut size = 4;
    // SAFETY: 受け取り先は 4 バイトの整数で、`size` がその長さを示す。
    let result = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            w!(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize"),
            w!("AppsUseLightTheme"),
            RRF_RT_REG_DWORD,
            None,
            Some((&raw mut light).cast()),
            Some(&mut size),
        )
    };
    result == ERROR_SUCCESS && light == 0
}

/// 途中の状態を画面に出さない描画。
///
/// `draw` は、渡された描画先に `area` の全体を描く。
///
/// # Safety
///
/// `canvas` は、呼び出しの間有効な描画先とする。
pub unsafe fn buffered(canvas: HDC, area: &RECT, draw: impl FnOnce(HDC)) {
    let mut memory = HDC::default();
    // SAFETY: 描画先は呼び出し元が保証し、作ったバッファはここで 1 回だけ書き出して破棄する。
    unsafe {
        let buffer = BeginBufferedPaint(canvas, area, BPBF_COMPATIBLEBITMAP, None, &mut memory);
        if buffer == 0 {
            draw(canvas);
        } else {
            draw(memory);
            let _ = EndBufferedPaint(buffer, true);
        }
    }
}

/// 色の作成。
fn rgb(red: u8, green: u8, blue: u8) -> COLORREF {
    COLORREF(red as u32 | (green as u32) << 8 | (blue as u32) << 16)
}

/// フォントの作成。`height` は文字の高さの画素数とする。
pub fn font(face: &str, height: i32, weight: FONT_WEIGHT) -> HFONT {
    let mut logical = LOGFONTW {
        lfHeight: -height,
        lfWeight: weight.0 as i32,
        lfQuality: CLEARTYPE_QUALITY,
        ..Default::default()
    };
    for (slot, unit) in logical.lfFaceName[..31].iter_mut().zip(face.encode_utf16()) {
        *slot = unit;
    }
    // SAFETY: 構造体は呼び出しの間有効である。
    unsafe { CreateFontIndirectW(&logical) }
}

/// PC にあるフォントの名前。`face` がなければ初期値の名前とする。
pub fn available(face: &str) -> &str {
    unsafe extern "system" fn found(
        _: *const LOGFONTW,
        _: *const TEXTMETRICW,
        _: u32,
        is_found: LPARAM,
    ) -> i32 {
        // SAFETY: 値は、下の呼び出しの間有効な変数を指す。
        unsafe { *(is_found.0 as *mut bool) = true };
        0
    }
    let mut logical = LOGFONTW {
        lfCharSet: DEFAULT_CHARSET,
        ..Default::default()
    };
    for (slot, unit) in logical.lfFaceName[..31].iter_mut().zip(face.encode_utf16()) {
        *slot = unit;
    }
    let mut is_found = false;
    // SAFETY: 渡した値は呼び出しの間有効で、受け取った描画先はここで 1 回だけ返す。
    unsafe {
        let canvas = GetDC(None);
        let result = LPARAM((&raw mut is_found) as isize);
        EnumFontFamiliesExW(canvas, &logical, Some(found), result, 0);
        ReleaseDC(None, canvas);
    }
    // 名前が空のときは、すべてのフォントが当たる。
    if is_found && !face.is_empty() {
        face
    } else {
        FACE
    }
}

/// 1 行の文字の描画。
///
/// # Safety
///
/// `canvas` と `font` は、呼び出しの間有効なものとする。
pub unsafe fn draw(
    canvas: HDC,
    text: &str,
    mut place: RECT,
    font: HFONT,
    color: COLORREF,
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

/// 文字の幅。
///
/// # Safety
///
/// `canvas` と `font` は、呼び出しの間有効なものとする。
pub unsafe fn text_width(canvas: HDC, text: &[u16], font: HFONT) -> i32 {
    let mut size = SIZE::default();
    // SAFETY: 呼び出し元が渡す有効な描画先とフォントだけを使い、選択したフォントは元に戻す。
    unsafe {
        let old = SelectObject(canvas, font.into());
        let _ = GetTextExtentPoint32W(canvas, text, &mut size);
        SelectObject(canvas, old);
    }
    size.cx
}

/// 単色の塗りつぶし。
///
/// # Safety
///
/// `canvas` は、呼び出しの間有効な描画先とする。
pub unsafe fn fill(canvas: HDC, area: &RECT, color: COLORREF) {
    // SAFETY: 描画先は呼び出し元が保証し、作ったブラシはここで破棄する。
    unsafe {
        let brush = CreateSolidBrush(color);
        FillRect(canvas, area, brush);
        let _ = DeleteObject(brush.into());
    }
}

/// 除外を示す、`area` の幅いっぱいの破線。
///
/// # Safety
///
/// `canvas` は、呼び出しの間有効な描画先とする。
pub unsafe fn dashes(canvas: HDC, area: RECT, dpi: u32, color: COLORREF) {
    let scale = |length: i32| length * dpi as i32 / 96;
    for left in (area.left..area.right).step_by(scale(10) as usize) {
        let right = area.right.min(left + scale(6));
        // SAFETY: 描画先は呼び出し元が保証する。
        unsafe {
            fill(
                canvas,
                &RECT {
                    left,
                    right,
                    ..area
                },
                color,
            )
        };
    }
}

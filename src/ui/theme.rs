//! 配色と文字。

use alcedo::settings::Color;
use windows::Win32::Foundation::RECT;
use windows::Win32::Foundation::{COLORREF, ERROR_SUCCESS};
use windows::Win32::Graphics::Gdi::{CLEARTYPE_QUALITY, CreateFontIndirectW, HDC, HFONT, LOGFONTW};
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
pub fn font(face: &str, height: i32) -> HFONT {
    let mut logical = LOGFONTW {
        lfHeight: -height,
        lfQuality: CLEARTYPE_QUALITY,
        ..Default::default()
    };
    for (slot, unit) in logical.lfFaceName[..31].iter_mut().zip(face.encode_utf16()) {
        *slot = unit;
    }
    // SAFETY: 構造体は呼び出しの間有効である。
    unsafe { CreateFontIndirectW(&logical) }
}

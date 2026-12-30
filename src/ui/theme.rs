//! 配色と文字。

use windows::Win32::Foundation::{COLORREF, ERROR_SUCCESS};
use windows::Win32::Graphics::Gdi::{CLEARTYPE_QUALITY, CreateFontIndirectW, HFONT, LOGFONTW};
use windows::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW};
use windows::core::w;

/// 画面の配色。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Theme {
    /// 暗い配色かどうか。
    pub dark: bool,
    /// 背景。
    pub background: COLORREF,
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
    /// Windows のアプリの配色に合わせた選択。
    pub fn current() -> Self {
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
        if result == ERROR_SUCCESS && light == 0 {
            Theme {
                dark: true,
                background: rgb(0x24, 0x24, 0x26),
                selected: rgb(0x3A, 0x3D, 0x42),
                text: rgb(0xF2, 0xF2, 0xF2),
                muted: rgb(0xA6, 0xA9, 0xAE),
                line: rgb(0x3A, 0x3A, 0x3D),
            }
        } else {
            Theme {
                dark: false,
                background: rgb(0xFB, 0xFB, 0xFB),
                selected: rgb(0xE3, 0xEA, 0xF3),
                text: rgb(0x1B, 0x1B, 0x1B),
                muted: rgb(0x5F, 0x63, 0x68),
                line: rgb(0xDE, 0xDE, 0xDE),
            }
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

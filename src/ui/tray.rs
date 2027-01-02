//! 通知領域のアイコン。

use std::cell::Cell;
use std::sync::OnceLock;
use windows::Win32::Foundation::HWND;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::{HICON, RegisterWindowMessageW};
use windows::core::w;

/// 通知領域のアイコン。破棄すると消える。
pub struct Tray {
    data: NOTIFYICONDATAW,
    is_added: Cell<bool>,
}

impl Tray {
    /// アイコンの表示。
    ///
    /// 操作があると、`window` に `message` が届く（形式は `NOTIFYICON_VERSION_4`）。
    pub fn new(window: HWND, message: u32, icon: HICON) -> Self {
        let mut data = NOTIFYICONDATAW {
            cbSize: size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: window,
            uID: 1,
            uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP | NIF_SHOWTIP,
            uCallbackMessage: message,
            hIcon: icon,
            ..Default::default()
        };
        data.Anonymous.uVersion = NOTIFYICON_VERSION_4;
        write(&mut data.szTip, "alcedo");
        let tray = Tray {
            data,
            is_added: Cell::new(false),
        };
        tray.add();
        tray
    }

    /// 通知領域への登録。
    ///
    /// 通知領域が作り直されたとき（`is_recreated`）にも呼ぶ。
    pub fn add(&self) {
        self.is_added.set(notify(NIM_ADD, &self.data));
        notify(NIM_SETVERSION, &self.data);
    }

    /// 登録に失敗していた場合の、登録のやり直し。
    pub fn add_if_missing(&self) {
        if !self.is_added.get() {
            self.add();
        }
    }

    /// 通知の表示。
    pub fn warn(&self, text: &str) {
        let mut data = self.data;
        data.uFlags |= NIF_INFO;
        data.dwInfoFlags = NIIF_WARNING;
        write(&mut data.szInfoTitle, "alcedo");
        write(&mut data.szInfo, text);
        notify(NIM_MODIFY, &data);
    }
}

impl Drop for Tray {
    fn drop(&mut self) {
        notify(NIM_DELETE, &self.data);
    }
}

/// 長さの上限に合わせた文字列の書き込み。
fn write(to: &mut [u16], text: &str) {
    let limit = to.len() - 1;
    to.fill(0);
    for (slot, unit) in to[..limit].iter_mut().zip(text.encode_utf16()) {
        *slot = unit;
    }
}

/// 通知領域への指示。受け付けられたとき `true` を返す。
fn notify(message: NOTIFY_ICON_MESSAGE, data: &NOTIFYICONDATAW) -> bool {
    // SAFETY: 構造体は呼び出しの間有効である。
    unsafe { Shell_NotifyIconW(message, data) }.as_bool()
}

/// 通知領域が作り直されたことを知らせるメッセージかの判定。
pub fn is_recreated(message: u32) -> bool {
    static MESSAGE: OnceLock<u32> = OnceLock::new();
    // SAFETY: 定数の文字列だけを渡す。
    message == *MESSAGE.get_or_init(|| unsafe { RegisterWindowMessageW(w!("TaskbarCreated")) })
}

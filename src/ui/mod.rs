//! 画面。

pub mod bar;
pub mod dress;
pub mod google;
pub mod help;
pub mod icons;
pub mod menu;
pub mod roots;
pub mod settings;
pub mod shell;
pub mod startup;
pub mod theme;
pub mod tray;

use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::{GetWindowTextLengthW, GetWindowTextW, PostMessageW};

/// スレッドをまたいで渡せる、メッセージの送り先。
#[derive(Clone, Copy)]
pub struct Target(isize);

impl Target {
    /// 送り先の作成。
    pub fn new(window: HWND) -> Self {
        Target(window.0 as isize)
    }

    /// 送り先のウィンドウ。
    pub fn window(self) -> HWND {
        HWND(self.0 as _)
    }

    /// メッセージの送信。
    pub fn post(self, message: u32) {
        // SAFETY: ポインタを渡さず、ウィンドウがなければ失敗するだけである。
        let _ = unsafe { PostMessageW(Some(HWND(self.0 as _)), message, WPARAM(0), LPARAM(0)) };
    }

    /// 値の所有権を渡す、メッセージの送信。
    ///
    /// 受け取る側は `take` で取り出す。
    pub fn send<T: Send>(self, message: u32, value: T) {
        let value = Box::into_raw(Box::new(value));
        // SAFETY: 送れなかったときは、作ったばかりの値をここで解放する。
        unsafe {
            if PostMessageW(
                Some(HWND(self.0 as _)),
                message,
                WPARAM(0),
                LPARAM(value as isize),
            )
            .is_err()
            {
                drop(Box::from_raw(value));
            }
        }
    }
}

/// `Target::send` で送られた値の取り出し。
///
/// # Safety
///
/// `lparam` は、同じ型の値を `Target::send` で送ったメッセージのもので、1 回だけ渡す。
pub unsafe fn take<T>(lparam: LPARAM) -> T {
    // SAFETY: 呼び出し元が、型と、1 回だけ渡すことを保証する。
    unsafe { *Box::from_raw(lparam.0 as *mut T) }
}

/// ウィンドウか部品の文字列の全体。
pub fn window_text(window: HWND) -> String {
    // SAFETY: バッファの長さはスライスが持つ。
    unsafe {
        let mut buffer = vec![0u16; GetWindowTextLengthW(window) as usize + 1];
        let length = GetWindowTextW(window, &mut buffer) as usize;
        String::from_utf16_lossy(&buffer[..length])
    }
}

/// 終端を付けた UTF-16 の文字列。
pub fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

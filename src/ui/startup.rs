//! Windows の起動時に開始する設定。

use crate::ui::wide;
use std::io;
use windows::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS, WIN32_ERROR};
use windows::Win32::System::Registry::*;
use windows::core::{HSTRING, PCWSTR, w};

const RUN: PCWSTR = w!(r"Software\Microsoft\Windows\CurrentVersion\Run");

/// 起動時に開始する設定になっているかの判定。
pub fn is_enabled(name: &str) -> bool {
    // SAFETY: 文字列は呼び出しの間有効で、値を受け取らない。
    let result = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            RUN,
            &HSTRING::from(name),
            RRF_RT_REG_SZ,
            None,
            None,
            None,
        )
    };
    result == ERROR_SUCCESS
}

/// 起動時に開始するかどうかの変更。
pub fn set(name: &str, enabled: bool) -> io::Result<()> {
    let name = HSTRING::from(name);
    let result = if enabled {
        let command = wide(&format!("\"{}\"", std::env::current_exe()?.display()));
        // SAFETY: 渡した長さは、終端を含む `command` のバイト数と一致する。
        unsafe {
            RegSetKeyValueW(
                HKEY_CURRENT_USER,
                RUN,
                &name,
                REG_SZ.0,
                Some(command.as_ptr().cast()),
                (command.len() * 2) as u32,
            )
        }
    } else {
        // SAFETY: 文字列は呼び出しの間有効である。
        unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, RUN, &name) }
    };
    succeeded(result)
}

/// 結果の番号の変換。
fn succeeded(result: WIN32_ERROR) -> io::Result<()> {
    if result == ERROR_SUCCESS || result == ERROR_FILE_NOT_FOUND {
        Ok(())
    } else {
        Err(io::Error::from_raw_os_error(result.0 as i32))
    }
}

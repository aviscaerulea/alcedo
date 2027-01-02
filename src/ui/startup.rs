//! Windows の起動時に開始する設定。

use crate::ui::wide;
use std::io;
use windows::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS, WIN32_ERROR};
use windows::Win32::System::Registry::*;
use windows::core::{HSTRING, PCWSTR, w};

const RUN: PCWSTR = w!(r"Software\Microsoft\Windows\CurrentVersion\Run");
const APPROVED: PCWSTR =
    w!(r"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run");

/// 起動時に開始する設定の状態。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    /// 開始する。
    On,
    /// 開始しない。
    Off,
    /// 登録はあるが、利用者がタスク マネージャーなどで無効にした。
    Blocked,
}

/// 起動時に開始する設定の状態の読み取り。
pub fn state(name: &str) -> State {
    let name = HSTRING::from(name);
    // SAFETY: 文字列は呼び出しの間有効で、値を受け取らない。
    let registered = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            RUN,
            &name,
            RRF_RT_REG_SZ,
            None,
            None,
            None,
        )
    };
    let mut mark = [0u8; 64];
    let mut size = mark.len() as u32;
    // SAFETY: 受け取り先は呼び出しの間有効で、渡した長さは受け取り先の長さと一致する。
    let marked = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            APPROVED,
            &name,
            RRF_RT_REG_BINARY,
            None,
            Some(mark.as_mut_ptr().cast()),
            Some(&mut size),
        )
    };
    if registered != ERROR_SUCCESS {
        State::Off
    } else if marked == ERROR_SUCCESS && is_blocked(&mark[..size as usize]) {
        State::Blocked
    } else {
        State::On
    }
}

/// Windows が自動起動ごとに記録する値が、無効を示すかの判定。
fn is_blocked(mark: &[u8]) -> bool {
    mark.first().is_some_and(|first| first % 2 == 1)
}

/// 起動時に開始するかどうかの変更。
///
/// 開始するときは、タスク マネージャーなどで付いた無効の印も消す。
pub fn set(name: &str, enabled: bool) -> io::Result<()> {
    let name = HSTRING::from(name);
    let result = if enabled {
        // SAFETY: 文字列は呼び出しの間有効である。
        succeeded(unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, APPROVED, &name) })?;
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn set_19_an_odd_first_byte_means_blocked() {
        let blocked = [&[3, 0, 0, 0, 0x7F, 0xD7][..], &[3], &[1, 0, 0, 0]];
        assert!(blocked.into_iter().all(is_blocked));
        let approved = [&[2, 0, 0, 0][..], &[6, 0, 0, 0], &[0], &[]];
        assert!(!approved.into_iter().any(is_blocked));
    }
}

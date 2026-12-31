//! エクスプローラーなど、シェルを通した改名と削除の通知。

use crate::merge::Change;
use windows::Win32::Foundation::{HANDLE, HWND, LPARAM, WPARAM};
use windows::Win32::UI::Shell::Common::{ITEMIDLIST, SHITEMID};
use windows::Win32::UI::Shell::{
    GPFIDL_DEFAULT, SHCNE_DELETE, SHCNE_ID, SHCNE_RENAMEFOLDER, SHCNE_RENAMEITEM, SHCNE_RMDIR,
    SHCNRF_NewDelivery, SHCNRF_ShellLevel, SHChangeNotification_Lock, SHChangeNotification_Unlock,
    SHChangeNotifyDeregister, SHChangeNotifyEntry, SHChangeNotifyRegister, SHGetPathFromIDListEx,
};

static EVERYWHERE: ITEMIDLIST = ITEMIDLIST {
    mkid: SHITEMID { cb: 0, abID: [0] },
};

/// 通知の受け取り。破棄すると止まる。
pub struct Notices(u32);

impl Notices {
    /// 受け取りの開始。
    ///
    /// 改名か削除があるたびに、`window` へ `message` が届き、`read` で中身を取り出せる。
    pub fn start(window: HWND, message: u32) -> Self {
        let everywhere = SHChangeNotifyEntry {
            pidl: (&raw const EVERYWHERE).cast_mut(),
            fRecursive: true.into(),
        };
        let sources = SHCNRF_ShellLevel | SHCNRF_NewDelivery;
        let events = SHCNE_RENAMEITEM.0 | SHCNE_RENAMEFOLDER.0 | SHCNE_DELETE.0 | SHCNE_RMDIR.0;
        // SAFETY: 渡した構造体は呼び出しの間有効で、識別子は終了まで有効な定数を指す。
        Notices(unsafe {
            SHChangeNotifyRegister(window, sources, events as i32, message, 1, &everywhere)
        })
    }
}

impl Drop for Notices {
    fn drop(&mut self) {
        // SAFETY: 自分で始めた受け取りを、ここで 1 回だけ止める。
        let _ = unsafe { SHChangeNotifyDeregister(self.0) };
    }
}

/// 届いたメッセージからの、変更の取り出し。
///
/// # Safety
///
/// 引数は、`Notices::start` に渡したメッセージのものをそのまま渡す。
pub unsafe fn read(wparam: WPARAM, lparam: LPARAM) -> Option<Change> {
    let mut items: *mut *mut ITEMIDLIST = std::ptr::null_mut();
    let mut event = 0;
    // SAFETY: 引数は呼び出し元が保証する。識別子は、解放するまでの間だけ読む。
    unsafe {
        let lock = SHChangeNotification_Lock(
            HANDLE(wparam.0 as _),
            lparam.0 as u32,
            Some(&mut items),
            Some(&mut event),
        );
        if lock.is_invalid() {
            return None;
        }
        let change = match SHCNE_ID(event as u32) {
            SHCNE_RENAMEITEM | SHCNE_RENAMEFOLDER => path(*items)
                .zip(path(*items.add(1)))
                .map(|(from, to)| Change::Renamed { from, to }),
            _ => path(*items).map(Change::Removed),
        };
        let _ = SHChangeNotification_Unlock(lock);
        change
    }
}

/// 識別子の指すパス。
///
/// # Safety
///
/// `item` は、シェルから受け取った有効な識別子とする。
unsafe fn path(item: *const ITEMIDLIST) -> Option<String> {
    let mut buffer = vec![0u16; 32_768];
    // SAFETY: 識別子は呼び出し元が保証し、受け取り先の長さはスライスが持つ。
    let found = unsafe { SHGetPathFromIDListEx(item, &mut buffer, GPFIDL_DEFAULT) }.as_bool();
    let length = buffer.iter().position(|&unit| unit == 0)?;
    found.then(|| String::from_utf16_lossy(&buffer[..length]))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::fs;
    use std::time::{Duration, Instant};
    use windows::Win32::Foundation::LRESULT;
    use windows::Win32::UI::Shell::{
        DefSubclassProc, FO_DELETE, FO_RENAME, FOF_NO_UI, SHFILEOPSTRUCTW, SHFileOperationW,
        SetWindowSubclass,
    };
    use windows::Win32::UI::WindowsAndMessaging::*;
    use windows::core::{PCWSTR, w};

    const WM_NOTICE: u32 = WM_APP + 1;

    thread_local! {
        static HEARD: RefCell<Vec<Change>> = const { RefCell::new(Vec::new()) };
    }

    unsafe extern "system" fn hear(
        window: HWND,
        message: u32,
        wparam: WPARAM,
        lparam: LPARAM,
        _: usize,
        _: usize,
    ) -> LRESULT {
        // SAFETY: 届いた引数をそのまま渡す。
        unsafe {
            if message == WM_NOTICE {
                HEARD.with_borrow_mut(|heard| heard.extend(read(wparam, lparam)));
                return LRESULT(0);
            }
            DefSubclassProc(window, message, wparam, lparam)
        }
    }

    fn operate(kind: u32, from: &str, to: &str) {
        let list = |path: &str| -> Vec<u16> { path.encode_utf16().chain([0, 0]).collect() };
        let (from, to) = (list(from), list(to));
        let mut operation = SHFILEOPSTRUCTW {
            wFunc: kind,
            pFrom: PCWSTR(from.as_ptr()),
            pTo: PCWSTR(to.as_ptr()),
            fFlags: FOF_NO_UI.0 as u16,
            ..Default::default()
        };
        // SAFETY: 構造体と文字列は呼び出しの間有効である。
        assert_eq!(unsafe { SHFileOperationW(&mut operation) }, 0);
    }

    #[test]
    fn act_7_hears_renames_and_removals_through_the_shell() {
        let top = fs::canonicalize(std::env::temp_dir()).unwrap();
        let top = top.join(format!("alcedo-notices-{}", std::process::id()));
        let shown = |name: &str| top.join(name).to_str().unwrap()[4..].to_owned();
        fs::create_dir_all(top.join("資料")).unwrap();
        fs::write(top.join("a.txt"), "").unwrap();
        // SAFETY: 見えないウィンドウを、このスレッドの中だけで使う。
        let window = unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE(0),
                w!("STATIC"),
                None,
                WINDOW_STYLE(0),
                0,
                0,
                0,
                0,
                None,
                None,
                None,
                None,
            )
        }
        .unwrap();
        // SAFETY: 自分のウィンドウだけを渡す。
        assert!(unsafe { SetWindowSubclass(window, Some(hear), 0, 0) }.as_bool());
        let notices = Notices::start(window, WM_NOTICE);
        operate(FO_RENAME, &shown("a.txt"), &shown("b.txt"));
        operate(FO_RENAME, &shown("資料"), &shown("文書"));
        operate(FO_DELETE, &shown("b.txt"), "");
        operate(FO_DELETE, &shown("文書"), "");
        let renamed = |from: &str, to: &str| Change::Renamed {
            from: shown(from),
            to: shown(to),
        };
        let expected = [
            renamed("a.txt", "b.txt"),
            renamed("資料", "文書"),
            Change::Removed(shown("b.txt")),
            Change::Removed(shown("文書")),
        ];
        let mut heard = Vec::new();
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(5)
            && !expected.iter().all(|e| heard.contains(e))
        {
            let mut message = MSG::default();
            // SAFETY: 受け取り先は呼び出しの間有効で、届いた引数をそのまま渡す。
            unsafe {
                while PeekMessageW(&mut message, None, 0, 0, PM_REMOVE).as_bool() {
                    DispatchMessageW(&message);
                }
            }
            heard.extend(HEARD.take());
            std::thread::sleep(Duration::from_millis(10));
        }
        drop(notices);
        fs::remove_dir_all(&top).unwrap();
        for change in expected {
            assert!(heard.contains(&change), "{change:?} がない：{heard:?}");
        }
    }
}

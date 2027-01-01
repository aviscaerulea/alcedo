//! 変更のあったフォルダーを知るための、ドライブの監視。
//!
//! 変更は Windows がためておき、`take` を呼んだときにまとめて受け取る。
//! 呼ぶまでの間は CPU を使わない。

use std::fs::{File, OpenOptions};
use std::io;
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::AsRawHandle;
use windows::Win32::Foundation::{ERROR_IO_INCOMPLETE, HANDLE};
use windows::Win32::Storage::FileSystem::{
    FILE_ACTION_ADDED, FILE_ACTION_RENAMED_NEW_NAME, FILE_FLAG_BACKUP_SEMANTICS,
    FILE_FLAG_OVERLAPPED, FILE_LIST_DIRECTORY, FILE_NOTIFY_CHANGE_DIR_NAME,
    FILE_NOTIFY_CHANGE_FILE_NAME, FILE_NOTIFY_CHANGE_LAST_WRITE, FILE_NOTIFY_INFORMATION,
    GetDriveTypeW, GetLongPathNameW, ReadDirectoryChangesW,
};
use windows::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};
use windows::Win32::System::WindowsProgramming::DRIVE_REMOTE;
use windows::core::HSTRING;

const BUFFER: usize = 1 << 20;
const REMOTE_BUFFER: usize = 1 << 16;
const NAME_AT: usize = std::mem::offset_of!(FILE_NOTIFY_INFORMATION, FileName);

/// 監視しているドライブ。
///
/// 作ったスレッドが終わると、監視も終わる。
pub struct Watch {
    folder: File,
    /// `\\?\` を付け、末尾の `\` を除いた、監視しているドライブの直下の長い名前。
    top: String,
    pending: Box<Pending>,
    appeared: Vec<String>,
}

/// Windows が書き込む場所。
struct Pending {
    buffer: Vec<u32>,
    state: OVERLAPPED,
}

impl Watch {
    /// 監視の開始。
    ///
    /// `top` はドライブの直下のパスとし、開けない場合はエラーを返す。
    pub fn open(top: &str) -> io::Result<Self> {
        let folder = OpenOptions::new()
            .access_mode(FILE_LIST_DIRECTORY.0)
            .custom_flags((FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OVERLAPPED).0)
            .open(top)?;
        // SAFETY: 渡した文字列は呼び出しの間有効である。
        let is_remote = unsafe { GetDriveTypeW(&HSTRING::from(top)) } == DRIVE_REMOTE;
        // ReadDirectoryChangesW は、ネットワーク越しでは 64KB を超えるバッファを受け付けない。
        let size = if is_remote { REMOTE_BUFFER } else { BUFFER };
        let whole = format!(r"\\?\{}", top.trim_end_matches('\\'));
        let mut watch = Watch {
            folder,
            top: long_name(&whole).unwrap_or(whole),
            pending: Box::new(Pending {
                buffer: vec![0; size / 4],
                state: OVERLAPPED::default(),
            }),
            appeared: Vec::new(),
        };
        watch.listen()?;
        Ok(watch)
    }

    /// 前に呼んだときから後に、中身の変わったフォルダー。
    ///
    /// `top` からの相対パスで返し、`top` 自身は空文字列とする。
    /// 変更を取りこぼしたか、監視を続けられない場合は `None` を返す。
    pub fn take(&mut self) -> Option<Vec<String>> {
        let mut folders = Vec::new();
        loop {
            let mut size = 0;
            // SAFETY: 書き込み先は `pending` が持ち、呼び出しの間有効である。
            let result = unsafe {
                GetOverlappedResult(self.handle(), &self.pending.state, &mut size, false)
            };
            match result {
                Ok(()) if size == 0 => return None,
                Ok(()) => {
                    let (changed, appeared) = self.changed(size as usize);
                    folders.extend(changed);
                    self.appeared.extend(appeared);
                }
                Err(e) if e.code() == ERROR_IO_INCOMPLETE.to_hresult() => {
                    folders.sort();
                    folders.dedup();
                    return Some(folders);
                }
                Err(_) => return None,
            }
            self.listen().ok()?;
        }
    }

    /// 前に呼んだときから `take` を呼ぶまでに、新しく現れたか、改名で付いた名前。
    ///
    /// `top` からの相対パスで返す。
    pub fn appeared(&mut self) -> Vec<String> {
        std::mem::take(&mut self.appeared)
    }

    /// 次の変更の受け取りの依頼。
    fn listen(&mut self) -> io::Result<()> {
        let handle = self.handle();
        let Pending { buffer, state } = &mut *self.pending;
        *state = OVERLAPPED::default();
        // SAFETY: 書き込み先は `Drop` で完了を待つまで動かず、解放もしない。
        unsafe {
            ReadDirectoryChangesW(
                handle,
                buffer.as_mut_ptr().cast(),
                size_of_val(&buffer[..]) as u32,
                true,
                FILE_NOTIFY_CHANGE_FILE_NAME
                    | FILE_NOTIFY_CHANGE_DIR_NAME
                    | FILE_NOTIFY_CHANGE_LAST_WRITE,
                None,
                Some(state),
                None,
            )
        }
        .map_err(io::Error::other)
    }

    /// 受け取った変更の親フォルダーと、新しく現れた名前。
    fn changed(&self, size: usize) -> (Vec<String>, Vec<String>) {
        // SAFETY: Windows が書いた範囲だけを、読み取り専用で参照する。
        let bytes =
            unsafe { std::slice::from_raw_parts(self.pending.buffer.as_ptr().cast::<u8>(), size) };
        let number = |at: usize| u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap()) as usize;
        let mut folders = Vec::new();
        let mut appeared = Vec::new();
        let mut at = 0;
        loop {
            let start = at + NAME_AT;
            let units: Vec<u16> = bytes[start..start + number(at + 8)]
                .as_chunks()
                .0
                .iter()
                .map(|&unit| u16::from_le_bytes(unit))
                .collect();
            let path = String::from_utf16_lossy(&units);
            folders.push(self.long(path.rsplit_once('\\').map_or("", |(p, _)| p)));
            let action = number(at + 4) as u32;
            if [FILE_ACTION_ADDED.0, FILE_ACTION_RENAMED_NEW_NAME.0].contains(&action) {
                appeared.push(self.long(&path));
            }
            match number(at) {
                0 => return (folders, appeared),
                next => at += next,
            }
        }
    }

    /// 短い名前を含む相対パスの、長い名前への変換。
    fn long(&self, path: &str) -> String {
        if !path.contains('~') {
            return path.to_owned();
        }
        let prefix = format!("{}\\", self.top);
        long_name(&format!("{prefix}{path}"))
            .and_then(|whole| whole.strip_prefix(&prefix).map(str::to_owned))
            .unwrap_or_else(|| path.to_owned())
    }

    /// 監視に使うハンドル。
    fn handle(&self) -> HANDLE {
        HANDLE(self.folder.as_raw_handle())
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        let mut size = 0;
        // SAFETY: 取り消しの完了を待つため、この後に書き込み先を解放できる。
        unsafe {
            if CancelIoEx(self.handle(), Some(&self.pending.state)).is_ok() {
                let _ = GetOverlappedResult(self.handle(), &self.pending.state, &mut size, true);
            }
        }
    }
}

/// パスの、短い名前を長い名前に直したもの。
fn long_name(path: &str) -> Option<String> {
    let mut buffer = vec![0u16; 1 << 15];
    // SAFETY: 渡した文字列と書き込み先は呼び出しの間有効である。
    let len = unsafe { GetLongPathNameW(&HSTRING::from(path), Some(&mut buffer)) } as usize;
    (len > 0 && len < buffer.len()).then(|| String::from_utf16_lossy(&buffer[..len]))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use windows::Win32::Storage::FileSystem::GetShortPathNameW;

    #[test]
    fn idx_8_reports_folders_whose_contents_changed() {
        let top = std::env::temp_dir().join(format!("alcedo-watch-{}", std::process::id()));
        fs::create_dir_all(top.join("資料/深い")).unwrap();
        fs::create_dir_all(top.join("静か")).unwrap();
        fs::write(top.join("静か/a.txt"), "").unwrap();
        let mut watch = Watch::open(top.to_str().unwrap()).unwrap();
        assert_eq!(watch.take(), Some(vec![]));
        fs::write(top.join("資料/深い/b.txt"), "").unwrap();
        fs::rename(top.join("資料/深い/b.txt"), top.join("c.txt")).unwrap();
        let seen = watch.take().unwrap();
        assert!(seen.contains(&String::new()) && seen.contains(&"資料\\深い".to_owned()));
        assert!(!seen.contains(&"静か".to_owned()), "{seen:?}");
        fs::remove_file(top.join("c.txt")).unwrap();
        assert_eq!(watch.take(), Some(vec![String::new()]));
        assert_eq!(watch.take(), Some(vec![]));
        drop(watch);
        fs::remove_dir_all(&top).unwrap();
    }

    #[test]
    fn idx_8_short_names_are_reported_as_long_ones() {
        let top = std::env::temp_dir().join(format!("alcedo-short-{}", std::process::id()));
        let long = "long folder name";
        fs::create_dir_all(top.join(long)).unwrap();
        let mut buffer = [0u16; 1024];
        // SAFETY: 渡した文字列と書き込み先は呼び出しの間有効である。
        let len = unsafe {
            GetShortPathNameW(
                &HSTRING::from(top.join(long).as_os_str()),
                Some(&mut buffer),
            )
        };
        let whole = String::from_utf16_lossy(&buffer[..len as usize]);
        let short = whole.rsplit('\\').next().unwrap();
        // 短い名前を作らないドライブでは、検査できない。
        if !short.contains('~') {
            fs::remove_dir_all(&top).unwrap();
            return;
        }
        let mut watch = Watch::open(top.to_str().unwrap()).unwrap();
        assert_eq!(watch.long(short), long);
        fs::write(top.join(short).join("a.txt"), "").unwrap();
        let seen = watch.take().unwrap();
        drop(watch);
        fs::remove_dir_all(&top).unwrap();
        assert!(seen.contains(&long.to_owned()), "{seen:?}");
    }

    #[test]
    fn idx_9_too_many_changes_are_reported_as_lost() {
        let top = std::env::temp_dir().join(format!("alcedo-lost-{}", std::process::id()));
        fs::create_dir_all(&top).unwrap();
        let mut watch = Watch::open(top.to_str().unwrap()).unwrap();
        let name = |n: usize| top.join(format!("{n}-{}", "x".repeat(200)));
        fs::write(name(0), "").unwrap();
        for n in 0..3000 {
            fs::rename(name(n), name(n + 1)).unwrap();
        }
        let seen = watch.take();
        drop(watch);
        fs::remove_dir_all(&top).unwrap();
        assert_eq!(seen, None);
    }
}

//! 識別番号から引く、ファイルとフォルダーの名前。中身は読まない。

use crate::mft::Name;
use crate::volume::is_error;
use std::ffi::c_void;
use std::fs::File;
use std::io;
use std::mem::offset_of;
use std::os::windows::io::{AsRawHandle, FromRawHandle};
use windows::Wdk::Storage::FileSystem::{
    FILE_LINK_ENTRY_INFORMATION, FILE_LINKS_INFORMATION, FileHardLinkInformation,
    NtQueryInformationFile,
};
use windows::Win32::Foundation::{
    ERROR_FILE_NOT_FOUND, ERROR_INVALID_PARAMETER, ERROR_PATH_NOT_FOUND, HANDLE,
    RtlNtStatusToDosError, STATUS_BUFFER_OVERFLOW,
};
use windows::Win32::Storage::FileSystem::*;
use windows::Win32::System::IO::IO_STATUS_BLOCK;

const USUAL_BYTES: usize = 4096;

/// 識別番号で指すファイルかフォルダーを、中身を読まずに開く処理。
///
/// `volume` は、ファイルのあるドライブを開いたものとする。
pub fn open(volume: &File, reference: u64) -> io::Result<File> {
    let target = FILE_ID_DESCRIPTOR {
        dwSize: size_of::<FILE_ID_DESCRIPTOR>() as u32,
        Type: FileIdType,
        Anonymous: FILE_ID_DESCRIPTOR_0 {
            FileId: reference as i64,
        },
    };
    // SAFETY: 構造体は呼び出しの間有効で、返ったハンドルにはほかに所有者がいない。
    unsafe {
        OpenFileById(
            HANDLE(volume.as_raw_handle()),
            &target,
            0,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            None,
            FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT,
        )
        .map(|handle| File::from_raw_handle(handle.0))
    }
    .map_err(|_| io::Error::last_os_error())
}

/// `open` か `names` のエラーが、ファイルが既にないことを示すかの判定。
pub fn is_gone(error: &io::Error) -> bool {
    let codes = [
        ERROR_INVALID_PARAMETER,
        ERROR_FILE_NOT_FOUND,
        ERROR_PATH_NOT_FOUND,
    ];
    codes.iter().any(|code| is_error(error, code.0))
}

/// 開いたファイルかフォルダーの、すべての名前（ハードリンク）と、親フォルダーの識別番号。
///
/// パスを介さずに 1 回で引くため、途中のフォルダーの改名や入れ替わりの影響を受けない。
pub fn names(file: &File) -> io::Result<Vec<Name>> {
    let mut buffer = vec![0u64; USUAL_BYTES / size_of::<u64>()];
    loop {
        let size = size_of_val(&*buffer);
        let mut status = IO_STATUS_BLOCK::default();
        // SAFETY: 受け取り先は `size` バイトの長さを持ち、呼び出しの間有効である。
        let result = unsafe {
            NtQueryInformationFile(
                HANDLE(file.as_raw_handle()),
                &mut status,
                buffer.as_mut_ptr().cast::<c_void>(),
                size as u32,
                FileHardLinkInformation,
            )
        };
        // SAFETY: `buffer` は初期化済みで、`size` バイトの長さを持つ。
        let bytes = unsafe { std::slice::from_raw_parts(buffer.as_ptr().cast::<u8>(), size) };
        if result == STATUS_BUFFER_OVERFLOW {
            let needed = u32_at(bytes, offset_of!(FILE_LINKS_INFORMATION, BytesNeeded)) as usize;
            buffer = vec![0; needed.max(size * 2).div_ceil(size_of::<u64>())];
            continue;
        }
        if result.is_err() {
            // SAFETY: 値を変換するだけで、ポインタを渡さない。
            let code = unsafe { RtlNtStatusToDosError(result) };
            return Err(io::Error::from_raw_os_error(code as i32));
        }
        return Ok(entries(bytes));
    }
}

/// 受け取ったバイト列からの、名前の取り出し。
fn entries(bytes: &[u8]) -> Vec<Name> {
    let count = u32_at(bytes, offset_of!(FILE_LINKS_INFORMATION, EntriesReturned));
    let mut at = offset_of!(FILE_LINKS_INFORMATION, Entry);
    let mut names = Vec::new();
    for _ in 0..count {
        let entry = &bytes[at..];
        let length = u32_at(
            entry,
            offset_of!(FILE_LINK_ENTRY_INFORMATION, FileNameLength),
        );
        let start = offset_of!(FILE_LINK_ENTRY_INFORMATION, FileName);
        let (units, _) = entry[start..start + length as usize * 2].as_chunks();
        let units: Vec<u16> = units.iter().map(|&unit| u16::from_le_bytes(unit)).collect();
        names.push(Name {
            parent: u32_at(entry, offset_of!(FILE_LINK_ENTRY_INFORMATION, ParentFileId)),
            text: String::from_utf16_lossy(&units),
        });
        at += u32_at(
            entry,
            offset_of!(FILE_LINK_ENTRY_INFORMATION, NextEntryOffset),
        ) as usize;
    }
    names
}

/// `at` から始まる 32 ビットの数。
fn u32_at(bytes: &[u8], at: usize) -> u32 {
    let mut value = [0; 4];
    value.copy_from_slice(&bytes[at..at + 4]);
    u32::from_le_bytes(value)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::journal::record;
    use crate::journal::tests::{Place, place};
    use std::fs;
    use std::fs::OpenOptions;
    use std::os::windows::fs::OpenOptionsExt;

    /// 中身を読まずに開いたファイル。
    fn opened(place: &Place, folder: &str, name: &str) -> File {
        OpenOptions::new()
            .access_mode(0)
            .open(place.path(folder).join(name))
            .unwrap()
    }

    /// 名前と、親フォルダーの識別番号の組。
    fn sorted(file: &File) -> Vec<(String, u32)> {
        let names = names(file).unwrap().into_iter();
        let mut names: Vec<_> = names.map(|name| (name.text, name.parent)).collect();
        names.sort();
        names
    }

    /// フォルダーの識別番号。
    fn number(place: &Place, folder: &str) -> u32 {
        record(place.path("").join(folder)).unwrap()
    }

    #[test]
    fn idx_11_every_name_of_a_file_with_many_links_is_read() {
        let place = place("many-links", &["対象/元.txt", "対象の外/"]);
        let mut expected = vec![("元.txt".to_owned(), number(&place, "対象"))];
        for at in 0..1000 {
            let name = format!("{at:03}-{}.txt", "長".repeat(60));
            let (from, to) = (place.path("対象/元.txt"), place.path("対象の外"));
            fs::hard_link(from, to.join(&name)).unwrap();
            expected.push((name, number(&place, "対象の外")));
        }
        expected.sort();
        assert_eq!(sorted(&opened(&place, "対象", "元.txt")), expected);
    }

    #[test]
    fn idx_11_a_link_outside_replaced_by_another_file_keeps_the_name_inside() {
        let place = place("replaced", &["対象/中.txt", "対象の外/別.txt"]);
        let outer = place.path("対象の外/外.txt");
        fs::hard_link(place.path("対象/中.txt"), &outer).unwrap();
        let file = opened(&place, "対象の外", "外.txt");
        fs::remove_file(&outer).unwrap();
        fs::rename(place.path("対象の外/別.txt"), &outer).unwrap();
        let inside = ("中.txt".to_owned(), number(&place, "対象"));
        assert!(sorted(&file).contains(&inside));
    }

    #[test]
    fn idx_13_the_folder_is_known_wherever_it_has_moved() {
        let place = place("moved", &["対象/一/a.txt", "対象/二/b.txt"]);
        let [one, two] = ["対象/一", "対象/二"].map(|path| place.path(path));
        let [former, latter] = ["対象\\一", "対象\\二"].map(|folder| number(&place, folder));
        let found = |folder: &str, name: &str| sorted(&opened(&place, folder, name));
        fs::rename(&one, place.path("対象の外/一")).unwrap();
        assert_eq!(found("対象の外/一", "a.txt"), [("a.txt".into(), former)]);
        fs::rename(&two, &one).unwrap();
        assert_eq!(found("対象/一", "b.txt"), [("b.txt".into(), latter)]);
    }

    #[test]
    fn idx_14_a_deleted_file_has_no_name_in_its_folder() {
        let place = place("deleted", &["対象/a.txt"]);
        let file = opened(&place, "対象", "a.txt");
        fs::remove_file(place.path("対象/a.txt")).unwrap();
        let folder = number(&place, "対象");
        let names = names(&file).unwrap_or_default();
        assert!(names.iter().all(|name| name.parent != folder));
    }
}

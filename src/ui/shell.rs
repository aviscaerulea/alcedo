//! Windows のシェルとのやり取り。

use crate::ui::wide;
use rapiq::engine::{App, Found};
use std::collections::HashSet;
use std::io;
use std::os::windows::process::CommandExt;
use std::process::Command;
use windows::Win32::Foundation::{HANDLE, HWND};
use windows::Win32::Storage::FileSystem::{FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_NORMAL};
use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoTaskMemFree};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData,
};
use windows::Win32::System::Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock};
use windows::Win32::System::Ole::CF_UNICODETEXT;
use windows::Win32::System::Threading::CREATE_NO_WINDOW;
use windows::Win32::UI::Shell::Common::ITEMIDLIST;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::{HICON, SW_SHOWNORMAL};
use windows::core::{HSTRING, PCWSTR, PWSTR, Result, w};

/// アイコンの種類。
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum IconKey {
    /// フォルダー。
    Folder,
    /// 拡張子（なければ空文字列）。
    Extension(String),
    /// アプリの識別子。
    App(String),
}

/// 呼び出したスレッドでの、シェルの部品の利用の開始。
pub fn initialize() {
    // SAFETY: 自分のスレッドの初期化だけを行い、ポインタを渡さない。
    let _ = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
}

/// スタートメニューのアプリの一覧。
pub fn list_apps() -> Result<Vec<App>> {
    // SAFETY: 受け取った COM オブジェクトと文字列を、このスレッドの中だけで使う。
    unsafe {
        let folder: IShellItem = SHGetKnownFolderItem(&FOLDERID_AppsFolder, KF_FLAG_DEFAULT, None)?;
        let items: IEnumShellItems = folder.BindToHandler(None, &BHID_EnumItems)?;
        let mut apps = Vec::new();
        let mut seen = HashSet::new();
        loop {
            let mut next = [None];
            let mut count = 0;
            items.Next(&mut next, Some(&mut count))?;
            let Some(item) = next[0].take().filter(|_| count == 1) else {
                return Ok(apps);
            };
            let name = text(item.GetDisplayName(SIGDN_NORMALDISPLAY)?);
            let id = text(item.GetDisplayName(SIGDN_PARENTRELATIVEPARSING)?);
            if seen.insert(id.clone()) {
                apps.push(App { name, id });
            }
        }
    }
}

/// シェルから受け取った文字列の取り出しと解放。
fn text(value: PWSTR) -> String {
    // SAFETY: シェルが割り当てた、終端のある文字列で、ここで 1 回だけ解放する。
    unsafe {
        let text = String::from_utf16_lossy(value.as_wide());
        CoTaskMemFree(Some(value.0.cast()));
        text
    }
}

/// 見つかったものを開く処理。
pub fn open(found: &Found) -> io::Result<()> {
    let target = match found {
        Found::App(app) => format!(r"shell:AppsFolder\{}", app.id),
        Found::File { path, .. } => path.clone(),
    };
    let folder = match found {
        Found::File {
            path,
            folder: false,
        } => path
            .rsplit_once('\\')
            .map(|(parent, _)| format!("{parent}\\")),
        _ => None,
    };
    let target = wide(&target);
    let folder = folder.as_deref().map(wide);
    let mut info = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOASYNC | SEE_MASK_FLAG_NO_UI,
        lpFile: PCWSTR(target.as_ptr()),
        lpDirectory: folder
            .as_ref()
            .map_or(PCWSTR::null(), |folder| PCWSTR(folder.as_ptr())),
        nShow: SW_SHOWNORMAL.0,
        ..Default::default()
    };
    // SAFETY: 構造体と文字列は呼び出しの間有効である。
    unsafe { ShellExecuteExW(&mut info) }.map_err(io::Error::other)
}

/// ファイルかフォルダーを、入っているフォルダーの中で選択した表示。
///
/// フォルダーの表示を引き受けているアプリ（Directory Opus など）が開く。
pub fn reveal(path: &str) -> io::Result<()> {
    let id = ItemId::parse(path)?;
    // SAFETY: `id` は呼び出しの間有効である。
    unsafe { SHOpenFolderAndSelectItems(id.0, None, 0) }.map_err(io::Error::other)
}

/// シェルの項目の識別子。
struct ItemId(*mut ITEMIDLIST);

impl ItemId {
    /// 表示名の解釈。
    fn parse(name: &str) -> io::Result<Self> {
        let mut id = std::ptr::null_mut();
        // SAFETY: 文字列と受け取り先は呼び出しの間有効である。
        unsafe { SHParseDisplayName(&HSTRING::from(name), None, &mut id, 0, None) }
            .map_err(io::Error::other)?;
        Ok(ItemId(id))
    }
}

impl Drop for ItemId {
    fn drop(&mut self) {
        // SAFETY: シェルが割り当てた識別子を、ここで 1 回だけ解放する。
        unsafe { CoTaskMemFree(Some(self.0.cast_const().cast())) };
    }
}

/// アイコンの読み込み。
///
/// ファイルのアイコンは拡張子だけで決め、ファイルに触れない。
pub fn load_icon(key: &IconKey) -> Option<HICON> {
    let mut info = SHFILEINFOW::default();
    let size = size_of::<SHFILEINFOW>() as u32;
    let flags = SHGFI_ICON | SHGFI_LARGEICON;
    let by_name = |name: &str, attributes, info: &mut SHFILEINFOW| {
        // SAFETY: 文字列と受け取り先は呼び出しの間有効である。
        unsafe {
            SHGetFileInfoW(
                &HSTRING::from(name),
                attributes,
                Some(info),
                size,
                flags | SHGFI_USEFILEATTRIBUTES,
            )
        }
    };
    let found = match key {
        IconKey::Folder => by_name("folder", FILE_ATTRIBUTE_DIRECTORY, &mut info),
        IconKey::Extension(extension) => by_name(
            &format!("file.{extension}"),
            FILE_ATTRIBUTE_NORMAL,
            &mut info,
        ),
        IconKey::App(app) => {
            let id = ItemId::parse(&format!(r"shell:AppsFolder\{app}")).ok()?;
            // SAFETY: `SHGFI_PIDL` を付けたとき、先頭の引数は識別子を指すポインタとして扱われる。
            unsafe {
                SHGetFileInfoW(
                    PCWSTR(id.0.cast()),
                    FILE_ATTRIBUTE_NORMAL,
                    Some(&mut info),
                    size,
                    flags | SHGFI_PIDL,
                )
            }
        }
    };
    (found != 0 && !info.hIcon.is_invalid()).then_some(info.hIcon)
}

/// 文字列のクリップボードへのコピー。
pub fn copy(owner: HWND, text: &str) -> Result<()> {
    let units: Vec<u16> = text.encode_utf16().chain([0]).collect();
    // SAFETY: 確保したメモリの範囲だけに書き込み、成功した後の所有権は Windows に移る。
    unsafe {
        OpenClipboard(Some(owner))?;
        let result = (|| {
            EmptyClipboard()?;
            let memory = GlobalAlloc(GMEM_MOVEABLE, units.len() * 2)?;
            let place = GlobalLock(memory).cast::<u16>();
            place.copy_from_nonoverlapping(units.as_ptr(), units.len());
            let _ = GlobalUnlock(memory);
            SetClipboardData(CF_UNICODETEXT.0 as u32, Some(HANDLE(memory.0)))?;
            Ok(())
        })();
        CloseClipboard()?;
        result
    }
}

/// 管理者権限の索引役の、タスク スケジューラからの起動。
pub fn launch_indexer(task: &str) -> io::Result<()> {
    let output = Command::new("schtasks.exe")
        .args(["/run", "/tn", task])
        .creation_flags(CREATE_NO_WINDOW.0)
        .output()?;
    if output.status.success() {
        Ok(())
    } else {
        Err(io::Error::other(
            "索引の更新役を起動できません。task install で登録してください。",
        ))
    }
}

/// フォルダーを選ぶダイアログ。
///
/// 取り消したときは `None` を返す。
pub fn pick_folder(owner: HWND) -> Option<String> {
    use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
    // SAFETY: 受け取った COM オブジェクトと文字列を、このスレッドの中だけで使う。
    unsafe {
        let dialog: IFileOpenDialog =
            CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER).ok()?;
        dialog
            .SetOptions(FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM)
            .ok()?;
        dialog.SetTitle(w!("フォルダーを選択")).ok()?;
        dialog.Show(Some(owner)).ok()?;
        Some(text(
            dialog
                .GetResult()
                .ok()?
                .GetDisplayName(SIGDN_FILESYSPATH)
                .ok()?,
        ))
    }
}

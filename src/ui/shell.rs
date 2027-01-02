//! Windows のシェルとのやり取り。

use crate::ui::menu::FIRST_SYSTEM;
use crate::ui::wide;
use alcedo::engine::{App, Found};
use alcedo::settings::Font;
use std::cell::RefCell;
use std::collections::HashSet;
use std::io;
use std::ops::RangeInclusive;
use std::os::windows::process::CommandExt;
use std::path::Path;
use std::process::Command;
use windows::Win32::Foundation::{
    ERROR_CANCELLED, GlobalFree, HANDLE, HWND, LPARAM, LRESULT, MAX_PATH, POINT, PROPERTYKEY,
    WPARAM,
};
use windows::Win32::Graphics::Gdi::{
    DEFAULT_CHARSET, FW_NORMAL, GetDC, GetDeviceCaps, LOGFONTW, LOGPIXELSY, ReleaseDC,
};
use windows::Win32::Storage::FileSystem::{
    FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_NORMAL, MOVE_FILE_FLAGS, MoveFileExW,
};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree,
};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData,
};
use windows::Win32::System::Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock};
use windows::Win32::System::Ole::{CF_UNICODETEXT, OleInitialize};
use windows::Win32::System::Threading::CREATE_NO_WINDOW;
use windows::Win32::UI::Controls::Dialogs::{
    CF_INITTOLOGFONTSTRUCT, CF_LIMITSIZE, CF_NOSCRIPTSEL, CF_NOVERTFONTS, CHOOSEFONTW, ChooseFontW,
};
use windows::Win32::UI::Shell::Common::ITEMIDLIST;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{GUID, HRESULT, HSTRING, Interface, PCSTR, PCWSTR, PWSTR, Result, w};

const COPYENGINE_E_USER_CANCELLED: HRESULT = HRESULT(0x8027_0000_u32 as i32);
const CMIC_MASK_UNICODE: u32 = 0x4000;
const SYSTEM_LINK_TARGET_PARSING_PATH: PROPERTYKEY = PROPERTYKEY {
    fmtid: GUID::from_u128(0xb9b4b3fc_2b51_4a42_b5d8_324146afcf25),
    pid: 2,
};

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

/// 画面のスレッドで、クリップボードも含めてシェルの部品を使う準備。
pub fn initialize_window_thread() {
    // SAFETY: 自分のスレッドの初期化だけを行い、ポインタを渡さない。
    let _ = unsafe { OleInitialize(None) };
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

/// シェルに渡す名前。取り違えのおそれがあるときは、理由を返す。
fn shell_name(found: &Found) -> io::Result<String> {
    match found {
        Found::App(app) => Ok(format!(r"shell:AppsFolder\{}", app.id)),
        Found::File { path, .. } => shell_path(path).map(str::to_owned),
    }
}

/// シェルに渡すパス。取り違えのおそれがあるときは、理由を返す。
fn shell_path(path: &str) -> io::Result<&str> {
    if has_trimmed_name(path) {
        return Err(io::Error::other(
            "名前かフォルダー名の末尾にピリオドか空白があり、Windows が別のものと取り違えるおそれがあります。",
        ));
    }
    Ok(path)
}

/// 通常のパスとして渡すと、Windows が末尾のピリオドか空白を落とす名前を含むかの判定。
fn has_trimmed_name(path: &str) -> bool {
    path.split('\\').any(|name| name.ends_with(['.', ' ']))
}

/// 見つかったものを開く処理。
///
/// 管理者権限の確認などを利用者が取り消したときは `false` を返す。
pub fn open(found: &Found) -> io::Result<bool> {
    let name = shell_name(found)?;
    let is_done = match found {
        Found::App(_) => open_name(&name)?,
        Found::File { folder, .. } => open_file(&name, *folder)?,
    };
    // リンク先のないショートカットでも、Windows は利用者の取り消しと同じエラーを返す。
    if !is_done && let Some(target) = lost_target(&name) {
        return Err(io::Error::other(format!(
            "リンク先の「{target}」が見つかりません。"
        )));
    }
    Ok(is_done)
}

/// ファイルかフォルダーを開く処理。取り消しを示すエラーのときは `false` を返す。
fn open_file(path: &str, folder: bool) -> io::Result<bool> {
    let id = ItemId::parse(path)?;
    let parent = path
        .rsplit_once('\\')
        .filter(|_| !folder)
        .map(|(parent, _)| wide(&format!("{parent}\\")));
    execute(SHELLEXECUTEINFOW {
        fMask: SEE_MASK_IDLIST,
        lpIDList: id.0.cast(),
        lpDirectory: parent
            .as_ref()
            .map_or(PCWSTR::null(), |parent| PCWSTR(parent.as_ptr())),
        ..Default::default()
    })
}

/// ショートカットの、見つからないリンク先。
///
/// `name` がショートカットでないときと、リンク先があるときは `None` を返す。
fn lost_target(name: &str) -> Option<String> {
    let id = ItemId::parse(name).ok()?;
    // SAFETY: 識別子と値の名前は呼び出しの間有効で、COM オブジェクトはこのスレッドの中だけで使う。
    let target = unsafe {
        let item: IShellItem2 = SHCreateItemFromIDList(id.0).ok()?;
        text(item.GetString(&SYSTEM_LINK_TARGET_PARSING_PATH).ok()?)
    };
    (!Path::new(&target).exists()).then_some(target)
}

/// ウェブページを、既定のブラウザで開く処理。
pub fn open_page(url: &str) -> io::Result<()> {
    open_name(url).map(|_| ())
}

/// 名前で指すものを開く処理。取り消しを示すエラーのときは `false` を返す。
fn open_name(name: &str) -> io::Result<bool> {
    let name = wide(name);
    execute(SHELLEXECUTEINFOW {
        lpFile: PCWSTR(name.as_ptr()),
        ..Default::default()
    })
}

/// Windows に登録されたアプリでの実行。取り消しを示すエラーのときは `false` を返す。
fn execute(mut info: SHELLEXECUTEINFOW) -> io::Result<bool> {
    info.cbSize = size_of::<SHELLEXECUTEINFOW>() as u32;
    info.fMask |= SEE_MASK_NOASYNC | SEE_MASK_FLAG_NO_UI;
    info.nShow = SW_SHOWNORMAL.0;
    // SAFETY: 構造体と、構造体が指す先は呼び出しの間有効である。
    match unsafe { ShellExecuteExW(&mut info) } {
        Err(e) if e.code() == ERROR_CANCELLED.to_hresult() => Ok(false),
        result => result.map(|()| true).map_err(io::Error::other),
    }
}

/// ファイルかフォルダーを、入っているフォルダーの中で選択した表示。
///
/// フォルダーの表示を引き受けているアプリ（Directory Opus など）が開く。
pub fn reveal(path: &str) -> io::Result<()> {
    let id = ItemId::parse(shell_path(path)?)?;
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
            if let Err(error) = SetClipboardData(CF_UNICODETEXT.0 as u32, Some(HANDLE(memory.0))) {
                let _ = GlobalFree(Some(memory));
                return Err(error);
            }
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
            "索引を更新するプログラムを起動できません。alcedo をもう一度インストールしてください。",
        ))
    }
}

/// 名前の変更。
///
/// 同じ名前のものが既にある場合は、上書きせずにエラーを返す。
pub fn rename(from: &str, to: &str) -> Result<()> {
    // 通常のパスでは、Windows が名前の末尾のピリオドと空白を落とし、別の項目を指す。
    let is_literal = [from, to]
        .iter()
        .any(|p| p.encode_utf16().count() >= MAX_PATH as usize || has_trimmed_name(p));
    let full = |path: &str| {
        HSTRING::from(if is_literal {
            format!(r"\\?\{path}")
        } else {
            path.to_owned()
        })
    };
    // SAFETY: 文字列は呼び出しの間有効である。
    unsafe { MoveFileExW(&full(from), &full(to), MOVE_FILE_FLAGS(0)) }
}

/// ごみ箱への移動。
///
/// ごみ箱に入らないものは、完全に消してよいかを Windows が利用者に尋ねる。
/// 利用者が取り消したときは `false` を返す。
pub fn delete(owner: HWND, path: &str) -> io::Result<bool> {
    recycle(owner, shell_path(path)?).map_err(io::Error::other)
}

/// シェルでの、ごみ箱への移動。利用者が取り消したときは `false` を返す。
fn recycle(owner: HWND, path: &str) -> Result<bool> {
    // SAFETY: 受け取った COM オブジェクトを、このスレッドの中だけで使う。
    unsafe {
        let item: IShellItem = SHCreateItemFromParsingName(&HSTRING::from(path), None)?;
        let operation: IFileOperation =
            CoCreateInstance(&FileOperation, None, CLSCTX_INPROC_SERVER)?;
        operation.SetOwnerWindow(owner)?;
        operation.SetOperationFlags(FOF_ALLOWUNDO | FOF_WANTNUKEWARNING)?;
        operation.DeleteItem(&item, None)?;
        match operation.PerformOperations() {
            Err(e) if e.code() == COPYENGINE_E_USER_CANCELLED => return Ok(false),
            result => result?,
        }
        Ok(!operation.GetAnyOperationsAborted()?.as_bool())
    }
}

/// 1 つの項目に対する、Windows 標準のメニュー。
pub struct SystemMenu {
    owner: HWND,
    menu: HMENU,
    found: Found,
    context: RefCell<Option<IContextMenu>>,
}

impl SystemMenu {
    /// 空のメニューの作成。
    ///
    /// 中身は、利用者がメニューを開いたときに読み込む。
    pub fn new(owner: HWND, found: &Found) -> Result<Self> {
        Ok(SystemMenu {
            owner,
            // SAFETY: 作ったメニューは `Drop` で破棄する。
            menu: unsafe { CreatePopupMenu() }?,
            found: found.clone(),
            context: RefCell::default(),
        })
    }

    /// 組み込むメニュー。
    pub fn menu(&self) -> HMENU {
        self.menu
    }

    /// メニューの表示中に届いたメッセージの処理。
    ///
    /// 標準のメニューに関わるメッセージなら、その結果を返す。
    pub fn handle(&self, message: u32, wparam: WPARAM, lparam: LPARAM) -> Option<LRESULT> {
        if !matches!(
            message,
            WM_INITMENUPOPUP | WM_DRAWITEM | WM_MEASUREITEM | WM_MENUCHAR
        ) {
            return None;
        }
        if message == WM_INITMENUPOPUP
            && wparam.0 == self.menu.0 as usize
            && self.context.borrow().is_none()
            // SAFETY: 自分で作ったメニューだけを渡す。
            && unsafe { GetMenuItemCount(Some(self.menu)) } == 0
            && self.fill().is_err()
        {
            // SAFETY: 自分で作ったメニューと、定数の文字列だけを渡す。
            let _ = unsafe { AppendMenuW(self.menu, MF_GRAYED, 0, w!("表示できません")) };
        }
        let context = self.context.borrow().clone()?;
        let mut result = LRESULT(0);
        // SAFETY: 届いた引数をそのまま渡し、受け取り先は呼び出しの間有効である。
        unsafe {
            if let Ok(context) = context.cast::<IContextMenu3>() {
                context
                    .HandleMenuMsg2(message, wparam, lparam, Some(&mut result))
                    .ok()?;
            } else {
                let context = context.cast::<IContextMenu2>().ok()?;
                context.HandleMenuMsg(message, wparam, lparam).ok()?;
            }
        }
        Some(result)
    }

    /// 中身の読み込み。
    fn fill(&self) -> io::Result<()> {
        let id = ItemId::parse(&shell_name(&self.found)?)?;
        // SAFETY: 識別子は呼び出しの間有効で、COM オブジェクトはこのスレッドの中だけで使う。
        unsafe {
            let mut child = std::ptr::null_mut();
            let folder: IShellFolder = SHBindToParent(id.0, Some(&mut child))?;
            let context: IContextMenu =
                folder.GetUIObjectOf(self.owner, &[child.cast_const()], None)?;
            context
                .QueryContextMenu(self.menu, 0, FIRST_SYSTEM, 0x7FFF, CMF_NORMAL)
                .ok()?;
            self.context.replace(Some(context));
        }
        Ok(())
    }

    /// 選んだ項目の実行。`at` はメニューを開いた位置（画面の座標）とする。
    pub fn invoke(&self, id: u32, at: POINT) -> Result<()> {
        let Some(context) = self.context.borrow().clone() else {
            return Ok(());
        };
        let verb = (id - FIRST_SYSTEM) as usize;
        let info = CMINVOKECOMMANDINFOEX {
            cbSize: size_of::<CMINVOKECOMMANDINFOEX>() as u32,
            fMask: CMIC_MASK_UNICODE | CMIC_MASK_PTINVOKE,
            hwnd: self.owner,
            lpVerb: PCSTR(verb as _),
            lpVerbW: PCWSTR(verb as _),
            nShow: SW_SHOWNORMAL.0,
            ptInvoke: at,
            ..Default::default()
        };
        // SAFETY: 構造体は呼び出しの間有効で、大きさの項目が拡張した形であることを示す。
        unsafe { context.InvokeCommand((&raw const info).cast()) }
    }
}

/// フォルダーを選ぶダイアログ。
///
/// 取り消したときは `None` を返す。
pub fn pick_folder(owner: HWND) -> Option<String> {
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

/// フォントを選ぶダイアログ。
///
/// 選べる大きさは `sizes`（1/10 ポイント）までとし、取り消したときは `None` を返す。
/// 太字と斜体の指定は受け取らない。
pub fn pick_font(owner: HWND, now: &Font, sizes: RangeInclusive<u32>) -> Option<Font> {
    // SAFETY: 渡した構造体は呼び出しの間有効で、受け取った描画先はここで 1 回だけ返す。
    unsafe {
        let canvas = GetDC(None);
        let dpi = GetDeviceCaps(Some(canvas), LOGPIXELSY);
        ReleaseDC(None, canvas);
        let height = (now.size as i32 * dpi + 360) / 720;
        let mut chosen = LOGFONTW {
            lfHeight: -height,
            lfWeight: FW_NORMAL.0 as i32,
            lfCharSet: DEFAULT_CHARSET,
            ..Default::default()
        };
        let units = now.face.encode_utf16();
        for (slot, unit) in chosen.lfFaceName[..31].iter_mut().zip(units) {
            *slot = unit;
        }
        let mut dialog = CHOOSEFONTW {
            lStructSize: size_of::<CHOOSEFONTW>() as u32,
            hwndOwner: owner,
            lpLogFont: &mut chosen,
            Flags: CF_INITTOLOGFONTSTRUCT | CF_LIMITSIZE | CF_NOSCRIPTSEL | CF_NOVERTFONTS,
            nSizeMin: (*sizes.start() / 10) as i32,
            nSizeMax: (*sizes.end() / 10) as i32,
            ..Default::default()
        };
        if !ChooseFontW(&mut dialog).as_bool() {
            return None;
        }
        // 選択画面は整数のポイントだけを扱うため、初めに出た大きさのまま決めたときは、今の大きさを保つ。
        let shown = (height * 72 + dpi / 2) / dpi * 10;
        let size = if dialog.iPointSize == shown {
            now.size
        } else {
            (dialog.iPointSize as u32).clamp(*sizes.start(), *sizes.end())
        };
        let end = chosen.lfFaceName.iter().position(|&unit| unit == 0);
        let face = String::from_utf16_lossy(&chosen.lfFaceName[..end.unwrap_or(32)]);
        Some(Font { face, size })
    }
}

impl Drop for SystemMenu {
    fn drop(&mut self) {
        // SAFETY: 自分で作ったメニューを、ここで 1 回だけ破棄する。
        let _ = unsafe { DestroyMenu(self.menu) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::path::PathBuf;
    use windows::Win32::System::Com::IPersistFile;

    /// ショートカットの作成。
    fn link(path: &Path, target: &Path) {
        // SAFETY: 文字列は呼び出しの間有効で、COM オブジェクトはこのスレッドの中だけで使う。
        unsafe {
            let link: IShellLinkW =
                CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).unwrap();
            link.SetPath(&HSTRING::from(target)).unwrap();
            let file: IPersistFile = link.cast().unwrap();
            file.Save(&HSTRING::from(path), true).unwrap();
        }
    }

    #[test]
    fn bar_8_tells_a_lost_link_from_a_cancel() {
        initialize();
        let top = std::env::temp_dir().join(format!("alcedo-link-{}", std::process::id()));
        fs::create_dir_all(&top).unwrap();
        let target = top.join("target.txt");
        fs::write(&target, "").unwrap();
        link(&top.join("good.lnk"), &target);
        link(&top.join("lost.lnk"), &top.join("none.txt"));
        let [good, lost, plain] = ["good.lnk", "lost.lnk", "target.txt"]
            .map(|name| lost_target(top.join(name).to_str().unwrap()));
        fs::remove_dir_all(&top).unwrap();
        assert_eq!((good, plain), (None, None));
        assert!(lost.is_some_and(|path| path.ends_with("none.txt")));
    }

    #[test]
    fn act_9_refuses_a_path_the_shell_reads_as_another() {
        for path in [
            "C:\\資料.",
            "C:\\資料 ",
            "C:\\資料.\\a.txt",
            "C:\\資料 \\a.txt",
            "C:\\a.txt.",
            "C:\\a...",
        ] {
            let file = Found::File {
                path: path.into(),
                folder: false,
            };
            assert!(shell_path(path).is_err(), "{path}");
            assert!(shell_name(&file).is_err(), "{path}");
        }
        for path in [
            "C:\\",
            "C:\\.資料\\a.b.txt",
            "C:\\ 資料\\a b",
            "C:\\資料\u{3000}",
            "C:\\資料。",
        ] {
            assert_eq!(shell_path(path).unwrap(), path);
        }
        let app = Found::App(App {
            name: "例".into(),
            id: "Example.".into(),
        });
        assert_eq!(shell_name(&app).unwrap(), "shell:AppsFolder\\Example.");
    }

    #[test]
    fn act_9_the_system_menu_never_shows_the_items_of_another() {
        initialize();
        let top = std::env::temp_dir().join(format!("alcedo-menu-{}", std::process::id()));
        fs::create_dir_all(top.join("資料")).unwrap();
        let found = Found::File {
            path: top.join("資料.").to_str().unwrap().to_owned(),
            folder: true,
        };
        let filled = SystemMenu::new(HWND::default(), &found).unwrap().fill();
        fs::remove_dir_all(&top).unwrap();
        assert!(filled.is_err());
    }

    #[test]
    fn act_4_renames_long_paths() {
        let top = std::env::temp_dir().join(format!("alcedo-long-{}", std::process::id()));
        let deep = top
            .join("x".repeat(100))
            .join("y".repeat(100))
            .join("z".repeat(100));
        let whole = |path: &PathBuf| PathBuf::from(format!(r"\\?\{}", path.display()));
        let name = |path: &PathBuf| path.to_str().unwrap().to_owned();
        fs::create_dir_all(whole(&deep)).unwrap();
        let moves = [
            (deep.join("a.txt"), deep.join("b.txt")),
            (top.join("c.txt"), deep.join("c.txt")),
        ];
        let results = moves.map(|(from, to)| {
            fs::write(whole(&from), "").unwrap();
            rename(&name(&from), &name(&to)).is_ok() && whole(&to).exists()
        });
        fs::remove_dir_all(whole(&top)).unwrap();
        assert_eq!(results, [true, true]);
    }

    #[test]
    fn act_4_renames_the_item_whose_name_ends_with_a_dot_or_space() {
        let top = std::env::temp_dir().join(format!("alcedo-dot-{}", std::process::id()));
        let whole = |path: &PathBuf| PathBuf::from(format!(r"\\?\{}", path.display()));
        for (folder, file) in [
            ("資料", "plain.txt"),
            ("資料.", "dot.txt"),
            ("資料 ", "space.txt"),
        ] {
            fs::create_dir_all(whole(&top.join(folder))).unwrap();
            fs::write(whole(&top.join(folder).join(file)), "").unwrap();
        }
        let renamed = [
            ("資料.\\dot.txt", "資料.\\b.txt"),
            ("資料.", "資料2"),
            ("資料 ", "資料3"),
        ]
        .map(|(from, to)| {
            let name = |path: &str| top.join(path).to_str().unwrap().to_owned();
            rename(&name(from), &name(to)).is_ok()
        });
        let found = ["資料\\plain.txt", "資料2\\b.txt", "資料3\\space.txt"]
            .map(|path| whole(&top.join(path)).exists());
        fs::remove_dir_all(whole(&top)).unwrap();
        assert_eq!((renamed, found), ([true; 3], [true; 3]));
    }
}

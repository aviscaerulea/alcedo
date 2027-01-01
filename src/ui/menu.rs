//! 結果への操作のメニュー。

use crate::ui::shell::SystemMenu;
use crate::ui::wide;
use alcedo::engine::Exclusion;
use windows::Win32::Foundation::{HWND, POINT};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{PCWSTR, w};

const FIRST_EXCLUSION: u32 = 100;

/// Windows のメニューの項目に割り当てる最初の番号。
pub const FIRST_SYSTEM: u32 = 1000;

/// 結果への操作。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    /// 開く。
    Open,
    /// 入っているフォルダーの中で選択して表示する。
    Reveal,
    /// フルパスをコピーする。
    CopyPath,
    /// 名前をコピーする。
    CopyName,
    /// 名前を変える。
    Rename,
    /// ごみ箱へ移す。
    Delete,
    /// 除外に足す（候補の順番）。
    Exclude(usize),
    /// Windows のメニューの項目を実行する。
    System(u32),
}

const OPEN: (Action, &str) = (Action::Open, "開く(&O)\tEnter");
const COPY_NAME: (Action, &str) = (Action::CopyName, "名前をコピー(&N)");
const APP_ACTIONS: [(Action, &str); 2] = [OPEN, COPY_NAME];
const FILE_ACTIONS: [(Action, &str); 6] = [
    OPEN,
    (Action::Reveal, "フォルダーで表示(&F)\tCtrl + Enter"),
    (Action::CopyPath, "パスをコピー(&C)\tAlt + C"),
    COPY_NAME,
    (Action::Rename, "名前を変更(&M)\tF2"),
    (Action::Delete, "削除(&D)\tAlt + Delete"),
];

/// メニューの表示。
///
/// 利用者が選んだ操作を返し、選ばずに閉じたときは `None` を返す。
/// `choices` は除外の候補と減る件数で、アプリでは空とする。
pub fn choose(
    window: HWND,
    at: POINT,
    is_app: bool,
    choices: &[(Exclusion, usize)],
    system: &SystemMenu,
) -> Option<Action> {
    let actions = if is_app {
        &APP_ACTIONS[..]
    } else {
        &FILE_ACTIONS[..]
    };
    // SAFETY: 作ったメニューはここで破棄し、`system` のメニューは破棄の前に切り離す。文字列は呼び出しの間有効である。
    let chosen = unsafe {
        let menu = CreatePopupMenu().ok()?;
        let add = |id: u32, text: &str| {
            let _ = AppendMenuW(menu, MF_STRING, id as usize, PCWSTR(wide(text).as_ptr()));
        };
        let separate = || {
            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, None);
        };
        for (at, (action, text)) in actions.iter().enumerate() {
            if matches!(action, Action::CopyPath | Action::Rename) {
                separate();
            }
            add(at as u32 + 1, text);
        }
        if !choices.is_empty() {
            separate();
        }
        for (at, choice) in choices.iter().enumerate() {
            add(FIRST_EXCLUSION + at as u32, &exclusion_text(at + 1, choice));
        }
        separate();
        let _ = AppendMenuW(
            menu,
            MF_POPUP,
            system.menu().0 as usize,
            w!("Windows のメニュー(&W)"),
        );
        let chosen = TrackPopupMenu(menu, TPM_RETURNCMD, at.x, at.y, None, window, None).0 as u32;
        let last = GetMenuItemCount(Some(menu)) - 1;
        let _ = RemoveMenu(menu, last as u32, MF_BYPOSITION);
        let _ = DestroyMenu(menu);
        chosen
    };
    match chosen {
        0 => None,
        FIRST_SYSTEM.. => Some(Action::System(chosen)),
        FIRST_EXCLUSION.. => Some(Action::Exclude((chosen - FIRST_EXCLUSION) as usize)),
        _ => actions.get(chosen as usize - 1).map(|&(action, _)| action),
    }
}

/// 除外の候補を示す文。
fn exclusion_text(number: usize, (choice, count): &(Exclusion, usize)) -> String {
    let shown = |text: &str| text.replace('&', "&&");
    let text = match choice {
        Exclusion::Path(path) => format!("このフォルダーを除外：{}", shown(path)),
        Exclusion::Name(name) => {
            format!("「{}」という名前のフォルダーをすべて除外", shown(name))
        }
        Exclusion::Extension(extension) => format!("拡張子「.{}」をすべて除外", shown(extension)),
        Exclusion::File(pattern) => format!("ファイル名「{}」をすべて除外", shown(pattern)),
    };
    format!("&{number} {text}\t-{count} 件")
}

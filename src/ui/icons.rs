//! 裏で読み込むアイコン。

use crate::ui::Target;
use crate::ui::shell::{IconKey, initialize, load_icon};
use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::mpsc::{Sender, channel};
use windows::Win32::UI::WindowsAndMessaging::HICON;

/// 読み込みの終わったアイコン。
pub struct Loaded {
    key: IconKey,
    icon: Option<isize>,
}

/// 種類ごとのアイコン。
pub struct Icons {
    known: RefCell<HashMap<IconKey, Option<isize>>>,
    wanted: Sender<IconKey>,
}

impl Icons {
    /// 読み込み用のスレッドの開始。
    ///
    /// 1 つ読み終えるたびに、`message` で `Loaded` を送る。
    pub fn new(target: Target, message: u32) -> Self {
        let (wanted, requests) = channel::<IconKey>();
        std::thread::spawn(move || {
            initialize();
            for key in requests {
                let icon = load_icon(&key).map(|icon| icon.0 as isize);
                target.send(message, Loaded { key, icon });
            }
        });
        Icons {
            known: RefCell::default(),
            wanted,
        }
    }

    /// アイコンの取得。
    ///
    /// まだなければ読み込みを頼み、`None` を返す。
    pub fn get(&self, key: IconKey) -> Option<HICON> {
        let mut known = self.known.borrow_mut();
        if let Some(icon) = known.get(&key) {
            return icon.map(|icon| HICON(icon as _));
        }
        known.insert(key.clone(), None);
        let _ = self.wanted.send(key);
        None
    }

    /// 読み込みの終わったアイコンの登録。
    pub fn store(&self, loaded: Loaded) {
        self.known.borrow_mut().insert(loaded.key, loaded.icon);
    }
}

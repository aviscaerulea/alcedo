//! 画面テスト用の、管理者権限を使わない索引の作成。
//!
//! 使い方：seed <settings.toml のあるフォルダー>
//!
//! 検索する場所のフォルダーだけを載せた空の索引を、変更履歴で今の末尾にあたる位置とともに保存する。
//! この後に作ったファイルは、alcedo が変更の検知で索引に加える。

use alcedo::index::{Builder, Item};
use alcedo::journal::{self, Journal};
use alcedo::scope::Scope;
use alcedo::settings::Settings;
use alcedo::store;
use std::path::{Path, PathBuf};

/// 引数のフォルダーにある設定での、索引の保存。
fn main() {
    let data = PathBuf::from(std::env::args().nth(1).unwrap());
    let rules = Settings::load(&data.join("settings.toml")).unwrap().rules;
    let root = Path::new(&rules.roots[0]);
    let drive = &rules.roots[0][..2];
    let number = |path: &Path| journal::record(path.to_str().unwrap()).unwrap();
    let mut folders: Vec<&Path> = root.ancestors().collect();
    let top = folders.pop().unwrap();
    let scope = Scope::new(&rules);
    let mut builder = Builder::new(&scope, drive, number(top));
    for folder in folders.into_iter().rev() {
        builder.folder(Item {
            record: number(folder),
            parent: number(folder.parent().unwrap()),
            modified: 0,
            name: folder.file_name().unwrap().to_str().unwrap(),
        });
    }
    let index = builder.files().finish();
    let position = Journal::open(drive).unwrap().end();
    let path = data.join(format!("index-{}.bin", &drive[..1]));
    store::save(&path, &rules, &index, position, 1).unwrap();
}

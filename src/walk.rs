//! フォルダーの一覧をたどる索引の作成。
//!
//! MFT を読めないドライブ（Google ドライブなど）に使い、ファイルは開かない。

use crate::index::{Builder, Index};
use crate::mft::ROOT_RECORD;
use crate::protocol::Node;
use crate::scope::Scope;
use std::collections::VecDeque;
use std::fs;
use std::io;
use std::os::windows::fs::MetadataExt;
use std::path::PathBuf;
use std::time::UNIX_EPOCH;
use windows::Win32::Storage::FileSystem::FILE_ATTRIBUTE_DIRECTORY;

/// ドライブの一覧の取得と、索引の作成。
///
/// 除外に当たるフォルダーの中と、リンク先のフォルダーはたどらない。
/// アクセスを拒まれたフォルダーは飛ばし、ほかの理由で一覧を取れない場合はエラーを返す。
/// `top` はドライブの直下のパス、`stop` は中断するかどうかを返す関数とする。
pub fn read_folders(
    top: PathBuf,
    drive: &str,
    scope: &Scope,
    stop: impl Fn() -> bool,
) -> io::Result<Index> {
    let mut builder = Builder::new(scope, drive, ROOT_RECORD);
    let mut files: Vec<Node> = Vec::new();
    let mut waiting = VecDeque::from([(top, ROOT_RECORD)]);
    let mut record = ROOT_RECORD;
    while let Some((folder, parent)) = waiting.pop_front() {
        if stop() {
            return Err(io::ErrorKind::Interrupted.into());
        }
        let entries = match fs::read_dir(&folder) {
            Ok(entries) => entries,
            Err(e) if parent != ROOT_RECORD && may_skip(&e) => continue,
            Err(e) => return Err(e),
        };
        for entry in entries {
            let entry = entry?;
            let data = entry.metadata()?;
            let modified = data
                .modified()
                .ok()
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map_or(0, |d| d.as_secs().min(u32::MAX as u64) as u32);
            record += 1;
            let node = Node {
                record,
                parent,
                modified,
                name: entry.file_name().to_string_lossy().into_owned(),
            };
            if data.file_attributes() & FILE_ATTRIBUTE_DIRECTORY.0 == 0 {
                files.push(node);
            } else if builder.folder(node.item()) && data.is_dir() {
                waiting.push_back((entry.path(), record));
            }
        }
    }
    let mut builder = builder.files();
    for file in &files {
        builder.file(file.item());
    }
    Ok(builder.finish())
}

/// 飛ばして続けてよい失敗かの判定。
fn may_skip(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::PermissionDenied | io::ErrorKind::NotFound
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scope::Rules;

    fn scope() -> Scope {
        Scope::new(&Rules {
            roots: vec!["X:\\".into()],
            folder_names: vec!["skip".into()],
            extensions: vec!["tmp".into()],
            ..Rules::default()
        })
    }

    #[test]
    fn idx_3_lists_names_without_excluded_ones() {
        let top = std::env::temp_dir().join(format!("rapiq-walk-{}", std::process::id()));
        fs::create_dir_all(top.join("資料/深い")).unwrap();
        fs::create_dir_all(top.join("skip/in")).unwrap();
        for file in ["資料/深い/見積.xlsx", "資料/a.tmp", "skip/in/b.txt"] {
            fs::write(top.join(file), "").unwrap();
        }
        let index = read_folders(top.clone(), "X:", &scope(), || false).unwrap();
        let mut paths: Vec<String> = (1..index.len() as u32).map(|id| index.path(id)).collect();
        paths.sort();
        fs::remove_dir_all(&top).unwrap();
        assert_eq!(
            paths,
            ["X:\\資料", "X:\\資料\\深い", "X:\\資料\\深い\\見積.xlsx"]
        );
    }

    #[test]
    fn idx_6_does_not_follow_links() {
        let top = std::env::temp_dir().join(format!("rapiq-link-{}", std::process::id()));
        fs::create_dir_all(top.join("real")).unwrap();
        fs::write(top.join("real/a.txt"), "").unwrap();
        let made = std::process::Command::new("cmd")
            .args(["/c", "mklink", "/J"])
            .args([top.join("link"), top.join("real")])
            .output()
            .unwrap();
        assert!(made.status.success());
        let index = read_folders(top.clone(), "X:", &scope(), || false).unwrap();
        let mut paths: Vec<String> = (1..index.len() as u32).map(|id| index.path(id)).collect();
        paths.sort();
        fs::remove_dir(top.join("link")).unwrap();
        fs::remove_dir_all(&top).unwrap();
        assert_eq!(paths, ["X:\\link", "X:\\real", "X:\\real\\a.txt"]);
    }

    #[test]
    fn idx_4_missing_drive_is_an_error() {
        assert!(read_folders("Q:\\rapiq-missing".into(), "X:", &scope(), || false).is_err());
    }
}

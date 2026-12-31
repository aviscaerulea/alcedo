//! 索引のファイルへの保存と読み込み。

use crate::index::Index;
use crate::protocol::Position;
use crate::scope::Rules;
use std::fs::{self, File};
use std::io::{self, BufReader, BufWriter, Read, Write};
use std::path::Path;

const MAGIC: &[u8; 8] = b"rapiq-01";

/// 保存する索引と、その時点の情報。
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Saved {
    /// 索引。
    pub index: Index,
    /// 変更履歴の読み終えた位置。
    pub position: Position,
    /// 作った日時（1970 年からの秒数）。
    pub updated: u64,
    /// 今の検索の指定で作ったものかどうか。
    pub current: bool,
}

/// 索引の保存。
///
/// 書き終えてから置き換えるため、途中で失敗しても前のファイルが残る。
pub fn save(
    path: &Path,
    rules: &Rules,
    index: &Index,
    position: Position,
    updated: u64,
) -> io::Result<()> {
    let working = path.with_extension("new");
    let mut to = Summing {
        inner: BufWriter::with_capacity(1 << 20, File::create(&working)?),
        sum: 0,
    };
    to.write_all(MAGIC)?;
    to.write_all(&fingerprint(rules).to_le_bytes())?;
    to.write_all(&position.journal.to_le_bytes())?;
    to.write_all(&position.next.to_le_bytes())?;
    to.write_all(&updated.to_le_bytes())?;
    to.write_all(&index.folder_count.to_le_bytes())?;
    for bytes in [&index.names, &index.originals] {
        to.write_all(&(bytes.len() as u64).to_le_bytes())?;
        to.write_all(bytes)?;
    }
    for list in [
        &index.starts,
        &index.parents,
        &index.records,
        &index.modified,
        &index.hidden,
        &index.original_ids,
        &index.original_starts,
    ] {
        to.write_all(&(list.len() as u64).to_le_bytes())?;
        to.write_all(as_bytes(list))?;
    }
    let sum = to.sum;
    to.write_all(&sum.to_le_bytes())?;
    to.inner
        .into_inner()
        .map_err(|e| e.into_error())?
        .sync_all()?;
    fs::rename(working, path)
}

/// 保存した索引の読み込み。
///
/// ファイルがないか、壊れている場合は `None` を返す。
/// 保存した後に検索の指定が変わった場合は、`current` を `false` にして返す。
pub fn load(path: &Path, rules: &Rules) -> Option<Saved> {
    let file = File::open(path).ok()?;
    let size = file.metadata().ok()?.len();
    let mut from = Summing {
        inner: BufReader::with_capacity(1 << 20, file),
        sum: 0,
    };
    if &from.take::<8>()? != MAGIC {
        return None;
    }
    let current = from.take::<8>()? == fingerprint(rules).to_le_bytes();
    let position = Position {
        journal: u64::from_le_bytes(from.take()?),
        next: i64::from_le_bytes(from.take()?),
    };
    let updated = u64::from_le_bytes(from.take()?);
    let mut index = Index {
        folder_count: u32::from_le_bytes(from.take()?),
        ..Index::default()
    };
    for bytes in [&mut index.names, &mut index.originals] {
        let length = from.length(size)?;
        *bytes = vec![0; length];
        from.read_exact(bytes).ok()?;
    }
    for list in [
        &mut index.starts,
        &mut index.parents,
        &mut index.records,
        &mut index.modified,
        &mut index.hidden,
        &mut index.original_ids,
        &mut index.original_starts,
    ] {
        let length = from.length(size / 4)?;
        *list = vec![0; length];
        from.read_exact(as_bytes_mut(list)).ok()?;
    }
    let sum = from.sum;
    (u64::from_le_bytes(from.take()?) == sum).then_some(Saved {
        index,
        position,
        updated,
        current,
    })
}

/// 検索の指定を見分ける値。
fn fingerprint(rules: &Rules) -> u64 {
    fn all(list: &[String]) -> Vec<&String> {
        list.iter().collect()
    }
    let mut sum = 0;
    for list in [
        rules.active_roots(),
        all(&rules.folder_names),
        all(&rules.folder_paths),
        all(&rules.extensions),
        all(&rules.file_names),
    ] {
        for text in list {
            sum = add(sum, text.as_bytes());
        }
        sum = add(sum, &[0]);
    }
    sum
}

/// 検査値への、バイト列の足し込み。
fn add(mut sum: u64, bytes: &[u8]) -> u64 {
    let mut step =
        |word: u64| sum = (sum.rotate_left(5) ^ word).wrapping_mul(0x517C_C1B7_2722_0A95);
    let (chunks, rest) = bytes.as_chunks();
    for &chunk in chunks {
        step(u64::from_le_bytes(chunk));
    }
    let mut last = [0; 8];
    last[..rest.len()].copy_from_slice(rest);
    step(u64::from_le_bytes(last));
    step(bytes.len() as u64);
    sum
}

/// 読み書きしたバイト列の検査値を求める入出力。
struct Summing<T> {
    inner: T,
    sum: u64,
}

impl<T: Write> Summing<T> {
    /// すべての書き込み。
    fn write_all(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.sum = add(self.sum, bytes);
        self.inner.write_all(bytes)
    }
}

impl<T: Read> Summing<T> {
    /// 渡した長さの読み取り。
    fn read_exact(&mut self, bytes: &mut [u8]) -> io::Result<()> {
        self.inner.read_exact(bytes)?;
        self.sum = add(self.sum, bytes);
        Ok(())
    }

    /// 決まった長さの読み取り。
    fn take<const N: usize>(&mut self) -> Option<[u8; N]> {
        let mut bytes = [0; N];
        self.read_exact(&mut bytes).ok()?;
        Some(bytes)
    }

    /// `limit` を超えない長さの読み取り。
    fn length(&mut self, limit: u64) -> Option<usize> {
        let length = u64::from_le_bytes(self.take()?);
        (length <= limit).then_some(length as usize)
    }
}

/// 整数の列の、バイト列としての参照。
fn as_bytes(list: &[u32]) -> &[u8] {
    // SAFETY: u32 の列は隙間のないバイト列で、長さは元の列と同じ範囲に収まる。
    unsafe { std::slice::from_raw_parts(list.as_ptr().cast(), size_of_val(list)) }
}

/// 整数の列の、書き換えられるバイト列としての参照。
fn as_bytes_mut(list: &mut [u32]) -> &mut [u8] {
    // SAFETY: u32 の列は隙間のないバイト列で、どのビット列も u32 として正しい値になる。
    unsafe { std::slice::from_raw_parts_mut(list.as_mut_ptr().cast(), size_of_val(list)) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::index::{Builder, Item};
    use crate::scope::Scope;

    #[test]
    fn idx_5_exc_10_saved_index_is_restored_when_intact() {
        let rules = Rules {
            roots: vec!["C:\\".into()],
            ..Rules::default()
        };
        let scope = Scope::new(&rules);
        let mut builder = Builder::new(&scope, "C:", 5);
        builder.folder(Item {
            record: 30,
            parent: 5,
            modified: 1,
            name: "Folder",
        });
        let mut builder = builder.files();
        builder.file(Item {
            record: 31,
            parent: 30,
            modified: 2,
            name: "見積.xlsx",
        });
        let saved = Saved {
            index: builder.finish(),
            position: Position {
                journal: 3,
                next: 4,
            },
            updated: 5,
            current: true,
        };

        let path = std::env::temp_dir().join(format!("alcedo-store-{}.bin", std::process::id()));
        save(&path, &rules, &saved.index, saved.position, saved.updated).unwrap();
        assert_eq!(load(&path, &rules), Some(saved.clone()));
        assert_eq!(
            load(
                &path,
                &Rules {
                    extensions: vec!["tmp".into()],
                    ..rules.clone()
                }
            ),
            Some(Saved {
                current: false,
                ..saved
            })
        );

        let mut bytes = fs::read(&path).unwrap();
        let middle = bytes.len() / 2;
        bytes[middle] ^= 1;
        fs::write(&path, &bytes).unwrap();
        assert_eq!(load(&path, &rules), None);
        fs::write(&path, &bytes[..middle]).unwrap();
        assert_eq!(load(&path, &rules), None);
        fs::remove_file(&path).unwrap();
        assert_eq!(load(&path, &rules), None);
    }
}

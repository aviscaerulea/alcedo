//! 本体と索引役の間でやり取りするデータの形式。

use std::io::{self, Read, Write};

const TAG_END: u8 = 0;
const TAG_FOLDER: u8 = 1;
const TAG_FILE: u8 = 2;
const TAG_CHANGED: u8 = 3;
const TAG_NEW_FOLDER: u8 = 4;

const REPLY_FAILED: u8 = 0;
const REPLY_FULL: u8 = 1;
const REPLY_CHANGES: u8 = 2;

const TEXT_LIMIT: usize = 64 * 1024;

/// 変更履歴の読み終えた位置。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Position {
    /// 変更履歴の識別番号（全件を求めるときは 0）。
    pub journal: u64,
    /// 次に読む位置。
    pub next: i64,
}

/// ドライブ 1 つ分の依頼。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Request {
    /// ドライブの文字（例：`b'C'`）。
    pub drive: u8,
    /// 前回読み終えた位置。
    pub since: Position,
}

/// ドライブ 1 つ分の返答の見出し。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reply {
    /// 読み取りの失敗と、その理由。
    Failed(String),
    /// 全件が続く。
    Full(Position),
    /// 前回からの変更が続く。
    Changes(Position),
}

/// 見出しに続く 1 件。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Entry {
    /// 変更か削除のあった識別番号。
    Changed(u32),
    /// 今あるフォルダー。
    Folder(Node, bool),
    /// 今あるファイル。
    File(Node),
}

/// 名前 1 つ分の項目。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Node {
    /// 識別番号。
    pub record: u32,
    /// 親フォルダーの識別番号。
    pub parent: u32,
    /// 更新日時（1970 年からの秒数）。
    pub modified: u32,
    /// 名前。
    pub name: String,
}

/// 依頼の書き込み。
pub fn write_requests(to: &mut impl Write, requests: &[Request]) -> io::Result<()> {
    to.write_all(&[requests.len() as u8])?;
    for request in requests {
        to.write_all(&[request.drive])?;
        write_position(to, request.since)?;
    }
    to.flush()
}

/// 依頼の読み取り。
pub fn read_requests(from: &mut impl Read) -> io::Result<Vec<Request>> {
    let count = read::<1>(from)?[0];
    (0..count)
        .map(|_| {
            let drive = read::<1>(from)?[0];
            if !drive.is_ascii_alphabetic() {
                return Err(io::ErrorKind::InvalidData.into());
            }
            Ok(Request {
                drive,
                since: read_position(from)?,
            })
        })
        .collect()
}

/// 返答の見出しの書き込み。
pub fn write_reply(to: &mut impl Write, reply: &Reply) -> io::Result<()> {
    match reply {
        Reply::Failed(reason) => {
            to.write_all(&[REPLY_FAILED])?;
            write_text(to, reason)
        }
        Reply::Full(position) => {
            to.write_all(&[REPLY_FULL])?;
            write_position(to, *position)
        }
        Reply::Changes(position) => {
            to.write_all(&[REPLY_CHANGES])?;
            write_position(to, *position)
        }
    }
}

/// 返答の見出しの読み取り。
pub fn read_reply(from: &mut impl Read) -> io::Result<Reply> {
    match read::<1>(from)?[0] {
        REPLY_FAILED => Ok(Reply::Failed(read_text(from)?)),
        REPLY_FULL => Ok(Reply::Full(read_position(from)?)),
        REPLY_CHANGES => Ok(Reply::Changes(read_position(from)?)),
        _ => Err(io::ErrorKind::InvalidData.into()),
    }
}

/// 変更のあった識別番号の書き込み。
pub fn write_changed(to: &mut impl Write, record: u32) -> io::Result<()> {
    to.write_all(&[TAG_CHANGED])?;
    to.write_all(&record.to_le_bytes())
}

/// フォルダーの書き込み。
///
/// `new` は、前回の読み取りより後に作られたかどうかとする。
pub fn write_folder(
    to: &mut impl Write,
    item: crate::index::Item<'_>,
    new: bool,
) -> io::Result<()> {
    write_node(to, if new { TAG_NEW_FOLDER } else { TAG_FOLDER }, item)
}

/// ファイルの書き込み。
pub fn write_file(to: &mut impl Write, item: crate::index::Item<'_>) -> io::Result<()> {
    write_node(to, TAG_FILE, item)
}

/// ドライブ 1 つ分の終わりの書き込み。
pub fn write_end(to: &mut impl Write) -> io::Result<()> {
    to.write_all(&[TAG_END])
}

/// 1 件の読み取り。
///
/// ドライブ 1 つ分の終わりで `None` を返す。
pub fn read_entry(from: &mut impl Read) -> io::Result<Option<Entry>> {
    Ok(Some(match read::<1>(from)?[0] {
        TAG_END => return Ok(None),
        TAG_CHANGED => Entry::Changed(u32::from_le_bytes(read(from)?)),
        TAG_FOLDER => Entry::Folder(read_node(from)?, false),
        TAG_NEW_FOLDER => Entry::Folder(read_node(from)?, true),
        TAG_FILE => Entry::File(read_node(from)?),
        _ => return Err(io::ErrorKind::InvalidData.into()),
    }))
}

/// 名前 1 つ分の書き込み。
fn write_node(to: &mut impl Write, tag: u8, item: crate::index::Item<'_>) -> io::Result<()> {
    let mut head = [tag; 13];
    head[1..5].copy_from_slice(&item.record.to_le_bytes());
    head[5..9].copy_from_slice(&item.parent.to_le_bytes());
    head[9..13].copy_from_slice(&item.modified.to_le_bytes());
    to.write_all(&head)?;
    write_text(to, item.name)
}

/// 名前 1 つ分の読み取り。
fn read_node(from: &mut impl Read) -> io::Result<Node> {
    Ok(Node {
        record: u32::from_le_bytes(read(from)?),
        parent: u32::from_le_bytes(read(from)?),
        modified: u32::from_le_bytes(read(from)?),
        name: read_text(from)?,
    })
}

/// 読み終えた位置の書き込み。
fn write_position(to: &mut impl Write, position: Position) -> io::Result<()> {
    to.write_all(&position.journal.to_le_bytes())?;
    to.write_all(&position.next.to_le_bytes())
}

/// 読み終えた位置の読み取り。
fn read_position(from: &mut impl Read) -> io::Result<Position> {
    Ok(Position {
        journal: u64::from_le_bytes(read(from)?),
        next: i64::from_le_bytes(read(from)?),
    })
}

/// 文字列の書き込み。
fn write_text(to: &mut impl Write, text: &str) -> io::Result<()> {
    to.write_all(&(text.len() as u32).to_le_bytes())?;
    to.write_all(text.as_bytes())
}

/// 文字列の読み取り。
fn read_text(from: &mut impl Read) -> io::Result<String> {
    let length = u32::from_le_bytes(read(from)?) as usize;
    if length > TEXT_LIMIT {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut bytes = vec![0; length];
    from.read_exact(&mut bytes)?;
    String::from_utf8(bytes).map_err(|_| io::ErrorKind::InvalidData.into())
}

/// 決まった長さの読み取り。
fn read<const N: usize>(from: &mut impl Read) -> io::Result<[u8; N]> {
    let mut bytes = [0; N];
    from.read_exact(&mut bytes)?;
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::index::Item;

    #[test]
    fn requests_and_replies_survive_the_trip() {
        let position = Position {
            journal: 7,
            next: -1,
        };
        let requests = [
            Request {
                drive: b'C',
                since: position,
            },
            Request {
                drive: b'D',
                since: Position::default(),
            },
        ];
        let mut bytes = Vec::new();
        write_requests(&mut bytes, &requests).unwrap();
        assert_eq!(read_requests(&mut bytes.as_slice()).unwrap(), requests);

        let mut bytes = Vec::new();
        write_reply(&mut bytes, &Reply::Failed("読めない".into())).unwrap();
        write_reply(&mut bytes, &Reply::Changes(position)).unwrap();
        write_changed(&mut bytes, 9).unwrap();
        write_folder(
            &mut bytes,
            Item {
                record: 9,
                parent: 5,
                modified: 1,
                name: "営業",
            },
            true,
        )
        .unwrap();
        write_end(&mut bytes).unwrap();
        let from = &mut bytes.as_slice();
        assert_eq!(read_reply(from).unwrap(), Reply::Failed("読めない".into()));
        assert_eq!(read_reply(from).unwrap(), Reply::Changes(position));
        assert_eq!(read_entry(from).unwrap(), Some(Entry::Changed(9)));
        let node = Node {
            record: 9,
            parent: 5,
            modified: 1,
            name: "営業".into(),
        };
        assert_eq!(read_entry(from).unwrap(), Some(Entry::Folder(node, true)));
        assert_eq!(read_entry(from).unwrap(), None);
        assert!(read_entry(from).is_err());
    }
}

//! NTFS のドライブの MFT と変更履歴の読み取り。管理者権限が要る。

use crate::index::Item;
use crate::links;
use crate::mft::{self, AttributeList, FIRST_USER_RECORD, Name, ROOT_RECORD, Record, Run};
use crate::protocol::{self, Position, Reply, Request};
use std::collections::HashMap;
use std::ffi::c_void;
use std::fs::{File, OpenOptions};
use std::io::{self, Write};
use std::ops::Range;
use std::os::windows::fs::{FileExt, OpenOptionsExt};
use std::os::windows::io::AsRawHandle;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use windows::Win32::Foundation::{
    ERROR_ACCESS_DENIED, ERROR_HANDLE_EOF, ERROR_INVALID_PARAMETER, ERROR_JOURNAL_ENTRY_DELETED,
    ERROR_JOURNAL_NOT_ACTIVE, HANDLE,
};
use windows::Win32::Storage::FileSystem::{FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE};
use windows::Win32::System::IO::DeviceIoControl;
use windows::Win32::System::Ioctl::*;

const MFT_RECORD: u32 = 0;
const SCAN_BYTES: usize = 4 << 20;
const JOURNAL_BYTES: usize = 1 << 20;
const JOURNAL_MAXIMUM: u64 = 64 << 20;
const JOURNAL_GROWTH: u64 = 8 << 20;
const UNWRITTEN_PERIOD: Duration = Duration::from_secs(600);
pub(crate) const CHANGES_LIMIT: usize = 200_000;

/// 開いた NTFS のドライブ。
struct Volume {
    file: File,
    cluster: u64,
    record_size: usize,
    record_count: u64,
}

/// 断片の切れ目をまたぐレコードの切り出し。
struct Splitter {
    size: usize,
    rest: Vec<u8>,
    number: u64,
}

impl Splitter {
    /// 続きのバイト列の取り込みと、そろったレコードの受け渡し。
    fn take(&mut self, bytes: &mut [u8], mut each: impl FnMut(u64, &mut [u8])) {
        let missing = (self.size - self.rest.len()) % self.size;
        let (head, body) = bytes.split_at_mut(missing.min(bytes.len()));
        self.rest.extend_from_slice(head);
        if self.rest.len() == self.size {
            each(self.number, &mut self.rest);
            self.number += 1;
            self.rest.clear();
        }
        let mut chunks = body.chunks_exact_mut(self.size);
        for chunk in &mut chunks {
            each(self.number, chunk);
            self.number += 1;
        }
        self.rest.extend_from_slice(chunks.into_remainder());
    }
}

/// 変更履歴から集めた、変更のあったレコードの番号と、その間に作られたかどうか。
type Touched = HashMap<u32, bool>;

/// 依頼されたドライブの読み取りと、返答の書き込み。
///
/// 前回の位置から読めて、変更のあったレコードが `CHANGES_LIMIT` 件以下のときは変更分を、それ以外は全件を返す。
/// ドライブを読めない場合は、理由を返答に書いて次のドライブへ進む。
pub fn answer(requests: &[Request], to: &mut impl Write) -> io::Result<()> {
    for request in requests {
        match Volume::open(request.drive).and_then(|volume| read(&volume, request.since)) {
            Ok(Reading::Full(position, harvest, touched)) => {
                protocol::write_reply(to, &Reply::Full(position))?;
                write_full(to, &harvest, &touched)?;
            }
            Ok(Reading::Changes(position, touched)) => {
                protocol::write_reply(to, &Reply::Changes(position))?;
                write_changes(to, &touched)?;
            }
            Err(error) => protocol::write_reply(to, &Reply::Failed(error.to_string()))?,
        }
    }
    to.flush()
}

/// 1 つのドライブから読み取った内容。
enum Reading {
    Full(Position, Harvest, Vec<Current>),
    Changes(Position, Vec<Current>),
}

/// 変更のあったレコードの、今の内容。
struct Current {
    record: u32,
    created: bool,
    content: Option<Record>,
}

/// ドライブの読み取り。
fn read(volume: &Volume, since: Position) -> io::Result<Reading> {
    let journal = volume.journal()?;
    if since.journal == journal.UsnJournalID
        && let Some((next, touched)) =
            volume.touched(journal.UsnJournalID, since.next, UNIX_EPOCH)?
        && touched.len() <= CHANGES_LIMIT
    {
        return Ok(Reading::Changes(
            Position {
                journal: since.journal,
                next,
            },
            volume.current(touched)?,
        ));
    }
    let after = SystemTime::now() - UNWRITTEN_PERIOD;
    let harvest = volume.harvest()?;
    let journal = volume.journal()?;
    let (next, touched) = volume
        .touched(journal.UsnJournalID, journal.FirstUsn, after)?
        .ok_or_else(|| io::Error::other("読み取り中に変更履歴が途切れた"))?;
    Ok(Reading::Full(
        Position {
            journal: journal.UsnJournalID,
            next,
        },
        harvest,
        volume.current(touched)?,
    ))
}

/// 全件の書き込み。
///
/// 読み取り中に変わったレコードは、`touched` の内容で置き換える。
fn write_full(to: &mut impl Write, harvest: &Harvest, touched: &[Current]) -> io::Result<()> {
    let replaced: std::collections::HashSet<u32> = touched.iter().map(|c| c.record).collect();
    for folder in [true, false] {
        for name in &harvest.names {
            if harvest.folder[name.record as usize] == folder && !replaced.contains(&name.record) {
                let item = harvest.item(name);
                if folder {
                    protocol::write_folder(to, item, false)?
                } else {
                    protocol::write_file(to, item)?
                }
            }
        }
        write_current(to, touched, folder)?;
    }
    protocol::write_end(to)
}

/// 変更分の書き込み。
fn write_changes(to: &mut impl Write, touched: &[Current]) -> io::Result<()> {
    for current in touched {
        protocol::write_changed(to, current.record)?;
    }
    write_current(to, touched, true)?;
    write_current(to, touched, false)?;
    protocol::write_end(to)
}

/// 変更のあったレコードのうち、フォルダーかファイルの一方の書き込み。
fn write_current(to: &mut impl Write, touched: &[Current], folder: bool) -> io::Result<()> {
    for current in touched {
        let Some(content) = current.content.as_ref().filter(|c| c.folder == folder) else {
            continue;
        };
        for name in &content.names {
            let item = Item {
                record: current.record,
                parent: name.parent,
                modified: content.modified,
                name: &name.text,
            };
            if folder {
                protocol::write_folder(to, item, current.created)?;
            } else {
                protocol::write_file(to, item)?;
            }
        }
    }
    Ok(())
}

/// 全件の読み取りで集めた名前。
#[derive(Default)]
struct Harvest {
    texts: String,
    names: Vec<HarvestedName>,
    folder: Vec<bool>,
    modified: Vec<u32>,
}

/// 集めた名前 1 つ分。
struct HarvestedName {
    record: u32,
    parent: u32,
    start: u32,
    length: u16,
}

impl Harvest {
    /// レコードの取り込み。
    fn add(&mut self, number: u32, content: Record) {
        let owner = content.base.unwrap_or(number);
        if content.base.is_none() {
            self.folder[number as usize] = content.folder;
            self.modified[number as usize] = content.modified;
        }
        if owner < FIRST_USER_RECORD {
            return;
        }
        for Name { parent, text } in content.names {
            self.names.push(HarvestedName {
                record: owner,
                parent,
                start: self.texts.len() as u32,
                length: text.len() as u16,
            });
            self.texts.push_str(&text);
        }
    }

    /// 返答に書く形への変換。
    fn item(&self, name: &HarvestedName) -> Item<'_> {
        let start = name.start as usize;
        Item {
            record: name.record,
            parent: name.parent,
            modified: self.modified[name.record as usize],
            name: &self.texts[start..start + name.length as usize],
        }
    }
}

impl Volume {
    /// ドライブの読み取り専用での開始。
    fn open(drive: u8) -> io::Result<Self> {
        let file = OpenOptions::new()
            .read(true)
            .share_mode((FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE).0)
            .open(format!(r"\\.\{}:", drive as char))?;
        let mut data = NTFS_VOLUME_DATA_BUFFER::default();
        control(
            &file,
            FSCTL_GET_NTFS_VOLUME_DATA,
            &(),
            as_bytes_mut(&mut data),
        )?;
        let record_size = data.BytesPerFileRecordSegment as usize;
        Ok(Volume {
            file,
            cluster: data.BytesPerCluster as u64,
            record_size,
            record_count: data.MftValidDataLength as u64 / record_size as u64,
        })
    }

    /// 今のレコード 1 件の読み取り。
    fn record(&self, number: u32) -> io::Result<Option<Record>> {
        let input = NTFS_FILE_RECORD_INPUT_BUFFER {
            FileReferenceNumber: number as i64,
        };
        let head = std::mem::offset_of!(NTFS_FILE_RECORD_OUTPUT_BUFFER, FileRecordBuffer);
        let mut output = vec![0u8; head + self.record_size];
        match control(&self.file, FSCTL_GET_NTFS_FILE_RECORD, &input, &mut output) {
            Err(e) if is_error(&e, ERROR_INVALID_PARAMETER.0) => return Ok(None),
            other => other?,
        };
        let found = u64::from_le_bytes(output[..8].try_into().unwrap()) as u32;
        Ok(if found != number {
            None
        } else {
            mft::parse_restored(&output[head..])
        })
    }

    /// 続きのレコードの名前と `$DATA` も含めた、レコード 1 件の読み取り。
    ///
    /// 属性の一覧がクラスタにあるファイルでは、名前だけを、ファイルを開いて引く。
    /// クラスタの内容には、ディスクに書く前の変更が入っていないためである。
    fn whole_record(&self, number: u32) -> io::Result<Option<Record>> {
        let Some(mut record) = self.record(number)?.filter(|r| r.base.is_none()) else {
            return Ok(None);
        };
        let list = match record.list.take() {
            None => return Ok(Some(record)),
            Some(AttributeList::Here(bytes)) => bytes,
            Some(AttributeList::Elsewhere(runs, length)) if number == MFT_RECORD => {
                self.read_runs(&runs, length)?
            }
            Some(AttributeList::Elsewhere(..)) => {
                let names = self.names(number, record.sequence)?;
                return Ok(names.map(|names| Record { names, ..record }));
            }
        };
        for more in mft::continuation_records(&list, number) {
            if let Some(more) = self.record(more)? {
                record.names.extend(more.names);
                record.data.extend(more.data);
            }
        }
        Ok(Some(record))
    }

    /// ファイルを開いて引いた、すべての名前。ファイルが既にない場合は `None` を返す。
    fn names(&self, number: u32, sequence: u16) -> io::Result<Option<Vec<Name>>> {
        let reference = (sequence as u64) << 48 | number as u64;
        match links::open(&self.file, reference).and_then(|file| links::names(&file)) {
            Err(error) if links::is_gone(&error) => Ok(None),
            names => names.map(Some),
        }
    }

    /// クラスタに置かれた値の読み取り。
    fn read_runs(&self, runs: &[Run], length: u64) -> io::Result<Vec<u8>> {
        let mut bytes = Vec::new();
        for run in runs {
            let start = bytes.len();
            bytes.resize(start + (run.count * self.cluster) as usize, 0);
            if let Some(cluster) = run.cluster {
                read_exact_at(&self.file, &mut bytes[start..], cluster * self.cluster)?;
            }
        }
        bytes.truncate(length as usize);
        Ok(bytes)
    }

    /// すべてのレコードの読み取り。
    fn harvest(&self) -> io::Result<Harvest> {
        let mft = self
            .whole_record(MFT_RECORD)?
            .ok_or_else(|| io::Error::other("MFT の場所を読めない"))?;
        let mut harvest = Harvest {
            folder: vec![false; self.record_count as usize],
            modified: vec![0; self.record_count as usize],
            ..Harvest::default()
        };
        let mut buffer = vec![0u8; SCAN_BYTES];
        let mut splitter = Splitter {
            size: self.record_size,
            rest: Vec::new(),
            number: 0,
        };
        for run in &mft.data {
            let bytes = run.count * self.cluster;
            let mut done = 0;
            while done < bytes && splitter.number < self.record_count {
                let size = (bytes - done).min(SCAN_BYTES as u64) as usize;
                if let Some(cluster) = run.cluster {
                    read_exact_at(
                        &self.file,
                        &mut buffer[..size],
                        cluster * self.cluster + done,
                    )?;
                } else {
                    buffer[..size].fill(0);
                }
                splitter.take(&mut buffer[..size], |number, chunk| {
                    if number < self.record_count
                        && let Some(record) = mft::parse(chunk)
                        && record.base.is_none_or(|b| (b as u64) < self.record_count)
                    {
                        harvest.add(number as u32, record);
                    }
                });
                done += size as u64;
            }
        }
        if splitter.number < self.record_count {
            return Err(io::Error::other("MFT を最後まで読めない"));
        }
        Ok(harvest)
    }

    /// 変更履歴の状態の取得。
    ///
    /// 変更履歴が無効なドライブでは、有効にしてから取得する。
    fn journal(&self) -> io::Result<USN_JOURNAL_DATA_V0> {
        let mut data = USN_JOURNAL_DATA_V0::default();
        match control(
            &self.file,
            FSCTL_QUERY_USN_JOURNAL,
            &(),
            as_bytes_mut(&mut data),
        ) {
            Err(error) if is_error(&error, ERROR_JOURNAL_NOT_ACTIVE.0) => {
                let create = CREATE_USN_JOURNAL_DATA {
                    MaximumSize: JOURNAL_MAXIMUM,
                    AllocationDelta: JOURNAL_GROWTH,
                };
                control(&self.file, FSCTL_CREATE_USN_JOURNAL, &create, &mut [])?;
                control(
                    &self.file,
                    FSCTL_QUERY_USN_JOURNAL,
                    &(),
                    as_bytes_mut(&mut data),
                )?;
            }
            other => {
                other?;
            }
        }
        Ok(data)
    }

    /// 変更履歴の、指定の位置から末尾までの読み取り。
    ///
    /// `after` より前の変更は結果に含めない。
    /// 指定の位置が履歴から消えている場合は `None` を返す。
    fn touched(
        &self,
        journal: u64,
        from: i64,
        after: SystemTime,
    ) -> io::Result<Option<(i64, Touched)>> {
        let after = after
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs() as u32;
        let mut touched = Touched::new();
        let next = visit(
            &self.file,
            FSCTL_READ_USN_JOURNAL,
            journal,
            from..i64::MAX,
            |record| {
                if mft::unix_seconds(record.TimeStamp as u64) >= after {
                    let created = record.Reason & USN_REASON_FILE_CREATE != 0;
                    *touched
                        .entry(record.FileReferenceNumber as u32)
                        .or_default() |= created;
                }
            },
        )?;
        Ok(next.map(|next| (next, touched)))
    }

    /// 変更のあったレコードの、今の内容の読み取り。
    ///
    /// 名前を引くために開くことを拒まれたものは、前に読んだ内容を保つために結果から除く。
    fn current(&self, touched: Touched) -> io::Result<Vec<Current>> {
        touched
            .into_iter()
            .filter(|(record, _)| *record >= FIRST_USER_RECORD && *record != ROOT_RECORD)
            .filter_map(|(record, created)| match self.whole_record(record) {
                Err(error) if is_error(&error, ERROR_ACCESS_DENIED.0) => None,
                content => Some(content.map(|content| Current {
                    record,
                    created,
                    content,
                })),
            })
            .collect()
    }
}

/// 変更履歴の記録の、指定の範囲の読み取り。
///
/// 範囲の終わりを過ぎるか、履歴の末尾に達するまで読む。
/// 次に読む位置を返し、範囲の始まりが履歴から消えている場合は `None` を返す。
/// `code` は、変更履歴を読む制御命令とする。
pub(crate) fn visit(
    file: &File,
    code: u32,
    journal: u64,
    range: Range<i64>,
    mut each: impl FnMut(&USN_RECORD_V2),
) -> io::Result<Option<i64>> {
    let mut buffer = vec![0u8; JOURNAL_BYTES];
    let mut input = READ_USN_JOURNAL_DATA_V0 {
        StartUsn: range.start,
        ReasonMask: u32::MAX,
        UsnJournalID: journal,
        ..Default::default()
    };
    loop {
        let size = match control(file, code, &input, &mut buffer) {
            Ok(size) => size,
            Err(e) if is_error(&e, ERROR_HANDLE_EOF.0) => return Ok(Some(input.StartUsn)),
            Err(e)
                if is_error(&e, ERROR_JOURNAL_ENTRY_DELETED.0)
                    || is_error(&e, ERROR_INVALID_PARAMETER.0) =>
            {
                return Ok(None);
            }
            Err(e) => return Err(e),
        };
        let bytes = &buffer[..size];
        let Some(next) = bytes.first_chunk::<8>().map(|b| i64::from_le_bytes(*b)) else {
            return Ok(Some(input.StartUsn));
        };
        let mut at = 8;
        while let Some(head) = bytes.get(at..at + size_of::<USN_RECORD_V2>()) {
            // SAFETY: 範囲は確かめてあり、USN_RECORD_V2 はどのビット列でも正しい値になる。
            let record = unsafe { head.as_ptr().cast::<USN_RECORD_V2>().read_unaligned() };
            if record.RecordLength == 0 {
                break;
            }
            each(&record);
            at += record.RecordLength as usize;
        }
        if next == input.StartUsn || next >= range.end {
            return Ok(Some(next));
        }
        input.StartUsn = next;
    }
}

/// ドライブへの制御命令の実行。
///
/// `output` に書かれたバイト数を返す。
pub(crate) fn control<I>(
    file: &File,
    code: u32,
    input: &I,
    output: &mut [u8],
) -> io::Result<usize> {
    let mut written = 0;
    let input_size = size_of::<I>() as u32;
    // SAFETY: 入力と出力のポインタは、渡した長さの分だけ呼び出しの間ずっと有効である。
    unsafe {
        DeviceIoControl(
            HANDLE(file.as_raw_handle()),
            code,
            (input_size > 0).then_some(std::ptr::from_ref(input).cast::<c_void>()),
            input_size,
            (!output.is_empty()).then_some(output.as_mut_ptr().cast::<c_void>()),
            output.len() as u32,
            Some(&mut written),
            None,
        )
    }
    .map_err(|_| io::Error::last_os_error())?;
    Ok(written as usize)
}

/// 構造体の、バイト列としての参照。
pub(crate) fn as_bytes_mut<T: Copy>(value: &mut T) -> &mut [u8] {
    // SAFETY: 呼び出し元は、どのビット列でも正しい値になる Windows の構造体だけを渡す。
    unsafe {
        std::slice::from_raw_parts_mut(std::ptr::from_mut(value).cast::<u8>(), size_of::<T>())
    }
}

/// 指定の位置からの、決まった長さの読み取り。
fn read_exact_at(file: &File, mut bytes: &mut [u8], mut at: u64) -> io::Result<()> {
    while !bytes.is_empty() {
        let size = file.seek_read(bytes, at)?;
        if size == 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        bytes = &mut bytes[size..];
        at += size as u64;
    }
    Ok(())
}

/// Windows のエラー番号の判定。
pub(crate) fn is_error(error: &io::Error, code: u32) -> bool {
    error.raw_os_error() == Some(code as i32)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn idx_1_records_across_fragments_keep_their_numbers() {
        let mut splitter = Splitter {
            size: 4,
            rest: Vec::new(),
            number: 0,
        };
        let mut records = Vec::new();
        let mut bytes: Vec<u8> = (0..16).collect();
        for part in [0..6, 6..8, 8..16] {
            splitter.take(&mut bytes[part], |number, record| {
                records.push((number, record.to_vec()));
            });
        }
        let expected: Vec<(u64, Vec<u8>)> = (0..4u8)
            .map(|n| (n.into(), (n * 4..n * 4 + 4).collect()))
            .collect();
        assert_eq!(records, expected);
    }
}

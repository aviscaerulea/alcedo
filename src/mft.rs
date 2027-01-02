//! NTFS の MFT レコードの読み取り。

const ATTRIBUTE_STANDARD_INFORMATION: u32 = 0x10;
const ATTRIBUTE_LIST: u32 = 0x20;
const ATTRIBUTE_FILE_NAME: u32 = 0x30;
const ATTRIBUTE_DATA: u32 = 0x80;
const ATTRIBUTE_END: u32 = 0xFFFF_FFFF;
const NAMESPACE_DOS: u8 = 2;
const SECTOR: usize = 512;

/// ドライブの直下を表すフォルダーのレコード番号。
pub const ROOT_RECORD: u32 = 5;

/// これより小さい番号は、ドライブの直下を除き NTFS が内部で使う。
pub const FIRST_USER_RECORD: u32 = 24;

/// 連続したクラスタの並び。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Run {
    /// 先頭のクラスタ番号（実体のない範囲は `None`）。
    pub cluster: Option<u64>,
    /// クラスタの数。
    pub count: u64,
}

/// 名前 1 つ分の情報。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Name {
    /// 親フォルダーのレコード番号。
    pub parent: u32,
    /// ファイル名。
    pub text: String,
}

/// 属性の一覧の置き場所。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AttributeList {
    /// レコードの中にある一覧。
    Here(Vec<u8>),
    /// クラスタに置かれた一覧と、そのバイト数。
    Elsewhere(Vec<Run>, u64),
}

/// 使用中の MFT レコードの内容。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Record {
    /// フォルダーかどうか。
    pub folder: bool,
    /// レコード番号を使い回すたびに増える値。
    pub sequence: u16,
    /// 続きのレコードのとき、元のレコード番号。
    pub base: Option<u32>,
    /// 更新日時（1970 年からの秒数）。
    pub modified: u32,
    /// 名前の一覧（ハードリンクがあれば複数）。
    pub names: Vec<Name>,
    /// `$DATA` の置き場所。
    pub data: Vec<Run>,
    /// 属性の一覧。
    pub list: Option<AttributeList>,
}

/// ディスクから直接読んだ MFT レコード 1 件の解釈。
///
/// 使われていないか、壊れているレコードでは `None` を返す。
/// `bytes` は、書き込み検査用の値を元に戻すために書き換える。
pub fn parse(bytes: &mut [u8]) -> Option<Record> {
    if !in_use(bytes)? {
        return None;
    }
    restore_sector_ends(bytes)?;
    parse_restored(bytes)
}

/// 使用中のレコードかの判定。
fn in_use(bytes: &[u8]) -> Option<bool> {
    Some(bytes.get(..4)? == b"FILE" && u16_at(bytes, 0x16)? & 1 != 0)
}

/// Windows から受け取った、書き込み検査用の値が元に戻っている MFT レコード 1 件の解釈。
///
/// 使われていないか、壊れているレコードでは `None` を返す。
pub fn parse_restored(bytes: &[u8]) -> Option<Record> {
    if !in_use(bytes)? {
        return None;
    }
    let mut record = Record {
        folder: u16_at(bytes, 0x16)? & 2 != 0,
        sequence: u16_at(bytes, 0x10)?,
        base: Some(u64_at(bytes, 0x20)? as u32).filter(|&b| b != 0),
        ..Record::default()
    };
    let mut at = u16_at(bytes, 0x14)? as usize;
    loop {
        let kind = u32_at(bytes, at)?;
        if kind == ATTRIBUTE_END {
            return Some(record);
        }
        let size = u32_at(bytes, at + 4)? as usize;
        if size < 16 {
            return None;
        }
        read_attribute(kind, bytes.get(at..at + size)?, &mut record)?;
        at += size;
    }
}

/// 属性 1 つの取り込み。
fn read_attribute(kind: u32, attribute: &[u8], record: &mut Record) -> Option<()> {
    let resident = attribute[8] == 0;
    match kind {
        ATTRIBUTE_STANDARD_INFORMATION if resident => {
            record.modified = unix_seconds(u64_at(content(attribute)?, 8)?);
        }
        ATTRIBUTE_FILE_NAME if resident => {
            let value = content(attribute)?;
            let length = *value.get(0x40)? as usize;
            if *value.get(0x41)? != NAMESPACE_DOS {
                let units: Vec<u16> = value
                    .get(0x42..0x42 + length * 2)?
                    .as_chunks()
                    .0
                    .iter()
                    .map(|&unit| u16::from_le_bytes(unit))
                    .collect();
                record.names.push(Name {
                    parent: u64_at(value, 0)? as u32,
                    text: String::from_utf16_lossy(&units),
                });
            }
        }
        ATTRIBUTE_LIST => {
            record.list = Some(if resident {
                AttributeList::Here(content(attribute)?.to_vec())
            } else {
                AttributeList::Elsewhere(runs(attribute)?, u64_at(attribute, 0x30)?)
            });
        }
        ATTRIBUTE_DATA if !resident && attribute[9] == 0 => record.data.extend(runs(attribute)?),
        _ => {}
    }
    Some(())
}

/// 属性の一覧が指す、名前か `$DATA` を持つ続きのレコードの番号。
///
/// `own` は一覧を持つレコード自身の番号で、結果には含めない。
pub fn continuation_records(list: &[u8], own: u32) -> Vec<u32> {
    let mut records = Vec::new();
    let mut at = 0;
    while let (Some(kind), Some(size)) = (u32_at(list, at), u16_at(list, at + 4)) {
        if size < 0x1A {
            break;
        }
        if let Some(reference) = u64_at(list, at + 0x10) {
            let record = reference as u32;
            if matches!(kind, ATTRIBUTE_FILE_NAME | ATTRIBUTE_DATA)
                && record != own
                && !records.contains(&record)
            {
                records.push(record);
            }
        }
        at += size as usize;
    }
    records
}

/// 各セクターの末尾 2 バイトの復元。
fn restore_sector_ends(bytes: &mut [u8]) -> Option<()> {
    let table = u16_at(bytes, 4)? as usize;
    let count = u16_at(bytes, 6)? as usize;
    let mark = u16_at(bytes, table)?;
    for sector in 1..count {
        let end = sector * SECTOR - 2;
        if u16_at(bytes, end)? != mark {
            return None;
        }
        let original = u16_at(bytes, table + sector * 2)?;
        bytes[end..end + 2].copy_from_slice(&original.to_le_bytes());
    }
    Some(())
}

/// レコードの中に置かれた属性の値。
fn content(attribute: &[u8]) -> Option<&[u8]> {
    let length = u32_at(attribute, 0x10)? as usize;
    let offset = u16_at(attribute, 0x14)? as usize;
    attribute.get(offset..offset + length)
}

/// クラスタに置かれた属性の、置き場所の一覧。
fn runs(attribute: &[u8]) -> Option<Vec<Run>> {
    let mut at = u16_at(attribute, 0x20)? as usize;
    let mut cluster = 0i64;
    let mut runs = Vec::new();
    loop {
        let head = *attribute.get(at)?;
        if head == 0 {
            return Some(runs);
        }
        let (count_size, offset_size) = ((head & 15) as usize, (head >> 4) as usize);
        at += 1;
        let count = signed(attribute.get(at..at + count_size)?) as u64;
        at += count_size;
        let place = attribute.get(at..at + offset_size)?;
        at += offset_size;
        cluster += signed(place);
        runs.push(Run {
            cluster: (offset_size > 0).then_some(cluster as u64),
            count,
        });
    }
}

/// 可変長の符号付き整数の読み取り。
fn signed(bytes: &[u8]) -> i64 {
    let fill = if bytes.last().is_some_and(|b| b & 0x80 != 0) {
        0xFF
    } else {
        0
    };
    let mut wide = [fill; 8];
    let len = bytes.len().min(8);
    wide[..len].copy_from_slice(&bytes[..len]);
    i64::from_le_bytes(wide)
}

/// Windows の日時（1601 年からの 100 ナノ秒単位）の、1970 年からの秒数への変換。
pub fn unix_seconds(filetime: u64) -> u32 {
    (filetime / 10_000_000)
        .saturating_sub(11_644_473_600)
        .min(u32::MAX as u64) as u32
}

/// `at` から始まる 16 ビットの数。
fn u16_at(bytes: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_le_bytes(bytes.get(at..at + 2)?.try_into().ok()?))
}

/// `at` から始まる 32 ビットの数。
fn u32_at(bytes: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(bytes.get(at..at + 4)?.try_into().ok()?))
}

/// `at` から始まる 64 ビットの数。
fn u64_at(bytes: &[u8], at: usize) -> Option<u64> {
    Some(u64::from_le_bytes(bytes.get(at..at + 8)?.try_into().ok()?))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn resident(kind: u32, value: &[u8]) -> Vec<u8> {
        let size = (0x18 + value.len()).next_multiple_of(8);
        let mut a = vec![0; size];
        a[..4].copy_from_slice(&kind.to_le_bytes());
        a[4..8].copy_from_slice(&(size as u32).to_le_bytes());
        a[0x10..0x14].copy_from_slice(&(value.len() as u32).to_le_bytes());
        a[0x14] = 0x18;
        a[0x18..0x18 + value.len()].copy_from_slice(value);
        a
    }

    fn file_name(parent: u64, space: u8, text: &str) -> Vec<u8> {
        let units: Vec<u16> = text.encode_utf16().collect();
        let mut v = vec![0; 0x42];
        v[..8].copy_from_slice(&parent.to_le_bytes());
        v[0x40] = units.len() as u8;
        v[0x41] = space;
        v.extend(units.iter().flat_map(|u| u.to_le_bytes()));
        resident(ATTRIBUTE_FILE_NAME, &v)
    }

    fn record(flags: u16, attributes: &[Vec<u8>]) -> Vec<u8> {
        let mut r = vec![0u8; 1024];
        r[..4].copy_from_slice(b"FILE");
        r[4] = 0x30;
        r[6] = 3;
        r[0x14] = 0x38;
        r[0x16..0x18].copy_from_slice(&flags.to_le_bytes());
        let body: Vec<u8> = attributes.concat().into_iter().chain([0xFF; 4]).collect();
        r[0x38..0x38 + body.len()].copy_from_slice(&body);
        for sector in 1..3 {
            let end = sector * SECTOR - 2;
            r.copy_within(end..end + 2, 0x30 + sector * 2);
            r[end..end + 2].copy_from_slice(&[7, 0]);
        }
        r[0x30] = 7;
        r
    }

    #[test]
    fn reads_every_hard_link_but_not_short_names() {
        let mut times = [0u8; 48];
        times[8..16].copy_from_slice(&((11_644_473_600u64 + 1000) * 10_000_000).to_le_bytes());
        let long = "とても長い名前".repeat(20);
        let mut bytes = record(
            1,
            &[
                resident(ATTRIBUTE_STANDARD_INFORMATION, &times),
                file_name(0x0003_0000_0000_0040, 1, &long),
                file_name(0x40, 2, "SHORT~1"),
                file_name(0x41, 3, "別名.txt"),
            ],
        );
        bytes[0x10..0x12].copy_from_slice(&0x0203u16.to_le_bytes());
        let parsed = parse(&mut bytes).unwrap();
        assert_eq!((parsed.modified, parsed.sequence), (1000, 0x0203));
        assert!(!parsed.folder);
        assert_eq!(
            parsed.names,
            [
                Name {
                    parent: 0x40,
                    text: long
                },
                Name {
                    parent: 0x41,
                    text: "別名.txt".into()
                }
            ]
        );
    }

    #[test]
    fn ignores_unused_and_broken_records() {
        assert_eq!(parse(&mut record(0, &[])), None);
        assert!(parse(&mut record(3, &[])).unwrap().folder);
        let mut torn = record(1, &[]);
        torn[510] = 9;
        assert_eq!(parse(&mut torn), None);
        assert_eq!(parse(&mut [0; 1024]), None);
        assert_eq!(parse(&mut []), None);
    }

    #[test]
    fn follows_runs_backwards_and_over_holes() {
        let mut a = vec![0u8; 0x50];
        a[8] = 1;
        a[0x20] = 0x40;
        a[0x40..0x4B].copy_from_slice(&[
            0x21, 0x10, 0x00, 0x01, 0x11, 0x08, 0xF0, 0x01, 0x04, 0x00, 0x00,
        ]);
        assert_eq!(
            runs(&a).unwrap(),
            [
                Run {
                    cluster: Some(0x100),
                    count: 16
                },
                Run {
                    cluster: Some(0xF0),
                    count: 8
                },
                Run {
                    cluster: None,
                    count: 4
                },
            ]
        );
    }

    #[test]
    fn lists_records_that_hold_more_names() {
        let entry = |kind: u32, record: u64| {
            let mut e = vec![0u8; 0x20];
            e[..4].copy_from_slice(&kind.to_le_bytes());
            e[4] = 0x20;
            e[0x10..0x18].copy_from_slice(&record.to_le_bytes());
            e
        };
        let list = [
            entry(0x10, 7),
            entry(0x30, 7),
            entry(0x30, 99),
            entry(0x30, 99),
            entry(0x80, 98),
        ]
        .concat();
        assert_eq!(continuation_records(&list, 7), [99, 98]);
    }
}

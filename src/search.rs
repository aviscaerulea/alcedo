//! 索引の検索と、結果の順位付け。

use crate::index::{Index, NO_PARENT};
use crate::normalize::normalize;
use memchr::memmem::Finder;
use rayon::prelude::*;
use std::cmp::Reverse;
use std::iter::successors;
use std::ops::Range;

/// 1 回の検索で使う、除外も合わせた語の上限。
const MAX_TERMS: usize = 16;

const GRADE_EXACT: u8 = 4;
const GRADE_PREFIX: u8 = 3;
const GRADE_WORD: u8 = 2;
const GRADE_INSIDE: u8 = 1;

/// 検索バーの入力の解釈。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Input {
    /// 名前で探す条件。
    pub query: Query,
    /// AI への条件（入力した表記のまま）。
    pub conditions: Vec<String>,
    /// 除外と AI への条件の、入力の中での範囲。
    pub marks: Vec<Mark>,
}

/// 記号の付いた条件の範囲。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mark {
    /// 条件の種類。
    pub kind: MarkKind,
    /// 記号と引用符を含む範囲（UTF-16 の単位で数える）。
    pub range: Range<usize>,
}

/// 記号の付いた条件の種類。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MarkKind {
    /// 除外。
    Exclude,
    /// AI への条件。
    Ask,
}

impl Input {
    /// 入力された文字列の解釈。
    ///
    /// 空白で区切り、`"` で囲んだ部分の空白は区切りとしない。
    /// 先頭の `-` は除外、先頭の `?` は AI への条件とし、どちらも全角を含む。
    /// 名前で探す語は、除外も合わせて先頭から 16 個までを使い、残りを無視する。
    pub fn new(text: &str) -> Self {
        let mut query = Query {
            terms: Vec::new(),
            excluded: Vec::new(),
        };
        let mut conditions = Vec::new();
        let mut marks = Vec::new();
        let mut is_full = false;
        for group in groups(text) {
            if group.kind == Some(MarkKind::Ask) {
                push_new(&mut conditions, group.body.trim().to_owned());
            } else {
                let words = split(&group.body);
                if words.is_empty() {
                    continue;
                }
                let added = query.with(words, group.kind.is_some());
                is_full |= added.count() > MAX_TERMS;
                if is_full {
                    continue;
                }
                query = added;
            }
            marks.extend(group.kind.map(|kind| Mark {
                kind,
                range: group.range,
            }));
        }
        query.terms.sort_by_key(|t| Reverse(t.len()));
        Input {
            query,
            conditions,
            marks,
        }
    }
}

/// 空白で区切られた、入力の 1 つ分。
struct Group {
    kind: Option<MarkKind>,
    body: String,
    range: Range<usize>,
}

/// 中身が空のものを除いた、入力の区切り。
fn groups(text: &str) -> Vec<Group> {
    let mut groups = Vec::new();
    let mut letters = text.chars().peekable();
    let mut at = 0;
    while let Some(&first) = letters.peek() {
        let start = at;
        let kind = match first {
            '-' | '－' | 'ー' => Some(MarkKind::Exclude),
            '?' | '？' => Some(MarkKind::Ask),
            _ => None,
        };
        if kind.is_some() || first.is_whitespace() {
            letters.next();
            at += first.len_utf16();
        }
        if first.is_whitespace() {
            continue;
        }
        let mut body = String::new();
        let mut is_quoted = false;
        while let Some(letter) = letters.next_if(|c| is_quoted || !c.is_whitespace()) {
            at += letter.len_utf16();
            if matches!(letter, '"' | '”' | '“' | '＂') {
                is_quoted = !is_quoted;
            } else {
                body.push(letter);
            }
        }
        if !body.trim().is_empty() {
            groups.push(Group {
                kind,
                body,
                range: start..at,
            });
        }
    }
    groups
}

/// 照合用の表記にした文字列の、パスの区切りでの分解。
fn split(body: &str) -> Vec<String> {
    let mut words = Vec::new();
    for word in normalize(body).split(['\\', '/', '\0']) {
        if !word.trim().is_empty() {
            push_new(&mut words, word.to_owned());
        }
    }
    words
}

/// まだないものだけの追加。
fn push_new<T: PartialEq>(list: &mut Vec<T>, item: T) {
    if !list.contains(&item) {
        list.push(item);
    }
}

/// 名前で探す条件。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Query {
    terms: Vec<String>,
    excluded: Vec<Vec<String>>,
}

impl Query {
    /// 入力された文字列のうち、名前で探す条件の取り出し。
    pub fn new(text: &str) -> Self {
        Input::new(text).query
    }

    /// 1 つ分の語を足した条件。
    fn with(&self, words: Vec<String>, is_excluded: bool) -> Self {
        let mut query = self.clone();
        if is_excluded {
            push_new(&mut query.excluded, words);
        } else {
            for word in words {
                push_new(&mut query.terms, word);
            }
        }
        query
    }

    /// 除外も合わせた語の数。
    fn count(&self) -> usize {
        self.terms.len() + self.excluded.iter().map(Vec::len).sum::<usize>()
    }

    /// 探す語がないかの判定。除外だけのときも、ないものとする。
    pub fn is_empty(&self) -> bool {
        self.terms.is_empty()
    }

    /// すべての語に当たったことを示すビット列。
    fn all(&self) -> u16 {
        u16::MAX >> (MAX_TERMS - self.terms.len())
    }

    /// 除外の 1 組ごとの、すべての語に当たったことを示すビット列。
    fn excluded_masks(&self) -> Vec<u16> {
        let mut bit = self.terms.len();
        let mut mask = |group: &Vec<String>| {
            group.iter().fold(0, |mask, _| {
                bit += 1;
                mask | 1 << (bit - 1)
            })
        };
        self.excluded.iter().map(&mut mask).collect()
    }

    /// 除外のどれか 1 組の、すべての語が含まれるかの判定。
    fn excludes(&self, contains: impl Fn(&str) -> bool) -> bool {
        self.excluded
            .iter()
            .any(|group| group.iter().all(|word| contains(word)))
    }

    /// 1 つの名前との照合。
    ///
    /// 正規化した名前がすべての語を含み、除外に当たらないとき、一致の良さを返す。
    pub fn grade(&self, name: &str) -> Option<u8> {
        if self.excludes(|word| name.contains(word)) {
            return None;
        }
        self.terms
            .iter()
            .try_fold(0, |sum, term| Some(sum + best_grade(name, term)?))
    }
}

impl Index {
    /// 1 つの項目の照合。
    ///
    /// すべての語が名前か親フォルダーの名前に当たり、除外に当たらないとき、名前の一致の良さを返す。
    /// 名前に 1 語も当たらなければ 0 とする。
    pub fn grade(&self, query: &Query, id: u32) -> Option<u8> {
        let names: Vec<&str> = successors(Some(id), |&at| self.parent(at))
            .map(|at| self.normalized_name(at))
            .collect();
        let contains = |word: &str| names.iter().any(|name| name.contains(word));
        if query.excludes(contains) {
            return None;
        }
        query.terms.iter().try_fold(0, |sum, term| {
            let best = best_grade(names[0], term);
            Some(sum + best.or_else(|| contains(term).then_some(0))?)
        })
    }
}

/// 1 つの名前の中で最も良い、1 語の一致の良さ。
fn best_grade(name: &str, term: &str) -> Option<u8> {
    let finder = Finder::new(term);
    let first = finder.find(name.as_bytes())?;
    Some(best_found(name.as_bytes(), first, &finder))
}

/// 見つかった項目。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Hit {
    /// 順位の値（大きいほど上）。
    pub rank: u64,
    /// 索引の中の番号。
    pub id: u32,
}

impl Hit {
    /// 1 語以上が名前自体に当たったかの判定。
    pub fn in_name(&self) -> bool {
        self.rank >> 32 > 0
    }
}

/// 名前の一致の良さと更新日時からの、順位の値の計算。
///
/// `grade` が 0 のとき、名前に当たらずフォルダー名だけに当たった項目として扱う。
fn rank(grade: u8, modified: u32) -> u64 {
    (grade as u64) << 32 | modified as u64
}

/// 名前の中の 1 か所の、一致の良さ。
fn grade(name: &[u8], at: usize, len: usize) -> u8 {
    let end = at + len;
    if at == 0 {
        let stem = name.iter().rposition(|&b| b == b'.').filter(|&dot| dot > 0);
        if end == name.len() || Some(end) == stem {
            GRADE_EXACT
        } else {
            GRADE_PREFIX
        }
    } else if starts_word(name[at - 1], name[at]) {
        GRADE_WORD
    } else {
        GRADE_INSIDE
    }
}

/// 隣り合う 2 バイトの間が語の切れ目かの判定。
fn starts_word(before: u8, first: u8) -> bool {
    if before.is_ascii() {
        !before.is_ascii_alphanumeric() || !first.is_ascii()
    } else {
        first.is_ascii()
    }
}

/// 索引の検索。
///
/// すべての語が名前か親フォルダーの名前に当たり、除外に当たらない項目を、順位の高い順に `limit` 件まで返す。
/// 索引を `parts` 個に分け、呼び出し元の rayon のスレッドで並列に調べる。
pub fn search(index: &Index, query: &Query, limit: usize, parts: usize) -> Vec<Hit> {
    if query.is_empty() || index.is_empty() || limit == 0 {
        return Vec::new();
    }
    let count = index.len();
    let mut masks = vec![0u16; count];
    let mut grades = vec![0u8; count];
    let chunk = count.div_ceil(parts.max(1));
    let finders: Vec<Finder> = query
        .terms
        .iter()
        .chain(query.excluded.iter().flatten())
        .map(|t| Finder::new(t.as_str()))
        .collect();

    masks
        .par_chunks_mut(chunk)
        .zip(grades.par_chunks_mut(chunk))
        .enumerate()
        .for_each(|(part, (masks, grades))| {
            for (bit, finder) in finders.iter().enumerate() {
                let grades = (bit < query.terms.len()).then_some(&mut *grades);
                scan(index, part * chunk, finder, 1 << bit, masks, grades);
            }
        });

    let mut folder_masks = masks[..index.folder_count as usize].to_vec();
    for id in 0..folder_masks.len() {
        let parent = index.parents[id];
        if parent != NO_PARENT {
            folder_masks[id] |= folder_masks[parent as usize];
        }
    }

    let (all, excluded) = (query.all(), query.excluded_masks());
    let is_hit =
        |mask: u16| mask & all == all && !excluded.iter().any(|&group| mask & group == group);
    let mut hits: Vec<Hit> = masks
        .par_chunks(chunk)
        .zip(grades.par_chunks(chunk))
        .enumerate()
        .flat_map_iter(|(part, (masks, grades))| {
            collect(
                index,
                part * chunk,
                masks,
                grades,
                &folder_masks,
                &is_hit,
                limit,
            )
        })
        .collect();
    keep_best(&mut hits, limit);
    hits.sort_unstable_by(|a, b| b.cmp(a));
    hits
}

/// 1 語に当たる名前への印付けと、`grades` があるときの一致の良さの加算。
fn scan(
    index: &Index,
    first: usize,
    finder: &Finder,
    bit: u16,
    masks: &mut [u16],
    mut grades: Option<&mut [u8]>,
) {
    let starts = &index.starts[first..=first + masks.len()];
    let end = starts[masks.len()] as usize;
    let mut at = starts[0] as usize;
    let mut local = 0;
    while let Some(found) = finder.find(&index.names[at..end]) {
        let position = at + found;
        while starts[local + 1] as usize <= position {
            local += 1;
        }
        let start = starts[local] as usize;
        let next = starts[local + 1] as usize;
        masks[local] |= bit;
        if let Some(grades) = &mut grades {
            let name = &index.names[start..next - 1];
            grades[local] += best_found(name, position - start, finder);
        }
        at = next;
        if at >= end {
            break;
        }
    }
}

/// 1 つの名前の中で最も良い、1 語の一致の良さ。`first` は最初に見つかった位置とする。
fn best_found(name: &[u8], first: usize, finder: &Finder) -> u8 {
    let len = finder.needle().len();
    let mut best = grade(name, first, len);
    let mut from = first + 1;
    while best < GRADE_WORD {
        let Some(more) = finder.find(&name[from..]) else {
            break;
        };
        best = best.max(grade(name, from + more, len));
        from += more + 1;
    }
    best
}

/// すべての語に当たり、除外に当たらない項目の収集。
fn collect(
    index: &Index,
    first: usize,
    masks: &[u16],
    grades: &[u8],
    folder_masks: &[u16],
    is_hit: &impl Fn(u16) -> bool,
    limit: usize,
) -> Vec<Hit> {
    let mut hits = Vec::new();
    let mut floor = 0;
    for (local, (&mask, &grade)) in masks.iter().zip(grades).enumerate() {
        let id = first + local;
        let parent = index.parents[id];
        let inherited = if parent == NO_PARENT {
            0
        } else {
            folder_masks[parent as usize]
        };
        if !is_hit(mask | inherited) {
            continue;
        }
        let rank = rank(grade, index.modified[id]);
        if rank < floor || (id < index.folder_count as usize && index.is_hidden(id as u32)) {
            continue;
        }
        hits.push(Hit {
            rank,
            id: id as u32,
        });
        if hits.len() >= limit * 2 {
            keep_best(&mut hits, limit);
            floor = hits.iter().map(|h| h.rank).min().unwrap_or(0);
        }
    }
    hits
}

/// 順位の高い `limit` 件への絞り込み。
fn keep_best(hits: &mut Vec<Hit>, limit: usize) {
    if hits.len() > limit {
        hits.select_nth_unstable_by(limit - 1, |a, b| b.cmp(a));
        hits.truncate(limit);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::index::{Builder, Item};
    use crate::scope::{Rules, Scope};

    fn sample() -> Index {
        let rules = Rules {
            roots: vec!["D:\\".into()],
            folder_names: vec!["target".into()],
            ..Rules::default()
        };
        let scope = Scope::new(&rules);
        let mut b = Builder::new(&scope, "D:", 5);
        for (record, parent, name) in [
            (10, 5, "営業"),
            (11, 10, "見積"),
            (12, 5, "target"),
            (13, 12, "見積"),
        ] {
            b.folder(Item {
                record,
                parent,
                modified: 1,
                name,
            });
        }
        let mut b = b.files();
        for (record, parent, modified, name) in [
            (20, 11, 9, "一覧.xlsx"),
            (21, 10, 2, "見積書_2026.xlsx"),
            (22, 5, 3, "2026_ミツモリ.PDF"),
            (23, 13, 4, "見積.txt"),
            (24, 5, 5, "Report.txt"),
            (25, 5, 6, "my-report.txt"),
            (26, 5, 7, "airreport.txt"),
        ] {
            b.file(Item {
                record,
                parent,
                modified,
                name,
            });
        }
        b.finish()
    }

    fn found(index: &Index, text: &str) -> Vec<String> {
        [1, 3, 64]
            .map(|threads| {
                search(index, &Query::new(text), 100, threads)
                    .iter()
                    .map(|h| index.path(h.id))
                    .collect::<Vec<_>>()
            })
            .into_iter()
            .reduce(|a, b| {
                assert_eq!(a, b);
                a
            })
            .unwrap()
    }

    #[test]
    fn fnd_1_matches_all_terms_in_any_order() {
        let index = sample();
        assert_eq!(found(&index, "2026 見積"), ["D:\\営業\\見積書_2026.xlsx"]);
        assert_eq!(found(&index, "見積 2026"), ["D:\\営業\\見積書_2026.xlsx"]);
        assert!(found(&index, "見積 存在しない").is_empty());
        assert!(found(&index, "  ").is_empty());
    }

    #[test]
    fn fnd_2_matches_folder_names_and_other_notations() {
        let index = sample();
        assert_eq!(
            found(&index, "営業 xlsx 一覧"),
            ["D:\\営業\\見積\\一覧.xlsx"]
        );
        assert_eq!(
            found(&index, "営業\\見積\\一覧"),
            ["D:\\営業\\見積\\一覧.xlsx"]
        );
        assert_eq!(found(&index, "みつもり ｐｄｆ"), ["D:\\2026_ミツモリ.PDF"]);
    }

    #[test]
    fn fnd_3_finds_an_overlapping_word_start() {
        assert_eq!(Query::new("a-a").grade("ba-a-a"), Some(GRADE_WORD));
    }

    #[test]
    fn fnd_3_orders_by_match_then_folder_only_last() {
        let index = sample();
        assert_eq!(
            found(&index, "report"),
            ["D:\\Report.txt", "D:\\my-report.txt", "D:\\airreport.txt"]
        );
        assert_eq!(
            found(&index, "見積"),
            [
                "D:\\営業\\見積",
                "D:\\営業\\見積書_2026.xlsx",
                "D:\\営業\\見積\\一覧.xlsx"
            ]
        );
    }

    #[test]
    fn exc_1_excluded_items_never_appear() {
        assert!(
            !found(&sample(), "見積")
                .iter()
                .any(|p| p.contains("target"))
        );
    }

    #[test]
    fn keeps_only_the_best_when_limited() {
        let index = sample();
        let hits = search(&index, &Query::new("report"), 1, 4);
        assert_eq!(
            hits.iter().map(|h| index.name(h.id)).collect::<Vec<_>>(),
            ["Report.txt"]
        );
    }

    type Case = (
        &'static str,
        &'static [&'static str],
        &'static [&'static str],
        &'static [&'static str],
    );

    fn words(text: &str) -> Vec<String> {
        normalize(text).split('\\').map(str::to_owned).collect()
    }

    fn sorted<T: Ord>(items: impl IntoIterator<Item = T>) -> Vec<T> {
        let mut items: Vec<T> = items.into_iter().collect();
        items.sort();
        items
    }

    #[test]
    fn fnd_1_fnd_6_to_fnd_12_reads_the_input() {
        let cases: &[Case] = &[
            ("ほげ ふが", &["ほげ", "ふが"], &[], &[]),
            ("\"ほげ ふが\"", &["ほげ ふが"], &[], &[]),
            ("ほげ -ふが", &["ほげ"], &["ふが"], &[]),
            ("ほげ -\"ふが ぴよ\"", &["ほげ"], &["ふが ぴよ"], &[]),
            ("ほげ ?ふが", &["ほげ"], &[], &["ふが"]),
            ("ほげ ?\"ふが ぴよ\"", &["ほげ"], &[], &["ふが ぴよ"]),
            ("?現場で撮った 写真", &["写真"], &[], &["現場で撮った"]),
            ("ほげ ?ふが ?ぴよ", &["ほげ"], &[], &["ふが", "ぴよ"]),
            ("ほげ -ふが -ぴよ", &["ほげ"], &["ふが", "ぴよ"], &[]),
            ("\"-ほげ\"", &["-ほげ"], &[], &[]),
            ("-\"-ほげ\" ふが", &["ふが"], &["-ほげ"], &[]),
            ("\"?ほげ\"", &["?ほげ"], &[], &[]),
            ("2026-11-22", &["2026-11-22"], &[], &[]),
            ("ほげ-ふが", &["ほげ-ふが"], &[], &[]),
            ("ほげ?ふが", &["ほげ?ふが"], &[], &[]),
            ("'ほげ ふが'", &["'ほげ", "ふが'"], &[], &[]),
            ("サーバー", &["サーバー"], &[], &[]),
            ("", &[], &[], &[]),
            ("\u{3000} ", &[], &[], &[]),
            ("-", &[], &[], &[]),
            ("?", &[], &[], &[]),
            ("\"\"", &[], &[], &[]),
            ("-\"\"", &[], &[], &[]),
            ("?\"\"", &[], &[], &[]),
            ("?\"\u{3000} \"", &[], &[], &[]),
            ("-\" \"", &[], &[], &[]),
            ("ー", &[], &[], &[]),
            ("? ほげ", &["ほげ"], &[], &[]),
            ("- ほげ", &["ほげ"], &[], &[]),
            ("- \"ほげ ふが\"", &["ほげ ふが"], &[], &[]),
            ("ほげ ?\"\" ?ふが -\"\" -", &["ほげ"], &[], &["ふが"]),
            ("\"ほげ ふが", &["ほげ ふが"], &[], &[]),
            ("ほげ -\"ふが ぴよ", &["ほげ"], &["ふが ぴよ"], &[]),
            ("ほげ ?\"ふが -ぴよ", &["ほげ"], &[], &["ふが -ぴよ"]),
            ("\"", &[], &[], &[]),
            ("ほげ ?\"", &["ほげ"], &[], &[]),
            ("ほげ\"", &["ほげ"], &[], &[]),
            ("\"ほげ\" \"ふが ぴよ", &["ほげ", "ふが ぴよ"], &[], &[]),
            ("\"ほげ\"\"ふが\"", &["ほげふが"], &[], &[]),
            ("\"ほげ\"ふが", &["ほげふが"], &[], &[]),
            ("ほげ\"ふが ぴよ\"", &["ほげふが ぴよ"], &[], &[]),
            ("\"ほげ\"-ふが?ぴよ", &["ほげ-ふが?ぴよ"], &[], &[]),
            ("-\"ほげ\"ふが", &[], &["ほげふが"], &[]),
            ("?\"ほげ\"ふが", &[], &[], &["ほげふが"]),
            ("\"ほげ\"?\"ふが\"-\"ぴよ\"", &["ほげ?ふが-ぴよ"], &[], &[]),
            ("ほげ\" \"ふが", &["ほげ ふが"], &[], &[]),
            ("\"\"-ほげ", &["-ほげ"], &[], &[]),
            ("ぴよ -\"\"ほげ", &["ぴよ"], &["ほげ"], &[]),
            ("ほげ --ふが", &["ほげ"], &["-ふが"], &[]),
            ("ほげ ??ふが", &["ほげ"], &[], &["?ふが"]),
            ("ほげ -?ふが", &["ほげ"], &["?ふが"], &[]),
            ("ほげ ?-ふが", &["ほげ"], &[], &["-ふが"]),
            ("ほげ ?-\"ふが ぴよ\"", &["ほげ"], &[], &["-ふが ぴよ"]),
            ("ほげ\u{3000}ふが", &["ほげ", "ふが"], &[], &[]),
            ("ほげ －ふが", &["ほげ"], &["ふが"], &[]),
            ("ほげ ーふが", &["ほげ"], &["ふが"], &[]),
            ("ほげ ？ふが", &["ほげ"], &[], &["ふが"]),
            ("“ほげ ふが”", &["ほげ ふが"], &[], &[]),
            ("＂ほげ ふが\"", &["ほげ ふが"], &[], &[]),
            ("ほげ －”ふが ぴよ”", &["ほげ"], &["ふが ぴよ"], &[]),
            ("\"ーほげ\"", &["ーほげ"], &[], &[]),
            ("ほげ ?ＡＢＣ", &["ほげ"], &[], &["ＡＢＣ"]),
            ("-ほげ", &[], &["ほげ"], &[]),
            ("?ほげ", &[], &[], &["ほげ"]),
            ("-ほげ ?ふが", &[], &["ほげ"], &["ふが"]),
            ("ほげ ほげ \"ほげ\"", &["ほげ"], &[], &[]),
            (
                "ほげ -ふが -\"ふが\" ?ぴよ ?\"ぴよ\"",
                &["ほげ"],
                &["ふが"],
                &["ぴよ"],
            ),
            ("ほげ -ほげ", &["ほげ"], &["ほげ"], &[]),
            ("ほげ -ほげ ?ほげ", &["ほげ"], &["ほげ"], &["ほげ"]),
            ("docs\\old", &["docs", "old"], &[], &[]),
            ("\"my docs/old\"", &["my docs", "old"], &[], &[]),
            ("ほげ -docs\\old", &["ほげ"], &["docs\\old"], &[]),
            ("ほげ -\\", &["ほげ"], &[], &[]),
            ("ほげ ?仕様/要件", &["ほげ"], &[], &["仕様/要件"]),
        ];
        for (text, terms, excluded, conditions) in cases {
            let input = Input::new(text);
            let terms = terms.iter().flat_map(|t| words(t));
            assert_eq!(sorted(input.query.terms), sorted(terms), "{text}");
            let excluded: Vec<_> = excluded.iter().map(|t| words(t)).collect();
            assert_eq!(input.query.excluded, excluded, "{text}");
            assert_eq!(input.conditions, *conditions, "{text}");
        }
    }

    #[test]
    fn fnd_1_the_order_of_groups_does_not_matter() {
        let groups = ["ほげ", "-\"ふが ぴよ\"", "?写真", "\"a b\""];
        let read = |order: [usize; 4]| {
            let input = Input::new(&order.map(|at| groups[at]).join(" "));
            (input.query, input.conditions)
        };
        let expected = read([0, 1, 2, 3]);
        assert_eq!(expected.0.terms, ["ホゲ", "a b"]);
        let mut count = 0;
        for order in (0..256).map(|n| [n >> 6, n >> 4 & 3, n >> 2 & 3, n & 3]) {
            if sorted(order) == [0, 1, 2, 3] {
                assert_eq!(read(order), expected, "{order:?}");
                count += 1;
            }
        }
        assert_eq!(count, 24);
    }

    #[test]
    fn fnd_10_bar_18_every_short_input_is_read_safely() {
        const LETTERS: [char; 7] = ['ほ', ' ', '\u{3000}', '"', '-', '?', '\\'];
        let mut count = 0;
        for length in 0..=6 {
            for number in 0..7usize.pow(length) {
                let text: String = (0..length)
                    .map(|at| LETTERS[number / 7usize.pow(at) % 7])
                    .collect();
                let input = Input::new(&text);
                let words = input.query.excluded.iter().flatten();
                let words = words.chain(&input.query.terms).chain(&input.conditions);
                assert!(words.clone().all(|w| !w.trim().is_empty()), "{text:?}");
                assert!(input.query.excluded.iter().all(|g| !g.is_empty()));
                let mut end = 0;
                for mark in &input.marks {
                    assert!(
                        end <= mark.range.start && !mark.range.is_empty(),
                        "{text:?}"
                    );
                    end = mark.range.end;
                }
                assert!(end <= text.encode_utf16().count(), "{text:?}");
                count += 1;
            }
        }
        assert_eq!(count, 137_257);
    }

    #[test]
    fn bar_18_marks_cover_the_symbol_and_the_quotes() {
        let marks = |text: &str| -> Vec<(MarkKind, Range<usize>)> {
            let marks = Input::new(text).marks.into_iter();
            marks.map(|mark| (mark.kind, mark.range)).collect()
        };
        use MarkKind::{Ask, Exclude};
        assert_eq!(marks("😀 ?ほげ -ふが"), [(Ask, 3..6), (Exclude, 7..10)]);
        assert_eq!(marks("ほげ -\"ふが ぴよ\" ふが"), [(Exclude, 3..11)]);
        assert_eq!(marks("a -b -b"), [(Exclude, 2..4), (Exclude, 5..7)]);
        assert_eq!(marks("a-b - -\"\" ? \"-c\" -\\"), []);
    }

    #[test]
    fn fnd_13_uses_the_first_16_words() {
        let read = |last: &str| {
            let text: Vec<String> = (0..8).map(|n| format!("a{n} -b{n}")).collect();
            Input::new(&format!("{} {last}", text.join(" ")))
        };
        let full = read("");
        assert_eq!((full.query.terms.len(), full.query.excluded.len()), (8, 8));
        for last in ["c", "-c", "-docs\\old", "c a0"] {
            assert_eq!(read(last), full, "{last}");
        }
        assert_eq!(read("a0 ?c").query, full.query);
        assert_eq!(read("c ?d").conditions, ["d"]);

        let text: Vec<String> = (0..15).map(|n| format!("a{n}")).collect();
        let input = Input::new(&format!("{} -docs\\old b", text.join(" ")));
        assert_eq!(
            (input.query.terms.len(), input.query.excluded.len()),
            (15, 0)
        );
        assert!(input.marks.is_empty());
    }

    #[test]
    fn fnd_6_to_fnd_12_finds_and_excludes() {
        let rules = Rules {
            roots: vec!["D:\\".into()],
            ..Rules::default()
        };
        let scope = Scope::new(&rules);
        let item = |(record, parent, name)| Item {
            record,
            parent,
            modified: 1,
            name,
        };
        let mut folders = Builder::new(&scope, "D:", 5);
        for folder in [
            (10, 5, "録画"),
            (11, 5, "docs"),
            (12, 11, "old"),
            (13, 11, "new"),
        ] {
            folders.folder(item(folder));
        }
        let mut files = folders.files();
        for file in [
            (20, 5, "ほげ.txt"),
            (21, 5, "ほげ ふが.txt"),
            (22, 5, "ふが ほげ.txt"),
            (23, 5, "ほげ-ふが.txt"),
            (24, 5, "-ほげ.txt"),
            (25, 5, "ーほげ.txt"),
            (26, 10, "ほげ.txt"),
            (27, 5, "録画メモ ほげ.txt"),
            (28, 12, "ほげ.txt"),
            (29, 13, "ほげ.txt"),
        ] {
            files.file(item(file));
        }
        let index = files.finish();
        let cases: [(&str, &[&str]); 11] = [
            (
                "ほげ ふが",
                &["ほげ ふが.txt", "ふが ほげ.txt", "ほげ-ふが.txt"],
            ),
            ("\"ほげ ふが\"", &["ほげ ふが.txt"]),
            ("\"ほげ ふが", &["ほげ ふが.txt"]),
            (
                "ほげ -ふが -docs -録画",
                &["ほげ.txt", "-ほげ.txt", "ーほげ.txt"],
            ),
            (
                "ほげ -\"ほげ ふが\" -docs -録画",
                &[
                    "ほげ.txt",
                    "ふが ほげ.txt",
                    "ほげ-ふが.txt",
                    "-ほげ.txt",
                    "ーほげ.txt",
                ],
            ),
            ("\"-ほげ\"", &["-ほげ.txt"]),
            ("ほげ-ふが", &["ほげ-ふが.txt"]),
            ("\"ほげ\" -docs\\old docs", &["docs\\new\\ほげ.txt"]),
            ("-ほげ", &[]),
            ("ほげ -ほげ", &[]),
            (
                "ほげ ?写真 -docs -録画 -ふが",
                &["ほげ.txt", "-ほげ.txt", "ーほげ.txt"],
            ),
        ];
        for (text, expected) in cases {
            let expected = sorted(expected.iter().map(|name| format!("D:\\{name}")));
            assert_eq!(sorted(found(&index, text)), expected, "{text}");
            let query = Query::new(text);
            let graded = (0..index.len() as u32)
                .filter(|&id| !query.is_empty() && !index.is_hidden(id))
                .filter(|&id| index.grade(&query, id).is_some())
                .map(|id| index.path(id));
            assert_eq!(sorted(graded), expected, "{text}");
        }
    }

    #[test]
    fn fnd_7_an_app_is_excluded_by_its_name() {
        let grade = |text: &str| Query::new(text).grade(&normalize("メモ 帳"));
        assert!(grade("めも").is_some() && grade("めも -録画").is_some());
        assert!(grade("めも -帳").is_none());
        assert!(grade("めも -帳\\録画").is_some());
    }
}

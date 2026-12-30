//! 索引の検索と、結果の順位付け。

use crate::index::{Index, NO_PARENT};
use crate::normalize::normalize;
use memchr::memmem::Finder;
use std::cmp::Reverse;
use std::thread;

/// 1 回の検索で使う語の上限。
const MAX_TERMS: usize = 16;

const GRADE_EXACT: u8 = 4;
const GRADE_PREFIX: u8 = 3;
const GRADE_WORD: u8 = 2;
const GRADE_INSIDE: u8 = 1;

/// 検索する語の集まり。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Query {
    terms: Vec<String>,
}

impl Query {
    /// 入力された文字列の、語への分解。
    ///
    /// 空白と、パスの区切りの `\` と `/` で分ける。
    pub fn new(text: &str) -> Self {
        let mut terms: Vec<String> = normalize(text)
            .split(|c: char| c.is_whitespace() || matches!(c, '\\' | '/' | '\0'))
            .filter(|t| !t.is_empty())
            .map(str::to_owned)
            .collect();
        terms.sort_by_key(|t| Reverse(t.len()));
        terms.dedup();
        terms.truncate(MAX_TERMS);
        Query { terms }
    }

    /// 語がないかの判定。
    pub fn is_empty(&self) -> bool {
        self.terms.is_empty()
    }

    /// すべての語に当たったことを示すビット列。
    fn all(&self) -> u16 {
        u16::MAX >> (MAX_TERMS - self.terms.len())
    }

    /// 1 つの名前との照合。
    ///
    /// 正規化した名前がすべての語を含むとき、一致の良さを返す。
    pub fn grade(&self, name: &str) -> Option<u8> {
        self.terms
            .iter()
            .try_fold(0, |sum, term| Some(sum + best_grade(name, term)?))
    }
}

impl Index {
    /// 1 つの項目の照合。
    ///
    /// すべての語が名前か親フォルダーの名前に当たるとき、名前の一致の良さを返す。
    /// 名前に 1 語も当たらなければ 0 とする。
    pub fn grade(&self, query: &Query, id: u32) -> Option<u8> {
        let mut missing: Vec<&str> = Vec::new();
        let mut sum = 0;
        let name = self.normalized_name(id);
        for term in &query.terms {
            match best_grade(name, term) {
                Some(best) => sum += best,
                None => missing.push(term),
            }
        }
        let mut at = self.parent(id);
        while let Some(folder) = at {
            missing.retain(|term| !self.normalized_name(folder).contains(term));
            at = self.parent(folder);
        }
        missing.is_empty().then_some(sum)
    }
}

/// 1 つの名前の中で最も良い、1 語の一致の良さ。
fn best_grade(name: &str, term: &str) -> Option<u8> {
    name.match_indices(term)
        .map(|(at, _)| grade(name.as_bytes(), at, term.len()))
        .max()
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
/// すべての語が名前か親フォルダーの名前に当たる項目を、順位の高い順に `limit` 件まで返す。
/// `threads` は並列に使うスレッドの数とする。
pub fn search(index: &Index, query: &Query, limit: usize, threads: usize) -> Vec<Hit> {
    if query.is_empty() || index.is_empty() || limit == 0 {
        return Vec::new();
    }
    let count = index.len();
    let mut masks = vec![0u16; count];
    let mut grades = vec![0u8; count];
    let chunk = count.div_ceil(threads.max(1));
    let finders: Vec<Finder> = query
        .terms
        .iter()
        .map(|t| Finder::new(t.as_str()))
        .collect();

    thread::scope(|s| {
        for (part, (masks, grades)) in masks
            .chunks_mut(chunk)
            .zip(grades.chunks_mut(chunk))
            .enumerate()
        {
            let finders = &finders;
            s.spawn(move || {
                for (bit, finder) in finders.iter().enumerate() {
                    scan(index, part * chunk, finder, 1 << bit, masks, grades);
                }
            });
        }
    });

    let mut folder_masks = masks[..index.folder_count as usize].to_vec();
    for id in 0..folder_masks.len() {
        let parent = index.parents[id];
        if parent != NO_PARENT {
            folder_masks[id] |= folder_masks[parent as usize];
        }
    }

    let all = query.all();
    let mut hits: Vec<Hit> = thread::scope(|s| {
        let workers: Vec<_> = masks
            .chunks(chunk)
            .zip(grades.chunks(chunk))
            .enumerate()
            .map(|(part, (masks, grades))| {
                let folder_masks = &folder_masks;
                s.spawn(move || {
                    collect(index, part * chunk, masks, grades, folder_masks, all, limit)
                })
            })
            .collect();
        workers
            .into_iter()
            .flat_map(|w| w.join().unwrap_or_default())
            .collect()
    });
    keep_best(&mut hits, limit);
    hits.sort_unstable_by(|a, b| b.cmp(a));
    hits
}

/// 1 語に当たる名前への印付け。
fn scan(
    index: &Index,
    first: usize,
    finder: &Finder,
    bit: u16,
    masks: &mut [u16],
    grades: &mut [u8],
) {
    let len = finder.needle().len();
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
        let name = &index.names[start..next - 1];
        let mut best = grade(name, position - start, len);
        let mut from = position - start + 1;
        while best < GRADE_WORD {
            let Some(more) = finder.find(&name[from..]) else {
                break;
            };
            best = best.max(grade(name, from + more, len));
            from += more + 1;
        }
        masks[local] |= bit;
        grades[local] += best;
        at = next;
        if at >= end {
            break;
        }
    }
}

/// すべての語に当たる項目の収集。
fn collect(
    index: &Index,
    first: usize,
    masks: &[u16],
    grades: &[u8],
    folder_masks: &[u16],
    all: u16,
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
        if mask | inherited != all {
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
}

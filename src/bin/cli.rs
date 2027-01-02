//! 端末や AI エージェントから使う、alcedo の検索コマンド。

use alcedo::search::Input;
use alcedo::{remote, skill};
use std::env;
use std::io::{self, Write};
use std::process::ExitCode;

const VERSION: &str = concat!("v", env!("CARGO_PKG_VERSION"));
const DEFAULT_LIMIT: u32 = 50;
const USAGE: &str = "\
使い方：alcedo-cli [--limit <件数>] <語>...
        alcedo-cli --skill | --version | --help

名前かフォルダー名に、すべての語を含むファイルとフォルダーのフルパスを、1 行に 1 件ずつ表示する。
フォルダーの末尾には \\ を付ける。例：alcedo-cli 見積 xlsx

  -<語>           その語を含むものを除く。例：alcedo-cli 見積 -下書き
  '\"<語> <語>\"'   空白も含めて、この並びのものを探す。例：alcedo-cli '\"見積 2026\"'

  --limit <件数>  表示する最大の件数（1〜10000、省略時は 50）
  --skill         AI エージェント用の SKILL.md を表示する
  --version       版を表示する
  --help          この説明を表示する

終了コード：0 は成功（1 件もないときも含む）、1 は alcedo が動いていないなどの失敗、2 は使い方の誤り
";

/// 引数の示す動作。
#[derive(Debug, PartialEq, Eq)]
enum Command {
    /// 検索。
    Search { text: String, limit: u32 },
    /// 決まった内容の表示。
    Show(String),
}

fn main() -> ExitCode {
    let command = match parse(
        env::args_os()
            .skip(1)
            .map(|a| a.to_string_lossy().into_owned()),
    ) {
        Ok(command) => command,
        Err(problem) => {
            eprint!("{problem}\n\n{USAGE}");
            return ExitCode::from(2);
        }
    };
    match run(command) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) if e.kind() == io::ErrorKind::BrokenPipe => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}

/// 動作の実行。
fn run(command: Command) -> io::Result<()> {
    let output = match command {
        Command::Show(text) => text,
        Command::Search { text, limit } => {
            let name = env::var("ALCEDO_NAME").unwrap_or_else(|_| "alcedo".to_owned());
            let found = remote::search(&name, &text, limit).map_err(|e| match e.kind() {
                io::ErrorKind::NotFound => {
                    io::Error::other("alcedo が動いていません。alcedo を起動してください。")
                }
                _ => io::Error::other(format!("alcedo で検索できません：{e}")),
            })?;
            found.iter().map(|path| format!("{path}\n")).collect()
        }
    };
    io::stdout().write_all(output.as_bytes())
}

/// 引数の解釈。誤りがある場合は、その理由を返す。
fn parse(arguments: impl Iterator<Item = String>) -> Result<Command, String> {
    let mut words: Vec<String> = Vec::new();
    let mut limit = DEFAULT_LIMIT;
    let mut arguments = arguments;
    while let Some(argument) = arguments.next() {
        match argument.as_str() {
            "--skill" => return Ok(Command::Show(skill::text(VERSION))),
            "--version" => return Ok(Command::Show(format!("alcedo-cli {VERSION}\n"))),
            "--help" => return Ok(Command::Show(USAGE.to_owned())),
            "--limit" => {
                limit = arguments
                    .next()
                    .and_then(|count| count.parse().ok())
                    .filter(|count| (1..=remote::LARGEST_LIMIT).contains(count))
                    .ok_or("--limit には 1〜10000 の数字を付けてください。")?;
            }
            "--" => words.extend(arguments.by_ref()),
            option if option.starts_with("--") => {
                return Err(format!("{option} というオプションはありません。"));
            }
            _ => words.push(argument),
        }
    }
    let text = words.join(" ");
    if text.trim().is_empty() {
        return Err("探す語を付けてください。".to_owned());
    }
    if text.len() > remote::LONGEST_TEXT as usize {
        return Err(
            "探す語が長すぎます。全体で 4096 バイト（日本語で約 1300 字）までにしてください。"
                .to_owned(),
        );
    }
    if let Some(condition) = Input::new(&text).conditions.first() {
        return Err(format!(
            "「?{condition}」は使えません。「?」で始まる語は、コマンドでは指定できません。"
        ));
    }
    Ok(Command::Search { text, limit })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parsed(arguments: &[&str]) -> Result<Command, String> {
        parse(arguments.iter().map(|a| a.to_string()))
    }

    #[test]
    fn cli_1_reads_words_and_the_limit() {
        let search = |text: &str, limit| {
            Ok(Command::Search {
                text: text.into(),
                limit,
            })
        };
        assert_eq!(parsed(&["設計", "見積 xlsx"]), search("設計 見積 xlsx", 50));
        assert_eq!(parsed(&["--limit", "10000", "a"]), search("a", 10_000));
        assert_eq!(parsed(&["a", "--", "--limit"]), search("a --limit", 50));
    }

    #[test]
    fn cli_1_reads_exclusions_and_phrases() {
        let text = |arguments: &[&str]| match parsed(arguments) {
            Ok(Command::Search { text, .. }) => text,
            other => panic!("{other:?}"),
        };
        assert_eq!(text(&["見積", "-下書き"]), "見積 -下書き");
        assert_eq!(text(&["見積", "-h"]), "見積 -h");
        assert_eq!(text(&["\"見積 2026\""]), "\"見積 2026\"");
        assert_eq!(text(&["見積", "\"?\"", "a?"]), "見積 \"?\" a?");
        assert_eq!(text(&["見積", "?"]), "見積 ?");
    }

    #[test]
    fn cli_5_rejects_conditions_for_ai() {
        for arguments in [&["見積", "?契約"][..], &["？契約"], &["--", "?\"契約 前\""]] {
            assert!(parsed(arguments).is_err(), "{arguments:?}");
        }
    }

    #[test]
    fn cli_6_rejects_too_long_text() {
        let longest = "あ".repeat(1365) + "a";
        assert_eq!(longest.len(), 4096);
        assert!(parsed(&[&longest]).is_ok());
        assert!(parsed(&[&longest, "-b"]).is_err());
        assert!(parsed(&[&"あ".repeat(1366)]).is_err());
    }

    #[test]
    fn cli_3_rejects_wrong_usage() {
        let wrong: [&[&str]; 6] = [
            &[],
            &[" "],
            &["--limit", "0", "a"],
            &["--limit", "10001", "a"],
            &["a", "--limit"],
            &["--unknown", "a"],
        ];
        for arguments in wrong {
            assert!(parsed(arguments).is_err(), "{arguments:?}");
        }
    }
}

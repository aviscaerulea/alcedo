# alcedo
[![日本語](https://img.shields.io/badge/lang-日本語-red)](README.md)
[![English](https://img.shields.io/badge/lang-English-blue)](README.en.md)
[![简体中文](https://img.shields.io/badge/lang-简体中文-green)](README.zh-CN.md)
[![Release](https://img.shields.io/github/v/release/aviscaerulea/alcedo)](https://github.com/aviscaerulea/alcedo/releases/latest)
[![License](https://img.shields.io/github/license/aviscaerulea/alcedo)](LICENSE)
[![Build](https://github.com/aviscaerulea/alcedo/actions/workflows/release.yml/badge.svg)](https://github.com/aviscaerulea/alcedo/actions/workflows/release.yml)

Windows に常駐し、ショートカットキー 1 つで開く検索バーから、ファイル、フォルダー、アプリを瞬時に探すツールです。
100 万件を超えるファイルでも打つそばから結果が並び、待機中に使う CPU は 1% 以下です。
約 140 万件のファイルを扱っても、使うメモリは 150MB 以下です。

![検索バーに結果が並んだ画面](assets/screenshot.png)

## 機能

- 打つそばから出る結果：文字を打ったとき、結果を並べ替えて表示する
- 表記の違いを気にしない検索：全角と半角、大文字と小文字、ひらがなとカタカナを同じ文字として検索する
- フォルダー名も使える絞り込み：`設計 見積` のように語を並べたとき、フォルダー名とファイル名の一部で絞り込む
- 除外とフレーズの指定：`-下書き` と書いたとき、その語を含むものを除き、`"` で囲んだとき、空白も含めた並びで探す
- ファイルの変更の反映：ファイルを作るか名前を変えたとき、少し後の検索から結果に出す
- よく使うものが上に出る並び順：以前に開いたものとアプリを上に並べる
- 結果からの操作：右クリックしたとき、コピー、改名、削除や、Windows の標準のメニューを選べるようにする
- その場でできる除外：結果から除外を選んだとき、同じ名前のフォルダーや同じ拡張子をまとめて除外する
- Google ドライブの検索：ファイルをダウンロードせずに名前だけを検索する
- AI エージェントからの検索：コマンドを実行したとき、同じ索引で検索した結果を表示する

## インストール

### 動作要件

- Windows 11（x64）
- 管理者権限を持つアカウント（導入、更新、取り外しのときに UAC の承認が 1 回必要）
- [uv](https://docs.astral.sh/uv/)（Scoop で導入する場合も、先に入れておく）
- Google ドライブを検索する場合は、パソコン版 Google ドライブ

### 手順

どちらの方法でも、配置と、Windows の起動時に始める設定まで終わり、alcedo が起動します。

#### リリースの ZIP から

[リリースのページ](https://github.com/aviscaerulea/alcedo/releases/latest)から ZIP をダウンロードします。
ダウンロードした ZIP を展開します。
展開したフォルダーを PowerShell で開きます。
続けて、次のコマンドを実行します。
更新するときも、新しい ZIP で同じ操作をします。

```powershell
uv run --no-project install.py install .
```

#### Scoop から

PowerShell で次のコマンドを実行します。

```powershell
scoop bucket add aviscaerulea https://github.com/aviscaerulea/scoop-bucket
scoop install aviscaerulea/alcedo
```

更新するときは、次のコマンドを実行します。

```powershell
scoop update alcedo
```

#### アンインストール

設定、履歴、索引もすべて消えます。
Scoop で導入した場合は、次のコマンドを実行します。

```powershell
scoop uninstall alcedo
```

ZIP で導入した場合は、展開したフォルダーで次のコマンドを実行します。

```powershell
uv run --no-project install.py uninstall
```

「コマンドと AI エージェント」の手順で Claude Code にスキルを入れた場合、そのスキルは残ります。
次のコマンドで削除してください。

```powershell
Remove-Item -Recurse "$HOME\.claude\skills\alcedo"
```

## 使い方

`Alt + Space` で検索バーを開きます。
次に、探したい名前の一部を打ちます。
空白で区切ると、すべての語を含むものだけに絞れます。

| 書き方の例 | 見つかるもの |
| --- | --- |
| `見積 2026` | 「見積」と「2026」の両方を含むもの（順番は問わない） |
| `"見積 2026"` | 「見積 2026」を、空白も含めてこの並びで含むもの |
| `見積 -下書き` | 「見積」を含むもののうち、名前とフォルダー名に「下書き」を含まないもの |
| `"-下書き"` | 「-下書き」という文字を含むもの |

除外の部分には、赤い破線と「除く」の文字が付きます。
書き方は、検索バーの右端のアイコンをクリックするか `F1` を押すと、いつでも確かめられます。

| キー | 動作 |
| --- | --- |
| `↑` `↓` | 結果を選ぶ |
| `Enter` | 開く、起動する |
| `Ctrl + Enter` | 入っているフォルダーで選択して表示する |
| `Alt + C` | フルパスをコピーする |
| `F2` | 名前を変える |
| `Alt + Delete` | ごみ箱に移す |
| `Alt + X`、右クリック | 操作のメニューを出す（除外もここから選ぶ） |
| `Ctrl + Z` | 除外した直後に取り消す |
| `F1` | 検索条件の書き方を表示する、閉じる |
| `Esc` | 閉じる |

### コマンドと AI エージェント

alcedo が動いている間は、コマンドでも検索できます。
ファイルとフォルダーのフルパスが、1 行に 1 件ずつ並びます（アプリは対象外）。
表示は 50 件までで、`--limit <件数>` を付けると 1〜10000 件に変えられます。

```powershell
alcedo-cli 設計 見積
```

除外と `"` も、検索バーと同じ書き方で使えます。
PowerShell 7 で `"` を使うときは、全体を `'` で囲みます。

```powershell
alcedo-cli 見積 -下書き
alcedo-cli '"見積 2026"'
```

ZIP で導入した場合は、`alcedo-cli` を `& "$env:ProgramFiles\alcedo\alcedo-cli.exe"` と書き換えて実行します。

AI エージェントに使い方を教えるスキル（`SKILL.md`）は、`--skill` を付けると出力します。
Claude Code で使うには、PowerShell 7 で次のコマンドを実行します。

```powershell
mkdir -Force "$HOME\.claude\skills\alcedo"
alcedo-cli --skill > "$HOME\.claude\skills\alcedo\SKILL.md"
```

alcedo を更新した後は、`--skill` の出力にある `hash` の値が手元の `SKILL.md` と違えば、もう一度実行してください。

## 設定

通知領域のアイコンをクリックすると、設定画面が開きます。
主に次のことを変えられます。

- 検索する場所、除外するもの、ファイルの変更を反映する方法（検知してまとめて反映、一定の間隔で反映）
- 一度に見せる結果の件数、結果どうしの隙間、画面の色（ライト、ダーク）、除外の下に付く「除く」の表示
- 検索バーと一覧のフォントの種類と大きさ
- 入力してから検索を始めるまでの時間（初期値は 100 ミリ秒、0 にすると 1 文字ごとにすぐ検索）
- 検索バーを出すモニタ、検索バーを閉じる条件、ショートカットキー、Windows の起動時に開始するか

検索する場所のうち、ほかの場所と重なるか、除外に当たって使われないものには、破線と印が付きます。
マウスを載せると、理由が出ます。

設定は `%LOCALAPPDATA%\rapiq\settings.toml` に保存します。
変更の反映に使う CPU の上限は、このファイルの `idle_cpu_limit` で変えられます（単位は %、初期値は 1）。
ファイルは、通知領域のアイコンのメニューから alcedo を終了した後に編集します。
ファイルがまだないときは、手で作らずに、先に設定画面を開いて保存すると作られます。

初期値で検索する場所は、`C:\`、`D:\` と、Google ドライブのマイドライブです。
共有ドライブも検索するには、設定画面の「Google ドライブ」で選びます。
次に、設定を保存します。
「新しい共有ドライブも自動で検索する」を選ぶと、後から増えた共有ドライブも検索し、チェックを外したものだけを除外します。

## 制限事項

- 検索するのは名前だけで、ファイルの中身は対象外
- Google ドライブなど固定ドライブ以外の変更が結果に出るのは、次の索引の更新後（すぐに反映するには、設定画面の「すべて更新」を使用）
- ほかの人が Google ドライブで加えた変更は、結果に出るまで最長で 1 日かかる場合あり
- 検索する場所を広げるほど、使うメモリと検索にかかる時間が増加
- 起動した後に 1 回だけ、新しい版があるかを調べるために GitHub へ接続（検索の内容やファイルの名前は送信なし）

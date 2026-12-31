# alcedo

## 開発環境

- Rust（edition 2024、Windows x64 の MSVC）、Task、uv、PowerShell 7

## ビルド方法

- `task build`：デバッグビルド
- `task release`：リリースビルド（`target/release` に `alcedo.exe`、`alcedo-indexer.exe`、`alcedo-cli.exe`）
- `task install`：導入と更新
- `task uninstall`：取り外し（設定、履歴、索引も消える）
- `task install` と `task uninstall` は利用者の常用環境を変えるため、利用者の指示があるときだけ実行する

## テスト方法

- `task test`：単体テスト
- `task test-install`：導入、更新、取り外しのテスト（一時フォルダーの中で動き、常用環境に触れない）
- `task test-ui`：画面テスト（見えないデスクトップで場面ごとに並行して動き、1 場面だけなら `task test-ui -- bar`）
- `task test-drives`：実物の NTFS ドライブでの更新のテスト（利用者が UAC を承認する必要があるため、実行の前に声をかける）
- テストの名前とコメントには、`spec.md` の要件の番号を書く

## 実装上の注意点

- 管理者権限で起動する `alcedo-indexer.exe`（タスク スケジューラへの登録を含む）は、`C:\Program Files` に置いたものに限る
  - 利用者の権限で書き換えられる場所に置くと、権限昇格の穴になる（Scoop で配らないのも同じ理由）
  - 例外は `task test-drives` で、UAC の承認を得て `target/release` のものを直接起動する
- `%LOCALAPPDATA%\rapiq` と、索引ファイルの先頭にある `rapiq-01` は、改名前の名前のまま使う
  - 変えると、導入済みの PC で設定と履歴が初期値に戻り、索引を全件読み直す
- `FSCTL_GET_NTFS_FILE_RECORD` が返すレコードは、セクター末尾を復元済み
  - `$MFT` から直接読んだレコード用の `mft::parse` に渡すと失敗するため、`mft::parse_restored` を使う
- 前面に出ない窓のプロセスは、Windows の省電力制御で検索が 100〜300ms に延びることがある
  - `priority::favor_speed` を外すときは、実データで測り直す
- 検索のたびにスレッドを作ると、作成がまれに 100ms 以上待たされるため、`Engine` が持つ常駐のスレッドで検索する
- 更新スレッドは低優先度で動くため、`Engine` の状態を占有したまま時間のかかる処理をすると、検索を待たせる
- Google ドライブの全体は約 290 万件あり、一覧の取得に 16 並列で約 3 分、GoogleDriveFS の CPU を約 174 秒使った
  - メモリと検索時間が基準を超えるため、初期値はマイドライブだけにしている
- Google ドライブのフォルダーの更新日時は、中の変更に追従しないため、読み直しを省く判定に使えない
  - この PC の変更は `ReadDirectoryChangesW` で届くが、他人の変更が届くかは未確認のため、定期的な全読み直し（IDX-9）を省かない
- `SHChangeNotifyRegister` が知らせるのはシェルを通した操作だけで、見えないデスクトップには届かない
- 専用のウィンドウステーションではショートカットキーを登録できず、`IsWindowVisible` も常に偽になる
  - 画面テストでは、クリップボードを使う場面だけをそこで動かす

## 参考

- README.md
- constitution.md（変えてはならない原則。コードを変える前に読む）
- spec.md

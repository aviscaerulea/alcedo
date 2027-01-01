---
name: alcedo
description: >-
  Find files and folders on this Windows PC by name with the alcedo command, which answers in well under a second from an index of local drives and Google Drive.
  Use it when the location of a file or folder is unknown, or when a search would otherwise walk a whole drive or Google Drive,
  such as 「〇〇のファイルはどこ」「〇〇というフォルダーを探して」「Google ドライブにある〇〇」.
metadata:
  version: "{version}"
  hash: {hash}
---

# alcedo

Run it with the full path, which works even when it is not on PATH:

```bash
"C:/Program Files/alcedo/alcedo-cli.exe" [--limit <count>] <term>...
```

- Prints one full path per line, best match first; a folder ends with `\`
- Matches items whose full path contains every term, in any order; folder names narrow the result (`設計 見積 xlsx`)
- `-term` leaves out items whose full path contains that term (`見積 -下書き`); alone, without a term to find, it returns nothing. For a term with spaces, put `-` before the double quotes (`見積 '-"旧 資料"'`)
- Double quotes inside the argument keep spaces as part of the term (`'"見積 2026"'` matches `見積 2026.xlsx` but not `2026 見積.xlsx`). Run these from Bash or PowerShell 7, because Windows PowerShell 5.1 drops the inner quotes
- Ignores case, full/half width, and hiragana/katakana differences
- Returns up to 50 items. When the output reaches the limit and the target is not in it, add terms or raise `--limit` (at most 10000)
- Exits 0 with no output when nothing matches, 1 on failure, and 2 on wrong usage, with the reason on stderr. If the reason is that alcedo is not running, ask the user to start alcedo

## Pitfalls

- It searches names only. When looking for file contents, use another tool on the paths it returns
- The index can lag behind the disk. By default, a search first takes in pending changes on C: and D:, waiting up to 1 second, so only changes that do not make it in time are missing; if the user chose updates at a fixed interval, the lag is up to that interval (20 minutes unless changed). Google Drive lags by up to 60 minutes by default, and by up to a day for changes that other people make
- The index holds only the places and names the user chose. By default it covers C:, D:, and My Drive (not shared drives), and leaves out folders such as `AppData`, `node_modules`, `.git`, `target`, `dist`, `C:\Windows`, and `C:\ProgramData`, and extensions such as `tmp`, `pyc`, and `pdb`
- When nothing matches, check the place with another tool before concluding that the file does not exist
- When a result is on Google Drive, open it only if you need it, because opening it downloads the file

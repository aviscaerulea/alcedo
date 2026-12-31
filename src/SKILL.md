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

Run it with the full path, because it is not on PATH:

```bash
"C:/Program Files/alcedo/alcedo-cli.exe" [--limit <count>] <term>...
```

- Prints one full path per line, best match first; a folder ends with `\`
- Matches items whose full path contains every term, in any order; folder names narrow the result (`設計 見積 xlsx`)
- Ignores case, full/half width, and hiragana/katakana differences
- Returns up to 50 items. When the output reaches the limit and the target is not in it, add terms or raise `--limit` (at most 10000)
- Exits 0 with no output when nothing matches, 1 on failure, and 2 on wrong usage, with the reason on stderr. If the reason is that alcedo is not running, ask the user to start alcedo

## Pitfalls

- It searches names only. When looking for file contents, use another tool on the paths it returns
- The index can lag behind the disk: by default up to 20 minutes for C: and D:, 60 minutes for Google Drive, and a day for changes that other people make on Google Drive
- The index holds only the places and names the user chose. By default it covers C:, D:, and My Drive (not shared drives), and leaves out folders such as `AppData`, `node_modules`, `.git`, `target`, `dist`, `C:\Windows`, and `C:\ProgramData`, and extensions such as `tmp`, `pyc`, and `pdb`
- When nothing matches, check the place with another tool before concluding that the file does not exist
- When a result is on Google Drive, open it only if you need it, because opening it downloads the file

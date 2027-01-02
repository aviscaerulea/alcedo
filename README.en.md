# alcedo
[![日本語](https://img.shields.io/badge/lang-日本語-red)](README.md)
[![English](https://img.shields.io/badge/lang-English-blue)](README.en.md)
[![简体中文](https://img.shields.io/badge/lang-简体中文-green)](README.zh-CN.md)
[![Release](https://img.shields.io/github/v/release/aviscaerulea/alcedo)](https://github.com/aviscaerulea/alcedo/releases/latest)
[![License](https://img.shields.io/github/license/aviscaerulea/alcedo)](LICENSE)
[![Build](https://github.com/aviscaerulea/alcedo/actions/workflows/release.yml/badge.svg)](https://github.com/aviscaerulea/alcedo/actions/workflows/release.yml)

A tool that stays resident in Windows and instantly finds files, folders, and apps from a search bar opened with a single shortcut key.
Even with more than a million files, results appear as you type, and it uses no more than 1% of the CPU while idle.
Even with about 1.4 million files, it uses no more than 150 MB of memory.

![Search bar with a list of results](assets/screenshot.png)

## Features

- Results as you type: sorts and shows the results when you type
- Search that ignores differences in notation: treats full-width and half-width, upper and lower case, and hiragana and katakana as the same characters
- Narrowing that also uses folder names: narrows by parts of folder and file names when you type several words such as `design quote`
- Exclusions and phrases: leaves out items that contain a word when you type `-draft`, and matches the exact sequence, spaces included, when you use `"`
- Reflects file changes: shows files in searches shortly after you create or rename them
- Frequently used items first: puts items you have opened before, and apps, near the top
- Actions from the results: lets you choose copy, rename, delete, or the standard Windows menu when you right-click
- Exclusion on the spot: excludes all folders with the same name or files with the same extension when you choose to exclude a result
- Google Drive search: searches names only, without downloading files
- Search from AI agents: shows results from the same index when you run a command

### Comparison with Everything

These figures were measured against [Everything](https://www.voidtools.com/) on the same PC, covering about 900,000 files in the same locations.
Smaller values mean faster or lighter.

| Item | alcedo | Everything |
| --- | --- | --- |
| From launch to the first search results | 0.16 s | 0.26 s |
| Search (default settings) | 9 ms (matches folder names too) | 5 ms (matches names only) |
| Search (both matching folder names) | 9 ms | 30 ms |
| Memory while idle | 44 MB | 80 MB |
| CPU usage while idle (share of the whole PC) | 0.01% | 0.02% |
| Size of the index files | 36 MB | 33 MB |

alcedo always matches folder names too.
With default settings, Everything is faster because it matches names only; when both match folder names, alcedo is faster.

The figures were measured under these conditions:

- Date and versions: 2027-01-02, a development version of alcedo after `v1.1.0`, and Everything `v1.4.1.1032` (including its resident service)
- PC: Ryzen 7 9700X, 64 GB of memory, NVMe SSD, Windows 11
- Scope: `C:\` and `D:\` (the same exclusions for both, without Google Drive)
- Launch: median of 8 runs with a saved index
- Search: time from entering the text until the list is filled, as the median of 15 runs for each of 8 search terms (alcedo lists the top 200 items, and Everything lists all of them)
- Idle: both running at the same time for 5 minutes with their windows closed (memory is counted in the same way as in Task Manager)

By default, alcedo waits 100 milliseconds after the last input before it starts searching, but the figures above were measured with this wait set to 0.

## Installation

### Requirements

- Windows 11 (x64)
- An account with administrator rights (one UAC approval is needed for each install, update, and uninstall)
- [uv](https://docs.astral.sh/uv/) (install it first, even when you install from Scoop)
- Google Drive for desktop, if you want to search Google Drive

### Steps

Either way, the files are put in place, alcedo is set to start with Windows, and alcedo starts.

#### From the release ZIP

Download the ZIP from the [release page](https://github.com/aviscaerulea/alcedo/releases/latest) and extract it.
Open the extracted folder in PowerShell and run the following command.
To update, do the same with the new ZIP.

```powershell
uv run --no-project install.py install .
```

#### From Scoop

Run the following commands in PowerShell.

```powershell
scoop bucket add aviscaerulea https://github.com/aviscaerulea/scoop-bucket
scoop install aviscaerulea/alcedo
```

To update, run the following command.

```powershell
scoop update alcedo
```

#### Uninstall

This also deletes all settings, history, and the index.
If you installed from Scoop, run the following command.

```powershell
scoop uninstall alcedo
```

If you installed from the ZIP, run the following command in the extracted folder.

```powershell
uv run --no-project install.py uninstall
```

If you added the skill to Claude Code by following "Command line and AI agents", the skill remains.
Delete it with the following command.

```powershell
Remove-Item -Recurse "$HOME\.claude\skills\alcedo"
```

## Usage

Press `Alt + Space` to open the search bar.
Then type part of the name you are looking for.
Separate words with spaces to show only items that contain all of them.

| Example | What it finds |
| --- | --- |
| `quote 2026` | Items that contain both "quote" and "2026", in any order |
| `"quote 2026"` | Items that contain "quote 2026" exactly in this sequence, including the space |
| `quote -draft` | Items that contain "quote", without those that have "draft" in their name or folder names |
| `"-draft"` | Items that contain the text "-draft" |

Exclusions are marked with a red dashed line and "除く" (exclude).
To see these rules at any time, click the icon at the right end of the search bar or press `F1`.

| Key | Action |
| --- | --- |
| `↑` `↓` | Select a result |
| `Enter` | Open or launch |
| `Ctrl + Enter` | Show it selected in its folder |
| `Alt + C` | Copy the full path |
| `F2` | Rename |
| `Alt + Delete` | Move to the Recycle Bin |
| `Alt + X`, right-click | Show the action menu (exclusion is also here) |
| `Ctrl + Z` | Undo an exclusion right after making it |
| `F1` | Show or hide how to write search conditions |
| `Esc` | Close |

### Command line and AI agents

While alcedo is running, you can also search from the command line.
It prints the full paths of files and folders, one per line (apps are not included).
It shows up to 50 results; add `--limit <count>` to change this to any number from 1 to 10000.

```powershell
alcedo-cli design quote
```

Exclusions and `"` work the same way as in the search bar.
To use `"` in PowerShell 7, enclose the whole term in `'`.

```powershell
alcedo-cli quote -draft
alcedo-cli '"quote 2026"'
```

If you installed from the ZIP, run it with `& "$env:ProgramFiles\alcedo\alcedo-cli.exe"` in place of `alcedo-cli`.

Add `--skill` to print a skill (`SKILL.md`) that teaches AI agents how to use it.
To use it in Claude Code, run the following commands in PowerShell 7.

```powershell
mkdir -Force "$HOME\.claude\skills\alcedo"
alcedo-cli --skill > "$HOME\.claude\skills\alcedo\SKILL.md"
```

After updating alcedo, run them again if the `hash` value in the output of `--skill` differs from the one in your `SKILL.md`.

## Configuration

Click the icon in the notification area to open the settings window.
You can mainly change the following.

- Places to search, what to exclude, and how file changes are reflected (detect and reflect together, or reflect at a fixed interval)
- The number of results shown at once, the spacing between results, the color theme (light or dark), and whether "除く" (exclude) appears under exclusions
- The font and size of the search bar and the results
- The delay between typing and searching (100 ms by default; 0 searches immediately on every keystroke)
- The monitor that shows the search bar, when the search bar closes, the shortcut key, and whether to start with Windows

A place to search that is not used, because it overlaps another place or is excluded, has a dashed line and a mark.
Hover over it to see the reason.

Settings are saved in `%LOCALAPPDATA%\rapiq\settings.toml`.
You can change the CPU limit used for reflecting changes with `idle_cpu_limit` in this file (in %, 1 by default).
Edit the file after quitting alcedo from the menu of its icon in the notification area.
If the file does not exist yet, do not create it by hand: open the settings window and save once, and it will be created.

By default, alcedo searches `C:\`, `D:\`, and My Drive in Google Drive.
To search shared drives as well, choose them under "Google ドライブ" (Google Drive) in the settings window.
Then save the settings.
If you choose "新しい共有ドライブも自動で検索する" (search new shared drives automatically), shared drives added later are also searched, and only the ones you uncheck are excluded.

## Limitations

- Only names are searched, not file contents
- Changes on drives other than fixed drives, such as Google Drive, appear after the next index update (to reflect them right away, use "すべて更新" (update all) in the settings window)
- Changes that other people make in Google Drive may take up to one day to appear
- The Google Drive settings work only when its folders are named "マイドライブ" (My Drive) and "共有ドライブ" (Shared drives), as in the Japanese version
- Only one user can use it on a PC (for another user to use it, the user who installed it must uninstall it first)
- The more places you search, the more memory and search time are used
- Once after startup, it connects to GitHub to check for a new version (search terms and file names are not sent)
- The user interface is in Japanese only

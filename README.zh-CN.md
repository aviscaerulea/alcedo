# alcedo
[![日本語](https://img.shields.io/badge/lang-日本語-red)](README.md)
[![English](https://img.shields.io/badge/lang-English-blue)](README.en.md)
[![简体中文](https://img.shields.io/badge/lang-简体中文-green)](README.zh-CN.md)
[![Release](https://img.shields.io/github/v/release/aviscaerulea/alcedo)](https://github.com/aviscaerulea/alcedo/releases/latest)
[![License](https://img.shields.io/github/license/aviscaerulea/alcedo)](LICENSE)
[![Build](https://github.com/aviscaerulea/alcedo/actions/workflows/release.yml/badge.svg)](https://github.com/aviscaerulea/alcedo/actions/workflows/release.yml)

常驻 Windows 的搜索工具，按一个快捷键即可打开搜索栏，瞬间找到文件、文件夹和应用。
即使文件超过 100 万个，结果也会随输入即时显示，待机时的 CPU 占用不超过 1%。
即使处理约 140 万个文件，内存占用也不超过 150MB。

![显示搜索结果的搜索栏](assets/screenshot.png)

## 功能

- 边输入边显示结果：输入文字时，对结果排序并显示
- 忽略书写差异的搜索：将全角与半角、大写与小写、平假名与片假名视为相同字符进行搜索
- 可使用文件夹名缩小范围：像 `设计 报价` 这样输入多个词时，按文件夹名和文件名的一部分缩小范围
- 排除与短语：输入 `-草稿` 时，排除包含该词的项目；用 `"` 括起来时，按包含空格在内的原样顺序搜索
- 反映文件的变更：新建文件或更改名称时，稍后的搜索即可显示该文件
- 常用项目靠前的排序：将以前打开过的项目和应用排在前面
- 对结果进行操作：右键单击时，可选择复制、重命名、删除或 Windows 的标准菜单
- 就地排除：从结果中选择排除时，一并排除同名文件夹或相同扩展名的文件
- 搜索 Google 云端硬盘：不下载文件，仅搜索名称
- 从 AI 代理搜索：运行命令时，显示使用同一索引搜索的结果

### 与 Everything 的比较

以下是在同一台电脑上，以相同位置的约 90 万个文件为对象，与 [Everything](https://www.voidtools.com/) 比较的实测值。
数值越小，表示越快或越轻量。

| 项目 | alcedo | Everything |
| --- | --- | --- |
| 从启动到显示首个搜索结果 | 0.16 秒 | 0.26 秒 |
| 搜索（均为默认设置） | 9ms（同时匹配文件夹名） | 5ms（仅匹配名称） |
| 搜索（两者均匹配文件夹名） | 9ms | 30ms |
| 待机时的内存 | 44MB | 80MB |
| 待机时的 CPU 占用率（占整台电脑的比例） | 0.01% | 0.02% |
| 索引文件的大小 | 36MB | 33MB |

alcedo 始终同时匹配文件夹名。
均为默认设置时，仅匹配名称的 Everything 更快；匹配范围相同时，alcedo 更快。

测量条件如下。

- 时间和版本：2027-01-02，alcedo 为 `v1.1.0` 之后的开发版，Everything 为 `v1.4.1.1032`（包含其常驻服务）
- 电脑：Ryzen 7 9700X、64GB 内存、NVMe SSD、Windows 11
- 对象：`C:\` 和 `D:\`（两者的排除设置相同，不含 Google 云端硬盘）
- 启动：在已有保存的索引时测量 8 次的中位数
- 搜索：从输入文字到结果列表显示完毕的时间，8 个搜索词各测量 15 次的中位数（alcedo 列出前 200 项，Everything 列出全部）
- 待机：关闭两者的窗口并同时运行 5 分钟的数值（内存的计算方式与任务管理器相同）

alcedo 默认在停止输入 100 毫秒后才开始搜索，而以上数值是将该等待时间设为 0 后测得的。

## 安装

### 系统要求

- Windows 11（x64）
- 拥有管理员权限的账户（安装、更新和卸载时各需要一次 UAC 确认）
- [uv](https://docs.astral.sh/uv/)（通过 Scoop 安装时也需要事先安装）
- 如需搜索 Google 云端硬盘，需要 Google 云端硬盘桌面版

### 步骤

无论使用哪种方法，都会完成文件的放置和随 Windows 启动的设置，并启动 alcedo。

#### 从发布的 ZIP 安装

从[发布页面](https://github.com/aviscaerulea/alcedo/releases/latest)下载 ZIP。
解压下载的 ZIP。
在 PowerShell 中打开解压后的文件夹。
然后运行以下命令。
更新时，使用新的 ZIP 进行同样的操作。

```powershell
uv run --no-project install.py install .
```

#### 通过 Scoop 安装

在 PowerShell 中运行以下命令。

```powershell
scoop bucket add aviscaerulea https://github.com/aviscaerulea/scoop-bucket
scoop install aviscaerulea/alcedo
```

更新时，运行以下命令。

```powershell
scoop update alcedo
```

#### 卸载

设置、历史记录和索引也会全部删除。
如果是通过 Scoop 安装的，请运行以下命令。

```powershell
scoop uninstall alcedo
```

如果是通过 ZIP 安装的，请在解压后的文件夹中运行以下命令。

```powershell
uv run --no-project install.py uninstall
```

如果按照“命令与 AI 代理”的步骤在 Claude Code 中添加了技能，该技能会保留。
请用以下命令删除。

```powershell
Remove-Item -Recurse "$HOME\.claude\skills\alcedo"
```

## 使用方法

按 `Alt + Space` 打开搜索栏。
然后输入要查找的名称的一部分。
用空格分隔后，只显示包含所有词的项目。

| 写法示例 | 找到的内容 |
| --- | --- |
| `报价 2026` | 同时包含“报价”和“2026”的项目（不限顺序） |
| `"报价 2026"` | 按此顺序原样包含“报价 2026”（含空格）的项目 |
| `报价 -草稿` | 包含“报价”，且名称和文件夹名中不含“草稿”的项目 |
| `"-草稿"` | 包含文字“-草稿”的项目 |

排除的部分会标有红色虚线和“除く”（排除）字样。
单击搜索栏右端的图标或按 `F1`，可随时查看写法。

| 按键 | 操作 |
| --- | --- |
| `↑` `↓` | 选择结果 |
| `Enter` | 打开、启动 |
| `Ctrl + Enter` | 在所在文件夹中选中并显示 |
| `Alt + C` | 复制完整路径 |
| `F2` | 重命名 |
| `Alt + Delete` | 移到回收站 |
| `Alt + X`、右键单击 | 显示操作菜单（排除也在此选择） |
| `Ctrl + Z` | 排除后立即撤销 |
| `F1` | 显示或关闭搜索条件的写法 |
| `Esc` | 关闭 |

### 命令与 AI 代理

alcedo 运行期间，也可以通过命令搜索。
文件和文件夹的完整路径会逐行显示（不包括应用）。
最多显示 50 条，加上 `--limit <条数>` 可改为 1〜10000 条。

```powershell
alcedo-cli 设计 报价
```

排除和 `"` 的写法也与搜索栏相同。
在 PowerShell 7 中使用 `"` 时，请用 `'` 将整体括起来。

```powershell
alcedo-cli 报价 -草稿
alcedo-cli '"报价 2026"'
```

如果是通过 ZIP 安装的，请将 `alcedo-cli` 替换为 `& "$env:ProgramFiles\alcedo\alcedo-cli.exe"` 后运行。

加上 `--skill` 可输出向 AI 代理说明用法的技能（`SKILL.md`）。
要在 Claude Code 中使用，请在 PowerShell 7 中运行以下命令。

```powershell
mkdir -Force "$HOME\.claude\skills\alcedo"
alcedo-cli --skill > "$HOME\.claude\skills\alcedo\SKILL.md"
```

更新 alcedo 后，如果 `--skill` 输出中的 `hash` 值与手头的 `SKILL.md` 不同，请再次运行。

## 配置

单击通知区域的图标，即可打开设置窗口。
主要可以更改以下内容。

- 搜索位置、排除的内容、反映文件变更的方式（检测后统一反映、按固定间隔反映）
- 一次显示的结果条数、结果之间的间距、界面颜色（浅色、深色）、是否在排除部分下方显示“除く”（排除）
- 搜索栏和结果列表的字体与大小
- 从输入到开始搜索的时间（默认为 100 毫秒，设为 0 时每输入一个字符立即搜索）
- 显示搜索栏的显示器、关闭搜索栏的条件、快捷键、是否随 Windows 启动

在搜索位置中，与其他位置重叠或因符合排除条件而未使用的位置，会标有虚线和标记。
将鼠标悬停在上面会显示原因。

设置保存在 `%LOCALAPPDATA%\rapiq\settings.toml` 中。
用于反映变更的 CPU 上限可通过此文件中的 `idle_cpu_limit` 更改（单位为 %，默认为 1）。
请先从通知区域图标的菜单中退出 alcedo，再编辑此文件。
如果该文件尚不存在，请不要手动创建，先打开设置窗口并保存一次，即会自动生成。

默认的搜索位置是 `C:\`、`D:\` 和 Google 云端硬盘的“我的云端硬盘”。
如果还要搜索共享云端硬盘，请在设置窗口的“Google ドライブ”（Google 云端硬盘）中选择。
然后保存设置。
选择“新しい共有ドライブも自動で検索する”（自动搜索新的共享云端硬盘）后，以后新增的共享云端硬盘也会被搜索，只排除取消勾选的项目。

## 限制

- 仅搜索名称，不搜索文件内容
- Google 云端硬盘等非固定驱动器上的变更，会在下次更新索引后显示（如需立即反映，请使用设置窗口中的“すべて更新”（全部更新））
- 他人在 Google 云端硬盘中所做的变更，最长可能需要 1 天才会显示
- Google 云端硬盘的设置仅支持文件夹名为“マイドライブ”（我的云端硬盘）和“共有ドライブ”（共享云端硬盘）的日语版
- 一台电脑上仅限一位用户使用（其他用户要使用时，须由安装者先卸载）
- 搜索位置越多，占用的内存和搜索所需的时间越多
- 启动后仅连接一次 GitHub，以检查是否有新版本（不会发送搜索内容或文件名）
- 界面仅提供日语

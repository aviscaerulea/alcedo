//! 検索条件の書き方のヘルプ。

use crate::ui::theme::{Theme, buffered, dashes, draw, fill, font, text_width};
use alcedo::search::Input;
use std::cell::{Cell, RefCell};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{PCWSTR, Result, w};

const CLASS: PCWSTR = w!("alcedo-help");

const WIDTH: i32 = 640;
const RIGHT: i32 = 10;
const SIDE: i32 = 20;
const ABOVE: i32 = 12;
const BELOW: i32 = 14;
const EXAMPLE_WIDTH: i32 = 212;
const PAD: i32 = 5;
const UNDERLINE: i32 = 2;
const INDENT: i32 = 18;

const HEADING: i32 = 13;
const EXAMPLE: i32 = 15;
const MEANING: i32 = 13;
const SMALL: i32 = 12;

/// 書き方の例 1 つ分の、例、意味、補足。
type Line = (&'static str, &'static str, &'static str);

const SECTIONS: [(&str, &[Line]); 2] = [
    (
        "基本",
        &[
            ("見積 2026", "両方を含むもの。順番は問わない", ""),
            (
                "\"見積 2026\"",
                "空白も含めて、この並びのもの",
                "○ 見積 2026.xlsx　× 2026 見積.xlsx",
            ),
            (
                "見積 -下書き",
                "「下書き」を含むものを除く",
                "○ 見積.xlsx　× 見積_下書き.xlsx　×「下書き」フォルダーの中の 見積.xlsx",
            ),
        ],
    ),
    (
        "組み合わせと、間違えやすい書き方",
        &[
            ("見積 -\"旧 資料\"", "空白のある語を除く", ""),
            ("\"-下書き\"", "「-下書き」という文字を探す", ""),
            ("2026-01-15", "途中の「-」は、ただの文字", ""),
        ],
    ),
];
const NOTES: [&str; 2] = [
    "フォルダーの名前も探す。大文字と小文字、全角と半角、ひらがなとカタカナは区別しない",
    "「-」だけを書いても、書いていないのと同じ",
];

/// 検索バーに重ねて出す、ヘルプのウィンドウ。
pub struct Help {
    window: HWND,
    is_open: Cell<bool>,
    look: RefCell<Look>,
}

/// 拡大率と配色に合わせた見た目。
struct Look {
    dpi: u32,
    theme: Theme,
    heading: HFONT,
    example: HFONT,
    meaning: HFONT,
    small: HFONT,
}

impl Help {
    /// 隠したヘルプの作成。`owner` は検索バーのウィンドウとする。
    pub fn create(owner: HWND, theme: Theme) -> Result<&'static Help> {
        // SAFETY: このスレッドのウィンドウだけを作り、状態は終了まで解放しない。
        unsafe {
            let instance = GetModuleHandleW(None)?;
            let class = WNDCLASSEXW {
                cbSize: size_of::<WNDCLASSEXW>() as u32,
                lpfnWndProc: Some(window_proc),
                hInstance: instance.into(),
                hCursor: LoadCursorW(None, IDC_ARROW)?,
                lpszClassName: CLASS,
                ..Default::default()
            };
            RegisterClassExW(&class);
            let window = CreateWindowExW(
                WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE,
                CLASS,
                w!("検索条件の書き方"),
                WS_POPUP,
                0,
                0,
                0,
                0,
                Some(owner),
                None,
                Some(instance.into()),
                None,
            )?;
            let round = DWMWCP_ROUND;
            let _ = DwmSetWindowAttribute(
                window,
                DWMWA_WINDOW_CORNER_PREFERENCE,
                (&raw const round).cast(),
                size_of_val(&round) as u32,
            );
            let help: &'static Help = Box::leak(Box::new(Help {
                window,
                is_open: Cell::new(false),
                look: RefCell::new(Look::new(96, theme)),
            }));
            SetWindowLongPtrW(window, GWLP_USERDATA, std::ptr::from_ref(help) as isize);
            Ok(help)
        }
    }

    /// 開いているかの判定。
    pub fn is_open(&self) -> bool {
        self.is_open.get()
    }

    /// 検索バー `bar` のすぐ下への表示。
    ///
    /// `bar_height` は、拡大率 100% での、結果を除いた検索バーの高さとする。
    /// 画面の下に収まらないときは、収まる位置まで上へずらす。
    pub fn open(&self, bar: HWND, bar_height: i32, dpi: u32, theme: Theme) {
        self.look.replace(Look::new(dpi, theme));
        let look = self.look.borrow();
        let height = look.height();
        // SAFETY: 自分のウィンドウと、呼び出しの間有効な値だけを渡す。
        unsafe {
            let mut beside = RECT::default();
            let _ = GetWindowRect(bar, &mut beside);
            let mut info = MONITORINFO {
                cbSize: size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            let monitor = MonitorFromWindow(bar, MONITOR_DEFAULTTONEAREST);
            let _ = GetMonitorInfoW(monitor, &mut info);
            let right = beside.right - look.scale(RIGHT);
            let left = (beside.left + look.scale(RIGHT)).max(right - look.scale(WIDTH));
            let top = lifted(beside.top + look.scale(bar_height + 1), height, info.rcWork);
            let _ = DwmSetWindowAttribute(
                self.window,
                DWMWA_BORDER_COLOR,
                (&raw const theme.line).cast(),
                size_of_val(&theme.line) as u32,
            );
            let _ = SetWindowPos(
                self.window,
                Some(HWND_TOPMOST),
                left,
                top,
                right - left,
                height,
                SWP_NOACTIVATE | SWP_SHOWWINDOW,
            );
            let _ = InvalidateRect(Some(self.window), None, false);
        }
        self.is_open.set(true);
    }

    /// 表示の終了。
    pub fn close(&self) {
        self.is_open.set(false);
        // SAFETY: 自分のウィンドウだけを渡す。
        let _ = unsafe { ShowWindow(self.window, SW_HIDE) };
    }

    /// 描画。
    fn paint(&self) {
        // SAFETY: 描画の開始と終了の間だけ、受け取った描画先を使う。
        unsafe {
            let mut paint = PAINTSTRUCT::default();
            let screen = BeginPaint(self.window, &mut paint);
            let mut area = RECT::default();
            let _ = GetClientRect(self.window, &mut area);
            buffered(screen, &area, |canvas| {
                self.look.borrow().paint(canvas, area);
            });
            let _ = EndPaint(self.window, &paint);
        }
    }
}

impl Look {
    /// 拡大率と配色に合わせた作成。
    fn new(dpi: u32, theme: Theme) -> Self {
        let face = |height: i32, weight| font("Yu Gothic UI", height * dpi as i32 / 96, weight);
        Look {
            dpi,
            theme,
            heading: face(HEADING, FW_BOLD),
            example: face(EXAMPLE, FW_NORMAL),
            meaning: face(MEANING, FW_NORMAL),
            small: face(SMALL, FW_NORMAL),
        }
    }

    /// 拡大率に合わせた長さ。
    fn scale(&self, length: i32) -> i32 {
        length * self.dpi as i32 / 96
    }

    /// 1 行の高さ。`size` は文字の大きさとする。
    fn line(&self, size: i32) -> i32 {
        self.scale(size) * 3 / 2
    }

    /// 例 1 つ分の高さ。
    fn row(&self, (_, _, more): &Line) -> i32 {
        let more = if more.is_empty() { 0 } else { self.line(SMALL) };
        let text = self.line(EXAMPLE).max(self.line(MEANING) + more);
        1 + text + self.scale(PAD) * 2
    }

    /// 見出し 1 つ分の高さ。
    fn heading(&self) -> i32 {
        self.line(HEADING) + self.scale(4)
    }

    /// すべてを収める高さ。
    fn height(&self) -> i32 {
        let sections = SECTIONS.iter().map(|(_, lines)| {
            self.heading() + lines.iter().map(|line| self.row(line)).sum::<i32>()
        });
        let gap = self.scale(12);
        let notes = 1 + self.scale(8) + self.line(SMALL) * NOTES.len() as i32;
        self.scale(ABOVE) + sections.map(|h| h + gap).sum::<i32>() + notes + self.scale(BELOW)
    }

    /// 枠と文言の描画。
    fn paint(&self, canvas: HDC, area: RECT) {
        let Theme {
            background,
            line,
            muted,
            ..
        } = self.theme;
        let mut at = RECT {
            left: self.scale(SIDE),
            top: self.scale(ABOVE),
            right: area.right - self.scale(SIDE),
            bottom: area.bottom,
        };
        // SAFETY: 渡された描画先に、ヘルプの範囲だけを描く。
        unsafe {
            fill(canvas, &area, line);
            let inside = RECT {
                left: 1,
                top: 1,
                right: area.right - 1,
                bottom: area.bottom - 1,
            };
            fill(canvas, &inside, background);
            SetBkMode(canvas, TRANSPARENT);
            for (title, lines) in &SECTIONS {
                self.write(canvas, title, at, HEADING, self.heading, muted);
                at.top += self.heading();
                for line in *lines {
                    self.paint_row(canvas, line, at);
                    at.top += self.row(line);
                }
                at.top += self.scale(12);
            }
            self.rule(canvas, at);
            at.top += 1 + self.scale(8);
            for note in NOTES {
                let text = RECT {
                    left: at.left + self.scale(INDENT),
                    ..at
                };
                self.write(canvas, "・", at, SMALL, self.small, muted);
                self.write(canvas, note, text, SMALL, self.small, muted);
                at.top += self.line(SMALL);
            }
        }
    }

    /// 例 1 つ分の描画。
    ///
    /// # Safety
    ///
    /// `canvas` は、呼び出しの間有効な描画先とする。
    unsafe fn paint_row(&self, canvas: HDC, (example, meaning, more): &Line, place: RECT) {
        let Theme {
            text,
            muted,
            exclude,
            ..
        } = self.theme;
        let at = RECT {
            top: place.top + 1 + self.scale(PAD),
            ..place
        };
        let units: Vec<u16> = example.encode_utf16().collect();
        // SAFETY: 描画先は呼び出し元が保証する。
        unsafe {
            self.rule(canvas, place);
            self.write(canvas, example, at, EXAMPLE, self.example, text);
            for mark in Input::new(example).marks {
                let left = |end: usize| at.left + text_width(canvas, &units[..end], self.example);
                let bottom = at.top + self.line(EXAMPLE);
                let underline = RECT {
                    left: left(mark.range.start),
                    top: bottom - self.scale(UNDERLINE),
                    right: left(mark.range.end),
                    bottom,
                };
                dashes(canvas, underline, self.dpi, exclude);
            }
            let mut right = RECT {
                left: at.left + self.scale(EXAMPLE_WIDTH),
                ..at
            };
            self.write(canvas, meaning, right, MEANING, self.meaning, text);
            if !more.is_empty() {
                right.top += self.line(MEANING);
                self.write(canvas, more, right, SMALL, self.small, muted);
            }
        }
    }

    /// `place` の上端からの、1 行の文字の描画。
    ///
    /// # Safety
    ///
    /// `canvas` は、呼び出しの間有効な描画先とする。
    unsafe fn write(
        &self,
        canvas: HDC,
        text: &str,
        place: RECT,
        size: i32,
        font: HFONT,
        color: windows::Win32::Foundation::COLORREF,
    ) {
        let line = RECT {
            bottom: place.top + self.line(size),
            ..place
        };
        // SAFETY: 描画先は呼び出し元が保証し、フォントは自分が持つ。
        unsafe { draw(canvas, text, line, font, color, DT_END_ELLIPSIS) };
    }

    /// `place` の上端の区切り線の描画。
    ///
    /// # Safety
    ///
    /// `canvas` は、呼び出しの間有効な描画先とする。
    unsafe fn rule(&self, canvas: HDC, place: RECT) {
        let line = RECT {
            bottom: place.top + 1,
            ..place
        };
        // SAFETY: 描画先は呼び出し元が保証する。
        unsafe { fill(canvas, &line, self.theme.line) };
    }
}

impl Drop for Look {
    fn drop(&mut self) {
        for font in [self.heading, self.example, self.meaning, self.small] {
            // SAFETY: 自分で作ったフォントを、ここで 1 回だけ破棄する。
            let _ = unsafe { DeleteObject(font.into()) };
        }
    }
}

/// 作業領域 `work` の下にはみ出さない上端の位置。
fn lifted(top: i32, height: i32, work: RECT) -> i32 {
    top.min(work.bottom - height).max(work.top)
}

/// ヘルプのメッセージの処理。
unsafe extern "system" fn window_proc(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    // SAFETY: 値は `Help::create` が置いた、終了まで有効な参照か 0 である。
    let help: Option<&'static Help> =
        unsafe { (GetWindowLongPtrW(window, GWLP_USERDATA) as *const Help).as_ref() };
    match (message, help) {
        (WM_PAINT, Some(help)) => help.paint(),
        (WM_ERASEBKGND, _) => return LRESULT(1),
        (WM_MOUSEACTIVATE, _) => return LRESULT(MA_NOACTIVATE as isize),
        // SAFETY: 受け取った引数をそのまま渡す。
        _ => return unsafe { DefWindowProcW(window, message, wparam, lparam) },
    }
    LRESULT(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hlp_2_stays_inside_the_screen() {
        let work = RECT {
            left: 0,
            top: 10,
            right: 1000,
            bottom: 800,
        };
        assert_eq!(lifted(300, 400, work), 300);
        assert_eq!(lifted(500, 400, work), 400);
        assert_eq!(lifted(500, 900, work), 10);
    }
}

//! 設定画面の「検索する場所」の一覧。

use crate::ui::theme::{Theme, font};
use crate::ui::wide;
use alcedo::scope::{Idle, Rules, idle_roots};
use std::cell::{Cell, RefCell};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::UI::Controls::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{PWSTR, Result, w};

const ROW_HEIGHT: i32 = 20;
const TIP_WIDTH: i32 = 420;

/// 一覧の 1 行。
struct Row {
    path: String,
    idle: Option<Idle>,
}

/// 検索する場所の一覧と、無効な理由を示すツールチップ。
pub struct Roots {
    list: HWND,
    tip: HWND,
    rows: RefCell<Vec<Row>>,
    hovered: Cell<Option<usize>>,
    glyph: Cell<HFONT>,
    dpi: Cell<u32>,
}

impl Roots {
    /// 一覧の部品 `list` の受け持ちの開始。
    pub fn new(list: HWND) -> Result<Self> {
        // SAFETY: 自分のウィンドウと、呼び出しの間有効な値だけを渡す。ツールチップは、持ち主のウィンドウとともに消える。
        unsafe {
            let owner = GetParent(list)?;
            let tip = CreateWindowExW(
                WS_EX_TOPMOST,
                TOOLTIPS_CLASSW,
                None,
                WS_POPUP | WINDOW_STYLE(TTS_NOPREFIX | TTS_ALWAYSTIP),
                CW_USEDEFAULT,
                CW_USEDEFAULT,
                CW_USEDEFAULT,
                CW_USEDEFAULT,
                Some(owner),
                None,
                None,
                None,
            )?;
            let roots = Roots {
                list,
                tip,
                rows: RefCell::default(),
                hovered: Cell::new(None),
                glyph: Cell::new(HFONT::default()),
                dpi: Cell::new(96),
            };
            roots.set_tip(TTM_ADDTOOLW, "");
            Ok(roots)
        }
    }

    /// 編集中の指定 `rules` に合わせた表示。
    ///
    /// 場所が変わらないときは、選んでいる行を保つ。
    pub fn show(&self, rules: &Rules) {
        let rows: Vec<Row> = rules
            .roots
            .iter()
            .cloned()
            .zip(idle_roots(rules))
            .map(|(path, idle)| Row { path, idle })
            .collect();
        let paths = |rows: &[Row]| -> Vec<String> { rows.iter().map(|r| r.path.clone()).collect() };
        let new = paths(&rows);
        let is_same = paths(&self.rows.replace(rows)) == new;
        self.hovered.set(None);
        self.set_tip(TTM_UPDATETIPTEXTW, "");
        // SAFETY: 自分の部品と、呼び出しの間有効な文字列だけを渡す。
        unsafe {
            if !is_same {
                SendMessageW(self.list, LB_RESETCONTENT, None, None);
                for path in &new {
                    let text = wide(path);
                    let text = Some(LPARAM(text.as_ptr() as isize));
                    SendMessageW(self.list, LB_ADDSTRING, None, text);
                }
            }
            let _ = InvalidateRect(Some(self.list), None, true);
        }
    }

    /// `at` 行目の場所が無効な理由。
    pub fn reason(&self, at: usize) -> Option<String> {
        self.rows.borrow().get(at)?.idle.as_ref().map(reason)
    }

    /// 画面の拡大率に合わせた、行の高さと文字の変更。
    pub fn fit(&self, dpi: u32) {
        self.dpi.set(dpi);
        let old = self
            .glyph
            .replace(font("Segoe Fluent Icons", self.scale(13), FW_NORMAL));
        // SAFETY: 自分の部品と、自分で作ったフォントだけを渡す。
        unsafe {
            let _ = DeleteObject(old.into());
            let height = LPARAM(self.scale(ROW_HEIGHT) as isize);
            SendMessageW(self.list, LB_SETITEMHEIGHT, None, Some(height));
            let width = LPARAM(self.scale(TIP_WIDTH) as isize);
            SendMessageW(self.tip, TTM_SETMAXTIPWIDTH, None, Some(width));
        }
    }

    /// ツールチップの配色の変更。
    pub fn dress(&self, theme: Theme) {
        let style = if theme.dark {
            w!("DarkMode_Explorer")
        } else {
            w!("Explorer")
        };
        // SAFETY: 自分のウィンドウと、定数の文字列だけを渡す。
        let _ = unsafe { SetWindowTheme(self.tip, style, None) };
    }

    /// マウスを載せた行に合わせた、ツールチップの差し替え。
    pub fn hover(&self, at: POINT) {
        let row = self.row_at(at);
        if self.hovered.replace(row) != row {
            // SAFETY: 自分のウィンドウだけを渡す。
            unsafe { SendMessageW(self.tip, TTM_POP, None, None) };
            let text = row.and_then(|row| self.reason(row));
            self.set_tip(TTM_UPDATETIPTEXTW, &text.unwrap_or_default());
        }
    }

    /// 位置にある行。
    fn row_at(&self, at: POINT) -> Option<usize> {
        (0..self.rows.borrow().len()).find(|&row| {
            let mut area = RECT::default();
            let place = LPARAM(&raw mut area as isize);
            // SAFETY: 自分の部品と、呼び出しの間有効な受け取り先だけを渡す。
            unsafe {
                SendMessageW(self.list, LB_GETITEMRECT, Some(WPARAM(row)), Some(place));
                PtInRect(&area, at).as_bool()
            }
        })
    }

    /// ツールチップの文の指定。
    fn set_tip(&self, message: u32, text: &str) {
        let mut text = wide(text);
        // SAFETY: 自分のウィンドウと、呼び出しの間有効な値だけを渡す。
        unsafe {
            let tool = TTTOOLINFOW {
                cbSize: size_of::<TTTOOLINFOW>() as u32,
                uFlags: TTF_IDISHWND | TTF_SUBCLASS,
                hwnd: GetParent(self.list).unwrap_or_default(),
                uId: self.list.0 as usize,
                lpszText: PWSTR(text.as_mut_ptr()),
                ..Default::default()
            };
            let tool = LPARAM(&raw const tool as isize);
            SendMessageW(self.tip, message, None, Some(tool));
        }
    }

    /// 1 行の描画。
    pub fn draw(&self, item: &DRAWITEMSTRUCT, theme: Theme) {
        let (canvas, area) = (item.hDC, item.rcItem);
        let has = |state: ODS_FLAGS| item.itemState.0 & state.0 != 0;
        let is_selected = has(ODS_SELECTED);
        // SAFETY: Windows から受け取った有効な描画先に行の範囲だけを描き、作ったものはここで破棄する。
        unsafe {
            let (background, text, muted) = if is_selected {
                let text = COLORREF(GetSysColor(COLOR_HIGHLIGHTTEXT));
                (COLORREF(GetSysColor(COLOR_HIGHLIGHT)), text, text)
            } else {
                (theme.field, theme.text, theme.muted)
            };
            fill(canvas, &area, background);
            SetBkMode(canvas, TRANSPARENT);
            if let Some(row) = self.rows.borrow().get(item.itemID as usize) {
                let mut place = RECT {
                    left: area.left + self.scale(2),
                    right: area.right - self.scale(6),
                    ..area
                };
                if let Some(idle) = &row.idle {
                    SetTextColor(canvas, muted);
                    place.right = self.draw_mark(canvas, place, idle) - self.scale(10);
                    let mut drawn = place;
                    write(
                        canvas,
                        &row.path,
                        &mut drawn,
                        DT_PATH_ELLIPSIS | DT_CALCRECT,
                    );
                    let width = drawn.right.min(place.right) - place.left;
                    write(canvas, &row.path, &mut place, DT_PATH_ELLIPSIS);
                    self.draw_dashes(canvas, place, width, muted);
                } else {
                    SetTextColor(canvas, text);
                    write(canvas, &row.path, &mut place, DT_PATH_ELLIPSIS);
                }
            }
            if has(ODS_FOCUS) && !has(ODS_NOFOCUSRECT) {
                let _ = DrawFocusRect(canvas, &area);
            }
        }
    }

    /// 無効の印の、右端への描画。印の左端を返す。
    ///
    /// # Safety
    ///
    /// `canvas` は、呼び出しの間有効な描画先とする。
    unsafe fn draw_mark(&self, canvas: HDC, area: RECT, idle: &Idle) -> i32 {
        let (glyph, word) = match idle {
            Idle::Duplicate(_) => ("\u{E8C8}", "重複"),
            Idle::Name(_) | Idle::Path(_) => ("\u{ECE4}", "除外"),
        };
        // SAFETY: 描画先は呼び出し元が保証し、フォントは元に戻す。
        unsafe {
            write(canvas, word, &mut { area }, DT_RIGHT);
            let right = area.right - measure(canvas, word) - self.scale(4);
            let old = SelectObject(canvas, self.glyph.get().into());
            write(canvas, glyph, &mut RECT { right, ..area }, DT_RIGHT);
            let left = right - measure(canvas, glyph);
            SelectObject(canvas, old);
            left
        }
    }

    /// 文字の縦の中央を通る破線の描画。
    ///
    /// # Safety
    ///
    /// `canvas` は、呼び出しの間有効な描画先とする。
    unsafe fn draw_dashes(&self, canvas: HDC, area: RECT, width: i32, color: COLORREF) {
        let (dash, gap, thickness) = (self.scale(4), self.scale(3), self.scale(1).max(1));
        let top = (area.top + area.bottom - thickness) / 2;
        let end = area.left + width;
        for left in (area.left..end).step_by((dash + gap) as usize) {
            let dash = RECT {
                left,
                top,
                right: (left + dash).min(end),
                bottom: top + thickness,
            };
            // SAFETY: 描画先は呼び出し元が保証する。
            unsafe { fill(canvas, &dash, color) };
        }
    }

    /// 拡大率に合わせた長さ。
    fn scale(&self, length: i32) -> i32 {
        length * self.dpi.get() as i32 / 96
    }
}

impl Drop for Roots {
    fn drop(&mut self) {
        // SAFETY: 自分で作ったフォントを、ここで 1 回だけ破棄する。
        let _ = unsafe { DeleteObject(self.glyph.get().into()) };
    }
}

/// 無効な理由の文。
fn reason(idle: &Idle) -> String {
    match idle {
        Idle::Duplicate(root) => format!("「{root}」に含まれるため、この指定は使いません。"),
        Idle::Name(name) => {
            format!("除外するフォルダー名「{name}」に当たるため、検索しません。")
        }
        Idle::Path(path) => format!("除外するパス「{path}」に含まれるため、検索しません。"),
    }
}

/// 範囲の塗りつぶし。
///
/// # Safety
///
/// `canvas` は、呼び出しの間有効な描画先とする。
unsafe fn fill(canvas: HDC, area: &RECT, color: COLORREF) {
    // SAFETY: 描画先は呼び出し元が保証し、作ったブラシはここで破棄する。
    unsafe {
        let brush = CreateSolidBrush(color);
        FillRect(canvas, area, brush);
        let _ = DeleteObject(brush.into());
    }
}

/// 縦の中央にそろえた、1 行の文字の描画。
///
/// # Safety
///
/// `canvas` は、呼び出しの間有効な描画先とする。
unsafe fn write(canvas: HDC, text: &str, area: &mut RECT, format: DRAW_TEXT_FORMAT) {
    let mut text: Vec<u16> = text.encode_utf16().collect();
    let format = format | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX;
    // SAFETY: 描画先は呼び出し元が保証し、文字列は呼び出しの間有効である。
    unsafe { DrawTextW(canvas, &mut text, area, format) };
}

/// 今のフォントで描いた文字の幅。
///
/// # Safety
///
/// `canvas` は、呼び出しの間有効な描画先とする。
unsafe fn measure(canvas: HDC, text: &str) -> i32 {
    let text: Vec<u16> = text.encode_utf16().collect();
    let mut size = SIZE::default();
    // SAFETY: 描画先は呼び出し元が保証し、受け取り先は呼び出しの間有効である。
    let _ = unsafe { GetTextExtentPoint32W(canvas, &text, &mut size) };
    size.cx
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn set_11_the_reason_names_the_cause() {
        let of = |idle: Idle| reason(&idle);
        let duplicate = of(Idle::Duplicate("D:\\".into()));
        assert_eq!(duplicate, "「D:\\」に含まれるため、この指定は使いません。");
        assert!(of(Idle::Name("node_modules".into())).contains("フォルダー名「node_modules」"));
        assert!(of(Idle::Path("C:\\Windows".into())).contains("パス「C:\\Windows」"));
    }
}

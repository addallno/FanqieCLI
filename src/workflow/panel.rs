//! 134e：两栏面板共享渲染层——从 reader normal mode 剥离（m265 拍板：
//! 「通过从reader normal mode ui当中剥离的方式来获得更好的显示效果和更高的质量以及更快的速度」）。
//! 统一工艺：焦点二态框（焦点=粗体边+反选标题 / 非焦点=灰边灰题）、
//! 两栏几何（util::nav_width 宽高比缩放）、目录行三态（选中反选/阅读位青/普通 content 或 DIM）。
//! reader draw_toc/draw_content 与 navui/search/shelf 右栏均走本层，视觉字节级一致。

use crate::theme::ThemeColors;
use crate::util;
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders};

/// 焦点二态：(边框样式, 标题样式)。焦点=粗体主题边+反选标题；非焦点=DIM（m2816 色阶）。
pub fn panel_styles(focused: bool, th: &ThemeColors) -> (Style, Style) {
    if focused {
        (
            util::fg_t(th.border).add_modifier(Modifier::BOLD),
            util::rev(th.title),
        )
    } else {
        (util::fg(util::DIM), util::fg(util::DIM))
    }
}

/// 面板框：全边框 + ` 标题 `（空格包裹，reader 同款）。
pub fn panel_block<'a>(title: &str, focused: bool, th: &ThemeColors) -> Block<'a> {
    let (border, title_style) = panel_styles(focused, th);
    Block::default()
        .borders(Borders::ALL)
        .border_style(border)
        .title(Span::styled(format!(" {title} "), title_style))
}

/// 进程内一次读 `ui.nav_width`（0=宽高比自动）——reader 与 navui 共用。
pub fn nav_override() -> u16 {
    static OV: std::sync::OnceLock<u16> = std::sync::OnceLock::new();
    *OV.get_or_init(|| crate::Config::load().ui_nav_width)
}

/// 进程内一次读 `ui.img_height`（0=用 imgtool::IMG_MAX_H 默认 10）——35c 图片高度档位。
pub fn img_height_override() -> u16 {
    static OV: std::sync::OnceLock<u16> = std::sync::OnceLock::new();
    *OV.get_or_init(|| crate::Config::load().ui_img_height)
}

/// 进程内一次读 `ui.para_gap`（1=现行为）——34a 段距档位。
pub fn para_gap_override() -> usize {
    static OV: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
    *OV.get_or_init(|| crate::Config::load().ui_para_gap.max(1))
}

/// 两栏几何（134d）：左=目录栏（util::nav_width 宽高比缩放），右=其余。
pub fn split_h(area: Rect) -> (Rect, Rect) {
    let main = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([
            Constraint::Length(util::nav_width(area.width, area.height, nav_override())),
            Constraint::Min(0),
        ])
        .split(area);
    (main[0], main[1])
}

/// 目录行状态（reader ▶/▸ 语义）：Current=阅读位、Selected=选择位、Normal=其余。
#[derive(PartialEq, Clone, Copy)]
pub enum RowState {
    Current,
    Selected,
    Normal,
}

/// 目录行三态（reader draw_toc 同款）：
/// - Selected → 反选（theme.selected）
/// - Current → 青（theme.title，▶ 标记由调用方拼）
/// - Normal → base_normal（reader=焦点 content/非焦点 DIM；navui=Dir toc/Leaf content）
pub fn toc_line(
    title: &str,
    state: RowState,
    base_normal: Style,
    th: &ThemeColors,
) -> Line<'static> {
    let style = match state {
        RowState::Selected => util::rev(th.selected),
        RowState::Current => util::fg_t(th.title),
        RowState::Normal => base_normal,
    };
    let _ = th;
    Line::from(Span::styled(title.to_string(), style))
}

/// 134f：label 内嵌 SGR（如 search 的 `{DIM}作者{RST}` 字面转义）→ 分段 Span。
/// ratatui 文本不含控制字符——内嵌 ESC 会破坏 cell 输出（实测终端见裸 `[2m`）。
/// 支持：0=回 base、1=BOLD、2=DIM、22=去粗/淡；其余参数忽略（色由 base 决定）。
/// ? 全屏帮助页（TODO91 m0130 拍板：大框整屏分部分叙述）——read 与 navui
/// 共用骨架（m1514：不重复实现）：BOLD 边框 + rev `--Help--` 标题 +
/// gutter 缩进 + 超屏滚动。
pub fn help_page(
    f: &mut ratatui::Frame,
    lines: Vec<Line<'static>>,
    th: &ThemeColors,
    gutter: u16,
    scroll: u16,
) {
    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(util::fg_t(th.border).add_modifier(Modifier::BOLD))
        .title(Span::styled(" --Help-- ", util::rev(th.title)));
    let inner = block.inner(f.area());
    let body = Rect {
        x: inner.x.saturating_add(gutter),
        y: inner.y.saturating_add(1),
        width: inner.width.saturating_sub(gutter * 2),
        height: inner.height.saturating_sub(2).max(1),
    };
    let max = lines.len().saturating_sub(body.height as usize) as u16;
    let off = scroll.min(max);
    f.render_widget(
        ratatui::widgets::Paragraph::new(lines).scroll((off, 0)),
        body,
    );
    f.render_widget(block, f.area());
}

/// 帮助页正文行（content 色）。
pub fn help_text(s: &str, th: &ThemeColors) -> Line<'static> {
    Line::from(Span::styled(s.to_string(), util::fg_t(th.content)))
}

/// 帮助页段头行（title 色）。
pub fn help_head(s: &str, th: &ThemeColors) -> Line<'static> {
    Line::from(Span::styled(s.to_string(), util::fg_t(th.title)))
}

pub fn spans_with_sgr(text: &str, base: Style) -> Vec<Span<'static>> {
    let mut out: Vec<Span> = Vec::new();
    let mut style = base;
    let mut plain = String::new();
    let ch: Vec<char> = text.chars().collect();
    let mut i = 0;
    while i < ch.len() {
        if ch[i] == '\x1b' && i + 1 < ch.len() && ch[i + 1] == '[' {
            let mut j = i + 2;
            while j < ch.len() && !ch[j].is_ascii_alphabetic() {
                j += 1;
            }
            if j < ch.len() && ch[j] == 'm' {
                if !plain.is_empty() {
                    out.push(Span::styled(std::mem::take(&mut plain), style));
                }
                let params: String = ch[i + 2..j].iter().collect();
                for p in params.split(';') {
                    match p {
                        "" | "0" => style = base,
                        "1" => style = style.add_modifier(Modifier::BOLD),
                        "2" => style = style.add_modifier(Modifier::DIM),
                        "22" => style = style.remove_modifier(Modifier::BOLD | Modifier::DIM),
                        _ => {}
                    }
                }
                i = j + 1;
                continue;
            }
        }
        plain.push(ch[i]);
        i += 1;
    }
    if !plain.is_empty() {
        out.push(Span::styled(plain, style));
    }
    if out.is_empty() {
        out.push(Span::styled(String::new(), base));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn th() -> ThemeColors {
        crate::theme::preset_colors("default")
    }

    #[test]
    fn panel_styles_focus_duality() {
        let t = th();
        let (bf, tf) = panel_styles(true, &t);
        let (bn, tn) = panel_styles(false, &t);
        // 焦点：BOLD 边 + rev 标题（bg 反转）；非焦点：DarkGray 边（fg(DIM)=色而非 modifier）+ DIM 题
        use ratatui::style::Color as TC;
        assert!(bf.add_modifier.contains(Modifier::BOLD));
        assert!(tf.bg.is_some(), "焦点标题=rev bg 反转");
        assert_eq!(bn.fg, Some(TC::DarkGray), "非焦点边=灰前景");
        assert_eq!(tn.fg, Some(TC::DarkGray), "非焦点题=灰前景");
    }

    #[test]
    fn toc_line_three_states() {
        let t = th();
        let sel = toc_line(" x", RowState::Selected, util::fg_t(t.content), &t);
        let cur = toc_line(" x", RowState::Current, util::fg_t(t.content), &t);
        let nor_f = toc_line(" x", RowState::Normal, util::fg_t(t.content), &t);
        let nor_n = toc_line(" x", RowState::Normal, util::fg(util::DIM), &t);
        assert!(sel.spans[0].style.bg.is_some(), "选中=rev bg 反转");
        assert_eq!(cur.spans[0].style.fg, util::fg_t(t.title).fg);
        assert_eq!(nor_f.spans[0].style.fg, util::fg_t(t.content).fg);
        assert_eq!(
            nor_n.spans[0].style.fg,
            Some(ratatui::style::Color::DarkGray)
        );
    }

    #[test]
    fn spans_with_sgr_splits_dim_segments() {
        // 134f：内嵌 \x1b[2m/\x1b[0m → 三段（plain/DIM/plain），不残留字面 ESC
        let base = util::fg_t(ratatui::style::Color::White);
        let spans = spans_with_sgr("  书名  \x1b[2m作者\x1b[0m", base);
        assert_eq!(spans.len(), 2, "尾部 reset 后无文本不产生空段");
        assert_eq!(spans[0].content, "  书名  ");
        assert!(spans[1].style.add_modifier.contains(Modifier::DIM));
        assert_eq!(spans[1].content, "作者");
        // 纯文本 → 单段
        let plain = spans_with_sgr("无转义", base);
        assert_eq!(plain.len(), 1);
    }

    #[test]
    fn split_h_left_is_nav_width() {
        let area = Rect::new(0, 0, 80, 24);
        let (l, r) = split_h(area);
        assert_eq!(
            l.width,
            crate::util::nav_width(80, 24, 0),
            "左栏=宽高比分档"
        );
        assert_eq!(l.width + r.width, 80);
    }
}

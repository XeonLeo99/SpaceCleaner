//! Lightweight Apple-style Markdown block, table, chart & inline renderer using GPUI.
//! Supports:
//! - Headings (`#`..`####`), bullet & numbered lists, blockquotes (`>`), horizontal rules
//! - GFM Markdown pipe tables (`| h1 | h2 |` + `| --- | --- |` + rows)
//! - Native visual horizontal bar charts for Mermaid `pie`, Mermaid `xychart-beta`,
//!   and Unicode block-bar charts (`████░░`)
//! - Monospace (`Consolas`) fenced code blocks (preserving ASCII trees & aligned columns)
//! - Inline `**bold**` and `` `code` ``
//! - Stripping trailing machine-only `suggestions` JSON fences

use crate::theme::AppleTheme;
use gpui::{AnyElement, FontWeight, HighlightStyle, Hsla, StyledText, div, prelude::*, px, rgb};
use std::ops::Range;

const CHART_PALETTE: &[u32] = &[
    0x0a84ff, // Apple Blue
    0x30b0c7, // Apple Teal
    0x5e5ce6, // Apple Indigo
    0x34c759, // Apple Green
    0xff9f0a, // Apple Orange
    0xff375f, // Apple Pink
    0xbf5af2, // Apple Purple
    0x64d2ff, // Sky Cyan
];

#[derive(Clone, Debug, PartialEq)]
struct ChartBar {
    label: String,
    value_label: String,
    ratio: f32,
}

#[derive(Clone, Debug, PartialEq)]
struct ParsedChart {
    title: Option<String>,
    bars: Vec<ChartBar>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct ParsedTable {
    headers: Vec<String>,
    rows: Vec<Vec<String>>,
}

pub fn render_markdown(raw: &str, theme: AppleTheme, content_width: f32) -> AnyElement {
    let cleaned = strip_trailing_suggestions_json(raw);
    let mut blocks: Vec<AnyElement> = Vec::new();
    let lines: Vec<&str> = cleaned.lines().collect();
    let mut i = 0usize;
    let bar_max_w = (content_width - 42.0).max(80.0);

    while i < lines.len() {
        let line = lines[i];
        let trimmed = line.trim();

        if trimmed.is_empty() {
            i += 1;
            continue;
        }

        // Fenced code block (```lang ... ```)
        if let Some(fence_rest) = trimmed.strip_prefix("```") {
            let lang = fence_rest.trim().to_lowercase();
            let mut code_lines = Vec::new();
            i += 1;
            while i < lines.len() && !lines[i].trim().starts_with("```") {
                code_lines.push(lines[i]);
                i += 1;
            }
            if i < lines.len() {
                i += 1;
            }
            let code_text = code_lines.join("\n");
            if !code_text.trim().is_empty() {
                if let Some(chart) = parse_fenced_chart(&lang, &code_lines) {
                    blocks.push(render_chart_card(&chart, theme, bar_max_w));
                } else {
                    blocks.push(render_code_block(&lang, &code_text, theme));
                }
            }
            continue;
        }

        // GFM Markdown pipe table
        if let Some((table, next_idx)) = try_parse_table(&lines, i) {
            blocks.push(render_table_card(&table, theme, content_width));
            i = next_idx;
            continue;
        }

        // Standalone Unicode block-bar chart (2+ consecutive lines containing █/▓/▆/■)
        if let Some((chart, next_idx)) = try_parse_standalone_bar_chart(&lines, i) {
            blocks.push(render_chart_card(&chart, theme, bar_max_w));
            i = next_idx;
            continue;
        }

        // Horizontal rule
        if trimmed == "---" || trimmed == "***" || trimmed == "___" {
            blocks.push(
                div()
                    .w_full()
                    .h(px(1.0))
                    .my(px(4.0))
                    .bg(theme.border_strong)
                    .into_any_element(),
            );
            i += 1;
            continue;
        }

        // Headings (# .. ####)
        if let Some((level, title)) = parse_heading(trimmed) {
            let el = match level {
                1 => div()
                    .pt(px(4.0))
                    .text_sm()
                    .font_weight(FontWeight::BOLD)
                    .text_color(theme.text)
                    .child(render_inline(title, theme)),
                2 => div()
                    .pt(px(3.0))
                    .text_sm()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.text)
                    .child(render_inline(title, theme)),
                _ => div()
                    .pt(px(2.0))
                    .text_xs()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.accent)
                    .child(render_inline(title, theme)),
            };
            blocks.push(el.into_any_element());
            i += 1;
            continue;
        }

        // Blockquote (> ...)
        if let Some(quote) = trimmed.strip_prefix('>') {
            blocks.push(
                div()
                    .w_full()
                    .pl(px(8.0))
                    .py(px(4.0))
                    .pr(px(6.0))
                    .rounded(px(6.0))
                    .bg(theme.card_muted)
                    .border_l_2()
                    .border_color(theme.accent)
                    .text_xs()
                    .text_color(theme.text_secondary)
                    .child(render_inline(quote.trim(), theme))
                    .into_any_element(),
            );
            i += 1;
            continue;
        }

        // Unordered list (- / * / •)
        if let Some(item) = trimmed
            .strip_prefix("- ")
            .or_else(|| trimmed.strip_prefix("* "))
            .or_else(|| trimmed.strip_prefix("• "))
        {
            blocks.push(
                div()
                    .w_full()
                    .flex()
                    .items_start()
                    .gap(px(6.0))
                    .pl(px(4.0))
                    .child(div().text_xs().text_color(theme.accent).child("•"))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_xs()
                            .text_color(theme.text_secondary)
                            .child(render_inline(item.trim(), theme)),
                    )
                    .into_any_element(),
            );
            i += 1;
            continue;
        }

        // Ordered list (1. / 2. / ...)
        if let Some((num, rest)) = parse_ordered_item(trimmed) {
            blocks.push(
                div()
                    .w_full()
                    .flex()
                    .items_start()
                    .gap(px(6.0))
                    .pl(px(2.0))
                    .child(
                        div()
                            .text_xs()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.accent)
                            .child(format!("{num}.")),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_xs()
                            .text_color(theme.text_secondary)
                            .child(render_inline(rest, theme)),
                    )
                    .into_any_element(),
            );
            i += 1;
            continue;
        }

        // Normal paragraph (merge contiguous plain lines)
        let mut para = String::from(trimmed);
        i += 1;
        while i < lines.len() {
            let next = lines[i].trim();
            if next.is_empty()
                || next.starts_with('#')
                || next.starts_with("```")
                || next.starts_with('>')
                || next.starts_with("- ")
                || next.starts_with("* ")
                || next.starts_with("• ")
                || next == "---"
                || next == "***"
                || next == "___"
                || parse_ordered_item(next).is_some()
                || is_table_start(&lines, i)
                || is_unicode_bar_line(next)
            {
                break;
            }
            para.push('\n');
            para.push_str(next);
            i += 1;
        }
        blocks.push(
            div()
                .w_full()
                .text_xs()
                .text_color(theme.text_secondary)
                .child(render_inline(&para, theme))
                .into_any_element(),
        );
    }

    div()
        .w_full()
        .flex()
        .flex_col()
        .gap(px(6.0))
        .children(blocks)
        .into_any_element()
}

fn render_code_block(lang: &str, code_text: &str, theme: AppleTheme) -> AnyElement {
    let mut card = div()
        .w_full()
        .p(px(8.0))
        .rounded(px(8.0))
        .bg(theme.card_muted)
        .border_1()
        .border_color(theme.border)
        .flex()
        .flex_col()
        .gap(px(4.0));

    if !lang.is_empty() {
        card = card.child(
            div()
                .text_xs()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme.text_tertiary)
                .child(lang.to_uppercase()),
        );
    }

    card.child(
        div()
            .w_full()
            .font_family("Consolas")
            .text_xs()
            .text_color(theme.text)
            .child(code_text.to_string()),
    )
    .into_any_element()
}

fn render_table_card(table: &ParsedTable, theme: AppleTheme, width: f32) -> AnyElement {
    let col_count = table.headers.len().max(1);
    if width / (col_count as f32) < 96. {
        return div()
            .w_full()
            .min_w_0()
            .flex()
            .flex_col()
            .gap(px(5.))
            .children(table.rows.iter().map(|row| {
                div()
                    .w_full()
                    .min_w_0()
                    .p(px(7.))
                    .bg(theme.card_muted)
                    .rounded(px(7.))
                    .flex()
                    .flex_col()
                    .gap(px(3.))
                    .children(table.headers.iter().zip(row).map(|(h, value)| {
                        div()
                            .text_xs()
                            .text_color(theme.text_secondary)
                            .child(render_inline(
                                &format!("**{}**：{}", clean_cell_text(h), clean_cell_text(value)),
                                theme,
                            ))
                    }))
            }))
            .into_any_element();
    }
    let header_row = div()
        .w_full()
        .bg(theme.card_muted)
        .border_b_1()
        .border_color(theme.border_strong)
        .flex()
        .items_stretch()
        .children(table.headers.iter().enumerate().map(|(c, h)| {
            let mut cell = div()
                .flex_1()
                .min_w_0()
                .px(px(6.0))
                .py(px(5.0))
                .text_xs()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme.text);
            if c > 0 {
                cell = cell.border_l_1().border_color(theme.border);
            }
            cell.child(render_inline(&clean_cell_text(h), theme))
        }));

    let body_rows = table.rows.iter().enumerate().map(|(r, row)| {
        let bg = if r % 2 == 1 {
            theme.window_bg
        } else {
            theme.card_bg
        };
        div()
            .w_full()
            .bg(bg)
            .border_t_1()
            .border_color(theme.border)
            .flex()
            .items_stretch()
            .children((0..col_count).map(|c| {
                let text = row.get(c).map(|s| s.as_str()).unwrap_or("");
                let mut cell = div()
                    .flex_1()
                    .min_w_0()
                    .px(px(6.0))
                    .py(px(4.0))
                    .text_xs()
                    .text_color(theme.text_secondary);
                if c > 0 {
                    cell = cell.border_l_1().border_color(theme.border);
                }
                cell.child(render_inline(&clean_cell_text(text), theme))
            }))
    });

    div()
        .w_full()
        .rounded(px(8.0))
        .bg(theme.card_bg)
        .border_1()
        .border_color(theme.border_strong)
        .overflow_hidden()
        .flex()
        .flex_col()
        .child(header_row)
        .children(body_rows)
        .into_any_element()
}

fn render_chart_card(chart: &ParsedChart, theme: AppleTheme, bar_max_w: f32) -> AnyElement {
    let mut card = div()
        .w_full()
        .p(px(9.0))
        .rounded(px(9.0))
        .bg(theme.card_muted)
        .border_1()
        .border_color(theme.border_strong)
        .flex()
        .flex_col()
        .gap(px(6.0));

    if let Some(title) = &chart.title {
        card = card.child(
            div()
                .text_xs()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme.text)
                .child(title.clone()),
        );
    }

    for (idx, bar) in chart.bars.iter().enumerate() {
        let color = rgb(CHART_PALETTE[idx % CHART_PALETTE.len()]);
        let fill_w = (bar_max_w * bar.ratio.clamp(0.02, 1.0)).max(4.0);
        card = card.child(
            div()
                .w_full()
                .flex()
                .flex_col()
                .gap(px(3.0))
                .child(
                    div()
                        .w_full()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(6.0))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_xs()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(theme.text)
                                .child(bar.label.clone()),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(theme.text_secondary)
                                .child(bar.value_label.clone()),
                        ),
                )
                .child(
                    div()
                        .w_full()
                        .h(px(6.0))
                        .rounded(px(999.0))
                        .bg(theme.card_bg)
                        .child(div().h_full().w(px(fill_w)).rounded(px(999.0)).bg(color)),
                ),
        );
    }

    card.into_any_element()
}

fn clean_cell_text(s: &str) -> String {
    s.replace("<br/>", "\n")
        .replace("<br />", "\n")
        .replace("<br>", "\n")
        .trim()
        .to_string()
}

fn is_table_start(lines: &[&str], idx: usize) -> bool {
    if idx + 1 >= lines.len() {
        return false;
    }
    let header = lines[idx].trim();
    let sep = lines[idx + 1].trim();
    header.contains('|') && is_table_separator(sep)
}

fn is_table_separator(line: &str) -> bool {
    if !line.contains('-') || !line.contains('|') {
        return false;
    }
    let cells = split_table_row(line);
    if cells.is_empty() {
        return false;
    }
    cells.iter().all(|c| {
        let t = c.trim();
        !t.is_empty() && t.chars().all(|ch| ch == '-' || ch == ':' || ch == ' ') && t.contains('-')
    })
}

fn split_table_row(line: &str) -> Vec<String> {
    let mut s = line.trim();
    if let Some(stripped) = s.strip_prefix('|') {
        s = stripped;
    }
    if let Some(stripped) = s.strip_suffix('|') {
        if !stripped.ends_with('\\') {
            s = stripped;
        }
    }
    let mut cells = Vec::new();
    let mut cur = String::new();
    let mut chars = s.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\\' && chars.peek() == Some(&'|') {
            cur.push('|');
            chars.next();
        } else if ch == '|' {
            cells.push(cur.trim().to_string());
            cur.clear();
        } else {
            cur.push(ch);
        }
    }
    cells.push(cur.trim().to_string());
    cells
}

fn try_parse_table(lines: &[&str], start: usize) -> Option<(ParsedTable, usize)> {
    if !is_table_start(lines, start) {
        return None;
    }
    let headers = split_table_row(lines[start]);
    if headers.is_empty() {
        return None;
    }
    let mut rows = Vec::new();
    let mut i = start + 2;
    while i < lines.len() {
        let trimmed = lines[i].trim();
        if trimmed.is_empty() || !trimmed.contains('|') || trimmed.starts_with("```") {
            break;
        }
        rows.push(split_table_row(trimmed));
        i += 1;
    }
    Some((ParsedTable { headers, rows }, i))
}

fn parse_fenced_chart(lang: &str, code_lines: &[&str]) -> Option<ParsedChart> {
    if lang == "mermaid"
        || code_lines
            .first()
            .map(|l| l.trim().starts_with("pie"))
            .unwrap_or(false)
    {
        if let Some(pie) = parse_mermaid_pie(code_lines) {
            return Some(pie);
        }
        if let Some(xy) = parse_mermaid_xychart(code_lines) {
            return Some(xy);
        }
    }
    if lang.is_empty() || lang == "text" || lang == "ascii" || lang == "chart" || lang == "bar" {
        if let Some(bar_chart) = parse_unicode_bar_lines(code_lines) {
            return Some(bar_chart);
        }
    }
    None
}

fn parse_mermaid_pie(lines: &[&str]) -> Option<ParsedChart> {
    let mut saw_pie = false;
    let mut title: Option<String> = None;
    let mut raw_entries: Vec<(String, f64)> = Vec::new();

    for line in lines {
        let t = line.trim();
        if t.is_empty() || t.starts_with("%%") {
            continue;
        }
        if !saw_pie {
            if t.starts_with("pie") {
                saw_pie = true;
                if let Some(idx) = t.find("title ") {
                    let ti = t[idx + 6..].trim();
                    if !ti.is_empty() {
                        title = Some(ti.to_string());
                    }
                }
                continue;
            } else {
                return None;
            }
        }
        if let Some(rest) = t.strip_prefix("title ") {
            let ti = rest.trim();
            if !ti.is_empty() {
                title = Some(ti.to_string());
            }
            continue;
        }
        if let Some((lhs, rhs)) = t.rsplit_once(':') {
            let label = lhs.trim().trim_matches('"').trim_matches('\'').trim();
            let val_str = rhs
                .trim()
                .trim_end_matches('%')
                .split_whitespace()
                .next()
                .unwrap_or("");
            if !label.is_empty() {
                if let Ok(v) = val_str.parse::<f64>() {
                    if v >= 0.0 {
                        raw_entries.push((label.to_string(), v));
                    }
                }
            }
        }
    }

    if raw_entries.is_empty() {
        return None;
    }
    let sum: f64 = raw_entries.iter().map(|(_, v)| *v).sum();
    let max_v: f64 = raw_entries
        .iter()
        .map(|(_, v)| *v)
        .fold(0.0_f64, f64::max)
        .max(1e-6);

    let bars = raw_entries
        .into_iter()
        .map(|(label, v)| {
            let pct = if sum > 0.0 { (v / sum) * 100.0 } else { 0.0 };
            let value_label = if (v - v.round()).abs() < 1e-6 {
                format!("{:.0} ({pct:.1}%)", v)
            } else {
                format!("{:.1} ({pct:.1}%)", v)
            };
            ChartBar {
                label,
                value_label,
                ratio: (v / max_v) as f32,
            }
        })
        .collect();

    Some(ParsedChart { title, bars })
}

fn parse_mermaid_xychart(lines: &[&str]) -> Option<ParsedChart> {
    let mut saw_xy = false;
    let mut title: Option<String> = None;
    let mut labels: Vec<String> = Vec::new();
    let mut values: Vec<f64> = Vec::new();

    for line in lines {
        let t = line.trim();
        if t.is_empty() || t.starts_with("%%") {
            continue;
        }
        if !saw_xy {
            if t.starts_with("xychart") {
                saw_xy = true;
                continue;
            } else {
                return None;
            }
        }
        if let Some(rest) = t.strip_prefix("title ") {
            title = Some(rest.trim().trim_matches('"').to_string());
        } else if t.starts_with("x-axis") {
            if let (Some(l), Some(r)) = (t.find('['), t.rfind(']')) {
                if r > l {
                    labels = t[l + 1..r]
                        .split(',')
                        .map(|s| s.trim().trim_matches('"').trim_matches('\'').to_string())
                        .filter(|s| !s.is_empty())
                        .collect();
                }
            }
        } else if t.starts_with("bar") || t.starts_with("line") {
            if let (Some(l), Some(r)) = (t.find('['), t.rfind(']')) {
                if r > l {
                    values = t[l + 1..r]
                        .split(',')
                        .filter_map(|s| s.trim().parse::<f64>().ok())
                        .collect();
                }
            }
        }
    }

    if labels.is_empty() || values.is_empty() {
        return None;
    }
    let n = labels.len().min(values.len());
    let max_v = values[..n]
        .iter()
        .copied()
        .fold(0.0_f64, f64::max)
        .max(1e-6);
    let bars = (0..n)
        .map(|i| {
            let v = values[i];
            let value_label = if (v - v.round()).abs() < 1e-6 {
                format!("{:.0}", v)
            } else {
                format!("{:.1}", v)
            };
            ChartBar {
                label: labels[i].clone(),
                value_label,
                ratio: (v.max(0.0) / max_v) as f32,
            }
        })
        .collect();
    Some(ParsedChart { title, bars })
}

fn is_bar_glyph(ch: char) -> bool {
    matches!(
        ch,
        '█' | '▓' | '▒' | '░' | '▆' | '▇' | '▅' | '▄' | '▃' | '▂' | '▁' | '■' | '□'
    )
}

fn is_filled_bar_glyph(ch: char) -> bool {
    matches!(ch, '█' | '▓' | '▆' | '▇' | '▅' | '▄' | '■')
}

fn is_unicode_bar_line(line: &str) -> bool {
    let filled = line.chars().filter(|&c| is_filled_bar_glyph(c)).count();
    filled >= 2
}

fn try_parse_standalone_bar_chart(lines: &[&str], start: usize) -> Option<(ParsedChart, usize)> {
    if !is_unicode_bar_line(lines[start].trim()) {
        return None;
    }
    let mut end = start;
    while end < lines.len() && is_unicode_bar_line(lines[end].trim()) {
        end += 1;
    }
    if end - start < 2 {
        return None;
    }
    let chart = parse_unicode_bar_lines(&lines[start..end])?;
    Some((chart, end))
}

fn parse_unicode_bar_lines(lines: &[&str]) -> Option<ParsedChart> {
    let mut raw: Vec<(String, String, usize, usize)> = Vec::new();
    let mut title: Option<String> = None;

    for (idx, line) in lines.iter().enumerate() {
        let t = line.trim();
        if t.is_empty() {
            continue;
        }
        let Some(first_bar) = t.find(is_bar_glyph) else {
            if idx == 0 && raw.is_empty() && t.len() <= 64 {
                title = Some(t.to_string());
                continue;
            } else {
                return None;
            }
        };
        let mut last_bar_end = first_bar;
        let mut filled = 0usize;
        let mut total_glyphs = 0usize;
        for (off, ch) in t[first_bar..].char_indices() {
            if is_bar_glyph(ch) {
                last_bar_end = first_bar + off + ch.len_utf8();
                total_glyphs += 1;
                if is_filled_bar_glyph(ch) {
                    filled += 1;
                }
            } else if ch != ' ' {
                break;
            }
        }
        if filled == 0 {
            return None;
        }
        let label = t[..first_bar]
            .trim()
            .trim_end_matches('|')
            .trim_end_matches(':')
            .trim()
            .to_string();
        let value_tail = t[last_bar_end..]
            .trim()
            .trim_start_matches('|')
            .trim()
            .to_string();
        if label.is_empty() && value_tail.is_empty() {
            return None;
        }
        raw.push((
            if label.is_empty() {
                format!("项目 {}", raw.len() + 1)
            } else {
                label
            },
            value_tail,
            filled,
            total_glyphs,
        ));
    }

    if raw.len() < 2 {
        return None;
    }

    let max_filled = raw.iter().map(|r| r.2).max().unwrap_or(1).max(1);
    let has_track = raw.iter().any(|r| r.3 > r.2);
    let bars = raw
        .into_iter()
        .map(|(label, tail, filled, total)| {
            let ratio = if let Some(pct) = extract_percent(&tail) {
                (pct / 100.0).clamp(0.02, 1.0)
            } else if has_track && total > 0 {
                (filled as f32 / total as f32).clamp(0.02, 1.0)
            } else {
                (filled as f32 / max_filled as f32).clamp(0.02, 1.0)
            };
            ChartBar {
                label,
                value_label: tail,
                ratio,
            }
        })
        .collect();

    Some(ParsedChart { title, bars })
}

fn extract_percent(text: &str) -> Option<f32> {
    let idx = text.find('%')?;
    let prefix = text[..idx].trim_end();
    let num_start = prefix
        .rfind(|c: char| !c.is_ascii_digit() && c != '.')
        .map(|i| i + 1)
        .unwrap_or(0);
    prefix[num_start..].parse::<f32>().ok()
}

fn parse_heading(trimmed: &str) -> Option<(usize, &str)> {
    let hashes = trimmed.bytes().take_while(|&b| b == b'#').count();
    if (1..=4).contains(&hashes) {
        let rest = trimmed[hashes..].trim_start();
        if !rest.is_empty() {
            return Some((hashes, rest));
        }
    }
    None
}

fn parse_ordered_item(trimmed: &str) -> Option<(&str, &str)> {
    let digits = trimmed.bytes().take_while(|b| b.is_ascii_digit()).count();
    if digits == 0 || digits > 3 {
        return None;
    }
    let after = &trimmed[digits..];
    let rest = after.strip_prefix(". ")?;
    Some((&trimmed[..digits], rest.trim()))
}

fn strip_trailing_suggestions_json(raw: &str) -> String {
    if let Some(idx) = raw.rfind("```json") {
        let tail = &raw[idx..];
        if tail.contains("\"suggestions\"") {
            let before = raw[..idx].trim_end();
            return before.to_owned();
        }
    }
    raw.to_string()
}

/// Parses inline `**bold**` and `` `code` `` into a single GPUI `StyledText` with byte highlights,
/// preserving natural CJK and English line wrapping.
fn render_inline(text: &str, theme: AppleTheme) -> StyledText {
    let mut plain = String::with_capacity(text.len());
    let mut highlights: Vec<(Range<usize>, HighlightStyle)> = Vec::new();
    let bytes = text.as_bytes();
    let mut i = 0usize;

    let bold_style = HighlightStyle {
        color: Some(Hsla::from(theme.text)),
        font_weight: Some(FontWeight::SEMIBOLD),
        ..Default::default()
    };
    let code_style = HighlightStyle {
        color: Some(Hsla::from(theme.accent)),
        background_color: Some(Hsla::from(theme.card_muted)),
        ..Default::default()
    };

    while i < bytes.len() {
        // **bold**
        if bytes[i] == b'*' && i + 1 < bytes.len() && bytes[i + 1] == b'*' {
            if let Some(end_rel) = text[i + 2..].find("**") {
                let inner = &text[i + 2..i + 2 + end_rel];
                if !inner.is_empty() {
                    let start = plain.len();
                    plain.push_str(inner);
                    let end = plain.len();
                    highlights.push((start..end, bold_style));
                    i += 2 + end_rel + 2;
                    continue;
                }
            }
        }

        // `inline code`
        if bytes[i] == b'`' {
            if let Some(end_rel) = text[i + 1..].find('`') {
                let inner = &text[i + 1..i + 1 + end_rel];
                if !inner.is_empty() {
                    let start = plain.len();
                    plain.push_str(inner);
                    let end = plain.len();
                    highlights.push((start..end, code_style));
                    i += 1 + end_rel + 1;
                    continue;
                }
            }
        }

        let ch = text[i..].chars().next().unwrap();
        plain.push(ch);
        i += ch.len_utf8();
    }

    if highlights.is_empty() {
        StyledText::new(plain)
    } else {
        StyledText::new(plain).with_highlights(highlights)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_gfm_table() {
        let lines = vec![
            "| 路径 | 大小 | 风险 |",
            "| :--- | ---: | :---: |",
            "| `C:\\Temp` | **12 GB** | Tier0 |",
            "| `D:\\Logs` | 4 GB | Tier1 |",
            "",
        ];
        let (tbl, next) = try_parse_table(&lines, 0).expect("should parse table");
        assert_eq!(next, 4);
        assert_eq!(tbl.headers, vec!["路径", "大小", "风险"]);
        assert_eq!(tbl.rows.len(), 2);
        assert_eq!(tbl.rows[0][1], "**12 GB**");
    }

    #[test]
    fn parses_mermaid_pie_chart() {
        let lines = vec![
            "pie title C 盘占比",
            "  \"Windows\" : 40",
            "  \"Users\" : 60",
        ];
        let chart = parse_fenced_chart("mermaid", &lines).expect("should parse pie");
        assert_eq!(chart.title.as_deref(), Some("C 盘占比"));
        assert_eq!(chart.bars.len(), 2);
        assert_eq!(chart.bars[0].label, "Windows");
        assert!(chart.bars[1].ratio > 0.99);
    }

    #[test]
    fn parses_unicode_bar_chart() {
        let lines = vec![
            "空间分布",
            "Users     ████████░░  40 GB (80%)",
            "Temp      ██░░░░░░░░  10 GB (20%)",
        ];
        let chart = parse_fenced_chart("text", &lines).expect("should parse bars");
        assert_eq!(chart.title.as_deref(), Some("空间分布"));
        assert_eq!(chart.bars.len(), 2);
        assert!((chart.bars[0].ratio - 0.8).abs() < 0.01);
        assert!((chart.bars[1].ratio - 0.2).abs() < 0.01);
    }
}

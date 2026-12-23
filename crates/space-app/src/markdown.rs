//! Lightweight Apple-style Markdown block & inline renderer using GPUI's native `StyledText`.
//! Supports headings (`#`..`####`), bullet & numbered lists, blockquotes (`>`), horizontal rules,
//! fenced code blocks, inline `**bold**` and `` `code` ``, and strips trailing machine-only
//! `suggestions` JSON fences so the user sees clean human-readable prose.

use crate::theme::AppleTheme;
use gpui::{AnyElement, FontWeight, HighlightStyle, Hsla, StyledText, div, prelude::*, px};
use std::ops::Range;

pub fn render_markdown(raw: &str, theme: AppleTheme) -> AnyElement {
    let cleaned = strip_trailing_suggestions_json(raw);
    let mut blocks: Vec<AnyElement> = Vec::new();
    let lines: Vec<&str> = cleaned.lines().collect();
    let mut i = 0usize;

    while i < lines.len() {
        let line = lines[i];
        let trimmed = line.trim();

        if trimmed.is_empty() {
            i += 1;
            continue;
        }

        // Fenced code block
        if trimmed.starts_with("```") {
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
                blocks.push(
                    div()
                        .w_full()
                        .p(px(8.0))
                        .rounded(px(8.0))
                        .bg(theme.card_muted)
                        .border_1()
                        .border_color(theme.border)
                        .text_xs()
                        .text_color(theme.text)
                        .child(code_text)
                        .into_any_element(),
                );
            }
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
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.accent)
                            .child("•"),
                    )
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
                || next == "---"
                || parse_ordered_item(next).is_some()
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
            if !before.is_empty() {
                return format!(
                    "{before}\n\n> 结构化清理建议已自动导入「安全清理」标签页（红线路径已强制拦截）。"
                );
            }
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

use super::*;
use gpui::{
    Bounds, ElementInputHandler, EntityInputHandler, Pixels, Point, UTF16Selection, point, px, size,
};
use std::ops::Range;

#[derive(Default)]
pub(crate) struct EditState {
    anchor: usize,
    caret: usize,
    marked: Option<Range<usize>>,
}

fn from_utf16(s: &str, n: usize) -> usize {
    let mut units = 0;
    for (i, c) in s.char_indices() {
        units += c.len_utf16();
        if units > n {
            return i;
        }
    }
    s.len()
}

fn utf8_range(s: &str, r: Range<usize>) -> Range<usize> {
    from_utf16(s, r.start)..from_utf16(s, r.end)
}
fn utf16_range(s: &str, r: Range<usize>) -> Range<usize> {
    s[..r.start].encode_utf16().count()..s[..r.end].encode_utf16().count()
}

impl SpaceCleanerApp {
    pub(crate) fn focus_field(
        &mut self,
        field: ActiveField,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.hovered_node = None;
        self.active_field = field;
        self.edit = Default::default();
        let end = self.buffer(field).len();
        self.edit.anchor = end;
        self.edit.caret = end;
        window.focus(&self.focus_handle, cx);
        cx.notify();
    }

    fn active_field_mut(&mut self) -> Option<&mut String> {
        match self.active_field {
            ActiveField::None => None,
            ActiveField::Filter => Some(&mut self.filter_input),
            ActiveField::BaseUrl => Some(&mut self.base_url_draft),
            ActiveField::ApiKey => Some(&mut self.api_key_draft),
            ActiveField::Model => Some(&mut self.model_draft),
            ActiveField::Budget => Some(&mut self.budget_draft),
            ActiveField::ModelSearch => Some(&mut self.model_search),
            ActiveField::Question => Some(&mut self.assistant.question),
            ActiveField::Goal => Some(&mut self.insights.goal),
            ActiveField::PlanRequest => Some(&mut self.insights.request),
            ActiveField::InputPrice => Some(&mut self.prices[0]),
            ActiveField::OutputPrice => Some(&mut self.prices[1]),
            ActiveField::CachePrice => Some(&mut self.prices[2]),
            ActiveField::SystemPrompt => Some(&mut self.prompt_draft.system_custom),
            ActiveField::AuditPrompt => Some(&mut self.prompt_draft.audit_prompt),
            ActiveField::ExtraContext => Some(&mut self.prompt_draft.extra_context),
        }
    }
    fn buffer(&self, f: ActiveField) -> &str {
        match f {
            ActiveField::None => "",
            ActiveField::Filter => &self.filter_input,
            ActiveField::BaseUrl => &self.base_url_draft,
            ActiveField::ApiKey => &self.api_key_draft,
            ActiveField::Model => &self.model_draft,
            ActiveField::Budget => &self.budget_draft,
            ActiveField::ModelSearch => &self.model_search,
            ActiveField::Question => &self.assistant.question,
            ActiveField::Goal => &self.insights.goal,
            ActiveField::PlanRequest => &self.insights.request,
            ActiveField::InputPrice => &self.prices[0],
            ActiveField::OutputPrice => &self.prices[1],
            ActiveField::CachePrice => &self.prices[2],
            ActiveField::SystemPrompt => &self.prompt_draft.system_custom,
            ActiveField::AuditPrompt => &self.prompt_draft.audit_prompt,
            ActiveField::ExtraContext => &self.prompt_draft.extra_context,
        }
    }
    fn selection(&self) -> Range<usize> {
        let s = self.buffer(self.active_field);
        let a = s.floor_char_boundary(self.edit.anchor.min(s.len()));
        let b = s.floor_char_boundary(self.edit.caret.min(s.len()));
        a.min(b)..a.max(b)
    }
    pub(crate) fn field(
        &self,
        f: ActiveField,
        hint: &'static str,
        t: AppleTheme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let active = self.active_field == f;
        let raw = self.buffer(f);
        let masked = f == ActiveField::ApiKey;
        let shown = if raw.is_empty() {
            hint.to_owned()
        } else if masked {
            "•".repeat(raw.chars().count())
        } else {
            raw.to_owned()
        };
        let color = if raw.is_empty() {
            t.text_tertiary
        } else {
            t.text
        };
        let offset = |i: usize| {
            let i = raw.floor_char_boundary(i.min(raw.len()));
            if masked {
                raw[..i].chars().count() * '•'.len_utf8()
            } else {
                i
            }
        };
        let selection = self.selection();
        let (a, b, caret) = (
            offset(selection.start),
            offset(selection.end),
            offset(self.edit.caret),
        );
        let entity = cx.entity();
        let handle = self.focus_handle.clone();
        let layout = Rc::new(RefCell::new(None::<(gpui::ShapedLine, Pixels)>));
        let painted = layout.clone();
        div()
            .id(gpui::SharedString::from(format!("field-{f:?}")))
            .h(px(30.))
            .min_w_0()
            .flex_1()
            .px(px(9.))
            .py(px(5.))
            .overflow_hidden()
            .bg(if active { t.card_bg } else { t.card_muted })
            .rounded(if f == ActiveField::Filter {
                px(999.)
            } else {
                px(8.)
            })
            .border_1()
            .border_color(if active { t.accent } else { t.border })
            .hover(move |s| s.border_color(if active { t.accent } else { t.border_strong }))
            .cursor_text()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |app, ev: &MouseDownEvent, w, cx| {
                    let anchor = app.edit.anchor;
                    app.focus_field(f, w, cx);
                    let text = app.buffer(f);
                    if let Some((line, x)) = layout.borrow().as_ref() {
                        let i = line.closest_index_for_x(ev.position.x - *x);
                        let i = if masked {
                            text.char_indices()
                                .nth(i / '•'.len_utf8())
                                .map(|(n, _)| n)
                                .unwrap_or(text.len())
                        } else {
                            i.min(text.len())
                        };
                        app.edit.caret = i;
                        app.edit.anchor = if active && ev.modifiers.shift {
                            anchor
                        } else {
                            i
                        };
                    }
                }),
            )
            .child(
                gpui::canvas(
                    |_, _, _| (),
                    move |bounds, _, window, cx| {
                        let run = gpui::TextRun {
                            len: shown.len(),
                            font: gpui::font("Microsoft YaHei UI"),
                            color: color.into(),
                            background_color: None,
                            underline: None,
                            strikethrough: None,
                        };
                        let line =
                            window
                                .text_system()
                                .shape_line(shown.into(), px(12.), &[run], None);
                        let mut origin = bounds.origin;
                        if active {
                            let cursor = line.x_for_index(caret);
                            origin.x -= (cursor - bounds.size.width + px(3.)).max(px(0.));
                            let start = line.x_for_index(a);
                            let end = line.x_for_index(b);
                            let rect = Bounds::new(
                                point(origin.x + start, origin.y),
                                size((end - start).max(px(1.)), px(17.)),
                            );
                            window.paint_quad(gpui::fill(
                                rect,
                                if a == b { t.accent } else { t.accent_soft },
                            ));
                            let pos = Bounds::new(
                                point(origin.x + cursor, origin.y),
                                size(px(1.), px(18.)),
                            );
                            window.handle_input(&handle, ElementInputHandler::new(pos, entity), cx);
                        }
                        let _ =
                            line.paint(origin, px(18.), gpui::TextAlign::Left, None, window, cx);
                        painted.replace(Some((line, origin.x)));
                    },
                )
                .size_full(),
            )
    }

    /// Multi-line soft-wrapping editor for longer prompt & rule text inputs.
    pub(crate) fn prompt_field(
        &self,
        f: ActiveField,
        hint: &'static str,
        height: f32,
        t: AppleTheme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let active = self.active_field == f;
        let raw = self.buffer(f);
        let shown = if raw.is_empty() {
            hint.to_owned()
        } else {
            raw.to_owned()
        };
        let color = if raw.is_empty() {
            t.text_tertiary
        } else {
            t.text
        };
        let selection = self.selection();
        let (a, b, caret) = (
            selection.start.min(raw.len()),
            selection.end.min(raw.len()),
            self.edit.caret.min(raw.len()),
        );
        let entity = cx.entity();
        let handle = self.focus_handle.clone();
        let layout = Rc::new(RefCell::new(None::<(gpui::WrappedLine, Point<Pixels>)>));
        let painted = layout.clone();
        div()
            .id(gpui::SharedString::from(format!("prompt-field-{f:?}")))
            .h(px(height))
            .w_full()
            .min_w_0()
            .px(px(10.))
            .py(px(7.))
            .overflow_hidden()
            .bg(if active { t.card_bg } else { t.card_muted })
            .rounded(px(9.))
            .border_1()
            .border_color(if active { t.accent } else { t.border })
            .cursor_text()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |app, ev: &MouseDownEvent, w, cx| {
                    cx.stop_propagation();
                    let anchor = app.edit.anchor;
                    app.focus_field(f, w, cx);
                    let text = app.buffer(f);
                    if let Some((line, origin)) = layout.borrow().as_ref() {
                        let i = line
                            .closest_index_for_position(ev.position - *origin, px(18.))
                            .unwrap_or_else(|i| i)
                            .min(text.len());
                        let i = text.floor_char_boundary(i);
                        app.edit.caret = i;
                        app.edit.anchor = if active && ev.modifiers.shift {
                            anchor
                        } else {
                            i
                        };
                    }
                }),
            )
            .child(
                gpui::canvas(
                    |_, _, _| (),
                    move |bounds, _, window, cx| {
                        let wrap = (bounds.size.width - px(2.)).max(px(60.));
                        let run = gpui::TextRun {
                            len: shown.len(),
                            font: gpui::font("Microsoft YaHei UI"),
                            color: color.into(),
                            background_color: None,
                            underline: None,
                            strikethrough: None,
                        };
                        let Some(line) = window
                            .text_system()
                            .shape_text(shown.into(), px(12.), &[run], Some(wrap), None)
                            .ok()
                            .and_then(|v| v.into_iter().next())
                        else {
                            return;
                        };
                        let mut origin = bounds.origin;
                        let line_h = px(18.);
                        if active {
                            let cpos = line.position_for_index(caret, line_h).unwrap_or_default();
                            let bottom_overflow =
                                (cpos.y + line_h - bounds.size.height).max(px(0.));
                            origin.y -= bottom_overflow;
                            if a < b {
                                let mut starts = Vec::with_capacity(line.wrap_boundaries.len() + 1);
                                starts.push(0usize);
                                for wb in &line.wrap_boundaries {
                                    let ix = line.unwrapped_layout.runs[wb.run_ix].glyphs
                                        [wb.glyph_ix]
                                        .index;
                                    starts.push(ix);
                                }
                                for (row_idx, &rs) in starts.iter().enumerate() {
                                    let re = starts.get(row_idx + 1).copied().unwrap_or(line.len());
                                    let sa = a.max(rs);
                                    let sb = b.min(re);
                                    if sa < sb {
                                        let x0 = line.unwrapped_layout.x_for_index(sa)
                                            - line.unwrapped_layout.x_for_index(rs);
                                        let x1 = line.unwrapped_layout.x_for_index(sb)
                                            - line.unwrapped_layout.x_for_index(rs);
                                        let rect = Bounds::new(
                                            point(
                                                origin.x + x0,
                                                origin.y + px(row_idx as f32 * 18.),
                                            ),
                                            size((x1 - x0).max(px(2.)), px(17.)),
                                        );
                                        window.paint_quad(gpui::fill(rect, t.accent_soft));
                                    }
                                }
                            } else {
                                let rect = Bounds::new(
                                    point(origin.x + cpos.x, origin.y + cpos.y),
                                    size(px(1.5), px(17.)),
                                );
                                window.paint_quad(gpui::fill(rect, t.accent));
                            }
                            let pos = Bounds::new(
                                point(origin.x + cpos.x, origin.y + cpos.y),
                                size(px(1.), px(18.)),
                            );
                            window.handle_input(&handle, ElementInputHandler::new(pos, entity), cx);
                        }
                        let _ = line.paint(origin, line_h, gpui::TextAlign::Left, None, window, cx);
                        painted.replace(Some((line, origin)));
                    },
                )
                .size_full(),
            )
    }
    pub(super) fn handle_key_down(
        &mut self,
        ev: &KeyDownEvent,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let key = ev.keystroke.key.as_str();
        let m = ev.keystroke.modifiers;
        if self.close_pending {
            if key == "escape" {
                self.close_pending = false;
                cx.notify();
            }
            return;
        }
        if self.confirmation.is_some()
            || self.show_quota
            || self.show_drives
            || self.context_menu.is_some()
        {
            if key == "escape" {
                self.confirmation = None;
                self.show_quota = false;
                self.show_drives = false;
                self.close_context_menu();
                cx.notify();
            }
            return;
        }
        if key == "escape" {
            if self.active_field != ActiveField::None {
                self.active_field = ActiveField::None;
            } else if self.show_model_picker {
                self.show_model_picker = false;
            } else if self.show_settings {
                self.close_settings();
            } else if self.show_filters {
                self.show_filters = false;
            } else if self.assistant.history_open {
                self.assistant.history_open = false;
            } else if self.insights.dialogue.open {
                self.insights.dialogue.open = false;
            } else if !self.explorer.multi.is_empty() {
                self.explorer.multi.clear();
            } else {
                self.show_result = false;
            }
            cx.notify();
            return;
        }
        if m.control && key == "f" && !self.show_settings && self.tree.is_some() {
            if !matches!(self.tab, MainTab::Treemap | MainTab::Ranking) {
                self.tab = MainTab::Treemap;
            }
            self.focus_field(ActiveField::Filter, w, cx);
            self.edit.anchor = 0;
            return;
        }
        if self.active_field == ActiveField::None {
            if self.show_settings {
                return;
            }
            match key {
                "a" if m.control
                    && self.tab == MainTab::Treemap
                    && self.explorer.mode != explorer::Mode::Map =>
                {
                    self.explorer.multi = self
                        .explorer
                        .rows
                        .iter()
                        .take(self.explorer.limit)
                        .copied()
                        .collect();
                }
                "c" if m.control => {
                    if let Some(tree) = &self.tree {
                        let paths = if self.explorer.multi.is_empty() {
                            self.selected_node.into_iter().collect::<Vec<_>>()
                        } else {
                            self.explorer.multi.iter().copied().collect()
                        };
                        let text = paths
                            .iter()
                            .map(|&id| tree.path_of(id).display().to_string())
                            .collect::<Vec<_>>()
                            .join("\r\n");
                        if !text.is_empty() {
                            cx.write_to_clipboard(ClipboardItem::new_string(text));
                            self.set_notice("已复制路径");
                        }
                    }
                }
                "enter" if m.alt => {
                    if let Some(id) = self.selected_node {
                        self.ctx_show_properties(id);
                    }
                }
                "backspace" => self.open_parent(),
                "up" if m.alt => self.open_parent(),
                "left" if m.alt => self.navigate_back(),
                "right" if m.alt => self.navigate_forward(),
                "f5" if self.tab == MainTab::Cleanup
                    && self.cleanup_page == CleanupPage::Recycle =>
                {
                    self.reload_recycle_bin()
                }
                "f5" => self.rescan(),
                _ => return,
            }
            cx.notify();
            return;
        }
        if self.edit.marked.is_some() {
            return;
        }
        let text = self.buffer(self.active_field);
        let sel = self.selection();
        let pos = text.floor_char_boundary(self.edit.caret.min(text.len()));
        let prev = text[..pos].char_indices().next_back().map_or(0, |(i, _)| i);
        let next = text[pos..]
            .chars()
            .next()
            .map_or(pos, |c| pos + c.len_utf8());
        match key {
            "enter" => {
                if self.active_field == ActiveField::Filter {
                    self.apply_filter(None);
                } else if self.active_field == ActiveField::Question {
                    self.ask(false);
                } else if matches!(
                    self.active_field,
                    ActiveField::Goal | ActiveField::PlanRequest
                ) {
                    self.plan();
                }
                self.active_field = ActiveField::None;
            }
            "a" if m.control => {
                self.edit.caret = text.len();
                self.edit.anchor = 0;
            }
            "c" | "x" if m.control => {
                if self.active_field != ActiveField::ApiKey && !sel.is_empty() {
                    cx.write_to_clipboard(ClipboardItem::new_string(text[sel].into()));
                    if key == "x" {
                        self.replace_text_in_range(None, "", w, cx);
                    }
                }
            }
            "v" if m.control => {
                if let Some(item) = cx.read_from_clipboard() {
                    self.paste(item, w, cx);
                }
            }
            "left" | "right" | "home" | "end" => {
                self.edit.caret = match key {
                    "home" => 0,
                    "end" => text.len(),
                    "left" if !m.shift && !sel.is_empty() => sel.start,
                    "right" if !m.shift && !sel.is_empty() => sel.end,
                    "left" => prev,
                    _ => next,
                };
                if !m.shift {
                    self.edit.anchor = self.edit.caret;
                }
            }
            "backspace" | "delete" => {
                if sel.is_empty() {
                    self.edit.anchor = if key == "delete" { next } else { prev };
                }
                self.replace_text_in_range(None, "", w, cx);
            }
            _ => return,
        }
        w.notify_text_selection_changed(&self.focus_handle);
        cx.stop_propagation();
        cx.notify();
    }
}

impl EntityInputHandler for SpaceCleanerApp {
    fn text_for_range(
        &mut self,
        r: Range<usize>,
        actual: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        let s = self.buffer(self.active_field);
        let r = utf8_range(s, r);
        *actual = Some(utf16_range(s, r.clone()));
        Some(s[r].to_owned())
    }
    fn selected_text_range(
        &mut self,
        _: bool,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        Some(UTF16Selection {
            range: utf16_range(self.buffer(self.active_field), self.selection()),
            reversed: self.edit.caret < self.edit.anchor,
        })
    }
    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        self.edit
            .marked
            .clone()
            .map(|r| utf16_range(self.buffer(self.active_field), r))
    }
    fn unmark_text(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.edit.marked = None;
        w.notify_text_input_changed(&self.focus_handle);
        cx.notify();
    }
    fn replace_text_in_range(
        &mut self,
        r: Option<Range<usize>>,
        text: &str,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let r = r
            .map(|r| utf8_range(self.buffer(self.active_field), r))
            .or(self.edit.marked.take())
            .unwrap_or_else(|| self.selection());
        if matches!(
            self.active_field,
            ActiveField::BaseUrl | ActiveField::ApiKey
        ) {
            self.reset_catalog();
        }
        let value = text.replace(['\n', '\r'], "");
        let end = r.start + value.len();
        if let Some(buf) = self.active_field_mut() {
            buf.replace_range(r, &value);
            self.edit.caret = end;
            self.edit.anchor = end;
            if matches!(
                self.active_field,
                ActiveField::Goal | ActiveField::PlanRequest
            ) {
                self.insights.plan = None;
            } else if self.active_field == ActiveField::Model {
                self.load_rates();
            } else if self.active_field == ActiveField::BaseUrl {
                self.load_billing();
            }
        }
        w.notify_text_input_changed(&self.focus_handle);
        cx.notify();
    }
    fn replace_and_mark_text_in_range(
        &mut self,
        r: Option<Range<usize>>,
        text: &str,
        selected: Option<Range<usize>>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let value = text.replace(['\n', '\r'], "");
        self.replace_text_in_range(r, &value, w, cx);
        if !value.is_empty() && self.active_field != ActiveField::None {
            let start = self.edit.caret - value.len();
            self.edit.marked = Some(start..self.edit.caret);
            if let Some(r) = selected {
                let sel = utf8_range(&value, r);
                self.edit.anchor = start + sel.start;
                self.edit.caret = start + sel.end;
            }
        }
    }
    fn bounds_for_range(
        &mut self,
        _: Range<usize>,
        b: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        Some(b)
    }
    fn character_index_for_point(
        &mut self,
        _: Point<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        None
    }
}

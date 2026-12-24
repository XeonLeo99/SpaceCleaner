use super::*;
use std::collections::BTreeMap;

const GB: u64 = 1 << 30;
const DEFAULT_ALERT: u64 = 10 * GB;

fn threshold(alerts: &BTreeMap<String, u64>, letter: char) -> u64 {
    alerts
        .get(&letter.to_ascii_uppercase().to_string())
        .copied()
        .unwrap_or(DEFAULT_ALERT)
}

fn alert_label(limit: u64, avail: u64) -> String {
    if limit == 0 {
        return "空间预警已关".into();
    }
    let size = if limit.is_multiple_of(GB) {
        format!("{} GB", limit / GB)
    } else {
        format_bytes(limit)
    };
    if avail < limit {
        format!("⚠ 低于 {size}")
    } else {
        format!("预警 < {size}")
    }
}

pub(super) fn signed_bytes(delta: i128) -> String {
    let sign = match delta.cmp(&0) {
        std::cmp::Ordering::Less => "−",
        std::cmp::Ordering::Greater => "+",
        std::cmp::Ordering::Equal => "",
    };
    let magnitude = delta.unsigned_abs();
    match u64::try_from(magnitude) {
        Ok(bytes) => format!("{sign}{}", format_bytes(bytes)),
        Err(_) => format!("{sign}{:.2} EB", magnitude as f64 / (1_u64 << 60) as f64),
    }
}

pub(super) fn net_label(net: Option<i128>) -> String {
    match net {
        Some(n) if n < 0 => format!("可用空间 {}", signed_bytes(n)),
        Some(n) => format!("实测净释放 {}", signed_bytes(n)),
        None => "未测得空间变化".into(),
    }
}

impl SpaceCleanerApp {
    pub(super) fn space_low(&self, letter: char, avail: u64) -> bool {
        avail < threshold(&self.persisted.prefs.drive_alerts, letter)
    }

    pub(crate) fn alert_view(
        &self,
        letter: char,
        avail: u64,
        t: AppleTheme,
        cx: &mut Context<Self>,
    ) -> Div {
        self.alert_control(letter, avail, false, t, cx)
    }

    pub(super) fn alert_control(
        &self,
        letter: char,
        avail: u64,
        sidebar: bool,
        t: AppleTheme,
        cx: &mut Context<Self>,
    ) -> Div {
        let letter = letter.to_ascii_uppercase();
        let key = (letter, sidebar);
        let open = self.impact.editing_alert == Some(key);
        let limit = threshold(&self.persisted.prefs.drive_alerts, letter);
        let id = format!("alert-{letter}-{sidebar}");
        let toggle = ghost(
            id.clone(),
            format!(
                "{} {}",
                alert_label(limit, avail),
                if open { "▴" } else { "▾" }
            ),
            t,
            cx,
            move |a, _| a.impact.editing_alert = (!open).then_some(key),
        )
        .px(px(4.))
        .py(px(1.))
        .text_color(t.text_tertiary)
        .when(avail < limit, |el| {
            el.px(px(6.))
                .py(px(2.))
                .bg(t.danger_soft)
                .text_color(t.danger)
                .font_weight(gpui::FontWeight::SEMIBOLD)
        })
        .tooltip(tooltip(format!("设置 {letter}: 可用空间预警"), t));
        let mut panel = column().gap(px(4.)).child(toggle);
        if !open {
            return panel;
        }
        let mut choices = row().gap(px(3.));
        for gb in [5, 10, 20, 50, 100, 0] {
            let bytes = gb * GB;
            let title = if gb == 0 {
                "关闭".into()
            } else {
                format!("{gb} GB")
            };
            choices = choices.child(
                btn(format!("{id}-{gb}"), title, t, cx, move |a, _| {
                    a.set_drive_alert(letter, bytes);
                    a.impact.editing_alert = None;
                })
                .px(px(4.))
                .py(px(2.))
                .when(limit == bytes, |el| primary(el, t)),
            );
        }
        for (label, bytes) in [
            ("−1 GB", limit.saturating_sub(GB)),
            ("+1 GB", limit.saturating_add(GB)),
        ] {
            choices = choices.child(
                btn(format!("{id}-{label}"), label, t, cx, move |a, _| {
                    a.set_drive_alert(letter, bytes)
                })
                .px(px(4.))
                .py(px(2.))
                .text_color(t.accent),
            );
        }
        panel = panel.child(note(format!("{letter}: 可用空间低于以下值时提醒"), t));
        panel.child(choices)
    }

    fn set_drive_alert(&mut self, letter: char, bytes: u64) {
        self.persisted
            .prefs
            .drive_alerts
            .insert(letter.to_ascii_uppercase().to_string(), bytes);
        self.save_preferences();
    }

    pub(crate) fn impact_summary(&self, t: AppleTheme) -> Div {
        let data = &self.impact;
        let mut summary = card(t);
        if data.unreadable {
            summary =
                summary.child(note("累计记录读取失败，仅显示可用记录。", t).text_color(t.warning));
        } else if data.unsaved {
            summary = summary.child(note("清理汇总尚未保存。", t).text_color(t.warning));
        }
        let Some(last) = &data.last else {
            return summary.child(note("清理完成后，这里会显示实测净释放和后续空间变化。", t));
        };
        let total = match data.net() {
            Some(n) if n.unsigned_abs() < 1 << 20 => "累计可用空间变化不足 1 MB".into(),
            Some(n) => format!("累计可用空间变化 {}", signed_bytes(n)),
            None => "暂无实测数据".into(),
        };
        let since = data
            .since_last(&self.drives)
            .map(signed_bytes)
            .unwrap_or_else(|| "暂无可比数据".into());
        let last_action = self
            .cleanup_history
            .first()
            .filter(|r| r.time == last.time)
            .and_then(Self::recycled_bytes)
            .map(|bytes| format!("移入回收站约 {}", format_bytes(bytes)))
            .unwrap_or_else(|| net_label(last.net));
        summary
            .child(row().justify_between().child(heading(total, t)).child(note(
                format!("共 {} 次 · {} 次有实测", data.batches, data.measured),
                t,
            )))
            .child(note(
                format!(
                    "上次清理 · {} · 成功 {}/{} 项 · {}",
                    super::inspector::age(last.time),
                    last.ok,
                    last.items,
                    last_action
                ),
                t,
            ))
            .child(note(
                format!("上次清理后，涉及磁盘可用空间变化：{since}"),
                t,
            ))
    }

    pub(super) fn drive_impact(&self, t: AppleTheme) -> Div {
        let mut panel = card(t).child(heading("按盘统计", t));
        for (&letter, drive) in &self.impact.drives {
            let since = drive
                .since(letter, &self.drives)
                .map(signed_bytes)
                .unwrap_or_else(|| "暂无可比数据".into());
            panel = panel.child(
                row()
                    .justify_between()
                    .child(heading(
                        format!("{letter}:  累计 {}", signed_bytes(drive.net)),
                        t,
                    ))
                    .child(note(
                        format!(
                            "上次实测 · {} · {}  /  此后 {}",
                            super::inspector::age(drive.time),
                            signed_bytes(drive.last_delta.into()),
                            since
                        ),
                        t,
                    )),
            );
        }
        panel.child(note(
            "正值表示可用空间增加，负值表示减少。实测含备份占用，也受同期其他写入影响。",
            t,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn per_drive_alerts_respect_disabled_default_and_strict_boundary() {
        let alerts = BTreeMap::from([("C".to_string(), 0), ("D".to_string(), 5 * GB)]);
        assert_eq!(threshold(&alerts, 'c'), 0);
        assert_eq!(threshold(&alerts, 'E'), 10 * GB);
        assert_eq!(alert_label(threshold(&alerts, 'C'), 0), "空间预警已关");
        assert!(alert_label(threshold(&alerts, 'd'), 5 * GB - 1).contains("低于 5 GB"));
        assert!(!alert_label(threshold(&alerts, 'D'), 5 * GB).contains("低于"));
    }

    #[test]
    fn a_loss_is_never_displayed_as_reclaimed_space() {
        assert_eq!(signed_bytes(0), "0 B");
        assert_eq!(signed_bytes(-1), "−1 B");
        assert_eq!(signed_bytes(-(1_i128 << 64)), "−16.00 EB");
        assert!(!net_label(Some(-1)).contains("释放"));
        assert_ne!(net_label(None), net_label(Some(0)));
    }
}

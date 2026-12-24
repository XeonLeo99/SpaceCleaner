//! Local, stateless edits to a cleanup plan. Missing fields inherit the current
//! constraints; neither an alternative nor a new goal implies a reset.

mod protection;

#[derive(Debug, Default, Clone)]
pub struct Edit {
    pub goal: Option<u64>,
    pub drive: Option<char>,
    pub strategy: Option<usize>,
    pub keep_days: Option<u32>,
    pub keep_development: Option<bool>,
    pub keep_models: Option<bool>,
    pub keep_software: Vec<String>,
    pub remove_software: Vec<String>,
    pub alternate: bool,
    pub reset: bool,
    pub warnings: Vec<String>,
}

impl Edit {
    fn changed(&self) -> bool {
        self.goal.is_some()
            || self.drive.is_some()
            || self.strategy.is_some()
            || self.keep_days.is_some()
            || self.keep_development.is_some()
            || self.keep_models.is_some()
            || !self.keep_software.is_empty()
            || !self.remove_software.is_empty()
            || self.alternate
            || self.reset
            || !self.warnings.is_empty()
    }
}

fn normalize(s: &str) -> String {
    s.chars()
        .map(|c| {
            match c {
                '！'..='～' => char::from_u32(c as u32 - 0xfee0).unwrap(),
                _ => c,
            }
            .to_ascii_lowercase()
        })
        .collect()
}

fn compact(s: &str) -> String {
    s.split_whitespace().collect()
}

fn has(s: &str, words: &[&str]) -> bool {
    words.iter().any(|w| s.contains(w))
}

fn negated(before: &str) -> bool {
    // The object can come between the negation and the verb: 别把微信删了.
    if has(before, &["别把", "不要把", "不能把", "不许把", "不可以把"]) {
        return true;
    }
    let before = [
        "生成",
        "制定",
        "给我",
        "再给",
        "切换到",
        "换成",
        "改为",
        "改成",
        "使用",
        "选择",
        "用",
        "考虑",
        "进行",
        "太",
        "再",
        "更",
        "误",
    ]
    .iter()
    .find_map(|v| before.strip_suffix(v))
    .unwrap_or(before);
    [
        "不",
        "别",
        "不要",
        "不用",
        "不想",
        "不需要",
        "不能",
        "不可以",
        "不许",
        "不准",
        "不允许",
        "请勿",
        "勿",
        "无需",
        "取消",
        "禁止",
        "不是",
    ]
    .iter()
    .any(|w| before.ends_with(w))
}

fn affirmative(s: &str, words: &[&str]) -> bool {
    words
        .iter()
        .any(|w| s.match_indices(w).any(|(i, _)| !negated(&s[..i])))
}

fn prohibited(s: &str, words: &[&str]) -> bool {
    words
        .iter()
        .any(|w| s.match_indices(w).any(|(i, _)| negated(&s[..i])))
}

const CHANGE: &[&str] = &[
    "改成",
    "改为",
    "改到",
    "换成",
    "换到",
    "换为",
    "调到",
    "调整为",
    "调整到",
    "设为",
    "提高到",
    "降到",
    "目标",
];
const RELEASE: &[&str] = &[
    "腾出",
    "腾点",
    "腾一",
    "腾空间",
    "腾些",
    "腾个",
    "释放",
    "空出",
    "省出",
    "腾挪",
];

fn informational(s: &str) -> bool {
    has(
        s,
        &[
            "为什么",
            "为何",
            "解释",
            "说明一下",
            "分析",
            "介绍",
            "什么是",
            "是什么",
            "什么意思",
            "怎么回事",
            "有什么",
            "有哪些",
            "多少",
            "多大",
            "几个",
            "哪些",
            "哪里",
            "谁占",
            "哪个",
            "增长",
            "增量",
            "怎么来的",
            "怎么计算",
            "什么风险",
            "列出",
            "查看",
            "能不能删",
            "能清理吗",
            "能不能清理",
            "可以清理吗",
            "会不会",
            "会影响",
            "安全吗",
            "区别",
            "原因",
            "是否",
            "够吗",
            "够不够",
        ],
    ) || s.ends_with(['吗', '么', '?'])
        && !has(
            s,
            &[
                "帮我",
                "给我",
                "改成",
                "换个",
                "怎么清理",
                "如何清理",
                "如何腾",
                "怎么腾",
            ],
        )
        || has(
            s,
            &[
                "已释放",
                "已腾出",
                "释放了",
                "腾出了",
                "释放过",
                "已清理",
                "清理了",
            ],
        )
}

fn execution(s: &str) -> bool {
    affirmative(
        s,
        &[
            "删",
            "移除",
            "清空",
            "卸载",
            "执行",
            "直接清理",
            "立即清理",
            "马上清理",
            "一键清理",
            "开始清理",
        ],
    )
}

fn planning(s: &str) -> bool {
    affirmative(s, RELEASE)
        || affirmative(
            s,
            &[
                "清理方案",
                "清理计划",
                "清理规划",
                "清理建议",
                "规划清理",
                "制定方案",
                "清理策略",
                "如何清理",
                "怎么腾",
                "如何腾",
                "怎么清",
                "清理目标",
            ],
        )
        || (has(s, &["清理", "空间", "磁盘"]) && affirmative(s, &["规划"]))
}

fn drive(s: &str) -> Option<char> {
    s.char_indices().find_map(|(i, c)| {
        if !c.is_ascii_alphabetic()
            || s[..i].ends_with(|c: char| c.is_ascii_alphanumeric())
            || negated(&s[..i])
        {
            return None;
        }
        s[i + 1..]
            .starts_with(['盘', ':'])
            .then(|| c.to_ascii_uppercase())
    })
}

pub fn requested_drive(text: &str) -> Option<char> {
    drive(&compact(&normalize(text)))
}

/// A remote question can refine the action allowlist without itself being a
/// planning command (e.g. “哪些缓存能清？不要动 Docker”).
pub fn protections(text: &str, software: &[String]) -> Edit {
    let mut edit = Edit::default();
    for part in normalize(text).split([',', ';', '。', '!', '?', '\n', '但', '而', '并']) {
        protection::apply(part, &compact(part), software, &mut edit);
    }
    edit
}

fn strategy(s: &str) -> Option<usize> {
    if has(s, &["深度学习", "深度诊断", "深度分析"]) {
        return None;
    }
    if affirmative(
        s,
        &[
            "低风险",
            "保守",
            "安全优先",
            "只考虑安全",
            "只清理安全",
            "稳妥",
            "谨慎",
            "安全点",
            "安全一点",
            "不要中高风险",
            "不要高风险",
            "不要太激进",
        ],
    ) {
        Some(0)
    } else if affirmative(s, &["均衡", "平衡", "适中"]) {
        Some(1)
    } else if affirmative(s, &["深度", "激进", "彻底"]) {
        Some(2)
    } else {
        None
    }
}

// Same binary units and rounding as the manual plan form. In particular, a
// malformed number must never turn into zero (the planner's unlimited goal).
fn capacity(s: &str, edit: &mut Edit) -> bool {
    let mut requested = false;
    for (i, c) in s.char_indices() {
        let before = &s[..i];
        if !(c.is_ascii_digit() || c == '.')
            || before.ends_with(|c: char| c.is_ascii_alphanumeric() || c == '.')
        {
            continue;
        }
        let tail = &s[i..];
        let unit = tail.trim_start_matches(|c: char| c.is_ascii_digit() || c == '.');
        let number = &tail[..tail.len() - unit.len()];
        let power = match unit.as_bytes().first() {
            Some(b'k') => 10,
            Some(b'm') => 20,
            Some(b'g') => 30,
            Some(b't') => 40,
            _ => continue,
        };
        let rest = &unit[1..];
        let after = rest
            .strip_prefix("ib")
            .or_else(|| rest.strip_prefix('b'))
            .unwrap_or(rest);
        let release = planning(before)
            || affirmative(before, &["清理", "清出"])
            || before
                .strip_suffix('腾')
                .is_some_and(|prefix| !negated(prefix));
        let statistic = has(
            before,
            &[
                "占用", "占了", "已用", "用了", "只剩", "还剩", "剩余", "可用",
            ],
        );
        let bare =
            before.is_empty() && (after.is_empty() || after.starts_with("就够") || after == "吧");
        if after.starts_with(|c: char| c.is_ascii_alphanumeric())
            || negated(before)
            || (statistic && !release && !affirmative(before, CHANGE))
            || has(
                after,
                &["的文件", "以上的", "以下的", "占用", "可用", "剩余"],
            )
            || !(bare
                || release
                || affirmative(before, CHANGE)
                || affirmative(before, &["至少", "大约", "大概", "想要", "需要", "只要"]))
        {
            continue;
        }
        requested |= release;
        let bytes = number.parse::<f64>().unwrap_or_default() * (1_u64 << power) as f64;
        if before.ends_with('-') || !(bytes > 0. && bytes < u64::MAX as f64) {
            edit.warnings
                .push("目标容量无效，请指定正数，例如 5 GB".into());
        } else {
            edit.goal = Some(bytes.ceil() as u64);
        }
    }
    requested
}

/// Recognize a new plan or (only when `active`) a short follow-up. `software`
/// supplies the exact names used by the planner for equality comparisons.
pub fn parse(text: &str, active: bool, software: &[String]) -> Option<Edit> {
    let text = normalize(text);
    let mut edit = Edit::default();
    let mut requested = false;
    let mut disk = None;
    let mut had_question = false;
    let disk_context = has(&text, &["盘", "空间", "清理"]);
    for part in text.split([',', ';', '。', '!', '\n', '但', '而', '并']) {
        let s = compact(part);
        if s.is_empty() || prohibited(&s, &["清理方案", "清理计划", "清理规划", "清理建议"])
        {
            continue;
        }
        if informational(&s) {
            had_question = true;
            continue;
        }
        if execution(&s) {
            return None;
        }
        let plan = planning(&s)
            || (disk_context
                && affirmative(
                    &s,
                    &[
                        "给个方案",
                        "给我方案",
                        "给我个方案",
                        "给我一个方案",
                        "出个方案",
                        "帮我规划",
                    ],
                ));
        requested |= plan;
        let protected = protection::apply(part, &s, software, &mut edit);
        let release = capacity(&s, &mut edit);
        requested |= release;
        if (!protected || plan || release || affirmative(&s, CHANGE))
            && let Some(d) = drive(&s)
        {
            disk = Some(d);
            if affirmative(&s, CHANGE)
                || s.chars().count() == 2
                || has(&s, &["只看", "只考虑", "只清理", "只要"])
            {
                edit.drive = disk;
            }
        }
        if !has(&s, &["占用", "占了", "用了", "剩余", "多吗", "解释"]) || plan {
            edit.strategy = strategy(&s).or(edit.strategy);
        }
        edit.alternate |= affirmative(
            &s,
            &[
                "换个方案",
                "换一个方案",
                "换种方案",
                "换套方案",
                "换一套方案",
                "换个思路",
                "换一种方案",
                "再给一个方案",
                "再给我一个方案",
                "再来一个",
                "再来一版",
                "另一个方案",
                "备选方案",
                "其他方案",
                "别的方案",
                "重新规划",
                "重新生成",
            ],
        ) || matches!(
            s.as_str(),
            "换一个" | "换个" | "换一版" | "换一种" | "再来个方案"
        );
        edit.reset |= affirmative(
            &s,
            &[
                "重置方案",
                "重置计划",
                "重置条件",
                "重置所有条件",
                "重置清理条件",
                "重置限制",
                "重置清理",
                "恢复默认",
                "清除所有条件",
                "重新开始",
                "从头开始",
            ],
        ) || matches!(s.as_str(), "重置" | "重来" | "从头来");
    }
    if requested {
        edit.drive = disk;
    }
    (requested || (active && !had_question && edit.changed())).then_some(edit)
}

#[cfg(test)]
mod tests;

use super::{CHANGE, Edit, affirmative, compact, has, prohibited};

// Canonical spellings from knowledge/*.json. An inventory can be incomplete,
// so an explicit request like “微信别动” must work even before the next scan.
const ALIASES: &[(&str, &[&str])] = &[
    ("微信", &["微信", "wechat", "weixin"]),
    ("企业微信", &["企业微信", "企微", "wecom", "wechat work"]),
    ("QQ", &["qq", "腾讯qq"]),
    ("钉钉", &["钉钉", "dingtalk"]),
    ("飞书", &["飞书", "feishu", "lark"]),
    ("Microsoft Teams", &["teams", "microsoft teams"]),
    ("Microsoft Outlook", &["outlook", "microsoft outlook"]),
    (
        "Telegram Desktop",
        &["telegram", "telegram desktop", "电报"],
    ),
    (
        "Google Chrome",
        &["chrome", "google chrome", "谷歌浏览器", "谷歌chrome"],
    ),
    (
        "Microsoft Edge",
        &["edge", "microsoft edge", "微软浏览器", "微软edge"],
    ),
    ("Mozilla Firefox", &["firefox", "mozilla firefox", "火狐"]),
    (
        "Visual Studio Code",
        &["vscode", "vs code", "visual studio code"],
    ),
    ("Visual Studio", &["visual studio"]),
    ("Python pip", &["pip", "python pip", "python"]),
    ("Docker Desktop", &["docker", "docker desktop"]),
    ("Hugging Face", &["huggingface", "hugging face"]),
    ("Ollama", &["ollama"]),
    ("OneDrive", &["onedrive", "one drive"]),
    ("Steam", &["steam", "蒸汽平台"]),
    ("Epic Games", &["epic", "epic games"]),
    ("Minecraft", &["minecraft", "我的世界"]),
    ("Battle.net", &["战网", "battle.net"]),
    ("NVIDIA", &["英伟达", "nvidia"]),
];

fn word(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

// Prefer the longest match at each position (企业微信 vs 微信, VS vs VS Code).
// Don't infer a product from a shared vendor or a substring like Go in Google.
fn names(s: &str, software: &[String]) -> Vec<String> {
    let mut found = vec![];
    let mut end = 0;
    for (i, c) in s.char_indices() {
        if i < end || (word(c) && s[..i].ends_with(word)) {
            continue;
        }
        let supplied = software.iter().map(|n| (n.trim(), n.as_str(), &[][..]));
        let aliases = ALIASES
            .iter()
            .flat_map(|&(default, group)| group.iter().map(move |&a| (a, default, group)));
        let Some((alias, name, group)) = aliases
            .chain(supplied)
            .filter(|(a, _, _)| {
                !a.is_empty()
                    && s[i..]
                        .get(..a.len())
                        .is_some_and(|p| p.eq_ignore_ascii_case(a))
                    && !(a.ends_with(word) && s[i + a.len()..].starts_with(word))
            })
            .max_by_key(|(a, _, _)| a.len())
        else {
            continue;
        };
        let name = software
            .iter()
            .find(|n| group.iter().any(|a| n.trim().eq_ignore_ascii_case(a)))
            .map_or(name, String::as_str);
        found.push(name.to_owned());
        end = i + alias.len();
    }
    found
}

// Removing an exclusion needs an explicit opt-out. Bare software mentions,
// negated removals and requests for another plan cannot lift protections.
fn polarity(s: &str) -> Option<bool> {
    if prohibited(
        s,
        &[
            "动", "碰", "清理", "删", "清除", "清空", "影响", "改动", "移除",
        ],
    ) {
        return Some(true);
    }
    if affirmative(
        s,
        &[
            "取消保留",
            "取消保护",
            "取消排除",
            "取消跳过",
            "解除保护",
            "解除保留",
            "不再保留",
            "不用再保留",
            "不要再保留",
            "不用保留",
            "不必保留",
            "无需保留",
            "不需要保留",
            "不保留",
            "不要保留",
            "不保护",
            "不要保护",
            "无需保护",
            "不用保护",
            "不用再保护",
            "不要再保护",
            "不再保护",
            "不需要保护",
            "可以动",
            "允许清理",
        ],
    ) || (affirmative(s, &["取消", "解除"]) && (s.ends_with("保护") || s.ends_with("保留")))
    {
        Some(false)
    } else if has(
        s,
        &[
            "保留",
            "保护",
            "排除",
            "跳过",
            "避开",
            "留着",
            "除外",
            "别清",
            "不要清",
            "不能清",
            "不受影响",
            "还在用",
            "还在使用",
            "仍在用",
            "别改",
            "保持不变",
            "keep",
            "exclude",
        ],
    ) {
        Some(true)
    } else {
        None
    }
}

fn duration(s: &str) -> Option<u32> {
    for (i, c) in s.char_indices() {
        let scale = match c {
            '天' | '日' => 1,
            '周' => 7,
            '月' => 30,
            _ => continue,
        };
        let before = s[..i].trim_end_matches('个');
        let prefix = before
            .trim_end_matches(|c: char| c.is_ascii_digit() || "一二两三四五六七八九十".contains(c));
        let number = &before[prefix.len()..];
        if number.is_empty() || prefix.ends_with(['.', '-']) {
            continue;
        }
        let count: u32 = match number {
            "一" => 1,
            "二" | "两" => 2,
            "三" => 3,
            "四" => 4,
            "五" => 5,
            "六" => 6,
            "七" => 7,
            "八" => 8,
            "九" => 9,
            "十" => 10,
            _ => number.parse().ok()?,
        };
        return count.checked_mul(scale).filter(|n| *n > 0);
    }
    None
}

fn set_software(edit: &mut Edit, name: String, keep: bool) {
    let (add, remove) = if keep {
        (&mut edit.keep_software, &mut edit.remove_software)
    } else {
        (&mut edit.remove_software, &mut edit.keep_software)
    };
    remove.retain(|n| n != &name);
    if !add.contains(&name) {
        add.push(name);
    }
}

pub(super) fn apply(part: &str, s: &str, software: &[String], edit: &mut Edit) -> bool {
    let recent = duration(s).is_some()
        && (has(s, &["只清理", "只考虑"]) && has(s, &["天前", "天以前", "天之前"])
            || (s.ends_with(['天', '周', '月', '日', '内'])
                && (s.starts_with("最近")
                    || s.starts_with('近')
                    || affirmative(s, CHANGE)
                    || s.starts_with(|c: char| c.is_ascii_digit()))));
    let remove_days = affirmative(
        s,
        &[
            "取消时间限制",
            "取消天数限制",
            "不限天数",
            "不限时间",
            "取消保留天数",
        ],
    );
    if remove_days {
        edit.keep_days = Some(0);
        return true;
    }
    let Some(shared) = polarity(s).or(recent.then_some(true)) else {
        return false;
    };
    let terms: Vec<_> = part
        .split(['、', '和', '与', '及'])
        .filter(|t| !t.trim().is_empty())
        .map(|t| {
            let text = compact(t);
            let local = polarity(&text);
            (t.trim(), text, local)
        })
        .collect();
    // “保留微信、QQ 和取消保留 Chrome”: don't spread the opt-out to QQ.
    let shared = shared || terms.iter().any(|(_, _, p)| *p == Some(true));
    for (term, text, local) in terms {
        let keep = local.unwrap_or(shared);
        if !keep && text.matches("保留").count() + text.matches("保护").count() > 1 {
            edit.warnings
                .push(format!("「{term}」含多项保护变更，请用逗号分开说明"));
            continue;
        }
        let mut matched = false;
        if let Some(n) = duration(&text) {
            edit.keep_days = Some(if keep { n } else { 0 });
            matched = true;
        }
        if has(
            &text,
            &[
                "开发环境",
                "开发工具",
                "开发缓存",
                "开发相关",
                "开发依赖",
                "编程环境",
                "开发项目",
            ],
        ) {
            edit.keep_development = Some(keep);
            matched = true;
        }
        if has(&text, &["模型", "ai权重", "llm"]) {
            edit.keep_models = Some(keep);
            matched = true;
        }
        for name in names(term, software) {
            set_software(edit, name, keep);
            matched = true;
        }
        if !matched {
            edit.warnings.push(format!(
                "未能识别保护条件「{term}」，请明确软件名称或保留天数"
            ));
        }
    }
    true
}

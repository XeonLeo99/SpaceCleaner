use crate::model::DateKind;

pub struct PresetFilter {
    pub label: &'static str,
    pub query: &'static str,
}

pub const PRESET_FILTERS: &[PresetFilter] = &[
    PresetFilter {
        label: "大文件 (>500MB)",
        query: ">500mb",
    },
    PresetFilter {
        label: "近7天新增",
        query: "added<7d;>10mb",
    },
    PresetFilter {
        label: "崩溃转储",
        query: "*.dmp;*.mdmp",
    },
    PresetFilter {
        label: "缓存目录",
        query: "/cache/;/caches/;/temp/;/tmp/",
    },
    PresetFilter {
        label: "日志文件",
        query: "*.log;*.etl",
    },
    PresetFilter {
        label: "安装包",
        query: "*.exe;*.msi;*.msix;*.zip;*.iso",
    },
    PresetFilter {
        label: "影音媒体",
        query: "*.mp4;*.mkv;*.mov;*.avi;*.flac;*.wav",
    },
];

enum PatKind {
    Contains(String),
    Suffix(String),
    Prefix(String),
    Exact(String),
    Glob(Vec<char>),
}

struct Pat {
    kind: PatKind,
    is_path: bool,
}

impl Pat {
    fn parse(raw: &str) -> Self {
        let s = raw.to_lowercase().replace('\\', "/");
        let is_path = s.contains('/');
        let glob = if s.contains('*') || s.contains('?') {
            s.clone()
        } else {
            format!("*{s}*")
        };
        let lead = glob.starts_with('*');
        let trail = glob.ends_with('*') && glob.len() > 1;
        let inner = glob.trim_start_matches('*').trim_end_matches('*');
        let kind = if inner.contains('*') || inner.contains('?') {
            PatKind::Glob(glob.chars().collect())
        } else {
            let t = inner.to_string();
            match (lead, trail) {
                (true, true) => PatKind::Contains(t),
                (true, false) => PatKind::Suffix(t),
                (false, true) => PatKind::Prefix(t),
                (false, false) => PatKind::Exact(t),
            }
        };
        Self { kind, is_path }
    }

    fn matches(&self, target: &str) -> bool {
        match &self.kind {
            PatKind::Contains(t) => target.contains(t.as_str()),
            PatKind::Suffix(t) => target.ends_with(t.as_str()),
            PatKind::Prefix(t) => target.starts_with(t.as_str()),
            PatKind::Exact(t) => target == t,
            PatKind::Glob(g) => glob_match(g, target),
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct AgeCond {
    kind: DateKind,
    older: bool,
    cutoff: i64,
}

pub struct FileProbe<'a> {
    pub lname: &'a str,
    pub rel_path: Option<&'a str>,
    pub size: u64,
    pub mtime: i64,
    pub ctime: i64,
    pub atime: i64,
    pub hidden: bool,
}

impl FileProbe<'_> {
    fn date(&self, kind: DateKind) -> i64 {
        match kind {
            DateKind::Modified => self.mtime,
            DateKind::Added => self.mtime.max(self.ctime),
            DateKind::Opened => self.atime.max(self.mtime),
        }
    }
}

#[derive(Default)]
pub struct Filter {
    include: Vec<Pat>,
    exclude: Vec<Pat>,
    min_size: Option<u64>,
    max_size: Option<u64>,
    ages: Vec<AgeCond>,
    empty: bool,
    hidden: bool,
    pub needs_path: bool,
    pub needs_hidden: bool,
    pub error: Option<String>,
}

impl Filter {
    pub fn is_active(&self) -> bool {
        !self.include.is_empty()
            || !self.exclude.is_empty()
            || self.min_size.is_some()
            || self.max_size.is_some()
            || !self.ages.is_empty()
            || self.empty
            || self.hidden
    }

    pub fn parse(input: &str, now_secs: i64) -> Self {
        let mut f = Self::default();
        for raw_term in input.split(';') {
            let term = raw_term.trim();
            if term.is_empty() {
                continue;
            }
            let lower = term.to_lowercase();
            if lower == "empty" {
                f.empty = true;
                continue;
            }
            if lower == "hidden" {
                f.hidden = true;
                f.needs_hidden = true;
                continue;
            }
            if let Some(rest) = term.strip_prefix('!') {
                let rest = rest.trim();
                if rest.is_empty() {
                    f.error = Some("排除条件 `!` 后不能为空".into());
                    continue;
                }
                let pat = Pat::parse(rest);
                if pat.is_path {
                    f.needs_path = true;
                }
                f.exclude.push(pat);
                continue;
            }
            if let Some(cond) = try_parse_age(&lower, now_secs) {
                f.ages.push(cond);
                continue;
            }
            if let Some((is_min, bytes)) = try_parse_size(&lower) {
                if is_min {
                    f.min_size = Some(bytes);
                } else {
                    f.max_size = Some(bytes);
                }
                continue;
            }
            let pat = Pat::parse(term);
            if pat.is_path {
                f.needs_path = true;
            }
            f.include.push(pat);
        }
        f
    }

    pub fn matches(&self, probe: &FileProbe<'_>) -> bool {
        if self.empty && probe.size != 0 {
            return false;
        }
        if self.hidden && !probe.hidden {
            return false;
        }
        if let Some(min) = self.min_size {
            if probe.size < min {
                return false;
            }
        }
        if let Some(max) = self.max_size {
            if probe.size > max {
                return false;
            }
        }
        for age in &self.ages {
            let ts = probe.date(age.kind);
            if age.older {
                if ts > age.cutoff {
                    return false;
                }
            } else if ts < age.cutoff {
                return false;
            }
        }
        for ex in &self.exclude {
            let target = if ex.is_path {
                probe.rel_path.unwrap_or(probe.lname)
            } else {
                probe.lname
            };
            if ex.matches(target) {
                return false;
            }
        }
        if !self.include.is_empty() {
            let matched = self.include.iter().any(|inc| {
                let target = if inc.is_path {
                    probe.rel_path.unwrap_or(probe.lname)
                } else {
                    probe.lname
                };
                inc.matches(target)
            });
            if !matched {
                return false;
            }
        }
        true
    }
}

fn split_quantity(s: &str) -> Option<(f64, &str)> {
    let idx = s
        .find(|c: char| !(c.is_ascii_digit() || c == '.'))
        .unwrap_or(s.len());
    if idx == 0 {
        return None;
    }
    let val: f64 = s[..idx].parse().ok()?;
    Some((val, s[idx..].trim()))
}

fn try_parse_size(lower: &str) -> Option<(bool, u64)> {
    let (is_min, rest) = if let Some(r) = lower.strip_prefix(">=") {
        (true, r.trim())
    } else if let Some(r) = lower.strip_prefix('>') {
        (true, r.trim())
    } else if let Some(r) = lower.strip_prefix("<=") {
        (false, r.trim())
    } else if let Some(r) = lower.strip_prefix('<') {
        (false, r.trim())
    } else {
        return None;
    };
    let (val, unit) = split_quantity(rest)?;
    let mult: f64 = match unit {
        "b" | "" => 1.0,
        "k" | "kb" => 1024.0,
        "m" | "mb" => 1024.0 * 1024.0,
        "g" | "gb" => 1024.0 * 1024.0 * 1024.0,
        "t" | "tb" => 1024.0 * 1024.0 * 1024.0 * 1024.0,
        _ => return None,
    };
    Some((is_min, (val * mult) as u64))
}

fn try_parse_age(lower: &str, now_secs: i64) -> Option<AgeCond> {
    let (kind, rest) = if let Some(r) = lower.strip_prefix("added") {
        (DateKind::Added, r.trim())
    } else if let Some(r) = lower.strip_prefix("opened") {
        (DateKind::Opened, r.trim())
    } else if let Some(r) = lower.strip_prefix("modified") {
        (DateKind::Modified, r.trim())
    } else {
        (DateKind::Modified, lower)
    };
    let (older, rest) = if let Some(r) = rest.strip_prefix('>') {
        (true, r.trim())
    } else if let Some(r) = rest.strip_prefix('<') {
        (false, r.trim())
    } else {
        return None;
    };
    let (val, unit) = split_quantity(rest)?;
    let secs_per_unit: f64 = match unit {
        "h" => 3600.0,
        "d" => 86_400.0,
        "w" => 7.0 * 86_400.0,
        "mo" => 30.0 * 86_400.0,
        "y" => 365.0 * 86_400.0,
        _ => return None,
    };
    let delta = (val * secs_per_unit) as i64;
    Some(AgeCond {
        kind,
        older,
        cutoff: now_secs.saturating_sub(delta),
    })
}

fn glob_match(p: &[char], s: &str) -> bool {
    let mut pattern = p;
    let mut text = s;
    let mut retry = None;
    while let Some(c) = text.chars().next() {
        match pattern.split_first() {
            Some(('*', rest)) => {
                pattern = rest;
                retry = Some((rest, text));
            }
            Some((&token, rest)) if token == '?' || token == c => {
                pattern = rest;
                text = &text[c.len_utf8()..];
            }
            _ => {
                let Some((rest, mark)) = retry else {
                    return false;
                };
                let Some(skipped) = mark.chars().next() else {
                    return false;
                };
                text = &mark[skipped.len_utf8()..];
                pattern = rest;
                retry = Some((rest, text));
            }
        }
    }
    pattern.iter().all(|&token| token == '*')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wildcard_backtracking_respects_utf8_character_boundaries() {
        for (pattern, text, ok) in [
            ("*缓存/?片.*", "/项目/缓存/图片.png", true),
            ("*缓存/?片.*", "/缓存/大照片.png", false),
            ("a*b*c", "aaabbbbc", true),
            ("a**b", "a🧪b", true),
            ("?", "🧪", true),
            ("??", "🧪", false),
        ] {
            assert_eq!(glob_match(&pattern.chars().collect::<Vec<_>>(), text), ok);
        }
    }

    #[test]
    fn filter_dsl_handles_size_age_path_and_exclude() {
        let now = 1_700_000_000;
        let f = Filter::parse("*.dmp;*.log;!debug.log;>10mb;added<7d", now);
        assert!(f.error.is_none());

        let hit = FileProbe {
            lname: "memory.dmp",
            rel_path: Some("/windows/livekernelreports/memory.dmp"),
            size: 50 * 1024 * 1024,
            mtime: now - 86_400,
            ctime: now - 86_400,
            atime: now,
            hidden: false,
        };
        assert!(f.matches(&hit));

        let excluded = FileProbe {
            lname: "debug.log",
            ..hit
        };
        assert!(!f.matches(&excluded));

        let too_old = FileProbe {
            mtime: now - 10 * 86_400,
            ctime: now - 10 * 86_400,
            ..hit
        };
        assert!(!f.matches(&too_old));
    }
}

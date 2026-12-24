//! Bounded, metadata-only shortlist for manual review outside catalog scopes.
//! Every row is a single file, never a rule, directory permission or plan input.
use super::*;
use space_core::model::{Node, NodeKind};
use std::{cmp::Reverse, collections::BinaryHeap, path::Path};

const MB: u64 = 1 << 20;
const PER_KIND: usize = 8;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Kind {
    Partial,
    Temp,
    Dump,
    Log,
    WebCache,
    Installer,
    Archive,
    Media,
}

impl Kind {
    fn details(self) -> (&'static str, &'static str) {
        match self {
            Self::Partial => (
                "未完成的下载",
                "不打算续传就可以清掉。以后再下载要从头开始。",
            ),
            Self::Temp => ("临时文件", "安装或编辑还没结束就先留着，否则可能丢失进度。"),
            Self::Dump => ("崩溃记录", "不再排查这次崩溃，就可以清掉这份记录。"),
            Self::Log => ("旧日志", "不需要查以前的运行记录就可以清掉。"),
            Self::WebCache => (
                "网页缓存条目",
                "匹配 Chromium 索引和数据文件结构。退出应用后复核，可能需要重新下载",
            ),
            Self::Installer => (
                "安装包",
                "软件装好后可以清掉安装包，不会卸载软件。想离线重装就留着。",
            ),
            Self::Archive => (
                "压缩包或镜像",
                "已经解压、也不靠它做备份的话，可以清掉原包。",
            ),
            Self::Media => ("大影音文件", "可能是唯一原件。仅在已有副本或不再需要时回收"),
        }
    }
}

fn web_entry(name: &str) -> bool {
    name.rsplit_once('_').is_some_and(|(key, part)| {
        matches!(part, "0" | "1" | "s")
            && key.len() == 16
            && key.bytes().all(|b| b.is_ascii_hexdigit())
    })
}

fn web_index(tree: &Tree, parent: u32) -> bool {
    let children = &tree.nodes[parent as usize].children;
    let marker = |id: u32, name: &str| {
        let n = &tree.nodes[id as usize];
        n.kind == NodeKind::File && n.lname() == name && n.flags == 0
    };
    children.iter().any(|&id| marker(id, "index"))
        && children.iter().any(|&id| {
            let dir = &tree.nodes[id as usize];
            dir.is_dir()
                && dir.lname() == "index-dir"
                && dir.flags == 0
                && dir
                    .children
                    .iter()
                    .any(|&child| marker(child, "the-real-index"))
        })
}

fn kind(n: &Node, days: i64) -> Option<Kind> {
    let name = n.lname();
    if days < 7 || n.alloc < 64 << 10 || n.is_hidden() {
        return None;
    }
    if web_entry(name) {
        return Some(Kind::WebCache);
    }
    if n.alloc < MB {
        return None;
    }
    let (stem, ext) = name.rsplit_once('.')?;
    match ext {
        "crdownload" | "download" | "part" | "td" if days >= 14 => Some(Kind::Partial),
        "tmp" if days >= 14 => Some(Kind::Temp),
        "dmp" | "mdmp" => Some(Kind::Dump),
        "log" | "etl" if days >= 30 && n.alloc >= 8 * MB => Some(Kind::Log),
        "msi" | "msix" | "appx" | "msixbundle" | "appxbundle" | "exe" if n.alloc >= 8 * MB => {
            Some(Kind::Installer)
        }
        "zip" | "rar" | "7z" | "iso" | "tar" | "gz" | "xz" if days >= 30 && n.alloc >= 8 * MB => {
            Some(Kind::Archive)
        }
        "mp4" | "mkv" | "mov" | "avi" | "flv" | "webm" if days >= 30 && n.alloc >= 256 * MB => {
            Some(Kind::Media)
        }
        _ if days >= 30 && stem.ends_with(".log") && ext.parse::<u16>().is_ok() => Some(Kind::Log),
        _ => None,
    }
}

pub(super) use space_ai::dev_cache::ordinary_location;

fn appropriate(path: &Path, kind: Kind, n: &Node) -> bool {
    let Some(download) = ordinary_location(path) else {
        return false;
    };
    match kind {
        Kind::Installer => {
            download
                && (!n.lname().ends_with(".exe")
                    || ["setup", "installer", "安装包"]
                        .iter()
                        .any(|s| n.lname().contains(s)))
        }
        Kind::Archive => {
            (download || n.alloc >= 64 * MB)
                && !["backup", "备份", "snapshot"]
                    .iter()
                    .any(|s| n.lname().contains(s))
        }
        _ => true,
    }
}

impl SelectableCleanupItem {
    pub(crate) fn manual_file(&self) -> bool {
        self.tier == RiskTier::Tier2Confirm && self.action == CleanupActionKind::RecycleBin
    }
}

pub(super) fn shortlist(
    tree: &Tree,
    vals: &Values,
    roots: &[u32],
    inventory: Option<&insights::Inventory>,
    now: i64,
    mut accept: impl FnMut(&SelectableCleanupItem) -> bool,
) -> Vec<SelectableCleanupItem> {
    let mut groups = std::collections::BTreeMap::<Kind, BinaryHeap<Reverse<(u64, u32)>>>::new();
    let mut last_index = None;
    for &root in roots {
        for id in space_ai::rules::inspectable_files(tree, root) {
            let n = &tree.nodes[id as usize];
            if n.added() <= 0 || vals.size[id as usize] == 0 {
                continue;
            }
            let Some(kind) = kind(n, now.saturating_sub(n.added()) / 86400) else {
                continue;
            };
            let heap = groups.entry(kind).or_default();
            if heap.len() >= PER_KIND
                && heap
                    .peek()
                    .is_some_and(|&Reverse((size, _))| size >= n.alloc)
            {
                continue;
            }
            if kind == Kind::WebCache {
                if last_index.is_none_or(|(dir, _)| dir != n.parent) {
                    last_index = Some((n.parent, web_index(tree, n.parent)));
                }
                if last_index != Some((n.parent, true)) {
                    continue;
                }
            }
            if inventory.is_some_and(|inv| {
                inv.locations
                    .installed
                    .iter()
                    .any(|&(dir, _)| tree.subtree(dir).contains(&id))
            }) || !appropriate(&tree.path_of(id), kind, n)
            {
                continue;
            }
            let Some(item) = cleanup::candidate(tree, vals, id, true) else {
                continue;
            };
            if !item.manual_file() || !accept(&item) {
                continue;
            }
            heap.push(Reverse((item.bytes, id)));
            if heap.len() > PER_KIND {
                heap.pop();
            }
        }
    }
    let mut ranked = Vec::new();
    for (kind, files) in groups {
        for (rank, Reverse((size, id))) in files.into_sorted_vec().into_iter().enumerate() {
            ranked.push((rank, Reverse(size), kind, id));
        }
    }
    // Surface the largest item of each type before filling the rest of the list.
    ranked.sort_unstable();
    ranked
        .into_iter()
        .take(24)
        .filter_map(|(_, _, kind, id)| {
            let mut item = cleanup::candidate(tree, vals, id, true)?;
            let (label, effect) = kind.details();
            item.source = "单文件复核";
            item.title = label.into();
            item.side_effect = format!(
                "{} 天前创建或修改 · {effect}",
                now.saturating_sub(item.created.max(item.modified)) / 86400
            );
            Some(item)
        })
        .collect()
}

//! Read-only attribution for nonstandard installation paths. These labels
//! never enter cleanup rules, remote prompts, or the catalog time series.
use super::{SoftwareUsage, Tree, Values};
use std::{collections::BTreeMap, path::Path};

#[derive(Default)]
pub struct Locations {
    pub installed: Vec<(u32, String)>,
    pub unassigned: Vec<(u32, u64)>,
    pub remaining: u64,
}

#[cfg(windows)]
fn registrations() -> Vec<(String, String)> {
    use winreg::{
        RegKey,
        enums::{
            HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_READ, KEY_WOW64_32KEY, KEY_WOW64_64KEY,
        },
    };
    let mut entries = Vec::new();
    for hive in [HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE] {
        for view in [KEY_WOW64_64KEY, KEY_WOW64_32KEY] {
            let Ok(uninstall) = RegKey::predef(hive).open_subkey_with_flags(
                r"Software\Microsoft\Windows\CurrentVersion\Uninstall",
                KEY_READ | view,
            ) else {
                continue;
            };
            for key in uninstall.enum_keys().map_while(Result::ok) {
                let Ok(app) = uninstall.open_subkey_with_flags(key, KEY_READ | view) else {
                    continue;
                };
                if let (Ok(location), Ok(name)) = (
                    app.get_value::<String, _>("InstallLocation"),
                    app.get_value::<String, _>("DisplayName"),
                ) {
                    entries.push((location, name));
                }
            }
        }
    }
    entries
}

pub fn summarize(tree: &Tree, vals: &Values, usage: &[SoftwareUsage]) -> Locations {
    #[cfg(windows)]
    let entries = registrations();
    #[cfg(not(windows))]
    let entries = Vec::new();
    attribute(tree, vals, usage, entries)
}

fn attribute(
    tree: &Tree,
    vals: &Values,
    usage: &[SoftwareUsage],
    entries: Vec<(String, String)>,
) -> Locations {
    let mut known = usage
        .iter()
        .flat_map(|app| app.roots.iter().copied())
        .collect::<Vec<_>>();
    known.sort_unstable();
    let mut claimed = Vec::new();
    for id in known {
        if claimed
            .last()
            .is_none_or(|&parent| !tree.subtree(parent).contains(&id))
        {
            claimed.push(id);
        }
    }
    // Match exact absolute paths in the already-scanned tree only. A common
    // parent of multiple products is not itself an application's footprint.
    let mut by_id = BTreeMap::<u32, Option<String>>::new();
    for (raw, name) in entries {
        let path = Path::new(raw.trim().trim_matches('"'));
        let name = name.trim();
        if !path.is_absolute()
            || path.parent().is_none()
            || name.is_empty()
            || name.chars().any(char::is_control)
            || name.len() > 200
        {
            continue;
        }
        let Some(id) = tree.find_node_by_path(path) else {
            continue;
        };
        let n = &tree.nodes[id as usize];
        if !n.is_dir()
            || vals.size[id as usize] == 0
            || matches!(
                path.file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .to_lowercase()
                    .as_str(),
                "windows"
                    | "users"
                    | "program files"
                    | "program files (x86)"
                    | "programdata"
                    | "apps"
                    | "software"
                    | "games"
                    | "软件"
                    | "游戏"
            )
        {
            continue;
        }
        let at = claimed.partition_point(|&other| other <= id);
        if at > 0 && tree.subtree(claimed[at - 1]).contains(&id)
            || claimed
                .get(at)
                .is_some_and(|other| tree.subtree(id).contains(other))
        {
            continue;
        }
        by_id
            .entry(id)
            .and_modify(|previous| {
                if previous.as_deref() != Some(name) {
                    *previous = None;
                }
            })
            .or_insert_with(|| Some(name.to_owned()));
    }
    let mut installed = Vec::new();
    let mut next = 0;
    for (id, name) in by_id {
        if id >= next
            && let Some(name) = name
        {
            next = tree.subtree(id).end;
            claimed.push(id);
            installed.push((id, name));
        }
    }
    installed.sort_by_key(|(id, _)| std::cmp::Reverse(vals.size[*id as usize]));
    let mut residual = BTreeMap::new();
    let mut remaining = vals.size[tree.root as usize];
    for id in claimed {
        let bytes = vals.size[id as usize];
        remaining = remaining.saturating_sub(bytes);
        if id == tree.root {
            return Locations {
                installed,
                ..Default::default()
            };
        }
        let mut top = id;
        while tree.nodes[top as usize].parent != tree.root {
            top = tree.nodes[top as usize].parent;
        }
        let left = residual.entry(top).or_insert(vals.size[top as usize]);
        *left = left.saturating_sub(bytes);
    }
    let mut largest = std::collections::BinaryHeap::with_capacity(13);
    for &id in &tree.nodes[tree.root as usize].children {
        let bytes = *residual.get(&id).unwrap_or(&vals.size[id as usize]);
        if bytes > 0 && !tree.nodes[id as usize].is_pseudo() {
            largest.push((std::cmp::Reverse(bytes), id));
            if largest.len() > 12 {
                largest.pop();
            }
        }
    }
    let unassigned = largest
        .into_sorted_vec()
        .into_iter()
        .map(|(std::cmp::Reverse(bytes), id)| (id, bytes))
        .collect();
    Locations {
        installed,
        unassigned,
        remaining,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use space_core::{
        filter::Filter,
        model::{NodeKind, SizeMode},
        scan::RawNode,
    };
    fn node(name: &str, bytes: u64, children: Vec<RawNode>) -> RawNode {
        RawNode {
            name: name.into(),
            kind: if children.is_empty() {
                NodeKind::File
            } else {
                NodeKind::Dir
            },
            alloc: bytes,
            apparent: bytes,
            mtime: 0,
            ctime: 0,
            atime: 0,
            flags: 0,
            children,
        }
    }
    #[test]
    fn custom_drive_never_confuses_unassigned_space_with_cache() {
        let tree = Tree::from_scan(
            node(
                "D:",
                0,
                vec![
                    node("cash", 0, vec![node("notes.txt", 150, vec![])]),
                    node(
                        "Tools",
                        0,
                        vec![
                            node("Editor", 0, vec![node("edit.exe", 80, vec![])]),
                            node("data", 40, vec![]),
                        ],
                    ),
                    node(
                        "SteamLibrary",
                        0,
                        vec![node("steamapps", 0, vec![node("game", 90, vec![])])],
                    ),
                ],
            ),
            r"D:\".into(),
        );
        let vals = tree.compute_values(SizeMode::OnDisk, &Filter::default(), false, false);
        let usage = super::super::summarize(&tree, &vals, tree.root);
        let entries = [
            (r"D:\Tools\Editor", "Editor"),
            (r"D:\tools\editor\", "Editor"),
            (r"D:\SteamLibrary", "Games"),
            (r"D:\", "Bad"),
            (r"D:\cash\notes.txt", "File"),
            (r"E:\cash", "Other"),
        ];
        let data = attribute(
            &tree,
            &vals,
            &usage,
            entries.map(|(p, n)| (p.into(), n.into())).into(),
        );
        assert_eq!(data.installed, [(4, "Editor".to_owned())]);
        assert_eq!(data.remaining, 190);
        assert_eq!(data.unassigned, [(1, 150), (3, 40)]);
        assert!(crate::rules::classify_path(Path::new(r"D:\cash")).is_none());
        let empty = attribute(&tree, &vals, &[], vec![]);
        assert_eq!(empty.remaining, 360);
        assert_eq!(empty.unassigned[0], (1, 150));
    }
}

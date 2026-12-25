use super::*;
use std::{
    cmp::Reverse,
    collections::{BTreeMap, HashSet},
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct SuspectedDuplicateInfo {
    pub(crate) cluster_id: usize,
    pub(crate) cluster_total_bytes: u64,
    pub(crate) count: usize,
    pub(crate) extra_bytes: u64,
    pub(crate) is_newest: bool,
    pub(crate) keep_idx: usize,
}

fn is_temp_worktree(path: &str) -> bool {
    let lower = path.replace('/', "\\").to_lowercase();
    lower.contains("\\.opencode-tmp\\") || lower.contains("\\temp\\") || lower.contains("\\tmp\\")
}

/// Detect suspected duplicate build/software caches or identical standalone files
/// within `cleanup_items` so the UI and AI can group copies and keep the newest one.
pub(crate) fn compute_suspected_duplicates(
    items: &[SelectableCleanupItem],
) -> (Vec<Option<SuspectedDuplicateInfo>>, usize, u64) {
    let mut info = vec![None; items.len()];
    let mut buckets: BTreeMap<String, Vec<usize>> = BTreeMap::new();
    for (idx, item) in items.iter().enumerate() {
        if item.bytes < (1 << 20) || item.software == "系统" {
            continue;
        }
        let key = if !item.software.is_empty() {
            format!(
                "sw:{}:{}:{}",
                item.software.to_lowercase(),
                item.title.to_lowercase(),
                format_bytes(item.bytes)
            )
        } else {
            let name = std::path::Path::new(&item.path)
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or(&item.title)
                .to_lowercase();
            format!("file:{name}:{}", item.bytes)
        };
        buckets.entry(key).or_default().push(idx);
    }

    let mut cluster_count = 0usize;
    let mut extra_total = 0u64;
    let mut clusters: Vec<Vec<usize>> = buckets
        .into_values()
        .filter(|indices| indices.len() >= 2)
        .collect();
    clusters.sort_by_key(|indices| {
        Reverse(
            indices
                .iter()
                .map(|&i| items[i].bytes)
                .fold(0u64, u64::saturating_add),
        )
    });

    for (cid, indices) in clusters.into_iter().enumerate() {
        let Some(&keep_idx) = indices.iter().max_by_key(|&&i| {
            (
                !is_temp_worktree(&items[i].path),
                items[i].modified,
                Reverse(i),
            )
        }) else {
            continue;
        };
        let total_bytes: u64 = indices
            .iter()
            .map(|&i| items[i].bytes)
            .fold(0u64, u64::saturating_add);
        let extra_bytes = total_bytes.saturating_sub(items[keep_idx].bytes);
        cluster_count += 1;
        extra_total = extra_total.saturating_add(extra_bytes);
        let count = indices.len();
        for idx in indices {
            info[idx] = Some(SuspectedDuplicateInfo {
                cluster_id: cid,
                cluster_total_bytes: total_bytes,
                count,
                extra_bytes,
                is_newest: idx == keep_idx,
                keep_idx,
            });
        }
    }
    (info, cluster_count, extra_total)
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub(crate) enum CleanGroup {
    SystemJunk,
    AppCache,
    DevBuild,
    LargeFiles,
}

impl CleanGroup {
    pub(crate) const ALL: [Self; 4] = [
        Self::SystemJunk,
        Self::AppCache,
        Self::DevBuild,
        Self::LargeFiles,
    ];

    pub(crate) fn title(self) -> &'static str {
        match self {
            Self::SystemJunk => "系统与临时垃圾",
            Self::AppCache => "应用与浏览器缓存",
            Self::DevBuild => "开发与构建缓存",
            Self::LargeFiles => "大文件与安装包整理",
        }
    }

    pub(crate) fn subtitle(self) -> &'static str {
        match self {
            Self::SystemJunk => "Temp、日志、崩溃转储与系统更新残留",
            Self::AppCache => "浏览器与常用客户端可再生缓存（不删账号与聊天数据）",
            Self::DevBuild => "Cargo / npm / pip / Gradle 等构建与依赖缓存",
            Self::LargeFiles => "较大体积的下载安装包、归档或需确认项目",
        }
    }

    pub(crate) fn of(item: &SelectableCleanupItem) -> Self {
        let sw = item.software.to_ascii_lowercase();
        let path = item.path.to_ascii_lowercase();
        let title = item.title.to_ascii_lowercase();

        if matches!(
            item.action,
            CleanupActionKind::PurgeBuildCache
                | CleanupActionKind::Official(
                    OfficialCmd::PipCachePurge | OfficialCmd::NpmCacheClean
                )
        ) || [
            "cargo", "rust", "npm", "yarn", "pnpm", "python", "pip", "gradle", "maven", "nuget",
            "docker", "cmake", "pytorch", "hugging", "ollama", "conda", "vcpkg",
        ]
        .iter()
        .any(|k| sw.contains(k) || path.contains(&format!("\\{k}")))
        {
            return Self::DevBuild;
        }

        if [
            "chrome",
            "edge",
            "firefox",
            "brave",
            "wechat",
            "微信",
            "qq",
            "dingtalk",
            "feishu",
            "discord",
            "spotify",
            "steam",
            "vscode",
            "vs code",
            "cursor",
            "jetbrains",
            "electron",
            "nvidia",
            "amd",
            "adobe",
        ]
        .iter()
        .any(|k| sw.contains(k) || title.contains(k) || path.contains(k))
        {
            return Self::AppCache;
        }

        if item.tier == RiskTier::Tier0Safe
            || matches!(
                item.action,
                CleanupActionKind::Official(OfficialCmd::DismComponentCleanup)
            )
            || [
                "temp", "tmp", "log", "dump", "crash", "wer", "cache", "update",
            ]
            .iter()
            .any(|k| title.contains(k) || path.contains(&format!("\\{k}")))
        {
            return Self::SystemJunk;
        }

        Self::LargeFiles
    }
}

impl SpaceCleanerApp {
    pub(crate) fn group_stats(&self, group: CleanGroup) -> (usize, u64, usize, u64) {
        let mut total_count = 0usize;
        let mut total_bytes = 0u64;
        let mut selected_count = 0usize;
        let mut selected_bytes = 0u64;
        for item in &self.cleanup_items {
            if CleanGroup::of(item) != group {
                continue;
            }
            total_count += 1;
            total_bytes = total_bytes.saturating_add(item.bytes);
            if item.selected {
                selected_count += 1;
                selected_bytes = selected_bytes.saturating_add(item.bytes);
            }
        }
        (total_count, total_bytes, selected_count, selected_bytes)
    }

    pub(crate) fn select_safe_preset(&mut self) {
        if self.cleanup_busy || self.active_scan.is_some() || self.stale_tree {
            return;
        }
        let mut candidates: Vec<(usize, u64)> = self
            .cleanup_items
            .iter()
            .enumerate()
            .filter(|(_, item)| item.tier == RiskTier::Tier0Safe && !item.selected)
            .map(|(idx, item)| (idx, item.bytes))
            .collect();
        if candidates.is_empty() {
            let selected_safe = self
                .cleanup_items
                .iter()
                .filter(|i| i.tier == RiskTier::Tier0Safe && i.selected)
                .count();
            if selected_safe > 0 {
                self.set_notice("所有低风险安全清理项均已勾选，可直接点击「一键清理已选」核对执行");
            } else {
                self.set_notice("当前范围未发现可自动勾选的低风险项，可点击「✦ AI 深度体检」排查");
            }
            return;
        }
        candidates.sort_by_key(|&(_, bytes)| Reverse(bytes));
        let mut added = 0usize;
        let mut added_bytes = 0u64;
        let mut skipped = 0usize;
        for (idx, bytes) in candidates {
            if self.set_pending_item(idx, true).is_ok() {
                added += 1;
                added_bytes = added_bytes.saturating_add(bytes);
            } else {
                skipped += 1;
            }
        }
        self.undo_pending = None;
        if added > 0 {
            let extra = if skipped > 0 {
                format!("（跳过 {skipped} 项重叠或保留项）")
            } else {
                String::new()
            };
            self.set_notice(format!(
                "已智能勾选 {added} 项低风险项目 · 约 {}{}，请核对后执行",
                format_bytes(added_bytes),
                extra
            ));
        } else {
            self.set_notice("符合当前保留条件的低风险项目已全部处理或跳过");
        }
    }

    pub(crate) fn toggle_clean_group(&mut self, group: CleanGroup) {
        if self.cleanup_busy || self.active_scan.is_some() || self.stale_tree {
            return;
        }
        let mut indices: Vec<(usize, u64, bool)> = self
            .cleanup_items
            .iter()
            .enumerate()
            .filter(|(_, i)| CleanGroup::of(i) == group)
            .map(|(idx, i)| (idx, i.bytes, i.selected))
            .collect();
        if indices.is_empty() {
            return;
        }
        let all_selected = indices.iter().all(|&(_, _, sel)| sel);
        if all_selected {
            let mut cleared = 0usize;
            for (idx, _, sel) in indices {
                if sel && self.set_pending_item(idx, false).is_ok() {
                    cleared += 1;
                }
            }
            self.undo_pending = None;
            self.set_notice(format!("已取消「{}」中 {cleared} 项选择", group.title()));
            return;
        }

        indices.sort_by_key(|&(_, bytes, _)| Reverse(bytes));
        let mut added = 0usize;
        let mut bytes_added = 0u64;
        let mut skipped = 0usize;
        for (idx, bytes, sel) in indices {
            if sel {
                continue;
            }
            if self.set_pending_item(idx, true).is_ok() {
                added += 1;
                bytes_added = bytes_added.saturating_add(bytes);
            } else {
                skipped += 1;
            }
        }
        self.undo_pending = None;
        if added > 0 {
            let skip_note = if skipped > 0 {
                format!("，跳过 {skipped} 项重叠或受限")
            } else {
                String::new()
            };
            self.set_notice(format!(
                "已勾选「{}」{added} 项 · 约 {}{skip_note}",
                group.title(),
                format_bytes(bytes_added)
            ));
        } else if skipped > 0 {
            self.set_notice(format!(
                "「{}」内项目存在重叠、保留规则或副本限制，请逐项核对",
                group.title()
            ));
        }
    }

    pub(crate) fn clear_pending_selection(&mut self) {
        if self.cleanup_busy || self.active_scan.is_some() || self.stale_tree {
            return;
        }
        for idx in 0..self.cleanup_items.len() {
            if self.cleanup_items[idx].selected {
                let _ = self.set_pending_item(idx, false);
            }
        }
        self.undo_pending = None;
        self.set_notice("已清空待清理勾选");
    }

    pub(crate) fn ai_smart_clean(&mut self) {
        if self.tree.is_none() || self.active_scan.is_some() || self.stale_tree {
            self.set_notice("请先完成目录或磁盘扫描");
            return;
        }
        if !self.configured() {
            self.select_safe_preset();
            self.set_notice(
                "未配置 AI 服务：已先按本地规则一键勾选低风险项，配置 Key 后可进行 AI 深度体检",
            );
            return;
        }
        let scope = self.view_root;
        let single = self.tree.as_ref().is_some_and(|t| scope != t.root);
        let question = space_ai::client::effective_audit_prompt(&self.persisted.prefs.prompt);
        self.request(scope, single, question, assistant::Intent::Diagnose);
    }

    pub(crate) fn toggle_clean_group_open(&mut self, group: CleanGroup) {
        if !self.open_clean_groups.remove(&group) {
            self.open_clean_groups.insert(group);
        }
    }

    pub(crate) fn set_all_clean_groups_open(&mut self, open: bool) {
        if open {
            for g in CleanGroup::ALL {
                if self.group_stats(g).0 > 0 {
                    self.open_clean_groups.insert(g);
                }
            }
            self.set_notice("已展开全部分类明细");
        } else {
            self.open_clean_groups.clear();
            self.set_notice("已收起分类明细");
        }
    }

    pub(crate) fn ai_recommendation(
        &self,
        item: &SelectableCleanupItem,
    ) -> Option<(&'static str, bool)> {
        let report = self.assistant.current.as_ref()?;
        if report.local_only {
            return None;
        }
        if self.ai_manual.contains(&item.node) {
            return Some(("⚠ AI 有分歧 · 建议人工核对", false));
        }
        if report.hits.iter().any(|h| {
            h.action == "move_junction"
                && std::path::Path::new(&h.path) == std::path::Path::new(&item.path)
        }) {
            return Some(("🔗 AI 建议迁移软链接", true));
        }
        if self.ai_matches.iter().any(|p| p == &item.path) {
            return Some(("✦ AI 推荐安全清理", true));
        }
        if self.assistant.local_review.iter().any(|&i| {
            self.cleanup_items
                .get(i)
                .is_some_and(|c| c.node == item.node)
        }) {
            return Some(("✦ AI 已纳入复核", false));
        }
        None
    }

    pub(crate) fn adopt_ai_recommendations(&mut self) {
        if self.cleanup_busy || self.active_scan.is_some() || self.stale_tree {
            return;
        }
        let mut indices: Vec<(usize, u64)> = self
            .cleanup_items
            .iter()
            .enumerate()
            .filter(|(_, i)| {
                !i.selected
                    && i.tier == RiskTier::Tier0Safe
                    && !self.ai_manual.contains(&i.node)
                    && self.ai_matches.iter().any(|p| p == &i.path)
            })
            .map(|(idx, i)| (idx, i.bytes))
            .collect();
        if indices.is_empty() {
            let already = self
                .cleanup_items
                .iter()
                .filter(|i| i.selected && self.ai_matches.iter().any(|p| p == &i.path))
                .count();
            if already > 0 {
                self.set_notice("AI 推荐的低风险安全清理项均已勾选");
            } else {
                self.set_notice(
                    "当前 AI 报告没有可直接自动勾选的 Tier0 低风险项，请参考各条目上的 AI 标注",
                );
            }
            return;
        }
        indices.sort_by_key(|&(_, bytes)| Reverse(bytes));
        let mut added = 0usize;
        let mut bytes_added = 0u64;
        for (idx, bytes) in indices {
            let g = CleanGroup::of(&self.cleanup_items[idx]);
            if self.set_pending_item(idx, true).is_ok() {
                added += 1;
                bytes_added = bytes_added.saturating_add(bytes);
                self.open_clean_groups.insert(g);
            }
        }
        self.undo_pending = None;
        if added > 0 {
            self.set_notice(format!(
                "已采纳 AI 推荐的 {added} 项低风险项目（约 {}）",
                format_bytes(bytes_added)
            ));
        } else {
            self.set_notice("AI 推荐项目当前受保留条件或重叠限制跳过");
        }
    }

    pub(crate) fn group_duplicate_stats(
        &self,
        dup_map: &[Option<SuspectedDuplicateInfo>],
        group: CleanGroup,
    ) -> (usize, u64) {
        let mut seen = HashSet::new();
        let mut extra = 0u64;
        for (item, dup) in self.cleanup_items.iter().zip(dup_map.iter()) {
            let Some(d) = dup else {
                continue;
            };
            if CleanGroup::of(item) != group {
                continue;
            }
            if !d.is_newest {
                extra = extra.saturating_add(item.bytes);
            }
            seen.insert(d.cluster_id);
        }
        (seen.len(), extra)
    }

    pub(crate) fn select_duplicate_extras(&mut self, group: Option<CleanGroup>) {
        if self.cleanup_busy || self.active_scan.is_some() || self.stale_tree {
            return;
        }
        let (dup_map, clusters, _) = compute_suspected_duplicates(&self.cleanup_items);
        if clusters == 0 {
            self.set_notice("当前未发现疑似重复缓存或文件副本");
            return;
        }
        let mut indices: Vec<(usize, u64)> = self
            .cleanup_items
            .iter()
            .enumerate()
            .filter_map(|(idx, item)| {
                let d = dup_map.get(idx).and_then(|v| v.as_ref())?;
                if d.is_newest || item.selected {
                    return None;
                }
                if let Some(target_group) = group
                    && CleanGroup::of(item) != target_group
                {
                    return None;
                }
                Some((idx, item.bytes))
            })
            .collect();
        if indices.is_empty() {
            self.set_notice("疑似重复的旧副本已全部勾选（已保留每组最新一份）");
            return;
        }
        indices.sort_by_key(|&(_, bytes)| Reverse(bytes));
        let mut added = 0usize;
        let mut bytes_added = 0u64;
        let mut skipped = 0usize;
        for (idx, bytes) in indices {
            let g = CleanGroup::of(&self.cleanup_items[idx]);
            if self.set_pending_item(idx, true).is_ok() {
                added += 1;
                bytes_added = bytes_added.saturating_add(bytes);
                self.open_clean_groups.insert(g);
            } else {
                skipped += 1;
            }
        }
        self.undo_pending = None;
        if added > 0 {
            let extra = if skipped > 0 {
                format!("，跳过 {skipped} 项受限项")
            } else {
                String::new()
            };
            self.set_notice(format!(
                "已勾选 {added} 个疑似重复旧副本 · 约 {}{}（已自动保留每组最新一份）",
                format_bytes(bytes_added),
                extra
            ));
        } else {
            self.set_notice("疑似重复旧副本受当前保留或安全策略限制，请逐项核对");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(
        software: &str,
        path: &str,
        title: &str,
        tier: RiskTier,
        action: CleanupActionKind,
    ) -> SelectableCleanupItem {
        SelectableCleanupItem {
            node: 1,
            identity: None,
            modified: 0,
            created: 0,
            software: software.into(),
            path: path.into(),
            bytes: 1024,
            tier,
            title: title.into(),
            side_effect: String::new(),
            source: "本地规则",
            action,
            selected: false,
        }
    }

    #[test]
    fn clean_group_classifies_pc_manager_buckets() {
        assert_eq!(
            CleanGroup::of(&item(
                "Cargo",
                r"D:\proj\target",
                "构建缓存",
                RiskTier::Tier2Confirm,
                CleanupActionKind::PurgeBuildCache
            )),
            CleanGroup::DevBuild
        );
        assert_eq!(
            CleanGroup::of(&item(
                "Google Chrome",
                r"C:\Users\u\AppData\Local\Google\Chrome\User Data\Default\Cache",
                "浏览器缓存",
                RiskTier::Tier0Safe,
                CleanupActionKind::RecycleContents
            )),
            CleanGroup::AppCache
        );
        assert_eq!(
            CleanGroup::of(&item(
                "",
                r"C:\Users\u\AppData\Local\Temp",
                "用户临时目录",
                RiskTier::Tier0Safe,
                CleanupActionKind::RecycleContents
            )),
            CleanGroup::SystemJunk
        );
        assert_eq!(
            CleanGroup::of(&item(
                "",
                r"D:\Downloads\installer.iso",
                "大镜像文件",
                RiskTier::Tier2Confirm,
                CleanupActionKind::RecycleBin
            )),
            CleanGroup::LargeFiles
        );
    }

    #[test]
    fn suspected_duplicates_cluster_same_caches_and_keep_newest_non_tmp() {
        let mib = 1024 * 1024;
        let mut a = item(
            "Cargo",
            r"D:\myapp\space\target\debug\build\gpui\7336\out",
            "gpui · Cargo 依赖编译缓存",
            RiskTier::Tier2Confirm,
            CleanupActionKind::PurgeBuildCache,
        );
        a.bytes = 96 * mib;
        a.modified = 100;

        let mut b = item(
            "Cargo",
            r"D:\myapp\space\target\debug\build\gpui\f3c4\out",
            "gpui · Cargo 依赖编译缓存",
            RiskTier::Tier2Confirm,
            CleanupActionKind::PurgeBuildCache,
        );
        b.bytes = 96 * mib;
        b.modified = 200;

        let mut tmp = item(
            "Cargo",
            r"D:\myapp\space\.opencode-tmp\target\debug\build\gpui\85fc\out",
            "gpui · Cargo 依赖编译缓存",
            RiskTier::Tier2Confirm,
            CleanupActionKind::PurgeBuildCache,
        );
        tmp.bytes = 96 * mib;
        tmp.modified = 999;

        let (map, clusters, extra) = compute_suspected_duplicates(&[a, b, tmp]);
        assert_eq!(clusters, 1);
        assert_eq!(extra, 192 * mib);
        assert!(!map[0].as_ref().unwrap().is_newest);
        assert!(map[1].as_ref().unwrap().is_newest);
        assert!(!map[2].as_ref().unwrap().is_newest);
        assert_eq!(map[0].as_ref().unwrap().keep_idx, 1);
    }
}

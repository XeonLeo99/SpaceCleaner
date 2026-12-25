use super::*;

impl SpaceCleanerApp {
    pub(crate) fn render_confirmation(
        &self,
        confirmation: &Confirmation,
        t: AppleTheme,
        cx: &mut Context<Self>,
    ) -> Div {
        let mut body = scroll("confirm-list").p(px(4.));
        let mut confirm_label = "确认执行";
        let title = match confirmation {
            Confirmation::Jobs(jobs) => {
                let plan = self.preview_jobs(jobs);
                if jobs.iter().all(|j| {
                    matches!(
                        j.action,
                        CleanupActionKind::RecycleBin | CleanupActionKind::RecycleContents
                    )
                }) {
                    confirm_label = "确认移入回收站";
                }
                body = body.child(crate::views::insights::forecast(&plan, t));
                let caches: Vec<_> = jobs
                    .iter()
                    .filter(|j| j.action == CleanupActionKind::PurgeBuildCache)
                    .collect();
                if !caches.is_empty() {
                    confirm_label = if caches.len() == jobs.len() {
                        "确认永久清除缓存"
                    } else {
                        "确认执行并永久清除缓存"
                    };
                    body = body.child(
                        heading(
                            format!(
                                "{} 项构建缓存默认直接清除；也支持先「放入回收站（可还原）」。",
                                caches.len()
                            ),
                            t,
                        )
                        .text_color(t.warning),
                    );
                    if caches.iter().any(|j| {
                        j.path
                            .file_name()
                            .is_some_and(|name| name.eq_ignore_ascii_case("files-2.1"))
                    }) {
                        body = body.child(
                            note(
                                "包含已下载的依赖包。下次构建需要联网；如果仓库不再提供这些包，项目可能无法构建。",
                                t,
                            )
                            .text_color(t.warning),
                        );
                    }
                }
                let junctions: Vec<_> = jobs
                    .iter()
                    .filter(|j| j.action == CleanupActionKind::MoveAndJunction)
                    .collect();
                if !junctions.is_empty() {
                    if junctions.len() == jobs.len() {
                        confirm_label = "确认迁移并建软链接";
                    }
                    body = body.child(
                        card(t)
                            .bg(t.accent_soft)
                            .child(heading("跨盘迁移 + NTFS 系统软链接（Junction）", t))
                            .child(note(
                                "将目录完整迁移到空间充足的另一块 NTFS 磁盘（SpaceCleanerMoved），并在原路径建立系统软链接：原盘立即腾出空间，软件后续新生成的缓存会自动落到目标盘。随时可在「清理记录 → 跨盘软链接迁移记录」无损迁回。",
                                t,
                            )),
                    );
                }
                if plan.backup > 0 && junctions.is_empty() {
                    body = body.child(note(
                        "其他盘空间不足时会保留原文件。转存后可在「清理记录 → 跨盘转存记录」还原。",
                        t,
                    ));
                }
                for job in jobs {
                    let mut item = card(t)
                        .child(heading(
                            format!("{} · {}", job.title, format_bytes(job.estimated_bytes)),
                            t,
                        ))
                        .child(note(job.path.display().to_string(), t))
                        .child(note(action_label(job.action), t).text_color(t.accent));
                    if let Some(source) = self
                        .cleanup_items
                        .iter()
                        .find(|i| std::path::Path::new(&i.path) == job.path)
                    {
                        item = item
                            .child(badge(source.tier, t))
                            .child(note(source.side_effect.clone(), t));
                    }
                    if matches!(job.action, CleanupActionKind::Official(_)) {
                        item = item.child(
                            note("清理工具的默认缓存，无法从回收站恢复。", t).text_color(t.warning),
                        );
                    }
                    body = body.child(item);
                }
                if !self.running_blockers.is_empty() {
                    body = body.child(
                        note(
                            format!(
                                "可能占用文件的程序：{}。建议先关闭相关程序。",
                                self.running_blockers.join("、")
                            ),
                            t,
                        )
                        .text_color(t.warning),
                    );
                }
                format!(
                    "确认处理 {} 项 · 约 {}",
                    jobs.len(),
                    format_bytes(jobs.iter().map(|i| i.estimated_bytes).sum())
                )
            }
            Confirmation::Command(cmd) => {
                body = body
                    .child(note(cmd.label(), t))
                    .child(note(
                        "将对系统或当前工具默认缓存执行维护，不限于正在浏览的目录。此操作不能通过回收站还原。",
                        t,
                    ));
                "执行维护命令？".into()
            }
            Confirmation::Recycle { entries, permanent } => {
                let total_bytes: u64 = entries.iter().filter_map(|e| e.size).sum();
                let partial = entries.iter().any(|e| e.size.is_none());
                if *permanent {
                    confirm_label = if entries.len() == 1 {
                        "确认彻底删除"
                    } else {
                        "确认彻底删除所选项目"
                    };
                    body = body.child(
                        note(
                            format!(
                                "此操作会从 Windows 回收站永久删除所选 {} 个项目，无法恢复。",
                                entries.len()
                            ),
                            t,
                        )
                        .text_color(t.danger),
                    );
                } else {
                    confirm_label = if entries.len() == 1 {
                        "确认还原"
                    } else {
                        "确认还原所选项目"
                    };
                    body = body.child(note(
                        "将恢复到原位置。遇到同名文件时保留原文件，不覆盖。",
                        t,
                    ));
                }
                if entries.len() > 1 {
                    body = body.child(note(
                        format!(
                            "合计 {} 项 · {}{}",
                            entries.len(),
                            if partial { "已知大小 " } else { "" },
                            format_bytes(total_bytes)
                        ),
                        t,
                    ));
                }
                for entry in entries {
                    body = body.child(
                        card(t)
                            .child(heading(entry.name.clone(), t))
                            .child(note(entry.original_path.clone(), t))
                            .child(note(
                                format!(
                                    "原始大小 {}",
                                    entry
                                        .size
                                        .map(format_bytes)
                                        .unwrap_or_else(|| "未知".into())
                                ),
                                t,
                            )),
                    );
                }
                match (*permanent, entries.len()) {
                    (true, 1) => "彻底删除这个项目？".into(),
                    (true, n) => format!("彻底删除这 {n} 个项目？"),
                    (false, 1) => "还原这个项目？".into(),
                    (false, n) => format!("还原这 {n} 个项目？"),
                }
            }
            Confirmation::Junction { manifest } => {
                confirm_label = "确认迁回原盘";
                body = body
                    .child(heading(
                        format!("原路径：{}", manifest.original_path),
                        t,
                    ))
                    .child(note(format!("目标盘存储：{}", manifest.target_path), t))
                    .child(note(
                        format!("数据大小：{}", format_bytes(manifest.size_bytes)),
                        t,
                    ))
                    .child(note(
                        "将先解除原路径软链接并把数据完整拷回原盘，完成后删除目标盘副本。请确保相关软件已关闭且原盘有足够可用空间。",
                        t,
                    ));
                "确认迁回原盘并解除软链接？".into()
            }
            Confirmation::Backup { manifest, restore } => {
                body = body.child(note(manifest.backup_dir.clone(), t)).children(
                    manifest
                        .items
                        .iter()
                        .map(|i| note(i.original_path.clone(), t)),
                );
                if *restore {
                    use space_ai::cleaner::Conflict;
                    let mut choices = row();
                    for (title, policy) in [
                        ("保留两个版本", Conflict::KeepBoth),
                        ("跳过已有文件", Conflict::Skip),
                        ("替换同名文件", Conflict::Replace),
                    ] {
                        choices = choices.child(
                            btn(title, title, t, cx, move |a, _| a.conflict = policy)
                                .when(policy == self.conflict, |el| primary(el, t)),
                        );
                    }
                    body = body.child(heading("遇到同名文件时", t)).child(choices);
                    "恢复这些备份？".into()
                } else {
                    "永久删除这份备份？删除后无法回滚".into()
                }
            }
        };
        let can_recycle_alternative = match confirmation {
            Confirmation::Jobs(jobs) => {
                jobs.iter().any(|j| {
                    matches!(
                        j.action,
                        CleanupActionKind::PurgeBuildCache | CleanupActionKind::BackupAndClean
                    )
                }) && !jobs.iter().any(|j| {
                    matches!(
                        j.action,
                        CleanupActionKind::MoveAndJunction | CleanupActionKind::Official(_)
                    )
                })
            }
            _ => false,
        };
        let is_destructive = matches!(
            confirmation,
            Confirmation::Jobs(_)
                | Confirmation::Recycle {
                    permanent: true,
                    ..
                }
                | Confirmation::Backup { restore: false, .. }
                | Confirmation::Command(_)
        ) && confirm_label != "确认移入回收站"
            && confirm_label != "确认迁移并建软链接";

        overlay().child(
            modal(t)
                .h_full()
                .max_h(px(
                    if matches!(
                        confirmation,
                        Confirmation::Recycle { entries, .. } if entries.len() == 1
                    ) {
                        292.
                    } else {
                        530.
                    },
                ))
                .child(heading(title, t))
                .child(body)
                .child(
                    row()
                        .justify_end()
                        .gap(px(6.))
                        .child(btn("cancel-job", "取消", t, cx, |a, _| {
                            a.confirmation = None
                        }))
                        .when(can_recycle_alternative, |el| {
                            el.child(primary(
                                btn(
                                    "confirm-recycle-job",
                                    "🗑️ 放入回收站（可还原）",
                                    t,
                                    cx,
                                    |a, _| a.confirm_with_recycle(true),
                                ),
                                t,
                            ))
                        })
                        .child(if can_recycle_alternative {
                            btn("confirm-job", confirm_label, t, cx, |a, _| a.confirm())
                                .rounded(px(999.))
                                .bg(t.danger)
                                .border_color(gpui::rgba(0))
                                .text_color(gpui::rgb(0xffffff))
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .hover(|s| s.opacity(0.90))
                                .active(|s| s.opacity(0.76))
                        } else {
                            primary(
                                btn("confirm-job", confirm_label, t, cx, |a, _| a.confirm()),
                                t,
                            )
                            .when(is_destructive, |el| {
                                el.bg(t.danger).text_color(gpui::rgb(0xffffff))
                            })
                        }),
                ),
        )
    }
}

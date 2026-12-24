use super::*;

const GIB: u64 = 1 << 30;

fn follow(text: &str) -> Edit {
    parse(text, true, &[]).unwrap_or_else(|| panic!("missed edit: {text}"))
}

#[test]
fn conversations_are_incremental() {
    let first = parse(
        "我的 C 盘快满了，帮我腾出 30GB，微信聊天记录不能动，开发环境也不能影响",
        false,
        &[],
    )
    .unwrap();
    assert_eq!(first.drive, Some('C'));
    assert_eq!(first.goal, Some(30 * GIB));
    assert_eq!(first.keep_software, ["微信"]);
    assert_eq!(first.keep_development, Some(true));
    assert_eq!(first.keep_models, None);
    assert!(first.warnings.is_empty());

    let second = follow("AI 模型也别动，换个方案");
    assert!(second.alternate && !second.reset);
    assert_eq!(second.keep_models, Some(true));
    assert_eq!(second.goal, None);
    assert_eq!(second.keep_development, None);
    assert!(second.warnings.is_empty());

    let third = follow("改成 5GB，保留最近 14 天");
    assert_eq!(third.goal, Some(5 * GIB));
    assert_eq!(third.keep_days, Some(14));
    assert_eq!(third.strategy, None);
    assert_eq!(follow("只考虑低风险").strategy, Some(0));
    assert_eq!(follow("均衡一点").strategy, Some(1));
    assert_eq!(follow("换成深度方案").strategy, Some(2));
    assert_eq!(follow("换到 e 盘").drive, Some('E'));
    assert_eq!(follow("取消保留 Chrome").remove_software, ["Google Chrome"]);
    let edit = follow("改成 8 GB 并保留微信");
    assert_eq!(edit.goal, Some(8 * GIB));
    assert_eq!(edit.keep_software, ["微信"]);
    assert!(edit.warnings.is_empty());
}

#[test]
fn goals_use_binary_units_and_ignore_disk_statistics() {
    for (text, bytes) in [
        ("帮我释放 1.5 G", GIB + GIB / 2),
        ("腾出０．２５ＴＢ", 256 * GIB),
        ("清理 512MB", GIB / 2),
        ("给我清理方案，目标 0.1 GiB", 107374183),
        ("c: 只剩 2GB，想腾 20g", 20 * GIB),
        ("帮我腾出 5 GB，微信占了 10GB", 5 * GIB),
    ] {
        let edit = parse(text, false, &[]).unwrap_or_else(|| panic!("{text}"));
        assert_eq!(edit.goal, Some(bytes), "{text}");
    }
    assert_eq!(follow("5GB").goal, Some(5 * GIB));
    let edit = parse("D 盘快满了，给我一个方案", false, &[]).unwrap();
    assert_eq!(edit.drive, Some('D'));
    assert_eq!(edit.goal, None);
    assert_eq!(
        parse("给我一个 D 盘清理方案", false, &[]).unwrap().goal,
        None
    );
    for invalid in [
        "改成 0GB",
        "改成 -1GB",
        "改成 1.2.3GB",
        "改成 999999999999 TB",
    ] {
        let edit = follow(invalid);
        assert_eq!(edit.goal, None);
        assert!(!edit.warnings.is_empty());
    }
}

#[test]
fn aliases_resolve_to_inventory_spelling_and_respect_boundaries() {
    let software = [
        "Google Chrome",
        "Microsoft Edge",
        "WeChat",
        "企业微信",
        "Go",
        "Visual Studio",
        "Visual Studio Code",
        "自研工具",
        "QQ",
    ]
    .map(String::from);
    let e = parse(
        "保留谷歌浏览器、EDGE 和 VS Code，微信和自研工具别动",
        true,
        &software,
    )
    .unwrap();
    assert_eq!(
        e.keep_software,
        [
            "Google Chrome",
            "Microsoft Edge",
            "Visual Studio Code",
            "WeChat",
            "自研工具"
        ]
    );
    assert!(e.warnings.is_empty());
    let e = parse(
        "企业微信和 Google Chrome 别动，取消保留微信",
        true,
        &software,
    )
    .unwrap();
    assert_eq!(e.keep_software, ["企业微信", "Google Chrome"]);
    assert_eq!(e.remove_software, ["WeChat"]);
    let e = parse("保留 QQMusic 和 GoLand", true, &software).unwrap();
    assert!(e.keep_software.is_empty() && !e.warnings.is_empty());
    let mixed = follow("保留微信、QQ 和取消保留 Chrome");
    assert_eq!(mixed.keep_software, ["微信", "QQ"]);
    assert_eq!(mixed.remove_software, ["Google Chrome"]);
    assert!(mixed.warnings.is_empty());
}

#[test]
fn unknown_constraints_surface_even_alongside_known_ones() {
    for text in [
        "照片不能动",
        "不要清理我的报税资料",
        "帮我释放 3G 但别删下载目录",
        "保留微信和重要文档",
        "保留最近0天",
        "保留微信 取消保留 Chrome",
    ] {
        let e = follow(text);
        assert!(!e.warnings.is_empty(), "{text}");
        assert!(!e.reset && e.remove_software.is_empty());
    }
}

#[test]
fn explicit_opt_out_is_scoped_and_negation_is_respected() {
    let e = follow("不用保留开发环境，取消保护 AI 模型，微信不能删，Chrome 可以动了");
    assert_eq!(e.keep_development, Some(false));
    assert_eq!(e.keep_models, Some(false));
    assert_eq!(e.keep_software, ["微信"]);
    assert_eq!(e.remove_software, ["Google Chrome"]);
    let e = follow("不要重置方案，别换个方案，不要取消保留微信，不要深度清理，开发环境不要动");
    assert!(e.remove_software.is_empty() && !e.reset && !e.alternate);
    assert_ne!(e.strategy, Some(2));
    assert_eq!(e.keep_development, Some(true));
    assert!(follow("重置方案").reset);
    assert_eq!(follow("取消时间限制").keep_days, Some(0));
    assert_eq!(follow("最近两周别动").keep_days, Some(14));
    assert_eq!(follow("保留近三个月").keep_days, Some(90));
    assert_eq!(follow("别碰开发环境").keep_development, Some(true));
    assert_eq!(follow("不可以动微信").keep_software, ["微信"]);
    assert_eq!(follow("别把微信删了").keep_software, ["微信"]);
    assert_eq!(follow("不要太激进").strategy, Some(0));
    assert_eq!(follow("取消对 AI 模型的保护").keep_models, Some(false));
}

#[test]
fn only_a_plan_can_start_a_conversation() {
    for text in [
        "保留微信",
        "取消保留 Chrome",
        "最近 30 天",
        "换个方案",
        "重置",
        "5GB",
        "改成 5GB",
        "只考虑低风险",
        "D盘",
    ] {
        assert!(parse(text, false, &[]).is_none(), "{text}");
    }
}

#[test]
fn other_chat_and_execution_requests_are_not_edits_even_during_a_plan() {
    for text in [
        "",
        "你好",
        "我的 C 盘快满了，什么占用最多？",
        "C 盘只剩 2 GB",
        "C盘，什么文件最大？",
        "微信占了 30GB",
        "微信占用大约 30GB",
        "只剩大概 5 GB",
        "上次清理释放了 5GB",
        "最近 7 天新增文件",
        "最近一周的增量",
        "帮我查看低风险文件",
        "把低风险的都删了",
        "深度学习模型占用",
        "哪些文件可以删除？",
        "能释放多少空间？",
        "为什么要保留微信？",
        "解释一下这个清理方案",
        "低风险是什么意思",
        "最近 7 天增加了多少？",
        "能腾出 30GB 吗？",
        "帮我删除 5GB 的文件",
        "直接清理 C 盘",
        "执行这个清理方案",
        "清空回收站",
        "不要生成清理方案",
        "不要释放 5GB",
        "不要重置方案",
        "不要换个方案",
    ] {
        for active in [true, false] {
            assert!(parse(text, active, &[]).is_none(), "{text} ({active})");
        }
    }
}

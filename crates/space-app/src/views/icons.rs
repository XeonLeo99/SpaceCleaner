use crate::theme::{AppleTheme, ThemeMode};
use gpui::{Div, Rgba, div, prelude::*, px, rgba};
use std::borrow::Cow;

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct FileBadge {
    pub tag: Cow<'static, str>,
    pub fg: Rgba,
}

fn palette_color(hex: u32) -> Rgba {
    rgba((hex << 8) | 0xff)
}

pub(crate) fn classify_file_badge(lname: &str, t: AppleTheme) -> FileBadge {
    let ext = lname.rsplit_once('.').map(|(_, ext)| ext).unwrap_or("");
    let dark = t.mode == ThemeMode::Dark;
    let blue = if dark { 0x60a5fa } else { 0x0066cc };
    let cyan = if dark { 0x22d3ee } else { 0x0284c7 };
    let indigo = if dark { 0x818cf8 } else { 0x4f46e5 };
    let violet = if dark { 0xa78bfa } else { 0x7c3aed };
    let amber = if dark { 0xfbbf24 } else { 0xd97706 };
    let orange = if dark { 0xfb923c } else { 0xea580c };
    let red = if dark { 0xf87171 } else { 0xdc2626 };
    let rose = if dark { 0xf472b6 } else { 0xdb2777 };
    let green = if dark { 0x34d399 } else { 0x059669 };

    match ext {
        // Distinct archive colors inspired by Arke (zip vs rar vs 7z)
        "zip" => FileBadge {
            tag: "ZIP".into(),
            fg: palette_color(amber),
        },
        "rar" => FileBadge {
            tag: "RAR".into(),
            fg: palette_color(violet),
        },
        "7z" => FileBadge {
            tag: "7Z".into(),
            fg: palette_color(cyan),
        },
        "tar" | "gz" | "xz" | "bz2" | "zst" | "tgz" | "cab" | "whl" => FileBadge {
            tag: "ARC".into(),
            fg: palette_color(amber),
        },

        // Disk images, virtualization & executables
        "iso" | "img" | "vhd" | "vhdx" | "vmdk" | "wim" | "esd" => FileBadge {
            tag: "ISO".into(),
            fg: palette_color(indigo),
        },
        "exe" | "msi" | "msix" | "appx" => FileBadge {
            tag: ext.to_ascii_uppercase().into(),
            fg: palette_color(blue),
        },
        "dll" | "sys" | "drv" | "ocx" | "pdb" | "lib" => FileBadge {
            tag: ext.to_ascii_uppercase().into(),
            fg: t.text_secondary,
        },

        // Documents & spreadsheets
        "pdf" => FileBadge {
            tag: "PDF".into(),
            fg: palette_color(red),
        },
        "doc" | "docx" | "rtf" | "odt" => FileBadge {
            tag: "DOC".into(),
            fg: palette_color(blue),
        },
        "xls" | "xlsx" | "csv" | "ods" => FileBadge {
            tag: "XLS".into(),
            fg: palette_color(green),
        },
        "ppt" | "pptx" | "odp" => FileBadge {
            tag: "PPT".into(),
            fg: palette_color(orange),
        },
        "md" | "markdown" => FileBadge {
            tag: "MD".into(),
            fg: palette_color(cyan),
        },
        "txt" | "nfo" => FileBadge {
            tag: "TXT".into(),
            fg: t.text_secondary,
        },

        // Source code & scripts
        "rs" => FileBadge {
            tag: "RS".into(),
            fg: palette_color(orange),
        },
        "py" | "pyw" | "ipynb" => FileBadge {
            tag: "PY".into(),
            fg: palette_color(blue),
        },
        "ts" | "tsx" | "mts" => FileBadge {
            tag: "TS".into(),
            fg: palette_color(cyan),
        },
        "js" | "jsx" | "mjs" | "cjs" => FileBadge {
            tag: "JS".into(),
            fg: palette_color(amber),
        },
        "c" | "cpp" | "cc" | "h" | "hpp" => FileBadge {
            tag: "C+".into(),
            fg: palette_color(indigo),
        },
        "go" => FileBadge {
            tag: "GO".into(),
            fg: palette_color(cyan),
        },
        "java" | "kt" | "kts" | "jar" => FileBadge {
            tag: "JVM".into(),
            fg: palette_color(orange),
        },
        "cs" | "fs" | "vb" => FileBadge {
            tag: "CS".into(),
            fg: palette_color(violet),
        },
        "ps1" | "bat" | "cmd" | "sh" | "bash" | "zsh" => FileBadge {
            tag: "SH".into(),
            fg: palette_color(green),
        },
        "html" | "htm" | "css" | "scss" => FileBadge {
            tag: "WEB".into(),
            fg: palette_color(rose),
        },

        // Config, DB & logs
        "json" | "toml" | "yaml" | "yml" | "xml" | "ini" | "cfg" | "conf" | "env" => FileBadge {
            tag: "CFG".into(),
            fg: palette_color(indigo),
        },
        "sql" | "db" | "sqlite" | "sqlite3" | "mdb" => FileBadge {
            tag: "DB".into(),
            fg: palette_color(violet),
        },
        "log" => FileBadge {
            tag: "LOG".into(),
            fg: palette_color(amber),
        },
        "tmp" | "temp" | "bak" | "old" | "dmp" | "crdownload" | "part" | "etl" => FileBadge {
            tag: if ext == "dmp" { "DMP" } else { "TMP" }.into(),
            fg: palette_color(amber),
        },

        // Images, video, audio & 3D
        "png" | "jpg" | "jpeg" | "webp" | "gif" | "bmp" | "ico" | "heic" | "heif" | "tif"
        | "tiff" | "psd" | "raw" | "svg" => FileBadge {
            tag: if ext == "svg" { "SVG" } else { "IMG" }.into(),
            fg: palette_color(rose),
        },
        "mp4" | "mkv" | "avi" | "mov" | "wmv" | "flv" | "webm" | "m4v" => FileBadge {
            tag: "VID".into(),
            fg: palette_color(violet),
        },
        "mp3" | "flac" | "wav" | "aac" | "ogg" | "m4a" | "opus" => FileBadge {
            tag: "AUD".into(),
            fg: palette_color(green),
        },

        // AI / ML models & packages
        "gguf" | "safetensors" | "onnx" | "pt" | "pth" | "ckpt" | "bin" => FileBadge {
            tag: if ext == "bin" { "BIN" } else { "AI" }.into(),
            fg: palette_color(blue),
        },

        _ => {
            let tag = if !ext.is_empty() && ext.is_ascii() && ext.len() <= 3 {
                Cow::Owned(ext.to_ascii_uppercase())
            } else {
                Cow::Borrowed("FILE")
            };
            FileBadge {
                tag,
                fg: t.text_tertiary,
            }
        }
    }
}

pub(crate) fn node_icon(
    lname: &str,
    is_dir: bool,
    redline: bool,
    picked: bool,
    t: AppleTheme,
) -> Div {
    if picked {
        return div()
            .w(px(22.))
            .h(px(18.))
            .flex_shrink_0()
            .rounded(px(5.))
            .flex()
            .items_center()
            .justify_center()
            .bg(t.accent)
            .text_xs()
            .font_weight(gpui::FontWeight::BOLD)
            .text_color(gpui::rgb(0xffffff))
            .child("✓");
    }

    if is_dir {
        return div()
            .w(px(22.))
            .h(px(18.))
            .flex_shrink_0()
            .rounded(px(5.))
            .flex()
            .items_center()
            .justify_center()
            .text_size(px(13.))
            .when(redline, |el| el.bg(t.danger_soft))
            .child("📂");
    }

    let badge = classify_file_badge(lname, t);
    let bg_alpha = if t.mode == ThemeMode::Dark {
        0.18
    } else {
        0.11
    };
    let border_alpha = if t.mode == ThemeMode::Dark {
        0.34
    } else {
        0.26
    };
    div()
        .w(px(24.))
        .h(px(18.))
        .flex_shrink_0()
        .rounded(px(4.5))
        .border_1()
        .border_color(badge.fg.opacity(border_alpha))
        .bg(badge.fg.opacity(bg_alpha))
        .flex()
        .items_center()
        .justify_center()
        .text_size(px(8.5))
        .font_weight(gpui::FontWeight::BOLD)
        .text_color(badge.fg)
        .child(gpui::SharedString::from(badge.tag))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn archives_and_common_types_keep_arke_style_distinction() {
        let t = AppleTheme::from_mode(ThemeMode::Light, space_ai::store::Density::Standard);
        let zip = classify_file_badge("bundle.zip", t);
        let rar = classify_file_badge("bundle.rar", t);
        let seven = classify_file_badge("bundle.7z", t);
        assert_eq!(zip.tag, "ZIP");
        assert_eq!(rar.tag, "RAR");
        assert_eq!(seven.tag, "7Z");
        assert_ne!(zip.fg, rar.fg);
        assert_ne!(rar.fg, seven.fg);

        assert_eq!(classify_file_badge("model.gguf", t).tag, "AI");
        assert_eq!(classify_file_badge("report.pdf", t).tag, "PDF");
        assert_eq!(classify_file_badge("setup.exe", t).tag, "EXE");
        assert_eq!(classify_file_badge("main.rs", t).tag, "RS");
        assert_eq!(classify_file_badge("movie.mkv", t).tag, "VID");
    }
}

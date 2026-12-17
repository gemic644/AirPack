//! Text for the interface: sizes, totals, dates and file types.

use std::time::SystemTime;

use cpui::IconName;

/// Formats a byte count for display.
pub fn size_text(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KiB", "MiB", "GiB", "TiB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit + 1 < UNITS.len() {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        return format!("{bytes} B");
    }
    // Rounding can carry the value to the next unit: 1023.99 KiB would show as 1024.0 KiB.
    if (value * 10.0).round() >= 10240.0 && unit + 1 < UNITS.len() {
        value /= 1024.0;
        unit += 1;
    }
    format!("{value:.1} {}", UNITS[unit])
}

/// A byte count with thousands separators, such as `14,764`.
pub fn bytes_text(bytes: u64) -> String {
    let digits = bytes.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (i, ch) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

/// The status line of a set of entries, as "总计 12 个文件 (14.4 KiB, 14,764 字节)".
pub fn totals_text(files: u64, folders: u64, bytes: u64) -> String {
    let mut text = format!("总计 {files} 个文件");
    if folders > 0 {
        text.push_str(&format!("、{folders} 个文件夹"));
    }
    format!("{text} ({}, {} 字节)", size_text(bytes), bytes_text(bytes))
}

/// A modification time as `2026-11-29 15:31`, with seconds when asked for. A time that is
/// not a wall clock in the machine's zone is shown as the archive stored it.
pub fn time_text(time: SystemTime, zone_known: bool, seconds: bool) -> String {
    let Some(c) = airpack_core::time::civil(time, zone_known) else {
        return "—".into();
    };
    if !(0..=9999).contains(&c.year) {
        return "—".into();
    }
    let (month, day) = (c.month.min(12), c.day.min(31));
    if seconds {
        format!(
            "{:04}-{month:02}-{day:02} {:02}:{:02}:{:02}",
            c.year, c.hour, c.minute, c.second
        )
    } else {
        format!(
            "{:04}-{month:02}-{day:02} {:02}:{:02}",
            c.year, c.hour, c.minute
        )
    }
}

/// The icon and the type name of a file, by its extension.
pub fn kind_of(name: &str) -> (IconName, String) {
    // A name that begins with a dot, or ends with one, has no extension.
    let has_ext = name
        .rfind('.')
        .is_some_and(|at| at > 0 && at + 1 < name.len());
    let ext = if has_ext {
        name.rsplit('.').next().unwrap_or("").to_ascii_lowercase()
    } else {
        String::new()
    };
    let (icon, label): (IconName, &str) = match ext.as_str() {
        "7z" | "zip" | "ipa" | "ipsw" | "rar" | "iso" | "cab" | "rpm" | "cpio" | "tar" | "gz"
        | "tgz" | "bz2" | "tbz2" | "tbz" | "xz" | "txz" | "zst" | "tzst" => {
            (IconName::FileArchive, "压缩文件")
        }
        "txt" | "md" | "log" | "csv" => (IconName::FileText, "文本文档"),
        "pdf" => (IconName::FileText, "PDF 文档"),
        "doc" | "docx" => (IconName::FileText, "Word 文档"),
        "xls" | "xlsx" => (IconName::FileText, "Excel 工作表"),
        "ppt" | "pptx" => (IconName::FileText, "PowerPoint 演示文稿"),
        "png" => (IconName::FileImage, "PNG 图片"),
        "jpg" | "jpeg" => (IconName::FileImage, "JPEG 图片"),
        "gif" | "webp" | "bmp" | "svg" => (IconName::FileImage, "图片"),
        "mp3" | "wav" | "flac" | "ogg" => (IconName::FileAudio, "音频文件"),
        "mp4" | "mkv" | "avi" | "mov" => (IconName::FileVideo, "视频文件"),
        "rs" | "c" | "h" | "cpp" | "js" | "ts" | "py" | "go" => (IconName::FileCode, "源代码"),
        "json" => (IconName::FileJson, "JSON 文件"),
        "toml" | "yaml" | "yml" | "ini" => (IconName::FileConfig, "配置文件"),
        "exe" => (IconName::FileBinary, "应用程序"),
        "dll" => (IconName::FileBinary, "动态链接库"),
        _ if !has_ext => (IconName::File, "文件"),
        _ => (IconName::File, ""),
    };
    if label.is_empty() {
        return (icon, format!("{} 文件", ext.to_uppercase()));
    }
    (icon, label.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_and_totals_read_as_in_a_file_manager() {
        assert_eq!(size_text(0), "0 B");
        assert_eq!(size_text(14_764), "14.4 KiB");
        // A value that rounds up to the next unit is shown in that unit.
        assert_eq!(size_text(1024 * 1024 - 1), "1.0 MiB");
        assert_eq!(size_text(1024 * 1024), "1.0 MiB");
        assert_eq!(size_text(1024 - 1), "1023 B");
        assert_eq!(size_text(1024 * 1024 * 1024 - 513), "1.0 GiB");
        assert_eq!(bytes_text(14_764), "14,764");
        assert_eq!(bytes_text(999), "999");
        assert_eq!(
            totals_text(12, 0, 14_764),
            "总计 12 个文件 (14.4 KiB, 14,764 字节)"
        );
        assert_eq!(
            totals_text(1, 2, 1024),
            "总计 1 个文件、2 个文件夹 (1.0 KiB, 1,024 字节)"
        );
    }

    #[test]
    fn file_types_name_common_extensions() {
        assert_eq!(kind_of("readme.txt").1, "文本文档");
        assert_eq!(kind_of("photo.PNG").1, "PNG 图片");
        assert_eq!(kind_of("data.bin").1, "BIN 文件");
        assert_eq!(kind_of("LICENSE").1, "文件");
        // A name that begins or ends with a dot has no extension.
        assert_eq!(kind_of(".gitignore").1, "文件");
        assert_eq!(kind_of(".env").1, "文件");
        assert_eq!(kind_of("file.").1, "文件");
    }

    #[test]
    fn a_wall_clock_without_a_zone_is_shown_as_stored() {
        let t = SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_763_705_409);
        assert_eq!(time_text(t, false, true), "2025-11-21 06:10:09");
        assert_eq!(time_text(t, false, false), "2025-11-21 06:10");
    }
}

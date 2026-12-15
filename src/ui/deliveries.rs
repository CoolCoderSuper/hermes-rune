use super::*;
use std::ops::Range;
use std::path::Path;

fn delivery(line: &str) -> Option<&str> {
    let target = line
        .trim()
        .strip_prefix("MEDIA:")?
        .trim()
        .trim_matches(['"', '\'', '\x60']);
    let bytes = target.as_bytes();
    let drive = bytes.len() > 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && matches!(bytes[2], b'/' | b'\\');
    let local = drive || (target.starts_with('/') && !target.starts_with("//"));
    (local && !target.ends_with(['/', '\\']) && !target.contains(['\0', '"'])).then_some(target)
}

fn blocks(src: &str) -> Vec<(Range<usize>, &str)> {
    let mut found = Vec::new();
    if !src.contains("MEDIA:") {
        return found;
    }
    let mut fence: Option<(char, usize)> = None;
    let mut start = 0;
    for line in src.split_inclusive('\n') {
        let end = start + line.len();
        let trimmed = line.trim_start();
        if let Some((ch, len)) = fence {
            if trimmed.trim_end().len() >= len && trimmed.trim_end().trim_matches(ch).is_empty() {
                fence = None;
            }
        } else if trimmed.starts_with("~~~") || trimmed.starts_with("\x60\x60\x60") {
            let ch = trimmed.chars().next().unwrap();
            fence = Some((ch, trimmed.len() - trimmed.trim_start_matches(ch).len()));
        } else if !line.starts_with("    ")
            && !line.starts_with('\t')
            && let Some(path) = delivery(line)
        {
            found.push((start..end, path));
        }
        start = end;
    }
    found
}

pub fn deliveries(key: &str, src: &str, render: &dyn Fn(Range<usize>) -> El) -> Option<El> {
    let files = blocks(src);
    if files.is_empty() {
        return None;
    }
    let mut body = col().w_full().gap(10.0);
    let mut start = 0;
    for (range, path) in files {
        if !src[start..range.start].trim().is_empty() {
            body = body.child(render(start..range.start));
        }
        body = body.child(card(&format!("{key}-file-{}", range.start), path));
        start = range.end;
    }
    if !src[start..].trim().is_empty() {
        body = body.child(render(start..src.len()));
    }
    Some(body)
}

fn card(key: &str, path: &str) -> El {
    let name = path.rsplit(['/', '\\']).next().unwrap_or(path);
    let ext = Path::new(name)
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("file")
        .to_ascii_lowercase();
    let copy = path.to_owned();
    let reveal = path.to_owned();
    let row = row()
        .key(key.to_owned())
        .fill(PANEL)
        .center_y()
        .w_full()
        .padding(10.0)
        .gap(9.0)
        .child(
            el().fill(ACCENT_SURFACE)
                .radius(6.0)
                .px(8.0)
                .h(30.0)
                .center()
                .child(label(
                    ext.chars().take(5).collect::<String>().to_uppercase(),
                    META,
                    ACCENT,
                )),
        )
        .child(
            label(name, STRONG, INK)
                .help(path.to_owned())
                .grow(1.0)
                .min_w(0.0)
                .truncate(),
        )
        .child(
            icon_button(&format!("{key}-copy"), "Copy file path", &ic::COPY).on_press(
                move |_: &mut Desktop, tx: &mut Tx| {
                    tx.copy(copy.clone());
                },
            ),
        );
    #[cfg(windows)]
    let row = if matches!(
        ext.as_str(),
        "csv"
            | "tsv"
            | "md"
            | "txt"
            | "json"
            | "log"
            | "png"
            | "jpg"
            | "jpeg"
            | "gif"
            | "webp"
            | "pdf"
            | "mp3"
            | "wav"
            | "mp4"
            | "webm"
    ) && Path::new(path).is_absolute()
    {
        let file = path.to_owned();
        row.child(
            button(&format!("{key}-preview"), "Preview").on_press(move |s: &mut Desktop| {
                s.sync_browser_session();
                s.browser.open_file(file.clone().into());
            }),
        )
    } else {
        row
    };
    framed(
        row.child(button(&format!("{key}-show"), "Show in folder").on_press(
            move |s: &mut Desktop, tx: &mut Tx| {
                if !Path::new(&reveal).is_file() || tx.reveal_path(&reveal).is_err() {
                    s.error = Some("Could not locate this file on this computer.".into());
                }
            },
        )),
    )
}

#[test]
fn delivery_boundaries() {
    let src =
        "Scores 🎯\r\nMEDIA:C:/My Files/score.csv\r\n\nArchive\nMEDIA:\"C:\\My Files\\all.zip\"";
    let files = blocks(src);
    assert_eq!(files.len(), 2);
    assert_eq!(&src[..files[0].0.start], "Scores 🎯\r\n");
    assert_eq!(files[0].1, "C:/My Files/score.csv");
    assert_eq!(files[1].1, "C:\\My Files\\all.zip");
    assert!(blocks("~~~text\nMEDIA:/code.txt\n~~~\nMEDIA://server/share\n    MEDIA:/indent\nsee MEDIA:/inline\nMEDIA:relative").is_empty());
}

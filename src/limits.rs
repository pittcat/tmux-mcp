#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct LimitedLines {
    pub lines: Vec<String>,
    pub truncated: bool,
    pub truncated_lines: usize,
    pub truncated_bytes: usize,
}

pub fn tail_truncate_text(text: &str, max_bytes: usize) -> &str {
    if max_bytes == 0 || text.len() <= max_bytes {
        return if max_bytes == 0 { "" } else { text };
    }
    let mut start = text.len().saturating_sub(max_bytes);
    while start < text.len() && !text.is_char_boundary(start) {
        start += 1;
    }
    &text[start..]
}

fn encoded_size(lines: &[String]) -> usize {
    lines.iter().map(|line| line.len()).sum::<usize>() + lines.len().saturating_sub(1)
}

pub fn limit_lines(
    lines: Vec<String>,
    max_lines: Option<usize>,
    max_bytes: Option<usize>,
) -> LimitedLines {
    let mut kept = lines;
    let mut truncated_lines = 0usize;
    let mut truncated_bytes = 0usize;

    if let Some(max_lines) = max_lines {
        if kept.len() > max_lines {
            let drop_count = kept.len() - max_lines;
            let dropped: Vec<String> = kept[..drop_count].to_vec();
            let dropped_bytes = encoded_size(&dropped);
            kept = kept[drop_count..].to_vec();
            truncated_lines += drop_count;
            truncated_bytes += dropped_bytes;
        }
    }

    if let Some(max_bytes) = max_bytes {
        while !kept.is_empty() && encoded_size(&kept) > max_bytes {
            if kept.len() == 1 {
                let line = &kept[0];
                let tail = tail_truncate_text(line, max_bytes).to_string();
                let dropped = line.len().saturating_sub(tail.len());
                if dropped > 0 {
                    truncated_bytes += dropped;
                }
                kept[0] = tail;
                break;
            }
            let removed = kept.remove(0);
            truncated_lines += 1;
            truncated_bytes += removed.len() + 1;
        }
    }

    let truncated = truncated_lines > 0 || truncated_bytes > 0;
    LimitedLines {
        lines: kept,
        truncated,
        truncated_lines,
        truncated_bytes,
    }
}

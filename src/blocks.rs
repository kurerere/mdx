use std::ops::Range;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum FenceKind {
    Fenced {
        marker: char,
        len: usize,
        info: String,
        indent: String,
    },
    Indented,
}

fn split_container_prefix(line: &str) -> (&str, &str) {
    let mut split = 0usize;
    for (idx, ch) in line.char_indices() {
        match ch {
            ' ' | '\t' | '>' => split = idx + ch.len_utf8(),
            _ => break,
        }
    }
    line.split_at(split)
}

fn strip_container_prefix<'a>(line: &'a str, prefix: &str) -> &'a str {
    if prefix.is_empty() {
        return line;
    }
    if let Some(rest) = line.strip_prefix(prefix) {
        return rest;
    }
    let trimmed_prefix = prefix.trim_end_matches([' ', '\t']);
    if !trimmed_prefix.is_empty() && line == trimmed_prefix {
        return "";
    }
    let lb = line.as_bytes();
    let pb = prefix.as_bytes();
    let mut i = 0usize;
    let mut j = 0usize;
    while i < lb.len() && j < pb.len() {
        if lb[i] == pb[j] || (pb[j] == b' ' && lb[i] == b'\t') {
            i += 1;
            j += 1;
        } else if pb[j] == b' ' || pb[j] == b'\t' {
            j += 1;
        } else {
            break;
        }
    }
    &line[i..]
}

pub(crate) fn detect_fence_with_kind(
    slice: &str,
    line_start: usize,
    is_fenced: bool,
) -> (FenceKind, Option<String>) {
    let tail = &slice[line_start..];
    let first_line = tail.split('\n').next().unwrap_or("").trim_end_matches('\r');
    let (indent, rest) = if is_fenced {
        split_container_prefix(first_line)
    } else {
        let lead = first_line.bytes().take_while(|&b| b == b' ').count().min(3);
        first_line.split_at(lead)
    };

    for marker in ['`', '~'] {
        let len = rest.bytes().take_while(|&b| b == marker as u8).count();
        if len >= 3 {
            let info = rest[len..].trim_end().to_owned();
            let language = info.split_whitespace().next().map(str::to_owned);
            return (
                FenceKind::Fenced {
                    marker,
                    len,
                    info,
                    indent: indent.to_owned(),
                },
                language,
            );
        }
    }

    (FenceKind::Indented, None)
}

pub(crate) fn set_fence_language(fence: &mut FenceKind, language: Option<&str>) {
    let clean = language
        .and_then(|s| s.split_whitespace().next())
        .filter(|s| !s.is_empty());

    match fence {
        FenceKind::Fenced { info, .. } => {
            let trimmed = info.trim_start();
            let rest = if let Some(pos) = trimmed.find(char::is_whitespace) {
                trimmed[pos..].trim_start()
            } else {
                ""
            };
            *info = match (clean, rest.is_empty()) {
                (Some(lang), true) => lang.to_owned(),
                (Some(lang), false) => format!("{lang} {rest}"),
                (None, true) => String::new(),
                (None, false) => rest.to_owned(),
            };
        }
        FenceKind::Indented => {
            if let Some(lang) = clean {
                *fence = FenceKind::Fenced {
                    marker: '`',
                    len: 3,
                    info: lang.to_owned(),
                    indent: String::new(),
                };
            }
        }
    }
}

pub(crate) fn extract_link_ref_defs(source: &str, ranges: &[Range<usize>]) -> String {
    let mut defs = Vec::new();
    let mut cursor = 0usize;
    for range in ranges {
        if range.start > cursor
            && let Some(gap) = source.get(cursor..range.start)
        {
            for line in gap.lines() {
                if !line.trim().is_empty() {
                    defs.push(line);
                }
            }
        }
        cursor = cursor.max(range.end);
    }
    if cursor < source.len()
        && let Some(gap) = source.get(cursor..)
    {
        for line in gap.lines() {
            if !line.trim().is_empty() {
                defs.push(line);
            }
        }
    }
    defs.join("\n")
}

pub(crate) fn code_block_body(raw: &str, fence: &FenceKind) -> String {
    match fence {
        FenceKind::Fenced {
            marker,
            len,
            indent,
            ..
        } => {
            let mut lines: Vec<&str> = raw.split('\n').map(|l| l.trim_end_matches('\r')).collect();
            if !lines.is_empty() {
                lines.remove(0);
            }
            if let Some(last) = lines.last() {
                let trimmed = strip_container_prefix(last, indent).trim();
                if trimmed.len() >= *len && trimmed.chars().all(|c| c == *marker) {
                    lines.pop();
                }
            }
            if indent.is_empty() {
                lines.join("\n")
            } else {
                lines
                    .into_iter()
                    .map(|l| strip_container_prefix(l, indent))
                    .collect::<Vec<_>>()
                    .join("\n")
            }
        }
        FenceKind::Indented => raw
            .split('\n')
            .map(|l| {
                let line = l.trim_end_matches('\r');
                if let Some(stripped) = line.strip_prefix("    ") {
                    stripped
                } else if let Some(stripped) = line.strip_prefix('\t') {
                    stripped
                } else {
                    let spaces = line.bytes().take_while(|&b| b == b' ').count().min(4);
                    &line[spaces..]
                }
            })
            .collect::<Vec<_>>()
            .join("\n"),
    }
}

fn max_marker_run(body: &str, marker: char) -> usize {
    let mut best = 0usize;
    let mut run = 0usize;
    for ch in body.chars() {
        if ch == marker {
            run += 1;
            best = best.max(run);
        } else {
            run = 0;
        }
    }
    best
}

pub(crate) fn serialize_code_block(fence: &FenceKind, body: &str) -> String {
    match fence {
        FenceKind::Fenced {
            marker,
            len,
            info,
            indent,
        } => {
            let fence_len = (*len).max(max_marker_run(body, *marker) + 1).max(3);
            let fence_str: String = std::iter::repeat_n(*marker, fence_len).collect();
            let clean_body = body.strip_suffix('\n').unwrap_or(body);
            if clean_body.is_empty() {
                format!("{indent}{fence_str}{info}\n{indent}{fence_str}")
            } else if indent.is_empty() {
                format!("{fence_str}{info}\n{clean_body}\n{fence_str}")
            } else {
                let empty_prefix = indent.trim_end_matches([' ', '\t']);
                let prefixed_body = clean_body
                    .split('\n')
                    .map(|line| {
                        if line.is_empty() {
                            empty_prefix.to_owned()
                        } else {
                            format!("{indent}{line}")
                        }
                    })
                    .collect::<Vec<_>>()
                    .join("\n");
                format!("{indent}{fence_str}{info}\n{prefixed_body}\n{indent}{fence_str}")
            }
        }
        FenceKind::Indented => body
            .split('\n')
            .map(|line| {
                if line.is_empty() {
                    String::new()
                } else {
                    format!("    {line}")
                }
            })
            .collect::<Vec<_>>()
            .join("\n"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn code_block_body_and_serialize_preserve_fences_and_escape_inner_backticks() {
        let fence = FenceKind::Fenced {
            marker: '`',
            len: 3,
            info: "rust".to_owned(),
            indent: String::new(),
        };
        let raw = "```rust\nfn main() {\n    println!(\"hi\");\n}\n```";
        let body = code_block_body(raw, &fence);
        assert_eq!(body, "fn main() {\n    println!(\"hi\");\n}");
        assert_eq!(serialize_code_block(&fence, &body), raw);

        let with_backticks = "let s = \"```md\";";
        let escaped = serialize_code_block(&fence, with_backticks);
        assert!(escaped.starts_with("````rust\n"));
        assert!(escaped.ends_with("\n````"));
    }

    #[test]
    fn extract_link_ref_defs_collects_outside_covered_ranges() {
        let src = "# Head\n\nBody [x][ref].\n\n[ref]: https://example.com\n";
        let defs = extract_link_ref_defs(src, &[0..6, 8..22]);
        assert_eq!(defs, "[ref]: https://example.com");
    }

    #[test]
    fn set_fence_language_updates_fenced_preserves_meta_and_upgrades_indented() {
        let mut fence = FenceKind::Fenced {
            marker: '`',
            len: 3,
            info: "rust title=\"a.rs\"".to_owned(),
            indent: String::new(),
        };
        set_fence_language(&mut fence, Some("go"));
        assert_eq!(
            fence,
            FenceKind::Fenced {
                marker: '`',
                len: 3,
                info: "go title=\"a.rs\"".to_owned(),
                indent: String::new(),
            }
        );

        set_fence_language(&mut fence, None);
        assert_eq!(
            fence,
            FenceKind::Fenced {
                marker: '`',
                len: 3,
                info: "title=\"a.rs\"".to_owned(),
                indent: String::new(),
            }
        );

        let mut plain_fence = FenceKind::Fenced {
            marker: '`',
            len: 3,
            info: "python".to_owned(),
            indent: "  ".to_owned(),
        };
        set_fence_language(&mut plain_fence, Some("   "));
        assert_eq!(
            plain_fence,
            FenceKind::Fenced {
                marker: '`',
                len: 3,
                info: String::new(),
                indent: "  ".to_owned(),
            }
        );

        let mut indented = FenceKind::Indented;
        set_fence_language(&mut indented, None);
        assert_eq!(indented, FenceKind::Indented);

        set_fence_language(&mut indented, Some("typescript"));
        assert_eq!(
            indented,
            FenceKind::Fenced {
                marker: '`',
                len: 3,
                info: "typescript".to_owned(),
                indent: String::new(),
            }
        );
    }

    #[test]
    fn p0_container_prefixed_fenced_code_round_trips_cleanly() {
        let quoted = "> ```rust\n> fn f() {}\n> ```";
        let (fence, lang) = detect_fence_with_kind(quoted, 0, true);
        assert_eq!(lang.as_deref(), Some("rust"));
        let body = code_block_body(quoted, &fence);
        assert_eq!(body, "fn f() {}");
        assert_eq!(serialize_code_block(&fence, &body), quoted);

        let nested = "    ```python\n    print(1)\n    ```";
        let (nfence, nlang) = detect_fence_with_kind(nested, 0, true);
        assert_eq!(nlang.as_deref(), Some("python"));
        let nbody = code_block_body(nested, &nfence);
        assert_eq!(nbody, "print(1)");
        assert_eq!(serialize_code_block(&nfence, &nbody), nested);
    }
}

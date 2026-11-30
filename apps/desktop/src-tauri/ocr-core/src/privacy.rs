use std::net::{Ipv4Addr, Ipv6Addr};
use std::ops::Range;
use std::sync::LazyLock;

use regex::{Match, Regex};

use crate::{
    MAX_SUGGESTIONS, MaskSuggestion, OcrError, OcrResult, OcrWord, PixelRect, SensitiveKind,
};

struct Pattern {
    kind: SensitiveKind,
    regex: Regex,
    value_capture: bool,
    valid: fn(&str, &Range<usize>) -> bool,
}

static PATTERNS: LazyLock<[Pattern; 8]> = LazyLock::new(|| {
    use SensitiveKind::*;
    let pattern = |kind, expression: &str, value_capture, valid| Pattern {
        kind,
        regex: Regex::new(expression).expect("valid built-in OCR privacy pattern"),
        value_capture,
        valid,
    };
    [
        pattern(
            Password,
            r#"(?i)\b(?:password|passphrase|passwd|pwd|pin|api[ _-]?key|access[ _-]?token|secret|пароль)[ \t]*[:=][ \t]*("[^"\r\n]+"|'[^'\r\n]+'|[^\s,;]+)"#,
            true,
            |_, _| true,
        ),
        pattern(
            PaymentCard,
            r"[0-9](?:[ -]?[0-9]){12,18}",
            false,
            |line, range| numeric_boundary(line, range) && valid_card(&line[range.clone()]),
        ),
        pattern(
            Email,
            r"[A-Za-z0-9_%+\-]+(?:\.[A-Za-z0-9_%+\-]+)*[ \t]*@[ \t]*[A-Za-z0-9](?:[A-Za-z0-9-]*[A-Za-z0-9])?(?:\.[A-Za-z0-9](?:[A-Za-z0-9-]*[A-Za-z0-9])?)*\.[A-Za-z]{2,63}\b",
            false,
            |_, _| true,
        ),
        pattern(
            IpAddress,
            r"\b(?:[0-9]{1,3}\.){3}[0-9]{1,3}\b",
            false,
            |line, range| {
                let before = &line[..range.start];
                let after = &line[range.end..];
                !before.ends_with('.')
                    && !after
                        .strip_prefix('.')
                        .is_some_and(|rest| rest.starts_with(|c: char| c.is_ascii_digit()))
                    && line[range.clone()].parse::<Ipv4Addr>().is_ok()
            },
        ),
        pattern(
            IpAddress,
            r"(?i)[0-9a-f:.]*:[0-9a-f:.]*",
            false,
            |line, range| {
                let value = line[range.clone()].trim_end_matches('.');
                !line[..range.start].ends_with(|c: char| c.is_alphanumeric() || c == '_')
                    && !line[range.end..].starts_with(|c: char| c.is_alphanumeric() || c == '_')
                    && value.parse::<Ipv6Addr>().is_ok()
            },
        ),
        pattern(
            Phone,
            r"(?:\+[0-9]{1,3}[ .-]?)?(?:\([0-9]{2,5}\)[ .-]?)?[0-9](?:[ .-]?[0-9]){5,13}",
            false,
            |line, range| {
                let value = &line[range.clone()];
                let digits = value.bytes().filter(u8::is_ascii_digit).count();
                numeric_boundary(line, range)
                    && (7..=15).contains(&digits)
                    && (value.starts_with('+')
                        || value.contains('(')
                        || (digits >= 10 && !value.contains('.'))
                        || (digits == 7 && value.as_bytes().get(3) == Some(&b'-')))
            },
        ),
        pattern(
            Identifier,
            r"(?i)\b[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}\b",
            false,
            |_, _| true,
        ),
        pattern(
            Identifier,
            r"(?i)\b(?:(?:(?:user|account|customer|employee|session|order|tax|national)[ _-]?)?(?:id|identifier)|ssn|инн|снилс)[ \t]*[:=#][ \t]*([a-z0-9][a-z0-9_.-]{1,63})\b",
            true,
            |_, _| true,
        ),
    ]
});

/// Find likely sensitive words, mapped to padded black rectangles for user
/// review. Matches never cross OCR lines. Suggestions are heuristic and can
/// miss sensitive content or cover unrelated text inside matched word boxes.
/// The caller must review and apply the masks to the exported pixels.
pub fn suggest_opaque_masks(result: &OcrResult) -> Result<Vec<MaskSuggestion>, OcrError> {
    let mut suggestions = Vec::new();
    for line in result.lines() {
        let mut text = String::new();
        let mut words = Vec::with_capacity(line.len());
        for word in line {
            if !text.is_empty() {
                text.push(' ');
            }
            let start = text.len();
            text.push_str(word.text());
            words.push(start..text.len());
        }
        let mut hits = Vec::new();
        let mut add = |kind, matched: Match<'_>| {
            let first = words.partition_point(|word| word.end <= matched.start());
            let end = words.partition_point(|word| word.start < matched.end());
            if first < end {
                hits.push((first, end, kind));
            }
        };
        for pattern in &*PATTERNS {
            if pattern.value_capture {
                for captures in pattern.regex.captures_iter(&text) {
                    add(pattern.kind, captures.get(1).expect("built-in value group"));
                }
            } else {
                for matched in pattern.regex.find_iter(&text) {
                    if (pattern.valid)(&text, &matched.range()) {
                        add(pattern.kind, matched);
                    }
                }
            }
        }

        // Merge intersecting word ranges and keep the more specific label.
        hits.sort_unstable();
        let mut hits = hits.into_iter().peekable();
        while let Some((first, mut end, mut kind)) = hits.next() {
            while let Some(&next) = hits.peek().filter(|next| next.0 < end) {
                hits.next();
                end = end.max(next.1);
                kind = kind.min(next.2);
            }
            if suggestions.len() == MAX_SUGGESTIONS {
                return Err(OcrError::SuggestionLimitExceeded);
            }
            suggestions.push(MaskSuggestion {
                kind,
                bounds: padded_bounds(&line[first..end], result.dimensions()),
            });
        }
    }
    Ok(suggestions)
}

fn numeric_boundary(line: &str, range: &Range<usize>) -> bool {
    let before = &line[..range.start];
    let after = &line[range.end..];
    let word_char = |c: char| c.is_alphanumeric() || c == '_';
    if before.ends_with(word_char) || after.starts_with(word_char) {
        return false;
    }
    // Reject slices taken out of a longer number (including failed card checks).
    !before
        .trim_end_matches([' ', '-', '.'])
        .ends_with(|c: char| c.is_ascii_digit())
        && !after
            .trim_start_matches([' ', '-', '.'])
            .starts_with(|c: char| c.is_ascii_digit())
}

fn valid_card(value: &str) -> bool {
    let mut digits = value.bytes().rev().filter(u8::is_ascii_digit);
    let Some(last) = digits.next() else {
        return false;
    };
    let mut non_repeat = false;
    let mut sum = u32::from(last - b'0');
    for (i, byte) in digits.enumerate() {
        non_repeat |= byte != last;
        let digit = u32::from(byte - b'0');
        sum += if i % 2 == 0 {
            if digit > 4 { 2 * digit - 9 } else { 2 * digit }
        } else {
            digit
        };
    }
    non_repeat && sum.is_multiple_of(10)
}

fn padded_bounds(words: &[OcrWord], (width, height): (u32, u32)) -> PixelRect {
    let first = words[0].bounds();
    let mut bounds = words[1..]
        .iter()
        .map(OcrWord::bounds)
        .fold(first, |a, b| PixelRect {
            left: a.left.min(b.left),
            top: a.top.min(b.top),
            right: a.right.max(b.right),
            bottom: a.bottom.max(b.bottom),
        });
    bounds.left = bounds.left.saturating_sub(2);
    bounds.top = bounds.top.saturating_sub(2);
    bounds.right = bounds.right.saturating_add(2).min(width);
    bounds.bottom = bounds.bottom.saturating_add(2).min(height);
    bounds
}

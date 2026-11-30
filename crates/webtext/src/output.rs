//! What every document's text passes through: no control characters, no
//! runs of blank lines, and no more bytes than the caller allows.

use std::borrow::Cow;
use std::iter::Peekable;
use std::str::Chars;

/// What may stand before a fence in a list item or a block quote.
const CONTAINER_PREFIX: [char; 3] = [' ', '\t', '>'];

/// The text without control characters other than tab and newline, and
/// without the escape sequences they introduce; CR and CRLF become LF.
pub(crate) fn strip_controls(text: &str) -> Cow<'_, str> {
    if !text
        .chars()
        .any(|character| character.is_control() && character != '\t' && character != '\n')
    {
        return Cow::Borrowed(text);
    }
    let mut stripped = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(character) = chars.next() {
        match character {
            '\t' | '\n' => stripped.push(character),
            '\r' if chars.peek() != Some(&'\n') => stripped.push('\n'),
            '\u{1b}' => skip_escape(&mut chars),
            '\u{9b}' => skip_control_sequence(&mut chars),
            // DCS, SOS, OSC, PM and APC open a string that runs to a terminator.
            '\u{90}' | '\u{98}' | '\u{9d}' | '\u{9e}' | '\u{9f}' => skip_control_string(&mut chars),
            _ if character.is_control() => {}
            _ => stripped.push(character),
        }
    }
    Cow::Owned(stripped)
}

/// Skips what follows an ESC, per ECMA-48.
fn skip_escape(chars: &mut Peekable<Chars<'_>>) {
    match chars.peek() {
        Some('[') => {
            chars.next();
            skip_control_sequence(chars);
        }
        Some(']' | 'P' | 'X' | '^' | '_') => {
            chars.next();
            skip_control_string(chars);
        }
        _ => {
            while chars.next_if(|&next| matches!(next, ' '..='/')).is_some() {}
            chars.next_if(|&next| matches!(next, '0'..='~'));
        }
    }
}

/// Skips a CSI sequence's parameters, intermediates and final byte.
fn skip_control_sequence(chars: &mut Peekable<Chars<'_>>) {
    while chars.next_if(|&next| matches!(next, ' '..='?')).is_some() {}
    chars.next_if(|&next| matches!(next, '@'..='~'));
}

/// Skips a control string up to its terminator. One left open ends at the
/// line's end rather than taking the rest of the document with it.
fn skip_control_string(chars: &mut Peekable<Chars<'_>>) {
    while let Some(next) = chars.next_if(|&next| next != '\n') {
        match next {
            '\u{7}' | '\u{9c}' => return,
            '\u{1b}' if chars.next_if_eq(&'\\').is_some() => return,
            _ => {}
        }
    }
}

/// The Markdown with every line of only spaces and tabs outside a code
/// block made empty, at most one blank line in a row, and none at either
/// end. Lines inside code blocks are kept as written.
pub(crate) fn collapse_blank_lines(markdown: &str) -> String {
    let mut collapsed = String::with_capacity(markdown.len());
    let mut fence = None;
    let mut pending_blank = false;
    for line in markdown.lines() {
        if fence.is_none() && line.trim().is_empty() {
            pending_blank = !collapsed.is_empty();
            continue;
        }
        if pending_blank {
            collapsed.push('\n');
            pending_blank = false;
        }
        fence = next_fence(fence, line);
        collapsed.push_str(line);
        collapsed.push('\n');
    }
    collapsed.truncate(collapsed.trim_end_matches('\n').len());
    collapsed
}

/// The text over `max_bytes`, cut at the last blank line outside a code
/// block that fits, else the last line break, else the last character
/// boundary; a code block the cut falls in is closed, within the limit.
/// Returns the text and how many of its bytes were left out.
pub(crate) fn bound(markdown: String, max_bytes: usize) -> (String, usize) {
    if markdown.len() <= max_bytes {
        return (markdown, 0);
    }
    let mut at_blank = None;
    let mut at_line = None;
    let mut fence = None;
    let mut start = 0_usize;
    for line in markdown.split_inclusive('\n') {
        // Cutting here keeps everything before this line but its newline.
        let cut = start.saturating_sub(1);
        let closing = fence.map_or(0, |fence: &str| fence.len() + 1);
        if start > 0 && cut + closing <= max_bytes {
            at_line = Some((cut, fence));
            if fence.is_none() && line.trim().is_empty() {
                at_blank = Some(cut);
            }
        }
        if cut > max_bytes {
            break;
        }
        fence = next_fence(fence, line);
        start += line.len();
    }
    let (cut, fence) = at_blank
        .map(|cut| (cut, None))
        .or(at_line)
        .unwrap_or_else(|| {
            // No line break fits, so the cut falls in the first line, or in the
            // code block it opens with too little room to close it: then nothing
            // of the block is kept.
            let first_line = markdown.lines().next().unwrap_or_default();
            let cut = if next_fence(None, first_line).is_some() {
                0
            } else {
                markdown.floor_char_boundary(max_bytes)
            };
            (cut, None)
        });
    let mut kept = markdown[..cut].to_owned();
    if let Some(fence) = fence {
        kept.push('\n');
        // The block's indentation and quote markers, without a list marker
        // that only its opening line carries.
        kept.extend(fence.chars().map(|character| {
            if matches!(character, ' ' | '\t' | '>' | '`' | '~') {
                character
            } else {
                ' '
            }
        }));
    }
    (kept, markdown.len() - cut)
}

/// The fence open after `line`, with what leads it on its opening line:
/// `line` opens one when none is open and, after indentation, quote markers
/// and list markers, starts with three or more backticks or tildes; it
/// closes the open one when, after indentation and quote markers, it is a
/// run of that fence's character at least as long.
fn next_fence<'a>(open: Option<&'a str>, line: &'a str) -> Option<&'a str> {
    let line = line.trim_end();
    match open {
        None => {
            let rest = after_opening_prefix(line);
            let marker = rest
                .chars()
                .next()
                .filter(|&marker| marker == '`' || marker == '~')?;
            let run = rest.len() - rest.trim_start_matches(marker).len();
            (run >= 3).then(|| &line[..line.len() - rest.len() + run])
        }
        Some(fence) => {
            // A fence always ends in its run of markers.
            let marker = fence.chars().last()?;
            let opening_run = fence.len() - fence.trim_end_matches(marker).len();
            let rest = line.trim_start_matches(CONTAINER_PREFIX);
            let closes =
                rest.len() >= opening_run && rest.chars().all(|character| character == marker);
            (!closes).then_some(fence)
        }
    }
}

/// The line after its indentation, quote markers and list markers (`*`,
/// `-`, `+`, or digits with `.` or `)`, each followed by a space), in any
/// order.
fn after_opening_prefix(line: &str) -> &str {
    let mut rest = line.trim_start_matches(CONTAINER_PREFIX);
    loop {
        let digits = rest.trim_start_matches(|character: char| character.is_ascii_digit());
        let after_marker = match rest.strip_prefix(['*', '-', '+']) {
            Some(after) => Some(after),
            None if digits.len() < rest.len() => digits.strip_prefix(['.', ')']),
            None => None,
        };
        match after_marker {
            Some(after) if after.starts_with([' ', '\t']) => {
                rest = after.trim_start_matches(CONTAINER_PREFIX);
            }
            _ => return rest,
        }
    }
}

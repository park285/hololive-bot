#[cfg(test)]
mod tests;

pub const ZERO_WIDTH_SPACE: char = '\u{200b}';
const CODE_INDENT_COLUMNS: usize = 4;
const TAB_STOP: usize = 4;

pub fn markdown_literal(value: &str) -> String {
    let normalized;
    let text = if value.contains(['\r', ZERO_WIDTH_SPACE]) {
        normalized = value
            .replace("\r\n", "\n")
            .replace('\r', "\n")
            .replace(ZERO_WIDTH_SPACE, "");
        &normalized
    } else {
        value
    };
    let escaped = kakaoformat::escape_markdown(text);
    if !escaped.starts_with([' ', '\t']) && !escaped.contains('\n') {
        return escaped;
    }
    let mut out = String::with_capacity(escaped.len());
    for (index, line) in escaped.split('\n').enumerate() {
        if index > 0 {
            out.push('\n');
        }
        neutralize_code_indent(&mut out, line);
    }
    out
}

pub fn without_brackets(title: &str) -> String {
    let mut out = String::with_capacity(title.len());
    let mut depth = 0_usize;
    for ch in title.chars() {
        match ch {
            '【' => depth += 1,
            '】' if depth > 0 => depth -= 1,
            _ if depth == 0 => out.push(ch),
            _ => {}
        }
    }
    if out.trim().is_empty() {
        title.to_owned()
    } else {
        out
    }
}

fn neutralize_code_indent(out: &mut String, line: &str) {
    let mut columns = 0;
    let mut indent = 0;
    for byte in line.bytes() {
        match byte {
            b' ' => columns += 1,
            b'\t' => columns += TAB_STOP - columns % TAB_STOP,
            _ => break,
        }
        indent += 1;
    }
    if columns < CODE_INDENT_COLUMNS || indent == line.len() {
        out.push_str(line);
        return;
    }
    let entity = if line.starts_with('\t') {
        "&#9;"
    } else {
        "&#32;"
    };
    out.push_str(entity);
    out.push_str(&line[1..]);
}

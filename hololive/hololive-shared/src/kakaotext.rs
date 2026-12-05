#[cfg(test)]
mod tests;

pub const ZERO_WIDTH_SPACE: char = '\u{200b}';
const CODE_INDENT_COLUMNS: usize = 4;
const TAB_STOP: usize = 4;

pub fn markdown_literal(value: &str) -> String {
    let lines = value.replace("\r\n", "\n").replace('\r', "\n");
    let escaped = kakaoformat::escape_markdown(&lines.replace(ZERO_WIDTH_SPACE, ""));
    escaped
        .split('\n')
        .map(neutralize_code_indent)
        .collect::<Vec<_>>()
        .join("\n")
}

fn neutralize_code_indent(line: &str) -> String {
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
        return line.to_owned();
    }
    let entity = if line.starts_with('\t') {
        "&#9;"
    } else {
        "&#32;"
    };
    format!("{entity}{}", &line[1..])
}

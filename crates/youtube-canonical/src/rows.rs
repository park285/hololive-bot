use hololive_db::postgres::Fragment;

pub const BATCH_MAX_SIZE: usize = 50;
pub const PLACEHOLDER: &str = "/* fragment:rows */";

pub struct Rows(String);

fn row(first: usize, columns: usize) -> String {
    let numbers: Vec<String> = (first..first + columns)
        .map(|number| format!("${number}"))
        .collect();
    format!("({})", numbers.join(", "))
}

impl Rows {
    pub fn new(rows: usize, columns: usize) -> Self {
        let rows: Vec<String> = (0..rows)
            .map(|index| row(index * columns + 1, columns))
            .collect();
        Self(rows.join(","))
    }
}

impl Fragment for Rows {
    fn text(&self) -> &str {
        &self.0
    }
}

#[cfg(test)]
mod tests;

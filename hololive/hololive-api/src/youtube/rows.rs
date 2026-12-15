use hololive_shared::postgres::Fragment;

pub(super) const BATCH_MAX_SIZE: usize = 50;
pub(super) const PLACEHOLDER: &str = "/* fragment:rows */";

pub(super) struct Rows(String);

fn row(first: usize, columns: usize) -> String {
    let numbers: Vec<String> = (first..first + columns)
        .map(|number| format!("${number}"))
        .collect();
    format!("({})", numbers.join(", "))
}

impl Rows {
    pub(super) fn new(rows: usize, columns: usize) -> Self {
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
mod tests {
    use super::*;

    #[test]
    fn row_placeholders_number_parameters_row_by_row() {
        assert_eq!(Rows::new(2, 3).text(), "($1, $2, $3),($4, $5, $6)");
        assert_eq!(Rows::new(1, 1).text(), "($1)");
    }
}

use super::*;

#[test]
fn row_placeholders_number_parameters_row_by_row() {
    assert_eq!(Rows::new(2, 3).text(), "($1, $2, $3),($4, $5, $6)");
    assert_eq!(Rows::new(1, 1).text(), "($1)");
}

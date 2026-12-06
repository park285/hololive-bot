use hololive_shared::exposition::Families;

pub fn exposition(export: impl FnOnce(&mut Families)) -> String {
    let mut families = Families::default();
    export(&mut families);
    String::from_utf8(families.render()).expect("utf8 exposition")
}

pub fn sample(text: &str, series: &str) -> Option<f64> {
    text.lines()
        .find_map(|line| line.strip_prefix(series)?.strip_prefix(' ')?.parse().ok())
}

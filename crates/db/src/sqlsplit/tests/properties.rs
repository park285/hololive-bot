use super::super::statements;

struct Lcg(u64);

impl Lcg {
    const fn next(&mut self) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        self.0 >> 33
    }

    fn pick<'a>(&mut self, items: &[&'a str]) -> &'a str {
        let index = usize::try_from(self.next()).expect("index fits") % items.len();
        items[index]
    }
}

const CODE: [&str; 22] = [
    "SELECT",
    "a$b",
    "x_1",
    "é",
    "1",
    "(",
    ")",
    ",",
    "+",
    "-",
    "/",
    "*",
    "'a;b'",
    "'it''s;'",
    "E'x\\';y'",
    "\"we;ird\"\"q\"",
    "$$ ; $ $$",
    "$t$ $$ ; $t$",
    "$태그$ ; $태그$",
    "U&'d;'",
    "e'\\\\'",
    "$1",
];
const COMMENTS: [&str; 3] = ["/* a; /* b; */ c */", "-- tail;\n", "/**/"];

fn generated_statement(rng: &mut Lcg) -> String {
    let mut parts = vec!["SELECT"];
    for _ in 0..rng.next() % 12 {
        let from_comments = rng.next().is_multiple_of(5);
        parts.push(if from_comments {
            rng.pick(&COMMENTS)
        } else {
            rng.pick(&CODE)
        });
    }
    parts.join(" ")
}

#[test]
fn joined_statements_split_back_into_the_same_statements() {
    let mut rng = Lcg(0x5eed);
    let padding = ["", " ", "\n", " ;", "\t;\n"];
    for _ in 0..4_000 {
        let count = 1 + rng.next() % 6;
        let expected: Vec<String> = (0..count).map(|_| generated_statement(&mut rng)).collect();
        let mut sql = String::new();
        for statement in &expected {
            sql.push_str(rng.pick(&padding));
            sql.push_str(statement);
            sql.push(';');
        }
        let got = statements(&sql).expect("generated SQL is well formed");
        let trimmed: Vec<&str> = expected.iter().map(|text| text.trim()).collect();
        assert_eq!(got, trimmed, "{sql:?}");
    }
}

#[test]
fn every_statement_is_a_fixed_point_of_splitting() {
    let mut rng = Lcg(0xfeed);
    for _ in 0..2_000 {
        let statement = generated_statement(&mut rng);
        let first = statements(&statement).expect("split");
        assert_eq!(first.len(), 1, "{statement:?}");
        assert_eq!(statements(first[0]).expect("resplit"), first);
    }
}

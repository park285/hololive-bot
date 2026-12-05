use super::expr::{Expr, Op};
use super::{ConvertError, Problem, error};

const PASSTHROUGH: [&str; 5] = ["mdsafe", "mdescape", "displayline", "trustedlink", "trim"];

pub(super) fn call(name: &str, args: Vec<Expr>, offset: usize) -> Result<Expr, ConvertError> {
    let arity = |problem_args: usize| {
        error(
            offset,
            Problem::Arity {
                function: name.to_owned(),
                found: problem_args,
            },
        )
    };
    let found = args.len();
    if let Some(filter) = PASSTHROUGH.into_iter().find(|filter| *filter == name) {
        let [value] = take::<1>(args).ok_or_else(|| arity(found))?;
        return Ok(value.filter(filter, Vec::new()));
    }
    match name {
        "truncate" => truncate(args).ok_or_else(|| arity(found)),
        "replace" => replace(args).ok_or_else(|| arity(found)),
        "join" => join(args).ok_or_else(|| arity(found)),
        "len" => take::<1>(args)
            .map(|[value]| value.filter("length", Vec::new()))
            .ok_or_else(|| arity(found)),
        "index" => index(args).ok_or_else(|| arity(found)),
        "slice" => slice(args).ok_or_else(|| arity(found)),
        "add" => add(args).ok_or_else(|| arity(found)),
        "eq" => equal(args).ok_or_else(|| arity(found)),
        "printf" => printf(args, offset),
        _ => logic_or_compare(name, args, offset)?.ok_or_else(|| arity(found)),
    }
}

fn logic_or_compare(
    name: &str,
    args: Vec<Expr>,
    offset: usize,
) -> Result<Option<Expr>, ConvertError> {
    let op = match name {
        "ne" => Op::Ne,
        "lt" => Op::Lt,
        "le" => Op::Le,
        "gt" => Op::Gt,
        "ge" => Op::Ge,
        "and" => return Ok(fold(Op::And, args)),
        "or" => return Ok(fold(Op::Or, args)),
        "not" => return Ok(take::<1>(args).map(|[value]| Expr::Not(Box::new(value)))),
        _ => {
            return Err(error(offset, Problem::UnsupportedFunction(name.to_owned())));
        }
    };
    Ok(take::<2>(args).map(|[left, right]| Expr::binary(op, left, right)))
}

fn take<const N: usize>(args: Vec<Expr>) -> Option<[Expr; N]> {
    args.try_into().ok()
}

fn truncate(args: Vec<Expr>) -> Option<Expr> {
    let [limit, value] = take::<2>(args)?;
    Some(value.filter("truncate", vec![limit]))
}

fn replace(args: Vec<Expr>) -> Option<Expr> {
    let [value, old, new] = take::<3>(args)?;
    Some(value.filter("replace", vec![old, new]))
}

fn join(args: Vec<Expr>) -> Option<Expr> {
    let [values, separator] = take::<2>(args)?;
    Some(values.filter("join", vec![separator]))
}

fn index(args: Vec<Expr>) -> Option<Expr> {
    let mut args = args.into_iter();
    let base = args.next()?;
    let mut indexed = false;
    let result = args.fold(base, |base, index| {
        indexed = true;
        Expr::Item(Box::new(base), Box::new(index))
    });
    indexed.then_some(result)
}

fn slice(args: Vec<Expr>) -> Option<Expr> {
    let mut args = args.into_iter();
    let base = Box::new(args.next()?);
    let start = args.next().map(Box::new);
    let end = args.next().map(Box::new);
    if args.next().is_some() {
        return None;
    }
    Some(Expr::Slice(base, start, end))
}

fn add(args: Vec<Expr>) -> Option<Expr> {
    let [left, right] = take::<2>(args)?;
    let loop_index = Expr::Name("loop".to_owned()).attr("index0");
    let one = Expr::Int(1);
    if (left == loop_index && right == one) || (left == one && right == loop_index) {
        return Some(Expr::Name("loop".to_owned()).attr("index"));
    }
    Some(Expr::binary(Op::Add, left, right))
}

fn equal(args: Vec<Expr>) -> Option<Expr> {
    let mut args = args.into_iter();
    let subject = args.next()?;
    let comparisons: Vec<Expr> = args
        .map(|other| Expr::binary(Op::Eq, subject.clone(), other))
        .collect();
    fold(Op::Or, comparisons)
}

fn fold(op: Op, args: Vec<Expr>) -> Option<Expr> {
    args.into_iter()
        .reduce(|left, right| Expr::binary(op, left, right))
}

fn printf(args: Vec<Expr>, offset: usize) -> Result<Expr, ConvertError> {
    let mut args = args.into_iter();
    let Some(Expr::Str(format)) = args.next() else {
        return Err(error(
            offset,
            Problem::UnsupportedPrintf("non-literal format".to_owned()),
        ));
    };
    let rest: Vec<Expr> = args.collect();
    let verbs =
        verbs(&format).ok_or_else(|| error(offset, Problem::UnsupportedPrintf(format.clone())))?;
    match (verbs, rest.len()) {
        (0, 0) => Ok(Expr::Str(format.replace("%%", "%"))),
        (verbs, found) if verbs == found => Ok(Expr::Str(format).filter("format", rest)),
        _ => Err(error(offset, Problem::UnsupportedPrintf(format))),
    }
}

fn verbs(format: &str) -> Option<usize> {
    let mut count = 0;
    let mut chars = format.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch != '%' {
            continue;
        }
        if chars.next_if_eq(&'%').is_some() {
            continue;
        }
        let mut zero = false;
        while let Some(flag) = chars.next_if(|next| matches!(next, '-' | '0')) {
            zero |= flag == '0';
        }
        while chars.next_if(char::is_ascii_digit).is_some() {}
        match chars.next() {
            Some('d') => {}
            Some('s') if !zero => {}
            _ => return None,
        }
        count += 1;
    }
    Some(count)
}

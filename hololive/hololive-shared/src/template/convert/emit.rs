use std::collections::BTreeSet;
use std::fmt::Write as _;

use super::expr::Expr;
use super::functions;
use super::lex::{Marks, needs_raw};
use super::parse::{Block, Command, Node, Operand, Otherwise, Pipeline, Range, Set};
use super::{ConvertError, Problem, error};

const RESERVED: [&str; 20] = [
    "true",
    "false",
    "none",
    "and",
    "or",
    "not",
    "in",
    "is",
    "if",
    "else",
    "loop",
    "namespace",
    "self",
    "super",
    "caller",
    "varargs",
    "kwargs",
    "range",
    "for",
    "set",
];

pub(super) fn snake_case(name: &str, offset: usize) -> Result<String, ConvertError> {
    let chars: Vec<char> = name.chars().collect();
    let mut out = String::with_capacity(name.len() + 4);
    for (index, &ch) in chars.iter().enumerate() {
        if ch.is_uppercase() && index > 0 && word_boundary(chars[index - 1], chars.get(index + 1)) {
            out.push('_');
        }
        out.extend(ch.to_lowercase());
    }
    let valid = out
        .bytes()
        .all(|byte| byte == b'_' || byte.is_ascii_alphanumeric());
    if !valid || RESERVED.contains(&out.as_str()) {
        return Err(error(offset, Problem::ReservedName(out)));
    }
    Ok(out)
}

fn word_boundary(previous: char, next: Option<&char>) -> bool {
    previous.is_lowercase()
        || previous.is_ascii_digit()
        || (previous.is_uppercase() && next.is_some_and(|next| next.is_lowercase()))
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Binding {
    Plain(String),
    Namespace(String),
    Index(usize),
}

#[derive(Clone, Debug)]
struct Scope {
    dot: Option<Expr>,
    variables: Vec<(String, Binding)>,
    names: Vec<String>,
}

struct Emitter {
    out: String,
    fixed: BTreeSet<String>,
    scopes: Vec<Scope>,
    loops: Vec<usize>,
    next_loop: usize,
    mutable: BTreeSet<String>,
}

pub(super) fn emit(nodes: &[Node], fields: BTreeSet<String>) -> Result<String, ConvertError> {
    let mut mutable = BTreeSet::new();
    collect_mutable(nodes, &mut mutable);
    let mut fixed = fields;
    fixed.extend(RESERVED.iter().map(|name| (*name).to_owned()));
    let mut emitter = Emitter {
        out: String::new(),
        fixed,
        scopes: vec![Scope {
            dot: None,
            variables: Vec::new(),
            names: Vec::new(),
        }],
        loops: Vec::new(),
        next_loop: 0,
        mutable,
    };
    emitter.nodes(nodes)?;
    Ok(emitter.out)
}

fn collect_mutable(nodes: &[Node], mutable: &mut BTreeSet<String>) {
    for node in nodes {
        match node {
            Node::Set(set) if !set.declare => {
                mutable.insert(set.variable.clone());
            }
            Node::If(block) | Node::With(block) | Node::Range(Range { block, .. }) => {
                for branch in &block.branches {
                    collect_mutable(&branch.body, mutable);
                }
                if let Some(otherwise) = &block.otherwise {
                    collect_mutable(&otherwise.body, mutable);
                }
            }
            Node::Text(_) | Node::Print { .. } | Node::Set(_) => {}
        }
    }
}

impl Emitter {
    fn nodes(&mut self, nodes: &[Node]) -> Result<(), ConvertError> {
        nodes.iter().try_for_each(|node| self.node(node))
    }

    fn node(&mut self, node: &Node) -> Result<(), ConvertError> {
        match node {
            Node::Text(text) => self.text(text),
            Node::Print { pipe, marks } => {
                let value = self.pipeline(pipe)?;
                let (left, right) = dashes(*marks);
                let _ = write!(self.out, "{{{{{left} {value} {right}}}}}");
                Ok(())
            }
            Node::Set(set) => self.set(set),
            Node::If(block) => self.if_block(block),
            Node::Range(range) => self.range(range),
            Node::With(block) => self.with(block),
        }
    }

    fn text(&mut self, text: &str) -> Result<(), ConvertError> {
        if !needs_raw(text) {
            self.out.push_str(text);
            return Ok(());
        }
        if text.contains("endraw") {
            return Err(error(0, Problem::RawEndInText));
        }
        let _ = write!(self.out, "{{% raw %}}{text}{{% endraw %}}");
        Ok(())
    }

    fn tag(&mut self, marks: Marks, content: &str) {
        let (left, right) = dashes(marks);
        let _ = write!(self.out, "{{%{left} {content} {right}%}}");
    }

    fn set(&mut self, set: &Set) -> Result<(), ConvertError> {
        let value = self.pipeline(&set.pipe)?;
        if !set.declare {
            return match self.lookup(&set.variable) {
                Some(Binding::Namespace(name)) => {
                    self.tag(set.marks, &format!("set {name}.value = {value}"));
                    Ok(())
                }
                Some(_) => Err(error(
                    set.offset,
                    Problem::AssignToRangeVariable(set.variable.clone()),
                )),
                None => Err(error(
                    set.offset,
                    Problem::UndefinedVariable(set.variable.clone()),
                )),
            };
        }
        let name = self.fresh(&variable_base(&set.variable));
        let binding = if self.mutable.contains(&set.variable) {
            self.tag(set.marks, &format!("set {name} = namespace(value={value})"));
            Binding::Namespace(name)
        } else {
            self.tag(set.marks, &format!("set {name} = {value}"));
            Binding::Plain(name)
        };
        self.scope_mut()
            .variables
            .push((set.variable.clone(), binding));
        Ok(())
    }

    fn if_block(&mut self, block: &Block) -> Result<(), ConvertError> {
        for (index, branch) in block.branches.iter().enumerate() {
            let condition = self.pipeline(&branch.pipe)?;
            let keyword = if index == 0 { "if" } else { "elif" };
            self.tag(branch.marks, &format!("{keyword} {condition}"));
            self.scoped(None, &branch.body)?;
        }
        self.otherwise(block.otherwise.as_ref())?;
        self.tag(block.end, "endif");
        Ok(())
    }

    fn otherwise(&mut self, otherwise: Option<&Otherwise>) -> Result<(), ConvertError> {
        let Some(otherwise) = otherwise else {
            return Ok(());
        };
        self.tag(otherwise.marks, "else");
        self.scoped(None, &otherwise.body)
    }

    fn range(&mut self, range: &Range) -> Result<(), ConvertError> {
        let branch = &range.block.branches[0];
        let iterable = self.pipeline(&branch.pipe)?;
        self.push(None);
        let base = range
            .element
            .as_deref()
            .map_or_else(|| "item".to_owned(), variable_base);
        let element = self.fresh(&base);
        let id = self.next_loop;
        self.next_loop += 1;
        self.tag(branch.marks, &format!("for {element} in {iterable}"));
        let scope = self.scope_mut();
        scope.dot = Some(Expr::Name(element.clone()));
        if let Some(index) = &range.index {
            scope.variables.push((index.clone(), Binding::Index(id)));
        }
        if let Some(go_name) = &range.element {
            scope
                .variables
                .push((go_name.clone(), Binding::Plain(element)));
        }
        self.loops.push(id);
        let body = self.nodes(&branch.body);
        self.loops.pop();
        self.scopes.pop();
        body?;
        self.otherwise(range.block.otherwise.as_ref())?;
        self.tag(range.block.end, "endfor");
        Ok(())
    }

    fn with(&mut self, block: &Block) -> Result<(), ConvertError> {
        let branch = &block.branches[0];
        let value = self.pipeline(&branch.pipe)?;
        if value.is_path() {
            self.tag(branch.marks, &format!("if {value}"));
            self.scoped(Some(value), &branch.body)?;
            self.otherwise(block.otherwise.as_ref())?;
            self.tag(block.end, "endif");
            return Ok(());
        }
        self.push(None);
        let name = self.fresh(with_base(&value));
        let (open, close) = split(branch.marks);
        self.tag(open, &format!("with {name} = {value}"));
        self.tag(close, &format!("if {name}"));
        let result = self
            .scoped(Some(Expr::Name(name)), &branch.body)
            .and_then(|()| self.otherwise(block.otherwise.as_ref()));
        self.scopes.pop();
        result?;
        let (open, close) = split(block.end);
        self.tag(open, "endif");
        self.tag(close, "endwith");
        Ok(())
    }

    fn push(&mut self, dot: Option<Expr>) {
        let parent = self.scope_mut().dot.clone();
        self.scopes.push(Scope {
            dot: dot.or(parent),
            variables: Vec::new(),
            names: Vec::new(),
        });
    }

    fn scoped(&mut self, dot: Option<Expr>, nodes: &[Node]) -> Result<(), ConvertError> {
        self.push(dot);
        let result = self.nodes(nodes);
        self.scopes.pop();
        result
    }

    fn scope_mut(&mut self) -> &mut Scope {
        let last = self.scopes.len() - 1;
        &mut self.scopes[last]
    }

    fn fresh(&mut self, base: &str) -> String {
        let taken = |name: &str| {
            self.fixed.contains(name)
                || self
                    .scopes
                    .iter()
                    .any(|scope| scope.names.iter().any(|used| used == name))
        };
        let mut name = base.to_owned();
        let mut suffix = 1;
        while taken(&name) {
            suffix += 1;
            name = format!("{base}{suffix}");
        }
        self.scope_mut().names.push(name.clone());
        name
    }

    fn lookup(&self, variable: &str) -> Option<Binding> {
        self.scopes.iter().rev().find_map(|scope| {
            scope
                .variables
                .iter()
                .rev()
                .find(|(name, _)| name == variable)
                .map(|(_, binding)| binding.clone())
        })
    }

    fn pipeline(&self, pipe: &Pipeline) -> Result<Expr, ConvertError> {
        let mut value = None;
        for command in &pipe.commands {
            value = Some(self.command(command, value)?);
        }
        value.ok_or_else(|| error(pipe.offset, Problem::MissingOperand))
    }

    fn command(&self, command: &Command, piped: Option<Expr>) -> Result<Expr, ConvertError> {
        let Some((first, rest)) = command.operands.split_first() else {
            return Err(error(command.offset, Problem::MissingOperand));
        };
        if let Operand::Function(name) = first {
            let mut args = rest
                .iter()
                .map(|operand| self.operand(operand, command.offset))
                .collect::<Result<Vec<_>, _>>()?;
            args.extend(piped);
            return functions::call(name, args, command.offset);
        }
        if !rest.is_empty() || piped.is_some() {
            return Err(error(
                command.offset,
                Problem::UnexpectedToken("argument to a non-function".to_owned()),
            ));
        }
        self.operand(first, command.offset)
    }

    fn operand(&self, operand: &Operand, offset: usize) -> Result<Expr, ConvertError> {
        match operand {
            Operand::Dot(fields) => match self.scopes.last().and_then(|scope| scope.dot.clone()) {
                Some(dot) => attrs(dot, fields, offset),
                None => root(fields, offset),
            },
            Operand::Variable { name, fields } if name.is_empty() => root(fields, offset),
            Operand::Variable { name, fields } => {
                attrs(self.variable(name, offset)?, fields, offset)
            }
            Operand::Str(value) => Ok(Expr::Str(value.clone())),
            Operand::Int(value) => Ok(Expr::Int(*value)),
            Operand::Bool(value) => Ok(Expr::Bool(*value)),
            Operand::Nil => Err(error(
                offset,
                Problem::UnsupportedFunction("nil".to_owned()),
            )),
            Operand::Group { pipe, fields } => attrs(self.pipeline(pipe)?, fields, offset),
            Operand::Function(name) => functions::call(name, Vec::new(), offset),
        }
    }

    fn variable(&self, name: &str, offset: usize) -> Result<Expr, ConvertError> {
        match self.lookup(name) {
            Some(Binding::Plain(local)) => Ok(Expr::Name(local)),
            Some(Binding::Namespace(local)) => Ok(Expr::Name(local).attr("value")),
            Some(Binding::Index(id)) if self.loops.last() == Some(&id) => {
                Ok(Expr::Name("loop".to_owned()).attr("index0"))
            }
            Some(Binding::Index(_)) => {
                Err(error(offset, Problem::OuterRangeIndex(name.to_owned())))
            }
            None => Err(error(offset, Problem::UndefinedVariable(name.to_owned()))),
        }
    }
}

fn root(fields: &[String], offset: usize) -> Result<Expr, ConvertError> {
    let Some((first, rest)) = fields.split_first() else {
        return Err(error(offset, Problem::DotAtRoot));
    };
    attrs(Expr::Name(snake_case(first, offset)?), rest, offset)
}

fn attrs(base: Expr, fields: &[String], offset: usize) -> Result<Expr, ConvertError> {
    fields.iter().try_fold(
        base,
        |base, field| Ok(base.attr(snake_case(field, offset)?)),
    )
}

fn variable_base(go_name: &str) -> String {
    snake_case(go_name, 0).unwrap_or_else(|_| "value".to_owned())
}

fn with_base(value: &Expr) -> &'static str {
    match value {
        Expr::Filter(_, "displayline", _) => "line",
        Expr::Filter(_, "trustedlink", _) => "link",
        _ => "value",
    }
}

const fn dashes(marks: Marks) -> (&'static str, &'static str) {
    (
        if marks.left { "-" } else { "" },
        if marks.right { "-" } else { "" },
    )
}

const fn split(marks: Marks) -> (Marks, Marks) {
    (
        Marks {
            left: marks.left,
            right: false,
        },
        Marks {
            left: false,
            right: marks.right,
        },
    )
}

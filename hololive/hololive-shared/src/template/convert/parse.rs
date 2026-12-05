use std::vec::IntoIter;

use super::lex::{Action, Item, Marks, Spanned, Token};
use super::{ConvertError, Problem, error};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Operand {
    Dot(Vec<String>),
    Variable { name: String, fields: Vec<String> },
    Function(String),
    Str(String),
    Int(i64),
    Bool(bool),
    Nil,
    Group { pipe: Pipeline, fields: Vec<String> },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Command {
    pub offset: usize,
    pub operands: Vec<Operand>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Pipeline {
    pub offset: usize,
    pub commands: Vec<Command>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Branch {
    pub pipe: Pipeline,
    pub marks: Marks,
    pub body: Vec<Node>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Otherwise {
    pub marks: Marks,
    pub body: Vec<Node>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Block {
    pub branches: Vec<Branch>,
    pub otherwise: Option<Otherwise>,
    pub end: Marks,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Range {
    pub index: Option<String>,
    pub element: Option<String>,
    pub block: Block,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Set {
    pub variable: String,
    pub declare: bool,
    pub pipe: Pipeline,
    pub marks: Marks,
    pub offset: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Node {
    Text(String),
    Print { pipe: Pipeline, marks: Marks },
    Set(Set),
    If(Block),
    Range(Range),
    With(Block),
}

enum Terminator {
    Else(Action),
    End(Marks),
}

struct Segment {
    nodes: Vec<Node>,
    stop: Option<Terminator>,
}

#[derive(Clone, Copy)]
struct Opening {
    kind: &'static str,
    offset: usize,
}

struct Bindings {
    index: Option<String>,
    element: Option<String>,
    header: usize,
}

struct Parser {
    items: IntoIter<Item>,
}

pub(super) fn parse(items: Vec<Item>) -> Result<Vec<Node>, ConvertError> {
    let mut parser = Parser {
        items: items.into_iter(),
    };
    let Segment { nodes, stop } = parser.list()?;
    match stop {
        None => Ok(nodes),
        Some(Terminator::Else(action)) => Err(keyword(&action, "else")),
        Some(Terminator::End(_)) => Err(error(0, Problem::UnexpectedKeyword("end".to_owned()))),
    }
}

fn keyword(action: &Action, word: &str) -> ConvertError {
    error(action.offset, Problem::UnexpectedKeyword(word.to_owned()))
}

impl Parser {
    fn list(&mut self) -> Result<Segment, ConvertError> {
        let mut nodes = Vec::new();
        while let Some(item) = self.items.next() {
            match item {
                Item::Text(text) => nodes.push(Node::Text(text)),
                Item::Comment(_) => {}
                Item::Action(action) => match self.action(action)? {
                    Step::Node(node) => nodes.push(node),
                    Step::Stop(terminator) => {
                        return Ok(Segment {
                            nodes,
                            stop: Some(terminator),
                        });
                    }
                },
            }
        }
        Ok(Segment { nodes, stop: None })
    }

    fn action(&mut self, action: Action) -> Result<Step, ConvertError> {
        let word = match action.tokens.first().map(|spanned| &spanned.token) {
            Some(Token::Ident(word)) => word.clone(),
            _ => return statement(&action).map(Step::Node),
        };
        match word.as_str() {
            "if" => self
                .block(&action, "if")
                .map(|block| Step::Node(Node::If(block))),
            "with" => self
                .block(&action, "with")
                .map(|block| Step::Node(Node::With(block))),
            "range" => self
                .range(&action)
                .map(|range| Step::Node(Node::Range(range))),
            "else" => Ok(Step::Stop(Terminator::Else(action))),
            "end" => end(&action).map(|marks| Step::Stop(Terminator::End(marks))),
            "template" | "define" | "block" | "break" | "continue" => {
                Err(error(action.offset, Problem::UnsupportedAction(word)))
            }
            _ => statement(&action).map(Step::Node),
        }
    }

    fn block(&mut self, action: &Action, kind: &'static str) -> Result<Block, ConvertError> {
        let opening = Opening {
            kind,
            offset: action.offset,
        };
        let mut branches = Vec::new();
        let mut header = (pipeline(&action.tokens[1..], action.offset)?, action.marks);
        loop {
            let Segment { nodes: body, stop } = self.list()?;
            branches.push(Branch {
                pipe: header.0,
                marks: header.1,
                body,
            });
            let else_action = match stop {
                None => return Err(error(action.offset, Problem::UnclosedBlock(kind))),
                Some(Terminator::End(end)) => {
                    return Ok(Block {
                        branches,
                        otherwise: None,
                        end,
                    });
                }
                Some(Terminator::Else(else_action)) => else_action,
            };
            match chained(&else_action, kind)? {
                Some(pipe) => header = (pipe, else_action.marks),
                None => return self.otherwise(branches, else_action.marks, opening),
            }
        }
    }

    fn otherwise(
        &mut self,
        branches: Vec<Branch>,
        marks: Marks,
        opening: Opening,
    ) -> Result<Block, ConvertError> {
        let Segment { nodes: body, stop } = self.list()?;
        match stop {
            Some(Terminator::End(end)) => Ok(Block {
                branches,
                otherwise: Some(Otherwise { marks, body }),
                end,
            }),
            Some(Terminator::Else(action)) => Err(keyword(&action, "else")),
            None => Err(error(opening.offset, Problem::UnclosedBlock(opening.kind))),
        }
    }

    fn range(&mut self, action: &Action) -> Result<Range, ConvertError> {
        let Bindings {
            index,
            element,
            header,
        } = range_variables(&action.tokens[1..]);
        let header = Action {
            offset: action.offset,
            marks: action.marks,
            tokens: action.tokens[header..].to_vec(),
        };
        let block = self.block(&with_keyword(header), "range")?;
        Ok(Range {
            index,
            element,
            block,
        })
    }
}

enum Step {
    Node(Node),
    Stop(Terminator),
}

fn with_keyword(mut action: Action) -> Action {
    action.tokens.insert(
        0,
        Spanned {
            token: Token::Ident("range".to_owned()),
            spaced: true,
            offset: action.offset,
        },
    );
    action
}

fn range_variables(tokens: &[Spanned]) -> Bindings {
    let kinds: Vec<&Token> = tokens
        .iter()
        .take(4)
        .map(|spanned| &spanned.token)
        .collect();
    match kinds.as_slice() {
        [
            Token::Variable(index),
            Token::Comma,
            Token::Variable(element),
            Token::Declare,
        ] => Bindings {
            index: Some(index.clone()),
            element: Some(element.clone()),
            header: 5,
        },
        [Token::Variable(element), Token::Declare, ..] => Bindings {
            index: None,
            element: Some(element.clone()),
            header: 3,
        },
        _ => Bindings {
            index: None,
            element: None,
            header: 1,
        },
    }
}

fn chained(action: &Action, kind: &'static str) -> Result<Option<Pipeline>, ConvertError> {
    match action.tokens.get(1).map(|spanned| &spanned.token) {
        None => Ok(None),
        Some(Token::Ident(word)) if word == "if" && kind == "if" => {
            pipeline(&action.tokens[2..], action.offset).map(Some)
        }
        Some(_) => Err(error(
            action.offset,
            Problem::UnsupportedAction(format!("else in {kind}")),
        )),
    }
}

fn end(action: &Action) -> Result<Marks, ConvertError> {
    if action.tokens.len() > 1 {
        return Err(keyword(action, "end"));
    }
    Ok(action.marks)
}

fn statement(action: &Action) -> Result<Node, ConvertError> {
    let declare = match action.tokens.get(1).map(|spanned| &spanned.token) {
        Some(Token::Declare) => Some(true),
        Some(Token::Assign) => Some(false),
        _ => None,
    };
    let variable = match action.tokens.first().map(|spanned| &spanned.token) {
        Some(Token::Variable(name)) => Some(name.clone()),
        _ => None,
    };
    let (Some(declare), Some(variable)) = (declare, variable) else {
        let pipe = pipeline(&action.tokens, action.offset)?;
        return Ok(Node::Print {
            pipe,
            marks: action.marks,
        });
    };
    Ok(Node::Set(Set {
        variable,
        declare,
        pipe: pipeline(&action.tokens[2..], action.offset)?,
        marks: action.marks,
        offset: action.offset,
    }))
}

pub(super) fn pipeline(tokens: &[Spanned], offset: usize) -> Result<Pipeline, ConvertError> {
    let mut commands = Vec::new();
    let mut start = 0;
    let mut depth = 0_usize;
    for (index, spanned) in tokens.iter().enumerate() {
        match spanned.token {
            Token::Open => depth += 1,
            Token::Close => depth = depth.saturating_sub(1),
            Token::Pipe if depth == 0 => {
                commands.push(command(&tokens[start..index], offset)?);
                start = index + 1;
            }
            _ => {}
        }
    }
    commands.push(command(&tokens[start..], offset)?);
    Ok(Pipeline { offset, commands })
}

fn command(tokens: &[Spanned], offset: usize) -> Result<Command, ConvertError> {
    let at = tokens.first().map_or(offset, |spanned| spanned.offset);
    if tokens.is_empty() {
        return Err(error(at, Problem::MissingOperand));
    }
    let mut operands = Vec::new();
    let mut index = 0;
    while index < tokens.len() {
        let (operand, next) = operand(tokens, index)?;
        operands.push(operand);
        index = next;
    }
    Ok(Command {
        offset: at,
        operands,
    })
}

fn operand(tokens: &[Spanned], index: usize) -> Result<(Operand, usize), ConvertError> {
    let spanned = &tokens[index];
    let (term, next) = match &spanned.token {
        Token::Open => group(tokens, index)?,
        Token::Dot => (Operand::Dot(Vec::new()), index + 1),
        Token::Field(name) => (Operand::Dot(vec![name.clone()]), index + 1),
        Token::Variable(name) => (
            Operand::Variable {
                name: name.clone(),
                fields: Vec::new(),
            },
            index + 1,
        ),
        Token::Ident(word) => (literal_word(word), index + 1),
        Token::Str(value) => (Operand::Str(value.clone()), index + 1),
        Token::Int(value) => (Operand::Int(*value), index + 1),
        other => {
            return Err(error(
                spanned.offset,
                Problem::UnexpectedToken(format!("{other:?}")),
            ));
        }
    };
    Ok(chain(term, tokens, next))
}

fn literal_word(word: &str) -> Operand {
    match word {
        "true" => Operand::Bool(true),
        "false" => Operand::Bool(false),
        "nil" => Operand::Nil,
        _ => Operand::Function(word.to_owned()),
    }
}

fn chain(mut term: Operand, tokens: &[Spanned], mut next: usize) -> (Operand, usize) {
    while let Some(Spanned {
        token: Token::Field(name),
        spaced: false,
        ..
    }) = tokens.get(next)
    {
        match &mut term {
            Operand::Dot(fields)
            | Operand::Variable { fields, .. }
            | Operand::Group { fields, .. } => fields.push(name.clone()),
            _ => break,
        }
        next += 1;
    }
    (term, next)
}

fn group(tokens: &[Spanned], index: usize) -> Result<(Operand, usize), ConvertError> {
    let mut depth = 0_usize;
    for (offset, spanned) in tokens.iter().enumerate().skip(index) {
        match spanned.token {
            Token::Open => depth += 1,
            Token::Close if depth == 1 => {
                let pipe = pipeline(&tokens[index + 1..offset], tokens[index].offset)?;
                return Ok((
                    Operand::Group {
                        pipe,
                        fields: Vec::new(),
                    },
                    offset + 1,
                ));
            }
            Token::Close => depth -= 1,
            _ => {}
        }
    }
    Err(error(
        tokens[index].offset,
        Problem::UnexpectedToken("unclosed (".to_owned()),
    ))
}

//! Parse once per query. Negation binds first, then alternatives, then
//! space-separated terms. A group can override that precedence explicitly.
mod predicate;
mod ranges;

use super::duplicates::{Duplicates, Field as Duplicate};
use drift_core::v1::{IndexedEntry, SearchError, SearchIndexEntries};
use predicate::{Mode, Predicate};
use ranges::Clock;

type Result<T> = std::result::Result<T, SearchError>;
const INVALID: SearchError = SearchError::UnsupportedQuery;

pub(super) struct Expression {
    root: Node,
    pub path: bool,
    pub names_only: bool,
    pub children: bool,
    pub duplicates: Duplicates,
}

pub(super) struct Candidate<'a> {
    pub entry: super::Row<'a>,
    pub name: &'a str,
    pub parent: &'a str,
    pub full: &'a str,
    pub children: Option<&'a [&'a IndexedEntry]>,
    pub duplicates: &'a Duplicates,
}

impl Expression {
    pub fn parse(request: &SearchIndexEntries) -> Result<Self> {
        let query = &request
            .page
            .as_ref()
            .ok_or(SearchError::InvalidResult)?
            .query;
        let mut parser = Parser {
            tokens: tokenize(query)?.into_iter().peekable(),
            clock: Clock::new(request)?,
            path: false,
            names_only: true,
            children: false,
            duplicates: Duplicates::default(),
        };
        let root = if parser.tokens.peek().is_none() {
            Node::All(vec![])
        } else {
            parser.group(Mode::default(), 0)?
        };
        if parser.tokens.next().is_some() {
            return Err(INVALID);
        }
        Ok(Self {
            root,
            path: parser.path,
            names_only: parser.names_only,
            children: parser.children,
            duplicates: parser.duplicates,
        })
    }
    pub fn accepts(&self, item: &Candidate) -> bool {
        self.root.accepts(item)
    }
}

enum Node {
    All(Vec<Node>),
    Any(Vec<Node>),
    Not(Box<Node>),
    Term(Predicate),
}
impl Node {
    fn accepts(&self, item: &Candidate) -> bool {
        match self {
            Self::All(terms) => terms.iter().all(|t| t.accepts(item)),
            Self::Any(terms) => terms.iter().any(|t| t.accepts(item)),
            Self::Not(other) => !other.accepts(item),
            Self::Term(test) => test.accepts(item),
        }
    }
}

enum Token {
    Word(String),
    Not,
    Either,
    Start,
    End,
}

fn tokenize(text: &str) -> Result<Vec<Token>> {
    if text.len() > 8192 || text.contains('\0') {
        return Err(INVALID);
    }
    let input = text.chars();
    let mut tokens = Vec::new();
    let mut part = String::new();
    let mut quote = false;
    let emit = |tokens: &mut Vec<_>, part: &mut String| {
        if !part.is_empty() {
            tokens.push(Token::Word(std::mem::take(part)))
        }
    };
    for c in input {
        if tokens.len() > 256 {
            return Err(INVALID);
        }
        if c == '"' {
            quote = !quote;
            part.push(c);
        } else if quote {
            part.push(c);
        } else if c.is_whitespace() {
            emit(&mut tokens, &mut part);
        } else if c == '!' && part.is_empty() {
            tokens.push(Token::Not);
        } else if c == '|' && part.to_ascii_lowercase().contains("regex:") {
            part.push(c);
        } else if matches!(c, '|' | '<' | '>') {
            // Comparison signs belong to typed functions (size:>=..., dm:<...).
            let number = part.rsplit_once(':').is_some_and(|(f, value)| {
                value.is_empty()
                    && matches!(
                        f.rsplit(':').next().unwrap().to_ascii_lowercase().as_str(),
                        "size"
                            | "len"
                            | "length"
                            | "dm"
                            | "datemodified"
                            | "modified"
                            | "date"
                            | "depth"
                            | "parents"
                            | "childcount"
                            | "childfilecount"
                            | "childfoldercount"
                            | "child-count"
                            | "child-file-count"
                            | "child-folder-count"
                    )
            });
            if c != '|' && (number || part.starts_with("regex:") && part.ends_with('\\')) {
                part.push(c);
                continue;
            }
            emit(&mut tokens, &mut part);
            tokens.push(match c {
                '|' => Token::Either,
                '<' => Token::Start,
                _ => Token::End,
            });
        } else {
            part.push(c);
        }
    }
    if quote {
        return Err(INVALID);
    }
    emit(&mut tokens, &mut part);
    Ok(tokens)
}

struct Parser {
    tokens: std::iter::Peekable<std::vec::IntoIter<Token>>,
    clock: Clock,
    path: bool,
    names_only: bool,
    children: bool,
    duplicates: Duplicates,
}
impl Parser {
    fn group(&mut self, mode: Mode, depth: u8) -> Result<Node> {
        if depth >= 32 {
            return Err(INVALID);
        }
        let mut all = Vec::new();
        loop {
            let first = self.term(mode, depth)?;
            all.push(if matches!(self.tokens.peek(), Some(Token::Either)) {
                let mut terms = vec![first];
                while matches!(self.tokens.peek(), Some(Token::Either)) {
                    self.tokens.next();
                    terms.push(self.term(mode, depth)?);
                }
                Node::Any(terms)
            } else {
                first
            });
            if matches!(self.tokens.peek(), None | Some(Token::End)) {
                break;
            }
        }
        if all.len() == 1 {
            Ok(all.pop().unwrap())
        } else {
            Ok(Node::All(all))
        }
    }
    fn term(&mut self, mut mode: Mode, depth: u8) -> Result<Node> {
        let mut negate = false;
        while matches!(self.tokens.peek(), Some(Token::Not)) {
            self.tokens.next();
            negate = !negate;
        }
        let first = self.tokens.next().ok_or(INVALID)?;
        let mut filters = Vec::new();
        let (value, group) = match first {
            Token::Start => (String::new(), true),
            Token::Word(value) => {
                let group = value.trim_end_matches('!').ends_with(':')
                    && matches!(self.tokens.peek(), Some(Token::Start));
                if group {
                    self.tokens.next();
                }
                (value, group)
            }
            _ => return Err(INVALID),
        };
        let mut text = mode.modifiers(&value, &mut filters)?;
        let mut invert = false;
        if !mode.regex() {
            while let Some(rest) = text.strip_prefix('!') {
                invert = !invert;
                text = rest;
            }
        }
        let mut node = if group {
            if !text.is_empty() {
                return Err(INVALID);
            }
            let inner = self.group(mode, depth + 1)?;
            if !matches!(self.tokens.next(), Some(Token::End)) {
                return Err(INVALID);
            }
            inner
        } else {
            let test = Predicate::new(text, mode, self.clock)?;
            self.path |= test.path();
            self.names_only &= test.names_only();
            self.children |= test.children();
            if let Some(field) = test.duplicate() {
                self.duplicates.request(field);
            }
            Node::Term(test)
        };
        if invert {
            node = Node::Not(Box::new(node));
        }
        if !filters.is_empty() {
            node = Node::All(filters.into_iter().map(Node::Term).chain([node]).collect());
        }
        if negate {
            node = Node::Not(Box::new(node));
        }
        Ok(node)
    }
}

use std::collections::BTreeSet;
use std::fmt;
use std::str::FromStr;

use super::{
    Channel, ExtensionDescriptor, FieldDescriptor, FieldType, MAX_FIELDS_PER_TYPE, TypeDescriptor,
    TypeKind, valid_namespace,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Position {
    line: usize,
    column: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SchemaError {
    pub source: String,
    pub line: usize,
    pub column: usize,
    pub message: String,
}

impl SchemaError {
    pub(super) fn at(source: &str, position: Position, message: impl Into<String>) -> Self {
        Self {
            source: source.to_owned(),
            line: position.line,
            column: position.column,
            message: message.into(),
        }
    }
}

impl fmt::Display for SchemaError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{}:{}:{}: {}",
            self.source, self.line, self.column, self.message
        )
    }
}

impl std::error::Error for SchemaError {}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Word,
    Number,
    Punctuation(u8),
    End,
}

#[derive(Clone, Copy)]
struct Token<'a> {
    kind: Kind,
    text: &'a str,
    position: Position,
}

struct Lexer<'a> {
    source: &'a str,
    text: &'a str,
    offset: usize,
    position: Position,
}

impl<'a> Lexer<'a> {
    fn new(source: &'a str, text: &'a str) -> Self {
        Self {
            source,
            text: text.strip_prefix('\u{feff}').unwrap_or(text),
            offset: 0,
            position: Position { line: 1, column: 1 },
        }
    }

    fn peek(&self) -> Option<u8> {
        self.text.as_bytes().get(self.offset).copied()
    }

    fn next_byte(&mut self) {
        if self.peek() == Some(b'\n') {
            self.position.line += 1;
            self.position.column = 1;
        } else {
            self.position.column += 1;
        }
        self.offset += 1;
    }

    fn skip_trivia(&mut self) {
        loop {
            match self.peek() {
                Some(byte) if byte.is_ascii_whitespace() => self.next_byte(),
                Some(b'#') => {
                    while self.peek().is_some_and(|byte| byte != b'\n') {
                        self.next_byte();
                    }
                }
                _ => return,
            }
        }
    }

    fn next(&mut self) -> Result<Token<'a>, SchemaError> {
        self.skip_trivia();
        let start = self.offset;
        let position = self.position;
        let kind = match self.peek() {
            None => Kind::End,
            Some(first) if first.is_ascii_alphabetic() || first == b'_' => {
                while self
                    .peek()
                    .is_some_and(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
                {
                    self.next_byte();
                }
                Kind::Word
            }
            Some(first) if first.is_ascii_digit() => {
                while self.peek().is_some_and(|byte| byte.is_ascii_digit()) {
                    self.next_byte();
                }
                Kind::Number
            }
            Some(byte @ (b'.' | b':' | b',' | b'(' | b')' | b'{' | b'}')) => {
                self.next_byte();
                Kind::Punctuation(byte)
            }
            Some(_) => {
                let character = self.text[start..]
                    .chars()
                    .next()
                    .expect("non-empty remainder");
                return Err(SchemaError::at(
                    self.source,
                    position,
                    format!("unexpected character {character:?}"),
                ));
            }
        };
        Ok(Token {
            kind,
            text: &self.text[start..self.offset],
            position,
        })
    }
}

struct Parser<'a> {
    lexer: Lexer<'a>,
    current: Token<'a>,
}

pub(super) fn parse_extension(
    source: &str,
    text: &str,
) -> Result<(ExtensionDescriptor, Position), SchemaError> {
    let mut lexer = Lexer::new(source, text);
    let current = lexer.next()?;
    Parser { lexer, current }.extension()
}

impl<'a> Parser<'a> {
    fn extension(&mut self) -> Result<(ExtensionDescriptor, Position), SchemaError> {
        let start = self.current.position;
        if !self.at_word("extension") {
            return Err(self.error(start, "expected an `extension` declaration"));
        }
        self.take()?;
        let head = self.expect(Kind::Word, "namespace name")?;
        let mut name = head.text.to_owned();
        while self.eat(b'.')? {
            let part = self.expect(Kind::Word, "name after the dot")?;
            name.push('.');
            name.push_str(part.text);
        }
        if !valid_namespace(&name) {
            return Err(self.error(head.position, format!("invalid namespace `{name}`")));
        }

        let major = self.number("major version number")?;
        self.punctuation(b'.')?;
        let minor = self.number("minor version number")?;
        let required = self.at_word("required");
        if required {
            self.take()?;
        }

        let mut names = BTreeSet::new();
        let mut types = Vec::new();
        while self.current.kind != Kind::End {
            let (descriptor, position) = self.type_descriptor(&name)?;
            if !names.insert(descriptor.name.clone()) {
                return Err(self.error(
                    position,
                    format!("type `{}` is declared twice", descriptor.full_name),
                ));
            }
            types.push(descriptor);
        }
        Ok((
            ExtensionDescriptor {
                name,
                major,
                minor,
                required,
                types,
            },
            head.position,
        ))
    }

    fn type_descriptor(
        &mut self,
        namespace: &str,
    ) -> Result<(TypeDescriptor, Position), SchemaError> {
        let keyword = self.expect(Kind::Word, "a `component` or `message` declaration")?;
        let message = match keyword.text {
            "component" => false,
            "message" => true,
            "extension" => {
                return Err(self.error(keyword.position, "only one extension is allowed in a file"));
            }
            value => {
                return Err(self.error(keyword.position, format!("unknown declaration `{value}`")));
            }
        };
        let name = self.expect(Kind::Word, "type name")?;
        let kind = if message {
            TypeKind::Message(self.channel()?)
        } else {
            TypeKind::Component
        };
        self.punctuation(b'{')?;

        let mut fields = Vec::new();
        let mut names = BTreeSet::new();
        while !self.eat(b'}')? {
            if self.current.kind == Kind::End {
                return Err(self.error(self.current.position, "expected a closing `}`"));
            }
            let field = self.expect(Kind::Word, "field name")?;
            if fields.len() == MAX_FIELDS_PER_TYPE {
                return Err(self.error(
                    field.position,
                    format!("the limit of {MAX_FIELDS_PER_TYPE} fields is exceeded"),
                ));
            }
            if !names.insert(field.text) {
                return Err(self.error(field.position, format!("repeated field `{}`", field.text)));
            }
            self.punctuation(b':')?;
            fields.push(FieldDescriptor {
                name: field.text.to_owned(),
                field_type: self.field_type()?,
            });
        }
        Ok((
            TypeDescriptor {
                name: name.text.to_owned(),
                full_name: format!("{namespace}.{}", name.text),
                kind,
                fields,
            },
            name.position,
        ))
    }

    fn channel(&mut self) -> Result<Channel, SchemaError> {
        let token = self.expect(Kind::Word, "message channel")?;
        match token.text {
            "unreliable" => Ok(Channel::UnreliableSequenced),
            "reliable" => Ok(Channel::ReliableOrdered),
            "unordered" => Ok(Channel::ReliableUnordered),
            name => Err(self.error(token.position, format!("unknown channel `{name}`"))),
        }
    }

    fn field_type(&mut self) -> Result<FieldType, SchemaError> {
        let token = self.expect(Kind::Word, "field type")?;
        match token.text {
            "bool" => Ok(FieldType::Bool),
            "varuint" => Ok(FieldType::VarUInt),
            "string" => Ok(FieldType::String),
            "bytes" => Ok(FieldType::Bytes),
            "uint" | "sint" | "fixed" => self.number_type(token),
            name => Err(self.error(token.position, format!("unknown field type `{name}`"))),
        }
    }

    fn number_type(&mut self, kind: Token<'_>) -> Result<FieldType, SchemaError> {
        self.punctuation(b'(')?;
        let position = self.current.position;
        let bits: u8 = self.number("field width")?;
        let min = if kind.text == "uint" { 1 } else { 2 };
        if !(min..=32).contains(&bits) {
            return Err(self.error(
                position,
                format!("width `{}` is out of the range {min}..32", kind.text),
            ));
        }

        let field_type = match kind.text {
            "uint" => FieldType::UInt(bits),
            "sint" => FieldType::SInt(bits),
            _ => {
                self.punctuation(b',')?;
                let position = self.current.position;
                let scale = self.number("scale")?;
                if scale == 0 {
                    return Err(self.error(position, "the scale must be positive"));
                }
                FieldType::Fixed { bits, scale }
            }
        };
        self.punctuation(b')')?;
        Ok(field_type)
    }

    fn number<T: FromStr>(&mut self, what: &str) -> Result<T, SchemaError> {
        let token = self.expect(Kind::Number, what)?;
        token.text.parse().map_err(|_| {
            self.error(
                token.position,
                format!("{what}: the number `{}` is out of range", token.text),
            )
        })
    }

    fn at_word(&self, word: &str) -> bool {
        self.current.kind == Kind::Word && self.current.text == word
    }

    fn eat(&mut self, punctuation: u8) -> Result<bool, SchemaError> {
        if self.current.kind != Kind::Punctuation(punctuation) {
            return Ok(false);
        }
        self.take()?;
        Ok(true)
    }

    fn punctuation(&mut self, punctuation: u8) -> Result<(), SchemaError> {
        if !self.eat(punctuation)? {
            return Err(self.error(
                self.current.position,
                format!("expected the character `{}`", char::from(punctuation)),
            ));
        }
        Ok(())
    }

    fn expect(&mut self, expected: Kind, what: &str) -> Result<Token<'a>, SchemaError> {
        if self.current.kind != expected {
            return Err(self.error(self.current.position, format!("expected: {what}")));
        }
        self.take()
    }

    fn take(&mut self) -> Result<Token<'a>, SchemaError> {
        let current = self.current;
        self.current = self.lexer.next()?;
        Ok(current)
    }

    fn error(&self, position: Position, message: impl Into<String>) -> SchemaError {
        SchemaError::at(self.lexer.source, position, message)
    }
}

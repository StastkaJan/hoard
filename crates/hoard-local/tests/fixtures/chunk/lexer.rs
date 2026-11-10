//! A tiny SQL lexer used as a chunker fixture.

use std::collections::HashMap;
use std::fmt;

const MAX_TOKEN: usize = 256;

/// One lexed token.
#[derive(Debug, Clone, PartialEq)]
pub enum Token {
    Keyword(&'static str),
    Ident(String),
    Number(f64),
}

/// Lexer state over one input string.
pub struct Lexer<'a> {
    input: &'a str,
    pos: usize,
}

impl<'a> Lexer<'a> {
    pub fn new(input: &'a str) -> Self {
        Self { input, pos: 0 }
    }

    /// Next whitespace-separated word, if any.
    pub fn word(&mut self) -> Option<&'a str> {
        let rest = self.input[self.pos..].trim_start();
        let start = self.input.len() - rest.len();
        let len = rest.find(char::is_whitespace).unwrap_or(rest.len()).min(MAX_TOKEN);
        self.pos = start + len;
        (len > 0).then(|| &self.input[start..start + len])
    }
}

impl fmt::Display for Token {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{self:?}")
    }
}

/// Maps an upper-case word to its keyword, if it is one.
pub fn keyword(word: &str) -> Option<&'static str> {
    let kw = match word {
        "ABORT" => "ABORT",
        "ACTION" => "ACTION",
        "ADD" => "ADD",
        "AFTER" => "AFTER",
        "ALL" => "ALL",
        "ALTER" => "ALTER",
        "ALWAYS" => "ALWAYS",
        "ANALYZE" => "ANALYZE",
        "AND" => "AND",
        "AS" => "AS",
        "ASC" => "ASC",
        "ATTACH" => "ATTACH",
        "AUTOINCREMENT" => "AUTOINCREMENT",
        "BEFORE" => "BEFORE",
        "BEGIN" => "BEGIN",
        "BETWEEN" => "BETWEEN",
        "BY" => "BY",
        "CASCADE" => "CASCADE",
        "CASE" => "CASE",
        "CAST" => "CAST",
        "CHECK" => "CHECK",
        "COLLATE" => "COLLATE",
        "COLUMN" => "COLUMN",
        "COMMIT" => "COMMIT",
        "CONFLICT" => "CONFLICT",
        "CONSTRAINT" => "CONSTRAINT",
        "CREATE" => "CREATE",
        "CROSS" => "CROSS",
        "CURRENT" => "CURRENT",
        "DATABASE" => "DATABASE",
        "DEFAULT" => "DEFAULT",
        "DEFERRED" => "DEFERRED",
        "DELETE" => "DELETE",
        "DESC" => "DESC",
        "DETACH" => "DETACH",
        "DISTINCT" => "DISTINCT",
        "DO" => "DO",
        "DROP" => "DROP",
        "EACH" => "EACH",
        "ELSE" => "ELSE",
        "END" => "END",
        "ESCAPE" => "ESCAPE",
        "EXCEPT" => "EXCEPT",
        "EXCLUSIVE" => "EXCLUSIVE",
        "EXISTS" => "EXISTS",
        "EXPLAIN" => "EXPLAIN",
        "FAIL" => "FAIL",
        "FILTER" => "FILTER",
        "FIRST" => "FIRST",
        "FOLLOWING" => "FOLLOWING",
        "FOR" => "FOR",
        "FOREIGN" => "FOREIGN",
        "FROM" => "FROM",
        "FULL" => "FULL",
        "GLOB" => "GLOB",
        "GROUP" => "GROUP",
        "HAVING" => "HAVING",
        "IF" => "IF",
        "IGNORE" => "IGNORE",
        "IMMEDIATE" => "IMMEDIATE",
        "IN" => "IN",
        "INDEX" => "INDEX",
        "INNER" => "INNER",
        "INSERT" => "INSERT",
        "INSTEAD" => "INSTEAD",
        "INTERSECT" => "INTERSECT",
        "INTO" => "INTO",
        "IS" => "IS",
        "JOIN" => "JOIN",
        "KEY" => "KEY",
        "LEFT" => "LEFT",
        "LIKE" => "LIKE",
        "LIMIT" => "LIMIT",
        "MATCH" => "MATCH",
        "NATURAL" => "NATURAL",
        "NOT" => "NOT",
        "NULL" => "NULL",
        "OF" => "OF",
        "OFFSET" => "OFFSET",
        "ON" => "ON",
        "OR" => "OR",
        "ORDER" => "ORDER",
        "OUTER" => "OUTER",
        "PRIMARY" => "PRIMARY",
        "SELECT" => "SELECT",
        "WHERE" => "WHERE",
        _ => return None,
    };
    Some(kw)
}

pub fn counts(words: &[&str]) -> HashMap<String, usize> {
    let mut out = HashMap::new();
    for w in words {
        *out.entry(w.to_string()).or_default() += 1;
    }
    out
}

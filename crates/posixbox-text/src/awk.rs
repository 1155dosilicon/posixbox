//! Practical POSIX `awk` interpreter (lexer, recursive-descent parser, evaluator).
//!
//! Supports `BEGIN`/`END`, pattern-action rules, `-F`, `-v`, `-f`, `$0..$NF`,
//! `FS`/`OFS`/`ORS`/`NR`/`FNR`/`NF`/`FILENAME`, associative arrays, `for (k in arr)`,
//! `if`/`else`/`while`/`for`, `print`/`printf` (with `>`/`>>`), regex matching (`~`, `!~`),
//! and standard built-in functions (`length`, `substr`, `index`, `split`, `sub`, `gsub`,
//! `match`, `tolower`, `toupper`, `sprintf`, `int`, `sqrt`, `sin`, `cos`, `log`, `exp`).

use anyhow::{bail, Context, Result};
use posixbox_common::{
    expand_file_args, format_applet_error, normalize_path, open_input, AppResult,
};
use regex::Regex;
use std::cmp::Ordering;
use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

#[derive(Debug)]
struct AwkFatalError(String);

impl std::fmt::Display for AwkFatalError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "fatal: {}", self.0)
    }
}

impl std::error::Error for AwkFatalError {}

fn awk_fatal(msg: impl Into<String>) -> anyhow::Error {
    anyhow::Error::new(AwkFatalError(msg.into()))
}

fn is_stdout_path(path: &str) -> bool {
    matches!(path, "/dev/stdout" | "/dev/fd/1")
}

fn is_stderr_path(path: &str) -> bool {
    matches!(path, "/dev/stderr" | "/dev/fd/2")
}

fn is_stdin_path(path: &str) -> bool {
    matches!(path, "-" | "/dev/stdin" | "/dev/fd/0")
}

// ---------------------------------------------------------------------------
// CLI entry point
// ---------------------------------------------------------------------------

pub fn run(args: &[String]) -> AppResult {
    match run_awk_inner(args) {
        Ok(code) => Ok(code),
        Err(err) => {
            let is_fatal = err.chain().any(|e| e.is::<AwkFatalError>());
            eprintln!("{}", format_applet_error("awk", &err));
            Ok(if is_fatal { 2 } else { 1 })
        }
    }
}

fn run_awk_inner(args: &[String]) -> AppResult {
    let mut fs_opt: Option<String> = None;
    let mut vars: Vec<(String, String)> = Vec::new();
    let mut prog_source: Option<String> = None;
    let mut files: Vec<String> = Vec::new();

    let mut i = 0;
    let mut end_opts = false;
    while i < args.len() {
        let arg = &args[i];
        if !end_opts && arg == "--" {
            end_opts = true;
            i += 1;
            continue;
        }
        if !end_opts && (arg == "-h" || arg == "--help") {
            println!("Usage: awk [OPTIONS] 'PROGRAM' [FILE...]");
            println!("  -F SEP       Use SEP as field separator (FS)");
            println!("  -v VAR=VAL   Assign variable VAR before program execution");
            println!("  -f FILE      Read AWK program source from FILE");
            return Ok(0);
        }
        if !end_opts && (arg == "-V" || arg == "--version") {
            println!("awk (posixbox) {}", env!("CARGO_PKG_VERSION"));
            return Ok(0);
        }
        if !end_opts && arg.starts_with('-') && arg != "-" {
            if arg == "-F" || arg == "--field-separator" {
                i += 1;
                fs_opt = Some(args.get(i).context("-F requires a separator")?.clone());
            } else if let Some(rest) = arg.strip_prefix("--field-separator=") {
                fs_opt = Some(rest.to_string());
            } else if let Some(rest) = arg.strip_prefix("-F") {
                fs_opt = Some(rest.to_string());
            } else if arg == "-v" || arg == "--assign" {
                i += 1;
                let assign = args.get(i).context("-v requires VAR=VAL")?;
                let (k, v) = assign
                    .split_once('=')
                    .context("-v argument must be VAR=VAL")?;
                vars.push((k.to_string(), unescape_str(v)));
            } else if let Some(rest) = arg.strip_prefix("--assign=") {
                let (k, v) = rest
                    .split_once('=')
                    .context("-v argument must be VAR=VAL")?;
                vars.push((k.to_string(), unescape_str(v)));
            } else if let Some(rest) = arg.strip_prefix("-v") {
                let (k, v) = rest
                    .split_once('=')
                    .context("-v argument must be VAR=VAL")?;
                vars.push((k.to_string(), unescape_str(v)));
            } else if arg == "-f" || arg == "--file" {
                i += 1;
                let path = args.get(i).context("-f requires a file")?;
                let text = fs::read_to_string(path).map_err(|e| {
                    awk_fatal(format!(
                        "cannot open source file '{path}' for reading: {}",
                        posixbox_common::posix_io_message(&e)
                    ))
                })?;
                prog_source = Some(match prog_source {
                    Some(prev) => format!("{prev}\n{text}"),
                    None => text,
                });
            } else if let Some(path) = arg
                .strip_prefix("--file=")
                .or_else(|| arg.strip_prefix("-f").filter(|r| !r.is_empty()))
            {
                let text = fs::read_to_string(path).map_err(|e| {
                    awk_fatal(format!(
                        "cannot open source file '{path}' for reading: {}",
                        posixbox_common::posix_io_message(&e)
                    ))
                })?;
                prog_source = Some(match prog_source {
                    Some(prev) => format!("{prev}\n{text}"),
                    None => text,
                });
            } else {
                bail!("unrecognized option '{arg}'");
            }
        } else if prog_source.is_none() {
            prog_source = Some(arg.clone());
        } else {
            files.push(arg.clone());
        }
        i += 1;
    }

    let source = prog_source.context("missing program")?;
    let program = parse_program(&source)?;

    let inputs = if files.is_empty() {
        vec!["-".to_string()]
    } else {
        expand_file_args(&files)
    };

    let stdout = io::stdout();
    let mut out = io::BufWriter::new(stdout.lock());
    let mut err_stream = io::stderr();
    let mut vm = Vm::new(&mut out, &mut err_stream);

    if let Some(sep) = fs_opt {
        vm.vars
            .insert("FS".to_string(), Val::Str(unescape_str(&sep)));
    }
    for (k, v) in vars {
        vm.vars.insert(k, Val::from_input(v));
    }

    let exit_code = vm.execute(&program, &inputs, !files.is_empty())?;
    vm.flush_all()?;
    Ok(exit_code)
}

// ---------------------------------------------------------------------------
// Lexer
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
enum Token {
    Ident(String),
    Number(f64),
    Str(String),
    Regex(String),
    Begin,
    End,
    If,
    Else,
    Do,
    While,
    For,
    In,
    Break,
    Continue,
    Next,
    Exit,
    Delete,
    Print,
    Printf,
    Getline,
    Function,
    Return,
    LBrace,
    RBrace,
    LParen,
    RParen,
    LBracket,
    RBracket,
    Semi,
    Newline,
    Comma,
    Dollar,
    Question,
    Colon,
    Plus,
    Minus,
    Star,
    Slash,
    Percent,
    Caret,
    PlusPlus,
    MinusMinus,
    Eq,
    PlusEq,
    MinusEq,
    StarEq,
    SlashEq,
    PercentEq,
    CaretEq,
    EqEq,
    NotEq,
    Lt,
    Le,
    Gt,
    Ge,
    GtGt,
    Pipe,
    AndAnd,
    OrOr,
    Bang,
    Tilde,
    NotTilde,
    Eof,
}

fn tokenize(src: &str) -> Result<Vec<Token>> {
    let chars: Vec<char> = src.chars().collect();
    let mut tokens = Vec::new();
    let mut i = 0;

    let can_start_regex = |toks: &[Token]| -> bool {
        match toks.last() {
            None => true,
            Some(t) => matches!(
                t,
                Token::LBrace
                    | Token::RBrace
                    | Token::LParen
                    | Token::LBracket
                    | Token::Semi
                    | Token::Newline
                    | Token::Comma
                    | Token::Question
                    | Token::Colon
                    | Token::Eq
                    | Token::EqEq
                    | Token::NotEq
                    | Token::Lt
                    | Token::Le
                    | Token::Gt
                    | Token::Ge
                    | Token::AndAnd
                    | Token::OrOr
                    | Token::Bang
                    | Token::Tilde
                    | Token::NotTilde
                    | Token::Print
                    | Token::Printf
                    | Token::If
                    | Token::Else
                    | Token::Do
                    | Token::While
                    | Token::Return
            ),
        }
    };

    while i < chars.len() {
        let c = chars[i];
        if c == ' ' || c == '\t' || c == '\r' {
            i += 1;
            continue;
        }
        if c == '\\' && i + 1 < chars.len() && chars[i + 1] == '\n' {
            i += 2;
            continue;
        }
        if c == '#' {
            while i < chars.len() && chars[i] != '\n' {
                i += 1;
            }
            continue;
        }
        if c == '\n' {
            tokens.push(Token::Newline);
            i += 1;
            continue;
        }
        if c == '"' {
            i += 1;
            let mut s = String::new();
            while i < chars.len() && chars[i] != '"' {
                if chars[i] == '\\' && i + 1 < chars.len() {
                    i += 1;
                    s.push(unescape_char(chars[i]));
                } else {
                    s.push(chars[i]);
                }
                i += 1;
            }
            if i >= chars.len() {
                bail!("unterminated string literal");
            }
            i += 1;
            tokens.push(Token::Str(s));
            continue;
        }
        if c == '/' && can_start_regex(&tokens) {
            i += 1;
            let mut pat = String::new();
            while i < chars.len() && chars[i] != '/' {
                if chars[i] == '\\' && i + 1 < chars.len() {
                    if chars[i + 1] == '/' {
                        pat.push('/');
                    } else {
                        pat.push('\\');
                        pat.push(chars[i + 1]);
                    }
                    i += 2;
                } else {
                    pat.push(chars[i]);
                    i += 1;
                }
            }
            if i >= chars.len() {
                bail!("unterminated regex literal");
            }
            i += 1;
            tokens.push(Token::Regex(pat));
            continue;
        }
        if c.is_ascii_digit() || (c == '.' && i + 1 < chars.len() && chars[i + 1].is_ascii_digit())
        {
            let start = i;
            let mut seen_dot = false;
            while i < chars.len() {
                let ch = chars[i];
                if ch.is_ascii_digit() {
                    i += 1;
                } else if ch == '.' && !seen_dot {
                    seen_dot = true;
                    i += 1;
                } else if (ch == 'e' || ch == 'E') && i + 1 < chars.len() {
                    i += 1;
                    if chars[i] == '+' || chars[i] == '-' {
                        i += 1;
                    }
                } else {
                    break;
                }
            }
            let num_str: String = chars[start..i].iter().collect();
            let val: f64 = num_str
                .parse()
                .with_context(|| format!("invalid number '{num_str}'"))?;
            tokens.push(Token::Number(val));
            continue;
        }
        if c.is_ascii_alphabetic() || c == '_' {
            let start = i;
            while i < chars.len() && (chars[i].is_ascii_alphanumeric() || chars[i] == '_') {
                i += 1;
            }
            let ident: String = chars[start..i].iter().collect();
            let tok = match ident.as_str() {
                "BEGIN" => Token::Begin,
                "END" => Token::End,
                "if" => Token::If,
                "else" => Token::Else,
                "do" => Token::Do,
                "while" => Token::While,
                "for" => Token::For,
                "in" => Token::In,
                "break" => Token::Break,
                "continue" => Token::Continue,
                "next" => Token::Next,
                "exit" => Token::Exit,
                "delete" => Token::Delete,
                "print" => Token::Print,
                "printf" => Token::Printf,
                "getline" => Token::Getline,
                "function" | "func" => Token::Function,
                "return" => Token::Return,
                _ => Token::Ident(ident),
            };
            tokens.push(tok);
            continue;
        }

        let next = chars.get(i + 1).copied();
        let next2 = chars.get(i + 2).copied();
        if c == '*' && next == Some('*') && next2 == Some('=') {
            tokens.push(Token::CaretEq);
            i += 3;
            continue;
        }
        let two = match (c, next) {
            ('+', Some('+')) => Some(Token::PlusPlus),
            ('-', Some('-')) => Some(Token::MinusMinus),
            ('+', Some('=')) => Some(Token::PlusEq),
            ('-', Some('=')) => Some(Token::MinusEq),
            ('*', Some('*')) => Some(Token::Caret),
            ('*', Some('=')) => Some(Token::StarEq),
            ('/', Some('=')) => Some(Token::SlashEq),
            ('%', Some('=')) => Some(Token::PercentEq),
            ('^', Some('=')) => Some(Token::CaretEq),
            ('=', Some('=')) => Some(Token::EqEq),
            ('!', Some('=')) => Some(Token::NotEq),
            ('<', Some('=')) => Some(Token::Le),
            ('>', Some('=')) => Some(Token::Ge),
            ('>', Some('>')) => Some(Token::GtGt),
            ('&', Some('&')) => Some(Token::AndAnd),
            ('|', Some('|')) => Some(Token::OrOr),
            ('!', Some('~')) => Some(Token::NotTilde),
            _ => None,
        };
        if let Some(tok) = two {
            tokens.push(tok);
            i += 2;
            continue;
        }

        let one = match c {
            '{' => Token::LBrace,
            '}' => Token::RBrace,
            '(' => Token::LParen,
            ')' => Token::RParen,
            '[' => Token::LBracket,
            ']' => Token::RBracket,
            ';' => Token::Semi,
            ',' => Token::Comma,
            '$' => Token::Dollar,
            '?' => Token::Question,
            ':' => Token::Colon,
            '+' => Token::Plus,
            '-' => Token::Minus,
            '*' => Token::Star,
            '/' => Token::Slash,
            '%' => Token::Percent,
            '^' => Token::Caret,
            '=' => Token::Eq,
            '<' => Token::Lt,
            '>' => Token::Gt,
            '|' => Token::Pipe,
            '!' => Token::Bang,
            '~' => Token::Tilde,
            other => bail!("unexpected character '{other}'"),
        };
        tokens.push(one);
        i += 1;
    }

    tokens.push(Token::Eof);
    Ok(tokens)
}

fn unescape_char(c: char) -> char {
    match c {
        'n' => '\n',
        't' => '\t',
        'r' => '\r',
        '\\' => '\\',
        '"' => '"',
        other => other,
    }
}

fn unescape_str(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let chars: Vec<char> = s.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '\\' && i + 1 < chars.len() {
            out.push(unescape_char(chars[i + 1]));
            i += 2;
        } else {
            out.push(chars[i]);
            i += 1;
        }
    }
    out
}

// ---------------------------------------------------------------------------
// AST & Parser
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
struct FuncDef {
    params: Vec<String>,
    body: Vec<Stmt>,
}

#[derive(Debug, Clone)]
struct Program {
    functions: BTreeMap<String, FuncDef>,
    begin: Vec<Vec<Stmt>>,
    rules: Vec<Rule>,
    end: Vec<Vec<Stmt>>,
}

#[derive(Debug, Clone)]
enum Pattern {
    Always,
    Expr(Expr),
    Range(Expr, Expr),
}

#[derive(Debug, Clone)]
struct Rule {
    pattern: Pattern,
    action: Vec<Stmt>,
}

#[derive(Debug, Clone)]
enum Redir {
    Trunc(Expr),
    Append(Expr),
    Pipe(Expr),
}

#[derive(Debug, Clone)]
enum Stmt {
    Block(Vec<Stmt>),
    Expr(Expr),
    Print(Vec<Expr>, Option<Redir>),
    Printf(Vec<Expr>, Option<Redir>),
    If(Expr, Box<Stmt>, Option<Box<Stmt>>),
    While(Expr, Box<Stmt>),
    DoWhile(Box<Stmt>, Expr),
    For(
        Option<Box<Stmt>>,
        Option<Expr>,
        Option<Box<Stmt>>,
        Box<Stmt>,
    ),
    ForIn(String, String, Box<Stmt>),
    Break,
    Continue,
    Next,
    Exit(Option<Expr>),
    Return(Option<Expr>),
    Delete(String, Option<Vec<Expr>>),
}

#[derive(Debug, Clone)]
enum AssignOp {
    Set,
    Add,
    Sub,
    Mul,
    Div,
    Mod,
    Pow,
}

#[derive(Debug, Clone)]
enum BinOp {
    Add,
    Sub,
    Mul,
    Div,
    Mod,
    Pow,
    Concat,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    Match,
    NotMatch,
    And,
    Or,
}

#[derive(Debug, Clone)]
enum Expr {
    Num(f64),
    Str(String),
    Regex(String),
    Var(String),
    Field(Box<Expr>),
    Index(String, Vec<Expr>),
    In(Vec<Expr>, String),
    UnaryPlus(Box<Expr>),
    UnaryMinus(Box<Expr>),
    Not(Box<Expr>),
    PreInc(Box<Expr>, f64),
    PostInc(Box<Expr>, f64),
    Binary(BinOp, Box<Expr>, Box<Expr>),
    Ternary(Box<Expr>, Box<Expr>, Box<Expr>),
    Assign(Box<Expr>, AssignOp, Box<Expr>),
    Call(String, Vec<Expr>),
    Getline {
        cmd: Option<Box<Expr>>,
        target: Option<Box<Expr>>,
        file: Option<Box<Expr>>,
    },
}

struct Parser {
    tokens: Vec<Token>,
    pos: usize,
}

fn parse_program(src: &str) -> Result<Program> {
    let tokens = tokenize(src)?;
    let mut p = Parser { tokens, pos: 0 };
    p.program()
}

impl Parser {
    fn peek(&self) -> &Token {
        self.tokens.get(self.pos).unwrap_or(&Token::Eof)
    }

    fn peek_n(&self, n: usize) -> &Token {
        self.tokens.get(self.pos + n).unwrap_or(&Token::Eof)
    }

    fn advance(&mut self) -> Token {
        let tok = self.peek().clone();
        if self.pos < self.tokens.len() {
            self.pos += 1;
        }
        tok
    }

    fn skip_seps(&mut self) {
        while matches!(self.peek(), Token::Newline | Token::Semi) {
            self.advance();
        }
    }

    fn skip_newlines(&mut self) {
        while matches!(self.peek(), Token::Newline) {
            self.advance();
        }
    }

    fn expect(&mut self, expected: &Token) -> Result<()> {
        if self.peek() == expected {
            self.advance();
            Ok(())
        } else {
            bail!("expected {:?}, got {:?}", expected, self.peek());
        }
    }

    fn program(&mut self) -> Result<Program> {
        let mut functions = BTreeMap::new();
        let mut begin = Vec::new();
        let mut rules = Vec::new();
        let mut end = Vec::new();

        self.skip_seps();
        while *self.peek() != Token::Eof {
            match self.peek() {
                Token::Function => {
                    self.advance();
                    let name = match self.advance() {
                        Token::Ident(s) => s,
                        t => bail!("expected function name after 'function', got {t:?}"),
                    };
                    self.expect(&Token::LParen)?;
                    self.skip_newlines();
                    let mut params = Vec::new();
                    if *self.peek() != Token::RParen {
                        loop {
                            match self.advance() {
                                Token::Ident(p) => params.push(p),
                                t => bail!("expected parameter name, got {t:?}"),
                            }
                            self.skip_newlines();
                            if *self.peek() == Token::Comma {
                                self.advance();
                                self.skip_newlines();
                            } else {
                                break;
                            }
                        }
                    }
                    self.expect(&Token::RParen)?;
                    self.skip_newlines();
                    let body = self.block()?;
                    functions.insert(name, FuncDef { params, body });
                }
                Token::Begin => {
                    self.advance();
                    self.skip_newlines();
                    begin.push(self.block()?);
                }
                Token::End => {
                    self.advance();
                    self.skip_newlines();
                    end.push(self.block()?);
                }
                Token::LBrace => {
                    let action = self.block()?;
                    rules.push(Rule {
                        pattern: Pattern::Always,
                        action,
                    });
                }
                _ => {
                    let pat1 = self.expr(false)?;
                    let pattern = if *self.peek() == Token::Comma {
                        self.advance();
                        self.skip_newlines();
                        let pat2 = self.expr(false)?;
                        Pattern::Range(pat1, pat2)
                    } else {
                        Pattern::Expr(pat1)
                    };
                    let action = if *self.peek() == Token::LBrace {
                        self.block()?
                    } else {
                        vec![Stmt::Print(vec![], None)]
                    };
                    rules.push(Rule { pattern, action });
                }
            }
            self.skip_seps();
        }

        Ok(Program {
            functions,
            begin,
            rules,
            end,
        })
    }

    fn block(&mut self) -> Result<Vec<Stmt>> {
        self.expect(&Token::LBrace)?;
        self.skip_seps();
        let mut stmts = Vec::new();
        while *self.peek() != Token::RBrace && *self.peek() != Token::Eof {
            stmts.push(self.stmt()?);
            self.skip_seps();
        }
        self.expect(&Token::RBrace)?;
        Ok(stmts)
    }

    fn stmt(&mut self) -> Result<Stmt> {
        self.skip_newlines();
        match self.peek().clone() {
            Token::Semi => {
                self.advance();
                Ok(Stmt::Block(Vec::new()))
            }
            Token::LBrace => Ok(Stmt::Block(self.block()?)),
            Token::If => {
                self.advance();
                self.expect(&Token::LParen)?;
                let cond = self.expr(false)?;
                self.expect(&Token::RParen)?;
                self.skip_newlines();
                let then_b = Box::new(self.stmt()?);
                let saved = self.pos;
                self.skip_seps();
                let else_b = if *self.peek() == Token::Else {
                    self.advance();
                    self.skip_newlines();
                    Some(Box::new(self.stmt()?))
                } else {
                    self.pos = saved;
                    None
                };
                Ok(Stmt::If(cond, then_b, else_b))
            }
            Token::While => {
                self.advance();
                self.expect(&Token::LParen)?;
                let cond = self.expr(false)?;
                self.expect(&Token::RParen)?;
                self.skip_newlines();
                let body = Box::new(self.stmt()?);
                Ok(Stmt::While(cond, body))
            }
            Token::Do => {
                self.advance();
                self.skip_newlines();
                let body = Box::new(self.stmt()?);
                self.skip_seps();
                self.expect(&Token::While)?;
                self.expect(&Token::LParen)?;
                let cond = self.expr(false)?;
                self.expect(&Token::RParen)?;
                Ok(Stmt::DoWhile(body, cond))
            }
            Token::For => {
                self.advance();
                self.expect(&Token::LParen)?;
                // Check `for (ident in array)`
                if let (Token::Ident(var), Token::In, Token::Ident(arr), Token::RParen) = (
                    self.peek().clone(),
                    self.peek_n(1).clone(),
                    self.peek_n(2).clone(),
                    self.peek_n(3).clone(),
                ) {
                    self.pos += 4;
                    self.skip_newlines();
                    let body = Box::new(self.stmt()?);
                    return Ok(Stmt::ForIn(var, arr, body));
                }
                let init = if *self.peek() != Token::Semi {
                    Some(Box::new(Stmt::Expr(self.expr(false)?)))
                } else {
                    None
                };
                self.expect(&Token::Semi)?;
                let cond = if *self.peek() != Token::Semi {
                    Some(self.expr(false)?)
                } else {
                    None
                };
                self.expect(&Token::Semi)?;
                let step = if *self.peek() != Token::RParen {
                    Some(Box::new(Stmt::Expr(self.expr(false)?)))
                } else {
                    None
                };
                self.expect(&Token::RParen)?;
                self.skip_newlines();
                let body = Box::new(self.stmt()?);
                Ok(Stmt::For(init, cond, step, body))
            }
            Token::Break => {
                self.advance();
                Ok(Stmt::Break)
            }
            Token::Continue => {
                self.advance();
                Ok(Stmt::Continue)
            }
            Token::Next => {
                self.advance();
                Ok(Stmt::Next)
            }
            Token::Exit => {
                self.advance();
                let code = if self.starts_expr() {
                    Some(self.expr(false)?)
                } else {
                    None
                };
                Ok(Stmt::Exit(code))
            }
            Token::Return => {
                self.advance();
                let val = if self.starts_expr() {
                    Some(self.expr(false)?)
                } else {
                    None
                };
                Ok(Stmt::Return(val))
            }
            Token::Delete => {
                self.advance();
                let name = match self.advance() {
                    Token::Ident(s) => s,
                    t => bail!("expected array name after delete, got {t:?}"),
                };
                let keys = if *self.peek() == Token::LBracket {
                    self.advance();
                    let mut ks = vec![self.expr(false)?];
                    while *self.peek() == Token::Comma {
                        self.advance();
                        ks.push(self.expr(false)?);
                    }
                    self.expect(&Token::RBracket)?;
                    Some(ks)
                } else {
                    None
                };
                Ok(Stmt::Delete(name, keys))
            }
            Token::Print => {
                self.advance();
                let (args, redir) = self.parse_print_args()?;
                Ok(Stmt::Print(args, redir))
            }
            Token::Printf => {
                self.advance();
                let (args, redir) = self.parse_print_args()?;
                Ok(Stmt::Printf(args, redir))
            }
            _ => Ok(Stmt::Expr(self.expr(false)?)),
        }
    }

    fn is_print_terminator(tok: &Token) -> bool {
        matches!(
            tok,
            Token::Semi
                | Token::Newline
                | Token::RBrace
                | Token::Else
                | Token::Eof
                | Token::Gt
                | Token::GtGt
                | Token::Pipe
        )
    }

    fn parse_print_args(&mut self) -> Result<(Vec<Expr>, Option<Redir>)> {
        let mut args = Vec::new();
        if *self.peek() == Token::LParen {
            // Try POSIX parenthesized expression list: `print (e1, e2, ...) [redir]`
            // Only applies when `)` is immediately followed by a statement terminator
            // or output redirection; otherwise `(` begins a regular expression
            // (e.g. `print (1)(2)`, `print (1) + 2`, `print (1, 2) in a`).
            let saved = self.pos;
            self.advance(); // consume '('
            self.skip_newlines();
            let mut parsed_paren: Option<Vec<Expr>> = None;
            if *self.peek() != Token::RParen {
                let mut list = Vec::new();
                let mut ok = true;
                match self.expr(false) {
                    Ok(first) => list.push(first),
                    Err(_) => ok = false,
                }
                while ok && *self.peek() == Token::Comma {
                    self.advance();
                    self.skip_newlines();
                    match self.expr(false) {
                        Ok(e) => list.push(e),
                        Err(_) => ok = false,
                    }
                }
                if ok {
                    self.skip_newlines();
                    if *self.peek() == Token::RParen {
                        self.advance(); // consume ')'
                        if Self::is_print_terminator(self.peek()) {
                            parsed_paren = Some(list);
                        }
                    }
                }
            }
            if let Some(list) = parsed_paren {
                args = list;
            } else {
                self.pos = saved;
                args.push(self.expr(true)?);
                while *self.peek() == Token::Comma {
                    self.advance();
                    self.skip_newlines();
                    args.push(self.expr(true)?);
                }
            }
        } else if self.starts_expr() {
            args.push(self.expr(true)?);
            while *self.peek() == Token::Comma {
                self.advance();
                self.skip_newlines();
                args.push(self.expr(true)?);
            }
        }
        let redir = match self.peek() {
            Token::Gt => {
                self.advance();
                Some(Redir::Trunc(self.expr(false)?))
            }
            Token::GtGt => {
                self.advance();
                Some(Redir::Append(self.expr(false)?))
            }
            Token::Pipe => {
                self.advance();
                Some(Redir::Pipe(self.expr(false)?))
            }
            _ => None,
        };
        Ok((args, redir))
    }

    fn starts_expr(&self) -> bool {
        matches!(
            self.peek(),
            Token::Ident(_)
                | Token::Number(_)
                | Token::Str(_)
                | Token::Regex(_)
                | Token::Getline
                | Token::Dollar
                | Token::LParen
                | Token::Minus
                | Token::Plus
                | Token::Bang
                | Token::PlusPlus
                | Token::MinusMinus
        )
    }

    fn expr(&mut self, in_print: bool) -> Result<Expr> {
        self.assign_expr(in_print)
    }

    fn assign_expr(&mut self, in_print: bool) -> Result<Expr> {
        let lhs = self.ternary_expr(in_print)?;
        let op = match self.peek() {
            Token::Eq => Some(AssignOp::Set),
            Token::PlusEq => Some(AssignOp::Add),
            Token::MinusEq => Some(AssignOp::Sub),
            Token::StarEq => Some(AssignOp::Mul),
            Token::SlashEq => Some(AssignOp::Div),
            Token::PercentEq => Some(AssignOp::Mod),
            Token::CaretEq => Some(AssignOp::Pow),
            _ => None,
        };
        if let Some(op) = op {
            self.advance();
            let rhs = self.assign_expr(in_print)?;
            Ok(Expr::Assign(Box::new(lhs), op, Box::new(rhs)))
        } else {
            Ok(lhs)
        }
    }

    fn ternary_expr(&mut self, in_print: bool) -> Result<Expr> {
        let cond = self.or_expr(in_print)?;
        if *self.peek() == Token::Question {
            self.advance();
            let t = self.expr(in_print)?;
            self.expect(&Token::Colon)?;
            let f = self.ternary_expr(in_print)?;
            Ok(Expr::Ternary(Box::new(cond), Box::new(t), Box::new(f)))
        } else {
            Ok(cond)
        }
    }

    fn or_expr(&mut self, in_print: bool) -> Result<Expr> {
        let mut left = self.and_expr(in_print)?;
        while *self.peek() == Token::OrOr {
            self.advance();
            self.skip_newlines();
            let right = self.and_expr(in_print)?;
            left = Expr::Binary(BinOp::Or, Box::new(left), Box::new(right));
        }
        Ok(left)
    }

    fn and_expr(&mut self, in_print: bool) -> Result<Expr> {
        let mut left = self.in_expr(in_print)?;
        while *self.peek() == Token::AndAnd {
            self.advance();
            self.skip_newlines();
            let right = self.in_expr(in_print)?;
            left = Expr::Binary(BinOp::And, Box::new(left), Box::new(right));
        }
        Ok(left)
    }

    fn in_expr(&mut self, in_print: bool) -> Result<Expr> {
        let left = self.match_expr(in_print)?;
        if *self.peek() == Token::In {
            self.advance();
            let arr = match self.advance() {
                Token::Ident(s) => s,
                t => bail!("expected array identifier after 'in', got {t:?}"),
            };
            Ok(Expr::In(vec![left], arr))
        } else {
            Ok(left)
        }
    }

    fn match_expr(&mut self, in_print: bool) -> Result<Expr> {
        let mut left = self.rel_expr(in_print)?;
        while matches!(self.peek(), Token::Tilde | Token::NotTilde) {
            let op = if self.advance() == Token::Tilde {
                BinOp::Match
            } else {
                BinOp::NotMatch
            };
            let right = self.rel_expr(in_print)?;
            left = Expr::Binary(op, Box::new(left), Box::new(right));
        }
        Ok(left)
    }

    fn rel_expr(&mut self, in_print: bool) -> Result<Expr> {
        let mut left = self.pipe_getline_expr()?;
        loop {
            let op = match self.peek() {
                Token::EqEq => Some(BinOp::Eq),
                Token::NotEq => Some(BinOp::Ne),
                Token::Lt => Some(BinOp::Lt),
                Token::Le => Some(BinOp::Le),
                Token::Gt if !in_print => Some(BinOp::Gt),
                Token::Ge => Some(BinOp::Ge),
                _ => None,
            };
            if let Some(op) = op {
                self.advance();
                let right = self.pipe_getline_expr()?;
                left = Expr::Binary(op, Box::new(left), Box::new(right));
            } else {
                break;
            }
        }
        Ok(left)
    }

    fn pipe_getline_expr(&mut self) -> Result<Expr> {
        let left = self.concat_expr()?;
        if *self.peek() == Token::Pipe && *self.peek_n(1) == Token::Getline {
            self.advance(); // '|'
            self.advance(); // 'getline'
            let target = self.parse_optional_getline_target()?;
            Ok(Expr::Getline {
                cmd: Some(Box::new(left)),
                target,
                file: None,
            })
        } else {
            Ok(left)
        }
    }

    fn parse_optional_getline_target(&mut self) -> Result<Option<Box<Expr>>> {
        match self.peek().clone() {
            Token::Ident(name) if *self.peek_n(1) != Token::LParen => {
                self.advance();
                if *self.peek() == Token::LBracket {
                    self.advance();
                    let mut keys = vec![self.expr(false)?];
                    while *self.peek() == Token::Comma {
                        self.advance();
                        keys.push(self.expr(false)?);
                    }
                    self.expect(&Token::RBracket)?;
                    Ok(Some(Box::new(Expr::Index(name, keys))))
                } else {
                    Ok(Some(Box::new(Expr::Var(name))))
                }
            }
            Token::Dollar => {
                self.advance();
                let idx = self.unary_expr()?;
                Ok(Some(Box::new(Expr::Field(Box::new(idx)))))
            }
            _ => Ok(None),
        }
    }

    fn concat_expr(&mut self) -> Result<Expr> {
        let mut left = self.add_expr()?;
        while matches!(
            self.peek(),
            Token::Ident(_)
                | Token::Number(_)
                | Token::Str(_)
                | Token::Getline
                | Token::Dollar
                | Token::LParen
                | Token::Bang
        ) {
            let right = self.add_expr()?;
            left = Expr::Binary(BinOp::Concat, Box::new(left), Box::new(right));
        }
        Ok(left)
    }

    fn add_expr(&mut self) -> Result<Expr> {
        let mut left = self.mul_expr()?;
        while matches!(self.peek(), Token::Plus | Token::Minus) {
            let op = if self.advance() == Token::Plus {
                BinOp::Add
            } else {
                BinOp::Sub
            };
            let right = self.mul_expr()?;
            left = Expr::Binary(op, Box::new(left), Box::new(right));
        }
        Ok(left)
    }

    fn mul_expr(&mut self) -> Result<Expr> {
        let mut left = self.unary_expr()?;
        while matches!(self.peek(), Token::Star | Token::Slash | Token::Percent) {
            let op = match self.advance() {
                Token::Star => BinOp::Mul,
                Token::Slash => BinOp::Div,
                _ => BinOp::Mod,
            };
            let right = self.unary_expr()?;
            left = Expr::Binary(op, Box::new(left), Box::new(right));
        }
        Ok(left)
    }

    fn unary_expr(&mut self) -> Result<Expr> {
        match self.peek() {
            Token::Minus => {
                self.advance();
                Ok(Expr::UnaryMinus(Box::new(self.unary_expr()?)))
            }
            Token::Plus => {
                self.advance();
                Ok(Expr::UnaryPlus(Box::new(self.unary_expr()?)))
            }
            Token::Bang => {
                self.advance();
                Ok(Expr::Not(Box::new(self.unary_expr()?)))
            }
            Token::PlusPlus => {
                self.advance();
                Ok(Expr::PreInc(Box::new(self.unary_expr()?), 1.0))
            }
            Token::MinusMinus => {
                self.advance();
                Ok(Expr::PreInc(Box::new(self.unary_expr()?), -1.0))
            }
            _ => self.pow_expr(),
        }
    }

    fn pow_expr(&mut self) -> Result<Expr> {
        let base = self.postfix_expr()?;
        if *self.peek() == Token::Caret {
            self.advance();
            let exp = self.unary_expr()?;
            Ok(Expr::Binary(BinOp::Pow, Box::new(base), Box::new(exp)))
        } else {
            Ok(base)
        }
    }

    fn postfix_expr(&mut self) -> Result<Expr> {
        let mut expr = self.primary_expr()?;
        loop {
            match self.peek() {
                Token::PlusPlus => {
                    self.advance();
                    expr = Expr::PostInc(Box::new(expr), 1.0);
                }
                Token::MinusMinus => {
                    self.advance();
                    expr = Expr::PostInc(Box::new(expr), -1.0);
                }
                _ => break,
            }
        }
        Ok(expr)
    }

    fn primary_expr(&mut self) -> Result<Expr> {
        match self.advance() {
            Token::Number(n) => Ok(Expr::Num(n)),
            Token::Str(s) => Ok(Expr::Str(s)),
            Token::Regex(r) => Ok(Expr::Regex(r)),
            Token::Getline => {
                let target = self.parse_optional_getline_target()?;
                let file = if *self.peek() == Token::Lt {
                    self.advance();
                    Some(Box::new(self.concat_expr()?))
                } else {
                    None
                };
                Ok(Expr::Getline {
                    cmd: None,
                    target,
                    file,
                })
            }
            Token::Dollar => {
                let idx = self.unary_expr()?;
                Ok(Expr::Field(Box::new(idx)))
            }
            Token::LParen => {
                self.skip_newlines();
                let first = self.expr(false)?;
                if *self.peek() == Token::Comma {
                    let mut keys = vec![first];
                    while *self.peek() == Token::Comma {
                        self.advance();
                        self.skip_newlines();
                        keys.push(self.expr(false)?);
                    }
                    self.skip_newlines();
                    self.expect(&Token::RParen)?;
                    self.expect(&Token::In)?;
                    let arr = match self.advance() {
                        Token::Ident(s) => s,
                        t => bail!("expected array name after 'in', got {t:?}"),
                    };
                    Ok(Expr::In(keys, arr))
                } else {
                    self.skip_newlines();
                    self.expect(&Token::RParen)?;
                    Ok(first)
                }
            }
            Token::Ident(name) => {
                if *self.peek() == Token::LParen {
                    self.advance();
                    self.skip_newlines();
                    let mut args = Vec::new();
                    if *self.peek() != Token::RParen {
                        args.push(self.expr(false)?);
                        while *self.peek() == Token::Comma {
                            self.advance();
                            self.skip_newlines();
                            args.push(self.expr(false)?);
                        }
                    }
                    self.skip_newlines();
                    self.expect(&Token::RParen)?;
                    Ok(Expr::Call(name, args))
                } else if *self.peek() == Token::LBracket {
                    self.advance();
                    let mut keys = vec![self.expr(false)?];
                    while *self.peek() == Token::Comma {
                        self.advance();
                        keys.push(self.expr(false)?);
                    }
                    self.expect(&Token::RBracket)?;
                    Ok(Expr::Index(name, keys))
                } else if name == "length" {
                    // Bare `length` without parens means `length($0)` in POSIX awk
                    Ok(Expr::Call(name, vec![]))
                } else {
                    Ok(Expr::Var(name))
                }
            }
            other => bail!("unexpected token {other:?} in expression"),
        }
    }
}

// ---------------------------------------------------------------------------
// Evaluator / VM
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
enum Val {
    Num(f64),
    Str(String),
    StrNum(String, f64),
    Uninit,
}

impl Val {
    fn from_input(s: String) -> Self {
        if let Some(n) = parse_strict_awk_strnum(&s) {
            Val::StrNum(s, n)
        } else {
            Val::Str(s)
        }
    }

    fn as_num(&self) -> f64 {
        match self {
            Val::Num(n) | Val::StrNum(_, n) => *n,
            Val::Str(s) => parse_awk_number(s),
            Val::Uninit => 0.0,
        }
    }

    fn as_str_fmt(&self, fmt: &str) -> String {
        match self {
            Val::Str(s) | Val::StrNum(s, _) => s.clone(),
            Val::Uninit => String::new(),
            Val::Num(n) => format_awk_num_with_fmt(*n, fmt),
        }
    }

    fn is_truthy(&self) -> bool {
        match self {
            Val::Num(n) | Val::StrNum(_, n) => *n != 0.0,
            Val::Str(s) => !s.is_empty(),
            Val::Uninit => false,
        }
    }

    fn is_numeric_for_cmp(&self) -> bool {
        !matches!(self, Val::Str(_))
    }
}

fn parse_strict_awk_strnum(s: &str) -> Option<f64> {
    let t = s.trim();
    if t.is_empty() {
        return None;
    }
    let b = t.as_bytes();
    let mut i = 0;
    if i < b.len() && (b[i] == b'+' || b[i] == b'-') {
        i += 1;
    }
    let mut digits = 0usize;
    while i < b.len() && b[i].is_ascii_digit() {
        digits += 1;
        i += 1;
    }
    if i < b.len() && b[i] == b'.' {
        i += 1;
        while i < b.len() && b[i].is_ascii_digit() {
            digits += 1;
            i += 1;
        }
    }
    if digits == 0 {
        return None;
    }
    if i < b.len() && (b[i] == b'e' || b[i] == b'E') {
        i += 1;
        if i < b.len() && (b[i] == b'+' || b[i] == b'-') {
            i += 1;
        }
        let exp_start = i;
        while i < b.len() && b[i].is_ascii_digit() {
            i += 1;
        }
        if i == exp_start {
            return None;
        }
    }
    if i != b.len() {
        return None;
    }
    let n: f64 = t.parse().ok()?;
    if n.is_finite() {
        Some(n)
    } else {
        None
    }
}

fn parse_awk_number(s: &str) -> f64 {
    let t = s.trim_start();
    if let Some(n) = parse_strict_awk_strnum(t) {
        return n;
    }
    // Leading numeric prefix (e.g. "42px" -> 42.0, "1.5e2x" -> 150.0)
    let mut end = 0;
    let bytes = t.as_bytes();
    if end < bytes.len() && (bytes[end] == b'+' || bytes[end] == b'-') {
        end += 1;
    }
    let mut digits = 0usize;
    let mut seen_dot = false;
    while end < bytes.len() {
        if bytes[end].is_ascii_digit() {
            digits += 1;
            end += 1;
        } else if bytes[end] == b'.' && !seen_dot {
            seen_dot = true;
            end += 1;
        } else {
            break;
        }
    }
    if digits == 0 {
        return 0.0;
    }
    if end < bytes.len() && (bytes[end] == b'e' || bytes[end] == b'E') {
        let save = end;
        end += 1;
        if end < bytes.len() && (bytes[end] == b'+' || bytes[end] == b'-') {
            end += 1;
        }
        let exp_start = end;
        while end < bytes.len() && bytes[end].is_ascii_digit() {
            end += 1;
        }
        if end == exp_start {
            end = save;
        }
    }
    t[..end].parse::<f64>().unwrap_or(0.0)
}

fn format_awk_num_with_fmt(n: f64, fmt: &str) -> String {
    let n = if n == 0.0 { 0.0 } else { n };
    if n.is_finite() && n.fract() == 0.0 {
        return format!("{n:.0}");
    }
    awk_sprintf(fmt, &[Val::Num(n)], "%.6g").unwrap_or_else(|_| format!("{n}"))
}

struct RecordReader {
    reader: Box<dyn BufRead>,
    buf: String,
    eof: bool,
}

impl RecordReader {
    fn new(reader: Box<dyn BufRead>) -> Self {
        Self {
            reader,
            buf: String::new(),
            eof: false,
        }
    }

    fn fill_all(&mut self) -> io::Result<()> {
        if self.eof {
            return Ok(());
        }
        let mut raw = Vec::new();
        self.reader.read_to_end(&mut raw)?;
        self.eof = true;
        if !raw.is_empty() {
            self.buf.push_str(&String::from_utf8_lossy(&raw));
        }
        Ok(())
    }

    fn read_until_byte(&mut self, sep: u8) -> io::Result<Option<(String, bool)>> {
        let sep_ch = sep as char;
        if let Some(pos) = self.buf.find(sep_ch) {
            let rec = self.buf[..pos].to_string();
            self.buf.drain(..=pos);
            return Ok(Some((rec, true)));
        }
        if self.eof {
            if self.buf.is_empty() {
                return Ok(None);
            }
            return Ok(Some((std::mem::take(&mut self.buf), false)));
        }
        let mut raw = Vec::new();
        let n = self.reader.read_until(sep, &mut raw)?;
        if n == 0 {
            self.eof = true;
            if self.buf.is_empty() {
                return Ok(None);
            }
            return Ok(Some((std::mem::take(&mut self.buf), false)));
        }
        let found = raw.ends_with(&[sep]);
        if found {
            raw.pop();
        }
        let mut rec = std::mem::take(&mut self.buf);
        rec.push_str(&String::from_utf8_lossy(&raw));
        Ok(Some((rec, found)))
    }

    /// Reads the next record according to `rs`, returning `Some((record, rt))` or `None` on EOF.
    fn read_record(&mut self, rs: &str) -> Result<Option<(String, String)>> {
        if rs == "\n" {
            let Some((mut rec, found)) = self.read_until_byte(b'\n')? else {
                return Ok(None);
            };
            if rec.ends_with('\r') {
                rec.pop();
            }
            let rt = if found {
                "\n".to_string()
            } else {
                String::new()
            };
            return Ok(Some((rec, rt)));
        }

        if rs.is_empty() {
            // Paragraph mode: skip leading empty lines, collect until blank line or EOF.
            let mut rec_lines: Vec<String> = Vec::new();
            loop {
                let Some((mut line, _)) = self.read_until_byte(b'\n')? else {
                    if rec_lines.is_empty() {
                        return Ok(None);
                    }
                    return Ok(Some((rec_lines.join("\n"), String::new())));
                };
                if line.ends_with('\r') {
                    line.pop();
                }
                if line.is_empty() {
                    if rec_lines.is_empty() {
                        continue;
                    }
                    return Ok(Some((rec_lines.join("\n"), "\n\n".to_string())));
                }
                rec_lines.push(line);
            }
        }

        if rs.len() == 1 {
            let sep = rs.as_bytes()[0];
            let Some((rec, found)) = self.read_until_byte(sep)? else {
                return Ok(None);
            };
            let rt = if found { rs.to_string() } else { String::new() };
            return Ok(Some((rec, rt)));
        }

        // Multi-byte single char or multi-character regex RS (gawk extension)
        self.fill_all()?;
        if self.buf.is_empty() {
            return Ok(None);
        }
        if rs.chars().count() == 1 {
            if let Some(idx) = self.buf.find(rs) {
                let rec = self.buf[..idx].to_string();
                self.buf.drain(..idx + rs.len());
                return Ok(Some((rec, rs.to_string())));
            }
            let rec = std::mem::take(&mut self.buf);
            return Ok(Some((rec, String::new())));
        }

        let re = Regex::new(rs).map_err(|e| awk_fatal(format!("invalid RS regex '{rs}': {e}")))?;
        if let Some(m) = re.find(&self.buf) {
            let rec = self.buf[..m.start()].to_string();
            let rt = m.as_str().to_string();
            let advance = if m.end() > 0 {
                m.end()
            } else {
                self.buf.chars().next().map(|c| c.len_utf8()).unwrap_or(0)
            };
            self.buf.drain(..advance);
            Ok(Some((rec, rt)))
        } else {
            let rec = std::mem::take(&mut self.buf);
            Ok(Some((rec, String::new())))
        }
    }
}

fn spawn_shell_pipe(cmd: &str) -> io::Result<(Child, BufReader<ChildStdout>)> {
    let spawn_res = Command::new(posixbox_common::resolve_command("sh"))
        .arg("-c")
        .arg(cmd)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .spawn()
        .or_else(|_| {
            let comspec = std::env::var_os("COMSPEC").unwrap_or_else(|| "cmd.exe".into());
            Command::new(comspec)
                .arg("/C")
                .arg(cmd)
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .spawn()
        });
    let mut child = spawn_res?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| io::Error::other("failed to capture stdout"))?;
    Ok((child, BufReader::new(stdout)))
}

fn spawn_shell_out_pipe(cmd: &str) -> io::Result<(Child, ChildStdin)> {
    let spawn_res = Command::new(posixbox_common::resolve_command("sh"))
        .arg("-c")
        .arg(cmd)
        .stdin(Stdio::piped())
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit())
        .spawn()
        .or_else(|_| {
            let comspec = std::env::var_os("COMSPEC").unwrap_or_else(|| "cmd.exe".into());
            Command::new(comspec)
                .arg("/C")
                .arg(cmd)
                .stdin(Stdio::piped())
                .stdout(Stdio::inherit())
                .stderr(Stdio::inherit())
                .spawn()
        });
    let mut child = spawn_res?;
    let stdin = child
        .stdin
        .take()
        .ok_or_else(|| io::Error::other("failed to capture stdin"))?;
    Ok((child, stdin))
}

fn run_shell_command(cmd: &str) -> io::Result<i32> {
    let status = Command::new(posixbox_common::resolve_command("sh"))
        .arg("-c")
        .arg(cmd)
        .stdin(Stdio::inherit())
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit())
        .status()
        .or_else(|_| {
            let comspec = std::env::var_os("COMSPEC").unwrap_or_else(|| "cmd.exe".into());
            Command::new(comspec)
                .arg("/C")
                .arg(cmd)
                .stdin(Stdio::inherit())
                .stdout(Stdio::inherit())
                .stderr(Stdio::inherit())
                .status()
        })?;
    Ok(status.code().unwrap_or(1))
}

enum Flow {
    Normal,
    Break,
    Continue,
    Next,
    Return(Val),
    Exit(i32),
}

enum ArgBind {
    Scalar(Val),
    Array(usize),
    UntypedVar(String),
    Local,
}

struct Vm<'a> {
    out: &'a mut dyn Write,
    err: &'a mut dyn Write,
    opened_stdout: bool,
    opened_stderr: bool,
    vars: BTreeMap<String, Val>,
    arr_bindings: BTreeMap<String, usize>,
    array_store: Vec<BTreeMap<String, Val>>,
    functions: BTreeMap<String, FuncDef>,
    call_depth: usize,
    exiting: Option<i32>,
    files: BTreeMap<String, File>,
    out_pipes: BTreeMap<String, (Child, Option<ChildStdin>)>,
    in_files: BTreeMap<String, RecordReader>,
    in_pipes: BTreeMap<String, (Child, RecordReader)>,
    input_paths: Vec<String>,
    input_idx: usize,
    current_input: Option<RecordReader>,
    nr: usize,
    fnr: usize,
    line: String,
    fields: Vec<Val>,
    rng_state: u64,
}

impl<'a> Vm<'a> {
    fn new(out: &'a mut dyn Write, err: &'a mut dyn Write) -> Self {
        let mut vars = BTreeMap::new();
        vars.insert("FS".to_string(), Val::Str(" ".to_string()));
        vars.insert("RS".to_string(), Val::Str("\n".to_string()));
        vars.insert("RT".to_string(), Val::Str(String::new()));
        vars.insert("OFS".to_string(), Val::Str(" ".to_string()));
        vars.insert("ORS".to_string(), Val::Str("\n".to_string()));
        vars.insert("OFMT".to_string(), Val::Str("%.6g".to_string()));
        vars.insert("CONVFMT".to_string(), Val::Str("%.6g".to_string()));
        vars.insert("SUBSEP".to_string(), Val::Str("\x1c".to_string()));
        vars.insert("NR".to_string(), Val::Num(0.0));
        vars.insert("FNR".to_string(), Val::Num(0.0));
        vars.insert("NF".to_string(), Val::Num(0.0));

        let mut env_map = BTreeMap::new();
        for (k, v) in std::env::vars() {
            env_map.insert(k, Val::from_input(v));
        }
        let mut arr_bindings = BTreeMap::new();
        arr_bindings.insert("ENVIRON".to_string(), 0);
        let array_store = vec![env_map];

        Self {
            out,
            err,
            opened_stdout: false,
            opened_stderr: false,
            vars,
            arr_bindings,
            array_store,
            functions: BTreeMap::new(),
            call_depth: 0,
            exiting: None,
            files: BTreeMap::new(),
            out_pipes: BTreeMap::new(),
            in_files: BTreeMap::new(),
            in_pipes: BTreeMap::new(),
            input_paths: Vec::new(),
            input_idx: 0,
            current_input: None,
            nr: 0,
            fnr: 0,
            line: String::new(),
            fields: Vec::new(),
            rng_state: 0x9e37_79b9_7f4a_7c15,
        }
    }

    fn convfmt(&self) -> String {
        self.vars
            .get("CONVFMT")
            .map(|v| v.as_str_fmt("%.6g"))
            .unwrap_or_else(|| "%.6g".to_string())
    }

    fn ofmt(&self) -> String {
        self.vars
            .get("OFMT")
            .map(|v| v.as_str_fmt("%.6g"))
            .unwrap_or_else(|| "%.6g".to_string())
    }

    fn rs(&self) -> String {
        let convfmt = self.convfmt();
        self.vars
            .get("RS")
            .map(|v| v.as_str_fmt(&convfmt))
            .unwrap_or_else(|| "\n".to_string())
    }

    fn get_or_create_array(&mut self, name: &str) -> usize {
        if let Some(&id) = self.arr_bindings.get(name) {
            id
        } else {
            let id = self.array_store.len();
            self.array_store.push(BTreeMap::new());
            self.arr_bindings.insert(name.to_string(), id);
            id
        }
    }

    fn flush_all(&mut self) -> Result<()> {
        self.out.flush()?;
        self.err.flush()?;
        for (_, mut f) in std::mem::take(&mut self.files) {
            let _ = f.flush();
        }
        self.in_files.clear();
        for (_, (mut child, stdin)) in std::mem::take(&mut self.out_pipes) {
            drop(stdin);
            let _ = child.wait();
        }
        for (_, (mut child, reader)) in std::mem::take(&mut self.in_pipes) {
            drop(reader);
            let _ = child.wait();
        }
        Ok(())
    }

    fn read_main_record(&mut self) -> Result<Option<String>> {
        let rs = self.rs();
        loop {
            if self.current_input.is_none() {
                if self.input_idx >= self.input_paths.len() {
                    return Ok(None);
                }
                let path = self.input_paths[self.input_idx].clone();
                self.input_idx += 1;
                self.vars
                    .insert("FILENAME".to_string(), Val::Str(path.clone()));
                self.fnr = 0;
                let reader = open_input(&path).map_err(|e| {
                    awk_fatal(format!(
                        "cannot open file '{path}' for reading: {}",
                        posixbox_common::posix_error_reason(&e)
                    ))
                })?;
                self.current_input = Some(RecordReader::new(reader));
            }
            let next = self
                .current_input
                .as_mut()
                .expect("current_input is Some")
                .read_record(&rs)?;
            match next {
                None => {
                    self.current_input = None;
                    continue;
                }
                Some((rec, rt)) => {
                    self.nr += 1;
                    self.fnr += 1;
                    self.vars.insert("RT".to_string(), Val::Str(rt));
                    return Ok(Some(rec));
                }
            }
        }
    }

    fn execute(&mut self, prog: &Program, inputs: &[String], has_files: bool) -> Result<i32> {
        self.functions = prog.functions.clone();
        self.input_paths = inputs.to_vec();
        self.input_idx = 0;
        self.current_input = None;
        self.nr = 0;
        self.fnr = 0;
        self.exiting = None;

        let mut exit_code: Option<i32> = None;

        for block in &prog.begin {
            if let Flow::Exit(code) = self.exec_block(block)? {
                exit_code = Some(code);
                break;
            }
        }

        if exit_code.is_none() && (!prog.rules.is_empty() || !prog.end.is_empty()) {
            // Only read input if there are main rules or explicit files
            if !prog.rules.is_empty() || has_files {
                let mut in_range = vec![false; prog.rules.len()];
                'records: while let Some(rec) = self.read_main_record()? {
                    self.set_record(rec, self.nr, self.fnr);

                    for (r_idx, rule) in prog.rules.iter().enumerate() {
                        let matched = match &rule.pattern {
                            Pattern::Always => true,
                            Pattern::Expr(e) => self.eval_expr(e)?.is_truthy(),
                            Pattern::Range(p1, p2) => {
                                if !in_range[r_idx] {
                                    if self.eval_expr(p1)?.is_truthy() {
                                        if !self.eval_expr(p2)?.is_truthy() {
                                            in_range[r_idx] = true;
                                        }
                                        true
                                    } else {
                                        false
                                    }
                                } else {
                                    if self.eval_expr(p2)?.is_truthy() {
                                        in_range[r_idx] = false;
                                    }
                                    true
                                }
                            }
                        };
                        if let Some(code) = self.exiting {
                            exit_code = Some(code);
                            break 'records;
                        }
                        if matched {
                            match self.exec_block(&rule.action)? {
                                Flow::Normal => {}
                                Flow::Next => break,
                                Flow::Exit(code) => {
                                    exit_code = Some(code);
                                    break 'records;
                                }
                                Flow::Break | Flow::Continue | Flow::Return(_) => {}
                            }
                        }
                    }
                }
            }
        }

        self.exiting = None;
        for block in &prog.end {
            if let Flow::Exit(code) = self.exec_block(block)? {
                exit_code = Some(code);
                break;
            }
        }

        self.flush_all()?;
        Ok(exit_code.unwrap_or(0))
    }

    fn set_record(&mut self, rec: String, nr: usize, fnr: usize) {
        self.set_record_keep_nr(rec);
        self.vars.insert("NR".to_string(), Val::Num(nr as f64));
        self.vars.insert("FNR".to_string(), Val::Num(fnr as f64));
    }

    fn set_record_keep_nr(&mut self, rec: String) {
        let convfmt = self.convfmt();
        let fs = self
            .vars
            .get("FS")
            .map(|v| v.as_str_fmt(&convfmt))
            .unwrap_or_else(|| " ".to_string());
        let rs_empty = self.rs().is_empty();
        self.fields = split_by_fs(&rec, &fs, rs_empty)
            .into_iter()
            .map(Val::from_input)
            .collect();
        self.line = rec;
        self.vars
            .insert("NF".to_string(), Val::Num(self.fields.len() as f64));
    }

    fn get_field(&self, idx: usize) -> Val {
        if idx == 0 {
            Val::from_input(self.line.clone())
        } else {
            self.fields.get(idx - 1).cloned().unwrap_or(Val::Uninit)
        }
    }

    fn set_field(&mut self, idx: usize, val: Val) {
        let convfmt = self.convfmt();
        if idx == 0 {
            let nr = self.vars.get("NR").map(Val::as_num).unwrap_or(0.0) as usize;
            let fnr = self.vars.get("FNR").map(Val::as_num).unwrap_or(0.0) as usize;
            self.set_record(val.as_str_fmt(&convfmt), nr, fnr);
        } else {
            if idx > self.fields.len() {
                self.fields.resize(idx, Val::Uninit);
            }
            self.fields[idx - 1] = val;
            let ofs = self
                .vars
                .get("OFS")
                .map(|v| v.as_str_fmt(&convfmt))
                .unwrap_or_else(|| " ".to_string());
            let parts: Vec<String> = self.fields.iter().map(|v| v.as_str_fmt(&convfmt)).collect();
            self.line = parts.join(&ofs);
            self.vars
                .insert("NF".to_string(), Val::Num(self.fields.len() as f64));
        }
    }

    fn make_key(&mut self, keys: &[Expr]) -> Result<String> {
        let convfmt = self.convfmt();
        let subsep = self
            .vars
            .get("SUBSEP")
            .map(|v| v.as_str_fmt(&convfmt))
            .unwrap_or_else(|| "\x1c".to_string());
        let mut parts = Vec::with_capacity(keys.len());
        for k in keys {
            parts.push(self.eval_expr(k)?.as_str_fmt(&convfmt));
        }
        Ok(parts.join(&subsep))
    }

    fn write_to_target(&mut self, redir: &Option<Redir>, content: &str) -> Result<()> {
        let convfmt = self.convfmt();
        match redir {
            None => {
                self.out.write_all(content.as_bytes())?;
            }
            Some(Redir::Trunc(expr)) => {
                let path = self.eval_expr(expr)?.as_str_fmt(&convfmt);
                if is_stdout_path(&path) {
                    self.opened_stdout = true;
                    self.out.write_all(content.as_bytes())?;
                } else if is_stderr_path(&path) {
                    self.opened_stderr = true;
                    self.err.write_all(content.as_bytes())?;
                    self.err.flush()?;
                } else {
                    let norm = normalize_path(&path).into_owned();
                    let file = match self.files.entry(norm.clone()) {
                        std::collections::btree_map::Entry::Occupied(e) => e.into_mut(),
                        std::collections::btree_map::Entry::Vacant(v) => {
                            let f = File::create(&norm).map_err(|e| {
                                awk_fatal(format!(
                                    "cannot open '{path}' for writing: {}",
                                    posixbox_common::posix_io_message(&e)
                                ))
                            })?;
                            v.insert(f)
                        }
                    };
                    file.write_all(content.as_bytes())?;
                }
            }
            Some(Redir::Append(expr)) => {
                let path = self.eval_expr(expr)?.as_str_fmt(&convfmt);
                if is_stdout_path(&path) {
                    self.opened_stdout = true;
                    self.out.write_all(content.as_bytes())?;
                } else if is_stderr_path(&path) {
                    self.opened_stderr = true;
                    self.err.write_all(content.as_bytes())?;
                    self.err.flush()?;
                } else {
                    let norm = normalize_path(&path).into_owned();
                    let file = match self.files.entry(norm.clone()) {
                        std::collections::btree_map::Entry::Occupied(e) => e.into_mut(),
                        std::collections::btree_map::Entry::Vacant(v) => {
                            let f = OpenOptions::new()
                                .create(true)
                                .append(true)
                                .open(&norm)
                                .map_err(|e| {
                                    awk_fatal(format!(
                                        "cannot open '{path}' for appending: {}",
                                        posixbox_common::posix_io_message(&e)
                                    ))
                                })?;
                            v.insert(f)
                        }
                    };
                    file.write_all(content.as_bytes())?;
                }
            }
            Some(Redir::Pipe(expr)) => {
                let cmd_str = self.eval_expr(expr)?.as_str_fmt(&convfmt);
                self.out.flush()?;
                if !self.out_pipes.contains_key(&cmd_str) {
                    let (child, stdin) = spawn_shell_out_pipe(&cmd_str)
                        .map_err(|e| awk_fatal(format!("cannot spawn pipe '{cmd_str}': {e}")))?;
                    self.out_pipes.insert(cmd_str.clone(), (child, Some(stdin)));
                }
                if let Some((_, Some(ref mut stdin))) = self.out_pipes.get_mut(&cmd_str) {
                    if let Err(e) = stdin.write_all(content.as_bytes()) {
                        if e.kind() != io::ErrorKind::BrokenPipe {
                            return Err(e.into());
                        }
                    }
                }
            }
        }
        Ok(())
    }

    fn exec_block(&mut self, stmts: &[Stmt]) -> Result<Flow> {
        for s in stmts {
            let flow = self.exec_stmt(s)?;
            if !matches!(flow, Flow::Normal) {
                return Ok(flow);
            }
            if let Some(code) = self.exiting {
                return Ok(Flow::Exit(code));
            }
        }
        Ok(Flow::Normal)
    }

    fn exec_stmt(&mut self, stmt: &Stmt) -> Result<Flow> {
        match stmt {
            Stmt::Block(b) => self.exec_block(b),
            Stmt::Expr(e) => {
                let _ = self.eval_expr(e)?;
                if let Some(code) = self.exiting {
                    return Ok(Flow::Exit(code));
                }
                Ok(Flow::Normal)
            }
            Stmt::Print(args, redir) => {
                let convfmt = self.convfmt();
                let ofmt = self.ofmt();
                let ofs = self
                    .vars
                    .get("OFS")
                    .map(|v| v.as_str_fmt(&convfmt))
                    .unwrap_or_else(|| " ".to_string());
                let ors = self
                    .vars
                    .get("ORS")
                    .map(|v| v.as_str_fmt(&convfmt))
                    .unwrap_or_else(|| "\n".to_string());
                let mut text = if args.is_empty() {
                    self.line.clone()
                } else {
                    let mut parts = Vec::with_capacity(args.len());
                    for a in args {
                        parts.push(self.eval_expr(a)?.as_str_fmt(&ofmt));
                    }
                    parts.join(&ofs)
                };
                text.push_str(&ors);
                self.write_to_target(redir, &text)?;
                Ok(Flow::Normal)
            }
            Stmt::Printf(args, redir) => {
                if args.is_empty() {
                    return Err(awk_fatal("printf: no arguments"));
                }
                let convfmt = self.convfmt();
                let fmt = self.eval_expr(&args[0])?.as_str_fmt(&convfmt);
                let mut vals = Vec::with_capacity(args.len().saturating_sub(1));
                for a in &args[1..] {
                    vals.push(self.eval_expr(a)?);
                }
                let formatted = awk_sprintf(&fmt, &vals, &convfmt)?;
                self.write_to_target(redir, &formatted)?;
                Ok(Flow::Normal)
            }
            Stmt::If(cond, then_b, else_b) => {
                if self.eval_expr(cond)?.is_truthy() {
                    self.exec_stmt(then_b)
                } else if let Some(eb) = else_b {
                    self.exec_stmt(eb)
                } else {
                    Ok(Flow::Normal)
                }
            }
            Stmt::While(cond, body) => {
                while self.eval_expr(cond)?.is_truthy() {
                    match self.exec_stmt(body)? {
                        Flow::Normal | Flow::Continue => {}
                        Flow::Break => break,
                        other => return Ok(other),
                    }
                }
                Ok(Flow::Normal)
            }
            Stmt::DoWhile(body, cond) => {
                loop {
                    match self.exec_stmt(body)? {
                        Flow::Normal | Flow::Continue => {}
                        Flow::Break => break,
                        other => return Ok(other),
                    }
                    if !self.eval_expr(cond)?.is_truthy() {
                        break;
                    }
                }
                Ok(Flow::Normal)
            }
            Stmt::For(init, cond, step, body) => {
                if let Some(i) = init {
                    let _ = self.exec_stmt(i)?;
                }
                loop {
                    if let Some(c) = cond {
                        if !self.eval_expr(c)?.is_truthy() {
                            break;
                        }
                    }
                    match self.exec_stmt(body)? {
                        Flow::Normal | Flow::Continue => {}
                        Flow::Break => break,
                        other => return Ok(other),
                    }
                    if let Some(s) = step {
                        let _ = self.exec_stmt(s)?;
                    }
                }
                Ok(Flow::Normal)
            }
            Stmt::ForIn(var, arr_name, body) => {
                let keys: Vec<String> = self
                    .arr_bindings
                    .get(arr_name)
                    .map(|&id| self.array_store[id].keys().cloned().collect())
                    .unwrap_or_default();
                for k in keys {
                    self.vars.insert(var.clone(), Val::Str(k));
                    match self.exec_stmt(body)? {
                        Flow::Normal | Flow::Continue => {}
                        Flow::Break => break,
                        other => return Ok(other),
                    }
                }
                Ok(Flow::Normal)
            }
            Stmt::Break => Ok(Flow::Break),
            Stmt::Continue => Ok(Flow::Continue),
            Stmt::Next => Ok(Flow::Next),
            Stmt::Exit(expr) => {
                let code = match expr {
                    Some(e) => self.eval_expr(e)?.as_num() as i32,
                    None => 0,
                };
                self.exiting = Some(code);
                Ok(Flow::Exit(code))
            }
            Stmt::Return(expr) => {
                let val = match expr {
                    Some(e) => self.eval_expr(e)?,
                    None => Val::Uninit,
                };
                Ok(Flow::Return(val))
            }
            Stmt::Delete(arr, keys) => {
                match keys {
                    None => {
                        if let Some(&id) = self.arr_bindings.get(arr) {
                            self.array_store[id].clear();
                        }
                    }
                    Some(ks) => {
                        let key = self.make_key(ks)?;
                        if let Some(&id) = self.arr_bindings.get(arr) {
                            self.array_store[id].remove(&key);
                        }
                    }
                }
                Ok(Flow::Normal)
            }
        }
    }

    fn assign_lvalue(&mut self, target: &Expr, new_val: Val) -> Result<Val> {
        match target {
            Expr::Var(name) => {
                if name == "NF" {
                    let raw = new_val.as_num();
                    if raw < 0.0 {
                        return Err(awk_fatal("NF set to negative value"));
                    }
                    let new_nf = raw as usize;
                    let convfmt = self.convfmt();
                    if new_nf < self.fields.len() {
                        self.fields.truncate(new_nf);
                    } else if new_nf > self.fields.len() {
                        self.fields.resize(new_nf, Val::Uninit);
                    }
                    let ofs = self
                        .vars
                        .get("OFS")
                        .map(|v| v.as_str_fmt(&convfmt))
                        .unwrap_or_else(|| " ".to_string());
                    let parts: Vec<String> =
                        self.fields.iter().map(|v| v.as_str_fmt(&convfmt)).collect();
                    self.line = parts.join(&ofs);
                    let nf_val = Val::Num(new_nf as f64);
                    self.vars.insert("NF".to_string(), nf_val.clone());
                    return Ok(nf_val);
                }
                self.vars.insert(name.clone(), new_val.clone());
                Ok(new_val)
            }
            Expr::Field(idx_expr) => {
                let idx = self.eval_expr(idx_expr)?.as_num().max(0.0) as usize;
                self.set_field(idx, new_val.clone());
                Ok(new_val)
            }
            Expr::Index(arr, keys) => {
                let key = self.make_key(keys)?;
                let id = self.get_or_create_array(arr);
                self.array_store[id].insert(key, new_val.clone());
                Ok(new_val)
            }
            _ => Err(awk_fatal("invalid assignment target")),
        }
    }

    fn eval_getline(
        &mut self,
        cmd: Option<&Expr>,
        target: Option<&Expr>,
        file: Option<&Expr>,
    ) -> Result<Val> {
        let convfmt = self.convfmt();
        let rs = self.rs();
        if let Some(cmd_expr) = cmd {
            let cmd_str = self.eval_expr(cmd_expr)?.as_str_fmt(&convfmt);
            if !self.in_pipes.contains_key(&cmd_str) {
                match spawn_shell_pipe(&cmd_str) {
                    Ok((child, reader)) => {
                        self.in_pipes.insert(
                            cmd_str.clone(),
                            (child, RecordReader::new(Box::new(reader))),
                        );
                    }
                    Err(_) => return Ok(Val::Num(-1.0)),
                }
            }
            let read_res = self
                .in_pipes
                .get_mut(&cmd_str)
                .expect("pipe exists")
                .1
                .read_record(&rs);
            match read_res {
                Ok(None) => Ok(Val::Num(0.0)),
                Ok(Some((rec, rt))) => {
                    self.vars.insert("RT".to_string(), Val::Str(rt));
                    if let Some(t) = target {
                        self.assign_lvalue(t, Val::from_input(rec))?;
                    } else {
                        self.set_record_keep_nr(rec);
                    }
                    Ok(Val::Num(1.0))
                }
                Err(_) => Ok(Val::Num(-1.0)),
            }
        } else if let Some(file_expr) = file {
            let path = self.eval_expr(file_expr)?.as_str_fmt(&convfmt);
            let key = if is_stdin_path(&path) {
                "/dev/stdin".to_string()
            } else {
                normalize_path(&path).into_owned()
            };
            if !self.in_files.contains_key(&key) {
                match open_input(&path) {
                    Ok(r) => {
                        self.in_files.insert(key.clone(), RecordReader::new(r));
                    }
                    Err(_) => return Ok(Val::Num(-1.0)),
                }
            }
            let read_res = self
                .in_files
                .get_mut(&key)
                .expect("in_file exists")
                .read_record(&rs);
            match read_res {
                Ok(None) => Ok(Val::Num(0.0)),
                Ok(Some((rec, rt))) => {
                    self.vars.insert("RT".to_string(), Val::Str(rt));
                    if let Some(t) = target {
                        self.assign_lvalue(t, Val::from_input(rec))?;
                    } else {
                        self.set_record_keep_nr(rec);
                    }
                    Ok(Val::Num(1.0))
                }
                Err(_) => Ok(Val::Num(-1.0)),
            }
        } else {
            match self.read_main_record() {
                Ok(Some(rec)) => {
                    if let Some(t) = target {
                        self.vars.insert("NR".to_string(), Val::Num(self.nr as f64));
                        self.vars
                            .insert("FNR".to_string(), Val::Num(self.fnr as f64));
                        self.assign_lvalue(t, Val::from_input(rec))?;
                    } else {
                        self.set_record(rec, self.nr, self.fnr);
                    }
                    Ok(Val::Num(1.0))
                }
                Ok(None) => Ok(Val::Num(0.0)),
                Err(_) => Ok(Val::Num(-1.0)),
            }
        }
    }

    fn eval_expr(&mut self, expr: &Expr) -> Result<Val> {
        match expr {
            Expr::Num(n) => Ok(Val::Num(*n)),
            Expr::Str(s) => Ok(Val::Str(s.clone())),
            Expr::Regex(pat) => {
                let re = Regex::new(pat)
                    .map_err(|e| awk_fatal(format!("invalid regex '{pat}': {e}")))?;
                Ok(Val::Num(if re.is_match(&self.line) { 1.0 } else { 0.0 }))
            }
            Expr::Var(name) => Ok(self.vars.get(name).cloned().unwrap_or(Val::Uninit)),
            Expr::Field(idx_expr) => {
                let idx = self.eval_expr(idx_expr)?.as_num().max(0.0) as usize;
                Ok(self.get_field(idx))
            }
            Expr::Index(arr, keys) => {
                let key = self.make_key(keys)?;
                let id = self.get_or_create_array(arr);
                let val = self.array_store[id]
                    .entry(key)
                    .or_insert(Val::Uninit)
                    .clone();
                Ok(val)
            }
            Expr::In(keys, arr) => {
                let key = self.make_key(keys)?;
                let found = self
                    .arr_bindings
                    .get(arr)
                    .is_some_and(|&id| self.array_store[id].contains_key(&key));
                Ok(Val::Num(if found { 1.0 } else { 0.0 }))
            }
            Expr::UnaryPlus(inner) => Ok(Val::Num(self.eval_expr(inner)?.as_num())),
            Expr::UnaryMinus(inner) => Ok(Val::Num(-self.eval_expr(inner)?.as_num())),
            Expr::Not(inner) => Ok(Val::Num(if self.eval_expr(inner)?.is_truthy() {
                0.0
            } else {
                1.0
            })),
            Expr::PreInc(target, delta) => {
                let cur = self.eval_expr(target)?.as_num();
                self.assign_lvalue(target, Val::Num(cur + delta))
            }
            Expr::PostInc(target, delta) => {
                let cur = self.eval_expr(target)?.as_num();
                self.assign_lvalue(target, Val::Num(cur + delta))?;
                Ok(Val::Num(cur))
            }
            Expr::Assign(target, op, rhs) => {
                let r = self.eval_expr(rhs)?;
                let final_val = match op {
                    AssignOp::Set => r,
                    AssignOp::Add => Val::Num(self.eval_expr(target)?.as_num() + r.as_num()),
                    AssignOp::Sub => Val::Num(self.eval_expr(target)?.as_num() - r.as_num()),
                    AssignOp::Mul => Val::Num(self.eval_expr(target)?.as_num() * r.as_num()),
                    AssignOp::Div => {
                        let d = r.as_num();
                        if d == 0.0 {
                            return Err(awk_fatal("division by zero attempted"));
                        }
                        Val::Num(self.eval_expr(target)?.as_num() / d)
                    }
                    AssignOp::Mod => {
                        let d = r.as_num();
                        if d == 0.0 {
                            return Err(awk_fatal("division by zero attempted in '%'"));
                        }
                        Val::Num(self.eval_expr(target)?.as_num() % d)
                    }
                    AssignOp::Pow => Val::Num(self.eval_expr(target)?.as_num().powf(r.as_num())),
                };
                self.assign_lvalue(target, final_val)
            }
            Expr::Ternary(cond, t, f) => {
                if self.eval_expr(cond)?.is_truthy() {
                    self.eval_expr(t)
                } else {
                    self.eval_expr(f)
                }
            }
            Expr::Binary(op, l, r) => self.eval_binary(op, l, r),
            Expr::Call(name, args) => self.eval_call(name, args),
            Expr::Getline { cmd, target, file } => {
                self.eval_getline(cmd.as_deref(), target.as_deref(), file.as_deref())
            }
        }
    }

    fn eval_binary(&mut self, op: &BinOp, l: &Expr, r: &Expr) -> Result<Val> {
        let convfmt = self.convfmt();
        match op {
            BinOp::And => {
                let lv = self.eval_expr(l)?;
                if !lv.is_truthy() {
                    return Ok(Val::Num(0.0));
                }
                let rv = self.eval_expr(r)?;
                return Ok(Val::Num(if rv.is_truthy() { 1.0 } else { 0.0 }));
            }
            BinOp::Or => {
                let lv = self.eval_expr(l)?;
                if lv.is_truthy() {
                    return Ok(Val::Num(1.0));
                }
                let rv = self.eval_expr(r)?;
                return Ok(Val::Num(if rv.is_truthy() { 1.0 } else { 0.0 }));
            }
            BinOp::Match | BinOp::NotMatch => {
                let text = self.eval_expr(l)?.as_str_fmt(&convfmt);
                let pat = match r {
                    Expr::Regex(s) => s.clone(),
                    other => self.eval_expr(other)?.as_str_fmt(&convfmt),
                };
                let re = Regex::new(&pat)
                    .map_err(|e| awk_fatal(format!("invalid regex '{pat}': {e}")))?;
                let matched = re.is_match(&text);
                let result = if matches!(op, BinOp::Match) {
                    matched
                } else {
                    !matched
                };
                return Ok(Val::Num(if result { 1.0 } else { 0.0 }));
            }
            _ => {}
        }

        let lv = self.eval_expr(l)?;
        let rv = self.eval_expr(r)?;

        match op {
            BinOp::Add => Ok(Val::Num(lv.as_num() + rv.as_num())),
            BinOp::Sub => Ok(Val::Num(lv.as_num() - rv.as_num())),
            BinOp::Mul => Ok(Val::Num(lv.as_num() * rv.as_num())),
            BinOp::Div => {
                let d = rv.as_num();
                if d == 0.0 {
                    return Err(awk_fatal("division by zero attempted"));
                }
                Ok(Val::Num(lv.as_num() / d))
            }
            BinOp::Mod => {
                let d = rv.as_num();
                if d == 0.0 {
                    return Err(awk_fatal("division by zero attempted in '%'"));
                }
                Ok(Val::Num(lv.as_num() % d))
            }
            BinOp::Pow => Ok(Val::Num(lv.as_num().powf(rv.as_num()))),
            BinOp::Concat => Ok(Val::Str(format!(
                "{}{}",
                lv.as_str_fmt(&convfmt),
                rv.as_str_fmt(&convfmt)
            ))),
            BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge => {
                let cmp = if lv.is_numeric_for_cmp() && rv.is_numeric_for_cmp() {
                    lv.as_num()
                        .partial_cmp(&rv.as_num())
                        .unwrap_or(Ordering::Equal)
                } else {
                    lv.as_str_fmt(&convfmt).cmp(&rv.as_str_fmt(&convfmt))
                };
                let ok = match op {
                    BinOp::Eq => cmp.is_eq(),
                    BinOp::Ne => cmp.is_ne(),
                    BinOp::Lt => cmp.is_lt(),
                    BinOp::Le => cmp.is_le(),
                    BinOp::Gt => cmp.is_gt(),
                    BinOp::Ge => cmp.is_ge(),
                    _ => unreachable!(),
                };
                Ok(Val::Num(if ok { 1.0 } else { 0.0 }))
            }
            BinOp::And | BinOp::Or | BinOp::Match | BinOp::NotMatch => unreachable!(),
        }
    }

    fn call_user_func(&mut self, name: &str, args: &[Expr]) -> Result<Val> {
        if self.call_depth >= 500 {
            return Err(awk_fatal(format!(
                "recursion depth limit exceeded in '{name}'"
            )));
        }
        let func = self
            .functions
            .get(name)
            .cloned()
            .ok_or_else(|| awk_fatal(format!("function '{name}' not defined")))?;

        let mut evaluated: Vec<ArgBind> = Vec::with_capacity(func.params.len());
        for idx in 0..func.params.len() {
            if let Some(arg_expr) = args.get(idx) {
                if let Expr::Var(arg_name) = arg_expr {
                    if let Some(&id) = self.arr_bindings.get(arg_name) {
                        evaluated.push(ArgBind::Array(id));
                    } else if let Some(val) = self.vars.get(arg_name) {
                        evaluated.push(ArgBind::Scalar(val.clone()));
                    } else {
                        evaluated.push(ArgBind::UntypedVar(arg_name.clone()));
                    }
                } else {
                    let val = self.eval_expr(arg_expr)?;
                    evaluated.push(ArgBind::Scalar(val));
                }
            } else {
                evaluated.push(ArgBind::Local);
            }
        }
        // Evaluate any excess arguments for side effects
        for extra in args.iter().skip(func.params.len()) {
            let _ = self.eval_expr(extra)?;
        }

        let mut saved: Vec<(String, Option<Val>, Option<usize>)> =
            Vec::with_capacity(func.params.len());
        for (param, bind) in func.params.iter().zip(&evaluated) {
            let old_v = self.vars.remove(param);
            let old_a = self.arr_bindings.remove(param);
            saved.push((param.clone(), old_v, old_a));
            match bind {
                ArgBind::Scalar(v) => {
                    self.vars.insert(param.clone(), v.clone());
                }
                ArgBind::Array(id) => {
                    self.arr_bindings.insert(param.clone(), *id);
                }
                ArgBind::UntypedVar(_) | ArgBind::Local => {}
            }
        }

        self.call_depth += 1;
        let body_res = self.exec_block(&func.body);
        self.call_depth -= 1;

        let mut propagate_arrays: Vec<(String, usize)> = Vec::new();
        for (param, bind) in func.params.iter().zip(&evaluated) {
            if let ArgBind::UntypedVar(caller_name) = bind {
                if let Some(&id) = self.arr_bindings.get(param) {
                    propagate_arrays.push((caller_name.clone(), id));
                }
            }
        }

        for (param, old_v, old_a) in saved.into_iter().rev() {
            match old_v {
                Some(v) => {
                    self.vars.insert(param.clone(), v);
                }
                None => {
                    self.vars.remove(&param);
                }
            }
            match old_a {
                Some(id) => {
                    self.arr_bindings.insert(param, id);
                }
                None => {
                    self.arr_bindings.remove(&param);
                }
            }
        }

        for (caller_name, id) in propagate_arrays {
            self.arr_bindings.entry(caller_name).or_insert(id);
        }

        match body_res? {
            Flow::Return(v) => Ok(v),
            Flow::Exit(code) => {
                self.exiting = Some(code);
                Ok(Val::Uninit)
            }
            Flow::Normal | Flow::Break | Flow::Continue | Flow::Next => Ok(Val::Uninit),
        }
    }

    fn eval_call(&mut self, name: &str, args: &[Expr]) -> Result<Val> {
        let convfmt = self.convfmt();
        match name {
            "length" => {
                if args.is_empty() {
                    Ok(Val::Num(self.line.chars().count() as f64))
                } else if let Expr::Var(v) = &args[0] {
                    if let Some(&id) = self.arr_bindings.get(v) {
                        return Ok(Val::Num(self.array_store[id].len() as f64));
                    }
                    let s = self.eval_expr(&args[0])?.as_str_fmt(&convfmt);
                    Ok(Val::Num(s.chars().count() as f64))
                } else {
                    let s = self.eval_expr(&args[0])?.as_str_fmt(&convfmt);
                    Ok(Val::Num(s.chars().count() as f64))
                }
            }
            "substr" => {
                if args.len() < 2 {
                    return Err(awk_fatal("substr requires at least 2 arguments"));
                }
                let s: Vec<char> = self
                    .eval_expr(&args[0])?
                    .as_str_fmt(&convfmt)
                    .chars()
                    .collect();
                let start = (self.eval_expr(&args[1])?.as_num() as isize).max(1) as usize - 1;
                if start >= s.len() {
                    return Ok(Val::Str(String::new()));
                }
                let end = if let Some(len_e) = args.get(2) {
                    let len = (self.eval_expr(len_e)?.as_num() as isize).max(0) as usize;
                    (start + len).min(s.len())
                } else {
                    s.len()
                };
                Ok(Val::Str(s[start..end].iter().collect()))
            }
            "index" => {
                if args.len() < 2 {
                    return Err(awk_fatal("index requires 2 arguments"));
                }
                let hay = self.eval_expr(&args[0])?.as_str_fmt(&convfmt);
                let needle = self.eval_expr(&args[1])?.as_str_fmt(&convfmt);
                let pos = hay
                    .find(&needle)
                    .map(|byte_i| hay[..byte_i].chars().count() + 1)
                    .unwrap_or(0);
                Ok(Val::Num(pos as f64))
            }
            "tolower" => {
                let s = args
                    .first()
                    .map(|a| self.eval_expr(a))
                    .transpose()?
                    .map(|v| v.as_str_fmt(&convfmt))
                    .unwrap_or_default();
                Ok(Val::Str(s.to_lowercase()))
            }
            "toupper" => {
                let s = args
                    .first()
                    .map(|a| self.eval_expr(a))
                    .transpose()?
                    .map(|v| v.as_str_fmt(&convfmt))
                    .unwrap_or_default();
                Ok(Val::Str(s.to_uppercase()))
            }
            "split" => {
                if args.len() < 2 {
                    return Err(awk_fatal("split requires at least 2 arguments"));
                }
                let s = self.eval_expr(&args[0])?.as_str_fmt(&convfmt);
                let arr_name = match &args[1] {
                    Expr::Var(n) => n.clone(),
                    _ => return Err(awk_fatal("2nd argument to split must be an array")),
                };
                let sep = if let Some(se) = args.get(2) {
                    match se {
                        Expr::Regex(r) => r.clone(),
                        other => self.eval_expr(other)?.as_str_fmt(&convfmt),
                    }
                } else {
                    self.vars
                        .get("FS")
                        .map(|v| v.as_str_fmt(&convfmt))
                        .unwrap_or_else(|| " ".to_string())
                };
                let parts = split_by_fs(&s, &sep, false);
                let len = parts.len();
                let id = self.get_or_create_array(&arr_name);
                let map = &mut self.array_store[id];
                map.clear();
                for (i, part) in parts.into_iter().enumerate() {
                    map.insert((i + 1).to_string(), Val::from_input(part));
                }
                Ok(Val::Num(len as f64))
            }
            "sub" | "gsub" => {
                if args.len() < 2 {
                    return Err(awk_fatal(format!("{name} requires at least 2 arguments")));
                }
                let pat = match &args[0] {
                    Expr::Regex(r) => r.clone(),
                    other => self.eval_expr(other)?.as_str_fmt(&convfmt),
                };
                let repl = self.eval_expr(&args[1])?.as_str_fmt(&convfmt);
                let target_expr = args
                    .get(2)
                    .cloned()
                    .unwrap_or_else(|| Expr::Field(Box::new(Expr::Num(0.0))));
                let orig = self.eval_expr(&target_expr)?.as_str_fmt(&convfmt);
                let re = Regex::new(&pat)
                    .map_err(|e| awk_fatal(format!("invalid regex '{pat}': {e}")))?;

                let mut count = 0usize;
                let mut result = String::with_capacity(orig.len());
                let mut last = 0usize;
                for m in re.find_iter(&orig) {
                    result.push_str(&orig[last..m.start()]);
                    result.push_str(&expand_awk_sub_repl(&repl, m.as_str()));
                    last = m.end();
                    count += 1;
                    if name == "sub" {
                        break;
                    }
                }
                if count > 0 {
                    result.push_str(&orig[last..]);
                    self.assign_lvalue(&target_expr, Val::Str(result))?;
                }
                Ok(Val::Num(count as f64))
            }
            "match" => {
                if args.len() < 2 {
                    return Err(awk_fatal("match requires 2 arguments"));
                }
                let s = self.eval_expr(&args[0])?.as_str_fmt(&convfmt);
                let pat = match &args[1] {
                    Expr::Regex(r) => r.clone(),
                    other => self.eval_expr(other)?.as_str_fmt(&convfmt),
                };
                let re = Regex::new(&pat)
                    .map_err(|e| awk_fatal(format!("invalid regex '{pat}': {e}")))?;
                if let Some(m) = re.find(&s) {
                    let start = s[..m.start()].chars().count() + 1;
                    let len = m.as_str().chars().count();
                    self.vars
                        .insert("RSTART".to_string(), Val::Num(start as f64));
                    self.vars
                        .insert("RLENGTH".to_string(), Val::Num(len as f64));
                    Ok(Val::Num(start as f64))
                } else {
                    self.vars.insert("RSTART".to_string(), Val::Num(0.0));
                    self.vars.insert("RLENGTH".to_string(), Val::Num(-1.0));
                    Ok(Val::Num(0.0))
                }
            }
            "sprintf" => {
                if args.is_empty() {
                    return Err(awk_fatal("sprintf: no arguments"));
                }
                let fmt = self.eval_expr(&args[0])?.as_str_fmt(&convfmt);
                let mut vals = Vec::new();
                for a in &args[1..] {
                    vals.push(self.eval_expr(a)?);
                }
                Ok(Val::Str(awk_sprintf(&fmt, &vals, &convfmt)?))
            }
            "fflush" => {
                let target = args
                    .first()
                    .map(|a| self.eval_expr(a))
                    .transpose()?
                    .map(|v| v.as_str_fmt(&convfmt))
                    .unwrap_or_default();
                if target.is_empty() {
                    self.out.flush()?;
                    self.err.flush()?;
                    for f in self.files.values_mut() {
                        let _ = f.flush();
                    }
                    for (_, stdin) in self.out_pipes.values_mut() {
                        if let Some(s) = stdin.as_mut() {
                            let _ = s.flush();
                        }
                    }
                    return Ok(Val::Num(0.0));
                }
                if is_stdout_path(&target) {
                    self.out.flush()?;
                    return Ok(Val::Num(0.0));
                }
                if is_stderr_path(&target) {
                    self.err.flush()?;
                    return Ok(Val::Num(0.0));
                }
                let norm = normalize_path(&target).into_owned();
                if let Some(f) = self.files.get_mut(&norm) {
                    let _ = f.flush();
                    return Ok(Val::Num(0.0));
                }
                if let Some((_, Some(s))) = self.out_pipes.get_mut(&target) {
                    let _ = s.flush();
                    return Ok(Val::Num(0.0));
                }
                Ok(Val::Num(-1.0))
            }
            "system" => {
                let cmd = args
                    .first()
                    .map(|a| self.eval_expr(a))
                    .transpose()?
                    .map(|v| v.as_str_fmt(&convfmt))
                    .unwrap_or_default();
                self.out.flush()?;
                self.err.flush()?;
                for f in self.files.values_mut() {
                    let _ = f.flush();
                }
                let code = run_shell_command(&cmd).unwrap_or(-1);
                Ok(Val::Num(code as f64))
            }
            "close" => {
                let target = args
                    .first()
                    .map(|a| self.eval_expr(a))
                    .transpose()?
                    .map(|v| v.as_str_fmt(&convfmt))
                    .unwrap_or_default();
                if is_stdout_path(&target) {
                    self.out.flush()?;
                    let was_open = std::mem::replace(&mut self.opened_stdout, false);
                    return Ok(Val::Num(if was_open { 0.0 } else { -1.0 }));
                }
                if is_stderr_path(&target) {
                    self.err.flush()?;
                    let was_open = std::mem::replace(&mut self.opened_stderr, false);
                    return Ok(Val::Num(if was_open { 0.0 } else { -1.0 }));
                }
                let in_key = if is_stdin_path(&target) {
                    "/dev/stdin".to_string()
                } else {
                    normalize_path(&target).into_owned()
                };
                let norm = normalize_path(&target).into_owned();
                self.out.flush()?;
                let mut closed = false;
                let mut rc: i32 = 0;
                if let Some(mut f) = self.files.remove(&norm) {
                    let _ = f.flush();
                    closed = true;
                }
                if self.in_files.remove(&in_key).is_some() {
                    closed = true;
                }
                if let Some((mut child, stdin)) = self.out_pipes.remove(&target) {
                    drop(stdin);
                    if let Ok(status) = child.wait() {
                        rc = status.code().unwrap_or(0);
                    }
                    closed = true;
                }
                if let Some((mut child, reader)) = self.in_pipes.remove(&target) {
                    drop(reader);
                    if let Ok(status) = child.wait() {
                        rc = status.code().unwrap_or(0);
                    }
                    closed = true;
                }
                Ok(Val::Num(if closed { rc as f64 } else { -1.0 }))
            }
            "int" => Ok(Val::Num(
                args.first()
                    .map(|a| self.eval_expr(a))
                    .transpose()?
                    .map(|v| v.as_num().trunc())
                    .unwrap_or(0.0),
            )),
            "sqrt" => Ok(Val::Num(
                args.first()
                    .map(|a| self.eval_expr(a))
                    .transpose()?
                    .map(|v| v.as_num().sqrt())
                    .unwrap_or(0.0),
            )),
            "sin" => Ok(Val::Num(
                args.first()
                    .map(|a| self.eval_expr(a))
                    .transpose()?
                    .map(|v| v.as_num().sin())
                    .unwrap_or(0.0),
            )),
            "cos" => Ok(Val::Num(
                args.first()
                    .map(|a| self.eval_expr(a))
                    .transpose()?
                    .map(|v| v.as_num().cos())
                    .unwrap_or(0.0),
            )),
            "log" => Ok(Val::Num(
                args.first()
                    .map(|a| self.eval_expr(a))
                    .transpose()?
                    .map(|v| v.as_num().ln())
                    .unwrap_or(0.0),
            )),
            "exp" => Ok(Val::Num(
                args.first()
                    .map(|a| self.eval_expr(a))
                    .transpose()?
                    .map(|v| v.as_num().exp())
                    .unwrap_or(1.0),
            )),
            "atan2" => {
                if args.len() != 2 {
                    return Err(awk_fatal(
                        "atan2 requires exactly two arguments".to_string(),
                    ));
                }
                let y = self.eval_expr(&args[0])?.as_num();
                let x = self.eval_expr(&args[1])?.as_num();
                Ok(Val::Num(y.atan2(x)))
            }
            "rand" => {
                // Xorshift64*
                self.rng_state ^= self.rng_state >> 12;
                self.rng_state ^= self.rng_state << 25;
                self.rng_state ^= self.rng_state >> 27;
                let v = self.rng_state.wrapping_mul(0x2545_f491_4f6c_dd1d);
                Ok(Val::Num((v >> 11) as f64 / ((1u64 << 53) as f64)))
            }
            "srand" => {
                let prev = self.rng_state;
                let seed = if let Some(a) = args.first() {
                    self.eval_expr(a)?.as_num() as u64
                } else {
                    0x1234_5678_9abc_def0
                };
                self.rng_state = if seed == 0 { 1 } else { seed };
                Ok(Val::Num(prev as f64))
            }
            _ => {
                if self.functions.contains_key(name) {
                    self.call_user_func(name, args)
                } else {
                    Err(awk_fatal(format!("function '{name}' not defined")))
                }
            }
        }
    }
}

fn expand_awk_sub_repl(repl: &str, matched: &str) -> String {
    let mut out = String::new();
    let chars: Vec<char> = repl.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '\\' && i + 1 < chars.len() && (chars[i + 1] == '&' || chars[i + 1] == '\\')
        {
            out.push(chars[i + 1]);
            i += 2;
        } else if chars[i] == '&' {
            out.push_str(matched);
            i += 1;
        } else {
            out.push(chars[i]);
            i += 1;
        }
    }
    out
}

fn split_by_fs(line: &str, fs: &str, rs_empty: bool) -> Vec<String> {
    if line.is_empty() {
        return Vec::new();
    }
    if fs.is_empty() {
        return line.chars().map(|c| c.to_string()).collect();
    }
    if fs == " " {
        line.split_whitespace().map(|s| s.to_string()).collect()
    } else if fs.chars().count() == 1 {
        let ch = fs.chars().next().unwrap();
        if rs_empty {
            line.split([ch, '\n']).map(|s| s.to_string()).collect()
        } else {
            line.split(ch).map(|s| s.to_string()).collect()
        }
    } else if let Ok(re) = Regex::new(fs) {
        re.split(line).map(|s| s.to_string()).collect()
    } else {
        line.split(fs).map(|s| s.to_string()).collect()
    }
}

fn format_c_sci_abs(abs: f64, prec: usize, upper: bool, alt_form: bool) -> String {
    let sci = format!("{abs:.prec$e}");
    let (mantissa, exp_str) = sci.split_once('e').unwrap_or((&sci, "0"));
    let exp: i32 = exp_str.parse().unwrap_or(0);
    let e_ch = if upper { 'E' } else { 'e' };
    let exp_sign = if exp < 0 { '-' } else { '+' };
    let exp_abs = exp.unsigned_abs();
    let dot = if prec == 0 && alt_form && !mantissa.contains('.') {
        "."
    } else {
        ""
    };
    format!("{mantissa}{dot}{e_ch}{exp_sign}{exp_abs:02}")
}

fn format_c_g_abs(abs: f64, prec_opt: Option<usize>, upper: bool, alt_form: bool) -> String {
    let p = prec_opt.unwrap_or(6).max(1);
    let sci = format!("{abs:.*e}", p - 1);
    let (mantissa, exp_str) = sci.split_once('e').unwrap_or((&sci, "0"));
    let exp: i32 = exp_str.parse().unwrap_or(0);

    if exp < -4 || exp >= p as i32 {
        let mut m = mantissa.to_string();
        if !alt_form {
            if m.contains('.') {
                while m.ends_with('0') {
                    m.pop();
                }
                if m.ends_with('.') {
                    m.pop();
                }
            }
        } else if !m.contains('.') {
            m.push('.');
        }
        let e_ch = if upper { 'E' } else { 'e' };
        let exp_sign = if exp < 0 { '-' } else { '+' };
        let exp_abs = exp.unsigned_abs();
        format!("{m}{e_ch}{exp_sign}{exp_abs:02}")
    } else {
        let frac = ((p as i32) - 1 - exp).max(0) as usize;
        let mut f = format!("{abs:.frac$}");
        if !alt_form {
            if f.contains('.') {
                while f.ends_with('0') {
                    f.pop();
                }
                if f.ends_with('.') {
                    f.pop();
                }
            }
        } else if !f.contains('.') {
            f.push('.');
        }
        f
    }
}

fn format_signed_float(
    n: f64,
    plus_sign: bool,
    space_sign: bool,
    upper: bool,
    body_fn: impl FnOnce(f64) -> String,
) -> (String, String) {
    if n.is_nan() {
        return (String::new(), if upper { "NAN" } else { "nan" }.to_string());
    }
    let sign = if n.is_sign_negative() {
        "-".to_string()
    } else if plus_sign {
        "+".to_string()
    } else if space_sign {
        " ".to_string()
    } else {
        String::new()
    };
    if n.is_infinite() {
        return (sign, if upper { "INF" } else { "inf" }.to_string());
    }
    (sign, body_fn(n.abs()))
}

fn awk_sprintf(fmt: &str, vals: &[Val], convfmt: &str) -> Result<String> {
    let chars: Vec<char> = fmt.chars().collect();
    let mut out = String::new();
    let mut i = 0;
    let mut arg_idx = 0usize;

    while i < chars.len() {
        if chars[i] != '%' {
            out.push(chars[i]);
            i += 1;
            continue;
        }
        i += 1;
        if i >= chars.len() {
            out.push('%');
            break;
        }
        if chars[i] == '%' {
            out.push('%');
            i += 1;
            continue;
        }
        let mut left_align = false;
        let mut zero_pad = false;
        let mut plus_sign = false;
        let mut space_sign = false;
        let mut alt_form = false;
        while i < chars.len() {
            match chars[i] {
                '-' => left_align = true,
                '0' => zero_pad = true,
                '+' => plus_sign = true,
                ' ' => space_sign = true,
                '#' => alt_form = true,
                _ => break,
            }
            i += 1;
        }
        let mut width: Option<usize> = None;
        if i < chars.len() && chars[i] == '*' {
            i += 1;
            let Some(v) = vals.get(arg_idx) else {
                return Err(awk_fatal("not enough arguments to satisfy format string"));
            };
            let wv = v.as_num() as isize;
            arg_idx += 1;
            if wv < 0 {
                left_align = true;
                width = Some(wv.unsigned_abs());
            } else {
                width = Some(wv as usize);
            }
        } else {
            let w_start = i;
            while i < chars.len() && chars[i].is_ascii_digit() {
                i += 1;
            }
            if i > w_start {
                let s: String = chars[w_start..i].iter().collect();
                width = s.parse().ok();
            }
        }
        let mut prec: Option<usize> = None;
        if i < chars.len() && chars[i] == '.' {
            i += 1;
            if i < chars.len() && chars[i] == '*' {
                i += 1;
                let Some(v) = vals.get(arg_idx) else {
                    return Err(awk_fatal("not enough arguments to satisfy format string"));
                };
                let pv = v.as_num() as isize;
                arg_idx += 1;
                if pv >= 0 {
                    prec = Some(pv as usize);
                }
            } else {
                let p_start = i;
                while i < chars.len() && chars[i].is_ascii_digit() {
                    i += 1;
                }
                let s: String = chars[p_start..i].iter().collect();
                prec = Some(s.parse().unwrap_or(0));
            }
        }
        // Skip optional C length modifiers (e.g. %ld, %lld, %hd)
        while i < chars.len() && matches!(chars[i], 'l' | 'h' | 'L' | 'j' | 'z' | 't') {
            i += 1;
        }
        if i >= chars.len() {
            break;
        }
        let spec = chars[i];
        i += 1;
        let is_known_spec = matches!(
            spec,
            's' | 'd' | 'i' | 'u' | 'x' | 'X' | 'o' | 'f' | 'F' | 'e' | 'E' | 'g' | 'G' | 'c'
        );
        if !is_known_spec {
            out.push('%');
            out.push(spec);
            continue;
        }
        let Some(val) = vals.get(arg_idx).cloned() else {
            return Err(awk_fatal("not enough arguments to satisfy format string"));
        };
        arg_idx += 1;

        let (prefix, body): (String, String) = match spec {
            's' => {
                let s = val.as_str_fmt(convfmt);
                let body = if let Some(p) = prec {
                    s.chars().take(p).collect()
                } else {
                    s
                };
                (String::new(), body)
            }
            'd' | 'i' => {
                let n = val.as_num() as i64;
                let sign = if n < 0 {
                    "-".to_string()
                } else if plus_sign {
                    "+".to_string()
                } else if space_sign {
                    " ".to_string()
                } else {
                    String::new()
                };
                let mut digits = format!("{}", n.unsigned_abs());
                if let Some(p) = prec {
                    if p == 0 && n == 0 {
                        digits.clear();
                    } else if digits.len() < p {
                        digits = format!("{}{digits}", "0".repeat(p - digits.len()));
                    }
                }
                (sign, digits)
            }
            'u' => {
                let n = val.as_num().max(0.0) as u64;
                let mut digits = format!("{n}");
                if let Some(p) = prec {
                    if p == 0 && n == 0 {
                        digits.clear();
                    } else if digits.len() < p {
                        digits = format!("{}{digits}", "0".repeat(p - digits.len()));
                    }
                }
                (String::new(), digits)
            }
            'x' => {
                let n = val.as_num() as i64;
                let pfx = if alt_form && n != 0 { "0x" } else { "" }.to_string();
                let mut digits = format!("{n:x}");
                if let Some(p) = prec {
                    if p == 0 && n == 0 {
                        digits.clear();
                    } else if digits.len() < p {
                        digits = format!("{}{digits}", "0".repeat(p - digits.len()));
                    }
                }
                (pfx, digits)
            }
            'X' => {
                let n = val.as_num() as i64;
                let pfx = if alt_form && n != 0 { "0X" } else { "" }.to_string();
                let mut digits = format!("{n:X}");
                if let Some(p) = prec {
                    if p == 0 && n == 0 {
                        digits.clear();
                    } else if digits.len() < p {
                        digits = format!("{}{digits}", "0".repeat(p - digits.len()));
                    }
                }
                (pfx, digits)
            }
            'o' => {
                let n = val.as_num() as i64;
                let pfx = if alt_form && n != 0 { "0" } else { "" }.to_string();
                let mut digits = format!("{n:o}");
                if let Some(p) = prec {
                    if p == 0 && n == 0 {
                        digits.clear();
                    } else if digits.len() < p {
                        digits = format!("{}{digits}", "0".repeat(p - digits.len()));
                    }
                }
                (pfx, digits)
            }
            'f' | 'F' => {
                let p = prec.unwrap_or(6);
                let n = val.as_num();
                format_signed_float(n, plus_sign, space_sign, spec == 'F', |abs| {
                    let mut s = format!("{abs:.p$}");
                    if p == 0 && alt_form && !s.contains('.') {
                        s.push('.');
                    }
                    s
                })
            }
            'e' | 'E' => {
                let p = prec.unwrap_or(6);
                let n = val.as_num();
                let upper = spec == 'E';
                format_signed_float(n, plus_sign, space_sign, upper, |abs| {
                    format_c_sci_abs(abs, p, upper, alt_form)
                })
            }
            'g' | 'G' => {
                let n = val.as_num();
                let upper = spec == 'G';
                format_signed_float(n, plus_sign, space_sign, upper, |abs| {
                    format_c_g_abs(abs, prec, upper, alt_form)
                })
            }
            'c' => {
                let body = match val {
                    Val::Num(n) | Val::StrNum(_, n) => {
                        char::from_u32(n as u32).unwrap_or('?').to_string()
                    }
                    _ => val
                        .as_str_fmt(convfmt)
                        .chars()
                        .next()
                        .map(|c| c.to_string())
                        .unwrap_or_default(),
                };
                (String::new(), body)
            }
            _ => unreachable!(),
        };

        let mut rendered = format!("{prefix}{body}");
        if let Some(w) = width {
            let len = rendered.chars().count();
            if w > len {
                let is_numeric_spec = matches!(
                    spec,
                    'd' | 'i' | 'u' | 'x' | 'X' | 'o' | 'f' | 'F' | 'e' | 'E' | 'g' | 'G'
                );
                let use_zero = zero_pad && !left_align && is_numeric_spec;
                let pad_char = if use_zero { '0' } else { ' ' };
                let padding: String = std::iter::repeat_n(pad_char, w - len).collect();
                if left_align {
                    rendered.push_str(&padding);
                } else if use_zero && !prefix.is_empty() {
                    rendered = format!("{prefix}{padding}{body}");
                } else {
                    rendered = format!("{padding}{rendered}");
                }
            }
        }
        out.push_str(&rendered);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn eval_awk(prog: &str, input: &str, fs: Option<&str>) -> String {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("in.txt");
        fs::write(&file, input).unwrap();
        let program = parse_program(prog).unwrap();
        let mut out = Vec::new();
        let mut err = Vec::new();
        {
            let mut vm = Vm::new(&mut out, &mut err);
            if let Some(s) = fs {
                vm.vars.insert("FS".to_string(), Val::Str(s.to_string()));
            }
            vm.execute(&program, &[file.to_string_lossy().into_owned()], true)
                .unwrap();
        }
        String::from_utf8(out).unwrap()
    }

    #[test]
    fn sums_column_and_formats_printf() {
        let input = "alice 10\nbob 25\nalice 5\n";
        assert_eq!(
            eval_awk("{ sum += $2 } END { print sum }", input, None),
            "40\n"
        );
        assert_eq!(
            eval_awk(
                "{ c[$1] += $2 } END { for (k in c) printf \"%s=%d\\n\", k, c[k] }",
                input,
                None
            ),
            "alice=15\nbob=25\n"
        );
    }

    #[test]
    fn custom_fs_and_regex_and_gsub() {
        let input = "root:x:0:0\nuser:x:1000:1000\n";
        assert_eq!(
            eval_awk(
                "/user/ { gsub(/0/, \"9\", $3); print $1, $3 }",
                input,
                Some(":")
            ),
            "user 1999\n"
        );
    }

    #[test]
    fn array_creation_delete_and_in_operator() {
        assert_eq!(
            eval_awk(
                "BEGIN{a[1];a[2];delete a[1]; for(k in a) print k; print (1 in a), (2 in a)}",
                "",
                None
            ),
            "2\n0 1\n"
        );
        assert_eq!(
            eval_awk(
                "BEGIN{a[1,2]=9; a[3,4]=8; delete a[1,2]; print ((1,2) in a), ((3,4) in a); delete a; print length(a)}",
                "",
                None
            ),
            "0 1\n0\n"
        );
    }

    #[test]
    fn range_patterns_and_strnum_comparison() {
        let a_txt = "alpha 1 x\nbeta 2 y\ngamma 3 z\ndelta 4 w\nalpha 5 v\n";
        assert_eq!(
            eval_awk("/beta/,/delta/", a_txt, None),
            "beta 2 y\ngamma 3 z\ndelta 4 w\n"
        );
        assert_eq!(eval_awk("/beta/,/beta/", a_txt, None), "beta 2 y\n");
        assert_eq!(
            eval_awk(
                "BEGIN{print (\"10\"<\"9\"), (10<9), (\"10\"<9), (x==0), (x==\"\"), (x==\"0\")}",
                "",
                None
            ),
            "1 0 1 1 1 0\n"
        );
        assert_eq!(eval_awk("$1>5", "10\n9\n3\n", None), "10\n9\n");
        assert_eq!(
            eval_awk(
                "{print ($1<$2), ($1>$2), ($1<\"9\"), ($1<9)}",
                "10 9\n",
                None
            ),
            "0 1 1 0\n"
        );
    }

    #[test]
    fn getline_forms_functions_and_printf_formats() {
        // getline (main stream & into var)
        assert_eq!(
            eval_awk("NR==1{getline; print \"got\", $0}", "a\nb\nc\n", None),
            "got b\n"
        );
        assert_eq!(
            eval_awk(
                "NR==1{r=getline v; print r, $0, v, NR}",
                "first\nsecond\n",
                None
            ),
            "1 first second 2\n"
        );

        // getline < file
        let dir = tempfile::tempdir().unwrap();
        let extra = dir.path().join("extra.txt");
        fs::write(&extra, "x1\nx2\n").unwrap();
        let extra_s = extra.to_string_lossy().replace('\\', "/");
        let prog_file = format!(
            "BEGIN{{ while ((getline line < \"{extra_s}\") > 0) print line; close(\"{extra_s}\"); print (getline < \"__nonexistent_awk_file__\") }}"
        );
        assert_eq!(eval_awk(&prog_file, "", None), "x1\nx2\n-1\n");

        // cmd | getline
        assert_eq!(
            eval_awk(
                "BEGIN{ \"echo hello_pipe\" | getline x; close(\"echo hello_pipe\"); print x }",
                "",
                None
            ),
            "hello_pipe\n"
        );

        // User-defined functions: recursion, local vars, pass array by reference
        assert_eq!(
            eval_awk("function sq(x){return x*x} BEGIN{print sq(7)}", "", None),
            "49\n"
        );
        assert_eq!(
            eval_awk(
                "function fact(n){if(n<=1)return 1; return n*fact(n-1)} BEGIN{n=99; print fact(5), n}",
                "",
                None
            ),
            "120 99\n"
        );
        assert_eq!(
            eval_awk(
                "function fill(a, k, v,   tmp){tmp=v*2; a[k]=tmp} BEGIN{tmp=7; fill(arr, \"x\", 21); print arr[\"x\"], tmp}",
                "",
                None
            ),
            "42 7\n"
        );
        assert_eq!(
            eval_awk(
                "function wipe(a){delete a} BEGIN{m[1]=1; wipe(m); print length(m)}",
                "",
                None
            ),
            "0\n"
        );

        // printf %e/%E/%g/%G and OFMT/CONVFMT
        assert_eq!(
            eval_awk(
                "BEGIN{printf \"%e %E %g %g %g %G\\n\", 1234.5, 1234.5, 0.0001234, 1e-5, 123456789, 123456789}",
                "",
                None
            ),
            "1.234500e+03 1.234500E+03 0.0001234 1e-05 1.23457e+08 1.23457E+08\n"
        );
        assert_eq!(
            eval_awk(
                "BEGIN{print 1e-5, 0.0001234, 123456789; OFMT=\"%.2f\"; print 1/3, 5}",
                "",
                None
            ),
            "1e-05 0.0001234 123456789\n0.33 5\n"
        );
    }

    #[test]
    fn round2_rs_nf_dowhile_pow2_and_environ() {
        // RS="" paragraph mode (default FS and single-char FS)
        assert_eq!(
            eval_awk(
                "BEGIN{RS=\"\"} {print NR \": \" $1}",
                "p1a\np1b\n\np2a\n",
                None
            ),
            "1: p1a\n2: p2a\n"
        );
        assert_eq!(
            eval_awk(
                "BEGIN{RS=\"\"; FS=\":\"} {print NR \":\" NF \":\" $1 \",\" $2 \",\" $3}",
                "\n\np1a:p1b\np1c\n\n\np2a:p2b\n\n",
                None
            ),
            "1:3:p1a,p1b,p1c\n2:2:p2a,p2b,\n"
        );

        // RS single-char and regex (with RT)
        assert_eq!(
            eval_awk("BEGIN{RS=\";\"} {print}", "a;b;c", None),
            "a\nb\nc\n"
        );
        assert_eq!(
            eval_awk("BEGIN{RS=\";\"} {print NR \":\" $0}", "a;b;c;", None),
            "1:a\n2:b\n3:c\n"
        );
        assert_eq!(
            eval_awk(
                "BEGIN{RS=\"[0-9]+\"} {print NR \":[\" $0 \"] RT=[\" RT \"]\"}",
                "a12b345c",
                None
            ),
            "1:[a] RT=[12]\n2:[b] RT=[345]\n3:[c] RT=[]\n"
        );

        // NF assignment (truncate, extend, zero, NF--)
        assert_eq!(eval_awk("{NF=2; print}", "a b c\n", None), "a b\n");
        assert_eq!(
            eval_awk(
                "{OFS=\"-\"; NF=5; print \"[\" $0 \"]\", NF}",
                "a b c\n",
                None
            ),
            "[a-b-c--]-5\n"
        );
        assert_eq!(
            eval_awk("{NF=0; print \"[\" $0 \"]\", NF}", "a b c\n", None),
            "[] 0\n"
        );
        assert_eq!(eval_awk("{NF--; print}", "a b c\n", None), "a b\n");

        // do-while (block, empty block, single statement)
        assert_eq!(
            eval_awk("BEGIN{do{i++}while(i<5); print i}", "", None),
            "5\n"
        );
        assert_eq!(
            eval_awk("BEGIN{do { } while (0); print \"ok\"}", "", None),
            "ok\n"
        );
        assert_eq!(
            eval_awk("BEGIN{do i+=2; while (i<6); print i}", "", None),
            "6\n"
        );

        // ** and **= and ^= and modulo sign
        assert_eq!(
            eval_awk(
                "BEGIN{print 2**3, 2**3**2, 7%-3, -7%3; x=2; x**=3; y=2; y^=4; print x, y}",
                "",
                None
            ),
            "8 512 1 -1\n8 16\n"
        );

        // ENVIRON populated from process environment
        assert_eq!(
            eval_awk(
                "BEGIN{print (\"PATH\" in ENVIRON) || (\"Path\" in ENVIRON)}",
                "",
                None
            ),
            "1\n"
        );
    }

    fn eval_awk_io(prog: &str, input: &str, fs: Option<&str>) -> (String, String, Result<i32>) {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("in.txt");
        fs::write(&file, input).unwrap();
        let program = match parse_program(prog) {
            Ok(p) => p,
            Err(e) => return (String::new(), String::new(), Err(e)),
        };
        let mut out = Vec::new();
        let mut err = Vec::new();
        let res = {
            let mut vm = Vm::new(&mut out, &mut err);
            if let Some(s) = fs {
                vm.vars.insert("FS".to_string(), Val::Str(s.to_string()));
            }
            vm.execute(&program, &[file.to_string_lossy().into_owned()], true)
        };
        (
            String::from_utf8(out).unwrap(),
            String::from_utf8(err).unwrap(),
            res,
        )
    }

    #[test]
    fn round3_paren_dev_split_unary_and_printf_errors() {
        // Parenthesized print/printf + concatenation ambiguity + relational > inside parens
        assert_eq!(
            eval_awk(
                "BEGIN{printf(\"%d%%\\n\", 50); printf(\"%s-%s\\n\", \"a\", \"b\")}",
                "",
                None
            ),
            "50%\na-b\n"
        );
        assert_eq!(
            eval_awk("BEGIN{print(\"a\", \"b\"); print(1)(2)}", "", None),
            "a b\n12\n"
        );
        assert_eq!(
            eval_awk(
                "BEGIN{print (1) + 2, (3) + 4; print (1 > 0), (0 > 1); a[1,2]=9; print (1,2) in a, ((1,2) in a)}",
                "",
                None
            ),
            "3 7\n1 0\n1 1\n"
        );
        assert!(parse_program("BEGIN{print ()}").is_err());
        assert!(parse_program("BEGIN{printf ()}").is_err());

        // Redirections to /dev/stdout, /dev/stderr, /dev/fd/1, /dev/fd/2
        let (out, err, res) = eval_awk_io(
            "{print > \"/dev/stdout\"; printf(\"%s\\n\", $0) > \"/dev/stderr\"}",
            "x\ny\n",
            None,
        );
        assert_eq!(res.unwrap(), 0);
        assert_eq!(out, "x\ny\n");
        assert_eq!(err, "x\ny\n");

        let (out, err, res) = eval_awk_io(
            "BEGIN{print(\"o1\") >> \"/dev/fd/1\"; print(\"e1\") >> \"/dev/fd/2\"; print close(\"/dev/fd/2\"), fflush()}",
            "",
            None,
        );
        assert_eq!(res.unwrap(), 0);
        assert_eq!(out, "o1\n0 0\n");
        assert_eq!(err, "e1\n");

        // Empty separator in split() and FS="" (including UTF-8 and empty string)
        assert_eq!(
            eval_awk(
                "BEGIN{n=split(\"abc\", c, \"\"); print n, c[1], c[3]; m=split(\"olá\", u, \"\"); print m, u[1], u[3]; z=split(\"\", e, \"\"); print z}",
                "",
                None
            ),
            "3 a c\n3 o á\n0\n"
        );
        assert_eq!(
            eval_awk("{print NF, $1, $2, $3}", "aéb\n\n", Some("")),
            "3 a é b\n0   \n"
        );

        // Unary + and - forcing numeric conversion
        assert_eq!(
            eval_awk(
                "BEGIN{x=\"3x\"; print x+0, +\"1e3\", -\"2\", \"0x1A\"+0, \".5\"+0, +\"  -4.5e1z\", +\"\", -\"0\"}",
                "",
                None
            ),
            "3 1000 -2 0 0.5 -45 0 0\n"
        );

        // printf / sprintf insufficient arguments -> fatal error
        let (_, _, r1) = eval_awk_io("BEGIN{printf \"%s|%d\\n\"}", "", None);
        let e1 = r1.unwrap_err();
        assert!(e1.chain().any(|e| e.is::<AwkFatalError>()));
        assert!(e1
            .to_string()
            .contains("not enough arguments to satisfy format string"));

        let (_, _, r2) = eval_awk_io("BEGIN{printf \"%*d\\n\", 5}", "", None);
        assert!(r2.unwrap_err().chain().any(|e| e.is::<AwkFatalError>()));

        let (_, _, r3) = eval_awk_io("BEGIN{x = sprintf(\"%s|%d\", \"a\")}", "", None);
        assert!(r3.unwrap_err().chain().any(|e| e.is::<AwkFatalError>()));

        let (_, _, r4) = eval_awk_io("BEGIN{printf}", "", None);
        assert!(r4.unwrap_err().chain().any(|e| e.is::<AwkFatalError>()));

        let (_, _, r5) = eval_awk_io("BEGIN{print 1/0}", "", None);
        assert!(r5.unwrap_err().chain().any(|e| e.is::<AwkFatalError>()));
    }

    #[test]
    fn atan2_builtin() {
        let (out, _, r) = eval_awk_io(
            "BEGIN{printf \"%.5f %.5f %.4f\\n\", atan2(1,1)*4, atan2(0,-1), atan2(-1,0)}",
            "",
            None,
        );
        r.unwrap();
        assert_eq!(out, "3.14159 3.14159 -1.5708\n");
        let (_, _, r2) = eval_awk_io("BEGIN{print atan2(1)}", "", None);
        assert!(r2.unwrap_err().chain().any(|e| e.is::<AwkFatalError>()));
    }
}

use std::cell::RefCell;
use std::collections::HashMap;
use std::hash::Hash;
use std::sync::Arc;

use rune::{Align, Color, El, Mark, MarkRange, ScrollSpec, TextStyle, col, el, memo, row, text};
use rune_kit::{Kit, ScrollBar};

use crate::i18n::{Language, strings};
use crate::table::subtle_scrollbar_style;

pub(crate) const DEFAULT_MATH_TEMPLATE: &str = "E = mc^2";

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct MathError {
    pub(crate) message: String,
    pub(crate) offset: usize,
}

impl std::fmt::Display for MathError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.message)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum MathFont {
    Default,
    Roman,
    Bold,
    Italic,
    Mono,
    Blackboard,
    Calligraphic,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum AccentKind {
    Hat,
    Bar,
    Overline,
    Underline,
    Vec,
    Tilde,
    Dot,
    Ddot,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum MatrixKind {
    Plain,
    Paren,
    Bracket,
    Brace,
    Pipe,
    DoublePipe,
    Cases,
    Aligned,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum MathNode {
    Ident(String),
    Number(String),
    Operator(String),
    Symbol(String),
    Text {
        font: MathFont,
        content: String,
    },
    Styled {
        font: MathFont,
        body: Vec<MathNode>,
    },
    Group(Vec<MathNode>),
    Frac {
        num: Vec<MathNode>,
        den: Vec<MathNode>,
    },
    Sqrt {
        index: Option<Vec<MathNode>>,
        radicand: Vec<MathNode>,
    },
    Script {
        base: Box<MathNode>,
        sub: Option<Vec<MathNode>>,
        sup: Option<Vec<MathNode>>,
    },
    BigOp {
        symbol: String,
        lower: Option<Vec<MathNode>>,
        upper: Option<Vec<MathNode>>,
    },
    Delimited {
        left: String,
        right: String,
        body: Vec<MathNode>,
    },
    Accent {
        kind: AccentKind,
        body: Vec<MathNode>,
    },
    Matrix {
        kind: MatrixKind,
        rows: Vec<Vec<Vec<MathNode>>>,
    },
    Space(f32),
    Newline,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum TokenKind {
    LBrace,
    RBrace,
    LBracket,
    RBracket,
    Caret,
    Underscore,
    Ampersand,
    Newline,
    Command(String),
    Ident(char),
    Number(String),
    Punct(char),
}

#[derive(Clone, Debug)]
struct Token {
    kind: TokenKind,
    offset: usize,
}

fn tokenize_tex(input: &str) -> Vec<Token> {
    let mut tokens = Vec::new();
    let bytes = input.as_bytes();
    let mut i = 0;

    while i < bytes.len() {
        let ch = input[i..].chars().next().unwrap();
        let start = i;
        match ch {
            ' ' | '\t' | '\r' | '\n' => {
                i += ch.len_utf8();
            }
            '%' => {
                // LaTeX line comment
                while i < bytes.len() && bytes[i] != b'\n' {
                    i += 1;
                }
            }
            '{' => {
                tokens.push(Token {
                    kind: TokenKind::LBrace,
                    offset: start,
                });
                i += 1;
            }
            '}' => {
                tokens.push(Token {
                    kind: TokenKind::RBrace,
                    offset: start,
                });
                i += 1;
            }
            '[' => {
                tokens.push(Token {
                    kind: TokenKind::LBracket,
                    offset: start,
                });
                i += 1;
            }
            ']' => {
                tokens.push(Token {
                    kind: TokenKind::RBracket,
                    offset: start,
                });
                i += 1;
            }
            '^' => {
                tokens.push(Token {
                    kind: TokenKind::Caret,
                    offset: start,
                });
                i += 1;
            }
            '_' => {
                tokens.push(Token {
                    kind: TokenKind::Underscore,
                    offset: start,
                });
                i += 1;
            }
            '&' => {
                tokens.push(Token {
                    kind: TokenKind::Ampersand,
                    offset: start,
                });
                i += 1;
            }
            '\\' => {
                i += 1;
                if i >= bytes.len() {
                    tokens.push(Token {
                        kind: TokenKind::Command(String::new()),
                        offset: start,
                    });
                    break;
                }
                let next = input[i..].chars().next().unwrap();
                if next == '\\' {
                    tokens.push(Token {
                        kind: TokenKind::Newline,
                        offset: start,
                    });
                    i += 1;
                } else if next.is_ascii_alphabetic() {
                    let cmd_start = i;
                    while i < bytes.len() {
                        let c = input[i..].chars().next().unwrap();
                        if c.is_ascii_alphabetic() || c == '*' {
                            i += c.len_utf8();
                        } else {
                            break;
                        }
                    }
                    tokens.push(Token {
                        kind: TokenKind::Command(input[cmd_start..i].to_owned()),
                        offset: start,
                    });
                } else {
                    i += next.len_utf8();
                    tokens.push(Token {
                        kind: TokenKind::Command(next.to_string()),
                        offset: start,
                    });
                }
            }
            c if c.is_ascii_digit() => {
                let num_start = i;
                while i < bytes.len() {
                    let c2 = input[i..].chars().next().unwrap();
                    if c2.is_ascii_digit() || c2 == '.' {
                        i += c2.len_utf8();
                    } else {
                        break;
                    }
                }
                tokens.push(Token {
                    kind: TokenKind::Number(input[num_start..i].to_owned()),
                    offset: start,
                });
            }
            c if c.is_ascii_alphabetic() => {
                tokens.push(Token {
                    kind: TokenKind::Ident(c),
                    offset: start,
                });
                i += c.len_utf8();
            }
            c => {
                tokens.push(Token {
                    kind: TokenKind::Punct(c),
                    offset: start,
                });
                i += c.len_utf8();
            }
        }
    }

    tokens
}

const MAX_MATH_NESTING_DEPTH: usize = 128;

struct TexParser<'a> {
    input: &'a str,
    tokens: Vec<Token>,
    pos: usize,
    depth: usize,
}

impl<'a> TexParser<'a> {
    fn new(input: &'a str) -> Self {
        let tokens = tokenize_tex(input);
        Self {
            input,
            tokens,
            pos: 0,
            depth: 0,
        }
    }

    fn with_depth<T>(
        &mut self,
        f: impl FnOnce(&mut Self) -> Result<T, MathError>,
    ) -> Result<T, MathError> {
        if self.depth >= MAX_MATH_NESTING_DEPTH {
            return Err(MathError {
                message: "LaTeX expression exceeds maximum nesting depth".to_owned(),
                offset: self.current_offset(),
            });
        }
        self.depth += 1;
        let res = f(self);
        self.depth -= 1;
        res
    }

    fn peek(&self) -> Option<&Token> {
        self.tokens.get(self.pos)
    }

    fn next(&mut self) -> Option<Token> {
        if self.pos < self.tokens.len() {
            let tok = self.tokens[self.pos].clone();
            self.pos += 1;
            Some(tok)
        } else {
            None
        }
    }

    fn current_offset(&self) -> usize {
        self.peek().map_or(self.input.len(), |t| t.offset)
    }

    fn parse_sequence(&mut self, stop_at_rbrace: bool) -> Result<Vec<MathNode>, MathError> {
        self.with_depth(|this| {
            let mut nodes = Vec::new();
            while let Some(tok) = this.peek() {
                match &tok.kind {
                    TokenKind::RBrace => {
                        if stop_at_rbrace {
                            this.next();
                            return Ok(nodes);
                        }
                        return Err(MathError {
                            message: "Unexpected '}'".to_owned(),
                            offset: tok.offset,
                        });
                    }
                    TokenKind::Command(cmd) if cmd == "right" || cmd == "end" => {
                        if stop_at_rbrace {
                            return Err(MathError {
                                message: format!("Unclosed '{{' before \\{cmd}"),
                                offset: tok.offset,
                            });
                        }
                        break;
                    }
                    TokenKind::Ampersand => break,
                    _ => {
                        let atom = this.parse_atom_with_scripts()?;
                        nodes.push(atom);
                    }
                }
            }
            if stop_at_rbrace {
                return Err(MathError {
                    message: "Missing closing '}'".to_owned(),
                    offset: this.current_offset(),
                });
            }
            Ok(nodes)
        })
    }

    fn parse_atom_with_scripts(&mut self) -> Result<MathNode, MathError> {
        let mut base = self.parse_primary()?;
        let mut sub: Option<Vec<MathNode>> = None;
        let mut sup: Option<Vec<MathNode>> = None;

        while let Some(tok) = self.peek() {
            match tok.kind {
                TokenKind::Underscore => {
                    let off = tok.offset;
                    self.next();
                    if sub.is_some() {
                        return Err(MathError {
                            message: "Double subscript".to_owned(),
                            offset: off,
                        });
                    }
                    sub = Some(self.parse_required_arg()?);
                }
                TokenKind::Caret => {
                    let off = tok.offset;
                    self.next();
                    if sup.is_some() {
                        return Err(MathError {
                            message: "Double superscript".to_owned(),
                            offset: off,
                        });
                    }
                    sup = Some(self.parse_required_arg()?);
                }
                _ => break,
            }
        }

        if sub.is_some() || sup.is_some() {
            if let MathNode::BigOp {
                symbol,
                lower,
                upper,
            } = &mut base
            {
                if sub.is_some() {
                    *lower = sub;
                }
                if sup.is_some() {
                    *upper = sup;
                }
                let _ = symbol;
                return Ok(base);
            }
            Ok(MathNode::Script {
                base: Box::new(base),
                sub,
                sup,
            })
        } else {
            Ok(base)
        }
    }

    fn parse_required_arg(&mut self) -> Result<Vec<MathNode>, MathError> {
        self.with_depth(|this| {
            let Some(tok) = this.peek() else {
                return Err(MathError {
                    message: "Expected argument".to_owned(),
                    offset: this.current_offset(),
                });
            };
            if matches!(tok.kind, TokenKind::LBrace) {
                this.next();
                this.parse_sequence(true)
            } else {
                let node = this.parse_primary()?;
                Ok(vec![node])
            }
        })
    }

    fn parse_braced_raw_text(&mut self) -> Result<String, MathError> {
        let Some(tok) = self.next() else {
            return Err(MathError {
                message: "Expected '{...}' argument".to_owned(),
                offset: self.current_offset(),
            });
        };
        if !matches!(tok.kind, TokenKind::LBrace) {
            return Err(MathError {
                message: "Expected '{'".to_owned(),
                offset: tok.offset,
            });
        }
        let content_start = tok.offset + 1;
        let mut depth = 1usize;
        let mut end_offset = content_start;
        while let Some(t) = self.next() {
            match t.kind {
                TokenKind::LBrace => depth += 1,
                TokenKind::RBrace => {
                    depth -= 1;
                    if depth == 0 {
                        end_offset = t.offset;
                        break;
                    }
                }
                _ => {}
            }
        }
        if depth != 0 {
            return Err(MathError {
                message: "Unclosed '{' in text argument".to_owned(),
                offset: tok.offset,
            });
        }
        Ok(self.input[content_start..end_offset].to_owned())
    }

    fn parse_optional_bracket_arg(&mut self) -> Result<Option<Vec<MathNode>>, MathError> {
        if !matches!(self.peek().map(|t| &t.kind), Some(TokenKind::LBracket)) {
            return Ok(None);
        }
        self.with_depth(|this| {
            this.next();
            let mut nodes = Vec::new();
            while let Some(tok) = this.peek() {
                if matches!(tok.kind, TokenKind::RBracket) {
                    this.next();
                    return Ok(Some(nodes));
                }
                nodes.push(this.parse_atom_with_scripts()?);
            }
            Err(MathError {
                message: "Unclosed '[' in optional argument".to_owned(),
                offset: this.current_offset(),
            })
        })
    }

    fn parse_delimiter(&mut self) -> Result<String, MathError> {
        let Some(tok) = self.next() else {
            return Err(MathError {
                message: "Expected delimiter".to_owned(),
                offset: self.current_offset(),
            });
        };
        match tok.kind {
            TokenKind::Punct('.') => Ok(String::new()),
            TokenKind::Punct(c @ ('(' | ')' | '|' | '/' | '<' | '>')) => Ok(c.to_string()),
            TokenKind::LBracket => Ok("[".to_owned()),
            TokenKind::RBracket => Ok("]".to_owned()),
            TokenKind::Command(cmd) => match cmd.as_str() {
                "{" | "lbrace" => Ok("{".to_owned()),
                "}" | "rbrace" => Ok("}".to_owned()),
                "|" | "Vert" | "lVert" | "rVert" => Ok("‖".to_owned()),
                "vert" | "lvert" | "rvert" => Ok("|".to_owned()),
                "langle" => Ok("⟨".to_owned()),
                "rangle" => Ok("⟩".to_owned()),
                "lfloor" => Ok("⌊".to_owned()),
                "rfloor" => Ok("⌋".to_owned()),
                "lceil" => Ok("⌈".to_owned()),
                "rceil" => Ok("⌉".to_owned()),
                "backslash" => Ok("\\".to_owned()),
                _ => Err(MathError {
                    message: format!("Unsupported delimiter \\{cmd}"),
                    offset: tok.offset,
                }),
            },
            _ => Err(MathError {
                message: "Invalid delimiter".to_owned(),
                offset: tok.offset,
            }),
        }
    }

    fn parse_primary(&mut self) -> Result<MathNode, MathError> {
        self.with_depth(|this| {
            let Some(tok) = this.next() else {
                return Err(MathError {
                    message: "Unexpected end of expression".to_owned(),
                    offset: this.current_offset(),
                });
            };
            match tok.kind {
                TokenKind::LBrace => {
                    let inner = this.parse_sequence(true)?;
                    Ok(MathNode::Group(inner))
                }
                TokenKind::RBrace => Err(MathError {
                    message: "Unexpected '}'".to_owned(),
                    offset: tok.offset,
                }),
                TokenKind::LBracket => Ok(MathNode::Operator("[".to_owned())),
                TokenKind::RBracket => Ok(MathNode::Operator("]".to_owned())),
                TokenKind::Ident(c) => Ok(MathNode::Ident(c.to_string())),
                TokenKind::Number(n) => Ok(MathNode::Number(n)),
                TokenKind::Newline => Ok(MathNode::Newline),
                TokenKind::Punct(c) => {
                    let rendered = match c {
                        '-' => "−".to_owned(),
                        '\'' => "′".to_owned(),
                        other => other.to_string(),
                    };
                    Ok(MathNode::Operator(rendered))
                }
                TokenKind::Caret | TokenKind::Underscore => Err(MathError {
                    message: "Unexpected script without base".to_owned(),
                    offset: tok.offset,
                }),
                TokenKind::Ampersand => Err(MathError {
                    message: "Unexpected '&' outside alignment environment".to_owned(),
                    offset: tok.offset,
                }),
                TokenKind::Command(cmd) => this.parse_command(&cmd, tok.offset),
            }
        })
    }

    fn parse_command(&mut self, cmd: &str, offset: usize) -> Result<MathNode, MathError> {
        self.with_depth(|this| match cmd {
            "frac" | "dfrac" | "tfrac" | "cfrac" => {
                let num = this.parse_required_arg()?;
                let den = this.parse_required_arg()?;
                Ok(MathNode::Frac { num, den })
            }
            "sqrt" => {
                let index = this.parse_optional_bracket_arg()?;
                let radicand = this.parse_required_arg()?;
                Ok(MathNode::Sqrt { index, radicand })
            }
            "left" => {
                let left = this.parse_delimiter()?;
                let body = this.parse_sequence(false)?;
                match this.next() {
                    Some(Token {
                        kind: TokenKind::Command(ref c),
                        ..
                    }) if c == "right" => {
                        let right = this.parse_delimiter()?;
                        Ok(MathNode::Delimited { left, right, body })
                    }
                    _ => Err(MathError {
                        message: "Missing matching \\right".to_owned(),
                        offset,
                    }),
                }
            }
            "begin" => this.parse_environment(offset),
            "text" | "textrm" | "mbox" | "operatorname" => {
                let content = this.parse_braced_raw_text()?;
                Ok(MathNode::Text {
                    font: MathFont::Roman,
                    content,
                })
            }
            "textbf" => {
                let content = this.parse_braced_raw_text()?;
                Ok(MathNode::Text {
                    font: MathFont::Bold,
                    content,
                })
            }
            "textit" => {
                let content = this.parse_braced_raw_text()?;
                Ok(MathNode::Text {
                    font: MathFont::Italic,
                    content,
                })
            }
            "texttt" | "mathtt" => {
                let content = this.parse_braced_raw_text()?;
                Ok(MathNode::Text {
                    font: MathFont::Mono,
                    content,
                })
            }
            "mathrm" | "rm" => Ok(MathNode::Styled {
                font: MathFont::Roman,
                body: this.parse_required_arg()?,
            }),
            "mathbf" | "boldsymbol" | "bm" | "bf" => Ok(MathNode::Styled {
                font: MathFont::Bold,
                body: this.parse_required_arg()?,
            }),
            "mathit" | "it" => Ok(MathNode::Styled {
                font: MathFont::Italic,
                body: this.parse_required_arg()?,
            }),
            "mathbb" => Ok(MathNode::Styled {
                font: MathFont::Blackboard,
                body: this.parse_required_arg()?,
            }),
            "mathcal" | "mathscr" => Ok(MathNode::Styled {
                font: MathFont::Calligraphic,
                body: this.parse_required_arg()?,
            }),
            "hat" | "widehat" => Ok(MathNode::Accent {
                kind: AccentKind::Hat,
                body: this.parse_required_arg()?,
            }),
            "bar" => Ok(MathNode::Accent {
                kind: AccentKind::Bar,
                body: this.parse_required_arg()?,
            }),
            "overline" => Ok(MathNode::Accent {
                kind: AccentKind::Overline,
                body: this.parse_required_arg()?,
            }),
            "underline" => Ok(MathNode::Accent {
                kind: AccentKind::Underline,
                body: this.parse_required_arg()?,
            }),
            "vec" | "overrightarrow" => Ok(MathNode::Accent {
                kind: AccentKind::Vec,
                body: this.parse_required_arg()?,
            }),
            "tilde" | "widetilde" => Ok(MathNode::Accent {
                kind: AccentKind::Tilde,
                body: this.parse_required_arg()?,
            }),
            "dot" => Ok(MathNode::Accent {
                kind: AccentKind::Dot,
                body: this.parse_required_arg()?,
            }),
            "ddot" => Ok(MathNode::Accent {
                kind: AccentKind::Ddot,
                body: this.parse_required_arg()?,
            }),
            // Spacing commands
            "," | "thinspace" => Ok(MathNode::Space(3.0)),
            ":" | "medspace" => Ok(MathNode::Space(4.5)),
            ";" | "thickspace" => Ok(MathNode::Space(6.0)),
            " " => Ok(MathNode::Space(5.0)),
            "quad" => Ok(MathNode::Space(14.0)),
            "qquad" => Ok(MathNode::Space(28.0)),
            "!" => Ok(MathNode::Space(0.0)),
            // Sizing modifiers (no-op wrappers for clean degradation)
            "displaystyle" | "textstyle" | "scriptstyle" | "limits" | "nolimits" | "big"
            | "Big" | "bigg" | "Bigg" | "bigl" | "bigr" | "Bigl" | "Bigr" | "biggl" | "biggr" => {
                Ok(MathNode::Space(0.0))
            }
            // Big operators
            "sum" => Ok(MathNode::BigOp {
                symbol: "∑".to_owned(),
                lower: None,
                upper: None,
            }),
            "prod" => Ok(MathNode::BigOp {
                symbol: "∏".to_owned(),
                lower: None,
                upper: None,
            }),
            "coprod" => Ok(MathNode::BigOp {
                symbol: "∐".to_owned(),
                lower: None,
                upper: None,
            }),
            "int" => Ok(MathNode::BigOp {
                symbol: "∫".to_owned(),
                lower: None,
                upper: None,
            }),
            "iint" => Ok(MathNode::BigOp {
                symbol: "∬".to_owned(),
                lower: None,
                upper: None,
            }),
            "iiint" => Ok(MathNode::BigOp {
                symbol: "∭".to_owned(),
                lower: None,
                upper: None,
            }),
            "oint" => Ok(MathNode::BigOp {
                symbol: "∮".to_owned(),
                lower: None,
                upper: None,
            }),
            "bigcup" => Ok(MathNode::BigOp {
                symbol: "⋃".to_owned(),
                lower: None,
                upper: None,
            }),
            "bigcap" => Ok(MathNode::BigOp {
                symbol: "⋂".to_owned(),
                lower: None,
                upper: None,
            }),
            "bigoplus" => Ok(MathNode::BigOp {
                symbol: "⨁".to_owned(),
                lower: None,
                upper: None,
            }),
            "bigotimes" => Ok(MathNode::BigOp {
                symbol: "⨂".to_owned(),
                lower: None,
                upper: None,
            }),
            "lim" | "limsup" | "liminf" | "sup" | "inf" | "max" | "min" | "arg" | "det" | "Pr" => {
                Ok(MathNode::BigOp {
                    symbol: cmd.to_owned(),
                    lower: None,
                    upper: None,
                })
            }
            // Standard upright function names
            "sin" | "cos" | "tan" | "cot" | "sec" | "csc" | "arcsin" | "arccos" | "arctan"
            | "sinh" | "cosh" | "tanh" | "coth" | "exp" | "log" | "ln" | "lg" | "deg" | "dim"
            | "gcd" | "hom" | "ker" | "mod" | "bmod" | "pmod" => Ok(MathNode::Text {
                font: MathFont::Roman,
                content: cmd.trim_start_matches(['b', 'p']).to_owned(),
            }),
            // Escaped characters
            "{" | "}" | "%" | "$" | "#" | "&" | "_" => Ok(MathNode::Operator(cmd.to_owned())),
            _ => {
                if let Some(sym) = lookup_symbol(cmd) {
                    Ok(MathNode::Symbol(sym.to_owned()))
                } else if let Some(op) = lookup_operator(cmd) {
                    Ok(MathNode::Operator(op.to_owned()))
                } else {
                    Err(MathError {
                        message: format!("Unsupported LaTeX command: \\{cmd}"),
                        offset,
                    })
                }
            }
        })
    }

    fn parse_environment(&mut self, offset: usize) -> Result<MathNode, MathError> {
        self.with_depth(|this| {
            let env_name = this.parse_braced_raw_text()?;
            let kind = match env_name.as_str() {
                "matrix" => MatrixKind::Plain,
                "pmatrix" => MatrixKind::Paren,
                "bmatrix" => MatrixKind::Bracket,
                "Bmatrix" => MatrixKind::Brace,
                "vmatrix" => MatrixKind::Pipe,
                "Vmatrix" => MatrixKind::DoublePipe,
                "cases" => MatrixKind::Cases,
                "aligned" | "align" | "align*" | "gathered" | "gather" | "gather*" | "split" => {
                    MatrixKind::Aligned
                }
                _ => {
                    return Err(MathError {
                        message: format!("Unsupported environment: \\begin{{{env_name}}}"),
                        offset,
                    });
                }
            };

            let mut rows: Vec<Vec<Vec<MathNode>>> = Vec::new();
            let mut cur_row: Vec<Vec<MathNode>> = Vec::new();
            let mut cur_cell: Vec<MathNode> = Vec::new();

            loop {
                match this.peek() {
                    None => {
                        return Err(MathError {
                            message: format!("Missing \\end{{{env_name}}}"),
                            offset,
                        });
                    }
                    Some(Token {
                        kind: TokenKind::Command(c),
                        ..
                    }) if c == "end" => {
                        this.next();
                        let end_name = this.parse_braced_raw_text()?;
                        if end_name != env_name {
                            return Err(MathError {
                                message: format!(
                                    "Mismatched environment: \\begin{{{env_name}}} ended with \\end{{{end_name}}}"
                                ),
                                offset,
                            });
                        }
                        if !cur_cell.is_empty() || !cur_row.is_empty() {
                            cur_row.push(cur_cell);
                            rows.push(cur_row);
                        }
                        break;
                    }
                    Some(Token {
                        kind: TokenKind::Ampersand,
                        ..
                    }) => {
                        this.next();
                        cur_row.push(std::mem::take(&mut cur_cell));
                    }
                    Some(Token {
                        kind: TokenKind::Newline,
                        ..
                    }) => {
                        this.next();
                        cur_row.push(std::mem::take(&mut cur_cell));
                        rows.push(std::mem::take(&mut cur_row));
                    }
                    _ => {
                        cur_cell.push(this.parse_atom_with_scripts()?);
                    }
                }
            }

            Ok(MathNode::Matrix { kind, rows })
        })
    }
}

fn lookup_symbol(cmd: &str) -> Option<&'static str> {
    Some(match cmd {
        // Lowercase Greek
        "alpha" => "α",
        "beta" => "β",
        "gamma" => "γ",
        "delta" => "δ",
        "epsilon" => "ϵ",
        "varepsilon" => "ε",
        "zeta" => "ζ",
        "eta" => "η",
        "theta" => "θ",
        "vartheta" => "ϑ",
        "iota" => "ι",
        "kappa" => "κ",
        "lambda" => "λ",
        "mu" => "μ",
        "nu" => "ν",
        "xi" => "ξ",
        "pi" => "π",
        "varpi" => "ϖ",
        "rho" => "ρ",
        "varrho" => "ϱ",
        "sigma" => "σ",
        "varsigma" => "ς",
        "tau" => "τ",
        "upsilon" => "υ",
        "phi" => "ϕ",
        "varphi" => "φ",
        "chi" => "χ",
        "psi" => "ψ",
        "omega" => "ω",
        // Uppercase Greek
        "Gamma" => "Γ",
        "Delta" => "Δ",
        "Theta" => "Θ",
        "Lambda" => "Λ",
        "Xi" => "Ξ",
        "Pi" => "Π",
        "Sigma" => "Σ",
        "Upsilon" => "Υ",
        "Phi" => "Φ",
        "Psi" => "Ψ",
        "Omega" => "Ω",
        // Misc symbols
        "infty" => "∞",
        "partial" => "∂",
        "nabla" => "∇",
        "hbar" => "ℏ",
        "ell" => "ℓ",
        "Re" => "ℜ",
        "Im" => "ℑ",
        "aleph" => "ℵ",
        "wp" => "℘",
        "emptyset" => "∅",
        "varnothing" => "∅",
        "forall" => "∀",
        "exists" => "∃",
        "nexists" => "∄",
        "neg" | "lnot" => "¬",
        "top" => "⊤",
        "bot" | "perp" => "⊥",
        "angle" => "∠",
        "triangle" => "△",
        "prime" => "′",
        "degree" => "°",
        "ldots" | "dots" => "…",
        "cdots" => "⋯",
        "vdots" => "⋮",
        "ddots" => "⋱",
        "checkmark" => "✓",
        _ => return None,
    })
}

fn lookup_operator(cmd: &str) -> Option<&'static str> {
    Some(match cmd {
        "pm" => "±",
        "mp" => "∓",
        "times" => "×",
        "div" => "÷",
        "cdot" => "·",
        "ast" => "∗",
        "star" => "⋆",
        "circ" => "∘",
        "bullet" => "•",
        "oplus" => "⊕",
        "otimes" => "⊗",
        "odot" => "⊙",
        "cup" => "∪",
        "cap" => "∩",
        "setminus" => "∖",
        "vee" | "lor" => "∨",
        "wedge" | "land" => "∧",
        "le" | "leq" => "≤",
        "ge" | "geq" => "≥",
        "ne" | "neq" => "≠",
        "approx" => "≈",
        "equiv" => "≡",
        "sim" => "∼",
        "simeq" => "≃",
        "cong" => "≅",
        "propto" => "∝",
        "ll" => "≪",
        "gg" => "≫",
        "in" => "∈",
        "notin" => "∉",
        "ni" => "∋",
        "subset" => "⊂",
        "supset" => "⊃",
        "subseteq" => "⊆",
        "supseteq" => "⊇",
        "to" | "rightarrow" => "→",
        "leftarrow" | "gets" => "←",
        "leftrightarrow" => "↔",
        "Rightarrow" | "implies" => "⇒",
        "Leftarrow" => "⇐",
        "Leftrightarrow" | "iff" => "⇔",
        "mapsto" => "↦",
        "uparrow" => "↑",
        "downarrow" => "↓",
        "mid" | "vert" => "|",
        "parallel" | "Vert" => "‖",
        "colon" => ":",
        "therefore" => "∴",
        "because" => "∵",
        "langle" => "⟨",
        "rangle" => "⟩",
        "lfloor" => "⌊",
        "rfloor" => "⌋",
        "lceil" => "⌈",
        "rceil" => "⌉",
        "backslash" => "\\",
        _ => return None,
    })
}

#[cfg(test)]
thread_local! {
    static PARSE_TEX_CALLS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static SCAN_DOLLAR_LOOKAHEAD_STEPS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
pub(crate) fn parse_tex_call_count_on_current_thread() -> usize {
    PARSE_TEX_CALLS.with(std::cell::Cell::get)
}

#[cfg(test)]
pub(crate) fn reset_parse_tex_call_count_on_current_thread() {
    PARSE_TEX_CALLS.with(|c| c.set(0));
}

#[cfg(test)]
pub(crate) fn scan_dollar_lookahead_steps_on_current_thread() -> usize {
    SCAN_DOLLAR_LOOKAHEAD_STEPS.with(std::cell::Cell::get)
}

#[cfg(test)]
pub(crate) fn reset_scan_dollar_lookahead_steps_on_current_thread() {
    SCAN_DOLLAR_LOOKAHEAD_STEPS.with(|c| c.set(0));
}

pub(crate) fn parse_tex(input: &str) -> Result<Vec<MathNode>, MathError> {
    #[cfg(test)]
    PARSE_TEX_CALLS.with(|c| c.set(c.get() + 1));

    let mut parser = TexParser::new(input);
    let nodes = parser.parse_sequence(false)?;
    if let Some(extra) = parser.peek() {
        return Err(MathError {
            message: format!("Unexpected token at byte {}", extra.offset),
            offset: extra.offset,
        });
    }
    Ok(nodes)
}

fn map_blackboard_char(ch: char) -> char {
    match ch {
        'C' => 'ℂ',
        'H' => 'ℍ',
        'N' => 'ℕ',
        'P' => 'ℙ',
        'Q' => 'ℚ',
        'R' => 'ℝ',
        'Z' => 'ℤ',
        other => other,
    }
}

fn map_calligraphic_char(ch: char) -> char {
    match ch {
        'A' => '𝒜',
        'B' => 'ℬ',
        'C' => '𝒞',
        'D' => '𝒟',
        'E' => 'ℰ',
        'F' => 'ℱ',
        'G' => '𝒢',
        'H' => 'ℋ',
        'I' => 'ℐ',
        'J' => '𝒥',
        'K' => '𝒦',
        'L' => 'ℒ',
        'M' => 'ℳ',
        'N' => '𝒩',
        'O' => '𝒪',
        'P' => '𝒫',
        'Q' => '𝒬',
        'R' => 'ℛ',
        'S' => '𝒮',
        'T' => '𝒯',
        'U' => '𝒰',
        'V' => '𝒱',
        'W' => '𝒲',
        'X' => '𝒳',
        'Y' => '𝒴',
        'Z' => '𝒵',
        other => other,
    }
}

#[derive(Clone, Copy)]
struct RenderCtx {
    font_size: f32,
    display_mode: bool,
    font: MathFont,
    color: Color,
}

impl RenderCtx {
    fn scaled(self, factor: f32) -> Self {
        Self {
            font_size: (self.font_size * factor).max(9.0),
            display_mode: false,
            ..self
        }
    }

    fn text_style(self, k: &Kit, italic_default: bool) -> TextStyle {
        let italic = match self.font {
            MathFont::Italic => true,
            MathFont::Default if italic_default => true,
            _ => false,
        };
        let weight = match self.font {
            MathFont::Bold => 700.0,
            _ => 400.0,
        };
        let base = match self.font {
            MathFont::Mono => k.ty.mono,
            _ => k.ty.body,
        };
        TextStyle {
            size: self.font_size,
            line_height: (self.font_size * 1.25).ceil(),
            weight,
            italic,
            ..base
        }
    }
}

fn render_nodes(nodes: &[MathNode], ctx: RenderCtx, k: &Kit) -> El {
    // Split on explicit newlines (`\\`) into stacked rows if present.
    if nodes.iter().any(|n| matches!(n, MathNode::Newline)) {
        let mut stack = col().align(Align::Center).gap(6.0);
        let mut line = Vec::new();
        for n in nodes {
            if matches!(n, MathNode::Newline) {
                stack = stack.child(render_inline_nodes(&line, ctx, k));
                line.clear();
            } else {
                line.push(n.clone());
            }
        }
        if !line.is_empty() {
            stack = stack.child(render_inline_nodes(&line, ctx, k));
        }
        return stack;
    }
    render_inline_nodes(nodes, ctx, k)
}

fn render_inline_nodes(nodes: &[MathNode], ctx: RenderCtx, k: &Kit) -> El {
    let mut r = row().center_y().gap(1.5);
    for node in nodes {
        r = r.child(render_node(node, ctx, k));
    }
    r
}

fn render_node(node: &MathNode, ctx: RenderCtx, k: &Kit) -> El {
    match node {
        MathNode::Ident(s) => {
            let mapped: String = match ctx.font {
                MathFont::Blackboard => s.chars().map(map_blackboard_char).collect(),
                MathFont::Calligraphic => s.chars().map(map_calligraphic_char).collect(),
                _ => s.clone(),
            };
            text(mapped).font(ctx.text_style(k, true)).color(ctx.color)
        }
        MathNode::Number(n) => text(n.clone())
            .font(ctx.text_style(k, false))
            .color(ctx.color),
        MathNode::Operator(op) => {
            let padded = matches!(
                op.as_str(),
                "+" | "−"
                    | "="
                    | "×"
                    | "÷"
                    | "±"
                    | "∓"
                    | "≤"
                    | "≥"
                    | "≠"
                    | "≈"
                    | "≡"
                    | "→"
                    | "←"
                    | "↔"
                    | "⇒"
                    | "⇐"
                    | "⇔"
                    | "∈"
                    | "∉"
                    | "⊂"
                    | "⊆"
                    | "∪"
                    | "∩"
                    | "<"
                    | ">"
            );
            let mut r = row().center_y();
            if padded {
                r = r.px(2.5);
            }
            r.child(
                text(op.clone())
                    .font(ctx.text_style(k, false))
                    .color(ctx.color),
            )
        }
        MathNode::Symbol(sym) => text(sym.clone())
            .font(ctx.text_style(k, false))
            .color(ctx.color),
        MathNode::Text { font, content } => {
            let sub_ctx = RenderCtx { font: *font, ..ctx };
            text(content.clone())
                .font(sub_ctx.text_style(k, false))
                .color(ctx.color)
        }
        MathNode::Styled { font, body } => {
            let sub_ctx = RenderCtx { font: *font, ..ctx };
            render_nodes(body, sub_ctx, k)
        }
        MathNode::Group(inner) => render_nodes(inner, ctx, k),
        MathNode::Frac { num, den } => {
            let frac_scale = if ctx.display_mode { 0.88 } else { 0.78 };
            let sub_ctx = ctx.scaled(frac_scale);
            col()
                .px(3.0)
                .align(Align::Center)
                .gap(1.5)
                .child(row().px(2.0).center().child(render_nodes(num, sub_ctx, k)))
                .child(el().w_full().min_w(12.0).h(1.0).fill(ctx.color))
                .child(row().px(2.0).center().child(render_nodes(den, sub_ctx, k)))
        }
        MathNode::Sqrt { index, radicand } => {
            let rad_el = row()
                .px(3.0)
                .pt(1.5)
                .border_sides([1.1, 0.0, 0.0, 0.0], ctx.color)
                .child(render_nodes(radicand, ctx, k));
            let mut r = row().center_y();
            if let Some(idx_nodes) = index {
                let idx_ctx = ctx.scaled(0.62);
                r = r.child(
                    col()
                        .pb(ctx.font_size * 0.45)
                        .mr(-2.0)
                        .child(render_nodes(idx_nodes, idx_ctx, k)),
                );
            }
            r.child(
                text("√")
                    .font(TextStyle {
                        size: ctx.font_size * 1.12,
                        line_height: (ctx.font_size * 1.25).ceil(),
                        ..k.ty.body
                    })
                    .color(ctx.color),
            )
            .child(rad_el)
        }
        MathNode::Script { base, sub, sup } => {
            let base_el = render_node(base, ctx, k);
            let script_ctx = ctx.scaled(0.70);
            let mut scripts = col().justify_between();
            if let Some(sup_nodes) = sup {
                scripts = scripts.child(
                    row()
                        .pb(if sub.is_some() {
                            1.0
                        } else {
                            ctx.font_size * 0.42
                        })
                        .child(render_nodes(sup_nodes, script_ctx, k)),
                );
            }
            if let Some(sub_nodes) = sub {
                scripts = scripts.child(
                    row()
                        .pt(if sup.is_some() {
                            1.0
                        } else {
                            ctx.font_size * 0.35
                        })
                        .child(render_nodes(sub_nodes, script_ctx, k)),
                );
            }
            row().center_y().gap(0.5).child(base_el).child(scripts)
        }
        MathNode::BigOp {
            symbol,
            lower,
            upper,
        } => {
            let is_word = symbol.chars().all(|c| c.is_ascii_alphabetic());
            let op_size = if is_word {
                ctx.font_size
            } else if ctx.display_mode {
                ctx.font_size * 1.55
            } else {
                ctx.font_size * 1.15
            };
            let op_el = text(symbol.clone())
                .font(TextStyle {
                    size: op_size,
                    line_height: (op_size * 1.1).ceil(),
                    ..k.ty.body
                })
                .color(ctx.color);
            let limit_ctx = ctx.scaled(0.68);
            if ctx.display_mode && (lower.is_some() || upper.is_some()) {
                let mut stack = col().px(3.0).align(Align::Center).gap(0.5);
                if let Some(up) = upper {
                    stack = stack.child(render_nodes(up, limit_ctx, k));
                }
                stack = stack.child(op_el);
                if let Some(lo) = lower {
                    stack = stack.child(render_nodes(lo, limit_ctx, k));
                }
                stack
            } else if lower.is_some() || upper.is_some() {
                let mut scripts = col().justify_between();
                if let Some(up) = upper {
                    scripts = scripts.child(render_nodes(up, limit_ctx, k));
                }
                if let Some(lo) = lower {
                    scripts = scripts.child(render_nodes(lo, limit_ctx, k));
                }
                row()
                    .px(2.0)
                    .center_y()
                    .gap(1.0)
                    .child(op_el)
                    .child(scripts)
            } else {
                row().px(2.0).center_y().child(op_el)
            }
        }
        MathNode::Delimited { left, right, body } => {
            let mut r = row().center_y().gap(1.0);
            let delim_style = TextStyle {
                size: ctx.font_size * 1.12,
                line_height: (ctx.font_size * 1.3).ceil(),
                ..k.ty.body
            };
            if !left.is_empty() {
                r = r.child(text(left.clone()).font(delim_style).color(ctx.color));
            }
            r = r.child(render_nodes(body, ctx, k));
            if !right.is_empty() {
                r = r.child(text(right.clone()).font(delim_style).color(ctx.color));
            }
            r
        }
        MathNode::Accent { kind, body } => {
            let inner = render_nodes(body, ctx, k);
            match kind {
                AccentKind::Overline => col()
                    .border_sides([1.0, 0.0, 0.0, 0.0], ctx.color)
                    .pt(1.0)
                    .child(inner),
                AccentKind::Underline => col()
                    .border_sides([0.0, 0.0, 1.0, 0.0], ctx.color)
                    .pb(1.0)
                    .child(inner),
                _ => {
                    let glyph = match kind {
                        AccentKind::Hat => "^",
                        AccentKind::Bar => "¯",
                        AccentKind::Vec => "→",
                        AccentKind::Tilde => "~",
                        AccentKind::Dot => "·",
                        AccentKind::Ddot => "¨",
                        AccentKind::Overline | AccentKind::Underline => "",
                    };
                    col()
                        .align(Align::Center)
                        .child(
                            text(glyph)
                                .font(TextStyle {
                                    size: (ctx.font_size * 0.65).max(8.0),
                                    line_height: (ctx.font_size * 0.55).max(8.0),
                                    ..k.ty.body
                                })
                                .color(ctx.color),
                        )
                        .child(inner)
                }
            }
        }
        MathNode::Matrix { kind, rows } => {
            let cell_ctx = ctx.scaled(if ctx.display_mode { 0.92 } else { 0.82 });
            let mut grid = col().gap(4.0);
            for r_cells in rows {
                let mut r_el = row().center_y().gap(12.0);
                for cell in r_cells {
                    r_el = r_el.child(render_nodes(cell, cell_ctx, k));
                }
                grid = grid.child(r_el);
            }
            match kind {
                MatrixKind::Plain | MatrixKind::Aligned => grid.px(4.0),
                MatrixKind::Bracket => row()
                    .center_y()
                    .child(
                        col()
                            .h_full()
                            .w(4.0)
                            .border_sides([1.2, 0.0, 1.2, 1.2], ctx.color),
                    )
                    .child(grid.px(6.0).py(2.0))
                    .child(
                        col()
                            .h_full()
                            .w(4.0)
                            .border_sides([1.2, 1.2, 1.2, 0.0], ctx.color),
                    ),
                MatrixKind::Pipe => row()
                    .center_y()
                    .child(col().h_full().w(1.2).fill(ctx.color))
                    .child(grid.px(6.0).py(2.0))
                    .child(col().h_full().w(1.2).fill(ctx.color)),
                MatrixKind::DoublePipe => row()
                    .center_y()
                    .child(
                        row()
                            .h_full()
                            .gap(2.0)
                            .child(col().h_full().w(1.0).fill(ctx.color))
                            .child(col().h_full().w(1.0).fill(ctx.color)),
                    )
                    .child(grid.px(6.0).py(2.0))
                    .child(
                        row()
                            .h_full()
                            .gap(2.0)
                            .child(col().h_full().w(1.0).fill(ctx.color))
                            .child(col().h_full().w(1.0).fill(ctx.color)),
                    ),
                MatrixKind::Paren => row()
                    .center_y()
                    .child(
                        text("(")
                            .font(TextStyle {
                                size: ctx.font_size * 1.45,
                                line_height: (ctx.font_size * 1.5).ceil(),
                                ..k.ty.body
                            })
                            .color(ctx.color),
                    )
                    .child(grid.px(5.0).py(2.0))
                    .child(
                        text(")")
                            .font(TextStyle {
                                size: ctx.font_size * 1.45,
                                line_height: (ctx.font_size * 1.5).ceil(),
                                ..k.ty.body
                            })
                            .color(ctx.color),
                    ),
                MatrixKind::Brace => row()
                    .center_y()
                    .child(
                        text("{")
                            .font(TextStyle {
                                size: ctx.font_size * 1.45,
                                line_height: (ctx.font_size * 1.5).ceil(),
                                ..k.ty.body
                            })
                            .color(ctx.color),
                    )
                    .child(grid.px(5.0).py(2.0))
                    .child(
                        text("}")
                            .font(TextStyle {
                                size: ctx.font_size * 1.45,
                                line_height: (ctx.font_size * 1.5).ceil(),
                                ..k.ty.body
                            })
                            .color(ctx.color),
                    ),
                MatrixKind::Cases => row()
                    .center_y()
                    .child(
                        text("{")
                            .font(TextStyle {
                                size: ctx.font_size * 1.55,
                                line_height: (ctx.font_size * 1.6).ceil(),
                                ..k.ty.body
                            })
                            .color(ctx.color),
                    )
                    .child(grid.px(6.0).py(2.0)),
            }
        }
        MathNode::Space(w) => el().w(*w).h(1.0),
        MathNode::Newline => el().w(0.0).h(0.0),
    }
}

pub(crate) fn normalize_tex_label(tex: &str) -> String {
    let trimmed = tex.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let mut out = String::with_capacity(trimmed.len());
    for (i, part) in trimmed.split_whitespace().enumerate() {
        if i > 0 {
            out.push(' ');
        }
        out.push_str(part);
    }
    out
}

pub(crate) fn estimate_math_block_height(line_count: usize, scale: f32) -> f32 {
    let base = 52.0 + line_count.saturating_sub(1) as f32 * 26.0;
    (base * scale).clamp(52.0, 320.0)
}

#[cfg(test)]
std::thread_local! {
    static MATH_DRAW_COUNT: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
pub(crate) fn reset_math_draw_count() {
    MATH_DRAW_COUNT.with(|c| c.set(0));
}

#[cfg(test)]
pub(crate) fn math_draw_count() -> usize {
    MATH_DRAW_COUNT.with(std::cell::Cell::get)
}

pub(crate) fn math_error_position(source: &str, byte_offset: usize) -> usize {
    let boundary = source.floor_char_boundary(byte_offset);
    source[..boundary].chars().count() + 1
}

pub(crate) fn render_math_block_drawing(
    block_id: u64,
    body: &str,
    lang: Language,
    k: &Kit,
) -> Result<El, MathError> {
    #[cfg(test)]
    MATH_DRAW_COUNT.with(|c| c.set(c.get() + 1));
    let trimmed = body.trim();
    if trimmed.is_empty() {
        let t = strings(lang);
        return Ok(row()
            .key(format!("math-empty-{block_id}"))
            .w_full()
            .px(16.0)
            .py(18.0)
            .center()
            .child(
                text(t.math_placeholder)
                    .font(k.ty.ui_compact)
                    .color(k.c.text_faint),
            ));
    }

    let parsed = parse_tex_cached(trimmed);
    let nodes = match parsed.as_ref() {
        Ok(nodes) => nodes,
        Err(err) => return Err(err.clone()),
    };
    let normalized = normalize_tex_label(trimmed);
    let ctx = RenderCtx {
        font_size: k.text_size(17.5),
        display_mode: true,
        font: MathFont::Default,
        color: k.c.text_base,
    };
    let rendered = render_nodes(nodes, ctx, k).a11y_hidden();
    let content = row().px(18.0).py(16.0).center().child(rendered);
    let scroller = col()
        .w_full()
        .max_w_full()
        .scroll(ScrollSpec {
            stick_bottom: false,
        })
        .scroll_x()
        .child(row().min_w_frac(1.0).center().child(content));
    let bar = ScrollBar::scroll_bar_styled(scroller, subtle_scrollbar_style(k).horizontal());
    Ok(crate::ui::accessible_image(
        bar.key(format!("math-drawing-{block_id}")),
        normalized,
    ))
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn render_math_memo<V: Hash>(
    memo_key: String,
    block_id: u64,
    body: &str,
    lang: Language,
    k: &Kit,
    content_version: V,
) -> El {
    let preset = crate::settings::ThemePreset::from_kit(k);
    memo(
        memo_key,
        (content_version, preset, k.text_scale().to_bits(), lang),
        || match render_math_block_drawing(block_id, body, lang, k) {
            Ok(math_el) => col().w_full().child(math_el),
            Err(err) => render_math_error_fallback(block_id, body, &err, lang, k),
        },
    )
}

pub(crate) fn render_math_error_fallback(
    block_id: u64,
    body: &str,
    err: &MathError,
    lang: Language,
    k: &Kit,
) -> El {
    let t = strings(lang);
    let c = &k.c;
    let border = c.danger.border;
    let bg = k.alpha(c.danger.bg, if k.dark { 0.45 } else { 0.75 });
    let pos = math_error_position(body.trim(), err.offset);
    let summary = crate::i18n::math_error_summary(lang, pos);
    let a11y_label = crate::i18n::inline_math_error_description(lang, pos, &err.message);
    let mut banner = col()
        .key(format!("math-error-{block_id}"))
        .label(a11y_label)
        .w_full()
        .px(12.0)
        .py(8.0)
        .gap(2.0)
        .fill(bg)
        .border_sides([0.0, 0.0, 0.5, 0.0], border)
        .child(
            text(summary)
                .font(crate::ui::scaled_text_style(k, 12.0, 600.0, 17.0))
                .color(c.danger.fg)
                .wrap()
                .wrap_anywhere()
                .w_full(),
        )
        .child(
            text(t.math_error_hint.to_owned())
                .font(crate::ui::scaled_text_style(k, 11.5, 400.0, 16.0))
                .color(c.text_muted)
                .wrap()
                .wrap_anywhere()
                .w_full(),
        );
    if !err.message.trim().is_empty() {
        banner = banner.child(
            text(err.message.clone())
                .font(crate::ui::scaled_text_style(k, 11.5, 400.0, 16.0))
                .color(c.text_faint)
                .wrap()
                .wrap_anywhere()
                .w_full(),
        );
    }
    col().w_full().child(crate::ui::alert_banner(banner)).child(
        row().w_full().px(14.0).py(12.0).child(
            text(body.to_owned())
                .font(TextStyle {
                    size: k.text_size(13.0),
                    line_height: k.text_size(20.0),
                    ..k.ty.mono
                })
                .color(c.text_muted)
                .wrap()
                .wrap_anywhere()
                .w_full(),
        ),
    )
}

const INLINE_TEX_PARSE_CACHE_CAP: usize = 512;

type CachedParseResult = Arc<Result<Vec<MathNode>, MathError>>;

struct InlineTexParseCache {
    clock: u64,
    entries: HashMap<String, (u64, CachedParseResult)>,
}

impl InlineTexParseCache {
    fn new() -> Self {
        Self {
            clock: 0,
            entries: HashMap::new(),
        }
    }

    fn get_or_parse(&mut self, trimmed: &str) -> CachedParseResult {
        self.clock = self.clock.wrapping_add(1);
        let tick = self.clock;
        if let Some((last_used, cached)) = self.entries.get_mut(trimmed) {
            *last_used = tick;
            return Arc::clone(cached);
        }

        let parsed = Arc::new(parse_tex(trimmed));
        if self.entries.len() >= INLINE_TEX_PARSE_CACHE_CAP
            && let Some(evict_key) = self
                .entries
                .iter()
                .min_by_key(|(_, (used, _))| *used)
                .map(|(k, _)| k.clone())
        {
            self.entries.remove(&evict_key);
        }
        self.entries
            .insert(trimmed.to_owned(), (tick, Arc::clone(&parsed)));
        parsed
    }

    #[cfg(test)]
    fn clear(&mut self) {
        self.entries.clear();
        self.clock = 0;
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.entries.len()
    }
}

thread_local! {
    static INLINE_TEX_PARSE_CACHE: RefCell<InlineTexParseCache> =
        RefCell::new(InlineTexParseCache::new());
}

pub(crate) fn parse_tex_cached(trimmed: &str) -> CachedParseResult {
    INLINE_TEX_PARSE_CACHE.with(|cache| cache.borrow_mut().get_or_parse(trimmed))
}

#[cfg(test)]
pub(crate) fn clear_inline_tex_parse_cache_on_current_thread() {
    INLINE_TEX_PARSE_CACHE.with(|cache| cache.borrow_mut().clear());
}

#[cfg(test)]
pub(crate) fn inline_tex_parse_cache_len_on_current_thread() -> usize {
    INLINE_TEX_PARSE_CACHE.with(|cache| cache.borrow().len())
}

fn color_bits(c: Color) -> (u32, u32, u32, u32) {
    (c.r.to_bits(), c.g.to_bits(), c.b.to_bits(), c.a.to_bits())
}

pub(crate) fn render_inline_math_memo(
    memo_key: String,
    tex: &str,
    font_size: f32,
    text_color: Color,
    lang: Language,
    k: &Kit,
) -> El {
    let preset = crate::settings::ThemePreset::from_kit(k);
    memo(
        memo_key,
        (
            tex,
            font_size.to_bits(),
            color_bits(text_color),
            preset,
            k.text_scale().to_bits(),
            lang,
            rune::text::font_epoch(),
        ),
        || render_inline_math(tex, font_size, text_color, lang, k),
    )
}

pub(crate) fn render_inline_math(
    tex: &str,
    font_size: f32,
    text_color: Color,
    lang: Language,
    k: &Kit,
) -> El {
    let trimmed = tex.trim();
    let parsed = parse_tex_cached(trimmed);
    match parsed.as_ref() {
        Ok(nodes) => {
            let ctx = RenderCtx {
                font_size,
                display_mode: false,
                font: MathFont::Default,
                color: text_color,
            };
            let normalized = normalize_tex_label(trimmed);
            crate::ui::accessible_image(
                row()
                    .px(2.0)
                    .center_y()
                    .self_center()
                    .child(render_nodes(nodes, ctx, k).a11y_hidden()),
                normalized,
            )
        }
        Err(err) => {
            let c = &k.c;
            let bg = k.alpha(c.danger.bg, if k.dark { 0.50 } else { 0.80 });
            let border = c.danger.border;
            let raw = format!("${tex}$");
            let pos = math_error_position(trimmed, err.offset);
            let localized_desc =
                crate::i18n::inline_math_error_description(lang, pos, &err.message);
            let a11y_label = format!("{raw}: {localized_desc}");
            let chip = row()
                .px(4.0)
                .py(1.0)
                .radius(4.0)
                .fill(bg)
                .border(0.75, border)
                .focusable(true)
                .role("status")
                .label(a11y_label)
                .description(localized_desc.clone())
                .help(localized_desc)
                .child(
                    text(raw)
                        .font(TextStyle {
                            size: (font_size * 0.90).max(11.0),
                            line_height: (font_size * 1.25).ceil(),
                            ..k.ty.mono
                        })
                        .color(c.danger.fg)
                        .a11y_hidden(),
                );
            k.focus_ring(chip, 2.0, 2.0)
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum RichInlineToken {
    Text {
        start: usize,
        end: usize,
    },
    InlineMath {
        start: usize,
        end: usize,
        tex: String,
    },
    FootnoteRef {
        start: usize,
        end: usize,
        label: String,
    },
}

fn build_code_mark_intervals(marks: &[MarkRange], len: usize) -> Vec<(usize, usize)> {
    let mut intervals: Vec<(usize, usize)> = Vec::new();
    let mut sorted = true;
    let mut prev_start = 0usize;
    for m in marks {
        if matches!(m.mark, Mark::Code) {
            let s = m.start.min(len);
            let e = m.end.min(len);
            if s < e {
                if !intervals.is_empty() && s < prev_start {
                    sorted = false;
                }
                prev_start = s;
                intervals.push((s, e));
            }
        }
    }
    if intervals.len() <= 1 {
        return intervals;
    }
    if !sorted {
        intervals.sort_unstable_by_key(|&(s, e)| (s, e));
    }
    let mut write = 0usize;
    for read in 1..intervals.len() {
        let (s, e) = intervals[read];
        if s <= intervals[write].1 {
            if e > intervals[write].1 {
                intervals[write].1 = e;
            }
        } else {
            write += 1;
            intervals[write] = (s, e);
        }
    }
    intervals.truncate(write + 1);
    intervals
}

#[inline]
fn advance_code_cursor(
    intervals: &[(usize, usize)],
    cursor: &mut usize,
    offset: usize,
) -> Option<usize> {
    while *cursor < intervals.len() && intervals[*cursor].1 <= offset {
        *cursor += 1;
    }
    if *cursor < intervals.len() && intervals[*cursor].0 <= offset {
        Some(intervals[*cursor].1)
    } else {
        None
    }
}

#[inline]
fn in_code_intervals_from(
    intervals: &[(usize, usize)],
    start_cursor: usize,
    offset: usize,
) -> bool {
    let slice = &intervals[start_cursor..];
    if slice.is_empty() {
        return false;
    }
    let idx = slice.partition_point(|&(_, e)| e <= offset);
    idx < slice.len() && slice[idx].0 <= offset
}

/// Scans an unfocused rich block's text for `$...$` inline math and `[^label]` footnote
/// references, skipping any ranges covered by `Mark::Code`. Returns `None` if neither is found
/// so callers can take the zero-overhead plain/rich text fast path.
pub(crate) fn scan_rich_inline_tokens(
    text: &str,
    marks: &[MarkRange],
) -> Option<Vec<RichInlineToken>> {
    if !text.contains('$') && !text.contains("[^") {
        return None;
    }

    let bytes = text.as_bytes();
    let len = bytes.len();
    let code_intervals = build_code_mark_intervals(marks, len);
    let mut code_cursor = 0usize;
    let mut no_closing_dollar_before = 0usize;
    let mut tokens = Vec::new();
    let mut has_special = false;
    let mut text_start = 0usize;
    let mut i = 0usize;

    while i < len {
        if let Some(code_end) = advance_code_cursor(&code_intervals, &mut code_cursor, i) {
            let next = text.ceil_char_boundary(code_end);
            i = if next > i {
                next
            } else {
                i + text[i..].chars().next().map_or(1, char::len_utf8)
            };
            continue;
        }

        // Check for footnote reference `[^label]`
        if bytes[i] == b'[' && i + 2 < len && bytes[i + 1] == b'^' {
            let label_start = i + 2;
            let mut j = label_start;
            let mut valid = true;
            while j < len && bytes[j] != b']' {
                if bytes[j].is_ascii_whitespace() || bytes[j] == b'[' {
                    valid = false;
                    break;
                }
                j += 1;
            }
            if valid
                && j > label_start
                && j < len
                && bytes[j] == b']'
                && !in_code_intervals_from(&code_intervals, code_cursor, j)
            {
                if text_start < i {
                    tokens.push(RichInlineToken::Text {
                        start: text_start,
                        end: i,
                    });
                }
                tokens.push(RichInlineToken::FootnoteRef {
                    start: i,
                    end: j + 1,
                    label: text[label_start..j].to_owned(),
                });
                has_special = true;
                i = j + 1;
                text_start = i;
                continue;
            }
        }

        // Check for inline math `$...$` (not escaped `\$` and not `$$`)
        if i >= no_closing_dollar_before
            && bytes[i] == b'$'
            && (i == 0 || bytes[i - 1] != b'\\')
            && (i + 1 < len && bytes[i + 1] != b'$')
            && !bytes[i + 1].is_ascii_whitespace()
        {
            let mut j = i + 1;
            let mut look_code_cursor = code_cursor;
            let mut found_end = None;
            while j < len {
                #[cfg(test)]
                SCAN_DOLLAR_LOOKAHEAD_STEPS.with(|c| c.set(c.get() + 1));

                if bytes[j] == b'\n' {
                    break;
                }
                if bytes[j] == b'$'
                    && bytes[j - 1] != b'\\'
                    && !bytes[j - 1].is_ascii_whitespace()
                    && advance_code_cursor(&code_intervals, &mut look_code_cursor, j).is_none()
                {
                    found_end = Some(j);
                    break;
                }
                j += 1;
            }
            if let Some(end_dollar) = found_end {
                let tex = &text[i + 1..end_dollar];
                if !tex.is_empty() {
                    if text_start < i {
                        tokens.push(RichInlineToken::Text {
                            start: text_start,
                            end: i,
                        });
                    }
                    tokens.push(RichInlineToken::InlineMath {
                        start: i,
                        end: end_dollar + 1,
                        tex: tex.to_owned(),
                    });
                    has_special = true;
                    i = end_dollar + 1;
                    text_start = i;
                    continue;
                }
            } else {
                // No valid closing `$` exists anywhere in `(i + 1)..j` on this line,
                // so no subsequent opening `$` before `j` can close on this line either.
                no_closing_dollar_before = j;
            }
        }

        i += text[i..].chars().next().map_or(1, char::len_utf8);
    }

    if !has_special {
        return None;
    }
    if text_start < len {
        tokens.push(RichInlineToken::Text {
            start: text_start,
            end: len,
        });
    }
    Some(tokens)
}

fn mathml_font_attrs(font: MathFont) -> &'static str {
    match font {
        MathFont::Default => "",
        MathFont::Roman => " mathvariant=\"normal\" class=\"mdx-math-rm\"",
        MathFont::Bold => " mathvariant=\"bold\" class=\"mdx-math-bold\"",
        MathFont::Italic => " mathvariant=\"italic\" class=\"mdx-math-italic\"",
        MathFont::Mono => " mathvariant=\"monospace\" class=\"mdx-math-mono\"",
        MathFont::Blackboard => " mathvariant=\"double-struck\"",
        MathFont::Calligraphic => " mathvariant=\"script\"",
    }
}

fn push_mathml_nodes(nodes: &[MathNode], font: MathFont, out: &mut String) {
    if nodes.iter().any(|n| matches!(n, MathNode::Newline)) {
        out.push_str("<mtable>");
        let mut line = Vec::new();
        for node in nodes {
            if matches!(node, MathNode::Newline) {
                out.push_str("<mtr><mtd>");
                for item in &line {
                    push_mathml_node(item, font, out);
                }
                out.push_str("</mtd></mtr>");
                line.clear();
            } else {
                line.push(node.clone());
            }
        }
        if !line.is_empty() {
            out.push_str("<mtr><mtd>");
            for item in &line {
                push_mathml_node(item, font, out);
            }
            out.push_str("</mtd></mtr>");
        }
        out.push_str("</mtable>");
        return;
    }

    for node in nodes {
        push_mathml_node(node, font, out);
    }
}

fn push_mathml_mrow(nodes: &[MathNode], font: MathFont, out: &mut String) {
    out.push_str("<mrow>");
    push_mathml_nodes(nodes, font, out);
    out.push_str("</mrow>");
}

fn push_mathml_node(node: &MathNode, font: MathFont, out: &mut String) {
    let attrs = mathml_font_attrs(font);
    match node {
        MathNode::Ident(s) => {
            let mapped: String = match font {
                MathFont::Blackboard => s.chars().map(map_blackboard_char).collect(),
                MathFont::Calligraphic => s.chars().map(map_calligraphic_char).collect(),
                _ => s.clone(),
            };
            out.push_str("<mi");
            out.push_str(attrs);
            out.push('>');
            out.push_str(&crate::export::escape_html(&mapped));
            out.push_str("</mi>");
        }
        MathNode::Number(n) => {
            out.push_str("<mn");
            out.push_str(attrs);
            out.push('>');
            out.push_str(&crate::export::escape_html(n));
            out.push_str("</mn>");
        }
        MathNode::Operator(op) => {
            out.push_str("<mo");
            out.push_str(attrs);
            out.push('>');
            out.push_str(&crate::export::escape_html(op));
            out.push_str("</mo>");
        }
        MathNode::Symbol(sym) => {
            out.push_str("<mi");
            out.push_str(attrs);
            out.push('>');
            out.push_str(&crate::export::escape_html(sym));
            out.push_str("</mi>");
        }
        MathNode::Text {
            font: text_font,
            content,
        } => {
            let text_attrs = mathml_font_attrs(*text_font);
            out.push_str("<mtext");
            out.push_str(text_attrs);
            out.push('>');
            out.push_str(&crate::export::escape_html(content));
            out.push_str("</mtext>");
        }
        MathNode::Styled {
            font: style_font,
            body,
        } => {
            out.push_str("<mrow");
            out.push_str(mathml_font_attrs(*style_font));
            out.push('>');
            push_mathml_nodes(body, *style_font, out);
            out.push_str("</mrow>");
        }
        MathNode::Group(inner) => {
            push_mathml_mrow(inner, font, out);
        }
        MathNode::Frac { num, den } => {
            out.push_str("<mfrac>");
            push_mathml_mrow(num, font, out);
            push_mathml_mrow(den, font, out);
            out.push_str("</mfrac>");
        }
        MathNode::Sqrt { index, radicand } => {
            if let Some(idx) = index {
                out.push_str("<mroot>");
                push_mathml_mrow(radicand, font, out);
                push_mathml_mrow(idx, font, out);
                out.push_str("</mroot>");
            } else {
                out.push_str("<msqrt>");
                push_mathml_nodes(radicand, font, out);
                out.push_str("</msqrt>");
            }
        }
        MathNode::Script { base, sub, sup } => match (sub, sup) {
            (Some(sub_nodes), Some(sup_nodes)) => {
                out.push_str("<msubsup>");
                push_mathml_node(base, font, out);
                push_mathml_mrow(sub_nodes, font, out);
                push_mathml_mrow(sup_nodes, font, out);
                out.push_str("</msubsup>");
            }
            (Some(sub_nodes), None) => {
                out.push_str("<msub>");
                push_mathml_node(base, font, out);
                push_mathml_mrow(sub_nodes, font, out);
                out.push_str("</msub>");
            }
            (None, Some(sup_nodes)) => {
                out.push_str("<msup>");
                push_mathml_node(base, font, out);
                push_mathml_mrow(sup_nodes, font, out);
                out.push_str("</msup>");
            }
            (None, None) => {
                push_mathml_node(base, font, out);
            }
        },
        MathNode::BigOp {
            symbol,
            lower,
            upper,
        } => {
            let escaped = crate::export::escape_html(symbol);
            let is_word = symbol.chars().all(|c| c.is_ascii_alphabetic());
            let op_html = if is_word {
                format!("<mo movablelimits=\"true\">{escaped}</mo>")
            } else {
                format!("<mo largeop=\"true\" movablelimits=\"true\">{escaped}</mo>")
            };
            match (lower, upper) {
                (Some(lo), Some(up)) => {
                    out.push_str("<munderover>");
                    out.push_str(&op_html);
                    push_mathml_mrow(lo, font, out);
                    push_mathml_mrow(up, font, out);
                    out.push_str("</munderover>");
                }
                (Some(lo), None) => {
                    out.push_str("<munder>");
                    out.push_str(&op_html);
                    push_mathml_mrow(lo, font, out);
                    out.push_str("</munder>");
                }
                (None, Some(up)) => {
                    out.push_str("<mover>");
                    out.push_str(&op_html);
                    push_mathml_mrow(up, font, out);
                    out.push_str("</mover>");
                }
                (None, None) => {
                    out.push_str(&op_html);
                }
            }
        }
        MathNode::Delimited { left, right, body } => {
            out.push_str("<mrow>");
            if !left.is_empty() {
                out.push_str("<mo stretchy=\"true\" fence=\"true\">");
                out.push_str(&crate::export::escape_html(left));
                out.push_str("</mo>");
            }
            push_mathml_nodes(body, font, out);
            if !right.is_empty() {
                out.push_str("<mo stretchy=\"true\" fence=\"true\">");
                out.push_str(&crate::export::escape_html(right));
                out.push_str("</mo>");
            }
            out.push_str("</mrow>");
        }
        MathNode::Accent { kind, body } => match kind {
            AccentKind::Underline => {
                out.push_str("<munder accentunder=\"true\">");
                push_mathml_mrow(body, font, out);
                out.push_str("<mo stretchy=\"true\">_</mo></munder>");
            }
            AccentKind::Overline => {
                out.push_str("<mover accent=\"true\">");
                push_mathml_mrow(body, font, out);
                out.push_str("<mo stretchy=\"true\">&#x00AF;</mo></mover>");
            }
            AccentKind::Hat => {
                out.push_str("<mover accent=\"true\">");
                push_mathml_mrow(body, font, out);
                out.push_str("<mo>^</mo></mover>");
            }
            AccentKind::Bar => {
                out.push_str("<mover accent=\"true\">");
                push_mathml_mrow(body, font, out);
                out.push_str("<mo>&#x00AF;</mo></mover>");
            }
            AccentKind::Vec => {
                out.push_str("<mover accent=\"true\">");
                push_mathml_mrow(body, font, out);
                out.push_str("<mo>&#x2192;</mo></mover>");
            }
            AccentKind::Tilde => {
                out.push_str("<mover accent=\"true\">");
                push_mathml_mrow(body, font, out);
                out.push_str("<mo>~</mo></mover>");
            }
            AccentKind::Dot => {
                out.push_str("<mover accent=\"true\">");
                push_mathml_mrow(body, font, out);
                out.push_str("<mo>&#x02D9;</mo></mover>");
            }
            AccentKind::Ddot => {
                out.push_str("<mover accent=\"true\">");
                push_mathml_mrow(body, font, out);
                out.push_str("<mo>&#x00A8;</mo></mover>");
            }
        },
        MathNode::Matrix { kind, rows } => {
            let (open, close) = match kind {
                MatrixKind::Plain | MatrixKind::Aligned => (None, None),
                MatrixKind::Paren => (Some("("), Some(")")),
                MatrixKind::Bracket => (Some("["), Some("]")),
                MatrixKind::Brace => (Some("{"), Some("}")),
                MatrixKind::Pipe => (Some("|"), Some("|")),
                MatrixKind::DoublePipe => (Some("‖"), Some("‖")),
                MatrixKind::Cases => (Some("{"), None),
            };
            let wrapped = open.is_some() || close.is_some();
            if wrapped {
                out.push_str("<mrow>");
            }
            if let Some(delim) = open {
                out.push_str("<mo stretchy=\"true\" fence=\"true\">");
                out.push_str(&crate::export::escape_html(delim));
                out.push_str("</mo>");
            }
            out.push_str("<mtable>");
            for row_cells in rows {
                out.push_str("<mtr>");
                for cell in row_cells {
                    out.push_str("<mtd>");
                    push_mathml_nodes(cell, font, out);
                    out.push_str("</mtd>");
                }
                out.push_str("</mtr>");
            }
            out.push_str("</mtable>");
            if let Some(delim) = close {
                out.push_str("<mo stretchy=\"true\" fence=\"true\">");
                out.push_str(&crate::export::escape_html(delim));
                out.push_str("</mo>");
            }
            if wrapped {
                out.push_str("</mrow>");
            }
        }
        MathNode::Space(w) => {
            let clamped = if w.is_finite() && *w > 0.0 {
                w.min(200.0)
            } else {
                0.0
            };
            let formatted = format!("{clamped:.2}");
            let trimmed = formatted.trim_end_matches('0').trim_end_matches('.');
            out.push_str("<mspace width=\"");
            out.push_str(trimmed);
            out.push_str("px\"></mspace>");
        }
        MathNode::Newline => {
            out.push_str("<mspace linebreak=\"newline\"></mspace>");
        }
    }
}

pub(crate) fn math_nodes_to_mathml(nodes: &[MathNode], display_mode: bool) -> String {
    let mut out = String::with_capacity(64 + nodes.len() * 16);
    if display_mode {
        out.push_str("<math display=\"block\">");
    } else {
        out.push_str("<math>");
    }
    push_mathml_nodes(nodes, MathFont::Default, &mut out);
    out.push_str("</math>");
    out
}

pub(crate) fn render_tex_to_mathml(tex: &str, display_mode: bool) -> Result<String, MathError> {
    let nodes = parse_tex(tex)?;
    Ok(math_nodes_to_mathml(&nodes, display_mode))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_common_latex_constructs() {
        let cases = [
            "E = mc^2",
            r"e^{i\pi} + 1 = 0",
            r"\frac{a + b}{c - d}",
            r"\sqrt[3]{x^2 + y^2}",
            r"\sum_{k=1}^{n} k^2 = \frac{n(n+1)(2n+1)}{6}",
            r"\int_0^\infty e^{-x^2}\,dx = \frac{\sqrt{\pi}}{2}",
            r"\lim_{x \to 0} \frac{\sin x}{x} = 1",
            r"\left( \frac{1}{2} \right)",
            r"\hat{x} + \vec{v} + \overline{z} + \mathbf{A} + \mathbb{R}",
            r"A = \begin{pmatrix} a & b \\ c & d \end{pmatrix}",
            r"f(x) = \begin{cases} 1 & x > 0 \\ 0 & x \le 0 \end{cases}",
            r"\text{energy } = \frac{1}{2} m v^2",
        ];
        for tex in cases {
            let parsed = parse_tex(tex);
            assert!(
                parsed.is_ok(),
                "expected valid LaTeX `{tex}` to parse, got: {parsed:?}"
            );
            assert!(
                !parsed.unwrap().is_empty(),
                "expected non-empty AST for `{tex}`"
            );
        }
    }

    #[test]
    fn invalid_latex_returns_err_without_panicking() {
        let bad_cases = [
            r"\frac{1}{2",
            r"\frac{1}",
            r"\sqrt{",
            r"\begin{pmatrix} a & b \end{bmatrix}",
            r"\begin{pmatrix} a & b",
            r"\left( x + 1",
            r"x^{2",
            r"{unclosed",
        ];
        for tex in bad_cases {
            let res = parse_tex(tex);
            assert!(
                res.is_err(),
                "expected invalid LaTeX `{tex}` to return Err, got: {res:?}"
            );
        }
    }

    #[test]
    fn scan_rich_inline_tokens_extracts_math_and_footnotes_and_skips_code() {
        assert_eq!(scan_rich_inline_tokens("Plain paragraph text.", &[]), None);

        let text = "Formula $E = mc^2$ with note[^1] and `$code$` plus \\$5.";
        let code_start = text.find("$code$").unwrap();
        let code_marks = [MarkRange::new(code_start..code_start + 6, Mark::Code)];
        let tokens = scan_rich_inline_tokens(text, &code_marks).expect("should find tokens");

        assert!(tokens.iter().any(|t| matches!(
            t,
            RichInlineToken::InlineMath { tex, .. } if tex == "E = mc^2"
        )));
        assert!(tokens.iter().any(|t| matches!(
            t,
            RichInlineToken::FootnoteRef { label, .. } if label == "1"
        )));
        assert!(!tokens.iter().any(|t| matches!(
            t,
            RichInlineToken::InlineMath { tex, .. } if tex == "code"
        )));
    }

    fn reference_scan_rich_inline_tokens(
        text: &str,
        marks: &[MarkRange],
    ) -> Option<Vec<RichInlineToken>> {
        fn ref_in_code(offset: usize, marks: &[MarkRange]) -> bool {
            marks
                .iter()
                .any(|m| matches!(m.mark, Mark::Code) && offset >= m.start && offset < m.end)
        }

        if !text.contains('$') && !text.contains("[^") {
            return None;
        }
        let bytes = text.as_bytes();
        let len = bytes.len();
        let mut tokens = Vec::new();
        let mut has_special = false;
        let mut text_start = 0usize;
        let mut i = 0usize;
        while i < len {
            if ref_in_code(i, marks) {
                i += text[i..].chars().next().map_or(1, char::len_utf8);
                continue;
            }
            if bytes[i] == b'[' && i + 2 < len && bytes[i + 1] == b'^' {
                let label_start = i + 2;
                let mut j = label_start;
                let mut valid = true;
                while j < len && bytes[j] != b']' {
                    if bytes[j].is_ascii_whitespace() || bytes[j] == b'[' {
                        valid = false;
                        break;
                    }
                    j += 1;
                }
                if valid && j > label_start && j < len && bytes[j] == b']' && !ref_in_code(j, marks)
                {
                    if text_start < i {
                        tokens.push(RichInlineToken::Text {
                            start: text_start,
                            end: i,
                        });
                    }
                    tokens.push(RichInlineToken::FootnoteRef {
                        start: i,
                        end: j + 1,
                        label: text[label_start..j].to_owned(),
                    });
                    has_special = true;
                    i = j + 1;
                    text_start = i;
                    continue;
                }
            }
            if bytes[i] == b'$'
                && (i == 0 || bytes[i - 1] != b'\\')
                && (i + 1 < len && bytes[i + 1] != b'$')
                && !bytes[i + 1].is_ascii_whitespace()
            {
                let mut j = i + 1;
                let mut found_end = None;
                while j < len {
                    if bytes[j] == b'\n' {
                        break;
                    }
                    if bytes[j] == b'$'
                        && bytes[j - 1] != b'\\'
                        && !bytes[j - 1].is_ascii_whitespace()
                        && !ref_in_code(j, marks)
                    {
                        found_end = Some(j);
                        break;
                    }
                    j += 1;
                }
                if let Some(end_dollar) = found_end {
                    let tex = &text[i + 1..end_dollar];
                    if !tex.is_empty() {
                        if text_start < i {
                            tokens.push(RichInlineToken::Text {
                                start: text_start,
                                end: i,
                            });
                        }
                        tokens.push(RichInlineToken::InlineMath {
                            start: i,
                            end: end_dollar + 1,
                            tex: tex.to_owned(),
                        });
                        has_special = true;
                        i = end_dollar + 1;
                        text_start = i;
                        continue;
                    }
                }
            }
            i += text[i..].chars().next().map_or(1, char::len_utf8);
        }
        if !has_special {
            return None;
        }
        if text_start < len {
            tokens.push(RichInlineToken::Text {
                start: text_start,
                end: len,
            });
        }
        Some(tokens)
    }

    #[test]
    fn scan_rich_inline_tokens_matches_reference_across_edge_cases() {
        let cases: Vec<(&str, Vec<MarkRange>)> = vec![
            ("No math or footnote here.", vec![]),
            ("Escaped \\$5 and \\$10 only.", vec![]),
            ("Display $$x^2 + y^2$$ is skipped.", vec![]),
            ("Spaces $ x $ and $x $ and $ x$ are skipped.", vec![]),
            ("Currency $10 and $20 and $30 unclosed.", vec![]),
            (
                "Line1 $10 and $20\nLine2 $a+b$ and $30\nLine3 [^fn1]",
                vec![],
            ),
            (
                "Adjacent $a$$b$ and [^1][^two] and [^bad label] and [^a[b] and [^].",
                vec![],
            ),
            ("Escaped end $a \\$ b$ ok.", vec![]),
            (
                "UTF-8 公式 $α + β$ 与代码 $code$ 和注释[^注1] 以及 $10 和 $20",
                vec![MarkRange::new(
                    "UTF-8 公式 $α + β$ 与代码 ".len().."UTF-8 公式 $α + β$ 与代码 $code$".len(),
                    Mark::Code,
                )],
            ),
            (
                // Unsorted and overlapping code marks, including one covering only closing `$` or `]`.
                "A $x$ B $y$ C [^1] D $z$",
                vec![
                    MarkRange::new(17..18, Mark::Code), // closing `]` of [^1]
                    MarkRange::new(8..10, Mark::Code),  // `$y`
                    MarkRange::new(9..11, Mark::Code),  // `y$` overlapping
                    MarkRange::new(2..3, Mark::Bold),   // non-code mark
                ],
            ),
        ];

        for (text, marks) in &cases {
            let expected = reference_scan_rich_inline_tokens(text, marks);
            let actual = scan_rich_inline_tokens(text, marks);
            assert_eq!(
                actual, expected,
                "mismatch for input {text:?} with marks {marks:?}"
            );
        }
    }

    #[test]
    fn scan_rich_inline_tokens_unclosed_dollars_and_code_marks_scale_linearly_regression() {
        let mut text = String::new();
        let mut marks = Vec::new();
        for i in 0..500 {
            if i < 200 {
                let start = text.len();
                text.push_str("code_span");
                let end = text.len();
                marks.push(MarkRange::new(start..end, Mark::Code));
                text.push(' ');
            }
            text.push_str("$100 ");
        }

        reset_scan_dollar_lookahead_steps_on_current_thread();
        let tokens = scan_rich_inline_tokens(&text, &marks);
        let steps = scan_dollar_lookahead_steps_on_current_thread();
        assert_eq!(tokens, None);
        assert!(
            steps <= text.len(),
            "dollar lookahead must be linear (visited {steps} steps for {} bytes)",
            text.len()
        );

        // Multi-line unclosed dollars plus valid math on the final line.
        let mut multiline = String::new();
        for line in 0..10 {
            for _ in 0..50 {
                multiline.push_str("$42 ");
            }
            if line == 9 {
                multiline.push_str("\nfinal $x^2 + 1$ end");
            } else {
                multiline.push('\n');
            }
        }
        reset_scan_dollar_lookahead_steps_on_current_thread();
        let tokens = scan_rich_inline_tokens(&multiline, &[]).expect("should find final math");
        let steps = scan_dollar_lookahead_steps_on_current_thread();
        assert!(tokens.iter().any(|t| matches!(
            t,
            RichInlineToken::InlineMath { tex, .. } if tex == "x^2 + 1"
        )));
        assert!(
            steps <= multiline.len(),
            "multi-line dollar lookahead must be linear (visited {steps} steps for {} bytes)",
            multiline.len()
        );
    }

    #[test]
    fn inline_tex_parse_cache_reuses_results_and_stays_bounded() {
        clear_inline_tex_parse_cache_on_current_thread();
        reset_parse_tex_call_count_on_current_thread();

        let first_ok = parse_tex_cached("E = mc^2");
        let second_ok = parse_tex_cached("E = mc^2");
        assert_eq!(parse_tex_call_count_on_current_thread(), 1);
        assert_eq!(first_ok.as_ref(), second_ok.as_ref());
        assert!(first_ok.is_ok());

        let first_err = parse_tex_cached(r"\frac{1");
        let second_err = parse_tex_cached(r"\frac{1");
        assert_eq!(parse_tex_call_count_on_current_thread(), 2);
        assert_eq!(first_err.as_ref(), second_err.as_ref());
        assert!(first_err.is_err());

        // Exceeding capacity must evict and remain strictly bounded.
        for i in 0..(INLINE_TEX_PARSE_CACHE_CAP + 64) {
            let expr = format!("x_{{{i}}} + {i}");
            let _ = parse_tex_cached(&expr);
        }
        assert!(
            inline_tex_parse_cache_len_on_current_thread() <= INLINE_TEX_PARSE_CACHE_CAP,
            "inline TeX parse cache exceeded capacity bound"
        );
    }

    #[test]
    fn normalize_tex_label_collapses_whitespace_in_single_pass() {
        assert_eq!(normalize_tex_label(""), "");
        assert_eq!(normalize_tex_label("   \t\n  "), "");
        assert_eq!(normalize_tex_label("E = mc^2"), "E = mc^2");
        assert_eq!(
            normalize_tex_label("  \\frac{1}{2}\n\t +   x^2  "),
            "\\frac{1}{2} + x^2"
        );
    }

    #[test]
    fn render_math_block_drawing_reuses_parse_tex_cache() {
        clear_inline_tex_parse_cache_on_current_thread();
        reset_parse_tex_call_count_on_current_thread();

        let k = Kit::neutral(false);
        let body = "  \\sum_{i=1}^{n} i^2 = \\frac{n(n+1)(2n+1)}{6}  ";
        assert!(render_math_block_drawing(1, body, Language::En, &k).is_ok());
        assert!(render_math_block_drawing(1, body, Language::En, &k).is_ok());
        assert_eq!(
            parse_tex_call_count_on_current_thread(),
            1,
            "display math rendering should reuse parse_tex_cached for identical expressions"
        );
    }

    #[test]
    fn deeply_nested_latex_returns_err_without_stack_overflow() {
        let depth = 50_000;
        let nested_braces = format!("{}{}{}", "{".repeat(depth), "x", "}".repeat(depth));
        let err = parse_tex(&nested_braces).expect_err("deeply nested braces must error");
        assert!(err.message.contains("maximum nesting depth"));

        let unclosed_braces = "{".repeat(depth);
        let err = parse_tex(&unclosed_braces).expect_err("unbalanced opening braces must error");
        assert!(err.message.contains("maximum nesting depth"));

        let nested_frac = format!(
            "{}{}{}",
            r"\frac{1}{".repeat(15_000),
            "x",
            "}".repeat(15_000)
        );
        let err = parse_tex(&nested_frac).expect_err("deeply nested frac must error");
        assert!(err.message.contains("maximum nesting depth"));

        let nested_sqrt_opt = format!(
            "{}{}{}",
            r"\sqrt[".repeat(1_000),
            "x",
            r"]{y}".repeat(1_000)
        );
        let err = parse_tex(&nested_sqrt_opt).expect_err("deeply nested sqrt index must error");
        assert!(err.message.contains("maximum nesting depth"));

        let nested_left_right = format!(
            "{}{}{}",
            r"\left(".repeat(1_000),
            "x",
            r"\right)".repeat(1_000)
        );
        let err = parse_tex(&nested_left_right).expect_err("deeply nested left/right must error");
        assert!(err.message.contains("maximum nesting depth"));

        let nested_sup = format!("{}{}{}", "x^{".repeat(1_000), "x", "}".repeat(1_000));
        let err = parse_tex(&nested_sup).expect_err("deeply nested superscript must error");
        assert!(err.message.contains("maximum nesting depth"));

        let nested_sub = format!("{}{}{}", "x_{".repeat(1_000), "x", "}".repeat(1_000));
        let err = parse_tex(&nested_sub).expect_err("deeply nested subscript must error");
        assert!(err.message.contains("maximum nesting depth"));

        let nested_matrix = format!(
            "{}{}{}",
            r"\begin{matrix}".repeat(1_000),
            "x",
            r"\end{matrix}".repeat(1_000)
        );
        let err = parse_tex(&nested_matrix).expect_err("deeply nested matrix must error");
        assert!(err.message.contains("maximum nesting depth"));

        let chained_hat = format!("{}x", r"\hat ".repeat(1_000));
        let err = parse_tex(&chained_hat).expect_err("chained non-braced \\hat must error");
        assert!(err.message.contains("maximum nesting depth"));

        let chained_sqrt = format!("{}x", r"\sqrt ".repeat(1_000));
        let err = parse_tex(&chained_sqrt).expect_err("chained non-braced \\sqrt must error");
        assert!(err.message.contains("maximum nesting depth"));

        clear_inline_tex_parse_cache_on_current_thread();
        let cached = parse_tex_cached(&nested_braces);
        assert!(cached.is_err());
    }

    #[test]
    fn valid_multi_level_latex_still_parses_within_depth_limit() {
        let valid_cases = [
            r"\frac{1}{1 + \frac{1}{1 + \frac{1}{1 + \frac{1}{x}}}}",
            r"\sqrt[\sqrt[3]{x + 1}]{\frac{a^{b^{c}}}{d_{e_{f}}}}",
            r"\left(\left(\left(\left(x + 1\right)\right)\right)\right)",
            r"\begin{pmatrix}\begin{bmatrix}a & b \\ c & d\end{bmatrix} & \frac{1}{2}\end{pmatrix}",
            r"\hat{\vec{\overline{\mathbf{x}}}}",
        ];
        for tex in valid_cases {
            let parsed = parse_tex(tex);
            assert!(
                parsed.is_ok(),
                "expected valid multi-level LaTeX `{tex}` to parse, got: {parsed:?}"
            );
        }
    }

    #[test]
    fn math_nodes_to_mathml_covers_all_variants_and_modes() {
        let nodes = vec![
            MathNode::Ident("x".to_owned()),
            MathNode::Number("42".to_owned()),
            MathNode::Operator("+".to_owned()),
            MathNode::Symbol("α".to_owned()),
            MathNode::Text {
                font: MathFont::Roman,
                content: "for all".to_owned(),
            },
            MathNode::Styled {
                font: MathFont::Blackboard,
                body: vec![MathNode::Ident("R".to_owned())],
            },
            MathNode::Styled {
                font: MathFont::Calligraphic,
                body: vec![MathNode::Ident("F".to_owned())],
            },
            MathNode::Styled {
                font: MathFont::Bold,
                body: vec![MathNode::Ident("v".to_owned())],
            },
            MathNode::Styled {
                font: MathFont::Italic,
                body: vec![MathNode::Ident("i".to_owned())],
            },
            MathNode::Styled {
                font: MathFont::Mono,
                body: vec![MathNode::Ident("m".to_owned())],
            },
            MathNode::Group(vec![MathNode::Ident("g".to_owned())]),
            MathNode::Frac {
                num: vec![MathNode::Ident("a".to_owned())],
                den: vec![MathNode::Ident("b".to_owned())],
            },
            MathNode::Sqrt {
                index: None,
                radicand: vec![MathNode::Ident("y".to_owned())],
            },
            MathNode::Sqrt {
                index: Some(vec![MathNode::Number("3".to_owned())]),
                radicand: vec![MathNode::Ident("z".to_owned())],
            },
            MathNode::Script {
                base: Box::new(MathNode::Ident("x".to_owned())),
                sub: Some(vec![MathNode::Number("1".to_owned())]),
                sup: Some(vec![MathNode::Number("2".to_owned())]),
            },
            MathNode::Script {
                base: Box::new(MathNode::Ident("a".to_owned())),
                sub: Some(vec![MathNode::Ident("i".to_owned())]),
                sup: None,
            },
            MathNode::Script {
                base: Box::new(MathNode::Ident("e".to_owned())),
                sub: None,
                sup: Some(vec![MathNode::Ident("x".to_owned())]),
            },
            MathNode::BigOp {
                symbol: "∑".to_owned(),
                lower: Some(vec![MathNode::Ident("i".to_owned())]),
                upper: Some(vec![MathNode::Ident("n".to_owned())]),
            },
            MathNode::BigOp {
                symbol: "lim".to_owned(),
                lower: Some(vec![MathNode::Ident("x".to_owned())]),
                upper: None,
            },
            MathNode::Delimited {
                left: "(".to_owned(),
                right: ")".to_owned(),
                body: vec![MathNode::Ident("t".to_owned())],
            },
            MathNode::Accent {
                kind: AccentKind::Hat,
                body: vec![MathNode::Ident("x".to_owned())],
            },
            MathNode::Accent {
                kind: AccentKind::Bar,
                body: vec![MathNode::Ident("x".to_owned())],
            },
            MathNode::Accent {
                kind: AccentKind::Overline,
                body: vec![MathNode::Ident("x".to_owned())],
            },
            MathNode::Accent {
                kind: AccentKind::Underline,
                body: vec![MathNode::Ident("x".to_owned())],
            },
            MathNode::Accent {
                kind: AccentKind::Vec,
                body: vec![MathNode::Ident("v".to_owned())],
            },
            MathNode::Accent {
                kind: AccentKind::Tilde,
                body: vec![MathNode::Ident("n".to_owned())],
            },
            MathNode::Accent {
                kind: AccentKind::Dot,
                body: vec![MathNode::Ident("q".to_owned())],
            },
            MathNode::Accent {
                kind: AccentKind::Ddot,
                body: vec![MathNode::Ident("q".to_owned())],
            },
            MathNode::Matrix {
                kind: MatrixKind::Paren,
                rows: vec![
                    vec![
                        vec![MathNode::Number("1".to_owned())],
                        vec![MathNode::Number("2".to_owned())],
                    ],
                    vec![
                        vec![MathNode::Number("3".to_owned())],
                        vec![MathNode::Number("4".to_owned())],
                    ],
                ],
            },
            MathNode::Matrix {
                kind: MatrixKind::Cases,
                rows: vec![vec![vec![MathNode::Number("0".to_owned())]]],
            },
            MathNode::Space(6.5),
        ];

        let inline = math_nodes_to_mathml(&nodes, false);
        assert!(inline.starts_with("<math>"));
        assert!(inline.ends_with("</math>"));
        assert!(inline.contains("<mi>x</mi>"));
        assert!(inline.contains("<mn>42</mn>"));
        assert!(inline.contains("<mo>+</mo>"));
        assert!(inline.contains("<mi>α</mi>"));
        assert!(
            inline.contains("<mtext mathvariant=\"normal\" class=\"mdx-math-rm\">for all</mtext>")
        );
        assert!(inline.contains("<mi mathvariant=\"double-struck\">ℝ</mi>"));
        assert!(inline.contains("<mi mathvariant=\"script\">ℱ</mi>"));
        assert!(inline.contains("<mi mathvariant=\"bold\" class=\"mdx-math-bold\">v</mi>"));
        assert!(inline.contains("<mi mathvariant=\"italic\" class=\"mdx-math-italic\">i</mi>"));
        assert!(inline.contains("<mi mathvariant=\"monospace\" class=\"mdx-math-mono\">m</mi>"));
        assert!(inline.contains("<mfrac><mrow><mi>a</mi></mrow><mrow><mi>b</mi></mrow></mfrac>"));
        assert!(inline.contains("<msqrt><mi>y</mi></msqrt>"));
        assert!(inline.contains("<mroot><mrow><mi>z</mi></mrow><mrow><mn>3</mn></mrow></mroot>"));
        assert!(inline.contains(
            "<msubsup><mi>x</mi><mrow><mn>1</mn></mrow><mrow><mn>2</mn></mrow></msubsup>"
        ));
        assert!(inline.contains("<msub><mi>a</mi><mrow><mi>i</mi></mrow></msub>"));
        assert!(inline.contains("<msup><mi>e</mi><mrow><mi>x</mi></mrow></msup>"));
        assert!(inline.contains("<munderover><mo largeop=\"true\" movablelimits=\"true\">∑</mo>"));
        assert!(inline.contains("<munder><mo movablelimits=\"true\">lim</mo>"));
        assert!(inline.contains("<mo stretchy=\"true\" fence=\"true\">(</mo><mi>t</mi><mo stretchy=\"true\" fence=\"true\">)</mo>"));
        assert!(
            inline.contains("<mover accent=\"true\"><mrow><mi>x</mi></mrow><mo>^</mo></mover>")
        );
        assert!(inline.contains("<munder accentunder=\"true\"><mrow><mi>x</mi></mrow><mo stretchy=\"true\">_</mo></munder>"));
        assert!(inline.contains("<mtable><mtr><mtd><mn>1</mn></mtd><mtd><mn>2</mn></mtd></mtr>"));
        assert!(inline.contains("<mspace width=\"6.5px\"></mspace>"));

        let block = math_nodes_to_mathml(
            &[
                MathNode::Ident("a".to_owned()),
                MathNode::Newline,
                MathNode::Ident("b".to_owned()),
            ],
            true,
        );
        assert!(block.starts_with("<math display=\"block\">"));
        assert!(block.contains(
            "<mtable><mtr><mtd><mi>a</mi></mtd></mtr><mtr><mtd><mi>b</mi></mtd></mtr></mtable>"
        ));
    }

    #[test]
    fn render_tex_to_mathml_escapes_html_and_propagates_parse_errors() {
        let safe = render_tex_to_mathml(r"\text{<script>alert('x') & 1 < 2</script>}", false)
            .expect("valid text math should serialize");
        assert!(!safe.contains("<script>"));
        assert!(safe.contains("&lt;script&gt;alert(&#39;x&#39;) &amp; 1 &lt; 2&lt;/script&gt;"));

        let err = render_tex_to_mathml(r"\frac{1}", true);
        assert!(err.is_err(), "malformed LaTeX must return Err");
    }
}

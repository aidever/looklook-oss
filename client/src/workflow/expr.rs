#![forbid(unsafe_code)]
//! 安全受限 CEL 子集求值器（零外部 FFI、零 unsafe、零 panic）。
//!
//! 支持工作流 `when` / `assert` 所需的确定性纯数据求值：
//! - 逻辑：`&&`、`||`、`!`、括号 `(...)`
//! - 比较：`==`、`!=`、`<`、`<=`、`>`、`>=`、`in`
//! - 字面量：布尔、整数、浮点、单/双引号字符串、`null`、数组 `[...]`
//! - 路径访问：`nodes.synthesize.output.issue_count`、`inputs.mode`
//! - 纯函数：`size(x)`、`contains(s, sub)`、`startsWith(s, p)`、`endsWith(s, sfx)`
//!
//! 硬性不变量：强制步数预算（`max_steps`）、递归深度上限（`max_depth`）、字符串长度上限，
//! 禁止任何 IO、网络、Shell 或可变状态，返回值仅为纯 JSON 数据。

use serde_json::Value;
use thiserror::Error;

#[derive(Debug, Clone, Copy)]
pub struct ExprLimits {
    pub max_steps: usize,
    pub max_depth: usize,
    pub max_expr_bytes: usize,
    pub max_string_bytes: usize,
    pub max_array_len: usize,
}

impl Default for ExprLimits {
    fn default() -> Self {
        Self {
            max_steps: 10_000,
            max_depth: 32,
            max_expr_bytes: 8 * 1024,
            max_string_bytes: 64 * 1024,
            max_array_len: 1024,
        }
    }
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum ExprError {
    #[error("表达式超过最大字节限制 ({0})")]
    TooLarge(usize),
    #[error("表达式求值超过步数预算 ({0})")]
    BudgetExceeded(usize),
    #[error("表达式嵌套深度超过上限 ({0})")]
    DepthExceeded(usize),
    #[error("词法错误 (位置 {pos}): {msg}")]
    Lex { pos: usize, msg: String },
    #[error("语法错误: {0}")]
    Parse(String),
    #[error("类型错误: {0}")]
    Type(String),
}

#[derive(Debug, Clone, PartialEq)]
enum Tok {
    Ident(String),
    Int(i64),
    Float(f64),
    Str(String),
    Bool(bool),
    Null,
    And,
    Or,
    Not,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    In,
    Dot,
    Comma,
    LParen,
    RParen,
    LBracket,
    RBracket,
}

fn tokenize(input: &str, limits: ExprLimits) -> Result<Vec<Tok>, ExprError> {
    if input.len() > limits.max_expr_bytes {
        return Err(ExprError::TooLarge(limits.max_expr_bytes));
    }
    let bytes = input.as_bytes();
    let mut i = 0;
    let mut out = Vec::new();
    while i < bytes.len() {
        let b = bytes[i];
        if b.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        match b {
            b'(' => { out.push(Tok::LParen); i += 1; }
            b')' => { out.push(Tok::RParen); i += 1; }
            b'[' => { out.push(Tok::LBracket); i += 1; }
            b']' => { out.push(Tok::RBracket); i += 1; }
            b'.' => { out.push(Tok::Dot); i += 1; }
            b',' => { out.push(Tok::Comma); i += 1; }
            b'&' if bytes.get(i + 1) == Some(&b'&') => { out.push(Tok::And); i += 2; }
            b'|' if bytes.get(i + 1) == Some(&b'|') => { out.push(Tok::Or); i += 2; }
            b'=' if bytes.get(i + 1) == Some(&b'=') => { out.push(Tok::Eq); i += 2; }
            b'!' if bytes.get(i + 1) == Some(&b'=') => { out.push(Tok::Ne); i += 2; }
            b'!' => { out.push(Tok::Not); i += 1; }
            b'<' if bytes.get(i + 1) == Some(&b'=') => { out.push(Tok::Le); i += 2; }
            b'<' => { out.push(Tok::Lt); i += 1; }
            b'>' if bytes.get(i + 1) == Some(&b'=') => { out.push(Tok::Ge); i += 2; }
            b'>' => { out.push(Tok::Gt); i += 1; }
            b'\'' | b'"' => {
                let quote = b;
                let start = i;
                i += 1;
                let mut s = String::new();
                let mut closed = false;
                while i < bytes.len() {
                    let c = bytes[i];
                    if c == b'\\' {
                        i += 1;
                        let Some(&esc) = bytes.get(i) else {
                            return Err(ExprError::Lex { pos: start, msg: "未闭合转义符".into() });
                        };
                        match esc {
                            b'n' => s.push('\n'),
                            b't' => s.push('\t'),
                            b'r' => s.push('\r'),
                            b'\\' => s.push('\\'),
                            b'\'' => s.push('\''),
                            b'"' => s.push('"'),
                            _ => {
                                return Err(ExprError::Lex {
                                    pos: i,
                                    msg: "不支持的字符串转义序列".into(),
                                });
                            }
                        }
                        i += 1;
                    } else if c == quote {
                        i += 1;
                        closed = true;
                        break;
                    } else {
                        let ch = input[i..].chars().next().ok_or_else(|| ExprError::Lex {
                            pos: i,
                            msg: "非法 UTF-8".into(),
                        })?;
                        s.push(ch);
                        i += ch.len_utf8();
                    }
                }
                if !closed {
                    return Err(ExprError::Lex { pos: start, msg: "字符串未闭合".into() });
                }
                out.push(Tok::Str(s));
            }
            b'0'..=b'9' | b'-' if b.is_ascii_digit() || bytes.get(i + 1).is_some_and(u8::is_ascii_digit) => {
                let start = i;
                if b == b'-' {
                    i += 1;
                }
                let mut is_float = false;
                while i < bytes.len() && (bytes[i].is_ascii_digit() || bytes[i] == b'.') {
                    if bytes[i] == b'.' {
                        if is_float {
                            break;
                        }
                        is_float = true;
                    }
                    i += 1;
                }
                let raw = &input[start..i];
                if is_float {
                    let v = raw.parse::<f64>().map_err(|_| ExprError::Lex { pos: start, msg: "非法浮点数".into() })?;
                    out.push(Tok::Float(v));
                } else {
                    let v = raw.parse::<i64>().map_err(|_| ExprError::Lex { pos: start, msg: "非法整数".into() })?;
                    out.push(Tok::Int(v));
                }
            }
            b'a'..=b'z' | b'A'..=b'Z' | b'_' => {
                let start = i;
                while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_' || bytes[i] == b'-') {
                    i += 1;
                }
                let word = &input[start..i];
                match word {
                    "true" => out.push(Tok::Bool(true)),
                    "false" => out.push(Tok::Bool(false)),
                    "null" => out.push(Tok::Null),
                    "in" => out.push(Tok::In),
                    other => out.push(Tok::Ident(other.to_string())),
                }
            }
            _ => {
                return Err(ExprError::Lex {
                    pos: i,
                    msg: format!("不支持的字符 '{}'", b as char),
                });
            }
        }
    }
    Ok(out)
}

struct Eval<'a> {
    toks: Vec<Tok>,
    pos: usize,
    ctx: &'a Value,
    limits: ExprLimits,
    steps: usize,
    depth: usize,
    skip_eval: bool,
}

impl<'a> Eval<'a> {
    fn tick(&mut self) -> Result<(), ExprError> {
        self.steps += 1;
        if self.steps > self.limits.max_steps {
            return Err(ExprError::BudgetExceeded(self.limits.max_steps));
        }
        Ok(())
    }

    fn enter(&mut self) -> Result<(), ExprError> {
        self.depth += 1;
        if self.depth > self.limits.max_depth {
            return Err(ExprError::DepthExceeded(self.limits.max_depth));
        }
        Ok(())
    }

    fn leave(&mut self) {
        self.depth = self.depth.saturating_sub(1);
    }

    fn peek(&self) -> Option<&Tok> {
        self.toks.get(self.pos)
    }

    fn next(&mut self) -> Option<Tok> {
        if self.pos < self.toks.len() {
            let t = self.toks[self.pos].clone();
            self.pos += 1;
            Some(t)
        } else {
            None
        }
    }

    fn parse_or(&mut self) -> Result<Value, ExprError> {
        self.enter()?;
        let mut left = self.parse_and()?;
        while self.peek() == Some(&Tok::Or) {
            self.tick()?;
            self.next();
            if self.skip_eval {
                let _ = self.parse_and()?;
                continue;
            }
            let lb = as_bool(&left)?;
            if lb {
                let prev = self.skip_eval;
                self.skip_eval = true;
                let res = self.parse_and();
                self.skip_eval = prev;
                res?;
                left = Value::Bool(true);
            } else {
                let right = self.parse_and()?;
                left = Value::Bool(as_bool(&right)?);
            }
        }
        self.leave();
        Ok(left)
    }

    fn parse_and(&mut self) -> Result<Value, ExprError> {
        self.enter()?;
        let mut left = self.parse_cmp()?;
        while self.peek() == Some(&Tok::And) {
            self.tick()?;
            self.next();
            if self.skip_eval {
                let _ = self.parse_cmp()?;
                continue;
            }
            let lb = as_bool(&left)?;
            if !lb {
                let prev = self.skip_eval;
                self.skip_eval = true;
                let res = self.parse_cmp();
                self.skip_eval = prev;
                res?;
                left = Value::Bool(false);
            } else {
                let right = self.parse_cmp()?;
                left = Value::Bool(as_bool(&right)?);
            }
        }
        self.leave();
        Ok(left)
    }

    fn parse_cmp(&mut self) -> Result<Value, ExprError> {
        self.enter()?;
        let left = self.parse_unary()?;
        let res = match self.peek() {
            Some(Tok::Eq) => {
                self.tick()?;
                self.next();
                let right = self.parse_unary()?;
                if self.skip_eval { Value::Bool(false) } else { Value::Bool(val_eq(&left, &right)) }
            }
            Some(Tok::Ne) => {
                self.tick()?;
                self.next();
                let right = self.parse_unary()?;
                if self.skip_eval { Value::Bool(false) } else { Value::Bool(!val_eq(&left, &right)) }
            }
            Some(Tok::Lt) => {
                self.tick()?;
                self.next();
                let right = self.parse_unary()?;
                if self.skip_eval { Value::Bool(false) } else { Value::Bool(val_cmp(&left, &right)? < 0) }
            }
            Some(Tok::Le) => {
                self.tick()?;
                self.next();
                let right = self.parse_unary()?;
                if self.skip_eval { Value::Bool(false) } else { Value::Bool(val_cmp(&left, &right)? <= 0) }
            }
            Some(Tok::Gt) => {
                self.tick()?;
                self.next();
                let right = self.parse_unary()?;
                if self.skip_eval { Value::Bool(false) } else { Value::Bool(val_cmp(&left, &right)? > 0) }
            }
            Some(Tok::Ge) => {
                self.tick()?;
                self.next();
                let right = self.parse_unary()?;
                if self.skip_eval { Value::Bool(false) } else { Value::Bool(val_cmp(&left, &right)? >= 0) }
            }
            Some(Tok::In) => {
                self.tick()?;
                self.next();
                let right = self.parse_unary()?;
                if self.skip_eval { Value::Bool(false) } else { Value::Bool(self.val_in(&left, &right)?) }
            }
            _ => left,
        };
        self.leave();
        Ok(res)
    }

    fn parse_unary(&mut self) -> Result<Value, ExprError> {
        self.enter()?;
        self.tick()?;
        let res = if self.peek() == Some(&Tok::Not) {
            self.next();
            let v = self.parse_unary()?;
            if self.skip_eval { Value::Bool(false) } else { Value::Bool(!as_bool(&v)?) }
        } else {
            self.parse_primary()?
        };
        self.leave();
        Ok(res)
    }

    fn parse_primary(&mut self) -> Result<Value, ExprError> {
        self.tick()?;
        match self.next() {
            Some(Tok::Bool(b)) => Ok(Value::Bool(b)),
            Some(Tok::Int(n)) => Ok(Value::Number(n.into())),
            Some(Tok::Float(f)) => serde_json::Number::from_f64(f)
                .map(Value::Number)
                .ok_or_else(|| ExprError::Type("非法浮点值 (NaN/Inf)".into())),
            Some(Tok::Str(s)) => Ok(Value::String(s)),
            Some(Tok::Null) => Ok(Value::Null),
            Some(Tok::LParen) => {
                let v = self.parse_or()?;
                if self.next() != Some(Tok::RParen) {
                    return Err(ExprError::Parse("缺少右括号 ')'".into()));
                }
                Ok(v)
            }
            Some(Tok::LBracket) => {
                let mut items = Vec::new();
                if self.peek() != Some(&Tok::RBracket) {
                    loop {
                        self.tick()?;
                        items.push(self.parse_or()?);
                        if self.peek() == Some(&Tok::Comma) {
                            self.next();
                        } else {
                            break;
                        }
                    }
                }
                if self.next() != Some(Tok::RBracket) {
                    return Err(ExprError::Parse("缺少右方括号 ']'".into()));
                }
                Ok(Value::Array(items))
            }
            Some(Tok::Ident(name)) => {
                if self.peek() == Some(&Tok::LParen) {
                    self.next();
                    let mut args = Vec::new();
                    if self.peek() != Some(&Tok::RParen) {
                        loop {
                            self.tick()?;
                            args.push(self.parse_or()?);
                            if self.peek() == Some(&Tok::Comma) {
                                self.next();
                            } else {
                                break;
                            }
                        }
                    }
                    if self.next() != Some(Tok::RParen) {
                        return Err(ExprError::Parse("函数调用缺少右括号 ')'".into()));
                    }
                    if self.skip_eval {
                        match self.eval_builtin(&name, &args) {
                            Ok(v) => Ok(v),
                            Err(ExprError::Type(_)) if args.iter().any(|a| a.is_null()) => Ok(Value::Null),
                            Err(e) => Err(e),
                        }
                    } else {
                        self.eval_builtin(&name, &args)
                    }
                } else {
                    let mut cur = self.ctx.get(&name).cloned().unwrap_or(Value::Null);
                    while self.peek() == Some(&Tok::Dot) {
                        self.tick()?;
                        self.next();
                        let Some(Tok::Ident(seg)) = self.next() else {
                            return Err(ExprError::Parse("点号后必须为属性名".into()));
                        };
                        cur = cur.get(&seg).cloned().unwrap_or(Value::Null);
                    }
                    Ok(cur)
                }
            }
            other => Err(ExprError::Parse(format!("意外符号: {other:?}"))),
        }
    }
}

fn as_bool(v: &Value) -> Result<bool, ExprError> {
    match v {
        Value::Bool(b) => Ok(*b),
        _ => Err(ExprError::Type(format!("期望布尔值，实际为 {v}"))),
    }
}

fn as_i128(v: &Value) -> Option<i128> {
    v.as_i64()
        .map(|n| n as i128)
        .or_else(|| v.as_u64().map(|n| n as i128))
}

fn as_f64(v: &Value) -> Option<f64> {
    v.as_f64().or_else(|| v.as_i64().map(|n| n as f64)).or_else(|| v.as_u64().map(|n| n as f64))
}

fn val_eq(a: &Value, b: &Value) -> bool {
    if let (Some(x), Some(y)) = (as_i128(a), as_i128(b)) {
        return x == y;
    }
    if let (Some(x), Some(y)) = (as_f64(a), as_f64(b)) {
        if x.is_nan() || y.is_nan() {
            return false;
        }
        x == y
    } else {
        a == b
    }
}

fn val_cmp(a: &Value, b: &Value) -> Result<i8, ExprError> {
    if let (Some(x), Some(y)) = (as_i128(a), as_i128(b)) {
        return Ok(match x.cmp(&y) {
            std::cmp::Ordering::Less => -1,
            std::cmp::Ordering::Equal => 0,
            std::cmp::Ordering::Greater => 1,
        });
    }
    if let (Some(x), Some(y)) = (as_f64(a), as_f64(b)) {
        if x.is_nan() || y.is_nan() {
            return Err(ExprError::Type("无法比较 NaN".into()));
        }
        return Ok(if x < y { -1 } else if x > y { 1 } else { 0 });
    }
    if let (Some(x), Some(y)) = (a.as_str(), b.as_str()) {
        return Ok(match x.cmp(y) {
            std::cmp::Ordering::Less => -1,
            std::cmp::Ordering::Equal => 0,
            std::cmp::Ordering::Greater => 1,
        });
    }
    Err(ExprError::Type(format!("无法比较 {a} 与 {b}")))
}

impl<'a> Eval<'a> {
    fn check_str_limit(&mut self, s: &str) -> Result<(), ExprError> {
        if s.len() > self.limits.max_string_bytes {
            return Err(ExprError::TooLarge(self.limits.max_string_bytes));
        }
        let chunks = (s.len() / 256).max(1);
        for _ in 0..chunks {
            self.tick()?;
        }
        Ok(())
    }

    fn val_in(&mut self, needle: &Value, haystack: &Value) -> Result<bool, ExprError> {
        match haystack {
            Value::Array(arr) => {
                if arr.len() > self.limits.max_array_len {
                    return Err(ExprError::TooLarge(self.limits.max_array_len));
                }
                for item in arr {
                    self.tick()?;
                    if val_eq(needle, item) {
                        return Ok(true);
                    }
                }
                Ok(false)
            }
            Value::Object(map) => {
                let k = needle.as_str().ok_or_else(|| ExprError::Type("in 对象键必须为字符串".into()))?;
                self.check_str_limit(k)?;
                Ok(map.contains_key(k))
            }
            Value::String(s) => {
                let sub = needle.as_str().ok_or_else(|| ExprError::Type("in 字符串左操作数必须为字符串".into()))?;
                self.check_str_limit(s)?;
                self.check_str_limit(sub)?;
                Ok(s.contains(sub))
            }
            _ => Err(ExprError::Type("in 右操作数必须为数组、对象或字符串".into())),
        }
    }

    fn eval_builtin(&mut self, name: &str, args: &[Value]) -> Result<Value, ExprError> {
        match name {
            "size" => {
                if args.len() != 1 {
                    return Err(ExprError::Parse("size() 需要 1 个参数".into()));
                }
                let n = match &args[0] {
                    Value::String(s) => {
                        self.check_str_limit(s)?;
                        s.chars().count()
                    }
                    Value::Array(a) => {
                        if a.len() > self.limits.max_array_len {
                            return Err(ExprError::TooLarge(self.limits.max_array_len));
                        }
                        a.len()
                    }
                    Value::Object(m) => m.len(),
                    Value::Null => 0,
                    _ => return Err(ExprError::Type("size() 仅支持字符串、数组、对象或 null".into())),
                };
                Ok(Value::Number((n as u64).into()))
            }
            "contains" => {
                if args.len() != 2 {
                    return Err(ExprError::Parse("contains() 需要 2 个参数".into()));
                }
                let s = args[0].as_str().ok_or_else(|| ExprError::Type("contains 第 1 参数须为字符串".into()))?;
                let sub = args[1].as_str().ok_or_else(|| ExprError::Type("contains 第 2 参数须为字符串".into()))?;
                self.check_str_limit(s)?;
                self.check_str_limit(sub)?;
                Ok(Value::Bool(s.contains(sub)))
            }
            "startsWith" => {
                if args.len() != 2 {
                    return Err(ExprError::Parse("startsWith() 需要 2 个参数".into()));
                }
                let s = args[0].as_str().ok_or_else(|| ExprError::Type("startsWith 第 1 参数须为字符串".into()))?;
                let p = args[1].as_str().ok_or_else(|| ExprError::Type("startsWith 第 2 参数须为字符串".into()))?;
                self.check_str_limit(s)?;
                self.check_str_limit(p)?;
                Ok(Value::Bool(s.starts_with(p)))
            }
            "endsWith" => {
                if args.len() != 2 {
                    return Err(ExprError::Parse("endsWith() 需要 2 个参数".into()));
                }
                let s = args[0].as_str().ok_or_else(|| ExprError::Type("endsWith 第 1 参数须为字符串".into()))?;
                let p = args[1].as_str().ok_or_else(|| ExprError::Type("endsWith 第 2 参数须为字符串".into()))?;
                self.check_str_limit(s)?;
                self.check_str_limit(p)?;
                Ok(Value::Bool(s.ends_with(p)))
            }
            other => Err(ExprError::Parse(format!("未知安全函数: {other}"))),
        }
    }
}

/// 在给定上下文与资源限额下求值 CEL 子集表达式。
pub fn eval_cel(expr: &str, ctx: &Value, limits: ExprLimits) -> Result<Value, ExprError> {
    let toks = tokenize(expr, limits)?;
    if toks.is_empty() {
        return Err(ExprError::Parse("空表达式".into()));
    }
    let mut ev = Eval {
        toks,
        pos: 0,
        ctx,
        limits,
        steps: 0,
        depth: 0,
        skip_eval: false,
    };
    let val = ev.parse_or()?;
    if ev.pos != ev.toks.len() {
        return Err(ExprError::Parse("表达式尾部存在多余符号".into()));
    }
    Ok(val)
}

/// 纯语法与预算预检（扫描至 EOF，不会在首个运行时类型错误处提前中止）。
pub fn validate_cel_syntax(expr: &str, limits: ExprLimits) -> Result<(), ExprError> {
    let toks = tokenize(expr, limits)?;
    if toks.is_empty() {
        return Err(ExprError::Parse("空表达式".into()));
    }
    let empty = Value::Null;
    let mut ev = Eval {
        toks,
        pos: 0,
        ctx: &empty,
        limits,
        steps: 0,
        depth: 0,
        skip_eval: true,
    };
    let _ = ev.parse_or()?;
    if ev.pos != ev.toks.len() {
        return Err(ExprError::Parse("表达式尾部存在多余符号".into()));
    }
    Ok(())
}

/// 断言并求值为布尔值（供 `when` / `assert` 使用）。
pub fn eval_bool(expr: &str, ctx: &Value, limits: ExprLimits) -> Result<bool, ExprError> {
    as_bool(&eval_cel(expr, ctx, limits)?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn evaluates_workflow_conditions() {
        let ctx = json!({
            "inputs": { "mode": "strict" },
            "nodes": {
                "synthesize": { "output": { "issue_count": 3, "tags": ["sec", "perf"] } },
                "human_gate": { "decision": "approved" }
            }
        });
        assert!(eval_bool(
            "nodes.synthesize.output.issue_count > 0 && nodes.human_gate.decision == 'approved'",
            &ctx,
            ExprLimits::default()
        ).unwrap());
        assert!(eval_bool(
            "inputs.mode in ['strict', 'fast'] && size(nodes.synthesize.output.tags) == 2",
            &ctx,
            ExprLimits::default()
        ).unwrap());
        assert!(!eval_bool("nodes.synthesize.output.issue_count == 0", &ctx, ExprLimits::default()).unwrap());
    }

    #[test]
    fn enforces_step_budget_and_depth_limits() {
        let ctx = json!({});
        let deep = "(".repeat(40) + "true" + &")".repeat(40);
        assert!(matches!(
            eval_bool(&deep, &ctx, ExprLimits::default()),
            Err(ExprError::DepthExceeded(32))
        ));
        let tight = ExprLimits { max_steps: 3, ..Default::default() };
        assert!(matches!(
            eval_bool("true && true && true && true", &ctx, tight),
            Err(ExprError::BudgetExceeded(3))
        ));
    }

    #[test]
    fn rejects_multibyte_escape_without_panic_and_short_circuits() {
        let ctx = json!({ "a": null });
        // SEC-06：未知多字节转义必须返回词法错误而非切片 panic
        assert!(matches!(
            eval_cel(r#""\中""#, &ctx, ExprLimits::default()),
            Err(ExprError::Lex { .. })
        ));
        // SEC-07：&& / || 必须短路，避免右侧类型错误
        assert!(!eval_bool("false && (a > 0)", &ctx, ExprLimits::default()).unwrap());
        assert!(eval_bool("true || (a > 0)", &ctx, ExprLimits::default()).unwrap());
        // SEC-08：validate_cel_syntax 必须扫描至 EOF 捕获尾部垃圾语法
        assert!(validate_cel_syntax("true && (1 == 1)", ExprLimits::default()).is_ok());
        assert!(validate_cel_syntax("true && ???", ExprLimits::default()).is_err());
    }

    #[test]
    fn enforces_exact_numeric_comparison_and_string_array_budgets() {
        // R2-SEC-06：大整数精确比较（避免 f64 精度丢失）
        let ctx = json!({ "big1": 9007199254740993i64, "big2": 9007199254740992i64 });
        assert!(!eval_bool("big1 == big2", &ctx, ExprLimits::default()).unwrap());
        assert!(eval_bool("big1 > big2", &ctx, ExprLimits::default()).unwrap());

        // 超长字符串与超大数组受限额约束
        let big_str = "a".repeat(200);
        let tight = ExprLimits {
            max_string_bytes: 64,
            max_array_len: 4,
            ..Default::default()
        };
        assert!(matches!(
            eval_bool("contains(s, 'a')", &json!({ "s": big_str }), tight),
            Err(ExprError::TooLarge(64))
        ));
        assert!(matches!(
            eval_bool("1 in arr", &json!({ "arr": [1, 2, 3, 4, 5] }), tight),
            Err(ExprError::TooLarge(4))
        ));
    }
}

//! Functions written as small programs, in a part of PostScript without
//! loops (ISO 32000-2 §7.10.5).

use hayro_postscript::{Scanner, Token};

const MAX_LENGTH: usize = 1 << 16;
const MAX_DEPTH: usize = 32;
const MAX_STACK: usize = 256;

#[derive(Debug, PartialEq)]
pub(super) struct Program(Vec<Step>);

#[derive(Debug, Clone, Copy, PartialEq)]
enum Value {
    Number(f64),
    Truth(bool),
}

#[derive(Debug, PartialEq)]
enum Step {
    Push(Value),
    /// The operator with that place in [`OPERATORS`].
    Do(usize),
    /// Runs the first steps if there is a true on top, or else the others.
    Choose(Vec<Step>, Vec<Step>),
}

#[derive(Clone, Copy)]
enum Operator {
    One(fn(f64) -> f64),
    Two(fn(f64, f64) -> f64),
    Compare(fn(f64, f64) -> bool),
    Bits(fn(i32, i32) -> i32),
    Not,
    Copy,
    Index,
    Pop,
    Roll,
}

const OPERATORS: [(&[u8], Operator); 36] = [
    (b"abs", Operator::One(f64::abs)),
    (b"ceiling", Operator::One(f64::ceil)),
    (b"cos", Operator::One(|a| a.to_radians().cos())),
    (b"cvi", Operator::One(f64::trunc)),
    (b"cvr", Operator::One(|a| a)),
    (b"floor", Operator::One(f64::floor)),
    (b"ln", Operator::One(f64::ln)),
    (b"log", Operator::One(f64::log10)),
    (b"neg", Operator::One(|a| -a)),
    (b"round", Operator::One(|a| (a + 0.5).floor())),
    (b"sin", Operator::One(|a| a.to_radians().sin())),
    (b"sqrt", Operator::One(f64::sqrt)),
    (b"truncate", Operator::One(f64::trunc)),
    (b"add", Operator::Two(|a, b| a + b)),
    (b"sub", Operator::Two(|a, b| a - b)),
    (b"mul", Operator::Two(|a, b| a * b)),
    (b"div", Operator::Two(|a, b| a / b)),
    (b"idiv", Operator::Two(|a, b| (a / b).trunc())),
    (b"mod", Operator::Two(|a, b| a % b)),
    (b"exp", Operator::Two(f64::powf)),
    (
        b"atan",
        Operator::Two(|a, b| a.atan2(b).to_degrees().rem_euclid(360.0)),
    ),
    (b"eq", Operator::Compare(|a, b| a == b)),
    (b"ne", Operator::Compare(|a, b| a != b)),
    (b"gt", Operator::Compare(|a, b| a > b)),
    (b"ge", Operator::Compare(|a, b| a >= b)),
    (b"lt", Operator::Compare(|a, b| a < b)),
    (b"le", Operator::Compare(|a, b| a <= b)),
    (b"and", Operator::Bits(|a, b| a & b)),
    (b"or", Operator::Bits(|a, b| a | b)),
    (b"xor", Operator::Bits(|a, b| a ^ b)),
    (b"bitshift", Operator::Bits(shift)),
    (b"not", Operator::Not),
    (b"copy", Operator::Copy),
    (b"index", Operator::Index),
    (b"pop", Operator::Pop),
    (b"roll", Operator::Roll),
];

/// To the left, or to the right if `by` is negative.
fn shift(value: i32, by: i32) -> i32 {
    let far = by.unsigned_abs();
    let moved = if by < 0 {
        value.checked_shr(far)
    } else {
        value.checked_shl(far)
    };
    moved.unwrap_or(0)
}

impl Program {
    /// `{ steps }`. `None` if there is anything unknown in it.
    pub(super) fn read(code: &[u8]) -> Option<Self> {
        if code.len() > MAX_LENGTH {
            return None;
        }
        let whole = Scanner::new(code).parse_procedure().ok()?;
        Some(Self(read_steps(whole.tokens(), MAX_DEPTH)?))
    }

    /// The last `count` numbers it leaves.
    pub(super) fn call(&self, inputs: &[f32], count: usize) -> Option<Vec<f32>> {
        let inputs = inputs.iter().map(|input| Value::Number(f64::from(*input)));
        let mut stack = Stack(inputs.collect());
        stack.run(&self.0)?;
        let first = stack.0.len().checked_sub(count)?;
        let number = |value: &Value| match value {
            Value::Number(number) => Some(*number as f32),
            Value::Truth(_) => None,
        };
        stack.0[first..].iter().map(number).collect()
    }
}

fn read_steps(mut tokens: Scanner, depth: usize) -> Option<Vec<Step>> {
    let depth = depth.checked_sub(1)?;
    let mut steps = Vec::new();
    // Procedures that no `if` has taken yet.
    let mut procedures = Vec::new();
    while !tokens.at_end() {
        match tokens.parse_token().ok()? {
            Token::Number(number) => steps.push(Step::Push(Value::Number(number.as_f64()))),
            Token::Procedure(procedure) => {
                procedures.push(read_steps(procedure.tokens(), depth)?);
            }
            Token::Name(name) => {
                steps.extend(read_name(name.as_bytes(), std::mem::take(&mut procedures))?);
            }
            Token::String(_) => return None,
        }
    }
    procedures.is_empty().then_some(steps)
}

/// The steps of `name`, which only takes procedures if it is a condition.
fn read_name(name: &[u8], procedures: Vec<Vec<Step>>) -> Option<Vec<Step>> {
    match name {
        b"if" => {
            let [yes] = procedures.try_into().ok()?;
            Some(vec![Step::Choose(yes, Vec::new())])
        }
        b"ifelse" => {
            let [yes, no] = procedures.try_into().ok()?;
            Some(vec![Step::Choose(yes, no)])
        }
        _ if procedures.is_empty() => read_operator(name),
        _ => None,
    }
}

fn read_operator(name: &[u8]) -> Option<Vec<Step>> {
    let push = |number| Step::Push(Value::Number(number));
    let (before, name) = match name {
        b"true" => return Some(vec![Step::Push(Value::Truth(true))]),
        b"false" => return Some(vec![Step::Push(Value::Truth(false))]),
        b"dup" => (vec![push(1.0)], &b"copy"[..]),
        b"exch" => (vec![push(2.0), push(1.0)], &b"roll"[..]),
        _ => (Vec::new(), name),
    };
    let operator = OPERATORS.iter().position(|(known, _)| *known == name)?;
    Some(before.into_iter().chain([Step::Do(operator)]).collect())
}

/// Everything here is `None` when a value is missing or of another kind.
struct Stack(Vec<Value>);

impl Stack {
    fn run(&mut self, steps: &[Step]) -> Option<()> {
        for step in steps {
            match step {
                Step::Push(value) => self.0.push(*value),
                Step::Do(operator) => self.apply(OPERATORS[*operator].1)?,
                Step::Choose(yes, no) => {
                    let steps = if self.truth()? { yes } else { no };
                    self.run(steps)?;
                }
            }
            if self.0.len() > MAX_STACK {
                return None;
            }
        }
        Some(())
    }

    fn apply(&mut self, operator: Operator) -> Option<()> {
        let result = match operator {
            Operator::One(get) => self.number().map(|a| Value::Number(get(a))),
            Operator::Two(get) => self.two_numbers().map(|(a, b)| Value::Number(get(a, b))),
            Operator::Compare(get) => self.compare(get),
            Operator::Bits(get) => self.bits(get),
            Operator::Not => self.not(),
            Operator::Index => self.index(),
            Operator::Pop => return self.0.pop().map(|_| ()),
            Operator::Copy => return self.copy(),
            Operator::Roll => return self.roll(),
        };
        self.0.push(result?);
        Some(())
    }

    fn bits(&mut self, get: fn(i32, i32) -> i32) -> Option<Value> {
        match (self.0.pop()?, self.0.pop()?) {
            (Value::Number(b), Value::Number(a)) => {
                Some(Value::Number(f64::from(get(a as i32, b as i32))))
            }
            (Value::Truth(b), Value::Truth(a)) => Some(Value::Truth(get(a.into(), b.into()) == 1)),
            _ => None,
        }
    }

    fn not(&mut self) -> Option<Value> {
        Some(match self.0.pop()? {
            Value::Number(a) => Value::Number(f64::from(!(a as i32))),
            Value::Truth(a) => Value::Truth(!a),
        })
    }

    fn index(&mut self) -> Option<Value> {
        let back = self.count()?;
        self.0.iter().rev().nth(back).copied()
    }

    /// Two truths can only be the same or not.
    fn compare(&mut self, get: fn(f64, f64) -> bool) -> Option<Value> {
        let (a, b) = match (self.0.pop()?, self.0.pop()?) {
            (Value::Number(b), Value::Number(a)) => (a, b),
            (Value::Truth(b), Value::Truth(a)) => (f64::from(u8::from(a)), f64::from(u8::from(b))),
            _ => return None,
        };
        Some(Value::Truth(get(a, b)))
    }

    fn copy(&mut self) -> Option<()> {
        let count = self.count()?;
        let first = self.0.len().checked_sub(count)?;
        self.0.extend_from_within(first..);
        Some(())
    }

    /// Turns the last values around: with 3 and 1, `a b c` becomes `c a b`.
    fn roll(&mut self) -> Option<()> {
        let by = self.number()? as i64;
        let count = self.count()?;
        let first = self.0.len().checked_sub(count)?;
        if count > 0 {
            self.0[first..].rotate_right(by.rem_euclid(count as i64) as usize);
        }
        Some(())
    }

    fn truth(&mut self) -> Option<bool> {
        match self.0.pop()? {
            Value::Truth(truth) => Some(truth),
            Value::Number(_) => None,
        }
    }

    fn number(&mut self) -> Option<f64> {
        match self.0.pop()? {
            Value::Number(number) => Some(number),
            Value::Truth(_) => None,
        }
    }

    fn two_numbers(&mut self) -> Option<(f64, f64)> {
        let b = self.number()?;
        Some((self.number()?, b))
    }

    /// How many values an operator is about.
    fn count(&mut self) -> Option<usize> {
        let number = self.number()?;
        (number >= 0.0).then_some(number as usize)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// All that `code` leaves, for the inputs 1, 2 and 3.
    fn run(code: &str) -> Option<Vec<f32>> {
        let program = Program::read(format!("{{ {code} }}").as_bytes())?;
        let mut stack = Stack(vec![1.0, 2.0, 3.0].into_iter().map(Value::Number).collect());
        stack.run(&program.0)?;
        program.call(&[1.0, 2.0, 3.0], stack.0.len())
    }

    #[test]
    fn operators_calculate() {
        let cases = [
            ("-2.5 abs", 2.5),
            ("2.2 ceiling", 3.0),
            ("60 cos", 0.5),
            ("-2.7 cvi", -2.0),
            ("2.5 cvr", 2.5),
            ("-2.2 floor", -3.0),
            ("1 ln", 0.0),
            ("100 log", 2.0),
            ("2 neg", -2.0),
            ("2.5 round", 3.0),
            ("-2.5 round", -2.0),
            ("30 sin", 0.5),
            ("9 sqrt", 3.0),
            ("2.7 truncate", 2.0),
            ("5 2 add", 7.0),
            ("5 2 sub", 3.0),
            ("5 2 mul", 10.0),
            ("5 2 div", 2.5),
            ("-5 2 idiv", -2.0),
            ("-5 3 mod", -2.0),
            ("2 3 exp", 8.0),
            ("1 1 atan", 45.0),
            ("-1 0 atan", 270.0),
            ("6 3 and", 2.0),
            ("6 3 or", 7.0),
            ("6 3 xor", 5.0),
            ("7 not", -8.0),
            ("3 2 bitshift", 12.0),
            ("12 -2 bitshift", 3.0),
            ("1 99 bitshift", 0.0),
        ];
        for (code, expected) in cases {
            let found = run(code).expect(code);
            assert_eq!(found.len(), 4, "{code}");
            assert!(
                (found[3] - expected).abs() < 1e-5,
                "{code} gives {}",
                found[3]
            );
        }
    }

    #[test]
    fn conditions_choose() {
        let cases = [
            ("1 1 eq", true),
            ("true false eq", false),
            ("1 1 ne", false),
            ("2 1 gt", true),
            ("1 1 gt", false),
            ("1 1 ge", true),
            ("1 2 lt", true),
            ("1 1 lt", false),
            ("1 1 le", true),
            ("true false and", false),
            ("true false or", true),
            ("true true xor", false),
            ("true not", false),
        ];
        for (code, expected) in cases {
            let code = format!("pop pop pop {code} {{ 1 }} {{ 0 }} ifelse");
            assert_eq!(
                run(&code),
                Some(vec![f32::from(u8::from(expected))]),
                "{code}"
            );
        }
        assert_eq!(run("true { pop } if"), Some(vec![1.0, 2.0]));
        assert_eq!(run("false { pop } if"), Some(vec![1.0, 2.0, 3.0]));
    }

    #[test]
    fn values_change_places() {
        let cases: [(&str, &[f32]); 7] = [
            ("dup", &[1.0, 2.0, 3.0, 3.0]),
            ("exch", &[1.0, 3.0, 2.0]),
            ("pop", &[1.0, 2.0]),
            ("2 copy", &[1.0, 2.0, 3.0, 2.0, 3.0]),
            ("2 index", &[1.0, 2.0, 3.0, 1.0]),
            ("3 1 roll", &[3.0, 1.0, 2.0]),
            ("3 -1 roll", &[2.0, 3.0, 1.0]),
        ];
        for (code, expected) in cases {
            assert_eq!(run(code).as_deref(), Some(expected), "{code}");
        }
        assert_eq!(run("0 5 roll"), Some(vec![1.0, 2.0, 3.0]));
    }

    #[test]
    fn broken_programs_fail() {
        for code in [
            "pop pop pop pop",
            "4 copy",
            "3 index",
            "-1 index",
            "4 1 roll",
            "true 1 add",
            "true 1 and",
            "true 1 eq",
            "1 { } if",
            "true",
            "{ }",
            "{ } dup",
            "true { } ifelse",
            "true { } { } if",
            "(text)",
            "unknown",
            "[",
        ] {
            assert_eq!(run(code), None, "{code}");
        }
        assert_eq!(Program::read(b"1 2 add"), None);
        // Neither too deep, nor too long, nor too much left.
        let nested = |depth| format!("{} pop {}", "true { ".repeat(depth), "} if ".repeat(depth));
        assert_eq!(run(&nested(9)), Some(vec![1.0, 2.0]));
        assert_eq!(run(&nested(99)), None);
        assert_eq!(run(&" ".repeat(MAX_LENGTH)), None);
        assert_eq!(run(&"3 copy ".repeat(99)), None);
    }
}

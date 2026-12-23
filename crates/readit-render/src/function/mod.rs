//! Functions of numbers (ISO 32000-2 §7.10), which files use to say how an
//! ink looks.

mod program;
mod sampled;

use readit_core::document::Document;
use readit_core::object::{Dictionary, Object};

use self::program::Program;
use self::sampled::Sampled;
use crate::dict::{entry, number, number_array};

/// Functions made of others, one inside another.
const MAX_DEPTH: usize = 8;

/// From the least to the most of a number.
type Range = (f32, f32);

#[derive(Debug, PartialEq)]
pub(crate) struct Function {
    /// One for each input; never empty.
    domain: Vec<Range>,
    /// One for each output, or empty if any number will do.
    range: Vec<Range>,
    kind: Kind,
}

#[derive(Debug, PartialEq)]
enum Kind {
    Sampled(Sampled),
    Exponential(Exponential),
    Stitched(Stitched),
    Program(Program),
}

/// From `from` to `to`, faster or slower at the start.
#[derive(Debug, PartialEq)]
struct Exponential {
    /// The least and the most of each output.
    outputs: Vec<Range>,
    exponent: f32,
}

/// Functions of one input, each for a piece of its domain.
#[derive(Debug, PartialEq)]
struct Stitched {
    /// Never empty: the function, where its piece is, and what it receives.
    pieces: Vec<(Function, Range, Range)>,
}

/// What a function is read from.
struct Source {
    dict: Dictionary,
    /// Only tables and programs have it.
    data: Option<Vec<u8>>,
}

impl Source {
    fn read(doc: &Document, object: &Object) -> Option<Self> {
        if let Some(stream) = doc.stream(object).ok()? {
            let data = doc.decode_stream(&stream).ok();
            return Some(Self {
                dict: stream.dict,
                data,
            });
        }
        match doc.resolve(object).ok()? {
            Object::Dictionary(dict) => Some(Self { dict, data: None }),
            _ => None,
        }
    }
}

impl Kind {
    fn read(
        doc: &Document,
        source: &Source,
        domain: &[Range],
        range: &[Range],
        depth: usize,
    ) -> Option<Self> {
        let dict = &source.dict;
        let data = source.data.as_deref();
        match entry(doc, dict, "FunctionType") {
            Object::Integer(0) => Sampled::read(doc, dict, data?, domain, range).map(Kind::Sampled),
            Object::Integer(2) => Exponential::read(doc, dict).map(Kind::Exponential),
            Object::Integer(3) => {
                Stitched::read(doc, dict, domain[0], depth.checked_sub(1)?).map(Kind::Stitched)
            }
            Object::Integer(4) if !range.is_empty() => Program::read(data?).map(Kind::Program),
            _ => None,
        }
    }
}

impl Function {
    /// `None` if it is broken or too large.
    pub(crate) fn read(doc: &Document, object: &Object) -> Option<Self> {
        Self::read_within(doc, object, MAX_DEPTH)
    }

    fn read_within(doc: &Document, object: &Object, depth: usize) -> Option<Self> {
        let source = Source::read(doc, object)?;
        let domain = ranges(doc, &source.dict, "Domain").filter(|domain| !domain.is_empty())?;
        let range = ranges(doc, &source.dict, "Range").unwrap_or_default();
        Some(Self {
            kind: Kind::read(doc, &source, &domain, &range, depth)?,
            domain,
            range,
        })
    }

    /// What it gives for `inputs`, which take the nearest value it accepts.
    /// `None` if there are too few of them, or a program fails.
    pub(crate) fn call(&self, inputs: &[f32]) -> Option<Vec<f32>> {
        let inputs = inputs.get(..self.domain.len())?;
        let inputs: Vec<f32> = inputs.iter().zip(&self.domain).map(nearest).collect();
        let outputs = match &self.kind {
            Kind::Sampled(sampled) => sampled.call(&inputs, &self.domain),
            Kind::Exponential(exponential) => exponential.call(inputs[0]),
            Kind::Stitched(stitched) => stitched.call(inputs[0])?,
            Kind::Program(program) => program.call(&inputs, self.range.len())?,
        };
        if self.range.is_empty() {
            return Some(outputs);
        }
        Some(outputs.iter().zip(&self.range).map(nearest).collect())
    }
}

impl Exponential {
    fn read(doc: &Document, dict: &Dictionary) -> Option<Self> {
        let list = |key| number_array(doc, &entry(doc, dict, key));
        let from = list("C0").unwrap_or_else(|| vec![0.0]);
        let to = list("C1").unwrap_or_else(|| vec![1.0]);
        let outputs = from.iter().zip(&to);
        Some(Self {
            outputs: outputs.map(|(a, b)| (*a as f32, *b as f32)).collect(),
            exponent: number(&entry(doc, dict, "N"))? as f32,
        })
    }

    fn call(&self, input: f32) -> Vec<f32> {
        let far = input.powf(self.exponent);
        let outputs = self.outputs.iter();
        outputs.map(|(from, to)| from + far * (to - from)).collect()
    }
}

impl Stitched {
    fn read(doc: &Document, dict: &Dictionary, (first, last): Range, depth: usize) -> Option<Self> {
        let Object::Array(functions) = entry(doc, dict, "Functions") else {
            return None;
        };
        let bounds = number_array(doc, &entry(doc, dict, "Bounds"))?;
        let received = ranges(doc, dict, "Encode")?;
        if functions.is_empty() || bounds.len() + 1 != functions.len() {
            return None;
        }
        let bounds = bounds.iter().map(|bound| *bound as f32);
        let starts = [first].into_iter().chain(bounds.clone());
        let places = starts.zip(bounds.chain([last]));
        let pieces = functions.iter().zip(places).zip(received);
        let pieces: Option<Vec<_>> = pieces
            .map(|((function, place), received)| {
                let function = Function::read_within(doc, function, depth)?;
                Some((function, place, received))
            })
            .collect();
        Some(Self {
            pieces: pieces.filter(|pieces| pieces.len() == functions.len())?,
        })
    }

    fn call(&self, input: f32) -> Option<Vec<f32>> {
        let is_here = |(_, (_, end), _): &&(Function, Range, Range)| input < *end;
        let piece = self.pieces.iter().find(is_here);
        let (function, place, received) = piece.or(self.pieces.last())?;
        function.call(&[carry(input, *place, *received)])
    }
}

/// Pairs of numbers.
fn ranges(doc: &Document, dict: &Dictionary, key: &str) -> Option<Vec<Range>> {
    let numbers = number_array(doc, &entry(doc, dict, key))?;
    let pairs = numbers.as_chunks().0.iter();
    Some(pairs.map(|[from, to]| (*from as f32, *to as f32)).collect())
}

/// What is not a number becomes the least.
fn nearest((value, (from, to)): (&f32, &Range)) -> f32 {
    value.max(*from).min(*to)
}

/// Takes `value` from its place in one range to the same place in another.
fn carry(value: f32, (from, to): Range, (new_from, new_to): Range) -> f32 {
    if from == to {
        return new_from;
    }
    new_from + (value - from) / (to - from) * (new_to - new_from)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use readit_core::test_pdf::pdf;

    /// Reads the first of `objects`, which has the number 2.
    fn read(objects: &[&str]) -> Option<Function> {
        let objects = [&["<< /Type /Catalog >>"], objects].concat();
        let doc = Document::from_bytes(pdf(&objects)).expect("should open");
        Function::read(
            &doc,
            &Object::Reference(readit_core::object::ObjectId::new(2, 0)),
        )
    }

    pub(crate) fn stream(entries: &str, data: &str) -> String {
        let length = data.len();
        format!("<< {entries} /Length {length} >>\nstream\n{data}\nendstream")
    }

    fn call(objects: &[&str], inputs: &[f32]) -> Option<Vec<f32>> {
        read(objects)?.call(inputs)
    }

    fn assert_calls(objects: &[&str], cases: &[(&[f32], &[f32])]) {
        for (inputs, expected) in cases {
            let found = call(objects, inputs).expect("should work");
            assert_eq!(found.len(), expected.len(), "{objects:?}");
            let near = found
                .iter()
                .zip(*expected)
                .all(|(a, b)| (a - b).abs() < 1e-4);
            assert!(
                near,
                "{inputs:?} of {objects:?} gives {found:?}, not {expected:?}"
            );
        }
    }

    #[test]
    fn exponentials_go_from_one_color_to_another() {
        let linear = "<< /FunctionType 2 /Domain [0 1] /C0 [0 1] /C1 [1 0.5] /N 1 >>";
        assert_calls(
            &[linear],
            &[
                (&[0.0], &[0.0, 1.0]),
                (&[0.5], &[0.5, 0.75]),
                (&[7.0], &[1.0, 0.5]),
            ],
        );
        let square = "<< /FunctionType 2 /Domain [0 1] /N 2 /Range [0.1 1] >>";
        assert_calls(&[square], &[(&[0.5], &[0.25]), (&[0.0], &[0.1])]);
        assert_eq!(call(&[linear], &[]), None);
    }

    #[test]
    fn stitched_functions_take_a_piece_each() {
        let up = "<< /FunctionType 2 /Domain [0 1] /N 1 >>";
        let whole = "<< /FunctionType 3 /Domain [0 2] /Bounds [0.5] /Encode [0 1 1 0] \
                     /Functions [3 0 R 3 0 R] >>";
        assert_calls(
            &[whole, up],
            &[
                (&[0.0], &[0.0]),
                (&[0.25], &[0.5]),
                (&[0.5], &[1.0]),
                (&[1.25], &[0.5]),
                (&[2.0], &[0.0]),
            ],
        );
        for broken in [
            whole.replace("/Bounds [0.5]", "/Bounds []"),
            whole.replace("/Encode [0 1 1 0]", "/Encode [0 1]"),
            whole.replace("[3 0 R 3 0 R]", "[]"),
            // It contains itself.
            whole.replace("[3 0 R 3 0 R]", "[2 0 R 3 0 R]"),
        ] {
            assert_eq!(read(&[&broken, up]), None, "{broken}");
        }
    }

    #[test]
    fn samples_are_joined_by_straight_lines() {
        let entries = "/FunctionType 0 /Domain [0 1] /Range [0 1 0 2] /Size [3] /BitsPerSample 8";
        let table = stream(
            &format!("{entries} /Filter /ASCIIHexDecode"),
            "00FF FF00 FFFF>",
        );
        assert_calls(
            &[&table],
            &[
                (&[0.0], &[0.0, 2.0]),
                (&[0.25], &[0.5, 1.0]),
                (&[0.5], &[1.0, 0.0]),
                (&[1.0], &[1.0, 2.0]),
            ],
        );
        let odd = table.replace("/Size", "/Encode [2 0] /Decode [0 1 1 0] /Size");
        assert_calls(&[&odd], &[(&[0.0], &[1.0, 0.0]), (&[0.5], &[1.0, 1.0])]);
    }

    #[test]
    fn the_first_input_of_a_table_changes_fastest() {
        let entries = "/FunctionType 0 /Domain [0 1 0 1] /Range [0 15] /Size [2 2] \
                       /BitsPerSample 4 /Filter /ASCIIHexDecode";
        assert_calls(
            &[&stream(entries, "048C>")],
            &[
                (&[1.0, 0.0], &[4.0]),
                (&[0.0, 1.0], &[8.0]),
                (&[1.0, 1.0], &[12.0]),
                (&[0.5, 0.5], &[6.0]),
            ],
        );
    }

    #[test]
    fn broken_tables_are_not_read() {
        let table = |entries: &str| {
            let entries = format!("/FunctionType 0 /Domain [0 1] {entries}");
            read(&[&stream(&entries, "aaaa")])
        };
        assert!(table("/Range [0 1] /Size [4] /BitsPerSample 8").is_some());
        for broken in [
            "/Size [4] /BitsPerSample 8",
            "/Range [0 1] /Size [5] /BitsPerSample 8",
            "/Range [0 1] /Size [0] /BitsPerSample 8",
            "/Range [0 1] /Size [2 2] /BitsPerSample 8",
            "/Range [0 1] /Size [4] /BitsPerSample 7",
            "/Range [0 1] /Size [4]",
            "/Range [0 1] /Size [9000000000000000000] /BitsPerSample 32",
        ] {
            assert_eq!(table(broken), None, "{broken}");
        }
    }

    #[test]
    fn a_program_keeps_what_is_on_top() {
        let entries = "/FunctionType 4 /Domain [0 1 0 1] /Range [0 1 0 1]";
        let program = stream(entries, "{ exch 2 mul }");
        // Out of range, it takes the nearest.
        assert_calls(
            &[&program],
            &[(&[0.25, 0.75], &[0.75, 0.5]), (&[0.75, 0.0], &[0.0, 1.0])],
        );
        assert_eq!(call(&[&stream(entries, "{ pop pop }")], &[0.0, 0.0]), None);
        assert_eq!(
            read(&[&stream("/FunctionType 4 /Domain [0 1]", "{ }")]),
            None
        );
    }

    #[test]
    fn what_is_not_a_function_is_not_read() {
        for object in [
            "7",
            "<< >>",
            "<< /FunctionType 2 /N 1 >>",
            "<< /FunctionType 1 /Domain [0 1] >>",
        ] {
            assert_eq!(read(&[object]), None, "{object}");
        }
    }
}

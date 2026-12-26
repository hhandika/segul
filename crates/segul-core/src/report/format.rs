//! JSON layout of `report.json`: indented, with each list entry on one line.

use std::io::{self, Write};

use serde_json::ser::{CompactFormatter, Formatter, PrettyFormatter};

/// Levels that are indented. Entries of lists in a section, such as
/// `inputs.primary` and `statistics.loci`, are the first below them.
const INDENTED_LEVELS: usize = 3;

/// Indents the outer levels and writes deeper values on one line. Runs with
/// thousands of loci would otherwise be mostly indentation.
#[derive(Default)]
pub(super) struct ReportFormatter<'a> {
    pretty: PrettyFormatter<'a>,
    compact: CompactFormatter,
    level: usize,
}

impl ReportFormatter<'_> {
    fn is_indented(&self) -> bool {
        self.level <= INDENTED_LEVELS
    }
}

/// Forward a call to the formatter of the current level.
macro_rules! forward {
    ($name:ident $(, $arg:ident: $kind:ty)?) => {
        fn $name<W: ?Sized + Write>(&mut self, writer: &mut W $(, $arg: $kind)?) -> io::Result<()> {
            if self.is_indented() {
                self.pretty.$name(writer $(, $arg)?)
            } else {
                self.compact.$name(writer $(, $arg)?)
            }
        }
    };
}

/// Forward a call that opens a list or object, which starts a level.
macro_rules! open {
    ($name:ident) => {
        fn $name<W: ?Sized + Write>(&mut self, writer: &mut W) -> io::Result<()> {
            self.level += 1;
            if self.is_indented() {
                self.pretty.$name(writer)
            } else {
                self.compact.$name(writer)
            }
        }
    };
}

/// Forward a call that closes a list or object, which ends its level.
macro_rules! close {
    ($name:ident) => {
        fn $name<W: ?Sized + Write>(&mut self, writer: &mut W) -> io::Result<()> {
            let result = if self.is_indented() {
                self.pretty.$name(writer)
            } else {
                self.compact.$name(writer)
            };
            self.level -= 1;
            result
        }
    };
}

impl Formatter for ReportFormatter<'_> {
    open!(begin_array);
    close!(end_array);
    forward!(begin_array_value, first: bool);
    forward!(end_array_value);
    open!(begin_object);
    close!(end_object);
    forward!(begin_object_key, first: bool);
    forward!(begin_object_value);
    forward!(end_object_value);
}

#[cfg(test)]
mod tests {
    use serde::Serialize;
    use serde_json::{Serializer, Value, json};

    use super::*;

    #[test]
    fn test_list_entries_take_one_line() {
        let value = json!({
            "a": {"list": [{"n": 1, "deep": [{}, [2, 3]]}, {"n": 2}], "none": []},
            "b": 1
        });
        let mut bytes = Vec::new();
        value
            .serialize(&mut Serializer::with_formatter(
                &mut bytes,
                ReportFormatter::default(),
            ))
            .unwrap();
        let text = String::from_utf8(bytes).unwrap();
        let expected = r#"{
  "a": {
    "list": [
      {"deep":[{},[2,3]],"n":1},
      {"n":2}
    ],
    "none": []
  },
  "b": 1
}"#;
        assert_eq!(text, expected);
        assert_eq!(serde_json::from_str::<Value>(&text).unwrap(), value);
    }
}

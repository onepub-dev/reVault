//! File and terminal imports share a bounded parser, conflict check and staging path.
use super::context::{cli_error, open_existing, open_for_reading, Access, CliResult};
use clap::{Arg, ArgAction, ArgMatches, Command, ValueHint};
use revault_lockbox_api::{
    EncryptionMode, Lockbox, SecretString, VariableName, VariableSensitivity,
};
use saphyr_parser::{Event, Parser, ScalarStyle};
use serde::de::{self, MapAccess, SeqAccess, Visitor};
use serde_json::value::RawValue;
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt,
    io::Read,
    path::Path,
};
use toml_edit::{Item, Table, Value};
use zeroize::Zeroizing;

const LIMIT: usize = 1024 * 1024;
const INVALID: &str = "Invalid or unsupported configuration. Check syntax, names, duplicate keys, nulls, empty collections and import limits. Quote unsupported numeric values and dates.";
pub(super) const UNENCRYPTED_WARNING: &str = "Warning: this Lockbox is unencrypted. Anyone with the file can read imported values, even when marked secret.";
pub(super) fn command() -> Command {
    Command::new("import")
        .about("Import JSON, TOML or YAML as secret variables in one commit.")
        .arg(Arg::new("file").required(true).value_hint(ValueHint::FilePath))
        .arg(Arg::new("format").long("format").value_parser(["json","toml","yaml"]))
        .arg(Arg::new("prefix").long("prefix").default_value("/"))
        .arg(Arg::new("dry-run").long("dry-run").action(ArgAction::SetTrue).help("Preview paths and conflicts without writing."))
        .arg(Arg::new("skip").long("skip").conflicts_with("overwrite").action(ArgAction::SetTrue).help("Keep existing values."))
        .arg(Arg::new("allow-unencrypted").long("allow-unencrypted").action(ArgAction::SetTrue).help("Explicitly allow import into an unencrypted archive; secret values will be readable at rest."))
        .arg(Arg::new("overwrite").long("overwrite").action(ArgAction::SetTrue).help("Replace matching values as secrets."))
        .after_help("Maps become paths and array indexes become _0, _1, etc. Preserves JSON number text and finite TOML float text. Rejects nulls, empty containers, aliases, tags and duplicate keys. Maximum 1 MiB, 32 levels and 1024 variables.")
}

#[derive(Default)]
pub(super) struct Plan(BTreeMap<VariableName, SecretString>);
// The secure heap forbids allocations inside a paste read guard. Wipe each
// decoded scalar as soon as it is moved into the locked plan, before preview.
#[derive(Default)]
pub(super) struct Decoded(BTreeMap<VariableName, Zeroizing<Vec<u8>>>);
impl Decoded {
    pub(super) fn protect(self) -> CliResult<Plan> {
        let mut plan = Plan::default();
        for (key, bytes) in self.0 {
            plan.0.insert(key, SecretString::try_from_slice(&bytes)?);
        }
        Ok(plan)
    }
}
struct At<'a> {
    plan: &'a mut Decoded,
    path: String,
    depth: usize,
}
impl At<'_> {
    fn child(&mut self, key: &str, index: bool) -> Result<At<'_>, ()> {
        if self.depth >= 32
            || key.contains('/')
            || key.starts_with('.')
            || (!index
                && key
                    .strip_prefix('_')
                    .is_some_and(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())))
        {
            return Err(());
        }
        let path = format!("{}/{}", self.path, key);
        VariableName::new(&path).map_err(|_| ())?;
        Ok(At {
            plan: self.plan,
            path,
            depth: self.depth + 1,
        })
    }
    fn scalar(self, s: &str) -> Result<(), ()> {
        if self.depth == 0
            || self.plan.0.len() >= 1024
            || s.chars()
                .any(|ch| ch.is_control() && !matches!(ch, '\n' | '\r' | '\t'))
        {
            return Err(());
        }
        let name = VariableName::new(self.path).map_err(|_| ())?;
        let value = Zeroizing::new(s.as_bytes().to_vec());
        if self.plan.0.insert(name, value).is_some() {
            return Err(());
        }
        Ok(())
    }
    fn yaml<'i>(
        mut self,
        first: Event<'i>,
        events: &mut impl Iterator<Item = Event<'i>>,
    ) -> Result<(), ()> {
        match first {
            Event::Scalar(value, style, 0, None) => {
                if style == ScalarStyle::Plain
                    && (value.is_empty() || value == "~" || value.eq_ignore_ascii_case("null"))
                {
                    return Err(());
                }
                let result = self.scalar(&value);
                if let std::borrow::Cow::Owned(s) = value {
                    drop(Zeroizing::new(s));
                }
                result
            }
            Event::MappingStart(0, None) => {
                let mut keys = BTreeSet::new();
                loop {
                    match events.next().ok_or(())? {
                        Event::MappingEnd if !keys.is_empty() => return Ok(()),
                        Event::Scalar(k, _, 0, None) if !keys.contains(&k) => {
                            self.child(&k, false)?
                                .yaml(events.next().ok_or(())?, events)?;
                            keys.insert(k);
                        }
                        _ => return Err(()),
                    }
                }
            }
            Event::SequenceStart(0, None) => {
                for i in 0..=1024 {
                    let next = events.next().ok_or(())?;
                    if next == Event::SequenceEnd {
                        return if i > 0 { Ok(()) } else { Err(()) };
                    }
                    self.child(&format!("_{i}"), true)?.yaml(next, events)?;
                }
                Err(())
            }
            _ => Err(()),
        }
    }
}
impl At<'_> {
    /// RawValue validates JSON syntax without first rounding numbers to f64.
    /// Walk raw child values, so object keys still get duplicate detection and
    /// a literal map cannot masquerade as serde_json's private number marker.
    fn json(self, raw: &RawValue) -> Result<(), ()> {
        let text = raw.get();
        match text.as_bytes().first() {
            Some(b'{') | Some(b'[') => {
                let mut d = serde_json::Deserializer::from_str(text);
                let result = if text.starts_with('{') {
                    de::Deserializer::deserialize_map(&mut d, JsonContainer(self))
                } else {
                    de::Deserializer::deserialize_seq(&mut d, JsonContainer(self))
                };
                result.map_err(|_| ())?;
                d.end().map_err(|_| ())
            }
            Some(b'"') => {
                let value = Zeroizing::new(serde_json::from_str::<String>(text).map_err(|_| ())?);
                self.scalar(&value)
            }
            Some(b'-' | b'0'..=b'9') | Some(b't' | b'f') => self.scalar(text),
            _ => Err(()),
        }
    }

    fn toml_table(mut self, table: Table, source: &str) -> Result<(), ()> {
        if table.is_empty() {
            return Err(());
        }
        for (key, value) in table {
            self.child(&key, false)?.toml_item(value, source)?;
        }
        Ok(())
    }

    fn toml_item(mut self, item: Item, source: &str) -> Result<(), ()> {
        match item {
            Item::Table(table) => self.toml_table(table, source),
            Item::ArrayOfTables(tables) => {
                if tables.is_empty() || tables.len() > 1024 {
                    return Err(());
                }
                for (index, table) in tables.into_iter().enumerate() {
                    self.child(&format!("_{index}"), true)?
                        .toml_table(table, source)?;
                }
                Ok(())
            }
            Item::Value(value) => self.toml_value(value, source),
            Item::None => Err(()),
        }
    }

    fn toml_value(mut self, value: Value, source: &str) -> Result<(), ()> {
        match value {
            Value::String(value) => self.scalar(&Zeroizing::new(value.into_value())),
            Value::Integer(value) => self.scalar(&Zeroizing::new(value.value().to_string())),
            Value::Boolean(value) => self.scalar(if *value.value() { "true" } else { "false" }),
            // Preserve decimal/exponent digits from the validated source span;
            // the semantic f64 is used only to reject unsupported nonfinite
            // values. Integers outside TOML's supported range must be quoted.
            Value::Float(value) if value.value().is_finite() => {
                self.scalar(source.get(value.span().ok_or(())?).ok_or(())?)
            }
            Value::Array(array) => {
                if array.is_empty() || array.len() > 1024 {
                    return Err(());
                }
                for (index, value) in array.into_iter().enumerate() {
                    self.child(&format!("_{index}"), true)?
                        .toml_value(value, source)?;
                }
                Ok(())
            }
            Value::InlineTable(table) => {
                if table.is_empty() {
                    return Err(());
                }
                for (key, value) in table {
                    self.child(&key, false)?.toml_value(value, source)?;
                }
                Ok(())
            }
            _ => Err(()),
        }
    }
}

struct JsonContainer<'a>(At<'a>);
fn invalid<E: de::Error>(_: ()) -> E {
    E::custom(INVALID)
}
impl<'de> Visitor<'de> for JsonContainer<'_> {
    type Value = ();
    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a JSON map or array")
    }
    fn visit_map<M: MapAccess<'de>>(mut self, mut m: M) -> Result<(), M::Error> {
        let mut keys = BTreeSet::new();
        while let Some(key) = m.next_key::<String>()? {
            if keys.contains(&key) {
                return Err(invalid(()));
            }
            let value = m.next_value::<&RawValue>()?;
            self.0
                .child(&key, false)
                .map_err(invalid)?
                .json(value)
                .map_err(invalid)?;
            keys.insert(key);
        }
        if keys.is_empty() {
            return Err(invalid(()));
        }
        Ok(())
    }
    fn visit_seq<S: SeqAccess<'de>>(mut self, mut seq: S) -> Result<(), S::Error> {
        for i in 0..=1024 {
            let Some(value) = seq.next_element::<&RawValue>()? else {
                return if i == 0 { Err(invalid(())) } else { Ok(()) };
            };
            self.0
                .child(&format!("_{i}"), true)
                .map_err(invalid)?
                .json(value)
                .map_err(invalid)?;
        }
        Err(invalid(()))
    }
}
pub(super) fn parse(input: &str, format: &str, prefix: &str) -> Result<Decoded, ()> {
    if input.len() > LIMIT {
        return Err(());
    }
    let path = if prefix == "/" {
        String::new()
    } else {
        let name = VariableName::new(prefix).map_err(|_| ())?;
        if super::variables::is_hidden_variable(&name) {
            return Err(());
        }
        name.to_string()
    };
    let mut plan = Decoded::default();
    let root = At {
        path,
        depth: 0,
        plan: &mut plan,
    };
    match format {
        "json" => root.json(serde_json::from_str::<&RawValue>(input).map_err(|_| ())?)?,
        "toml" => root.toml_item(
            toml_edit::Document::parse(input)
                .map_err(|_| ())?
                .into_item(),
            input,
        )?,
        "yaml" | "yml" => {
            let mut events =
                Parser::new_from_str(input).map_while(|e| e.ok().map(|(event, _)| event));
            if !matches!(events.next(), Some(Event::StreamStart))
                || !matches!(events.next(), Some(Event::DocumentStart(_)))
            {
                return Err(());
            }
            root.yaml(events.next().ok_or(())?, &mut events)?;
            if events.next() != Some(Event::DocumentEnd) || events.next() != Some(Event::StreamEnd)
            {
                return Err(());
            }
        }
        _ => return Err(()),
    }
    if plan.0.is_empty() {
        return Err(());
    }
    Ok(plan)
}

impl Plan {
    pub(super) fn preview(
        &self,
        existing: &[(VariableName, VariableSensitivity)],
    ) -> CliResult<(String, usize)> {
        let names: BTreeSet<_> = existing.iter().map(|(n, _)| n.as_str()).collect();
        let mut conflicts = 0;
        let mut preview = format!("{} secret variables", self.0.len());
        for name in self.0.keys() {
            let path = name.as_str();
            let prefix = format!("{path}/");
            if path
                .match_indices('/')
                .skip(1)
                .any(|(i, _)| names.contains(&path[..i]))
                || names
                    .range(prefix.as_str()..)
                    .next()
                    .is_some_and(|n| n.starts_with(&prefix))
            {
                return Err(cli_error("A variable conflicts with a container path."));
            }
            preview.push('\n');
            preview.push_str(path);
            if names.contains(path) {
                conflicts += 1;
                preview.push_str(" [exists]");
            }
        }
        Ok((preview, conflicts))
    }
    pub(super) fn stage(self, lb: &mut Lockbox, skip: bool) -> CliResult<usize> {
        let mut count = 0;
        for (name, value) in self.0 {
            if skip && lb.variable_sensitivity(&name)?.is_some() {
                continue;
            }
            lb.set_secret_variable(&name, &value)?;
            count += 1;
        }
        Ok(count)
    }
}
pub(super) fn is_unencrypted<State>(lb: &Lockbox<State>) -> bool {
    lb.format_options().encryption == EncryptionMode::None
}

pub(super) fn run(args: &ArgMatches, access: &Access) -> CliResult<()> {
    let file = Path::new(args.get_one::<String>("file").unwrap());
    let format = args
        .get_one::<String>("format")
        .map(String::as_str)
        .or_else(|| file.extension()?.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let mut data = Zeroizing::new(Vec::with_capacity(LIMIT + 1));
    std::fs::File::open(file)?
        .take((LIMIT + 1) as u64)
        .read_to_end(&mut data)?;
    let plan = parse(
        std::str::from_utf8(&data).map_err(|_| cli_error(INVALID))?,
        &format,
        args.get_one::<String>("prefix").unwrap(),
    )
    .map_err(|_| cli_error(INVALID))?;
    drop(data);
    let plan = plan.protect()?;
    let path = super::default_lockbox_for_command()?;
    if args.get_flag("dry-run") {
        let lb = open_for_reading(&path, access)?;
        if is_unencrypted(&lb) {
            eprintln!("{UNENCRYPTED_WARNING}");
        }
        println!("{}", plan.preview(&lb.list_variables()?)?.0);
        return Ok(());
    }
    let mut lb = open_existing(&path, access)?;
    if is_unencrypted(&lb) {
        if !args.get_flag("allow-unencrypted") {
            return Err(cli_error(format!(
                "{UNENCRYPTED_WARNING} Use --allow-unencrypted only if this is intentional."
            )));
        }
        eprintln!("{UNENCRYPTED_WARNING}");
    }
    let (_, conflicts) = plan.preview(&lb.list_variables()?)?;
    if conflicts > 0 && !args.get_flag("overwrite") && !args.get_flag("skip") {
        return Err(cli_error("Existing variables. Use --skip or --overwrite."));
    }
    let count = plan.stage(&mut lb, args.get_flag("skip"))?;
    if count > 0 {
        lb.commit()?;
    }
    println!("Imported {count} secret variables.");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn json_numbers_keep_exact_source_text() {
        let input = r#"{"numeric":[18446744073709551616, -18446744073709551617, 12345678901234567890.123456789, 1.234567890123456789e+700, -0, -0.0, true, "18446744073709551616", "1.234e-20"]}"#;
        let plan = parse(input, "json", "/").unwrap().protect().unwrap();
        for (index, expected) in [
            "18446744073709551616",
            "-18446744073709551617",
            "12345678901234567890.123456789",
            "1.234567890123456789e+700",
            "-0",
            "-0.0",
            "true",
            "18446744073709551616",
            "1.234e-20",
        ]
        .into_iter()
        .enumerate()
        {
            let key = VariableName::new(format!("/numeric/_{index}")).unwrap();
            assert!(plan.0[&key].with_str(|actual| actual == expected).unwrap());
        }
        for input in [
            r#"{"value":1e}"#,
            r#"{"value":01}"#,
            r#"{"value":1.}"#,
            r#"{"value":1, "\u0076alue":2}"#,
            r#"{"value":{"$serde_json::private::Number":"18446744073709551616"}}"#,
            r#"{"value":-1} true"#,
            "18446744073709551616",
            "null",
        ] {
            assert!(
                parse(input, "json", "/").is_err(),
                "accepted unsupported input: {input}"
            );
        }
    }

    #[test]
    fn toml_numbers_preserve_decimal_text_or_fail_explicitly() {
        let input = "big = 9_223_372_036_854_775_807\nnegative = -9223372036854775808\nprecise = 12345678901234567890.123456789\nexponent = +1.234_567_890_123_456_789e-200\nquoted = '18446744073709551616'\nhex = 0x2a\nflag = false\nnested = [{amount = -0.00}]\n[[services]]\namount = 1.00e+2\n";
        let plan = parse(input, "toml", "/").unwrap().protect().unwrap();
        for (name, expected) in [
            ("big", "9223372036854775807"),
            ("negative", "-9223372036854775808"),
            ("precise", "12345678901234567890.123456789"),
            ("exponent", "+1.234_567_890_123_456_789e-200"),
            ("quoted", "18446744073709551616"),
            ("hex", "42"),
            ("flag", "false"),
            ("nested/_0/amount", "-0.00"),
            ("services/_0/amount", "1.00e+2"),
        ] {
            let key = VariableName::new(format!("/{name}")).unwrap();
            assert!(
                plan.0[&key].with_str(|actual| actual == expected).unwrap(),
                "unexpected value in synthetic field {name}"
            );
        }
        for input in [
            "value = 18446744073709551616",
            "value = nan",
            "value = +inf",
            "value = 1e999999",
            "value = 1979-05-27",
            "value = 1.0\nvalue = 2.0",
            "value = []",
            "value = {}",
        ] {
            assert!(
                parse(input, "toml", "/").is_err(),
                "accepted unsupported input: {input}"
            );
        }
    }

    #[test]
    fn yaml_numbers_and_quoted_scalars_retain_text() {
        let input = "values: [18446744073709551616, 12345678901234567890.123456789, 1.123456789e+999, '18446744073709551616', false]\n";
        let plan = parse(input, "yaml", "/").unwrap().protect().unwrap();
        for (index, expected) in [
            "18446744073709551616",
            "12345678901234567890.123456789",
            "1.123456789e+999",
            "18446744073709551616",
            "false",
        ]
        .into_iter()
        .enumerate()
        {
            let key = VariableName::new(format!("/values/_{index}")).unwrap();
            assert!(plan.0[&key].with_str(|actual| actual == expected).unwrap());
        }
    }

    #[test]
    fn equivalent_inputs_and_limits() {
        for (format, text) in [
            ("toml", "[[servers]]\nhost='café'"),
            ("json", r#"{"servers":[{"host":"café"}]}"#),
            ("yaml", "servers:\n  - host: café"),
        ] {
            let plan = parse(text, format, "/app").unwrap().protect().unwrap();
            let (path, value) = plan.0.first_key_value().unwrap();
            assert_eq!(path.as_str(), "/app/servers/_0/host");
            assert!(value.with_str(|v| v == "café").unwrap());
            assert!(parse("", format, "/").is_err());
        }
        let many = format!("[{}]", vec!["true"; 1025].join(","));
        let deep = format!("{}1{}", "[".repeat(33), "]".repeat(33));
        for s in [many, deep, " ".repeat(LIMIT + 1)] {
            assert!(parse(&s, "json", "/").is_err());
        }
        assert!(parse("a: one\n---\nb: two", "yaml", "/").is_err());
    }
}

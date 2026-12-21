//! File and terminal imports share a bounded parser, conflict check and staging path.
use super::context::{cli_error, open_existing, open_for_reading, Access, CliResult};
use clap::{Arg, ArgAction, ArgMatches, Command, ValueHint};
use revault_lockbox_api::{Lockbox, SecretString, VariableName, VariableSensitivity};
use saphyr_parser::{Event, Parser, ScalarStyle};
use serde::de::{self, DeserializeSeed, MapAccess, SeqAccess, Visitor};
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt,
    io::Read,
    path::Path,
};
use zeroize::Zeroizing;

const LIMIT: usize = 1024 * 1024;
const INVALID: &str = "Invalid or unsupported configuration. Check syntax, names, duplicate keys, nulls, empty collections and import limits.";
pub(super) fn command() -> Command {
    Command::new("import")
        .about("Import JSON, TOML or YAML as secret variables in one commit.")
        .arg(Arg::new("file").required(true).value_hint(ValueHint::FilePath))
        .arg(Arg::new("format").long("format").value_parser(["json","toml","yaml"]))
        .arg(Arg::new("prefix").long("prefix").default_value("/"))
        .arg(Arg::new("dry-run").long("dry-run").action(ArgAction::SetTrue).help("Preview paths and conflicts without writing."))
        .arg(Arg::new("skip").long("skip").conflicts_with("overwrite").action(ArgAction::SetTrue).help("Keep existing values."))
        .arg(Arg::new("overwrite").long("overwrite").action(ArgAction::SetTrue).help("Replace matching values as secrets."))
        .after_help("Maps become paths and array indexes become _0, _1, etc. Rejects nulls, empty containers, aliases, tags and duplicate keys. Maximum 1 MiB, 32 levels and 1024 variables.")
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
impl<'de> DeserializeSeed<'de> for At<'_> {
    type Value = ();
    fn deserialize<D: de::Deserializer<'de>>(self, d: D) -> Result<(), D::Error> {
        d.deserialize_any(self)
    }
}
fn invalid<E: de::Error>(_: ()) -> E {
    E::custom(INVALID)
}
impl<'de> Visitor<'de> for At<'_> {
    type Value = ();
    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a configuration value")
    }
    fn visit_map<M: MapAccess<'de>>(mut self, mut m: M) -> Result<(), M::Error> {
        let mut keys = BTreeSet::new();
        while let Some(k) = m.next_key::<String>()? {
            if keys.contains(&k) {
                return Err(invalid(()));
            }
            m.next_value_seed(self.child(&k, false).map_err(invalid)?)?;
            keys.insert(k);
        }
        if keys.is_empty() {
            return Err(invalid(()));
        }
        Ok(())
    }
    fn visit_seq<S: SeqAccess<'de>>(mut self, mut seq: S) -> Result<(), S::Error> {
        for i in 0..=1024 {
            if seq
                .next_element_seed(self.child(&format!("_{i}"), true).map_err(invalid)?)?
                .is_none()
            {
                return if i == 0 { Err(invalid(())) } else { Ok(()) };
            }
        }
        Err(invalid(()))
    }
    fn visit_str<E: de::Error>(self, s: &str) -> Result<(), E> {
        self.scalar(s).map_err(invalid)
    }
    fn visit_string<E: de::Error>(self, s: String) -> Result<(), E> {
        self.visit_str(&Zeroizing::new(s))
    }
    fn visit_bool<E: de::Error>(self, v: bool) -> Result<(), E> {
        self.visit_str(if v { "true" } else { "false" })
    }
    fn visit_u64<E: de::Error>(self, v: u64) -> Result<(), E> {
        self.visit_string(v.to_string())
    }
    fn visit_i64<E: de::Error>(self, v: i64) -> Result<(), E> {
        self.visit_string(v.to_string())
    }
    fn visit_f64<E: de::Error>(self, v: f64) -> Result<(), E> {
        if !v.is_finite() {
            return Err(invalid(()));
        }
        self.visit_string(v.to_string())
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
        "json" => {
            let mut d = serde_json::Deserializer::from_str(input);
            root.deserialize(&mut d).map_err(|_| ())?;
            d.end().map_err(|_| ())?;
        }
        "toml" => root
            .deserialize(toml::Deserializer::parse(input).map_err(|_| ())?)
            .map_err(|_| ())?,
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
        println!("{}", plan.preview(&lb.list_variables()?)?.0);
        return Ok(());
    }
    let mut lb = open_existing(&path, access)?;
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

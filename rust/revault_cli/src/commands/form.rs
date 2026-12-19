use std::{
    fs,
    io::{Read, Write},
};

use clap::ArgMatches;
use revault_lockbox_api::{
    Error, FormDefinition, FormFieldDefinition, FormFieldKind, FormValue, LockboxPath, SecretString,
};

use super::context::{
    cli_error, default_vault, open_existing, open_for_reading, require_arg, Access, CliResult,
};
use super::output::{output_format_from_matches, print_records, OutputFormat};
use super::{default_lockbox_for_command, optional_lockbox_positionals, positional_values};
use crate::secret_prompt::prompt_secret;

pub(crate) fn run_matches(matches: &ArgMatches, access: &Access) -> CliResult<()> {
    let (command, sub) = matches
        .subcommand()
        .ok_or_else(|| Error::InvalidInput("missing forms command".to_string()))?;
    match command {
        "description" => {
            super::item_descriptions::run(sub, access, super::item_descriptions::Target::Record)
        }
        "definition-description" => {
            super::item_descriptions::run(sub, access, super::item_descriptions::Target::Definition)
        }
        "field-description" => {
            super::item_descriptions::run(sub, access, super::item_descriptions::Target::Field)
        }
        "define" => define_matches(sub, access),
        "definitions" => definitions_with_format(
            &[default_lockbox_for_command()?],
            access,
            output_format_from_matches(sub)?,
        ),
        "use" => use_vault_definition(
            &[required_value(sub, "form"), default_lockbox_for_command()?],
            access,
        ),
        "capture" => capture_definition(
            &optional_lockbox_positionals(
                sub.get_one::<String>("form")
                    .into_iter()
                    .chain(sub.get_one::<String>("new-name"))
                    .cloned()
                    .collect(),
                1,
            )?,
            access,
        ),
        "add" => add_matches(sub, access),
        "edit" => edit_matches(sub, access),
        "set" => set_matches(sub, access),
        "get" => get_matches(sub, access),
        "show" => inspect(
            &optional_lockbox_positionals(positional_values(sub, "args"), 1)?,
            access,
        ),
        "list" | "ls" => list_with_format(
            &optional_lockbox_positionals(positional_values(sub, "args"), 0)?,
            access,
            output_format_from_matches(sub)?,
        ),
        "remove" | "rm" | "delete" => remove(
            &optional_lockbox_positionals(positional_values(sub, "args"), 1)?,
            access,
        ),
        "move" | "mv" | "rename" => move_records(
            &optional_lockbox_positionals(positional_values(sub, "args"), 2)?,
            access,
        ),
        _ => Err(Error::InvalidInput(format!("unknown forms command: {command}")).into()),
    }
}

fn move_records(args: &[String], access: &Access) -> CliResult<()> {
    let lockbox_path = require_arg(args, 0, "lockbox")?;
    let source_pattern = require_arg(args, 1, "source path or glob")?;
    let destination = require_arg(args, 2, "destination path")?;
    let mut lb = open_existing(lockbox_path, access)?;
    let moves = lb
        .list_form_records()?
        .into_iter()
        .filter(|record| form_path_matches(source_pattern, record.path.as_str()))
        .map(|record| {
            let target = moved_form_path(source_pattern, record.path.as_str(), destination);
            Ok((record.path, LockboxPath::new(target)?))
        })
        .collect::<CliResult<Vec<_>>>()?;
    if moves.is_empty() {
        return Err(Error::NotFound(format!("no form records match {source_pattern}")).into());
    }
    lb.move_form_records(&moves)?;
    lb.commit()?;
    for (source, destination) in moves {
        println!("{source}\t{destination}\tmoved");
    }
    Ok(())
}

fn moved_form_path(pattern: &str, source: &str, destination: &str) -> String {
    let components = pattern
        .trim_start_matches('/')
        .split('/')
        .collect::<Vec<_>>();
    let wildcard = components
        .iter()
        .position(|component| component.contains('*') || component.contains('?'));
    let anchor_components = match wildcard {
        Some(index) => &components[..index],
        None => &components[..components.len().saturating_sub(1)],
    };
    let anchor = if anchor_components.is_empty() {
        "/".to_string()
    } else {
        format!("/{}", anchor_components.join("/"))
    };
    let relative = source
        .strip_prefix(&anchor)
        .unwrap_or(source)
        .trim_start_matches('/');
    format!("{}/{}", destination.trim_end_matches('/'), relative)
}

fn required_value(matches: &ArgMatches, name: &str) -> String {
    matches
        .get_one::<String>(name)
        .unwrap_or_else(|| panic!("clap did not provide required argument {name}"))
        .clone()
}

fn optional_value<'a>(matches: &'a ArgMatches, name: &str) -> Option<&'a str> {
    matches.get_one::<String>(name).map(String::as_str)
}

fn string_values(matches: &ArgMatches, name: &str) -> Vec<String> {
    matches
        .get_many::<String>(name)
        .map(|values| values.cloned().collect())
        .unwrap_or_default()
}

fn define_matches(matches: &ArgMatches, access: &Access) -> CliResult<()> {
    let args = optional_lockbox_positionals(positional_values(matches, "args"), 0)?;
    let lockbox_path = require_arg(&args, 0, "lockbox")?;
    let alias = args.get(1).cloned();
    let name = optional_value(matches, "name")
        .map(str::to_string)
        .or_else(|| alias.clone())
        .ok_or_else(|| {
            Error::InvalidInput("forms define requires an alias or --name".to_string())
        })?;
    let alias = alias.unwrap_or_else(|| default_form_alias(&name));
    let description = optional_value(matches, "description").unwrap_or_default();
    let type_id = optional_value(matches, "definition-id")
        .map(revault_lockbox_api::FormTypeId::new)
        .transpose()?;
    let fields = string_values(matches, "field")
        .iter()
        .map(|field| parse_field_spec(field))
        .collect::<CliResult<Vec<_>>>()?;
    define_options(
        lockbox_path,
        alias,
        name,
        description.to_string(),
        type_id,
        fields,
        access,
    )
}

fn define_options(
    lockbox_path: &str,
    alias: String,
    name: String,
    description: String,
    type_id: Option<revault_lockbox_api::FormTypeId>,
    fields: Vec<FormFieldDefinition>,
    access: &Access,
) -> CliResult<()> {
    let mut lb = open_existing(lockbox_path, access)?;
    // CLI field specifications omit guidance; preserve it for retained IDs.
    let mut fields = fields;
    let reference = type_id
        .as_ref()
        .map(ToString::to_string)
        .unwrap_or_else(|| alias.clone());
    match lb.resolve_form_definition(&reference) {
        Ok(previous) => {
            for field in &mut fields {
                field.description = previous
                    .fields
                    .iter()
                    .find(|old| old.id == field.id)
                    .and_then(|old| old.description.clone());
            }
        }
        Err(Error::NotFound(_)) => {}
        Err(error) => return Err(error.into()),
    }
    let definition = if let Some(type_id) = type_id {
        lb.define_form_with_type_id_and_description(type_id, &alias, &name, &description, fields)?
    } else {
        lb.define_form_with_description(&alias, &name, &description, fields)?
    };
    lb.commit()?;
    print_form_definition_saved(&definition);
    Ok(())
}

pub(crate) fn print_form_definition_saved(definition: &FormDefinition) {
    println!("Form definition saved.");
    println!("  alias: {}", definition.alias);
    println!("  definition_id: {}", definition.type_id);
    println!("  revision: {}", definition.revision);
    println!("  name: {}", definition.name);
    if !definition.description.is_empty() {
        println!("  description: {}", definition.description);
    }
    println!("  fields: {}", definition.fields.len());
}

pub(crate) fn default_form_alias(name: &str) -> String {
    let mut alias = String::new();
    let mut previous_separator = false;
    for ch in name.trim().chars() {
        if ch.is_ascii_alphanumeric() || ch == '_' {
            alias.push(ch.to_ascii_lowercase());
            previous_separator = false;
        } else if (ch == '-' || ch.is_whitespace()) && !alias.is_empty() && !previous_separator {
            alias.push('-');
            previous_separator = true;
        }
        if alias.len() >= 128 {
            break;
        }
    }
    while alias.ends_with('-') {
        alias.pop();
    }
    if alias.is_empty() {
        alias.push_str("form");
    }
    if !alias
        .chars()
        .next()
        .is_some_and(|ch| ch == '_' || ch.is_ascii_alphabetic())
    {
        alias.insert_str(0, "form-");
        alias.truncate(128);
        while alias.ends_with('-') {
            alias.pop();
        }
    }
    alias
}

fn use_vault_definition(args: &[String], access: &Access) -> CliResult<()> {
    let form_name = require_arg(args, 0, "form name")?;
    let lockbox_path = require_arg(args, 1, "lockbox")?;
    let vault = default_vault()?;
    let definition = vault.resolve_form_definition(form_name)?;
    let descriptions = vault.form_field_descriptions(&definition)?;
    drop(vault);
    let mut lb = open_existing(lockbox_path, access)?;
    let definition = lb.import_form_definition_with_descriptions(definition, descriptions)?;
    lb.commit()?;
    print_form_definition_saved(&definition);
    Ok(())
}

fn capture_definition(args: &[String], access: &Access) -> CliResult<()> {
    let lockbox_path = require_arg(args, 0, "lockbox")?;
    let form_name = require_arg(args, 1, "form name")?;
    let new_name = args.get(2).map(String::as_str);
    let lb = open_for_reading(lockbox_path, access)?;
    let mut definition = lb.resolve_form_definition(form_name)?;
    let descriptions = lb.form_field_descriptions(&definition)?;
    let vault = default_vault()?;
    if let Some(new_name) = new_name {
        definition.alias = new_name.to_string();
        definition.name = new_name.to_string();
    } else if let Ok(existing) = vault.resolve_form_definition(&definition.alias) {
        if existing.type_id != definition.type_id {
            return Err(Error::AlreadyExists(format!(
                "vault form definition alias {}; pass a new form name",
                definition.alias
            ))
            .into());
        }
    }
    let definition = vault.import_form_definition_with_descriptions(definition, descriptions)?;
    print_form_definition_saved(&definition);
    Ok(())
}

fn definitions_with_format(
    args: &[String],
    access: &Access,
    format: OutputFormat,
) -> CliResult<()> {
    let lockbox_path = require_arg(args, 0, "lockbox")?;
    let lb = open_for_reading(lockbox_path, access)?;
    let rows = lb
        .list_form_definitions()?
        .into_iter()
        .map(|definition| {
            vec![
                definition.alias,
                definition.type_id.to_string(),
                definition.revision.to_string(),
                definition.name,
                super::item_descriptions::description_cell(&definition.description, format),
                definition.fields.len().to_string(),
            ]
        })
        .collect::<Vec<_>>();
    print_records(
        &[
            "alias",
            "definition_id",
            "revision",
            "name",
            "description",
            "fields",
        ],
        rows,
        format,
    )?;
    Ok(())
}

fn add_matches(matches: &ArgMatches, access: &Access) -> CliResult<()> {
    let args = optional_lockbox_positionals(positional_values(matches, "args"), 1)?;
    let lockbox_path = require_arg(&args, 0, "lockbox")?;
    let path = form_record_path(require_arg(&args, 1, "form path")?)?;
    let form_type = required_value(matches, "type");
    let name = optional_value(matches, "name")
        .map(str::to_string)
        .unwrap_or_else(|| default_form_name(path.as_str()));
    let assignments = string_values(matches, "set")
        .iter()
        .map(|assignment| parse_field_assignment(assignment))
        .collect::<CliResult<Vec<_>>>()?;
    let interactive = matches.get_flag("interactive");
    let mut lb = open_existing(lockbox_path, access)?;
    lb.create_parent_dirs_for(&path)?;
    let record = lb.create_form_record(&path, &form_type, &name)?;
    let definition = lb.resolve_form_definition(record.type_id.as_str())?;
    apply_normal_field_assignments(&mut lb, &path, &definition, assignments)?;
    if interactive {
        fill_missing_fields_interactively(&mut lb, &path, &definition)?;
    }
    lb.commit()?;
    println!("{}\t{}\t{}", record.path, record.name, record.type_id);
    Ok(())
}

fn edit_matches(matches: &ArgMatches, access: &Access) -> CliResult<()> {
    let args = optional_lockbox_positionals(positional_values(matches, "args"), 1)?;
    let lockbox_path = require_arg(&args, 0, "lockbox")?;
    let path = form_record_path(require_arg(&args, 1, "form path")?)?;
    let assignments = string_values(matches, "set")
        .iter()
        .map(|assignment| parse_field_assignment(assignment))
        .collect::<CliResult<Vec<_>>>()?;
    let interactive = matches.get_flag("interactive");
    if assignments.is_empty() && !interactive {
        return Err(
            Error::InvalidInput("forms edit requires --set or --interactive".to_string()).into(),
        );
    }
    let mut lb = open_existing(lockbox_path, access)?;
    let record = lb
        .get_form_record(&path)?
        .ok_or_else(|| Error::NotFound(format!("form record {path}")))?;
    let definition = lb.resolve_form_definition(record.type_id.as_str())?;
    apply_normal_field_assignments(&mut lb, &path, &definition, assignments)?;
    if interactive {
        edit_fields_interactively(&mut lb, &path, &definition)?;
    }
    lb.commit()?;
    println!("Form updated: {path}");
    Ok(())
}

fn apply_normal_field_assignments(
    lb: &mut revault_lockbox_api::Lockbox,
    path: &LockboxPath,
    definition: &FormDefinition,
    assignments: Vec<(String, String)>,
) -> CliResult<()> {
    for (field_id, value) in assignments {
        let field = definition
            .fields
            .iter()
            .find(|field| field.id == field_id)
            .ok_or_else(|| Error::InvalidInput(format!("unknown form field: {field_id}")))?;
        if field.kind.is_secret() {
            return Err(Error::InvalidInput(format!(
                "field {field_id} is secret; use --interactive or forms set --secret --stdin"
            ))
            .into());
        }
        lb.set_form_field_normal(path, &field_id, &value)?;
    }
    Ok(())
}

fn set_matches(matches: &ArgMatches, access: &Access) -> CliResult<()> {
    let args = optional_lockbox_positionals(positional_values(matches, "args"), 1)?;
    let lockbox_path = require_arg(&args, 0, "lockbox")?;
    let (path, field_id) = super::helpers::form_selector(require_arg(&args, 1, "form selector")?)?;
    let path = form_record_path(path)?;
    let source = match (
        matches.get_flag("interactive"),
        matches.get_flag("stdin"),
        optional_value(matches, "explicit-value"),
        optional_value(matches, "file"),
        optional_value(matches, "from-env"),
        args.get(2),
    ) {
        (true, false, None, None, None, None) => FieldValueSource::Interactive,
        (false, true, None, None, None, None) => FieldValueSource::Stdin,
        (false, false, Some(value), None, None, None) => FieldValueSource::Value(value.to_string()),
        (false, false, None, Some(value), None, None) => FieldValueSource::File(value.to_string()),
        (false, false, None, None, Some(value), None) => {
            FieldValueSource::FromEnv(value.to_string())
        }
        (false, false, None, None, None, Some(value)) => FieldValueSource::Literal(value.clone()),
        _ => {
            return Err(Error::InvalidInput(
                "forms set accepts exactly one value source".to_string(),
            )
            .into())
        }
    };
    let mut lb = open_existing(lockbox_path, access)?;
    if matches.get_flag("secret") {
        let value = read_secret_value(source)?;
        lb.set_form_field_secret(&path, field_id, &value)?;
    } else {
        let value = read_normal_value(source)?;
        lb.set_form_field_normal(&path, field_id, &value)?;
    }
    lb.commit()?;
    println!("{path}\t{field_id}\tupdated");
    Ok(())
}

fn remove(args: &[String], access: &Access) -> CliResult<()> {
    let lockbox_path = require_arg(args, 0, "lockbox")?;
    let mut lb = open_existing(lockbox_path, access)?;
    let paths = args[1..]
        .iter()
        .map(|path| form_record_path(path))
        .collect::<CliResult<Vec<_>>>()?;
    for path in &paths {
        lb.delete_form_record(path)?;
    }
    lb.commit()?;
    for path in paths {
        println!("Form removed: {path}");
    }
    Ok(())
}

fn get_matches(matches: &ArgMatches, access: &Access) -> CliResult<()> {
    let args = optional_lockbox_positionals(positional_values(matches, "args"), 1)?;
    let (path, field_id) = super::helpers::form_selector(require_arg(&args, 1, "form selector")?)?;
    let request = FormGetRequest {
        lockbox_path: require_arg(&args, 0, "lockbox")?.to_string(),
        path: path.to_string(),
        field_id: field_id.to_string(),
        reveal_secret: matches.get_flag("secret"),
        output: optional_value(matches, "output").map(str::to_string),
        overwrite: matches.get_flag("overwrite"),
    };
    let path = form_record_path(&request.path)?;
    let lb = open_for_reading(&request.lockbox_path, access)?;
    let value = lb
        .get_form_field(&path, &request.field_id)?
        .ok_or_else(|| Error::NotFound(format!("form field {}", request.field_id)))?;
    match value.value {
        FormValue::Normal(value) => request.write_value(value.as_bytes())?,
        FormValue::Secret(value) if request.reveal_secret => {
            value.with_str(|value| request.write_value(value.as_bytes()))??;
        }
        FormValue::Secret(_) => {
            return Err(cli_error("field is secret; pass --secret to print it"));
        }
    }
    Ok(())
}

struct FormGetRequest {
    lockbox_path: String,
    path: String,
    field_id: String,
    reveal_secret: bool,
    output: Option<String>,
    overwrite: bool,
}

impl FormGetRequest {
    fn write_value(&self, bytes: &[u8]) -> CliResult<()> {
        if let Some(path) = &self.output {
            write_output_file(path, bytes, self.overwrite)?;
        } else {
            let stdout = std::io::stdout();
            let mut stdout = stdout.lock();
            stdout.write_all(bytes)?;
            stdout.write_all(b"\n")?;
        }
        Ok(())
    }
}

fn write_output_file(path: &str, bytes: &[u8], overwrite: bool) -> CliResult<()> {
    let mut options = fs::OpenOptions::new();
    options.write(true);
    if overwrite {
        options.create(true).truncate(true);
    } else {
        options.create_new(true);
    }
    configure_private_output_file(&mut options);
    let mut file = options.open(path).map_err(|err| {
        if err.kind() == std::io::ErrorKind::AlreadyExists {
            Error::AlreadyExists(path.to_string())
        } else {
            Error::Io(format!("create {path}: {err}"))
        }
    })?;
    set_private_output_permissions(&file)?;
    file.write_all(bytes)?;
    Ok(())
}

#[cfg(unix)]
fn configure_private_output_file(options: &mut fs::OpenOptions) {
    use std::os::unix::fs::OpenOptionsExt;

    options.mode(0o600);
}

#[cfg(not(unix))]
fn configure_private_output_file(_options: &mut fs::OpenOptions) {}

#[cfg(unix)]
fn set_private_output_permissions(file: &fs::File) -> CliResult<()> {
    use std::os::unix::fs::PermissionsExt;

    file.set_permissions(fs::Permissions::from_mode(0o600))?;
    Ok(())
}

#[cfg(not(unix))]
fn set_private_output_permissions(_file: &fs::File) -> CliResult<()> {
    Ok(())
}

fn inspect(args: &[String], access: &Access) -> CliResult<()> {
    let lockbox_path = require_arg(args, 0, "lockbox")?;
    let path = form_record_path(require_arg(args, 1, "form path")?)?;
    let lb = open_for_reading(lockbox_path, access)?;
    let record = lb
        .get_form_record(&path)?
        .ok_or_else(|| Error::NotFound(format!("form record {path}")))?;
    let definition = lb.resolve_form_definition(record.type_id.as_str())?;
    println!("path\t{}", record.path);
    println!("name\t{}", record.name);
    println!("alias\t{}", record.definition_alias);
    println!("definition_id\t{}", record.type_id);
    println!("revision\t{}", record.definition_revision);
    println!("guidance_revision\t{}", definition.revision);
    super::item_descriptions::print_description("definition-description", &definition.description);
    if let Some(description) = lb.form_record_description(&path)? {
        super::item_descriptions::print_description("description", &description);
    }
    let field_descriptions = lb.form_field_descriptions(&definition)?;
    for field in &definition.fields {
        let value = record
            .values
            .iter()
            .find(|value| value.field_id == field.id);
        let display = match value.map(|value| &value.value) {
            Some(FormValue::Normal(value)) => value.clone(),
            Some(FormValue::Secret(_)) => "<secret>".to_string(),
            None => String::new(),
        };
        println!("field\t{}\t{}\t{}", field.id, field.label, display);
        if let Some(description) = field_descriptions.get(&field.id) {
            super::item_descriptions::print_description(
                &format!("field-description {}", field.id),
                description,
            );
        }
    }
    for value in &record.values {
        if definition
            .fields
            .iter()
            .all(|field| field.id != value.field_id)
        {
            println!(
                "unknown-field\t{}\t{}",
                value.field_id, value.captured_label
            );
        }
    }
    Ok(())
}

fn list_with_format(args: &[String], access: &Access, format: OutputFormat) -> CliResult<()> {
    let lockbox_path = require_arg(args, 0, "lockbox")?;
    let pattern = args.get(1).map(String::as_str);
    let lb = open_for_reading(lockbox_path, access)?;
    let rows = lb
        .list_form_records()?
        .into_iter()
        .filter(|record| {
            pattern.is_none_or(|pattern| form_path_matches(pattern, record.path.as_str()))
        })
        .map(|record| -> CliResult<Vec<String>> {
            let description = lb.form_record_description(&record.path)?;
            Ok(vec![
                record.path.to_string(),
                record.name,
                record.definition_alias,
                record.type_id.to_string(),
                record.definition_revision.to_string(),
                super::item_descriptions::description_cell(
                    description.as_deref().unwrap_or_default(),
                    format,
                ),
            ])
        })
        .collect::<CliResult<Vec<_>>>()?;
    print_records(
        &[
            "path",
            "name",
            "alias",
            "definition_id",
            "revision",
            "description",
        ],
        rows,
        format,
    )?;
    Ok(())
}

enum FieldValueSource {
    Interactive,
    Literal(String),
    Value(String),
    File(String),
    Stdin,
    FromEnv(String),
}

pub(crate) fn parse_field_spec(spec: &str) -> CliResult<FormFieldDefinition> {
    let mut parts = spec.splitn(4, ':');
    let id = parts.next().unwrap_or_default().to_string();
    let kind = match parts.next() {
        Some(kind) => parse_field_kind(kind)?,
        None => FormFieldKind::Text,
    };
    let required = matches!(parts.next(), Some("required"));
    let label = parts
        .next()
        .filter(|label| !label.is_empty())
        .unwrap_or(&id)
        .to_string();
    Ok(FormFieldDefinition {
        description: None,
        id,
        label,
        kind,
        required,
    })
}

fn parse_field_assignment(spec: &str) -> CliResult<(String, String)> {
    let Some((field, value)) = spec.split_once('=') else {
        return Err(
            Error::InvalidInput("form field assignment must be FIELD=VALUE".to_string()).into(),
        );
    };
    if field.is_empty() {
        return Err(Error::InvalidInput("form field id cannot be empty".to_string()).into());
    }
    Ok((field.to_string(), value.to_string()))
}

fn default_form_name(path: &str) -> String {
    path.trim_end_matches('/')
        .rsplit('/')
        .find(|part| !part.is_empty())
        .unwrap_or("form")
        .to_string()
}

fn fill_missing_fields_interactively(
    lb: &mut revault_lockbox_api::Lockbox,
    path: &LockboxPath,
    definition: &revault_lockbox_api::FormDefinition,
) -> CliResult<()> {
    let record = lb
        .get_form_record(path)?
        .ok_or_else(|| Error::NotFound(format!("form record {path}")))?;
    for field in &definition.fields {
        if record.values.iter().any(|value| value.field_id == field.id) {
            continue;
        }
        if field.kind.is_secret() {
            let value = prompt_secret(&format!("{}: ", field.label))?;
            if !field.required && value.is_empty() {
                continue;
            }
            lb.set_form_field_secret(path, &field.id, &value)?;
        } else {
            let value = prompt_normal_field(&field.label)?;
            if !field.required && value.is_empty() {
                continue;
            }
            lb.set_form_field_normal(path, &field.id, &value)?;
        }
    }
    Ok(())
}

fn edit_fields_interactively(
    lb: &mut revault_lockbox_api::Lockbox,
    path: &LockboxPath,
    definition: &revault_lockbox_api::FormDefinition,
) -> CliResult<()> {
    let record = lb
        .get_form_record(path)?
        .ok_or_else(|| Error::NotFound(format!("form record {path}")))?;
    for field in &definition.fields {
        let existing = record
            .values
            .iter()
            .find(|value| value.field_id == field.id)
            .map(|value| &value.value);
        if field.kind.is_secret() {
            let value = prompt_secret(&format!("{}: ", field.label))?;
            if value.is_empty() && (existing.is_some() || !field.required) {
                continue;
            }
            lb.set_form_field_secret(path, &field.id, &value)?;
        } else {
            let existing_normal = match existing {
                Some(FormValue::Normal(value)) => Some(value.as_str()),
                _ => None,
            };
            let value = prompt_normal_field_with_default(&field.label, existing_normal)?;
            if value.is_empty() && (existing.is_some() || !field.required) {
                continue;
            }
            lb.set_form_field_normal(path, &field.id, &value)?;
        }
    }
    Ok(())
}

fn prompt_normal_field(label: &str) -> CliResult<String> {
    prompt_normal_field_with_default(label, None)
}

fn prompt_normal_field_with_default(label: &str, default: Option<&str>) -> CliResult<String> {
    if let Some(default) = default {
        print!("{label} [{default}]: ");
    } else {
        print!("{label}: ");
    }
    std::io::stdout().flush()?;
    let mut value = String::new();
    std::io::stdin().read_line(&mut value)?;
    Ok(trim_trailing_newline(value))
}

fn parse_field_kind(value: &str) -> CliResult<FormFieldKind> {
    match value {
        "text" => Ok(FormFieldKind::Text),
        "secret" | "password" => Ok(FormFieldKind::Secret),
        "url" => Ok(FormFieldKind::Url),
        "email" => Ok(FormFieldKind::Email),
        "date" => Ok(FormFieldKind::Date),
        "month" => Ok(FormFieldKind::Month),
        "notes" => Ok(FormFieldKind::Notes),
        "number" => Ok(FormFieldKind::Number),
        _ => Err(Error::InvalidInput(format!("unsupported form field kind: {value}")).into()),
    }
}

fn read_normal_value(source: FieldValueSource) -> CliResult<String> {
    Ok(match source {
        FieldValueSource::Interactive => prompt_normal_field("Value")?,
        FieldValueSource::Literal(value) => value,
        FieldValueSource::Value(value) => value,
        FieldValueSource::File(path) => trim_trailing_newline(String::from_utf8(fs::read(path)?)?),
        FieldValueSource::Stdin => {
            let mut value = String::new();
            std::io::stdin().lock().read_to_string(&mut value)?;
            trim_trailing_newline(value)
        }
        FieldValueSource::FromEnv(name) => std::env::var(name)?,
    })
}

fn read_secret_value(source: FieldValueSource) -> CliResult<SecretString> {
    match &source {
        FieldValueSource::Literal(_) | FieldValueSource::Value(_) => {
            return Err(Error::InvalidInput(
                "secret form fields require --stdin, --file, --interactive, or --from-env"
                    .to_string(),
            )
            .into());
        }
        FieldValueSource::Interactive => return Ok(prompt_secret("Secret value: ")?),
        FieldValueSource::FromEnv(name) => {
            return SecretString::try_from_env(name)?
                .ok_or_else(|| Error::InvalidInput(format!("{name} is not set")).into());
        }
        FieldValueSource::File(_) | FieldValueSource::Stdin => {}
    }
    let value = read_normal_value(source)?;
    Ok(SecretString::try_from_bytes(value.into_bytes())?)
}

fn trim_trailing_newline(mut value: String) -> String {
    if value.ends_with('\n') {
        value.pop();
        if value.ends_with('\r') {
            value.pop();
        }
    }
    value
}

pub(crate) fn form_record_path(value: &str) -> CliResult<LockboxPath> {
    let value = if value.starts_with('/') {
        value.to_string()
    } else {
        format!("/{value}")
    };
    Ok(LockboxPath::new(value)?)
}

fn form_path_matches(pattern: &str, path: &str) -> bool {
    if pattern.contains('*') || pattern.contains('?') {
        let pattern = pattern.trim_start_matches('/');
        let path = path.trim_start_matches('/');
        return glob_matches(pattern, path);
    }
    let pattern = if pattern.starts_with('/') {
        pattern.to_string()
    } else {
        format!("/{pattern}")
    };
    path == pattern
        || path
            .strip_prefix(&pattern)
            .is_some_and(|rest| rest.starts_with('/'))
}

fn glob_matches(pattern: &str, text: &str) -> bool {
    glob_match_parts(
        &pattern.split('/').collect::<Vec<_>>(),
        &text.split('/').collect::<Vec<_>>(),
    )
}

fn glob_match_parts(pattern: &[&str], text: &[&str]) -> bool {
    if pattern.is_empty() {
        return text.is_empty();
    }
    if pattern[0] == "**" {
        return glob_match_parts(&pattern[1..], text)
            || (!text.is_empty() && glob_match_parts(pattern, &text[1..]));
    }
    !text.is_empty()
        && glob_match_component(pattern[0], text[0])
        && glob_match_parts(&pattern[1..], &text[1..])
}

fn glob_match_component(pattern: &str, text: &str) -> bool {
    let pattern = pattern.as_bytes();
    let text = text.as_bytes();
    let (mut pattern_index, mut text_index, mut star, mut checkpoint) = (0, 0, None, 0);
    while text_index < text.len() {
        if pattern_index < pattern.len()
            && (pattern[pattern_index] == b'?' || pattern[pattern_index] == text[text_index])
        {
            pattern_index += 1;
            text_index += 1;
        } else if pattern_index < pattern.len() && pattern[pattern_index] == b'*' {
            star = Some(pattern_index);
            pattern_index += 1;
            checkpoint = text_index;
        } else if let Some(star_index) = star {
            pattern_index = star_index + 1;
            checkpoint += 1;
            text_index = checkpoint;
        } else {
            return false;
        }
    }
    while pattern_index < pattern.len() && pattern[pattern_index] == b'*' {
        pattern_index += 1;
    }
    pattern_index == pattern.len()
}

#[cfg(test)]
mod move_tests {
    use super::{form_path_matches, moved_form_path};

    #[test]
    fn root_glob_only_matches_root_records() {
        assert!(form_path_matches("/*", "/TMP"));
        assert!(!form_path_matches("/*", "/work/github"));
        assert!(form_path_matches("/**", "/work/github"));
    }

    #[test]
    fn root_glob_preserves_form_record_names() {
        assert_eq!(moved_form_path("/*", "/TMP", "/dev"), "/dev/TMP");
        assert_eq!(moved_form_path("/*", "/MODE", "/dev"), "/dev/MODE");
        assert_eq!(moved_form_path("/*", "/MODE", "/dev/"), "/dev/MODE");
        assert_eq!(moved_form_path("/*", "/MODE", "/"), "/MODE");
    }
}

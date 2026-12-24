//! Literal text rules: `$` interpolation is refused, and string commands become words.

use super::*;

const INTERPOLATION_REMEDY: &str =
    "variable interpolation is not supported; write the value out, or `$$` for a literal dollar";

/// Refuse `$NAME`/`${NAME}` in every value under `path`, and turn `$$` into `$`.
///
/// Planning such text verbatim would give a service a value Compose never gives it.
/// Extension fields (`x-*`) are never planned, so they are left alone.
pub(crate) fn resolve_dollars(value: Value, path: &str) -> Result<Value, ComposeError> {
    match value {
        Value::String(text) if text.contains('$') => {
            unescape_dollars(&text, path).map(Value::String)
        }
        Value::Sequence(values) => values
            .into_iter()
            .enumerate()
            .map(|(index, value)| resolve_dollars(value, &format!("{path}[{index}]")))
            .collect::<Result<Vec<_>, _>>()
            .map(Value::Sequence),
        Value::Mapping(entries) => entries
            .into_iter()
            .map(|(key, value)| {
                let field = match key.as_str() {
                    Some(name) if name.starts_with("x-") => return Ok((key, value)),
                    Some(name) if path.is_empty() => name.to_owned(),
                    Some(name) => format!("{path}.{name}"),
                    None => path.to_owned(),
                };
                Ok((key, resolve_dollars(value, &field)?))
            })
            .collect::<Result<Mapping, _>>()
            .map(Value::Mapping),
        other => Ok(other),
    }
}

fn unescape_dollars(text: &str, path: &str) -> Result<String, ComposeError> {
    let mut output = String::with_capacity(text.len());
    let mut characters = text.chars();
    while let Some(character) = characters.next() {
        if character == '$' && characters.next() != Some('$') {
            return Err(ComposeError::unsupported(path, INTERPOLATION_REMEDY));
        }
        output.push(character);
    }
    Ok(output)
}

/// Split a string-form command as Compose does: POSIX quoting, no expansion.
pub(crate) fn split_words(text: &str, path: &str) -> Result<Vec<String>, ComposeError> {
    let unterminated = || invalid(path, "command has an unterminated quote or escape");
    let mut words = Vec::new();
    let mut word: Option<String> = None;
    let mut characters = text.chars();
    while let Some(character) = characters.next() {
        match character {
            space if space.is_ascii_whitespace() => words.extend(word.take()),
            '\'' => {
                let word = word.get_or_insert_default();
                loop {
                    match characters.next().ok_or_else(unterminated)? {
                        '\'' => break,
                        quoted => word.push(quoted),
                    }
                }
            }
            '"' => {
                let word = word.get_or_insert_default();
                loop {
                    match characters.next().ok_or_else(unterminated)? {
                        '"' => break,
                        '\\' => match characters.next().ok_or_else(unterminated)? {
                            escaped @ ('"' | '\\' | '$' | '`') => word.push(escaped),
                            other => word.extend(['\\', other]),
                        },
                        quoted => word.push(quoted),
                    }
                }
            }
            '\\' => word
                .get_or_insert_default()
                .push(characters.next().ok_or_else(unterminated)?),
            other => word.get_or_insert_default().push(other),
        }
    }
    words.extend(word);
    Ok(words)
}

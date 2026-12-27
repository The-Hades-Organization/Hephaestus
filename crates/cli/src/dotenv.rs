//! Reader of `.env` files (the one in Docker Compose's `env_file`) for `hephaestus env import`.
//!
//! Errors give the line and the reason, never the content: the file holds secrets.

use hephaestus_api::tr;
use std::collections::BTreeMap;

/// Why a line was refused. The text has no excerpt of the file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reason {
    MissingEquals,
    InvalidName,
    UnterminatedQuote,
    TextAfterQuote,
    BadEscape,
    ControlCharacter,
}

impl Reason {
    pub fn text(self) -> &'static str {
        match self {
            Self::MissingEquals => tr(
                "missing `=` between the name and the value",
                "falta o `=` entre o nome e o valor",
            ),
            Self::InvalidName => tr(
                "invalid variable name (letters, digits and `_`, not starting with a digit)",
                "nome de variável inválido (letras, dígitos e `_`, sem começar por dígito)",
            ),
            Self::UnterminatedQuote => tr(
                "unclosed quotes on the line (a value over several lines is not accepted)",
                "aspas não fechadas na linha (valor em várias linhas não é aceito)",
            ),
            Self::TextAfterQuote => tr(
                "there is text after the closing quotes",
                "há texto depois das aspas que fecham o valor",
            ),
            Self::BadEscape => tr(
                "unknown escape inside double quotes",
                "escape desconhecido dentro de aspas duplas",
            ),
            Self::ControlCharacter => tr(
                "the value has a line break or a null byte",
                "o valor tem quebra de linha ou byte nulo",
            ),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DotenvError {
    /// Line of the file, starting at 1.
    pub line: usize,
    pub reason: Reason,
}

const EXPORT_PREFIX: &str = "export ";

/// Reads the text of a `.env`: `NAME=value`, `export NAME=value`, comments with `#`, single quotes (literal)
/// and double quotes (with `\\`, `\"`, `\n`, `\r` and `\t`). An unquoted value ends at ` #`. There is no `$`
/// interpolation. For a repeated name the last line wins.
pub fn parse(text: &str) -> Result<BTreeMap<String, String>, DotenvError> {
    let mut vars = BTreeMap::new();
    for (index, raw) in text.lines().enumerate() {
        let fail = |reason| DotenvError {
            line: index + 1,
            reason,
        };
        let line = raw.trim_start_matches('\u{feff}').trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let line = line
            .strip_prefix(EXPORT_PREFIX)
            .map_or(line, str::trim_start);
        let (name, rest) = line
            .split_once('=')
            .ok_or_else(|| fail(Reason::MissingEquals))?;
        let name = name.trim_end();
        if !valid_name(name) {
            return Err(fail(Reason::InvalidName));
        }
        let value = parse_value(rest.trim_start()).map_err(fail)?;
        if value.contains('\0') {
            return Err(fail(Reason::ControlCharacter));
        }
        vars.insert(name.to_string(), value);
    }
    Ok(vars)
}

fn valid_name(name: &str) -> bool {
    let mut chars = name.chars();
    chars
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

fn parse_value(rest: &str) -> Result<String, Reason> {
    if let Some(inner) = rest.strip_prefix('\'') {
        let end = inner.find('\'').ok_or(Reason::UnterminatedQuote)?;
        ensure_only_comment(&inner[end + 1..])?;
        return Ok(inner[..end].to_string());
    }
    if let Some(inner) = rest.strip_prefix('"') {
        return parse_double_quoted(inner);
    }
    let end = rest.find(" #").unwrap_or(rest.len());
    Ok(rest[..end].trim_end().to_string())
}

fn parse_double_quoted(inner: &str) -> Result<String, Reason> {
    let mut value = String::new();
    let mut chars = inner.char_indices();
    while let Some((index, c)) = chars.next() {
        match c {
            '"' => {
                ensure_only_comment(&inner[index + 1..])?;
                return Ok(value);
            }
            '\\' => match chars.next().map(|(_, escaped)| escaped) {
                Some('\\') => value.push('\\'),
                Some('"') => value.push('"'),
                Some('n') => value.push('\n'),
                Some('r') => value.push('\r'),
                Some('t') => value.push('\t'),
                _ => return Err(Reason::BadEscape),
            },
            other => value.push(other),
        }
    }
    Err(Reason::UnterminatedQuote)
}

fn ensure_only_comment(after: &str) -> Result<(), Reason> {
    let after = after.trim();
    if after.is_empty() || after.starts_with('#') {
        Ok(())
    } else {
        Err(Reason::TextAfterQuote)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn one(text: &str, name: &str) -> String {
        parse(text).unwrap().remove(name).unwrap()
    }

    #[test]
    fn plain_export_and_comment_lines() {
        let vars = parse("# c\n\nA=1\nexport B = x y # nota\n  C=\n").unwrap();
        assert_eq!(vars["A"], "1");
        assert_eq!(vars["B"], "x y");
        assert_eq!(vars["C"], "");
    }

    #[test]
    fn single_quotes_are_literal_and_double_quotes_unescape() {
        assert_eq!(one("A='a\\n$b # c'", "A"), "a\\n$b # c");
        assert_eq!(one("A=\"a\\\"b\\\\c\\n\" # fim", "A"), "a\"b\\c\n");
    }

    #[test]
    fn a_hash_without_a_space_stays_in_the_value_and_equals_signs_too() {
        assert_eq!(
            one("URL=postgres://u:p@h/db?x=1#frag", "URL"),
            "postgres://u:p@h/db?x=1#frag"
        );
    }

    #[test]
    fn the_last_duplicate_wins() {
        assert_eq!(one("A=1\nA=2", "A"), "2");
    }

    #[test]
    fn errors_carry_the_line_and_never_the_value() {
        let cases = [
            ("A=1\nsegredo-sem-igual", 2, Reason::MissingEquals),
            ("1A=x", 1, Reason::InvalidName),
            ("A b=x", 1, Reason::InvalidName),
            ("A=\"aberta", 1, Reason::UnterminatedQuote),
            ("A='aberta", 1, Reason::UnterminatedQuote),
            ("A=\"x\" y", 1, Reason::TextAfterQuote),
            ("A=\"\\q\"", 1, Reason::BadEscape),
            ("A=\"a\\u0000\"", 1, Reason::BadEscape),
        ];
        for (text, line, reason) in cases {
            let error = parse(text).unwrap_err();
            assert_eq!((error.line, error.reason), (line, reason), "{text}");
            assert!(!reason.text().contains("segredo"));
        }
    }

    #[test]
    fn empty_file_is_empty() {
        assert!(parse("").unwrap().is_empty());
        assert!(parse("# só comentário\n").unwrap().is_empty());
    }

    #[test]
    fn a_byte_order_mark_on_the_first_line_is_ignored() {
        assert_eq!(one("\u{feff}A=1", "A"), "1");
    }
}

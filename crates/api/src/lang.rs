//! Language of the texts that people read: English by default, Brazilian Portuguese by choice.
//!
//! The choice belongs to the process: the daemon takes it from its config and the CLI from `--lang` or
//! `HEPHAESTUS_LANG`. Both versions of a text sit side by side where it is used. Logs are always in
//! English.

use std::sync::atomic::{AtomicBool, Ordering};

use serde::{Deserialize, Serialize};

static PORTUGUESE: AtomicBool = AtomicBool::new(false);

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Lang {
    #[default]
    #[serde(rename = "en")]
    En,
    #[serde(rename = "pt-BR", alias = "pt-br", alias = "pt")]
    PtBr,
}

impl Lang {
    /// Value of the `lang` attribute in HTML.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::En => "en",
            Self::PtBr => "pt-BR",
        }
    }
}

impl std::str::FromStr for Lang {
    type Err = String;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        match text.to_ascii_lowercase().as_str() {
            "en" => Ok(Self::En),
            "pt-br" | "pt" => Ok(Self::PtBr),
            _ => Err("use en or pt-BR".to_string()),
        }
    }
}

/// Sets the language of the whole process.
pub fn set_lang(lang: Lang) {
    PORTUGUESE.store(lang == Lang::PtBr, Ordering::Relaxed);
}

pub fn lang() -> Lang {
    if PORTUGUESE.load(Ordering::Relaxed) {
        Lang::PtBr
    } else {
        Lang::En
    }
}

/// The version of a fixed text in the language of the process.
pub fn tr(en: &'static str, pt: &'static str) -> &'static str {
    match lang() {
        Lang::En => en,
        Lang::PtBr => pt,
    }
}

/// `format!` with one format string per language. Both take the same arguments.
#[macro_export]
macro_rules! tr {
    ($en:literal, $pt:literal $($args:tt)*) => {
        match $crate::lang() {
            $crate::Lang::En => ::std::format!($en $($args)*),
            $crate::Lang::PtBr => ::std::format!($pt $($args)*),
        }
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_language_is_read_without_caring_about_case() {
        assert_eq!("EN".parse(), Ok(Lang::En));
        for text in ["pt-BR", "pt-br", "pt"] {
            assert_eq!(text.parse(), Ok(Lang::PtBr));
        }
        assert!("fr".parse::<Lang>().is_err());
    }

    // The only test of this process that changes the language.
    #[test]
    fn texts_follow_the_language_of_the_process() {
        let name = "loja";
        assert_eq!(tr("no", "não"), "no");
        assert_eq!(tr!("app {name}: {}", "app {name}, {}", 1), "app loja: 1");
        set_lang(Lang::PtBr);
        assert_eq!(tr("no", "não"), "não");
        assert_eq!(tr!("app {name}: {}", "app {name}, {}", 1), "app loja, 1");
        set_lang(Lang::En);
    }
}

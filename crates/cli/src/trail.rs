//! Filtros e exportação da trilha de auditoria, no cliente.
//!
//! O servidor só pagina (`limit` e `before_id`); os filtros por app, ator, operação e intervalo
//! rodam aqui, sobre páginas do mais novo para o mais antigo. Tudo neste módulo é puro: o relógio
//! entra por parâmetro.

use hephaestus_api::AuditEntryView;
use hephaestus_api::tr;
use time::format_description::well_known::Rfc3339;
use time::{Duration, OffsetDateTime};

use crate::error::CliError;

/// Páginas lidas no máximo por consulta. Estourar é erro: truncar em silêncio esconderia registros.
pub const MAX_PAGES: usize = 500;
/// Tamanho de página pedido ao servidor (o teto dele).
pub const PAGE_SIZE: usize = 200;

#[derive(Debug, Default)]
pub struct Filter {
    pub app: Option<String>,
    pub actor: Option<String>,
    pub operation: Option<String>,
    pub since: Option<OffsetDateTime>,
    pub until: Option<OffsetDateTime>,
}

pub struct Bounds<'a> {
    pub since: Option<&'a str>,
    pub until: Option<&'a str>,
}

/// Instante RFC 3339, ou janela (`90s`, `10m`, `2h`, `1d`) contada para trás a partir de `now`.
pub fn parse_instant(text: &str, now: OffsetDateTime) -> Result<OffsetDateTime, CliError> {
    if let Ok(instant) = OffsetDateTime::parse(text, &Rfc3339) {
        return Ok(instant);
    }
    let unit_at = text.len().saturating_sub(1);
    let (digits, unit) = text.split_at_checked(unit_at).unwrap_or((text, ""));
    if !digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(bad_instant(text));
    }
    let amount: i64 = digits.parse().map_err(|_| bad_instant(text))?;
    let seconds_per_unit: i64 = match unit {
        "s" => 1,
        "m" => 60,
        "h" => 3_600,
        "d" => 86_400,
        _ => return Err(bad_instant(text)),
    };
    // `Duration::minutes` e afins entram em pânico no estouro; aqui o estouro vira erro de uso.
    let seconds = amount
        .checked_mul(seconds_per_unit)
        .ok_or_else(|| bad_instant(text))?;
    let window = Duration::seconds(seconds);
    now.checked_sub(window).ok_or_else(|| bad_instant(text))
}

fn bad_instant(text: &str) -> CliError {
    CliError::Usage(tr!(
        "invalid instant: {text:?}. Use RFC 3339 (2026-01-31T12:00:00Z) or a window such \
         as 90s, 10m, 2h, 1d",
        "instante inválido: {text:?}. Use RFC 3339 (2026-01-31T12:00:00Z) ou uma janela \
         como 90s, 10m, 2h, 1d"
    ))
}

impl Filter {
    pub fn build(
        app: Option<String>,
        actor: Option<String>,
        operation: Option<String>,
        bounds: &Bounds<'_>,
        now: OffsetDateTime,
    ) -> Result<Self, CliError> {
        let since = bounds
            .since
            .map(|text| parse_instant(text, now))
            .transpose()?;
        let until = bounds
            .until
            .map(|text| parse_instant(text, now))
            .transpose()?;
        if let (Some(since), Some(until)) = (since, until)
            && since > until
        {
            return Err(CliError::Usage(
                tr(
                    "--since is after --until: the range is empty",
                    "--since é depois de --until: o intervalo está vazio",
                )
                .to_string(),
            ));
        }
        Ok(Self {
            app,
            actor,
            operation,
            since,
            until,
        })
    }

    pub fn matches(&self, entry: &AuditEntryView) -> Result<bool, CliError> {
        if let Some(actor) = &self.actor
            && entry.actor != *actor
        {
            return Ok(false);
        }
        if let Some(operation) = &self.operation
            && entry.operation.as_deref() != Some(operation.as_str())
        {
            return Ok(false);
        }
        if let Some(app) = &self.app
            && !concerns_app(entry, app)
        {
            return Ok(false);
        }
        let at = instant_of(entry)?;
        Ok(
            self.since.is_none_or(|since| at >= since)
                && self.until.is_none_or(|until| at <= until),
        )
    }

    /// Páginas vêm do mais novo para o mais antigo: passou de `since`, o resto é anterior.
    pub fn is_before_range(&self, entry: &AuditEntryView) -> Result<bool, CliError> {
        let Some(since) = self.since else {
            return Ok(false);
        };
        Ok(instant_of(entry)? < since)
    }
}

fn instant_of(entry: &AuditEntryView) -> Result<OffsetDateTime, CliError> {
    OffsetDateTime::parse(&entry.at, &Rfc3339).map_err(|error| {
        CliError::Protocol(tr!(
            "record {} with an invalid instant {:?}: {error}",
            "registro {} com instante inválido {:?}: {error}",
            entry.id,
            entry.at
        ))
    })
}

/// O registro é do app se o parâmetro `app` da operação o nomeia, ou se o objeto da decisão
/// do Strig (`app.env@app:<nome>`) termina nele.
fn concerns_app(entry: &AuditEntryView, app: &str) -> bool {
    let by_params = entry
        .params
        .as_ref()
        .and_then(|params| params.get("app"))
        .and_then(serde_json::Value::as_str)
        == Some(app);
    by_params || entry.object.ends_with(&format!("app:{app}"))
}

/// Linha CSV de um registro. Texto que começa com `=`, `+`, `-`, `@`, tab ou CR leva um `'` na
/// frente: planilha não pode tratar conteúdo da trilha como fórmula.
pub const CSV_HEADER: &str = "id,at,actor,action,object,outcome,interface,operation,request_id,result,duration_ms,params,hash";

pub fn csv_row(entry: &AuditEntryView) -> String {
    let text = |value: &str| csv_text(value);
    let optional = |value: &Option<String>| csv_text(value.as_deref().unwrap_or(""));
    let params = entry
        .params
        .as_ref()
        .map(serde_json::Value::to_string)
        .unwrap_or_default();
    [
        entry.id.to_string(),
        text(&entry.at),
        text(&entry.actor),
        text(&entry.action),
        text(&entry.object),
        text(&entry.outcome),
        optional(&entry.interface),
        optional(&entry.operation),
        optional(&entry.request_id),
        optional(&entry.result),
        entry
            .duration_ms
            .map(|ms| ms.to_string())
            .unwrap_or_default(),
        csv_text(&params),
        text(&entry.hash),
    ]
    .join(",")
}

fn csv_text(value: &str) -> String {
    let guarded = if value.starts_with(['=', '+', '-', '@', '\t', '\r']) {
        format!("'{value}")
    } else {
        value.to_string()
    };
    if guarded.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", guarded.replace('"', "\"\""))
    } else {
        guarded
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn now() -> OffsetDateTime {
        OffsetDateTime::parse("2026-03-10T12:00:00Z", &Rfc3339).unwrap()
    }

    #[test]
    fn huge_window_is_a_usage_error_not_a_panic() {
        assert!(parse_instant("999999999999999999d", now()).is_err());
        assert!(parse_instant("9223372036854775807s", now()).is_err());
    }

    fn entry(id: i64, at: &str, actor: &str, operation: Option<&str>) -> AuditEntryView {
        AuditEntryView {
            id,
            at: at.to_string(),
            actor: actor.to_string(),
            action: "decision".to_string(),
            object: "app.create@app:blog".to_string(),
            outcome: "allowed".to_string(),
            interface: Some("cli".to_string()),
            operation: operation.map(str::to_string),
            request_id: None,
            result: Some("ok".to_string()),
            duration_ms: Some(3),
            params: Some(serde_json::json!({"app": "blog"})),
            hash: "abc".to_string(),
        }
    }

    #[test]
    fn instant_accepts_rfc3339_and_windows() {
        assert_eq!(
            parse_instant("2026-03-10T11:00:00Z", now()).unwrap(),
            now() - Duration::hours(1)
        );
        assert_eq!(
            parse_instant("90s", now()).unwrap(),
            now() - Duration::seconds(90)
        );
        assert_eq!(
            parse_instant("10m", now()).unwrap(),
            now() - Duration::minutes(10)
        );
        assert_eq!(
            parse_instant("2h", now()).unwrap(),
            now() - Duration::hours(2)
        );
        assert_eq!(
            parse_instant("7d", now()).unwrap(),
            now() - Duration::days(7)
        );
    }

    #[test]
    fn instant_rejects_garbage_with_a_usage_error() {
        for bad in ["", "h", "ontem", "10", "10x", "-5m", "2026-03-10"] {
            assert!(
                matches!(parse_instant(bad, now()), Err(CliError::Usage(_))),
                "{bad:?}"
            );
        }
    }

    #[test]
    fn inverted_range_is_a_usage_error() {
        let bounds = Bounds {
            since: Some("1h"),
            until: Some("2h"),
        };
        let error = Filter::build(None, None, None, &bounds, now()).unwrap_err();
        assert!(matches!(error, CliError::Usage(_)));
    }

    #[test]
    fn filter_matches_actor_operation_and_app() {
        let bounds = Bounds {
            since: None,
            until: None,
        };
        let filter = Filter::build(
            Some("blog".into()),
            Some("cli:alice".into()),
            Some("app.create".into()),
            &bounds,
            now(),
        )
        .unwrap();
        let hit = entry(1, "2026-03-10T10:00:00Z", "cli:alice", Some("app.create"));
        assert!(filter.matches(&hit).unwrap());
        assert!(
            !filter
                .matches(&entry(
                    2,
                    "2026-03-10T10:00:00Z",
                    "cli:bob",
                    Some("app.create")
                ))
                .unwrap()
        );
        assert!(
            !filter
                .matches(&entry(
                    3,
                    "2026-03-10T10:00:00Z",
                    "cli:alice",
                    Some("app.read")
                ))
                .unwrap()
        );
        assert!(
            !filter
                .matches(&entry(4, "2026-03-10T10:00:00Z", "cli:alice", None))
                .unwrap()
        );
    }

    #[test]
    fn app_filter_reads_params_or_the_decision_object_and_not_a_prefix() {
        let bounds = Bounds {
            since: None,
            until: None,
        };
        let filter = Filter::build(Some("blog".into()), None, None, &bounds, now()).unwrap();
        let mut by_object = entry(1, "2026-03-10T10:00:00Z", "cli:a", None);
        by_object.params = None;
        assert!(filter.matches(&by_object).unwrap());
        let mut other = entry(2, "2026-03-10T10:00:00Z", "cli:a", None);
        other.params = Some(serde_json::json!({"app": "blog2"}));
        other.object = "app.read@app:blog2".to_string();
        assert!(!filter.matches(&other).unwrap());
    }

    #[test]
    fn range_is_inclusive_and_stops_paging_before_since() {
        let bounds = Bounds {
            since: Some("2026-03-10T10:00:00Z"),
            until: Some("2026-03-10T11:00:00Z"),
        };
        let filter = Filter::build(None, None, None, &bounds, now()).unwrap();
        let at = |text: &str| entry(1, text, "cli:a", None);
        assert!(filter.matches(&at("2026-03-10T10:00:00Z")).unwrap());
        assert!(filter.matches(&at("2026-03-10T11:00:00Z")).unwrap());
        assert!(!filter.matches(&at("2026-03-10T11:00:01Z")).unwrap());
        assert!(!filter.matches(&at("2026-03-10T09:59:59Z")).unwrap());
        assert!(filter.is_before_range(&at("2026-03-10T09:59:59Z")).unwrap());
        assert!(!filter.is_before_range(&at("2026-03-10T10:00:00Z")).unwrap());
    }

    #[test]
    fn corrupt_instant_in_a_record_is_a_protocol_error() {
        let bounds = Bounds {
            since: None,
            until: None,
        };
        let filter = Filter::build(None, None, None, &bounds, now()).unwrap();
        let broken = entry(9, "ontem", "cli:a", None);
        assert!(matches!(
            filter.matches(&broken),
            Err(CliError::Protocol(_))
        ));
    }

    #[test]
    fn csv_quotes_fields_and_defuses_formulas() {
        assert_eq!(csv_text("simples"), "simples");
        assert_eq!(csv_text("a,b"), "\"a,b\"");
        assert_eq!(csv_text("diz \"oi\""), "\"diz \"\"oi\"\"\"");
        assert_eq!(csv_text("=1+1"), "'=1+1");
        assert_eq!(csv_text("@SUM(A1)"), "'@SUM(A1)");
        assert_eq!(csv_text("-2"), "'-2");
        assert_eq!(csv_text("+1,2"), "\"'+1,2\"");
        assert_eq!(csv_text(""), "");
    }

    #[test]
    fn csv_row_follows_the_header_columns() {
        let row = csv_row(&entry(
            7,
            "2026-03-10T10:00:00Z",
            "=cmd",
            Some("app.create"),
        ));
        assert_eq!(CSV_HEADER.split(',').count(), 13);
        assert!(
            row.starts_with("7,2026-03-10T10:00:00Z,'=cmd,decision,app.create@app:blog,allowed,")
        );
        assert!(row.contains("\"{\"\"app\"\":\"\"blog\"\"}\""), "{row}");
        assert!(
            row.ends_with(",3,\"{\"\"app\"\":\"\"blog\"\"}\",abc"),
            "{row}"
        );
    }
}

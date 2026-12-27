//! Metrics charts, drawn as SVG on the server. The output only holds formatted numbers and fixed
//! classes (nothing from external input), so it is safe to insert it unescaped in the template.
//! Colours live in the CSS, through the `chart-*` classes.

use std::fmt::Write as _;

use hephaestus_api::tr;
use hephaestus_api::{EventKind, EventView, HealthResult, MetricsSeries};
use time::OffsetDateTime;

use crate::event_screens::{Look, Shape, look};
use crate::global_screens::when_text;

const WIDTH: f64 = 600.0;
const HEIGHT: f64 = 120.0;
const PAD: f64 = 4.0;
const STRIP_HEIGHT: f64 = 10.0;

pub struct Charts {
    pub memory: String,
    pub cpu: String,
    pub health: String,
    pub empty: bool,
}

pub fn render(series: &MetricsSeries, memory_max_mb: u64) -> Charts {
    let count = series.points.len();
    if count == 0 {
        return Charts {
            memory: String::new(),
            cpu: String::new(),
            health: String::new(),
            empty: true,
        };
    }
    let memory: Vec<Option<f64>> = series
        .points
        .iter()
        .map(|point| {
            point
                .memory_bytes
                .map(|bytes| bytes as f64 / (1024.0 * 1024.0))
        })
        .collect();
    let cpu: Vec<Option<f64>> = series
        .points
        .iter()
        .map(|point| point.cpu_percent)
        .collect();
    let limit = memory_max_mb as f64;
    let memory_top = memory
        .iter()
        .flatten()
        .copied()
        .fold(limit, f64::max)
        .max(1.0);
    let cpu_top = cpu.iter().flatten().copied().fold(100.0, f64::max);
    Charts {
        memory: memory_area(&memory, memory_top, limit),
        cpu: line_chart(&cpu, cpu_top, "chart-cpu"),
        health: health_strip(series),
        empty: false,
    }
}

/// Cgroup memory (with the `MemoryMax` line) and CPU of the daemon itself. Without a readable limit
/// the limit line is not drawn. Falls back to the resident memory when the cgroup is not readable.
pub fn daemon_charts(status: &hephaestus_api::DaemonStatus) -> Charts {
    if status.points.is_empty() {
        return Charts {
            memory: String::new(),
            cpu: String::new(),
            health: String::new(),
            empty: true,
        };
    }
    const MIB: f64 = 1024.0 * 1024.0;
    let memory: Vec<Option<f64>> = status
        .points
        .iter()
        .map(|point| {
            point
                .cgroup_memory_bytes
                .or(point.rss_bytes)
                .map(|bytes| bytes as f64 / MIB)
        })
        .collect();
    let cpu: Vec<Option<f64>> = status
        .points
        .iter()
        .map(|point| point.cpu_percent)
        .collect();
    let limit = status
        .memory_limit_bytes
        .map_or(0.0, |bytes| bytes as f64 / MIB);
    let memory_top = memory
        .iter()
        .flatten()
        .copied()
        .fold(limit, f64::max)
        .max(1.0);
    let cpu_top = cpu.iter().flatten().copied().fold(100.0, f64::max);
    Charts {
        memory: memory_area(&memory, memory_top, limit),
        cpu: line_chart(&cpu, cpu_top, "chart-cpu"),
        health: String::new(),
        empty: false,
    }
}

fn x_at(index: usize, count: usize) -> f64 {
    if count <= 1 {
        return WIDTH / 2.0;
    }
    PAD + (WIDTH - 2.0 * PAD) * index as f64 / (count - 1) as f64
}

fn y_at(value: f64, top: f64) -> f64 {
    let clamped = value.clamp(0.0, top);
    HEIGHT - PAD - (HEIGHT - 2.0 * PAD) * clamped / top
}

/// Continuous stretches: a missing point breaks the line instead of being drawn as zero.
fn segments(values: &[Option<f64>], top: f64) -> Vec<Vec<(f64, f64)>> {
    let mut all = Vec::new();
    let mut current = Vec::new();
    for (index, value) in values.iter().enumerate() {
        match value {
            Some(value) => current.push((x_at(index, values.len()), y_at(*value, top))),
            None if !current.is_empty() => all.push(std::mem::take(&mut current)),
            None => {}
        }
    }
    if !current.is_empty() {
        all.push(current);
    }
    all
}

fn open(class: &str) -> String {
    format!(
        "<svg class=\"{class}\" viewBox=\"0 0 {WIDTH} {HEIGHT}\" preserveAspectRatio=\"none\" \
         role=\"img\" aria-hidden=\"true\" focusable=\"false\">"
    )
}

fn line_path(segment: &[(f64, f64)]) -> String {
    let mut path = String::new();
    for (index, (x, y)) in segment.iter().enumerate() {
        let command = if index == 0 { 'M' } else { 'L' };
        let _ = write!(path, "{command}{x:.1} {y:.1}");
    }
    path
}

fn line_chart(values: &[Option<f64>], top: f64, class: &str) -> String {
    let mut svg = open("chart");
    for segment in segments(values, top) {
        let path = line_path(&segment);
        let _ = write!(svg, "<path class=\"{class}\" d=\"{path}\"/>");
    }
    svg.push_str("</svg>");
    svg
}

fn memory_area(values: &[Option<f64>], top: f64, limit: f64) -> String {
    let mut svg = open("chart");
    let floor = HEIGHT - PAD;
    for segment in segments(values, top) {
        let path = line_path(&segment);
        if let (Some(first), Some(last)) = (segment.first(), segment.last()) {
            let _ = write!(
                svg,
                "<path class=\"chart-area\" d=\"{path}L{:.1} {floor:.1}L{:.1} {floor:.1}Z\"/>",
                last.0, first.0
            );
        }
        let _ = write!(svg, "<path class=\"chart-mem\" d=\"{path}\"/>");
    }
    if limit > 0.0 {
        let y = y_at(limit, top);
        let _ = write!(
            svg,
            "<line class=\"chart-limit\" x1=\"{PAD}\" x2=\"{:.1}\" y1=\"{y:.1}\" y2=\"{y:.1}\"/>",
            WIDTH - PAD
        );
    }
    svg.push_str("</svg>");
    svg
}

fn health_class(result: HealthResult) -> &'static str {
    match result {
        HealthResult::Healthy => "chart-ok",
        HealthResult::Unhealthy => "chart-bad",
        _ => "chart-idle",
    }
}

fn health_strip(series: &MetricsSeries) -> String {
    let count = series.points.len();
    let cell = (WIDTH - 2.0 * PAD) / count as f64;
    let mut svg = format!(
        "<svg class=\"chart-strip\" viewBox=\"0 0 {WIDTH} {STRIP_HEIGHT}\" \
         preserveAspectRatio=\"none\" role=\"img\" aria-hidden=\"true\" focusable=\"false\">"
    );
    for (index, point) in series.points.iter().enumerate() {
        let x = PAD + cell * index as f64;
        let class = health_class(point.health);
        let _ = write!(
            svg,
            "<rect class=\"{class}\" x=\"{x:.2}\" y=\"0\" width=\"{:.2}\" height=\"{STRIP_HEIGHT}\"/>",
            cell.max(0.5)
        );
    }
    svg.push_str("</svg>");
    svg
}

/// Side of each marker's box and half-width of the shape, in `viewBox` units (14 px).
const MARK_BOX: f64 = 14.0;
const MARK: f64 = 5.5;

/// Legend item: only the kinds that appear in the window.
pub struct LegendItem {
    pub glyph: &'static str,
    pub label: &'static str,
    pub tone: &'static str,
}

/// Event markers over the time axis of a chart.
pub struct EventStrip {
    pub svg: String,
    pub count: usize,
    pub legend: Vec<LegendItem>,
    pub label: String,
}

fn window_text(secs: u64) -> String {
    match secs {
        s if s < 7200 => format!("{} min", (s / 60).max(1)),
        s if s < 172_800 => format!("{} h", s / 3600),
        s => format!("{} d", s / 86_400),
    }
}

/// One marker: a small SVG of fixed size, placed by `left` in % of the axis width, so that the
/// shape does not distort when the chart stretches.
fn marker(look: Look, percent: f64, title: &str) -> String {
    let (x, y) = (MARK_BOX / 2.0, MARK_BOX / 2.0);
    let fill = if look.hollow { " ev-hollow" } else { "" };
    let class = format!("ev {}{fill}", look.tone);
    let r = MARK;
    let shape = match look.shape {
        Shape::TriUp => format!(
            "<polygon class=\"{class}\" points=\"{x:.1},{:.1} {:.1},{:.1} {:.1},{:.1}\"/>",
            y - r,
            x + r,
            y + r,
            x - r,
            y + r
        ),
        Shape::TriDown => format!(
            "<polygon class=\"{class}\" points=\"{x:.1},{:.1} {:.1},{:.1} {:.1},{:.1}\"/>",
            y + r,
            x + r,
            y - r,
            x - r,
            y - r
        ),
        Shape::Circle => format!("<circle class=\"{class}\" cx=\"{x:.1}\" cy=\"{y}\" r=\"{r}\"/>"),
        Shape::Square => format!(
            "<rect class=\"{class}\" x=\"{:.1}\" y=\"{:.1}\" width=\"{}\" height=\"{}\"/>",
            x - r * 0.85,
            y - r * 0.85,
            r * 1.7,
            r * 1.7
        ),
        Shape::Diamond => format!(
            "<polygon class=\"{class}\" points=\"{x:.1},{:.1} {:.1},{y} {x:.1},{:.1} {:.1},{y}\"/>",
            y - r,
            x + r,
            y + r,
            x - r
        ),
        Shape::Cross => format!(
            "<path class=\"{class} ev-line\" d=\"M{:.1} {:.1}L{:.1} {:.1}M{:.1} {:.1}L{:.1} {:.1}\"/>",
            x - r * 0.8,
            y - r * 0.8,
            x + r * 0.8,
            y + r * 0.8,
            x + r * 0.8,
            y - r * 0.8,
            x - r * 0.8,
            y + r * 0.8
        ),
        Shape::Dash => format!(
            "<path class=\"{class} ev-line\" d=\"M{:.1} {y}L{:.1} {y}\"/>",
            x - r,
            x + r
        ),
        Shape::Chevron => format!(
            "<path class=\"{class} ev-line\" d=\"M{:.1} {:.1}L{:.1} {y}L{:.1} {:.1}\"/>",
            x - r * 0.5,
            y - r,
            x + r * 0.5,
            x - r * 0.5,
            y + r
        ),
        Shape::Pipe => format!(
            "<path class=\"{class} ev-line\" d=\"M{x:.1} {:.1}L{x:.1} {:.1}\"/>",
            y - r,
            y + r
        ),
        Shape::Plus => format!(
            "<path class=\"{class} ev-line\" d=\"M{x:.1} {:.1}L{x:.1} {:.1}M{:.1} {y}L{:.1} {y}\"/>",
            y - r,
            y + r,
            x - r,
            x + r
        ),
    };
    format!(
        "<svg class=\"ev-m\" style=\"left:{percent:.2}%\" viewBox=\"0 0 {MARK_BOX} {MARK_BOX}\" \
         aria-hidden=\"true\" focusable=\"false\"><title>{title}</title>{shape}</svg>"
    )
}

/// Markers of the events in the window `[now - window_secs, now]`, aligned with the axis of the
/// charts above. The SVG carries only label and time (the detail stays in the list, escaped);
/// outside the window, nothing.
pub fn event_strip(events: &[EventView], window_secs: u64, now: OffsetDateTime) -> EventStrip {
    let window = window_secs.max(1) as f64;
    let start = now - time::Duration::seconds(i64::try_from(window_secs).unwrap_or(i64::MAX));
    let mut body = String::new();
    let mut count = 0;
    let mut present: Vec<EventKind> = Vec::new();
    for event in events {
        let Some(at) = crate::screens::parse_time(&event.at) else {
            continue;
        };
        let fraction = (at - start).as_seconds_f64() / window;
        if !(0.0..=1.0).contains(&fraction) {
            continue;
        }
        let look = look(event.kind);
        // Same margin as the charts above (PAD of WIDTH), so that x lines up with their axis.
        let percent = 100.0 * (PAD + (WIDTH - 2.0 * PAD) * fraction) / WIDTH;
        let title = format!("{} · {}", look.label, when_text(&event.at));
        body.push_str(&marker(look, percent, &title));
        count += 1;
        if !present.contains(&event.kind) {
            present.push(event.kind);
        }
    }
    let label = match count {
        0 => tr!(
            "No events in the last {}",
            "Nenhum evento nos últimos {}",
            window_text(window_secs)
        ),
        1 => tr!(
            "1 event in the last {}",
            "1 evento nos últimos {}",
            window_text(window_secs)
        ),
        n => tr!(
            "{n} events in the last {}",
            "{n} eventos nos últimos {}",
            window_text(window_secs)
        ),
    };
    let svg =
        format!("<div class=\"chart-events\" role=\"img\" aria-label=\"{label}\">{body}</div>");
    let legend = EventKind::ALL
        .into_iter()
        .chain([EventKind::Unknown])
        .filter(|kind| present.contains(kind))
        .map(|kind| {
            let look = look(kind);
            LegendItem {
                glyph: look.glyph,
                label: look.label,
                tone: look.tone,
            }
        })
        .collect();
    EventStrip {
        svg: if count == 0 { String::new() } else { svg },
        count,
        legend,
        label,
    }
}

const SPARK_W: f64 = 120.0;
const SPARK_H: f64 = 28.0;

/// Sparklines of a Fleet row: memory and CPU in SVG and the health strip, each with an accessible name.
pub struct Spark {
    pub memory: String,
    pub cpu: String,
    pub health: String,
    pub memory_label: String,
    pub cpu_label: String,
    pub health_label: String,
    /// Latest memory reading, in MB; `None` without a sample (stopped unit).
    pub memory_now_mb: Option<f64>,
    /// Latest CPU reading, in % of one core.
    pub cpu_now: Option<f64>,
}

fn spark_svg(
    values: &[Option<f64>],
    top: f64,
    limit: Option<f64>,
    class: &str,
    label: &str,
) -> String {
    let count = values.len();
    let x = |i: usize| {
        if count <= 1 {
            SPARK_W / 2.0
        } else {
            1.0 + (SPARK_W - 2.0) * i as f64 / (count - 1) as f64
        }
    };
    let y = |v: f64| SPARK_H - 2.0 - (SPARK_H - 4.0) * v.clamp(0.0, top) / top;
    let off = if values.iter().any(Option::is_some) {
        ""
    } else {
        " off"
    };
    let mut svg = format!(
        "<svg class=\"spark{off}\" viewBox=\"0 0 {SPARK_W} {SPARK_H}\" preserveAspectRatio=\"none\" \
         role=\"img\" aria-label=\"{label}\" focusable=\"false\">"
    );
    // The dashed limit line only exists where there is a reading to compare with it.
    if let Some(limit) = limit.filter(|_| off.is_empty()) {
        let ly = y(limit);
        let _ = write!(
            svg,
            "<line class=\"chart-limit\" x1=\"1\" x2=\"{:.0}\" y1=\"{ly:.1}\" y2=\"{ly:.1}\"/>",
            SPARK_W - 1.0
        );
    }
    let mut path = String::new();
    let mut pen_down = false;
    for (i, value) in values.iter().enumerate() {
        match value {
            Some(v) => {
                let command = if pen_down { 'L' } else { 'M' };
                let _ = write!(path, "{command}{:.1} {:.1}", x(i), y(*v));
                pen_down = true;
            }
            None => pen_down = false,
        }
    }
    if !path.is_empty() {
        let _ = write!(svg, "<path class=\"{class}\" d=\"{path}\"/>");
    }
    svg.push_str("</svg>");
    svg
}

/// `None` when there is no sample: the Fleet row shows "no data" instead of an empty chart.
pub fn spark(series: &MetricsSeries, memory_max_mb: u64) -> Option<Spark> {
    let count = series.points.len();
    if count == 0 {
        return None;
    }
    let memory: Vec<Option<f64>> = series
        .points
        .iter()
        .map(|p| p.memory_bytes.map(|b| b as f64 / (1024.0 * 1024.0)))
        .collect();
    let cpu: Vec<Option<f64>> = series.points.iter().map(|p| p.cpu_percent).collect();
    let limit = memory_max_mb as f64;
    let memory_top = memory
        .iter()
        .flatten()
        .copied()
        .fold(limit, f64::max)
        .max(1.0);
    let cpu_top = cpu.iter().flatten().copied().fold(100.0, f64::max);
    let last_mem = memory.iter().rev().flatten().next();
    let peak_cpu = cpu.iter().flatten().copied().fold(0.0, f64::max);
    let up = series
        .points
        .iter()
        .filter(|p| p.health == HealthResult::Healthy)
        .count();
    let down = series
        .points
        .iter()
        .filter(|p| p.health == HealthResult::Unhealthy)
        .count();
    let memory_label = last_mem.map_or_else(
        || {
            tr(
                "Memory over the last 24 hours: no reading",
                "Memória nas últimas 24 horas: sem leitura",
            )
            .to_string()
        },
        |mb| {
            tr!(
                "Memory over the last 24 hours: now {mb:.0} MB of {memory_max_mb}",
                "Memória nas últimas 24 horas: agora {mb:.0} MB de {memory_max_mb}"
            )
        },
    );
    let cpu_label = tr!(
        "CPU over the last 24 hours: peak of {peak_cpu:.0}% of one core",
        "CPU nas últimas 24 horas: pico de {peak_cpu:.0}% de um núcleo"
    );
    let health_label = tr!(
        "Health over the last 24 hours: answered in {up} of {count} intervals, failed in \
         {down}",
        "Health nas últimas 24 horas: respondeu em {up} de {count} intervalos, falhou em \
         {down}"
    );
    Some(Spark {
        memory: spark_svg(&memory, memory_top, Some(limit), "chart-mem", &memory_label),
        cpu: spark_svg(&cpu, cpu_top, None, "chart-cpu", &cpu_label),
        health: health_strip(series).replacen(
            "aria-hidden=\"true\"",
            &format!("aria-label=\"{health_label}\""),
            1,
        ),
        memory_label,
        cpu_label,
        health_label,
        memory_now_mb: last_mem.copied(),
        cpu_now: cpu.iter().rev().flatten().next().copied(),
    })
}

#[cfg(test)]
mod tests {
    use hephaestus_api::{MetricPoint, MetricsRange};

    use super::*;

    fn point(cpu: Option<f64>, memory_mb: Option<u64>, health: HealthResult) -> MetricPoint {
        MetricPoint {
            at: "2026-01-01T00:00:00Z".to_string(),
            cpu_percent: cpu,
            memory_bytes: memory_mb.map(|mb| mb * 1024 * 1024),
            health,
        }
    }

    fn series(points: Vec<MetricPoint>) -> MetricsSeries {
        MetricsSeries {
            app: "loja".to_string(),
            range: MetricsRange::Hour,
            step_secs: 60,
            points,
        }
    }

    #[test]
    fn empty_series_is_flagged_and_draws_nothing() {
        let charts = render(&series(vec![]), 256);
        assert!(charts.empty);
        assert!(charts.memory.is_empty() && charts.cpu.is_empty() && charts.health.is_empty());
    }

    #[test]
    fn memory_chart_has_area_line_and_limit() {
        let points = vec![
            point(Some(1.0), Some(100), HealthResult::Healthy),
            point(Some(2.0), Some(200), HealthResult::Healthy),
        ];
        let charts = render(&series(points), 256);
        assert!(!charts.empty);
        assert!(charts.memory.contains("chart-area"));
        assert!(charts.memory.contains("chart-mem"));
        assert!(charts.memory.contains("chart-limit"));
        assert!(charts.memory.starts_with("<svg") && charts.memory.ends_with("</svg>"));
    }

    #[test]
    fn missing_samples_break_the_line_instead_of_drawing_zero() {
        let points = vec![
            point(Some(10.0), None, HealthResult::Healthy),
            point(None, None, HealthResult::NotRunning),
            point(Some(20.0), None, HealthResult::Healthy),
        ];
        let charts = render(&series(points), 256);
        assert_eq!(charts.cpu.matches("<path").count(), 2);
    }

    #[test]
    fn scale_grows_past_the_limit_so_the_line_stays_inside_the_box() {
        let points = vec![point(None, Some(512), HealthResult::Healthy)];
        let charts = render(&series(points), 256);
        let top = y_at(512.0, 512.0);
        assert!((top - PAD).abs() < 1e-9);
        assert!(charts.memory.contains("chart-limit"));
    }

    #[test]
    fn health_strip_has_one_cell_per_point_with_its_class() {
        let points = vec![
            point(None, None, HealthResult::Healthy),
            point(None, None, HealthResult::Unhealthy),
            point(None, None, HealthResult::NotRunning),
        ];
        let charts = render(&series(points), 256);
        assert_eq!(charts.health.matches("<rect").count(), 3);
        assert!(charts.health.contains("chart-ok"));
        assert!(charts.health.contains("chart-bad"));
        assert!(charts.health.contains("chart-idle"));
    }

    #[test]
    fn spark_has_accessible_names_and_a_limit_line() {
        let points = vec![
            point(Some(3.0), Some(40), HealthResult::Healthy),
            point(Some(9.0), Some(41), HealthResult::Unhealthy),
        ];
        let spark = spark(&series(points), 256).unwrap();
        assert!(
            spark
                .memory
                .contains("aria-label=\"Memory over the last 24 hours: now 41 MB of 256\"")
        );
        assert!(spark.memory.contains("chart-limit"));
        assert!(spark.cpu.contains("peak of 9%"));
        assert!(spark.health.contains("answered in 1 of 2"));
        assert!(!spark.health.contains("aria-hidden"));
    }

    #[test]
    fn spark_of_an_empty_series_is_none() {
        assert!(spark(&series(vec![]), 256).is_none());
    }

    #[test]
    fn single_point_is_centered() {
        assert!((x_at(0, 1) - WIDTH / 2.0).abs() < 1e-9);
    }
}

/// Charts of the Health tab: availability bars per hour and the average latency line.
pub struct AvailabilityCharts {
    pub bars: String,
    pub latency: String,
    pub has_latency: bool,
    pub latency_top: String,
}

fn availability_class(percent: Option<f64>) -> &'static str {
    match percent {
        None => "chart-idle",
        Some(value) if value >= 99.0 => "chart-ok",
        Some(value) if value >= 90.0 => "chart-warn",
        Some(_) => "chart-bad",
    }
}

pub fn availability_charts(report: &hephaestus_api::AvailabilityReport) -> AvailabilityCharts {
    let count = report.points.len().max(1);
    let cell = (WIDTH - 2.0 * PAD) / count as f64;
    let mut bars = format!(
        "<svg class=\"chart-strip chart-avail\" viewBox=\"0 0 {WIDTH} {STRIP_HEIGHT}\" \
         preserveAspectRatio=\"none\" role=\"img\" aria-hidden=\"true\" focusable=\"false\">"
    );
    for (index, point) in report.points.iter().enumerate() {
        let x = PAD + cell * index as f64;
        let class = availability_class(point.availability_percent);
        let _ = write!(
            bars,
            "<rect class=\"{class}\" x=\"{x:.2}\" y=\"0\" width=\"{:.2}\" height=\"{STRIP_HEIGHT}\"/>",
            cell.max(0.5)
        );
    }
    bars.push_str("</svg>");
    let latency: Vec<Option<f64>> = report.points.iter().map(|p| p.latency_avg_ms).collect();
    let top = latency.iter().flatten().copied().fold(1.0, f64::max);
    let has_latency = latency.iter().any(Option::is_some);
    AvailabilityCharts {
        latency: if has_latency {
            line_chart(&latency, top, "chart-cpu")
        } else {
            String::new()
        },
        has_latency,
        latency_top: format!("{top:.0} ms"),
        bars,
    }
}

#[cfg(test)]
mod availability_tests {
    use super::*;

    #[test]
    fn availability_level_has_four_classes() {
        assert_eq!(availability_class(None), "chart-idle");
        assert_eq!(availability_class(Some(100.0)), "chart-ok");
        assert_eq!(availability_class(Some(95.0)), "chart-warn");
        assert_eq!(availability_class(Some(10.0)), "chart-bad");
    }

    fn event(kind: EventKind, at: &str, detail: Option<&str>) -> EventView {
        EventView {
            id: 1,
            app: "loja".into(),
            kind,
            at: at.into(),
            actor: None,
            detail: detail.map(Into::into),
            audit_id: None,
            release: None,
        }
    }

    fn noon() -> OffsetDateTime {
        OffsetDateTime::parse(
            "2026-01-01T12:00:00Z",
            &time::format_description::well_known::Rfc3339,
        )
        .unwrap()
    }

    #[test]
    fn event_markers_sit_at_their_share_of_the_window() {
        // 1 h window: 11:30 falls in the middle of the axis.
        let strip = event_strip(
            &[event(EventKind::Deploy, "2026-01-01T11:30:00Z", None)],
            3600,
            noon(),
        );
        assert!(strip.svg.contains("left:50.00%"), "{}", strip.svg);
        assert_eq!(strip.count, 1);
    }

    #[test]
    fn events_outside_the_window_are_not_drawn() {
        let strip = event_strip(
            &[
                event(EventKind::Crash, "2026-01-01T09:00:00Z", None),
                event(EventKind::Crash, "2026-01-01T13:00:00Z", None),
            ],
            3600,
            noon(),
        );
        assert_eq!(strip.count, 0);
        assert!(strip.svg.is_empty());
        assert_eq!(strip.label, "No events in the last 60 min");
    }

    #[test]
    fn the_strip_is_labelled_with_the_count() {
        let events = [
            event(EventKind::Crash, "2026-01-01T11:50:00Z", None),
            event(EventKind::HealthUp, "2026-01-01T11:55:00Z", None),
        ];
        let strip = event_strip(&events, 86_400, noon());
        assert!(strip.svg.contains("role=\"img\""));
        assert!(
            strip
                .svg
                .contains("aria-label=\"2 events in the last 24 h\"")
        );
        assert_eq!(strip.legend.len(), 2);
    }

    #[test]
    fn each_kind_draws_a_distinct_marker() {
        let mut seen = std::collections::HashSet::new();
        for kind in EventKind::ALL {
            let strip = event_strip(&[event(kind, "2026-01-01T11:30:00Z", None)], 3600, noon());
            // The instant is the same, so x is equal: what differs is the geometry and the class.
            let shape = strip.svg.split("</title>").nth(1).unwrap().to_string();
            assert!(seen.insert(shape), "marcador repetido em {kind:?}");
        }
    }

    #[test]
    fn the_svg_never_carries_the_detail() {
        let strip = event_strip(
            &[event(
                EventKind::Crash,
                "2026-01-01T11:30:00Z",
                Some("<script>alert(1)</script> segredo"),
            )],
            3600,
            noon(),
        );
        assert!(!strip.svg.contains("segredo") && !strip.svg.contains("<script"));
        assert!(strip.svg.contains("<title>Crash · "));
    }
}

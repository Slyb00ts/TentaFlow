// =============================================================================
// File: documents/charts.rs - charts drawn from geometry computed here
// Purpose: one chart implementation for every format. The geometry (scale,
//          bars, line points, pie slices) is computed in Rust and emitted as
//          Typst primitives, so the PDF gets vector charts and DOCX/PPTX get
//          the same picture rendered to PNG. Colors and number formats come
//          from the brand kit; no chart library, no external process.
// =============================================================================

use std::collections::HashMap;
use std::f64::consts::PI;

use super::brand::BrandKit;
use super::spec::{CellFormat, Chart, ChartKind};
use super::typst_engine::{self, color, font_list, num, str_lit, TypstJob};
use super::{RenderContext, RenderError};

const TITLE_H: f64 = 18.0;
const LEGEND_ROW_H: f64 = 14.0;
const AXIS_LABEL_W: f64 = 46.0;
const CATEGORY_LABEL_H: f64 = 16.0;
const FONT_PT: f64 = 7.5;

/// A number short enough for an axis tick: 4 100 000 -> "4,1 mln".
pub fn format_compact(brand: &BrandKit, value: f64, format: CellFormat) -> String {
    if format == CellFormat::Percent {
        return brand.format_value(value, CellFormat::Percent);
    }
    let (thousand, million, billion) = match brand.locale.as_str() {
        "en" => ("K", "M", "B"),
        "de" => ("Tsd.", "Mio.", "Mrd."),
        "es" => ("mil", "M", "mil M"),
        "fr" => ("k", "M", "Md"),
        _ => ("tys.", "mln", "mld"),
    };
    let abs = value.abs();
    let (scaled, unit) = if abs >= 1e9 {
        (value / 1e9, billion)
    } else if abs >= 1e6 {
        (value / 1e6, million)
    } else if abs >= 1e4 {
        (value / 1e3, thousand)
    } else {
        return brand.format_value(value, CellFormat::Number);
    };
    let decimals = if (scaled - scaled.round()).abs() < 0.05 {
        0
    } else {
        1
    };
    let space = if brand.locale == "en" { "" } else { "\u{a0}" };
    format!("{}{space}{unit}", brand.format_decimal(scaled, decimals))
}

/// Tick values covering [lo, hi] at a "nice" step (1, 2, 2.5, 5 x 10^n).
fn nice_ticks(lo: f64, hi: f64, target: usize) -> Vec<f64> {
    let span = (hi - lo).abs().max(f64::EPSILON);
    let raw = span / target.max(1) as f64;
    let magnitude = 10f64.powf(raw.log10().floor());
    let step = [1.0, 2.0, 2.5, 5.0, 10.0]
        .iter()
        .map(|m| m * magnitude)
        .find(|s| *s >= raw)
        .unwrap_or(10.0 * magnitude);
    let start = (lo / step).floor() * step;
    let end = (hi / step).ceil() * step;
    let mut ticks = Vec::new();
    let mut v = start;
    while v <= end + step * 0.5 && ticks.len() < 50 {
        ticks.push(if v.abs() < step * 1e-9 { 0.0 } else { v });
        v += step;
    }
    ticks
}

struct Canvas {
    items: Vec<String>,
}

impl Canvas {
    fn place(&mut self, x: f64, y: f64, body: String) {
        self.items.push(format!(
            "place(top + left, dx: {}pt, dy: {}pt, {body})",
            num(x),
            num(y)
        ));
    }

    fn rect(&mut self, x: f64, y: f64, w: f64, h: f64, fill: &str) {
        if w <= 0.0 || h <= 0.0 {
            return;
        }
        self.place(
            x,
            y,
            format!(
                "rect(width: {}pt, height: {}pt, fill: {}, stroke: none)",
                num(w),
                num(h),
                color(fill)
            ),
        );
    }

    fn hline(&mut self, x: f64, y: f64, w: f64, stroke: &str) {
        self.place(
            x,
            y,
            format!("line(length: {}pt, stroke: {stroke})", num(w)),
        );
    }

    /// Text in a box of `w` points, aligned inside it.
    fn label(&mut self, x: f64, y: f64, w: f64, align: &str, text: &str, fill: &str, bold: bool) {
        let weight = if bold { ", weight: \"bold\"" } else { "" };
        self.place(
            x,
            y,
            format!(
                "box(width: {}pt, height: {}pt, clip: true, align({align}, text(size: {}pt, fill: {}{weight}, {})))",
                num(w.max(1.0)),
                num(FONT_PT * 1.6),
                num(FONT_PT),
                color(fill),
                str_lit(text)
            ),
        );
    }

    fn finish(self, width: f64, height: f64) -> String {
        format!(
            "box(width: {}pt, height: {}pt, {{\n{}\n}})",
            num(width),
            num(height),
            self.items.join("\n")
        )
    }
}

/// Typst code (one expression) drawing `chart` in a `width` x `height` box.
pub fn chart_markup(chart: &Chart, brand: &BrandKit, width: f64, height: f64) -> String {
    let mut canvas = Canvas { items: Vec::new() };
    let text_color = brand.colors.text.clone();
    let mut top = 0.0;
    if let Some(title) = &chart.title {
        canvas.label(0.0, 0.0, width, "center", title, &text_color, true);
        top = TITLE_H;
    }
    let series_names: Vec<String> = if chart.kind == ChartKind::Pie {
        chart.categories.clone()
    } else {
        chart.series.iter().map(|s| s.name.clone()).collect()
    };
    let legend_rows = legend_layout(&series_names, width);
    let legend_h = if series_names.len() > 1 || chart.kind == ChartKind::Pie {
        legend_rows.len() as f64 * LEGEND_ROW_H + 4.0
    } else {
        0.0
    };
    let plot_h = (height - top - legend_h).max(40.0);
    match chart.kind {
        ChartKind::Pie => draw_pie(&mut canvas, chart, brand, width, top, plot_h),
        _ => draw_axes_chart(&mut canvas, chart, brand, width, top, plot_h),
    }
    if legend_h > 0.0 {
        let mut y = top + plot_h + 4.0;
        let mut index = 0;
        for row in &legend_rows {
            let row_w: f64 = row.iter().map(|(_, w)| w).sum();
            let mut x = (width - row_w).max(0.0) / 2.0;
            for (name, w) in row {
                canvas.rect(x, y + 3.0, 8.0, 8.0, brand.series_color(index));
                canvas.label(x + 11.0, y, w - 11.0, "left", name, &text_color, false);
                x += w;
                index += 1;
            }
            y += LEGEND_ROW_H;
        }
    }
    canvas.finish(width, height)
}

/// Legend entries packed into rows that fit `width`.
fn legend_layout(names: &[String], width: f64) -> Vec<Vec<(String, f64)>> {
    let mut rows: Vec<Vec<(String, f64)>> = vec![Vec::new()];
    let mut used = 0.0;
    for name in names {
        let w = (name.chars().count() as f64 * FONT_PT * 0.55 + 22.0).min(width);
        if used + w > width && !rows.last().is_some_and(|r| r.is_empty()) {
            rows.push(Vec::new());
            used = 0.0;
        }
        rows.last_mut()
            .expect("rows starts non-empty")
            .push((name.clone(), w));
        used += w;
    }
    rows
}

fn draw_axes_chart(
    canvas: &mut Canvas,
    chart: &Chart,
    brand: &BrandKit,
    width: f64,
    top: f64,
    plot_h: f64,
) {
    let n = chart.categories.len().max(1);
    let (lo, hi) = match chart.kind {
        ChartKind::StackedBar => {
            let mut lo: f64 = 0.0;
            let mut hi: f64 = 0.0;
            for i in 0..n {
                let pos: f64 = chart
                    .series
                    .iter()
                    .filter_map(|s| s.values.get(i))
                    .filter(|v| **v > 0.0)
                    .sum();
                let neg: f64 = chart
                    .series
                    .iter()
                    .filter_map(|s| s.values.get(i))
                    .filter(|v| **v < 0.0)
                    .sum();
                hi = hi.max(pos);
                lo = lo.min(neg);
            }
            (lo, hi)
        }
        _ => {
            let values = chart.series.iter().flat_map(|s| s.values.iter().copied());
            let (mut lo, mut hi) = (f64::MAX, f64::MIN);
            for v in values {
                lo = lo.min(v);
                hi = hi.max(v);
            }
            if lo == f64::MAX {
                (0.0, 1.0)
            } else if chart.kind == ChartKind::Line && lo > 0.0 && (hi - lo) < hi * 0.5 {
                // A line of values far from zero reads better on a zoomed axis.
                (lo, hi)
            } else {
                (lo.min(0.0), hi.max(0.0))
            }
        }
    };
    let hi = if (hi - lo).abs() < f64::EPSILON {
        lo + 1.0
    } else {
        hi
    };
    let ticks = nice_ticks(lo, hi, 5);
    let axis_lo = *ticks.first().unwrap_or(&lo);
    let axis_hi = *ticks.last().unwrap_or(&hi);
    let plot_x = AXIS_LABEL_W;
    let plot_w = (canvas_width(width) - plot_x).max(40.0);
    let plot_top = top + 4.0;
    let plot_bottom = top + plot_h - CATEGORY_LABEL_H;
    let span = (axis_hi - axis_lo).max(f64::EPSILON);
    let y_of = |v: f64| plot_bottom - (v - axis_lo) / span * (plot_bottom - plot_top);
    let grid = "0.5pt + rgb(\"#D9DEE3\")";
    let text_color = brand.colors.text.clone();
    for t in &ticks {
        let y = y_of(*t);
        canvas.hline(plot_x, y, plot_w, grid);
        canvas.label(
            0.0,
            y - FONT_PT * 0.8,
            plot_x - 4.0,
            "right",
            &format_compact(brand, *t, chart.format),
            &text_color,
            false,
        );
    }
    let slot = plot_w / n as f64;
    // Thin out category labels so they never overlap.
    let max_labels = (plot_w / 34.0).floor().max(1.0) as usize;
    let label_every = n.div_ceil(max_labels).max(1);
    for (i, cat) in chart.categories.iter().enumerate() {
        if i % label_every == 0 {
            canvas.label(
                plot_x + slot * i as f64,
                plot_bottom + 2.0,
                slot * label_every as f64,
                "center",
                cat,
                &text_color,
                false,
            );
        }
    }
    let zero_y = y_of(0.0_f64.clamp(axis_lo, axis_hi));
    match chart.kind {
        ChartKind::Bar => {
            let group = slot * 0.72;
            let ns = chart.series.len().max(1) as f64;
            let bar_w = group / ns;
            for (si, series) in chart.series.iter().enumerate() {
                for (i, v) in series.values.iter().enumerate().take(n) {
                    let x = plot_x + slot * i as f64 + (slot - group) / 2.0 + bar_w * si as f64;
                    let y = y_of(*v);
                    let (y0, h) = if y < zero_y {
                        (y, zero_y - y)
                    } else {
                        (zero_y, y - zero_y)
                    };
                    canvas.rect(
                        x + bar_w * 0.06,
                        y0,
                        bar_w * 0.88,
                        h,
                        brand.series_color(si),
                    );
                }
            }
        }
        ChartKind::StackedBar => {
            let bar_w = slot * 0.6;
            for i in 0..n {
                let mut pos = 0.0;
                let mut neg = 0.0;
                for (si, series) in chart.series.iter().enumerate() {
                    let Some(v) = series.values.get(i).copied() else {
                        continue;
                    };
                    let (from, to) = if v >= 0.0 {
                        let r = (pos, pos + v);
                        pos += v;
                        r
                    } else {
                        let r = (neg + v, neg);
                        neg += v;
                        r
                    };
                    let y_top = y_of(to);
                    let y_bottom = y_of(from);
                    canvas.rect(
                        plot_x + slot * i as f64 + (slot - bar_w) / 2.0,
                        y_top,
                        bar_w,
                        y_bottom - y_top,
                        brand.series_color(si),
                    );
                }
            }
        }
        ChartKind::Line => {
            for (si, series) in chart.series.iter().enumerate() {
                let points: Vec<(f64, f64)> = series
                    .values
                    .iter()
                    .take(n)
                    .enumerate()
                    .map(|(i, v)| (plot_x + slot * (i as f64 + 0.5), y_of(*v)))
                    .collect();
                if points.is_empty() {
                    continue;
                }
                let c = color(brand.series_color(si));
                let mut path = format!(
                    "curve(stroke: 1.6pt + {c}, curve.move(({}pt, {}pt))",
                    num(points[0].0),
                    num(points[0].1)
                );
                for (x, y) in &points[1..] {
                    path.push_str(&format!(", curve.line(({}pt, {}pt))", num(*x), num(*y)));
                }
                path.push(')');
                canvas.place(0.0, 0.0, path);
                if points.len() <= 40 {
                    for (x, y) in &points {
                        canvas.place(
                            x - 2.2,
                            y - 2.2,
                            format!("circle(radius: 2.2pt, fill: {c}, stroke: none)"),
                        );
                    }
                }
            }
        }
        ChartKind::Pie => {}
    }
    canvas.hline(plot_x, zero_y, plot_w, "0.8pt + rgb(\"#8A96A3\")");
}

fn canvas_width(width: f64) -> f64 {
    width - 4.0
}

fn draw_pie(
    canvas: &mut Canvas,
    chart: &Chart,
    brand: &BrandKit,
    width: f64,
    top: f64,
    plot_h: f64,
) {
    let values: Vec<f64> = chart
        .series
        .first()
        .map(|s| s.values.iter().map(|v| v.max(0.0)).collect())
        .unwrap_or_default();
    let total: f64 = values.iter().sum();
    if total <= 0.0 {
        return;
    }
    let r = (plot_h.min(width) / 2.0 - 6.0).max(10.0);
    let cx = width / 2.0;
    let cy = top + plot_h / 2.0;
    let mut start = -PI / 2.0;
    for (i, v) in values.iter().enumerate() {
        let sweep = v / total * 2.0 * PI;
        if sweep <= 0.0 {
            continue;
        }
        let c = color(brand.series_color(i));
        let mut path = format!(
            "curve(fill: {c}, stroke: 1pt + white, curve.move(({}pt, {}pt)), curve.line(({}pt, {}pt))",
            num(cx),
            num(cy),
            num(cx + r * start.cos()),
            num(cy + r * start.sin())
        );
        // Cubic Bezier arcs of at most a quarter turn each.
        let segments = (sweep / (PI / 2.0)).ceil().max(1.0) as usize;
        let step = sweep / segments as f64;
        let mut a0 = start;
        for _ in 0..segments {
            let a1 = a0 + step;
            let k = 4.0 / 3.0 * ((a1 - a0) / 4.0).tan();
            let (x0, y0) = (cx + r * a0.cos(), cy + r * a0.sin());
            let (x1, y1) = (cx + r * a1.cos(), cy + r * a1.sin());
            let c1 = (x0 - k * r * a0.sin(), y0 + k * r * a0.cos());
            let c2 = (x1 + k * r * a1.sin(), y1 - k * r * a1.cos());
            path.push_str(&format!(
                ", curve.cubic(({}pt, {}pt), ({}pt, {}pt), ({}pt, {}pt))",
                num(c1.0),
                num(c1.1),
                num(c2.0),
                num(c2.1),
                num(x1),
                num(y1)
            ));
            a0 = a1;
        }
        path.push_str(", curve.close())");
        canvas.place(0.0, 0.0, path);
        let share = v / total;
        if share >= 0.04 {
            let mid = start + sweep / 2.0;
            let (lx, ly) = (cx + r * 0.62 * mid.cos(), cy + r * 0.62 * mid.sin());
            canvas.label(
                lx - 24.0,
                ly - FONT_PT * 0.8,
                48.0,
                "center",
                &brand.format_value(share, CellFormat::Percent),
                "#FFFFFF",
                true,
            );
        }
        start += sweep;
    }
}

/// The chart as a PNG of `width` x `height` points at 2 px per point, on a
/// white background - what DOCX and PPTX embed.
pub fn render_png(
    chart: &Chart,
    ctx: &RenderContext,
    width: f64,
    height: f64,
) -> Result<Vec<u8>, RenderError> {
    let source = format!(
        "#set page(width: {}pt, height: {}pt, margin: 0pt, fill: white)\n#set text(font: {}, fill: {})\n#{}\n",
        num(width),
        num(height),
        font_list(&ctx.brand.body_font),
        color(&ctx.brand.colors.text),
        chart_markup(chart, ctx.brand, width, height)
    );
    typst_engine::png_first_page(
        TypstJob {
            source,
            files: HashMap::new(),
            fonts: ctx.assets.fonts.clone(),
            today: ctx.today,
        },
        2.0,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ticks_cover_the_values_at_a_round_step() {
        assert_eq!(
            nice_ticks(0.0, 4_320_000.0, 5),
            vec![0.0, 1e6, 2e6, 3e6, 4e6, 5e6]
        );
        let t = nice_ticks(-0.047, 0.054, 5);
        assert!(t.first().unwrap() <= &-0.047 && t.last().unwrap() >= &0.054);
    }
}

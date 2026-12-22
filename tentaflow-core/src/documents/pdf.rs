// =============================================================================
// File: documents/pdf.rs - PDF documents laid out by Typst from the brand kit
// Purpose: turns a spec into Typst markup and compiles it. A document with
//          blocks becomes A4/Letter pages (title block, headings, tables with
//          a repeating header, vector charts, KPIs); a presentation spec
//          (slides only) becomes 16:9 pages, so a presentation purpose can be
//          handed out as PDF too. Text enters the markup only as escaped
//          string literals (`typst_engine::str_lit`).
// =============================================================================

use std::collections::HashMap;

use super::brand::{BrandKit, PageSize};
use super::charts::chart_markup;
use super::spec::{
    inline_runs, Block, Cell, CellFormat, Chart, DocumentSpec, Kpi, Slide, SlideRole, Table,
};
use super::typst_engine::{self, color, font_list, num, str_lit, TypstJob};
use super::{RenderContext, RenderError};

const MM: f64 = 2.834_645_7;

pub fn write(spec: &DocumentSpec, ctx: &RenderContext) -> Result<Vec<u8>, RenderError> {
    typst_engine::pdf(job(spec, ctx))
}

/// The first page as a PNG at `pixels_per_pt`: the brand kit preview, laid
/// out exactly as the PDF is.
pub fn first_page_png(
    spec: &DocumentSpec,
    ctx: &RenderContext,
    pixels_per_pt: f32,
) -> Result<Vec<u8>, RenderError> {
    typst_engine::png_first_page(job(spec, ctx), pixels_per_pt)
}

fn job(spec: &DocumentSpec, ctx: &RenderContext) -> TypstJob {
    let mut files = HashMap::new();
    let logo = logo_file(ctx, &mut files);
    let source = if spec.blocks.is_empty() && !spec.slides.is_empty() {
        slides_source(spec, ctx, logo.as_deref())
    } else {
        document_source(spec, ctx, logo.as_deref())
    };
    TypstJob {
        source,
        files,
        fonts: ctx.assets.fonts.clone(),
        today: ctx.today,
    }
}

/// Puts the light logo into the job's files; the vector SVG when there is
/// one. Returns the file name to reference.
fn logo_file(ctx: &RenderContext, files: &mut HashMap<String, Vec<u8>>) -> Option<String> {
    let logo = ctx.assets.logo_light.as_ref()?;
    match &logo.svg {
        Some(svg) => {
            files.insert("logo.svg".into(), svg.clone());
            Some("logo.svg".into())
        }
        None => {
            files.insert("logo.png".into(), logo.png.clone());
            Some("logo.png".into())
        }
    }
}

/// Runs of inline-marked text as one Typst code expression.
fn runs(text: &str) -> String {
    let parts: Vec<String> = inline_runs(text)
        .into_iter()
        .map(|r| {
            let lit = str_lit(&r.text);
            match (r.bold, r.italic) {
                (true, true) => format!("strong(emph({lit}))"),
                (true, false) => format!("strong({lit})"),
                (false, true) => format!("emph({lit})"),
                (false, false) => lit,
            }
        })
        .collect();
    if parts.is_empty() {
        "[]".into()
    } else {
        format!("{{ {} }}", parts.join("; "))
    }
}

struct Page {
    width_mm: f64,
    margin_mm: f64,
}

impl Page {
    fn of(brand: &BrandKit) -> Self {
        Self {
            width_mm: match brand.page_size {
                PageSize::A4 => 210.0,
                PageSize::Letter => 215.9,
            },
            margin_mm: brand.margin_mm as f64,
        }
    }

    fn text_width_pt(&self) -> f64 {
        (self.width_mm - 2.0 * self.margin_mm) * MM
    }
}

fn preamble(ctx: &RenderContext, title: &str) -> String {
    let b = ctx.brand;
    format!(
        "#set document(title: {title})\n\
         #set text(font: {body}, size: 10.5pt, lang: {lang}, fill: {ink})\n\
         #set par(justify: true, leading: 0.62em, spacing: 0.95em)\n\
         #show heading: set text(font: {heading}, fill: {primary}, weight: \"bold\")\n\
         #show heading.where(level: 1): set text(size: 15pt)\n\
         #show heading.where(level: 2): set text(size: 12.5pt)\n\
         #show heading.where(level: 3): set text(size: 11pt)\n\
         #show heading: set block(above: 1.5em, below: 0.75em)\n\
         #show figure.where(kind: table): set figure.caption(position: top)\n\
         #show figure.caption: set text(size: 8.5pt, fill: rgb(\"#5B6672\"))\n\
         #set list(marker: text(fill: {accent}, sym.bullet))\n",
        title = str_lit(title),
        body = font_list(&b.body_font),
        heading = font_list(&b.heading_font),
        lang = str_lit(&b.locale),
        ink = color(&b.colors.text),
        primary = color(&b.colors.primary),
        accent = color(&b.colors.accent),
    )
}

fn document_source(spec: &DocumentSpec, ctx: &RenderContext, logo: Option<&str>) -> String {
    let b = ctx.brand;
    let page = Page::of(b);
    let (page_word, of_word) = b.page_words();
    let mut out = preamble(ctx, &spec.title);
    let brand_mark = match logo {
        Some(file) => format!("image({}, height: 8mm)", str_lit(file)),
        None if !b.company_name.is_empty() => format!(
            "text(font: {}, weight: \"bold\", fill: {}, {})",
            font_list(&b.heading_font),
            color(&b.colors.primary),
            str_lit(&b.company_name)
        ),
        None => "[]".into(),
    };
    let confidential = if spec.confidential && !b.confidential_text.is_empty() {
        format!(
            "align(center, text(size: 7.5pt, weight: \"bold\", fill: {}, {}))\nv(2pt)\n",
            color(&b.colors.negative),
            str_lit(&b.confidential_text)
        )
    } else {
        String::new()
    };
    out.push_str(&format!(
        "#set page(paper: {paper}, margin: (x: {m}mm, top: {top}mm, bottom: {bottom}mm),\n\
           header: {{\n\
             grid(columns: (1fr, auto), align: (left + horizon, right + horizon), {mark}, text(size: 8pt, fill: rgb(\"#5B6672\"), {title}))\n\
             v(-4pt)\n\
             line(length: 100%, stroke: 0.6pt + {primary})\n\
           }},\n\
           footer: context {{\n\
             {confidential}\
             set text(size: 7.5pt, fill: rgb(\"#5B6672\"))\n\
             grid(columns: (1fr, auto), {footer}, [#{page_word} #counter(page).display() #{of_word} #counter(page).final().first()])\n\
           }})\n",
        paper = str_lit(match b.page_size {
            PageSize::A4 => "a4",
            PageSize::Letter => "us-letter",
        }),
        m = num(page.margin_mm),
        top = num(page.margin_mm + 6.0),
        bottom = num(page.margin_mm + 4.0),
        mark = brand_mark,
        title = str_lit(&spec.title),
        primary = color(&b.colors.primary),
        confidential = confidential,
        footer = str_lit(&b.footer_text),
        page_word = str_lit(page_word),
        of_word = str_lit(of_word),
    ));
    // Title block.
    let mut meta = vec![ctx.document_date(spec)];
    if let Some(author) = &spec.author {
        meta.push(author.clone());
    }
    out.push_str(&format!(
        "#block(below: 16pt, {{\n\
           text(font: {heading}, size: 24pt, weight: \"bold\", fill: {primary}, {title})\n",
        heading = font_list(&b.heading_font),
        primary = color(&b.colors.primary),
        title = str_lit(&spec.title),
    ));
    if let Some(sub) = &spec.subtitle {
        out.push_str(&format!(
            "  v(-2pt)\n  text(size: 13pt, fill: rgb(\"#5B6672\"), {})\n",
            str_lit(sub)
        ));
    }
    out.push_str(&format!(
        "  v(2pt)\n  text(size: 9pt, fill: rgb(\"#5B6672\"), {})\n  v(4pt)\n  line(length: 42pt, stroke: 3pt + {})\n}})\n\n",
        str_lit(&meta.join(" · ")),
        color(&b.colors.accent)
    ));
    let width = page.text_width_pt();
    for block in &spec.blocks {
        out.push_str(&block_markup(block, ctx, width));
        out.push_str("\n\n");
    }
    out
}

fn block_markup(block: &Block, ctx: &RenderContext, width: f64) -> String {
    let b = ctx.brand;
    match block {
        Block::Heading { level, text } => format!("#heading(level: {level}, {})", runs(text)),
        Block::Paragraph { text } => format!("#{}", runs(text)),
        Block::List { items, ordered } => {
            let function = if *ordered { "enum" } else { "list" };
            let items: Vec<String> = items.iter().map(|i| runs(i)).collect();
            format!("#{function}({})", items.join(", "))
        }
        Block::Table(table) => table_markup(table, b),
        Block::Chart(chart) => chart_figure(chart, b, width),
        Block::Kpis(kpis) => kpi_markup(kpis, b),
        Block::Quote { text, source } => {
            let attribution = source
                .as_ref()
                .map(|s| {
                    format!(
                        "; linebreak(); text(size: 8.5pt, fill: rgb(\"#5B6672\"), \"- \" + {})",
                        str_lit(s)
                    )
                })
                .unwrap_or_default();
            format!(
                "#block(inset: (left: 12pt, y: 4pt), stroke: (left: 2.5pt + {}), {{ emph({}){} }})",
                color(&b.colors.accent),
                runs(text),
                attribution
            )
        }
        Block::PageBreak => "#pagebreak(weak: true)".into(),
        Block::Toc => format!("#outline(title: {}, depth: 3)", str_lit(b.toc_word())),
    }
}

/// Relative column widths from the longest text of each column.
pub fn column_weights(table: &Table, brand: &BrandKit) -> Vec<f64> {
    table
        .columns
        .iter()
        .enumerate()
        .map(|(c, col)| {
            let longest = table
                .rows
                .iter()
                .take(200)
                .map(|r| brand.cell_text(&r[c], col.format).chars().count())
                .max()
                .unwrap_or(0)
                .max(col.header.chars().count().min(24));
            (longest as f64).clamp(4.0, 48.0)
        })
        .collect()
}

pub fn totals(table: &Table) -> Vec<Option<f64>> {
    table
        .columns
        .iter()
        .enumerate()
        .map(|(c, col)| {
            if !col.format.is_numeric() || col.format == CellFormat::Percent {
                return None;
            }
            Some(
                table
                    .rows
                    .iter()
                    .filter_map(|r| match r[c] {
                        Cell::Number(n) => Some(n),
                        _ => None,
                    })
                    .sum(),
            )
        })
        .collect()
}

fn table_markup(table: &Table, b: &BrandKit) -> String {
    let weights = column_weights(table, b);
    let columns = weights
        .iter()
        .map(|w| format!("{}fr", num(*w)))
        .collect::<Vec<_>>()
        .join(", ");
    let aligns = table
        .columns
        .iter()
        .map(|c| {
            if c.format.is_numeric() {
                "right"
            } else {
                "left"
            }
        })
        .collect::<Vec<_>>()
        .join(", ");
    let header_cells = table
        .columns
        .iter()
        .map(|c| {
            format!(
                "text(fill: white, weight: \"bold\", {})",
                str_lit(&c.header)
            )
        })
        .collect::<Vec<_>>()
        .join(", ");
    let mut body = Vec::with_capacity(table.rows.len() * table.columns.len());
    for row in &table.rows {
        for (c, cell) in row.iter().enumerate() {
            let format = table.columns[c].format;
            let text = b.cell_text(cell, format);
            let negative = matches!(cell, Cell::Number(n) if *n < 0.0) && format.is_numeric();
            body.push(if negative {
                format!(
                    "text(fill: {}, {})",
                    color(&b.colors.negative),
                    str_lit(&text)
                )
            } else {
                str_lit(&text)
            });
        }
    }
    let rows = table.rows.len();
    let mut footer = String::new();
    if table.totals {
        let sums = totals(table);
        let cells: Vec<String> = sums
            .iter()
            .enumerate()
            .map(|(c, sum)| match (c, sum) {
                (0, None) => format!("strong({})", str_lit(b.total_word())),
                (_, Some(s)) => format!(
                    "strong({})",
                    str_lit(&b.format_value(*s, table.columns[c].format))
                ),
                _ => "[]".into(),
            })
            .collect();
        footer = format!(
            ", table.hline(stroke: 0.8pt + {}), {}",
            color(&b.colors.primary),
            cells.join(", ")
        );
    }
    let table_code = format!(
        "table(columns: ({columns},), align: ({aligns},), inset: (x: 6pt, y: 4.5pt), stroke: none,\n\
           fill: (x, y) => if y == 0 {{ {primary} }} else if calc.even(y) and y <= {rows} {{ {zebra} }},\n\
           table.header({header_cells}),\n\
           {body}{footer})",
        primary = color(&b.colors.primary),
        zebra = color(&b.colors.table_fill),
        body = body.join(", "),
    );
    let (_, table_word) = b.caption_words();
    match &table.caption {
        Some(caption) => format!(
            "#figure(kind: table, supplement: {}, caption: {}, {})",
            str_lit(table_word),
            runs(caption),
            text_size(&table_code)
        ),
        None => format!("#{}", text_size(&table_code)),
    }
}

fn text_size(code: &str) -> String {
    format!("{{ set text(size: 9pt); {code} }}")
}

fn chart_figure(chart: &Chart, b: &BrandKit, width: f64) -> String {
    let height = (width * 0.5).clamp(140.0, 300.0);
    let drawing = chart_markup(chart, b, width, height);
    let (figure_word, _) = b.caption_words();
    match &chart.caption {
        Some(caption) => format!(
            "#figure(kind: image, supplement: {}, caption: {}, {drawing})",
            str_lit(figure_word),
            runs(caption)
        ),
        None => format!("#block(breakable: false, {drawing})"),
    }
}

fn kpi_markup(kpis: &[Kpi], b: &BrandKit) -> String {
    if kpis.is_empty() {
        return String::new();
    }
    let per_row = kpis.len().min(4);
    let cards: Vec<String> = kpis
        .iter()
        .map(|k| {
            let note = k
                .note
                .as_ref()
                .map(|n| format!("; linebreak(); text(size: 7.5pt, fill: rgb(\"#5B6672\"), {})", str_lit(n)))
                .unwrap_or_default();
            format!(
                "block(width: 100%, fill: {fill}, inset: (x: 9pt, y: 8pt), stroke: (left: 3pt + {primary}), {{ text(size: 15pt, weight: \"bold\", fill: {primary}, {value}); linebreak(); text(size: 8.5pt, {label}){note} }})",
                fill = color(&b.colors.table_fill),
                primary = color(&b.colors.primary),
                value = str_lit(&k.value),
                label = str_lit(&k.label),
            )
        })
        .collect();
    format!(
        "#block(breakable: false, grid(columns: {per_row}, gutter: 8pt, {}))",
        cards.join(", ")
    )
}

// ---- Presentations as 16:9 pages -------------------------------------------

fn slides_source(spec: &DocumentSpec, ctx: &RenderContext, logo: Option<&str>) -> String {
    let b = ctx.brand;
    let mut out = preamble(ctx, &spec.title);
    // 254 x 142.875 mm is PowerPoint's 16:9.
    out.push_str(&format!(
        "#set page(width: 254mm, height: 142.875mm, margin: (x: 18mm, top: 16mm, bottom: 14mm),\n\
           footer: context {{ set text(size: 7pt, fill: rgb(\"#5B6672\")); grid(columns: (1fr, auto), {}, counter(page).display()) }},\n\
           background: place(bottom + left, rect(width: 100%, height: 5mm, fill: {})))\n\
         #set text(size: 14pt)\n",
        str_lit(&b.footer_text),
        color(&b.colors.primary)
    ));
    let content_width = (254.0 - 36.0) * MM;
    for (i, slide) in spec.slides.iter().enumerate() {
        if i > 0 {
            out.push_str("#pagebreak()\n");
        }
        out.push_str(&slide_markup(slide, ctx, logo, content_width));
        out.push('\n');
    }
    out
}

fn slide_markup(slide: &Slide, ctx: &RenderContext, logo: Option<&str>, width: f64) -> String {
    let b = ctx.brand;
    let heading = font_list(&b.heading_font);
    let primary = color(&b.colors.primary);
    match slide.role {
        SlideRole::Title | SlideRole::Section | SlideRole::Closing => {
            let mark = match (slide.role, logo) {
                (SlideRole::Title, Some(file)) => {
                    format!("image({}, height: 12mm)\nv(10mm)\n", str_lit(file))
                }
                _ => String::new(),
            };
            let size = if slide.role == SlideRole::Section {
                "30pt"
            } else {
                "34pt"
            };
            let subtitle = slide
                .subtitle
                .as_ref()
                .map(|s| {
                    format!(
                        "v(4pt)\ntext(size: 15pt, fill: rgb(\"#5B6672\"), {})\n",
                        str_lit(s)
                    )
                })
                .unwrap_or_default();
            let body = if slide.blocks.is_empty() {
                String::new()
            } else {
                format!(
                    "v(8mm)\n{}\n",
                    slide
                        .blocks
                        .iter()
                        .map(|bl| code_of(bl, ctx, width))
                        .collect::<Vec<_>>()
                        .join("\n")
                )
            };
            format!(
                "#align(horizon, {{\n{mark}line(length: 40mm, stroke: 4pt + {accent})\nv(6mm)\ntext(font: {heading}, size: {size}, weight: \"bold\", fill: {primary}, {title})\n{subtitle}{body}}})\n",
                accent = color(&b.colors.accent),
                title = str_lit(&slide.title),
            )
        }
        SlideRole::TwoColumns => {
            let left: Vec<String> = slide
                .blocks
                .iter()
                .map(|bl| code_of(bl, ctx, width / 2.0 - 10.0))
                .collect();
            let right: Vec<String> = slide
                .right
                .iter()
                .map(|bl| code_of(bl, ctx, width / 2.0 - 10.0))
                .collect();
            format!(
                "#text(font: {heading}, size: 24pt, weight: \"bold\", fill: {primary}, {})\n#v(6mm)\n#grid(columns: (1fr, 1fr), gutter: 12mm, {{ {} }}, {{ {} }})\n",
                str_lit(&slide.title),
                left.join("\n"),
                right.join("\n")
            )
        }
        SlideRole::Content | SlideRole::Chart | SlideRole::Table => {
            let body: Vec<String> = slide
                .blocks
                .iter()
                .map(|bl| code_of(bl, ctx, width))
                .collect();
            format!(
                "#text(font: {heading}, size: 24pt, weight: \"bold\", fill: {primary}, {})\n#v(6mm)\n#{{ {} }}\n",
                str_lit(&slide.title),
                body.join("\n")
            )
        }
    }
}

/// A block as a code-mode expression (inside `{ ... }`).
fn code_of(block: &Block, ctx: &RenderContext, width: f64) -> String {
    let markup = match block {
        Block::Chart(chart) => {
            // A slide is short; keep the chart inside the page.
            let height = (width * 0.42).min(230.0);
            return chart_markup(chart, ctx.brand, width, height);
        }
        other => block_markup(other, ctx, width),
    };
    let trimmed = markup.strip_prefix('#').unwrap_or(&markup);
    trimmed.to_string()
}

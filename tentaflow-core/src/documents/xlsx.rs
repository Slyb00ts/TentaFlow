// =============================================================================
// File: documents/xlsx.rs - Excel workbooks in the brand kit's look
// Purpose: one worksheet per sheet of the spec: a title row, a header in the
//          brand color with a filter and frozen panes, typed columns (numbers
//          stay numbers with the locale's number format, so the client can
//          keep calculating), a totals row of SUM formulas and native Excel
//          charts in the brand's series colors.
// =============================================================================

use rust_xlsxwriter::{
    Chart as XlsxChart, ChartFormat, ChartLine, ChartPoint, ChartSolidFill, ChartType, Color,
    DocProperties, Format, FormatAlign, FormatBorder, Formula, Workbook, Worksheet, XlsxError,
};

use super::brand::{parse_hex, BrandKit};
use super::pdf::column_weights;
use super::spec::{Cell, CellFormat, Chart, ChartKind, DocumentSpec, Sheet};
use super::{RenderContext, RenderError};

fn rgb(hex: &str) -> Color {
    let (r, g, b) = parse_hex(hex).unwrap_or((0, 0, 0));
    Color::RGB(((r as u32) << 16) | ((g as u32) << 8) | b as u32)
}

fn engine(e: XlsxError) -> RenderError {
    RenderError::Engine(format!("xlsx: {e}"))
}

struct Formats {
    title: Format,
    subtitle: Format,
    header_text: Format,
    header_numeric: Format,
    /// Per column format code: (plain row, zebra row, negative plain, negative zebra).
    cells: Vec<[Format; 4]>,
    total_label: Format,
    totals: Vec<Format>,
}

fn formats(sheet: &Sheet, brand: &BrandKit) -> Formats {
    let font = brand.body_font.as_str();
    let base = || {
        Format::new()
            .set_font_name(font)
            .set_font_size(10)
            .set_font_color(rgb(&brand.colors.text))
    };
    let header = base()
        .set_bold()
        .set_font_color(Color::White)
        .set_background_color(rgb(&brand.colors.primary))
        .set_border_bottom(FormatBorder::Thin)
        .set_border_bottom_color(rgb(&brand.colors.primary));
    let cells = sheet
        .table
        .columns
        .iter()
        .map(|col| {
            let mut f = base().set_num_format(brand.excel_format(col.format));
            if col.format.is_numeric() {
                f = f.set_align(FormatAlign::Right);
            }
            let zebra = f
                .clone()
                .set_background_color(rgb(&brand.colors.table_fill));
            let negative = f.clone().set_font_color(rgb(&brand.colors.negative));
            let negative_zebra = zebra.clone().set_font_color(rgb(&brand.colors.negative));
            [f, zebra, negative, negative_zebra]
        })
        .collect();
    let total = base()
        .set_bold()
        .set_border_top(FormatBorder::Medium)
        .set_border_top_color(rgb(&brand.colors.primary));
    Formats {
        title: Format::new()
            .set_font_name(brand.heading_font.as_str())
            .set_font_size(15)
            .set_bold()
            .set_font_color(rgb(&brand.colors.primary)),
        subtitle: base().set_font_color(Color::RGB(0x5B6672)),
        header_numeric: header.clone().set_align(FormatAlign::Right),
        header_text: header,
        cells,
        total_label: total.clone(),
        totals: sheet
            .table
            .columns
            .iter()
            .map(|col| {
                total
                    .clone()
                    .set_num_format(brand.excel_format(col.format))
                    .set_align(if col.format.is_numeric() {
                        FormatAlign::Right
                    } else {
                        FormatAlign::Left
                    })
            })
            .collect(),
    }
}

/// `A`, `B`, ..., `AA` for a zero-based column.
fn column_letter(mut col: u16) -> String {
    let mut out = Vec::new();
    loop {
        out.push((b'A' + (col % 26) as u8) as char);
        if col < 26 {
            break;
        }
        col = col / 26 - 1;
    }
    out.iter().rev().collect()
}

const HEADER_ROW: u32 = 3;

pub fn write(spec: &DocumentSpec, ctx: &RenderContext) -> Result<Vec<u8>, RenderError> {
    let brand = ctx.brand;
    let mut workbook = Workbook::new();
    let mut properties = DocProperties::new().set_title(spec.title.as_str());
    if let Some(author) = &spec.author {
        properties = properties.set_author(author.as_str());
    }
    if !brand.company_name.is_empty() {
        properties = properties.set_company(brand.company_name.as_str());
    }
    workbook.set_properties(&properties);
    let subtitle = {
        let mut parts = Vec::new();
        if let Some(s) = &spec.subtitle {
            parts.push(s.clone());
        }
        parts.push(ctx.document_date(spec));
        if spec.confidential && !brand.confidential_text.is_empty() {
            parts.push(brand.confidential_text.clone());
        }
        parts.join(" · ")
    };
    for sheet in &spec.sheets {
        let worksheet = workbook.add_worksheet();
        write_sheet(worksheet, sheet, spec, &subtitle, ctx)?;
    }
    workbook.save_to_buffer().map_err(engine)
}

fn write_sheet(
    ws: &mut Worksheet,
    sheet: &Sheet,
    spec: &DocumentSpec,
    subtitle: &str,
    ctx: &RenderContext,
) -> Result<(), RenderError> {
    let brand = ctx.brand;
    let table = &sheet.table;
    let f = formats(sheet, brand);
    ws.set_name(sheet.name.as_str()).map_err(engine)?;
    ws.write_string_with_format(0, 0, spec.title.as_str(), &f.title)
        .map_err(engine)?;
    ws.set_row_height(0, 22).map_err(engine)?;
    ws.write_string_with_format(1, 0, subtitle, &f.subtitle)
        .map_err(engine)?;
    let ncols = table.columns.len() as u16;
    for (c, col) in table.columns.iter().enumerate() {
        let fmt = if col.format.is_numeric() {
            &f.header_numeric
        } else {
            &f.header_text
        };
        ws.write_string_with_format(HEADER_ROW, c as u16, col.header.as_str(), fmt)
            .map_err(engine)?;
    }
    ws.set_row_height(HEADER_ROW, 20).map_err(engine)?;
    for (c, weight) in column_weights(table, brand).iter().enumerate() {
        ws.set_column_width(c as u16, (weight * 1.15 + 3.0).clamp(9.0, 60.0))
            .map_err(engine)?;
    }
    for (r, row) in table.rows.iter().enumerate() {
        let excel_row = HEADER_ROW + 1 + r as u32;
        let zebra = r % 2 == 1;
        for (c, cell) in row.iter().enumerate() {
            let col = c as u16;
            let [plain, striped, negative, negative_striped] = &f.cells[c];
            match cell {
                Cell::Empty => {
                    ws.write_blank(excel_row, col, if zebra { striped } else { plain })
                        .map_err(engine)?;
                }
                Cell::Text(t) => {
                    ws.write_string_with_format(
                        excel_row,
                        col,
                        t.as_str(),
                        if zebra { striped } else { plain },
                    )
                    .map_err(engine)?;
                }
                Cell::Number(n) => {
                    let fmt = match (zebra, *n < 0.0 && table.columns[c].format.is_numeric()) {
                        (false, false) => plain,
                        (true, false) => striped,
                        (false, true) => negative,
                        (true, true) => negative_striped,
                    };
                    ws.write_number_with_format(excel_row, col, *n, fmt)
                        .map_err(engine)?;
                }
            }
        }
    }
    let last_data_row = HEADER_ROW + table.rows.len() as u32;
    let mut next_free_row = last_data_row + 1;
    if table.totals && !table.rows.is_empty() {
        let total_row = last_data_row + 1;
        for (c, col) in table.columns.iter().enumerate() {
            let column = c as u16;
            if col.format.is_numeric() && col.format != CellFormat::Percent {
                let letter = column_letter(column);
                let formula = Formula::new(format!(
                    "=SUM({letter}{}:{letter}{})",
                    HEADER_ROW + 2,
                    last_data_row + 1
                ));
                ws.write_formula_with_format(total_row, column, formula, &f.totals[c])
                    .map_err(engine)?;
            } else if c == 0 {
                ws.write_string_with_format(total_row, 0, brand.total_word(), &f.total_label)
                    .map_err(engine)?;
            } else {
                ws.write_blank(total_row, column, &f.totals[c])
                    .map_err(engine)?;
            }
        }
        next_free_row = total_row + 1;
    }
    if ncols > 0 {
        ws.autofilter(HEADER_ROW, 0, last_data_row.max(HEADER_ROW), ncols - 1)
            .map_err(engine)?;
    }
    ws.set_freeze_panes(HEADER_ROW + 1, 0).map_err(engine)?;
    if ncols > 7 {
        ws.set_landscape();
    }
    let (page_word, of_word) = brand.page_words();
    ws.set_header(format!(
        "&L&\"{},Bold\"{}&R{}",
        brand.heading_font,
        excel_escape(&brand.company_name),
        excel_escape(&spec.title)
    ));
    ws.set_footer(format!(
        "&L{}&R{} &P {} &N",
        excel_escape(&brand.footer_text),
        page_word,
        of_word
    ));
    if let Some(chart) = &sheet.chart {
        insert_chart(ws, chart, &sheet.name, next_free_row + 2, ncols, brand)?;
    }
    Ok(())
}

/// `&` starts a code in Excel's header/footer language.
fn excel_escape(text: &str) -> String {
    text.replace('&', "&&")
}

/// Writes the chart's data next to the table and inserts a native chart over
/// it, so the chart stays live data the client can edit.
fn insert_chart(
    ws: &mut Worksheet,
    chart: &Chart,
    sheet_name: &str,
    anchor_row: u32,
    table_cols: u16,
    brand: &BrandKit,
) -> Result<(), RenderError> {
    let data_col = table_cols + 1;
    let header = Format::new()
        .set_bold()
        .set_font_name(brand.body_font.as_str())
        .set_font_color(Color::RGB(0x5B6672));
    let value_fmt = Format::new()
        .set_font_name(brand.body_font.as_str())
        .set_num_format(brand.excel_format(chart.format));
    ws.write_string_with_format(HEADER_ROW, data_col, "", &header)
        .map_err(engine)?;
    for (s, series) in chart.series.iter().enumerate() {
        ws.write_string_with_format(
            HEADER_ROW,
            data_col + 1 + s as u16,
            series.name.as_str(),
            &header,
        )
        .map_err(engine)?;
    }
    for (i, category) in chart.categories.iter().enumerate() {
        let row = HEADER_ROW + 1 + i as u32;
        ws.write_string(row, data_col, category.as_str())
            .map_err(engine)?;
        for (s, series) in chart.series.iter().enumerate() {
            if let Some(v) = series.values.get(i) {
                ws.write_number_with_format(row, data_col + 1 + s as u16, *v, &value_fmt)
                    .map_err(engine)?;
            }
        }
    }
    let last = HEADER_ROW + chart.categories.len().max(1) as u32;
    let kind = match chart.kind {
        ChartKind::Bar => ChartType::Column,
        ChartKind::StackedBar => ChartType::ColumnStacked,
        ChartKind::Line => ChartType::Line,
        ChartKind::Pie => ChartType::Pie,
    };
    let mut xlsx_chart = XlsxChart::new(kind);
    for s in 0..chart.series.len() {
        let col = data_col + 1 + s as u16;
        let color = rgb(brand.series_color(s));
        let format = match chart.kind {
            ChartKind::Line => ChartFormat::new()
                .set_line(ChartLine::new().set_color(color).set_width(2.25))
                .clone(),
            _ => ChartFormat::new()
                .set_solid_fill(ChartSolidFill::new().set_color(color))
                .clone(),
        };
        let mut format = format;
        let added = xlsx_chart
            .add_series()
            .set_categories((sheet_name, HEADER_ROW + 1, data_col, last, data_col))
            .set_values((sheet_name, HEADER_ROW + 1, col, last, col))
            .set_name((sheet_name, HEADER_ROW, col))
            .set_format(&mut format);
        if chart.kind == ChartKind::Pie {
            let points: Vec<ChartPoint> = (0..chart.categories.len())
                .map(|i| {
                    ChartPoint::new().set_format(ChartFormat::new().set_solid_fill(
                        ChartSolidFill::new().set_color(rgb(brand.series_color(i))),
                    ))
                })
                .collect();
            added.set_points(&points);
        }
    }
    match &chart.title {
        Some(title) => {
            xlsx_chart.title().set_name(title.as_str());
        }
        None => {
            xlsx_chart.title().set_hidden();
        }
    }
    if chart.kind != ChartKind::Pie {
        xlsx_chart
            .y_axis()
            .set_num_format(brand.excel_format(chart.format));
    }
    xlsx_chart.set_width(640).set_height(320);
    ws.insert_chart(anchor_row, 0, &xlsx_chart)
        .map_err(engine)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::column_letter;

    #[test]
    fn column_letters_roll_over_like_excel() {
        assert_eq!(column_letter(0), "A");
        assert_eq!(column_letter(25), "Z");
        assert_eq!(column_letter(26), "AA");
        assert_eq!(column_letter(701), "ZZ");
        assert_eq!(column_letter(702), "AAA");
    }
}

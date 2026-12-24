//! Read-only worksheet evidence. Formula text is retained; formulas are never evaluated.
use anyhow::{anyhow, bail, Result};
use calamine::{open_workbook_from_rs, Data, Reader, Xlsx};
use serde_json::{json, Map, Value};
use std::{collections::BTreeMap, io::Cursor};

const MAX_CELLS: usize = 2_000_000;
const MAX_SHEETS: usize = 256;
const MAX_TEXT_BYTES: usize = 128 * 1024 * 1024;

fn column_name(mut index: u32) -> String {
    let mut result = Vec::new();
    loop {
        result.push((b'A' + (index % 26) as u8) as char);
        if index < 26 {
            break;
        }
        index = index / 26 - 1;
    }
    result.into_iter().rev().collect()
}

fn cell_value(cell: &Data) -> Value {
    match cell {
        Data::Empty => Value::Null,
        Data::Int(value) => json!(value),
        Data::Float(value) => serde_json::Number::from_f64(*value)
            .map(Value::Number)
            .unwrap_or(Value::Null),
        Data::Bool(value) => json!(value),
        Data::String(value) | Data::DateTimeIso(value) | Data::DurationIso(value) => json!(value),
        Data::Error(value) => json!(value.to_string()),
        Data::DateTime(value) if value.is_duration() => value
            .as_duration()
            .map(|d| json!(d.to_string()))
            .unwrap_or(Value::Null),
        Data::DateTime(value) => value
            .as_datetime()
            .map(|d| json!(d.format("%Y-%m-%dT%H:%M:%S%.f").to_string()))
            .unwrap_or(Value::Null),
    }
}

fn check_position(row: u32, column: u32, previous_cells: usize) -> Result<()> {
    let span = (u64::from(row) + 1) * (u64::from(column) + 1);
    if span.saturating_add(previous_cells as u64) > MAX_CELLS as u64 {
        bail!("Workbook exceeds the 2,000,000 cell inspection limit.");
    }
    Ok(())
}

/// Collections use original Excel coordinates, preserving title and header rows.
pub fn read(bytes: Vec<u8>) -> Result<Value> {
    let mut workbook: Xlsx<Cursor<Vec<u8>>> = open_workbook_from_rs(Cursor::new(bytes))
        .map_err(|_| anyhow!("The workbook is not a readable, unencrypted XLSX file."))?;
    let sheets = workbook.sheet_names().to_owned();
    if sheets.len() > MAX_SHEETS {
        bail!("Workbook exceeds the 256 worksheet inspection limit.");
    }
    let mut document = Map::new();
    let mut sheet_metadata = Map::new();
    let mut expanded_cells = 0usize;
    let mut scanned_cells = 0usize;
    let mut text_bytes = 0usize;
    for name in sheets {
        let mut rows: BTreeMap<u32, Map<String, Value>> = BTreeMap::new();
        let mut max_row = 0u32;
        let mut max_column = 0u32;
        let mut any = false;
        // Streaming avoids allocating the workbook's declared rectangular dimensions.
        {
            let mut reader = workbook
                .worksheet_cells_reader(&name)
                .map_err(|_| anyhow!("A workbook worksheet could not be read."))?;
            while let Some(cell) = reader
                .next_cell()
                .map_err(|_| anyhow!("A worksheet contains malformed cell data."))?
            {
                scanned_cells += 1;
                if scanned_cells > MAX_CELLS {
                    bail!("Workbook exceeds the 2,000,000 cell inspection limit.");
                }
                let data: Data = cell.get_value().clone().into();
                if matches!(data, Data::Empty) {
                    continue;
                }
                let (row, column) = cell.get_position();
                max_row = max_row.max(row);
                max_column = max_column.max(column);
                check_position(max_row, max_column, expanded_cells)?;
                let value = cell_value(&data);
                text_bytes += value.as_str().map(str::len).unwrap_or(0);
                if text_bytes > MAX_TEXT_BYTES {
                    bail!("Workbook cell text exceeds the inspection limit.");
                }
                rows.entry(row)
                    .or_default()
                    .insert(column_name(column), value);
                any = true;
            }
        }
        // A separate stream retains cached-value-less formula cells without evaluating them.
        let mut formula_count = 0usize;
        {
            let mut reader = workbook
                .worksheet_cells_reader(&name)
                .map_err(|_| anyhow!("Workbook formula evidence could not be read."))?;
            while let Some(cell) = reader
                .next_formula()
                .map_err(|_| anyhow!("A worksheet contains malformed formula data."))?
            {
                let formula = cell.get_value();
                if formula.is_empty() {
                    continue;
                }
                formula_count += 1;
                if formula_count > MAX_CELLS {
                    bail!("Workbook formula count exceeds the inspection limit.");
                }
                text_bytes += formula.len();
                if text_bytes > MAX_TEXT_BYTES {
                    bail!("Workbook formula text exceeds the inspection limit.");
                }
                let (row, column) = cell.get_position();
                max_row = max_row.max(row);
                max_column = max_column.max(column);
                check_position(max_row, max_column, expanded_cells)?;
                let record = rows.entry(row).or_default();
                let column = column_name(column);
                record.entry(column.clone()).or_insert(Value::Null);
                record
                    .entry("_formulas".to_owned())
                    .or_insert_with(|| json!({}))[&column] = json!(formula);
                any = true;
            }
        }
        let mut output = Vec::new();
        if any {
            expanded_cells += (max_row as usize + 1) * (max_column as usize + 1);
            for row in 0..=max_row {
                let mut record = rows.remove(&row).unwrap_or_default();
                record.insert("_row".into(), json!(row + 1));
                output.push(Value::Object(record));
            }
        }
        sheet_metadata.insert(name.clone(), json!({"row_count":output.len(),"column_count":if any{max_column+1}else{0},"formula_count":formula_count}));
        document.insert(format!("Worksheet: {name}"), Value::Array(output));
    }
    document.insert("WorkbookMetadata".into(), json!({
        "worksheets":sheet_metadata,"cell_coordinates":"_row is the original Excel row; A, B, ... are original Excel columns. Title and header rows are retained.",
        "date_semantics":"Excel dates preserve the recorded calendar value. No timezone is assigned.",
        "formula_semantics":"Cell values are cached workbook results. _formulas retains formula text; formulas were not recalculated or executed. A null cached value is unknown.",
        "expanded_cells":expanded_cells
    }));
    Ok(Value::Object(document))
}

#[cfg(test)]
mod tests {
    use super::*;
    use calamine::{ExcelDateTime, ExcelDateTimeType};

    #[test]
    fn columns_preserve_excel_coordinates() {
        assert_eq!(column_name(0), "A");
        assert_eq!(column_name(25), "Z");
        assert_eq!(column_name(26), "AA");
        assert_eq!(column_name(16383), "XFD");
    }
    #[test]
    fn scalar_values_and_unknown_remain_distinct() {
        assert_eq!(cell_value(&Data::Int(0)), json!(0));
        assert_eq!(cell_value(&Data::Bool(false)), json!(false));
        assert!(cell_value(&Data::Empty).is_null());
        assert!(cell_value(&Data::Float(f64::NAN)).is_null());
        assert_eq!(
            cell_value(&Data::String("=unsafe formula text".into())),
            json!("=unsafe formula text")
        );
    }
    #[test]
    fn excel_dates_do_not_invent_timezone() {
        let result = cell_value(&Data::DateTime(ExcelDateTime::new(
            45943.5,
            ExcelDateTimeType::DateTime,
            false,
        )));
        assert_eq!(result, json!("2025-10-13T12:00:00"));
    }
    #[test]
    fn sparse_positions_cannot_allocate_an_unbounded_rectangle() {
        assert!(check_position(1_000_000, 100, 0).is_err());
        assert!(check_position(999, 999, 1_500_000).is_err());
        assert!(check_position(999, 999, 0).is_ok());
        assert!(read(b"not an XLSX".to_vec()).is_err());
    }
}

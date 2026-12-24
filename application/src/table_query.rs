//! Shared, bounded grid filters. User text is bound JSON, never SQL syntax.
use crate::{ApiError, ApiResult};
use axum::http::StatusCode;
use serde_json::Value;

pub fn parse(input: Option<&str>) -> ApiResult<Value> {
    let bad = || {
        ApiError(
            StatusCode::UNPROCESSABLE_ENTITY,
            "Invalid column filter. Use up to 12 text, boolean or numeric comparisons.".into(),
        )
    };
    let input = input.unwrap_or("[]");
    if input.len() > 20000 {
        return Err(bad());
    }
    let value: Value = serde_json::from_str(input).map_err(|_| bad())?;
    let filters = value.as_array().ok_or_else(bad)?;
    if filters.len() > 12 {
        return Err(bad());
    }
    for f in filters {
        let column = f["column"].as_str().ok_or_else(bad)?;
        let kind = f["type"].as_str().ok_or_else(bad)?;
        let op = f["op"].as_str().ok_or_else(bad)?;
        let text = f["value"].as_str().ok_or_else(bad)?;
        if column.is_empty() || column.len() > 1000 || text.len() > 1000 {
            return Err(bad());
        }
        let allowed = match kind {
            "text" => ["contains", "eq", "starts", "empty", "notempty"].contains(&op),
            "boolean" => ["eq", "empty", "notempty"].contains(&op),
            "number" => ["eq", "gt", "lt", "ge", "le", "empty", "notempty"].contains(&op),
            _ => false,
        };
        if !allowed {
            return Err(bad());
        }
        if !["empty", "notempty"].contains(&op) {
            if text.trim().is_empty() {
                return Err(bad());
            }
            if kind == "boolean" && !["true", "false"].contains(&text) {
                return Err(bad());
            }
            if kind == "number"
                && (text.len() > 100
                    || !text.parse::<f64>().is_ok_and(f64::is_finite)
                    || !text
                        .chars()
                        .all(|c| c.is_ascii_digit() || "+-.".contains(c)))
            {
                return Err(bad());
            }
        }
    }
    Ok(value)
}

pub fn columns(filters: &Value, sort: Option<&str>, allowed: &[&str]) -> ApiResult<()> {
    if filters
        .as_array()
        .into_iter()
        .flatten()
        .any(|f| !allowed.contains(&f["column"].as_str().unwrap_or("")))
        || sort.is_some_and(|s| !s.is_empty() && !allowed.contains(&s))
    {
        return Err(ApiError(
            StatusCode::UNPROCESSABLE_ENTITY,
            "Unknown grid column.".into(),
        ));
    }
    Ok(())
}

fn numeric(value: &str) -> String {
    format!("CASE WHEN length({value})<=100 AND {value} ~ '^[+-]?([0-9]+[.]?[0-9]*|[.][0-9]+)$' THEN ({value})::numeric END")
}

// data and parameter are internal SQL expressions, not user input.
pub fn predicate(data: &str, parameter: &str) -> String {
    let text = format!("({data}->>(f->>'column'))");
    let num = numeric(&text);
    let target = numeric("(f->>'value')");
    format!("NOT EXISTS (SELECT 1 FROM jsonb_array_elements({parameter}::jsonb) f WHERE NOT coalesce(CASE
        WHEN f->>'op'='empty' THEN nullif(btrim({text}),'') IS NULL
        WHEN f->>'op'='notempty' THEN nullif(btrim({text}),'') IS NOT NULL
        WHEN f->>'type'='number' THEN CASE f->>'op' WHEN 'eq' THEN ({num})=({target}) WHEN 'gt' THEN ({num})>({target}) WHEN 'lt' THEN ({num})<({target}) WHEN 'ge' THEN ({num})>=({target}) WHEN 'le' THEN ({num})<=({target}) END
        WHEN f->>'type'='boolean' THEN lower({text}) IN ('true','false') AND lower({text})=f->>'value'
        ELSE CASE f->>'op' WHEN 'eq' THEN lower({text})=lower(f->>'value') WHEN 'starts' THEN starts_with(lower({text}),lower(f->>'value')) ELSE strpos(lower({text}),lower(f->>'value'))>0 END END,false))")
}

pub fn order(data: &str, parameter: &str, direction: Option<&str>) -> String {
    scalar_order(&format!("({data}->>{parameter})"), direction)
}

// For catalog columns, order the selected scalar instead of constructing every
// field (including unrelated relationships) just to extract one sort value.
pub fn scalar_order(text: &str, direction: Option<&str>) -> String {
    let num = numeric(text);
    let direction = if direction == Some("desc") {
        "DESC"
    } else {
        "ASC"
    };
    format!("CASE WHEN nullif(btrim({text}),'') IS NULL THEN NULL WHEN ({num}) IS NOT NULL THEN to_jsonb(({num})) WHEN lower({text}) IN ('true','false') THEN to_jsonb(({text})::boolean) ELSE to_jsonb(lower({text})) END {direction} NULLS LAST")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn validates_types_and_limits() {
        assert_eq!(parse(None).unwrap(), json!([]));
        for f in [
            json!({"column":"count","type":"number","op":"gt","value":"2.5"}),
            json!({"column":"deleted","type":"boolean","op":"eq","value":"false"}),
        ] {
            assert!(parse(Some(&json!([f]).to_string())).is_ok());
        }
        for value in ["NaN", "Infinity", "", "1e999", "1;DROP TABLE x"] {
            assert!(parse(Some(
                &json!([{"column":"count","type":"number","op":"gt","value":value}]).to_string()
            ))
            .is_err());
        }
        assert!(parse(Some("{}")).is_err());
        assert!(parse(Some(
            &json!([{"column":"x","type":"boolean","op":"contains","value":"false"}]).to_string()
        ))
        .is_err());
    }
}

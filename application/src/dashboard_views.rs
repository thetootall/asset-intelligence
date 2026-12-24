//! Versioned presentation definitions. JSON may select approved bindings, never SQL or URLs.
use crate::{invalid, ApiError, ApiResult, App};
use axum::{
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    Json,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sqlx::Row;
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Definition {
    pub schema_version: u32,
    pub name: String,
    pub description: String,
    pub source: String,
    pub options: Options,
    pub widgets: Vec<Widget>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub theme: Option<Theme>,
}
#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Theme {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub preset: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub colors: Option<BTreeMap<String, String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub series: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub font_family: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub heading_font_family: Option<String>,
}
fn validate_theme(theme: &Theme) -> ApiResult<()> {
    let color = |v: &str| {
        v.len() == 7 && v.starts_with('#') && v.as_bytes()[1..].iter().all(u8::is_ascii_hexdigit)
    };
    let font = |v: &str| {
        !v.is_empty()
            && v.len() <= 64
            && v.trim() == v
            && v.as_bytes()[0].is_ascii_alphabetic()
            && v.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b' ' || b == b'-')
    };
    let keys = [
        "accent",
        "background",
        "surface",
        "surface_soft",
        "text",
        "muted",
        "border",
        "link",
        "heading",
        "value",
    ];
    if theme.preset.as_deref().is_some_and(|v| v != "datasite")
        || theme.colors.as_ref().is_some_and(|colors| {
            colors
                .iter()
                .any(|(k, v)| !keys.contains(&k.as_str()) || !color(v))
        })
        || theme
            .series
            .as_ref()
            .is_some_and(|series| series.len() != 4 || series.iter().any(|v| !color(v)))
        || theme.font_family.as_deref().is_some_and(|v| !font(v))
        || theme
            .heading_font_family
            .as_deref()
            .is_some_and(|v| !font(v))
    {
        return Err(invalid("Use the datasite preset, supported #RRGGBB colors, four series colors, and plain font family names up to 64 characters. CSS and font URLs are not supported."));
    }
    Ok(())
}
#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Options {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub period: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub device_filters: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub group_origin: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hide_microsoft: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lookback_days: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub user_domain: Option<String>,
}
#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Widget {
    pub id: String,
    pub kind: String,
    pub title: String,
    pub width: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub field: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub columns: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub page_size: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub chart_type: Option<String>,
}
pub fn validate(d: &Definition) -> ApiResult<()> {
    if let Some(theme) = &d.theme {
        validate_theme(theme)?;
    }
    let text =
        |v: &str, max| !v.trim().is_empty() && v.len() <= max && !v.chars().any(char::is_control);
    if d.schema_version != 1
        || !text(&d.name, 100)
        || d.description.len() > 500
        || d.widgets.is_empty()
        || d.widgets.len() > 16
    {
        return Err(invalid("Use schema version 1, a name up to 100 characters, description up to 500, and 1–16 widgets."));
    }
    let m365 = d.source == "m365-adoption";
    if m365 != d.options.period.is_some()
        || d.options
            .period
            .as_deref()
            .is_some_and(|p| !crate::m365_snapshots::PERIODS.contains(&p))
    {
        return Err(invalid(
            "M365 dashboards require period D7, D30, D90 or D180.",
        ));
    }
    let migration = d.source == "migration-readiness";
    let domains = d.source == "domain-activity";
    let shadow = d.source == "shadow-ai";
    let executive = d.source == "portfolio-executive";
    let endpoints = d.source == "endpoint-inventory";
    let groups = d.source == "group-activity";
    if d.options
        .group_origin
        .as_deref()
        .is_some_and(|origin| !groups || !crate::group_activity::ORIGINS.contains(&origin))
    {
        return Err(invalid(
            "Group inventory origin requires a Group Activity view and a supported origin.",
        ));
    }
    if let Some(filters) = &d.options.device_filters {
        if !endpoints {
            return Err(invalid(
                "device inventory filters require endpoint inventory.",
            ));
        }
        let filters = crate::table_query::parse(Some(&filters.to_string()))?;
        crate::table_query::columns(&filters, None, crate::endpoints::DEVICE_COLUMNS)?;
    }
    if !migration
        && !domains
        && !shadow
        && !executive
        && !endpoints
        && !groups
        && !m365
        && d.source != "application-activity"
    {
        return Err(invalid("Unsupported dashboard source."));
    }
    if d.options
        .user_domain
        .as_deref()
        .is_some_and(|v| !domains || crate::insights_domains::domain(v).is_none())
    {
        return Err(invalid(
            "user_domain requires a domain-activity view and an exact UPN domain or Unknown.",
        ));
    }
    if shadow || executive || endpoints || m365 {
        if d.options.hide_microsoft.is_some() || d.options.lookback_days.is_some() {
            return Err(invalid(
                "This dashboard uses accepted inventory and no activity options.",
            ));
        }
    } else if groups {
        if d.options.hide_microsoft.is_some()
            || d.options
                .lookback_days
                .is_some_and(|d| !matches!(d, 7 | 30 | 90))
        {
            return Err(invalid(
                "Group Activity supports a 7, 30 or 90 day directory query window.",
            ));
        }
    } else if migration {
        if d.options.hide_microsoft.is_some()
            || !matches!(d.options.lookback_days, Some(7 | 30 | 90))
        {
            return Err(invalid(
                "Migration views require lookback_days of 7, 30 or 90 and no Microsoft filter.",
            ));
        }
    } else if d.options.hide_microsoft.is_none() || d.options.lookback_days.is_some() {
        return Err(invalid("Activity views require hide_microsoft; their window comes from accepted collection evidence."));
    }
    let mut ids = BTreeSet::new();
    for w in &d.widgets {
        if w.id.is_empty()
            || w.id.len() > 50
            || !w
                .id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
            || !ids.insert(&w.id)
            || !text(&w.title, 100)
            || !["quarter", "third", "half", "full"].contains(&w.width.as_str())
        {
            return Err(invalid("Widget IDs must be unique simple identifiers; provide a title and quarter, third, half or full width."));
        }
        let allowed: &[&str] = match (migration, w.kind.as_str()) {
            (_, "m365-section") if m365 => &[
                "messaging",
                "adoption",
                "clients",
                "sharepoint",
                "storage",
                "availability",
                "trend",
                "provenance",
            ],
            (_, _) if m365 => return Err(invalid("M365 dashboards support m365-section widgets.")),
            (_, "metric") if groups => crate::group_activity::METRICS,
            (_, "breakdown") if groups => crate::group_activity::BREAKDOWNS,
            (_, "group-records") if groups => crate::group_activity::COLUMNS,
            (_, kind) if groups && kind != "freshness" => {
                return Err(invalid(
                    "Group Activity supports metrics, group records, breakdowns and freshness.",
                ));
            }
            (_, "metric") if endpoints => &[
                "devices",
                "intune",
                "defender",
                "both",
                "noncompliant",
                "high_risk",
            ],
            (_, kind) if endpoints && kind != "freshness" => {
                return Err(invalid(
                    "Endpoint dashboards support metrics and freshness.",
                ))
            }
            (_, "metric") if executive => &[
                "assets",
                "active_assets",
                "accepted_matches",
                "attested_owners",
                "open_findings",
                "critical_findings",
            ],
            (_, kind) if executive && kind != "freshness" => {
                return Err(invalid(
                    "Executive dashboards support metrics and freshness.",
                ))
            }
            (_, "ai-pane") if shadow => &["verified", "shadow", "high_risk"],
            (_, kind) if shadow && kind != "freshness" => {
                return Err(invalid("Shadow AI supports ai-pane and freshness widgets."))
            }
            (false, "domains") if domains => &[
                "domain",
                "successful_logins",
                "active_users",
                "active_apps",
                "failed_attempts",
            ],
            (false, "metric") => &[
                "successful_logins",
                "active_users",
                "active_apps",
                "failed_attempts",
            ],
            (false, "trend") => &["successful_logins", "active_users", "failed_attempts"],
            (true, "metric") => &[
                "users",
                "connected",
                "unmatched",
                "ambiguous",
                "not_migrating",
                "users_with_app_gaps",
            ],
            (true, "breakdown") => &["readiness", "match_status", "disposition"],
            (false, "applications") => &[
                "name",
                "successful_logins",
                "active_users",
                "failed_attempts",
            ],
            (_, "freshness") => &["name", "status", "collected_at"],
            _ => {
                return Err(invalid(
                    "Widget kind is not available for this dashboard source.",
                ))
            }
        };
        if let Some(chart) = w.chart_type.as_deref() {
            let charts: &[&str] = match (d.source.as_str(), w.kind.as_str(), w.field.as_deref()) {
                ("application-activity" | "domain-activity", "trend", _) => &[
                    "column",
                    "horizontal",
                    "line",
                    "grouped",
                    "stacked",
                    "percent",
                    "donut",
                    "heatmap",
                    "scatter",
                ],
                ("group-activity", "breakdown", _) => &["horizontal", "column", "donut"],
                ("migration-readiness", "breakdown", _) => {
                    &["horizontal", "column", "stacked", "percent", "donut"]
                }
                ("m365-adoption", "m365-section", Some("trend")) => {
                    &["column", "horizontal", "line", "heatmap"]
                }
                ("m365-adoption", "m365-section", Some("clients")) => &["horizontal", "column"],
                _ => &[],
            };
            if !charts.contains(&chart) {
                return Err(invalid("Unsupported chart type for this widget."));
            }
        }
        if matches!(
            w.kind.as_str(),
            "applications" | "domains" | "freshness" | "group-records"
        ) {
            let Some(columns) = &w.columns else {
                return Err(invalid("Table widgets require columns."));
            };
            if columns.is_empty()
                || columns.iter().collect::<BTreeSet<_>>().len() != columns.len()
                || columns.iter().any(|c| !allowed.contains(&c.as_str()))
                || w.field.is_some()
                || !matches!(w.page_size, Some(10 | 25 | 50))
            {
                return Err(invalid(
                    "Choose unique schema columns and a table page_size of 10, 25 or 50.",
                ));
            }
        } else if !w.field.as_deref().is_some_and(|f| allowed.contains(&f))
            || w.columns.is_some()
            || w.page_size.is_some()
        {
            return Err(invalid("Choose a supported metric/breakdown field; columns and page_size apply only to tables."));
        }
    }
    Ok(())
}
fn workspace() -> String {
    crate::tenants::current()
        .map(|t| t.code)
        .unwrap_or_else(|| "DSUS".into())
}
pub fn builtins() -> Vec<Value> {
    [
        include_str!("../web/dashboards/activity.json"),
        include_str!("../web/dashboards/migration.json"),
        include_str!("../web/dashboards/domains.json"),
        include_str!("../web/dashboards/grata.json"),
        include_str!("../web/dashboards/blueflame.json"),
        include_str!("../web/dashboards/shadow-ai.json"),
        include_str!("../web/dashboards/executive.json"),
        include_str!("../web/dashboards/endpoints.json"),
        include_str!("../web/dashboards/group-activity.json"),
        include_str!("../web/dashboards/m365.json"),
    ]
    .iter()
    .map(|s| serde_json::from_str(s).expect("checked built-in dashboard"))
    .collect()
}
pub async fn list(State(app): State<App>, h: HeaderMap) -> ApiResult<Json<Value>> {
    crate::permissions::require(&app, &h, "insights.read").await?;
    let scope = workspace();
    let grants = crate::permissions::effective(&app, &h).await?;
    let can_manage = !app.read_only
        && grants["permissions"]
            .as_array()
            .is_some_and(|p| p.iter().any(|v| v == "insights.manage"));
    let rows=sqlx::query(&crate::tenants::sql("SELECT id,definition,version,updated_by,updated_at FROM platform_dashboard_views WHERE workspace=$1 ORDER BY updated_at DESC,id"))
        .bind(&scope).fetch_all(&app.pool).await?;
    let mut views: Vec<Value> = [
        "activity",
        "migration",
        "domains",
        "grata",
        "blueflame",
        "shadow-ai",
        "executive",
        "endpoints",
        "group-activity",
        "m365",
    ]
    .into_iter()
    .zip(builtins())
    .filter(|(id, _)| {
        *id != "executive"
            || grants["permissions"]
                .as_array()
                .is_some_and(|p| p.iter().any(|v| v == "portfolio.read"))
    })
    .filter(|(id, _)| {
        *id != "endpoints"
            || grants["permissions"]
                .as_array()
                .is_some_and(|p| p.iter().any(|v| v == "collection.read"))
    })
    .filter(|(id, _)| {
        *id != "group-activity"
            || (scope == "DSUS"
                && grants["permissions"].as_array().is_some_and(|p| {
                    ["evidence.read", "collection.read", "ad.read"]
                        .iter()
                        .all(|key| p.iter().any(|v| v == *key))
                }))
    })
    .filter(|(id, _)| scope == "DSUS" || !["migration", "grata", "blueflame"].contains(id))
    .map(|(id, d)| json!({"id":id,"version":0,"builtin":true,"definition":d}))
    .collect();
    views.extend(rows.iter().map(|r|json!({"id":r.get::<Uuid,_>("id"),"version":r.get::<i64,_>("version"),"builtin":false,
        "definition":r.get::<Value,_>("definition"),"updated_by":r.get::<String,_>("updated_by"),"updated_at":r.get::<chrono::DateTime<chrono::Utc>,_>("updated_at")})));
    Ok(Json(
        json!({"views":views,"can_manage":can_manage,"workspace":scope}),
    ))
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Save {
    definition: Definition,
    version: i64,
}
pub async fn create(
    State(app): State<App>,
    h: HeaderMap,
    Json(body): Json<Save>,
) -> ApiResult<Json<Value>> {
    crate::verify_request(&app, &h)?;
    save(app, h, Uuid::new_v4(), body, true).await
}
pub async fn update(
    State(app): State<App>,
    h: HeaderMap,
    Path(id): Path<Uuid>,
    Json(body): Json<Save>,
) -> ApiResult<Json<Value>> {
    crate::verify_request(&app, &h)?;
    save(app, h, id, body, false).await
}
pub(crate) async fn save(
    app: App,
    h: HeaderMap,
    id: Uuid,
    mut body: Save,
    new: bool,
) -> ApiResult<Json<Value>> {
    let actor = crate::saved_reports::write_access(&app, &h).await?;
    body.definition.name = body.definition.name.trim().to_owned();
    validate(&body.definition)?;
    let scope = workspace();
    if scope != "DSUS" && body.definition.source == "group-activity" {
        return Err(invalid(
            "Group Activity views belong in the Classic AD workspace (DSUS).",
        ));
    }
    if scope != "DSUS" && body.definition.source == "migration-readiness" {
        return Err(invalid(
            "VALU8 to DSUS migration views belong in the DSUS workspace.",
        ));
    }
    if (new && body.version != 0) || (!new && body.version < 1) {
        return Err(invalid(
            "Supply the current saved version, or zero for a new copy.",
        ));
    }
    let definition =
        serde_json::to_value(&body.definition).map_err(|_| invalid("Invalid dashboard JSON."))?;
    let mut tx = app.pool.begin().await?;
    sqlx::query(&crate::tenants::sql(
        "SELECT pg_advisory_xact_lock(hashtextextended('dashboard-views:'||$1,0))",
    ))
    .bind(&scope)
    .execute(&mut *tx)
    .await?;
    let before=sqlx::query(&crate::tenants::sql("SELECT definition,version FROM platform_dashboard_views WHERE workspace=$1 AND id=$2 FOR UPDATE"))
        .bind(&scope).bind(id).fetch_optional(&mut *tx).await?;
    if !new && before.is_none() {
        return Err(ApiError(
            StatusCode::NOT_FOUND,
            "Dashboard view was not found in this workspace.".into(),
        ));
    }
    if before
        .as_ref()
        .is_some_and(|r| r.get::<i64, _>("version") != body.version)
    {
        return Err(ApiError(
            StatusCode::CONFLICT,
            "Dashboard changed in another session. Reload before updating, or save a new copy."
                .into(),
        ));
    }
    if new {
        let count: i64 = sqlx::query_scalar(&crate::tenants::sql(
            "SELECT count(*) FROM platform_dashboard_views WHERE workspace=$1",
        ))
        .bind(&scope)
        .fetch_one(&mut *tx)
        .await?;
        if count >= 100 {
            return Err(invalid(
                "This workspace has 100 saved dashboards. Update an existing view.",
            ));
        }
        sqlx::query(&crate::tenants::sql("INSERT INTO platform_dashboard_views(id,workspace,definition,updated_by) VALUES($1,$2,$3,$4)"))
            .bind(id).bind(&scope).bind(&definition).bind(&actor.name).execute(&mut *tx).await?;
    } else {
        sqlx::query(&crate::tenants::sql("UPDATE platform_dashboard_views SET definition=$3,version=version+1,updated_by=$4,updated_at=now() WHERE workspace=$1 AND id=$2"))
            .bind(&scope).bind(id).bind(&definition).bind(&actor.name).execute(&mut *tx).await?;
    }
    sqlx::query(&crate::tenants::sql("INSERT INTO audit(entity_type,entity_id,actor,action,before_data,after_data) VALUES('dashboard',$1,$2,'Save dashboard definition',$3,$4)"))
        .bind(id.to_string()).bind(&actor.name).bind(before.map(|r|r.get::<Value,_>("definition"))).bind(&definition).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(Json(
        json!({"id":id,"version":body.version+1,"definition":definition,"builtin":false,"updated_by":actor.name}),
    ))
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn safe_versioned_bindings() {
        for value in builtins() {
            let d: Definition = serde_json::from_value(value).unwrap();
            assert!(validate(&d).is_ok());
        }
        let mut m365: Definition =
            serde_json::from_value(builtins().last().unwrap().clone()).unwrap();
        m365.options.period = Some("D365".into());
        assert!(validate(&m365).is_err());
        m365.options.period = Some("D30".into());
        assert!(validate(&m365).is_ok());
        m365.widgets[0].field = Some("arbitrary-query".into());
        assert!(validate(&m365).is_err());
        let mut d: Definition = serde_json::from_value(builtins().remove(0)).unwrap();
        d.widgets[0].field = Some("DROP TABLE assets".into());
        assert!(validate(&d).is_err());
        d.widgets[0].field = Some("active_users".into());
        d.widgets.push(d.widgets[0].clone());
        assert!(validate(&d).is_err());
        let mut v = builtins().remove(0);
        v["sql"] = json!("SELECT * FROM secrets");
        assert!(serde_json::from_value::<Definition>(v).is_err());
    }
    #[test]
    fn group_activity_accepts_json_layout_edits_but_not_unapproved_bindings() {
        let v: Value =
            serde_json::from_str(include_str!("../web/dashboards/group-activity.json")).unwrap();
        let mut d: Definition = serde_json::from_value(v).unwrap();
        assert!(validate(&d).is_ok());
        d.options.group_origin = Some("On-prem only".into());
        d.widgets.swap(0, 2);
        d.widgets
            .iter_mut()
            .find(|w| w.kind == "group-records")
            .unwrap()
            .columns = Some(vec!["group_name".into(), "owner_names".into()]);
        assert!(validate(&d).is_ok());
        d.options.group_origin = Some("SELECT".into());
        assert!(validate(&d).is_err());
    }
    #[test]
    fn chart_types_follow_report_semantics() {
        let mut d: Definition = serde_json::from_value(builtins().remove(0)).unwrap();
        let trend = d.widgets.iter().position(|w| w.kind == "trend").unwrap();
        for chart in [
            "column",
            "horizontal",
            "line",
            "grouped",
            "stacked",
            "percent",
            "donut",
            "heatmap",
            "scatter",
        ] {
            d.widgets[trend].chart_type = Some(chart.into());
            assert!(validate(&d).is_ok());
            let saved = serde_json::to_value(&d).unwrap();
            assert_eq!(saved["widgets"][trend]["chart_type"], chart);
        }
        d.widgets[0].chart_type = Some("donut".into());
        assert!(validate(&d).is_err());
        let mut d: Definition = serde_json::from_value(builtins().last().unwrap().clone()).unwrap();
        let trend = d
            .widgets
            .iter()
            .position(|w| w.field.as_deref() == Some("trend"))
            .unwrap();
        for chart in ["column", "horizontal", "line", "heatmap"] {
            d.widgets[trend].chart_type = Some(chart.into());
            assert!(validate(&d).is_ok());
        }
        for chart in ["stacked", "percent", "donut", "scatter", "unknown"] {
            d.widgets[trend].chart_type = Some(chart.into());
            assert!(validate(&d).is_err());
        }
    }
    #[test]
    fn dashboard_theme_is_validated_and_round_trips() {
        let mut value = builtins().last().unwrap().clone();
        value["theme"] = json!({"preset":"datasite","colors":{"accent":"#ff7514"},"series":["#ff7514","#53636d","#1f1d1a","#1f4d78"],"font_family":"TT Datasite","heading_font_family":"Arial"});
        let definition: Definition = serde_json::from_value(value.clone()).unwrap();
        assert!(validate(&definition).is_ok());
        assert_eq!(
            serde_json::to_value(definition).unwrap()["theme"],
            value["theme"]
        );
        for theme in [
            json!({"colors":{"accent":"url(https://example.invalid)"}}),
            json!({"colors":{"unknown":"#123456"}}),
            json!({"font_family":"Arial;display:none"}),
            json!({"font_family":"https://example.invalid/font.woff2"}),
            json!({"series":["#ffffff"]}),
            json!({"preset":"unknown"}),
        ] {
            value["theme"] = theme;
            let definition: Definition = serde_json::from_value(value.clone()).unwrap();
            assert!(validate(&definition).is_err());
        }
        value["theme"] = json!({"css":"body { display:none }"});
        assert!(serde_json::from_value::<Definition>(value).is_err());
    }
}

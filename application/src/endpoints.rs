//! Entra-anchored endpoint views over accepted, tenant-scoped inventory.
use crate::{invalid, ApiError, ApiResult, App};
use axum::{
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode},
    Json,
};
use serde::Deserialize;
use serde_json::{json, Value};

pub const DEVICE_COLUMNS: &[&str] = &[
    "id",
    "name",
    "device_id",
    "manufacturer",
    "model",
    "serial",
    "storage_total_bytes",
    "storage_used_bytes",
    "ram_bytes",
    "os",
    "os_version",
    "ownership",
    "primary_users",
    "registered_owners",
    "category",
    "compliance",
    "encrypted",
    "jamf_records",
    "jamf_assigned_user",
    "last_jamf_inventory",
    "intune_records",
    "defender_records",
    "health",
    "risk",
    "exposure",
    "onboarding",
    "last_sync",
    "last_seen",
    "registration_date",
    "enabled",
    "coverage",
];
const EVIDENCE_COLUMNS: &[&str] = &[
    "id",
    "product_id",
    "release_id",
    "installation_id",
    "name",
    "publisher",
    "version",
    "platform",
    "architecture",
    "source",
    "device_id",
    "device_name",
    "inventory_id",
    "kind",
    "path",
    "sha1",
    "sha256",
    "observed_at",
    "first_seen",
    "last_seen",
    "collected_at",
    "basis",
    "observation_count",
];
const SOFTWARE_COLUMNS: &[&str] = &[
    "product_id",
    "architecture",
    "sources",
    "id",
    "name",
    "publisher",
    "version",
    "platform",
    "source",
    "devices",
];
const PERIPHERAL_COLUMNS: &[&str] = &[
    "id",
    "peripheral_id",
    "media_name",
    "hardware_ids",
    "vendor_id",
    "usb_product_id",
    "manufacturer",
    "bus_type",
    "class_guid",
    "observation_count",
    "action_types",
    "name",
    "model",
    "description",
    "serial",
    "class",
    "device_id",
    "device_name",
    "first_seen",
    "last_seen",
    "source",
];
const INSTALL_COLUMNS: &[&str] = &[
    "installation_id",
    "product_id",
    "release_id",
    "architecture",
    "platform",
    "identity_basis",
    "id",
    "name",
    "device_id",
    "device_name",
    "inventory_id",
    "source",
    "publisher",
    "version",
    "collected_at",
];
pub const SCOPE: &str = "Entra directory devices are the base inventory. Intune and Defender join only through a unique exact Entra device ID. Multiple source records remain visible; conflicting scalar values stay unknown. Primary users and registered owners are separate associations. Coverage means retained matching evidence, not a live connection. Defender is the primary application evidence source; Intune is secondary enrichment. Entra anchors device identity, not installed applications. JAMF is not connected, and Macs do not require Intune. Physical and virtual classifications are not inferred. Software releases, per-device associations and raw evidence are separate. Exact known release identities may aggregate source observations with Defender preferred; unknown releases remain source-specific; missing inventory is not an empty installation list.";

// SQL performs joins, aggregation, filtering and paging; no full-inventory payload in Rust.
fn cte() -> &'static str {
    r#"WITH entra AS NOT MATERIALIZED (
 SELECT e.row_id,e.object_id,e.tenant_id,e.data FROM source_device_profiles e WHERE e.retired_at IS NULL AND e.source_id='entra_devices' AND e.collection='Resources'
), linked AS MATERIALIZED (
 SELECT l.endpoint_id,r.row_id,r.tenant_id,r.source_id,r.object_id,r.data,r.software_count
 FROM endpoint_inventory_links l JOIN source_device_profiles r ON r.row_id=l.row_id
 JOIN entra e ON e.tenant_id=l.tenant_id AND e.object_id=l.endpoint_id
), devices AS NOT MATERIALIZED (
 SELECT p.data FROM endpoint_device_index p JOIN entra e ON e.row_id=p.row_id
), installations AS NOT MATERIALIZED (
 SELECT i.data FROM endpoint_installations i JOIN entra e ON e.tenant_id=i.tenant_id AND e.object_id=i.device_id
), reported_evidence AS MATERIALIZED (
 SELECT r.data || jsonb_build_object('device_id',l.endpoint_id,'device_name',e.data->>'DisplayName') AS data
 FROM source_entity_current r JOIN linked l ON l.source_id=r.source_id AND l.object_id=r.parent_id AND l.tenant_id=r.tenant_id JOIN entra e ON e.object_id=l.endpoint_id WHERE r.collection='SoftwareEvidence'
), binaries AS MATERIALIZED (
 SELECT b.id::text AS object_id,b.data,b.observations,l.endpoint_id,e.data->>'DisplayName' AS device_name,
 replace(CASE WHEN right(b.data->>'FolderPath',length(b.data->>'FileName'))=b.data->>'FileName' THEN b.data->>'FolderPath'
 ELSE concat(rtrim(b.data->>'FolderPath',chr(92)||'/'),'/',b.data->>'FileName') END,chr(92),'/') AS path
 FROM source_hardware_summaries b JOIN linked l ON l.source_id='defender_devices' AND l.object_id=b.inventory_id AND l.tenant_id=b.tenant_id JOIN entra e ON e.object_id=l.endpoint_id
 WHERE b.source_id='defender_software_evidence' AND b.collection='BinaryEvidence'
), evidence AS MATERIALIZED (
 SELECT data FROM reported_evidence
 UNION ALL
 SELECT jsonb_build_object('id',b.object_id,'device_id',b.endpoint_id,'device_name',b.device_name,'inventory_id',b.data->>'DeviceId',
 'source','defender_software_evidence','kind','Observed binary execution','path',b.path,'name',b.data->>'FileName',
 'publisher',nullif(b.data->>'ProcessVersionInfoCompanyName',''),'version',nullif(b.data->>'ProcessVersionInfoProductVersion',''),
 'sha1',nullif(b.data->>'SHA1',''),'sha256',nullif(b.data->>'SHA256',''),'first_seen',b.data->>'FirstSeen','last_seen',b.data->>'LastSeen','observed_at',b.data->>'LastSeen',
 'installation_id',CASE WHEN m.n=1 THEN m.installation_id END,'release_id',CASE WHEN m.n=1 THEN m.release_id END,'product_id',CASE WHEN m.n=1 THEN m.product_id END,
 'basis',CASE WHEN m.n=1 THEN 'Unique device/path and explicit reported-version match; historical execution evidence' WHEN m.n>1 THEN 'Ambiguous installation match; execution evidence retained' ELSE 'No verified installation match; execution evidence retained' END,'observation_count',b.observations)
 FROM binaries b LEFT JOIN LATERAL (
 SELECT count(DISTINCT e.data->>'installation_id') n,min(e.data->>'installation_id') installation_id,min(e.data->>'release_id') release_id,min(e.data->>'product_id') product_id
 FROM reported_evidence e WHERE e.data->>'device_id'=b.endpoint_id AND e.data->>'kind'='Disk installation evidence'
 AND nullif(b.data->>'ProcessVersionInfoProductVersion','')=e.data->>'version'
 AND (CASE WHEN lower(e.data->>'platform') LIKE 'windows%' THEN lower(b.path) ELSE b.path END = CASE WHEN lower(e.data->>'platform') LIKE 'windows%' THEN lower(replace(e.data->>'path',chr(92),'/')) ELSE replace(e.data->>'path',chr(92),'/') END
 OR starts_with(CASE WHEN lower(e.data->>'platform') LIKE 'windows%' THEN lower(b.path) ELSE b.path END, rtrim(CASE WHEN lower(e.data->>'platform') LIKE 'windows%' THEN lower(replace(e.data->>'path',chr(92),'/')) ELSE replace(e.data->>'path',chr(92),'/') END,'/')||'/'))
 ) m ON true
 ), peripheral_observations AS (
 SELECT l.endpoint_id,e.data->>'DisplayName' AS device_name,p.tenant_id,p.id::text AS object_id,p.data,
 coalesce(nullif(p.data->>'PeripheralId',''),p.id::text) AS peripheral_id
 FROM source_hardware_summaries p JOIN linked l ON l.source_id='defender_devices' AND l.object_id=p.inventory_id AND l.tenant_id=p.tenant_id
 JOIN entra e ON e.object_id=l.endpoint_id WHERE p.source_id='defender_peripherals' AND p.collection='Peripherals'
), peripherals AS (
 SELECT jsonb_build_object('id',md5(jsonb_build_array(endpoint_id,peripheral_id)::text),
 'device_id',endpoint_id,'device_name',device_name,
 'name',coalesce((array_agg(coalesce(nullif(data->>'MediaName',''),nullif(data->>'Model',''),nullif(data->>'Description','')) ORDER BY data->>'LastSeen' DESC) FILTER (WHERE coalesce(nullif(data->>'MediaName',''),nullif(data->>'Model',''),nullif(data->>'Description','')) IS NOT NULL))[1],'Unidentified USB peripheral'),
 'peripheral_id',min(CASE WHEN position(chr(92) in data->>'PeripheralId')>0 OR data->>'PeripheralId' LIKE 'IOUSB:%' THEN data->>'PeripheralId' END),
 'model',CASE WHEN count(DISTINCT nullif(data->>'Model',''))=1 THEN min(nullif(data->>'Model','')) END,
 'media_name',string_agg(DISTINCT nullif(data->>'MediaName',''),'; '),
 'description',string_agg(DISTINCT nullif(data->>'Description',''),'; '),
 'serial',CASE WHEN count(DISTINCT nullif(data->>'SerialNumber',''))=1 THEN min(nullif(data->>'SerialNumber','')) END,
 'class',string_agg(DISTINCT nullif(data->>'Class',''),'; '),
 'hardware_ids',public.usb_hardware_ids(jsonb_agg(data->'VendorIds')),
 'vendor_id',string_agg(DISTINCT nullif(data->>'VendorId',''),'; '),
 'usb_product_id',string_agg(DISTINCT nullif(data->>'ProductId',''),'; '),
 'manufacturer',string_agg(DISTINCT nullif(data->>'Manufacturer',''),'; '),
 'bus_type',string_agg(DISTINCT nullif(data->>'BusType',''),'; '),
 'class_guid',string_agg(DISTINCT nullif(data->>'ClassGuid',''),'; '),
 'action_types',string_agg(DISTINCT nullif(data->>'ActionType',''),'; '),
 'observation_count',CASE WHEN bool_and(data->>'ObservationCount' IS NOT NULL) THEN sum((data->>'ObservationCount')::bigint) END,
 'first_seen',min(data->>'FirstSeen'),'last_seen',max(data->>'LastSeen'),'source','defender_peripherals') AS data
 FROM peripheral_observations GROUP BY endpoint_id,device_name,peripheral_id
), peripheral_evidence AS (
 SELECT p.tenant_id,jsonb_build_object('id',p.object_id,'device_id',p.endpoint_id,'device_name',p.device_name,
 'name',coalesce(nullif(p.data->>'MediaName',''),nullif(p.data->>'Model',''),nullif(p.data->>'Description',''),'Unidentified USB peripheral'),
 'peripheral_id',CASE WHEN position(chr(92) in p.data->>'PeripheralId')>0 OR p.data->>'PeripheralId' LIKE 'IOUSB:%' THEN p.data->>'PeripheralId' END,'media_name',p.data->>'MediaName','model',p.data->>'Model',
 'description',p.data->>'Description','serial',p.data->>'SerialNumber','class',p.data->>'Class',
 'hardware_ids',p.data->'VendorIds','vendor_id',p.data->>'VendorId','usb_product_id',p.data->>'ProductId',
 'manufacturer',p.data->>'Manufacturer','bus_type',p.data->>'BusType','class_guid',p.data->>'ClassGuid',
 'action_types',p.data->>'ActionType','observation_count',p.data->'ObservationCount',
 'first_seen',p.data->>'FirstSeen','last_seen',p.data->>'LastSeen','source','defender_peripherals',
 'payload_hash',p.data->>'PayloadHash') AS data
 FROM peripheral_observations p
), software AS NOT MATERIALIZED (
 SELECT r.data FROM endpoint_releases r
) "#
}

// Select requested identities before linked inventory; duplicate checks use exact
// tenant/device-key seeks and still reject ambiguous Entra identities.
fn scoped_devices(predicate: &str) -> String {
    let accepted =
        "WHERE e.retired_at IS NULL AND e.source_id='entra_devices' AND e.collection='Resources'";
    cte().replacen(accepted, &format!("{accepted} AND {predicate}"), 1).replace("SELECT r.data FROM endpoint_releases r", "SELECT (array_agg(data ORDER BY (data->>'source_priority')::int,data->>'source',data->>'installation_id'))[1] - ARRAY['installation_id','inventory_id','device_id','device_name','identity_basis'] || jsonb_build_object('devices',count(DISTINCT data->>'device_id'),'sources',string_agg(DISTINCT data->>'source',', ' ORDER BY data->>'source')) AS data FROM installations GROUP BY data->>'id'")
}
fn scoped_cte(parameter: &str) -> String {
    scoped_devices(&format!("e.object_id={parameter}"))
}

// Count/filter/order only compact USB metadata. Payload dictionary probes happen
// after LIMIT, never while counting all event variants or scanning raw history.
fn usb_payload_page_sql(predicate: &str, order: &str) -> String {
    format!("{} , filtered AS MATERIALIZED (SELECT tenant_id,data FROM peripheral_evidence WHERE {predicate}), paged AS MATERIALIZED (SELECT tenant_id,data FROM filtered ORDER BY {order},data->>'id' LIMIT $3 OFFSET $4) SELECT jsonb_build_object('total',(SELECT count(*) FROM filtered),'records',coalesce((SELECT jsonb_agg(p.data||jsonb_build_object('additional_fields',u.payload)) FROM paged p LEFT JOIN LATERAL (SELECT payload FROM source_usb_payloads WHERE tenant_id=p.tenant_id AND hash=p.data->>'payload_hash' OFFSET 0) u ON true),'[]'::jsonb))", scoped_cte("$5"))
}

const APPLICATION_COLUMNS: &[&str] = &[
    "id",
    "name",
    "publisher",
    "version",
    "source",
    "collected_at",
    "device_id",
    "device_name",
];
// This is a display grouping by reported name, not a merge of source identities.
// Preserve every version, publisher and underlying installation observation.
const APPLICATION_GROUPS: &str = r#", application_names AS (
 SELECT data,coalesce(nullif(regexp_replace(lower(btrim(data->>'name')),'[_[:space:]]+',' ','g'),''),data->>'installation_id') AS name_key FROM installations
), applications AS (
 SELECT jsonb_build_object('id',md5(jsonb_build_array(data->>'device_id',name_key)::text),
 'name',coalesce((array_agg(data->>'name' ORDER BY CASE WHEN data->>'source'='intune_devices' THEN 0 ELSE 1 END,data->>'name'))[1],'Unknown'),
 'publisher',string_agg(DISTINCT nullif(data->>'publisher',''),', ' ORDER BY nullif(data->>'publisher','')),
 'version',string_agg(DISTINCT coalesce(nullif(data->>'version',''),'Unknown'),', ' ORDER BY coalesce(nullif(data->>'version',''),'Unknown')),
 'source',string_agg(DISTINCT data->>'source',', ' ORDER BY data->>'source'),
 'collected_at',max(data->>'collected_at'),'device_id',data->>'device_id','device_name',min(data->>'device_name'),
 'observations',jsonb_agg(data ORDER BY data->>'version',data->>'source',data->>'installation_id')) AS data
 FROM application_names GROUP BY data->>'device_id',name_key
) "#;

// Called only after the object reader has checked collection.read. Reuse the
// endpoint projection so ambiguous inventory stays unknown in both views.
pub async fn user_hardware(
    connection: &mut sqlx::PgConnection,
    ids: &[String],
) -> Result<Vec<Value>, sqlx::Error> {
    let sql = format!(
        "{} SELECT data FROM devices",
        scoped_devices("e.object_id=ANY($1)")
    );
    sqlx::query_scalar(&crate::tenants::sql(&sql))
        .bind(ids)
        .fetch_all(connection)
        .await
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Grid {
    kind: Option<String>,
    group_by: Option<String>,
    segment: Option<String>,
    device_id: Option<uuid::Uuid>,
    software_id: Option<String>,
    installation_id: Option<String>,
    filters: Option<String>,
    sort: Option<String>,
    direction: Option<String>,
    page: Option<i64>,
    page_size: Option<i64>,
}
fn grid(q: &Grid) -> ApiResult<(&'static str, Value)> {
    let (mut table, mut columns) = match q.kind.as_deref().unwrap_or("devices") {
        "devices" => ("devices", DEVICE_COLUMNS),
        "software" => ("software", SOFTWARE_COLUMNS),
        "installations" => ("installations", INSTALL_COLUMNS),
        "peripherals" => ("peripherals", PERIPHERAL_COLUMNS),
        "peripheral_evidence" if q.device_id.is_some() => {
            ("peripheral_evidence", PERIPHERAL_COLUMNS)
        }
        "peripheral_evidence" => return Err(invalid("USB event details require a device ID.")),
        "evidence" => ("evidence", EVIDENCE_COLUMNS),
        _ => {
            return Err(invalid(
                "Choose devices, software, installations, evidence or peripherals.",
            ))
        }
    };
    if let Some(group) = q.group_by.as_deref() {
        if group != "application"
            || table != "installations"
            || q.device_id.is_none()
            || q.software_id.is_some()
            || q.installation_id.is_some()
        {
            return Err(invalid(
                "Application grouping requires a device's installed software.",
            ));
        }
        table = "applications";
        columns = APPLICATION_COLUMNS;
    }
    let mut filters = crate::table_query::parse(q.filters.as_deref())?;
    if q.device_id.is_some() || q.software_id.is_some() || q.installation_id.is_some() {
        if ![
            "installations",
            "peripherals",
            "peripheral_evidence",
            "evidence",
            "applications",
        ]
        .contains(&table)
        {
            return Err(invalid("Device/software scope requires installations."));
        }
        if let Some(id) = q.device_id {
            filters
                .as_array_mut()
                .unwrap()
                .push(json!({"column":"device_id","type":"text","op":"eq","value":id.to_string()}));
        }
        if let Some(id) = &q.software_id {
            if ![32, 64].contains(&id.len()) || !id.bytes().all(|b| b.is_ascii_hexdigit()) {
                return Err(invalid("Invalid software ID."));
            }
            filters
                .as_array_mut()
                .unwrap()
                .push(json!({"column":if table=="evidence" {"release_id"}else{"id"},"type":"text","op":"eq","value":id}));
        }
    }
    if let Some(id) = &q.installation_id {
        if table != "evidence"
            || ![32, 64].contains(&id.len())
            || !id.bytes().all(|b| b.is_ascii_hexdigit())
        {
            return Err(invalid("Invalid installation evidence scope."));
        }
        filters
            .as_array_mut()
            .unwrap()
            .push(json!({"column":"installation_id","type":"text","op":"eq","value":id}));
    }
    if let Some(segment) = q.segment.as_deref() {
        if table != "devices" {
            return Err(invalid("Metric segments require device records."));
        }
        let extra = match segment {
            "devices" => None,
            "intune" => Some(("intune_records", "number", "gt", "0")),
            "defender" => Some(("defender_records", "number", "gt", "0")),
            "both" => Some(("coverage", "text", "eq", "Intune and Defender")),
            "noncompliant" => Some(("compliance", "text", "eq", "noncompliant")),
            "high_risk" => Some(("risk", "text", "eq", "high")),
            _ => return Err(invalid("Unknown endpoint metric segment.")),
        };
        if let Some((column, kind, op, value)) = extra {
            filters
                .as_array_mut()
                .unwrap()
                .push(json!({"column":column,"type":kind,"op":op,"value":value}));
        }
    }
    crate::table_query::columns(&filters, q.sort.as_deref(), columns)?;
    Ok((table, filters))
}
fn page_predicate(filters: &Value) -> String {
    if filters.as_array().is_some_and(Vec::is_empty) {
        "$1::jsonb='[]'::jsonb".into()
    } else {
        crate::table_query::predicate("data", "$1")
    }
}
// These maintained tables already enforce active Entra identity. Count the compact
// index separately, then read payloads only for the ordered page.
fn catalog_page_sql(table: &str, predicate: &str, descending: bool) -> String {
    let (relation, identity) = if table == "devices" {
        ("endpoint_device_index", "endpoint_id")
    } else {
        ("endpoint_releases", "release_id")
    };
    let direction = if descending { "DESC" } else { "ASC" };
    format!("WITH filtered AS NOT MATERIALIZED (SELECT * FROM {relation} WHERE {predicate} AND $2::text='name'), page AS MATERIALIZED (SELECT data FROM filtered ORDER BY public.sam_grid_sort(data->>'name') {direction} NULLS LAST,{identity} LIMIT $3 OFFSET $4) SELECT jsonb_build_object('total',(SELECT count(*) FROM filtered),'records',coalesce((SELECT jsonb_agg(data) FROM page),'[]'::jsonb))")
}
pub async fn records(
    State(app): State<App>,
    h: HeaderMap,
    Query(q): Query<Grid>,
) -> ApiResult<Json<Value>> {
    crate::permissions::require(&app, &h, "collection.read").await?;
    let (table, filters) = grid(&q)?;
    let size = q.page_size.unwrap_or(25).clamp(1, 200);
    let page = q.page.unwrap_or(1).clamp(1, 1_000_000);
    let predicate = page_predicate(&filters);
    let order = crate::table_query::order("data", "$2", q.direction.as_deref());
    let scope = q.device_id.map(|id| id.to_string());
    let projection = if scope.is_some() {
        scoped_cte("$5")
    } else {
        cte().to_owned()
    };
    let projection = if table == "applications" {
        projection + APPLICATION_GROUPS
    } else {
        projection
    };
    let sql = format!("{} , filtered AS MATERIALIZED (SELECT data FROM {table} WHERE {predicate}), paged AS (SELECT data FROM filtered ORDER BY {order},data->>'id',data->>'device_id',data->>'inventory_id' LIMIT $3 OFFSET $4) SELECT jsonb_build_object('total',(SELECT count(*) FROM filtered),'records',coalesce((SELECT jsonb_agg(data) FROM paged),'[]'::jsonb))",projection);
    let sort = q
        .sort
        .as_deref()
        .filter(|s| !s.is_empty())
        .unwrap_or("name");
    let sql = if table == "peripheral_evidence" {
        usb_payload_page_sql(&predicate, &order)
    } else if scope.is_none() && sort == "name" && ["devices", "software"].contains(&table) {
        catalog_page_sql(table, &predicate, q.direction.as_deref() == Some("desc"))
    } else {
        sql
    };
    let mut tx = app.pool.begin().await?;
    sqlx::query(&crate::tenants::sql("SET LOCAL statement_timeout='30s'"))
        .execute(&mut *tx)
        .await?;
    let mut result: Value = if let Some(id) = scope {
        sqlx::query_scalar(&crate::tenants::sql(&sql))
            .bind(&filters)
            .bind(sort)
            .bind(size)
            .bind((page - 1) * size)
            .bind(id)
            .fetch_one(&mut *tx)
            .await?
    } else {
        sqlx::query_scalar(&crate::tenants::sql(&sql))
            .bind(&filters)
            .bind(sort)
            .bind(size)
            .bind((page - 1) * size)
            .fetch_one(&mut *tx)
            .await?
    };
    tx.commit().await?;
    result["page"] = json!(page);
    result["page_size"] = json!(size);
    result["scope"] = json!(SCOPE);
    Ok(Json(result))
}
pub async fn detail(
    State(app): State<App>,
    h: HeaderMap,
    Path(id): Path<String>,
) -> ApiResult<Json<Value>> {
    crate::permissions::require(&app, &h, "collection.read").await?;
    uuid::Uuid::parse_str(&id).map_err(|_| invalid("Invalid Entra object ID."))?;
    let sql=format!("{} SELECT jsonb_build_object('device',d.data,'entra',e.data,'inventory',coalesce((SELECT jsonb_agg(jsonb_build_object('source',l.source_id,'data',l.data-'InstalledSoftware'-'SoftwareInventory','software_count',l.software_count)) FROM linked l WHERE l.endpoint_id=$1),'[]'::jsonb)) FROM devices d JOIN entra e ON e.object_id=d.data->>'id' WHERE e.object_id=$1",scoped_cte("$1"));
    let mut tx = app.pool.begin().await?;
    sqlx::query(&crate::tenants::sql("SET LOCAL statement_timeout='30s'"))
        .execute(&mut *tx)
        .await?;
    let mut result: Value = sqlx::query_scalar(&crate::tenants::sql(&sql))
        .bind(&id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(|| ApiError(StatusCode::NOT_FOUND, "Entra device not found.".into()))?;
    tx.commit().await?;
    result["scope"] = json!(SCOPE);
    result["freshness"] = freshness(&app).await?;
    Ok(Json(result))
}
async fn freshness(app: &App) -> ApiResult<Value> {
    let rows:Vec<Value>=sqlx::query_scalar(&crate::tenants::sql("SELECT jsonb_build_object('name',s.id,'source',s.id,'status',coalesce(d.metadata->>'collection_status','Not collected'),'collected_at',d.source_completed_at) FROM (VALUES ('entra_devices'),('intune_devices'),('jamf_devices'),('defender_devices'),('defender_peripherals'),('defender_software_evidence')) s(id) LEFT JOIN source_documents d ON d.id=s.id ORDER BY s.id")).fetch_all(&app.pool).await?;
    Ok(json!(rows))
}
pub async fn dashboard(
    State(app): State<App>,
    h: HeaderMap,
    Query(q): Query<Grid>,
) -> ApiResult<Json<Value>> {
    crate::permissions::require(&app, &h, "insights.read").await?;
    crate::permissions::require(&app, &h, "collection.read").await?;
    if q.kind.as_deref().is_some_and(|v| v != "devices") {
        return Err(invalid("device inventory filters apply to devices."));
    }
    let (_, filters) = grid(&q)?;
    let predicate = crate::table_query::predicate("data", "$1");
    let sql=format!("{} , filtered AS MATERIALIZED (SELECT data FROM devices WHERE {predicate}) SELECT jsonb_build_object('devices',count(*),'intune',count(*) FILTER(WHERE (data->>'intune_records')::bigint>0),'defender',count(*) FILTER(WHERE (data->>'defender_records')::bigint>0),'both',count(*) FILTER(WHERE data->>'coverage'='Intune and Defender'),'noncompliant',count(*) FILTER(WHERE lower(data->>'compliance')='noncompliant'),'high_risk',count(*) FILTER(WHERE lower(data->>'risk')='high')) FROM filtered",cte());
    let mut tx = app.pool.begin().await?;
    sqlx::query(&crate::tenants::sql("SET LOCAL statement_timeout='30s'"))
        .execute(&mut *tx)
        .await?;
    let mut result: Value = sqlx::query_scalar(&crate::tenants::sql(&sql))
        .bind(&filters)
        .fetch_one(&mut *tx)
        .await?;
    tx.commit().await?;
    result["freshness"] = freshness(&app).await?;
    result["scope"] = json!(SCOPE);
    result["available"] = json!(true);
    Ok(Json(result))
}

pub fn assets() -> axum::Router<App> {
    axum::Router::new()
        .route(
            "/service/assets/endpoints.js",
            axum::routing::get(|| async {
                (
                    [(
                        axum::http::header::CONTENT_TYPE,
                        "text/javascript; charset=utf-8",
                    )],
                    include_str!("../web/endpoints.js"),
                )
            }),
        )
        .route(
            "/service/assets/endpoints.css",
            axum::routing::get(|| async {
                (
                    [(axum::http::header::CONTENT_TYPE, "text/css; charset=utf-8")],
                    include_str!("../web/endpoints.css"),
                )
            }),
        )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn usb_payloads_require_device_scope() {
        let mut q = Grid {
            kind: Some("peripheral_evidence".into()),
            ..Default::default()
        };
        assert!(grid(&q).is_err());
        q.device_id = Some(uuid::Uuid::new_v4());
        assert_eq!(grid(&q).unwrap().0, "peripheral_evidence");
    }
    #[tokio::test]
    #[ignore = "requires disposable SAM_INCREMENTAL_TEST_DATABASE_URL"]
    async fn usb_payloads_compact_reporting() -> anyhow::Result<()> {
        crate::schema_bootstrap::test_database(|pool| async move {
            sqlx::query(&crate::tenants::sql("CREATE SCHEMA collection")).execute(&pool).await?;
            crate::schema_bootstrap::run_migrations(&pool).await?;
            let mut tx=pool.begin().await?;
            sqlx::raw_sql(&crate::tenants::sql(include_str!("endpoint_catalog_tests.sql"))).execute(&mut *tx).await?;
            sqlx::query(&crate::tenants::sql("INSERT INTO source_documents(id,label,kind,sha256,metadata) VALUES('defender_peripherals','USB','Fixture','fixture','{}')")).execute(&mut *tx).await?;
            let mut values=Vec::new();
            for (n,instance) in [r"USB\VID_174C&PID_235C\serial",r"USB\VID_174C&PID_235C\serial","IOUSB:/Hub/Storage"].iter().enumerate() {
                let payload=json!({"DeviceId":instance,"MediaName":"SSD Media","VendorIds":["USB\\VID_174C&PID_235C"],"VendorId":"174c","ProductId":"235c","SerialNumber":format!("serial-{n}"),"Extra":{"nested":true}});
                let row=json!({"DeviceId":"defender-one","PeripheralId":instance,"Model":"","MediaName":"SSD Media","SerialNumber":format!("serial-{n}"),"VendorIds":payload["VendorIds"],"VendorId":"174c","ProductId":"235c","ActionType":"PnpDeviceConnected","ObservationCount":10,"FirstSeen":"2026-11-26T00:00:00Z","LastSeen":"2026-11-26T00:01:00Z","AdditionalFields":payload});
                values.push(row);
            }
            let stored=crate::peripherals::store_payloads(&mut tx,"endpoint-index",&json!({"Peripherals":values})).await?;
            for (n,row) in stored["Peripherals"].as_array().unwrap().iter().enumerate() {
                sqlx::query(&crate::tenants::sql("INSERT INTO source_records(source_id,collection,ordinal,tenant_id,object_id,parent_id,data) VALUES('defender_peripherals','Peripherals',$1,'endpoint-index',$2,'',$3)")).bind(62000+n as i64).bind(format!("usb-{n}")).bind(row).execute(&mut *tx).await?;
            }
            let started=std::time::Instant::now();
            let compact:Vec<Value>=sqlx::query_scalar(&crate::tenants::sql(&(scoped_cte("'endpoint-one'")+" SELECT data FROM peripherals ORDER BY data->>'peripheral_id'"))).fetch_all(&mut *tx).await?;
            anyhow::ensure!(compact.len()==2,"Repeated instance IDs were not grouped");
            anyhow::ensure!(compact[0]["peripheral_id"]=="IOUSB:/Hub/Storage" && compact[0]["serial"]=="serial-2");
            anyhow::ensure!(compact[1]["serial"].is_null(),"Conflicting serials were guessed");
            anyhow::ensure!(compact[1]["observation_count"]==20 && compact[1]["model"].is_null());
            anyhow::ensure!(compact[0]["name"]=="SSD Media" && compact[0]["hardware_ids"].as_array().unwrap().len()==1);
            anyhow::ensure!(compact.iter().all(|r|r.get("additional_fields").is_none()));
            let page_sql=usb_payload_page_sql(&page_predicate(&json!([])),&crate::table_query::order("data","$2",Some("asc")));
            for (n,value) in values.iter().enumerate() {
                let result:Value=sqlx::query_scalar(&crate::tenants::sql(&page_sql)).bind(json!([])).bind("serial").bind(1_i64).bind(n as i64).bind("endpoint-one").fetch_one(&mut *tx).await?;
                anyhow::ensure!(result["total"]==3 && result["records"].as_array().unwrap().len()==1,"Payload page bounds failed");
                anyhow::ensure!(result["records"][0]["additional_fields"]==value["AdditionalFields"],"Full payload roundtrip failed");
            }
            let foreign:i64=sqlx::query_scalar(&crate::tenants::sql(&(scoped_cte("'no-key'")+" SELECT count(*) FROM peripheral_evidence"))).fetch_one(&mut *tx).await?;
            anyhow::ensure!(foreign==0,"Payload escaped device scope");
            println!("USB compact + full-detail + isolation fixture queries completed in {:?}",started.elapsed());
            tx.rollback().await?;
            Ok(())
        }).await
    }
    #[tokio::test]
    #[ignore = "requires disposable SAM_INCREMENTAL_TEST_DATABASE_URL"]
    async fn peripheral_identifiers_preserve_reported_values() -> anyhow::Result<()> {
        crate::schema_bootstrap::test_database(|pool| async move {
            sqlx::query(&crate::tenants::sql("CREATE SCHEMA IF NOT EXISTS collection"))
                .execute(&pool).await?;
            crate::schema_bootstrap::run_migrations(&pool).await?;
            let mut tx = pool.begin().await?;
            sqlx::raw_sql(&crate::tenants::sql(include_str!("endpoint_catalog_tests.sql")))
                .execute(&mut *tx).await?;
            sqlx::raw_sql(&crate::tenants::sql(r#"
                INSERT INTO source_documents(id,label,kind,sha256,metadata)
                VALUES('defender_peripherals','USB fixture','Fixture','fixture','{}');
                INSERT INTO source_records(source_id,collection,ordinal,tenant_id,object_id,parent_id,data)
                SELECT 'defender_peripherals','Peripherals',62000+n,'endpoint-index','usb-'||n,'',
                  jsonb_build_object('DeviceId','defender-one','Description','Dock',
                    'PeripheralId',CASE WHEN n<3 THEN 'USB\VID_17E9&PID_6011&MI_0'||(n-1) ELSE NULL END,
                    'FirstSeen','2026-11-26T00:00:00Z','LastSeen','2026-11-26T00:01:00Z')
                FROM generate_series(1,3) n;
            "#)).execute(&mut *tx).await?;
            let query = scoped_cte("'endpoint-one'") + " SELECT data FROM peripherals ORDER BY data->>'peripheral_id' NULLS LAST";
            let rows: Vec<Value> = sqlx::query_scalar(&crate::tenants::sql(&query))
                .fetch_all(&mut *tx).await?;
            anyhow::ensure!(rows.len()==3, "Distinct USB observations were merged or lost");
            anyhow::ensure!(rows[0]["peripheral_id"]==r"USB\VID_17E9&PID_6011&MI_00");
            anyhow::ensure!(rows[1]["peripheral_id"]==r"USB\VID_17E9&PID_6011&MI_01");
            anyhow::ensure!(rows[2]["peripheral_id"].is_null(), "Generated summary ID was reported as hardware identity");
            tx.rollback().await?;
            Ok(())
        }).await
    }
    #[tokio::test]
    #[ignore = "requires disposable SAM_INCREMENTAL_TEST_DATABASE_URL"]
    async fn device_metadata_has_bounded_locks() -> anyhow::Result<()> {
        use anyhow::ensure;
        crate::schema_bootstrap::test_database(|pool| async move {
        let db: String = sqlx::query_scalar(&crate::tenants::sql("SELECT current_database()"))
            .fetch_one(&pool)
            .await?;
        ensure!(
            db.starts_with("sam_mcp_test"),
            "Disposable database required"
        );
        sqlx::query(&crate::tenants::sql("CREATE SCHEMA IF NOT EXISTS collection"))
            .execute(&pool)
            .await?;
        crate::schema_bootstrap::run_migrations(&pool).await?;
        let mut seed = pool.begin().await?;
        sqlx::raw_sql(&crate::tenants::sql(include_str!(
            "endpoint_catalog_tests.sql"
        )))
        .execute(&mut *seed)
        .await?;
        sqlx::raw_sql(&crate::tenants::sql(include_str!(
            "endpoint_software_tests.sql"
        )))
        .execute(&mut *seed)
        .await?;
        seed.commit().await?;
        // Start a fresh transaction so seed locks cannot conceal update fan-out.
        let mut tx = pool.begin().await?;
        let before: Value = sqlx::query_scalar(&crate::tenants::sql("SELECT jsonb_agg(jsonb_build_array(installation_id,xmin::text,ctid::text) ORDER BY installation_id) FROM endpoint_installations WHERE tenant_id='endpoint-index'"))
            .fetch_one(&mut *tx).await?;
        sqlx::query(&crate::tenants::sql("UPDATE source_records SET data=data||'{\"AccountEnabled\":false}' WHERE tenant_id='endpoint-index' AND object_id='endpoint-one'"))
            .execute(&mut *tx).await?;
        let locks: i64 = sqlx::query_scalar(&crate::tenants::sql("SELECT count(*) FROM pg_locks WHERE pid=pg_backend_pid() AND locktype='advisory'"))
        .fetch_one(&mut *tx)
        .await?;
        ensure!(
            locks <= 4,
            "Device metadata acquired {locks} advisory locks for 501 installations"
        );
        let after: Value = sqlx::query_scalar(&crate::tenants::sql("SELECT jsonb_agg(jsonb_build_array(installation_id,xmin::text,ctid::text) ORDER BY installation_id) FROM endpoint_installations WHERE tenant_id='endpoint-index'"))
            .fetch_one(&mut *tx).await?;
        ensure!(
            before == after,
            "Unrelated device metadata rewrote installed software"
        );
        let enabled: bool = sqlx::query_scalar(&crate::tenants::sql("SELECT (data->>'enabled')::bool FROM endpoint_device_index WHERE endpoint_id='endpoint-one'"))
            .fetch_one(&mut *tx).await?;
        ensure!(!enabled, "Device index failed to update");
        println!(
            "501 installations retained unchanged; metadata update used {locks} advisory locks"
        );
        tx.rollback().await?;
        // Reproduce the released trigger on the same fixture; roll back both
        // its function replacement and derived changes after measuring locks.
        let mut old = pool.begin().await?;
        let released = include_str!("../migrations/0060_endpoint_catalog_indexes.sql")
            .split("CREATE FUNCTION public.refresh_endpoint_directory_key(").nth(1).unwrap()
            .split("CREATE FUNCTION public.maintain_endpoint_directory_key(").next().unwrap();
        sqlx::raw_sql(&crate::tenants::sql(&format!("CREATE OR REPLACE FUNCTION public.refresh_endpoint_directory_key({released}")))
            .execute(&mut *old).await?;
        sqlx::query(&crate::tenants::sql("UPDATE source_records SET data=data||'{\"AccountEnabled\":false}' WHERE tenant_id='endpoint-index' AND object_id='endpoint-one'"))
            .execute(&mut *old).await?;
        let old_locks: i64 = sqlx::query_scalar(&crate::tenants::sql("SELECT count(*) FROM pg_locks WHERE pid=pg_backend_pid() AND locktype='advisory'")).fetch_one(&mut *old).await?;
        ensure!(old_locks > 500, "Fixture did not reproduce released lock amplification: {old_locks}");
        println!("Released device refresh used {old_locks} advisory locks on the same fixture");
        old.rollback().await?;
        Ok(())
        }).await
    }

    #[tokio::test]
    #[ignore = "requires disposable SAM_INCREMENTAL_TEST_DATABASE_URL"]
    async fn indexed_catalog() -> anyhow::Result<()> {
        use anyhow::ensure;
        let pool =
            sqlx::PgPool::connect(&std::env::var("SAM_INCREMENTAL_TEST_DATABASE_URL")?).await?;
        let db: String = sqlx::query_scalar(&crate::tenants::sql("SELECT current_database()"))
            .fetch_one(&pool)
            .await?;
        ensure!(
            db.starts_with("sam_mcp_test"),
            "Disposable database required"
        );
        sqlx::query(&crate::tenants::sql(
            "CREATE SCHEMA IF NOT EXISTS collection",
        ))
        .execute(&pool)
        .await?;
        crate::schema_bootstrap::run_migrations(&pool).await?;
        let mut tx = pool.begin().await?;
        sqlx::raw_sql(&crate::tenants::sql(include_str!(
            "endpoint_catalog_tests.sql"
        )))
        .execute(&mut *tx)
        .await?;
        sqlx::raw_sql(&crate::tenants::sql(include_str!(
            "endpoint_software_tests.sql"
        )))
        .execute(&mut *tx)
        .await?;
        let prefix = include_str!("endpoint_devices_legacy_test.sql")
            .split(" SELECT data FROM devices")
            .next()
            .unwrap();
        let legacy = format!(
            "{}, {}",
            prefix,
            include_str!("endpoint_installations_legacy_test.sql").trim_start_matches("WITH ")
        );
        let old: Value = sqlx::query_scalar(&crate::tenants::sql(&format!(
            "SELECT jsonb_agg(data ORDER BY data->>'installation_id') FROM ({legacy}) rows"
        )))
        .fetch_one(&mut *tx)
        .await?;
        let current: Value = sqlx::query_scalar(&crate::tenants::sql(
            "SELECT jsonb_agg(data ORDER BY installation_id) FROM endpoint_installations",
        ))
        .fetch_one(&mut *tx)
        .await?;
        ensure!(
            old == current,
            "Indexed software differs from original accepted associations"
        );
        let releases: Value = sqlx::query_scalar(&crate::tenants::sql(
            "SELECT jsonb_agg(data ORDER BY release_id) FROM endpoint_releases",
        ))
        .fetch_one(&mut *tx)
        .await?;
        let old_releases:Value=sqlx::query_scalar(&crate::tenants::sql(&format!("SELECT jsonb_agg(data ORDER BY data->>'id') FROM (SELECT (jsonb_agg(data ORDER BY (data->>'source_priority')::int,data->>'source',data->>'installation_id')->0)-ARRAY['installation_id','inventory_id','device_id','device_name','identity_basis']||jsonb_build_object('devices',count(DISTINCT data->>'device_id'),'sources',string_agg(DISTINCT data->>'source',', ' ORDER BY data->>'source')) data FROM ({legacy}) rows GROUP BY data->>'id') releases"))).fetch_one(&mut *tx).await?;
        ensure!(
            releases == old_releases,
            "Indexed releases differ from original aggregate"
        );
        sqlx::raw_sql(&crate::tenants::sql("DROP TRIGGER endpoint_software_entity ON source_entity_profiles; DROP TRIGGER endpoint_software_legacy ON source_legacy_software; DROP TRIGGER endpoint_software_link ON endpoint_inventory_links; DROP TRIGGER endpoint_software_collection ON source_collections; DROP TRIGGER endpoint_software_device ON endpoint_device_index; DROP TABLE endpoint_installations; DROP TABLE endpoint_release_refs; DROP TABLE endpoint_releases; DROP INDEX source_entity_installation_key_idx; DROP INDEX source_legacy_installation_key_idx;")).execute(&mut *tx).await?;
        sqlx::raw_sql(&crate::tenants::sql(include_str!("endpoint_software.sql")))
            .execute(&mut *tx)
            .await?;
        // Backfill parity recreates this table above; restore its current page index.
        let page_index = include_str!("dashboard_page_indexes.sql")
            .lines()
            .find(|line| line.contains("ON endpoint_releases"))
            .unwrap();
        sqlx::raw_sql(&crate::tenants::sql(page_index))
            .execute(&mut *tx)
            .await?;
        let rebuilt: Value = sqlx::query_scalar(&crate::tenants::sql(
            "SELECT jsonb_agg(data ORDER BY release_id) FROM endpoint_releases",
        ))
        .fetch_one(&mut *tx)
        .await?;
        ensure!(
            rebuilt == releases,
            "Software backfill changed release counters"
        );
        let plan:Value=sqlx::query_scalar(&crate::tenants::sql("EXPLAIN (ANALYZE,BUFFERS,FORMAT JSON) SELECT data FROM endpoint_releases ORDER BY lower(data->>'name'),release_id LIMIT 25")).fetch_one(&mut *tx).await?;
        ensure!(
            !plan.to_string().contains("source_records")
                && !plan.to_string().contains("source_entity_profiles"),
            "Release page replayed source evidence: {plan}"
        );
        for direction in ["asc", "desc"] {
            let old = crate::table_query::scalar_order("v", Some(direction));
            let suffix="FROM unnest(ARRAY[NULL,'','10','2','false','TRUE',' a ','a','-2.5','bad']) WITH ORDINALITY x(v,n)";
            let before: Value = sqlx::query_scalar(&crate::tenants::sql(&format!(
                "SELECT jsonb_agg(v ORDER BY {old},n) {suffix}"
            )))
            .fetch_one(&mut *tx)
            .await?;
            let after:Value=sqlx::query_scalar(&crate::tenants::sql(&format!("SELECT jsonb_agg(v ORDER BY public.sam_grid_sort(v) {direction} NULLS LAST,n) {suffix}"))).fetch_one(&mut *tx).await?;
            ensure!(
                before == after,
                "Indexed ordering changed typed/null semantics"
            );
        }
        for table in ["devices", "software"] {
            for descending in [false, true] {
                let direction = if descending { "desc" } else { "asc" };
                let predicate = crate::table_query::predicate("data", "$1");
                let order = crate::table_query::order("data", "$2", Some(direction));
                let old=format!("{} , filtered AS MATERIALIZED(SELECT data FROM {table} WHERE {predicate}), page AS (SELECT data FROM filtered ORDER BY {order},data->>'id',data->>'device_id',data->>'inventory_id' LIMIT $3 OFFSET $4) SELECT jsonb_build_object('total',(SELECT count(*) FROM filtered),'records',coalesce((SELECT jsonb_agg(data) FROM page),'[]'))",cte());
                for filters in [
                    json!([]),
                    json!([{"column":"name","type":"text","op":"contains","value":"missing"}]),
                ] {
                    let before: Value = sqlx::query_scalar(&crate::tenants::sql(&old))
                        .bind(&filters)
                        .bind("name")
                        .bind(25i64)
                        .bind(0i64)
                        .fetch_one(&mut *tx)
                        .await?;
                    let after: Value = sqlx::query_scalar(&crate::tenants::sql(&catalog_page_sql(
                        table,
                        &page_predicate(&filters),
                        descending,
                    )))
                    .bind(&filters)
                    .bind("name")
                    .bind(25i64)
                    .bind(0i64)
                    .fetch_one(&mut *tx)
                    .await?;
                    ensure!(
                        before == after,
                        "Indexed default page changed {table} ordering/filtering"
                    );
                }
            }
        }
        // Assert the production page query uses the sort index at realistic size.
        sqlx::raw_sql(&crate::tenants::sql("INSERT INTO endpoint_releases(release_id,devices,data) SELECT 'bench-'||n,1,jsonb_build_object('id','bench-'||n,'name','App '||n,'details',repeat(md5(n::text),32)) FROM generate_series(1,20000)n; ANALYZE endpoint_releases;")).execute(&mut *tx).await?;
        let sql = catalog_page_sql("software", &page_predicate(&json!([])), false);
        let plan: Value = sqlx::query_scalar(&crate::tenants::sql(&format!(
            "EXPLAIN(ANALYZE,BUFFERS,FORMAT JSON) {sql}"
        )))
        .bind(json!([]))
        .bind("name")
        .bind(25i64)
        .bind(0i64)
        .fetch_one(&mut *tx)
        .await?;
        ensure!(
            plan.to_string().contains("endpoint_release_grid_idx"),
            "Default page must seek the sort index: {plan}"
        );
        ensure!(
            !plan.to_string().contains("source_records"),
            "Page scanned raw history"
        );
        eprintln!(
            "20,000 releases, indexed page + exact count execution: {} ms",
            plan[0]["Execution Time"]
        );
        tx.rollback().await?;
        Ok(())
    }
    #[test]
    fn filters_are_typed_and_columns_allowlisted() {
        let mut q = Grid {
            filters: Some(
                r#"[{"column":"encrypted","type":"boolean","op":"eq","value":"false"}]"#.into(),
            ),
            ..Default::default()
        };
        assert!(grid(&q).is_ok());
        q.kind = Some("software".into());
        assert!(grid(&q).is_err());
        q.filters = None;
        q.sort = Some("DROP TABLE assets".into());
        assert!(grid(&q).is_err());
    }
}

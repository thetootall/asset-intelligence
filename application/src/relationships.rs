//! Tenant-scoped, ID-based connections over the latest indexed collector evidence.
use super::{invalid, ApiError, ApiResult, App};
use axum::{
    body::Body,
    extract::{Path, Query, State},
    http::{header, HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use chrono::{DateTime, Utc};
use serde::Deserialize;
use serde_json::{json, Value};
use sqlx::{PgConnection, Row};
use std::collections::{BTreeMap, BTreeSet, HashMap};

fn s<'a>(v: &'a Value, field: &str) -> &'a str {
    v[field].as_str().unwrap_or("").trim()
}
fn lower(v: &Value, field: &str) -> String {
    s(v, field).to_lowercase()
}
fn array<'a>(v: &'a Value, field: &str) -> &'a [Value] {
    v[field].as_array().map(Vec::as_slice).unwrap_or(&[])
}
fn missing(message: &str) -> ApiError {
    ApiError(StatusCode::NOT_FOUND, message.into())
}
fn guid(value: &str) -> ApiResult<String> {
    uuid::Uuid::parse_str(value)
        .map(|id| id.to_string())
        .map_err(|_| invalid("A valid tenant and object ID are required."))
}
fn sort_people(people: &mut [Value]) {
    people.sort_by(|a, b| {
        s(a, "display_name")
            .to_lowercase()
            .cmp(&s(b, "display_name").to_lowercase())
            .then_with(|| s(a, "id").cmp(s(b, "id")))
    });
}
fn person(raw: &Value) -> Value {
    let id = if s(raw, "Id").is_empty() {
        lower(raw, "MemberId")
    } else {
        lower(raw, "Id")
    };
    let name = if s(raw, "DisplayName").is_empty() {
        s(raw, "MemberDisplayName")
    } else {
        s(raw, "DisplayName")
    };
    json!({"id":id,"display_name":name,"upn":s(raw,"UserPrincipalName"),"mail":s(raw,"Mail"),
        "department":s(raw,"Department"),"business_unit":s(raw,"WorkdayBusinessLineCodeName"),
        "business_unit_code":raw["WorkdayBusinessLineCode"],"proxy_addresses":raw["ProxyAddresses"],
        "mail_nickname":raw["MailNickname"],"usage_location":raw["UsageLocation"],"office_location":raw["OfficeLocation"],
        "assigned_licenses":raw["AssignedLicenses"],"manager":raw["Manager"],
        "on_premises_sync_enabled":raw["OnPremisesSyncEnabled"],"on_premises_last_sync_at":raw["OnPremisesLastSyncDateTime"],
        "job_title":s(raw,"JobTitle"),"account_enabled":raw["AccountEnabled"],"user_type":raw["UserType"],
        "direct_assignment":false,"group_ids":[],"group_names":[]})
}
fn is_user(raw: &Value) -> bool {
    let kind = s(raw, "MemberType").to_lowercase();
    (kind.is_empty() || kind == "user" || kind == "#microsoft.graph.user")
        && (!s(raw, "Id").is_empty() || !s(raw, "MemberId").is_empty())
}
fn membership_complete(raw: &Value, observed: usize) -> bool {
    let note = s(raw, "MemberFetchNote");
    !raw.is_null()
        && (note.is_empty() || note == "Governance is not evaluated by this group/member export.")
        && raw["MemberCount"].as_u64() == Some(observed as u64)
}
fn combine_person(existing: &mut Value, new: &Value) {
    for key in [
        "display_name",
        "upn",
        "mail",
        "department",
        "business_unit",
        "job_title",
        "account_enabled",
        "user_type",
    ] {
        if existing[key].is_null() || existing[key].as_str().is_some_and(str::is_empty) {
            existing[key] = new[key].clone();
        }
    }
}
fn unique_people(rows: &[Value]) -> BTreeMap<String, Value> {
    let mut result = BTreeMap::new();
    for row in rows.iter().filter(|v| is_user(v)) {
        let p = person(row);
        let id = s(&p, "id").to_owned();
        result
            .entry(id)
            .and_modify(|v| combine_person(v, &p))
            .or_insert(p);
    }
    result
}

#[cfg(test)]
pub(crate) async fn verify_incremental_activity_readers(
    pool: &sqlx::PgPool,
    tenant: &str,
) -> anyhow::Result<()> {
    let mut tx = pool.begin().await?;
    let user = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";
    let app = "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb";
    let principal = "cccccccc-cccc-4ccc-8ccc-cccccccccccc";
    let metadata = json!({"tenant_id":tenant,"collection_contract_version":2,"collection_status":"Complete","UserActivityAvailable":true,"ThirtyDayWindowStartUtc":"2026-11-01T00:00:00Z","ThirtyDayWindowEndUtc":"2026-11-12T00:00:00Z"});
    sqlx::query(&crate::tenants::sql(
        "UPDATE source_documents SET metadata=$1 WHERE id='access'",
    ))
    .bind(metadata)
    .execute(&mut *tx)
    .await?;
    for (key, date, count) in [
        (user.to_owned(), "2026-11-09", 9),
        (format!("2026-11-10/{user}"), "2026-11-10", 3),
    ] {
        let mut data = json!({"Date":date,"Count":count,"SuccessfulCount":count});
        if key != user {
            data["UserId"] = json!(user);
        }
        sqlx::query(&crate::tenants::sql("INSERT INTO source_records(source_id,collection,ordinal,tenant_id,object_id,parent_id,data) VALUES('access','UserActivity',1,$1,$2,$3,$4)"))
            .bind(tenant).bind(key).bind(app).bind(data).execute(&mut *tx).await?;
    }
    sqlx::query(&crate::tenants::sql("INSERT INTO source_records(source_id,collection,ordinal,tenant_id,object_id,parent_id,data) VALUES('access','Records',1,$1,$2,'',$3)"))
        .bind(tenant).bind(principal).bind(json!({"AppId":app,"ThirtyDayInteractiveSignInCount":12})).execute(&mut *tx).await?;
    // Historical, retired and other-directory facts must not affect this user's window.
    for (other_tenant, key, day, retired) in [
        (tenant, "old", "2020-01-01", false),
        (tenant, "retired", "2026-11-10", true),
        (
            "dddddddd-dddd-4ddd-8ddd-dddddddddddd",
            "other",
            "2026-11-10",
            false,
        ),
    ] {
        sqlx::query(&crate::tenants::sql("INSERT INTO source_records(source_id,collection,ordinal,tenant_id,object_id,parent_id,data,retired_at) VALUES('access','UserActivity',2,$1,$2,$3,$4,CASE WHEN $5 THEN now() END)"))
            .bind(other_tenant).bind(key).bind(app).bind(json!({"UserId":user,"Date":day,"Count":999,"SuccessfulCount":999})).bind(retired).execute(&mut *tx).await?;
    }
    // Exercise the one-time backfill over existing raw rows in this disposable fixture.
    // The outer rollback restores both DDL and data after all reader assertions.
    sqlx::raw_sql(&crate::tenants::sql("DROP TRIGGER source_user_activity_projection ON source_records; DROP TABLE source_user_activity;"))
        .execute(&mut *tx).await?;
    sqlx::raw_sql(&crate::tenants::sql(include_str!(
        "user_activity_projection.sql"
    )))
    .execute(&mut *tx)
    .await?;
    assert_eq!(activity_tenant(&mut tx).await.unwrap(), tenant);
    // Index rows participate in the same source transaction, including corrections and retirement.
    let row_id: i64 = sqlx::query_scalar(&crate::tenants::sql("SELECT row_id FROM source_records WHERE source_id='access' AND collection='UserActivity' AND object_id=$1 AND parent_id=$2"))
        .bind(format!("2026-11-10/{user}")).bind(app).fetch_one(&mut *tx).await?;
    sqlx::query(&crate::tenants::sql("SAVEPOINT activity_projection_probe"))
        .execute(&mut *tx)
        .await?;
    sqlx::query(&crate::tenants::sql(
        "UPDATE source_records SET data=jsonb_set(data,'{Count}','7') WHERE row_id=$1",
    ))
    .bind(row_id)
    .execute(&mut *tx)
    .await?;
    let corrected: i64 = sqlx::query_scalar(&crate::tenants::sql(
        "SELECT sign_in_count FROM source_user_activity WHERE row_id=$1",
    ))
    .bind(row_id)
    .fetch_one(&mut *tx)
    .await?;
    assert_eq!(corrected, 7);
    sqlx::query(&crate::tenants::sql(
        "UPDATE source_records SET retired_at=now() WHERE row_id=$1",
    ))
    .bind(row_id)
    .execute(&mut *tx)
    .await?;
    let visible: bool = sqlx::query_scalar(&crate::tenants::sql(
        "SELECT EXISTS(SELECT 1 FROM source_user_activity WHERE row_id=$1 AND retired_at IS NULL)",
    ))
    .bind(row_id)
    .fetch_one(&mut *tx)
    .await?;
    assert!(!visible);
    sqlx::query(&crate::tenants::sql(
        "ROLLBACK TO SAVEPOINT activity_projection_probe",
    ))
    .execute(&mut *tx)
    .await?;
    let restored: i64 = sqlx::query_scalar(&crate::tenants::sql(
        "SELECT sign_in_count FROM source_user_activity WHERE row_id=$1 AND retired_at IS NULL",
    ))
    .bind(row_id)
    .fetch_one(&mut *tx)
    .await?;
    assert_eq!(restored, 3);
    // The new read index is an exact projection, not a second source of truth.
    let same: bool = sqlx::query_scalar(&crate::tenants::sql("SELECT NOT EXISTS((SELECT row_id,tenant_id,parent_id,coalesce(nullif(data->>'UserId',''),object_id),data->>'Date',data->>'DisplayName',data->>'UserPrincipalName',(data->>'Count')::bigint,(data->>'SuccessfulCount')::bigint,(data->>'LastAccessedDateTime')::timestamptz,retired_at FROM source_records WHERE source_id='access' AND collection='UserActivity' EXCEPT SELECT * FROM source_user_activity) UNION ALL (SELECT * FROM source_user_activity EXCEPT SELECT row_id,tenant_id,parent_id,coalesce(nullif(data->>'UserId',''),object_id),data->>'Date',data->>'DisplayName',data->>'UserPrincipalName',(data->>'Count')::bigint,(data->>'SuccessfulCount')::bigint,(data->>'LastAccessedDateTime')::timestamptz,retired_at FROM source_records WHERE source_id='access' AND collection='UserActivity'))"))
        .fetch_one(&mut *tx).await?;
    assert!(same);
    let mut evidence = Evidence::new(&mut tx, tenant.to_owned()).await.unwrap();
    for filter in [None, Some(user)] {
        let activity = evidence
            .activity(Some(app), Some(principal), filter)
            .await
            .unwrap();
        assert_eq!(activity["people"].as_array().unwrap().len(), 1);
        assert_eq!(activity["people"][0]["id"], user);
        assert_eq!(activity["people"][0]["sign_in_count"], 12);
        assert_eq!(activity["people"][0]["recorded_days"], 2);
    }
    let current = crate::technical::Current::load(&mut tx).await?;
    let projection = current.project(
        &json!({"tenant":tenant}),
        &json!({"mapping_status":"Accepted","service_principal_ids":[principal]}),
    );
    assert_eq!(projection["active_users_30d"], 1);
    assert_eq!(projection["sign_ins_30d"], 12);
    tx.rollback().await?;
    Ok(())
}

struct Evidence<'a> {
    connection: &'a mut PgConnection,
    tenant: String,
    documents: BTreeMap<String, Value>,
    directory: HashMap<String, Value>,
}
impl<'a> Evidence<'a> {
    async fn new(connection: &'a mut PgConnection, tenant: String) -> ApiResult<Self> {
        let rows = sqlx::query(&crate::tenants::sql("SELECT id,label,kind,source_completed_at,imported_at,metadata FROM source_documents WHERE lower(COALESCE(metadata->>'TenantCode',metadata->>'tenant_id',''))=$1"))
            .bind(&tenant).fetch_all(&mut *connection).await?;
        let documents = rows.into_iter().map(|row|{let id:String=row.get("id");(id.clone(),json!({"id":id,"label":row.get::<String,_>("label"),"kind":row.get::<String,_>("kind"),"source_completed_at":row.get::<Option<String>,_>("source_completed_at"),"imported_at":row.get::<DateTime<Utc>,_>("imported_at"),"metadata":row.get::<Value,_>("metadata")}))}).collect();
        let directory = HashMap::new();
        Ok(Self {
            connection,
            tenant,
            documents,
            directory,
        })
    }
    async fn load_people(&mut self, ids: &[String]) -> ApiResult<()> {
        let ids: Vec<&String> = ids
            .iter()
            .filter(|id| !self.directory.contains_key(*id))
            .collect();
        if ids.is_empty() {
            return Ok(());
        }
        let rows: Vec<Value> = sqlx::query_scalar(&crate::tenants::sql("SELECT data FROM source_entity_current WHERE source_id='users' AND collection='Users' AND tenant_id=$1 AND object_id=ANY($2)"))
            .bind(&self.tenant).bind(ids).fetch_all(&mut *self.connection).await?;
        for row in rows {
            let p = person(&row);
            self.directory.insert(s(&p, "id").to_owned(), p);
        }
        Ok(())
    }
    async fn find_people(&mut self, value: &str, mode: &str) -> ApiResult<Vec<Value>> {
        // Separate fixed predicates let PostgreSQL choose the matching lookup index.
        let predicate = match mode {
            "email" => "(upn_key=$2 OR mail_key=$2)",
            "unit" => "(lower(data->>'WorkdayBusinessLineCode')=$2 OR lower(data->>'WorkdayBusinessLineCodeName')=$2)",
            _ => "(name_key=$2 OR upn_key=$2 OR mail_key=$2)",
        };
        let sql=format!("SELECT data FROM source_entity_current WHERE source_id='users' AND collection='Users' AND tenant_id=$1 AND {predicate} ORDER BY name_key,object_id LIMIT 101");
        let rows: Vec<Value> = sqlx::query_scalar(&crate::tenants::sql(&sql))
            .bind(&self.tenant)
            .bind(value.to_lowercase())
            .fetch_all(&mut *self.connection)
            .await?;
        let people: Vec<Value> = rows.iter().map(person).collect();
        for p in &people {
            self.directory.insert(s(p, "id").to_owned(), p.clone());
        }
        Ok(people)
    }
    fn sources(&self) -> Vec<Value> {
        self.documents.values().map(|v|json!({"id":v["id"],"label":v["label"],"source_completed_at":v["source_completed_at"],"imported_at":v["imported_at"]})).collect()
    }
    fn completed(&self, source: &str) -> Value {
        self.documents
            .get(source)
            .map(|v| v["source_completed_at"].clone())
            .unwrap_or(Value::Null)
    }
    fn metadata(&self, source: &str) -> Value {
        self.documents
            .get(source)
            .map(|v| v["metadata"].clone())
            .unwrap_or(Value::Null)
    }
    fn has(&self, source: &str) -> bool {
        self.documents.contains_key(source)
    }
    fn enrich(&self, p: &mut Value) {
        if let Some(d) = self.directory.get(s(p, "id")) {
            combine_person(p, d);
        }
    }
    async fn one(&mut self, source: &str, collection: &str, id: &str) -> ApiResult<Option<Value>> {
        Ok(sqlx::query(&crate::tenants::sql("SELECT data FROM source_entity_current WHERE source_id=$1 AND collection=$2 AND tenant_id=$3 AND object_id=$4 ORDER BY ordinal LIMIT 1"))
            .bind(source).bind(collection).bind(&self.tenant).bind(id).fetch_optional(&mut *self.connection).await?.map(|r|r.get("data")))
    }

    async fn children(
        &mut self,
        source: &str,
        collection: &str,
        parents: &[String],
    ) -> ApiResult<Vec<Value>> {
        if parents.is_empty() {
            return Ok(vec![]);
        }
        Ok(sqlx::query(&crate::tenants::sql("SELECT data,parent_id FROM source_entity_current WHERE source_id=$1 AND collection=$2 AND tenant_id=$3 AND parent_id=ANY($4) ORDER BY ordinal"))
            .bind(source).bind(collection).bind(&self.tenant).bind(parents).fetch_all(&mut *self.connection).await?.into_iter().map(|r|{let mut v:Value=r.get("data");v["_parent_id"]=json!(r.get::<String,_>("parent_id"));v}).collect())
    }
    async fn groups(&mut self, ids: &[String], include_people: bool) -> ApiResult<Vec<Value>> {
        if ids.is_empty() {
            return Ok(vec![]);
        }
        let rows=sqlx::query(&crate::tenants::sql("SELECT object_id,data - 'Members' AS data FROM source_entity_current WHERE source_id='groups' AND collection='Resources' AND tenant_id=$1 AND object_id=ANY($2)"))
            .bind(&self.tenant).bind(ids).fetch_all(&mut *self.connection).await?;
        let raw: HashMap<String, Value> = rows
            .into_iter()
            .map(|r| (r.get("object_id"), r.get("data")))
            .collect();
        let members = if include_people {
            self.children("groups", "Members", ids).await?
        } else {
            vec![]
        };
        let mut bygroup: HashMap<String, Vec<Value>> = HashMap::new();
        for mut row in members {
            let parent = s(&row, "_parent_id").to_owned();
            row.as_object_mut().unwrap().remove("_parent_id");
            bygroup.entry(parent).or_default().push(row);
        }
        let mut result = vec![];
        for id in ids {
            let fallback;
            let (r, source) = if let Some(r) = raw.get(id) {
                (r, "groups")
            } else {
                fallback = self
                    .one("governance", "Resources", id)
                    .await?
                    .unwrap_or(Value::Null);
                (&fallback, "governance")
            };
            let mut members = bygroup.remove(id).unwrap_or_default();
            if include_people && source == "governance" && !r.is_null() {
                members = self
                    .children("governance", "Members", std::slice::from_ref(id))
                    .await?;
            }
            let summary = self.member_counts(source, std::slice::from_ref(id)).await?;
            let observed = summary.0;
            let observed_users = summary.1;
            let mut users: Vec<_> = unique_people(&members).into_values().collect();
            self.load_people(
                &users
                    .iter()
                    .map(|p| s(p, "id").to_owned())
                    .collect::<Vec<_>>(),
            )
            .await?;
            for p in &mut users {
                self.enrich(p)
            }
            sort_people(&mut users);
            let note = s(r, "MemberFetchNote");
            let complete = membership_complete(r, observed as usize);
            result.push(json!({"id":id,"name":if s(r,"DisplayName").is_empty(){id.as_str()}else{s(r,"DisplayName")},"member_count":r["MemberCount"],"user_count":if complete{json!(observed_users)}else{Value::Null},"observed_user_count":observed_users,"users":users,"source_id":if r.is_null(){Value::Null}else{json!(source)},"source_completed_at":self.completed(source),"complete":complete,"collection_note":note}));
        }
        result.sort_by(|a, b| {
            s(a, "name")
                .to_lowercase()
                .cmp(&s(b, "name").to_lowercase())
        });
        Ok(result)
    }
    async fn member_counts(&mut self, source: &str, ids: &[String]) -> ApiResult<(i64, i64)> {
        let row=sqlx::query(&crate::tenants::sql("SELECT count(*) observed,count(DISTINCT lower(coalesce(nullif(data->>'Id',''),data->>'MemberId'))) FILTER(WHERE lower(coalesce(data->>'MemberType','')) IN ('','user','#microsoft.graph.user') AND coalesce(nullif(data->>'Id',''),nullif(data->>'MemberId','')) IS NOT NULL) people FROM source_entity_current WHERE source_id=$1 AND collection='Members' AND tenant_id=$2 AND parent_id=ANY($3)"))
            .bind(source).bind(&self.tenant).bind(ids).fetch_one(&mut *self.connection).await?;
        Ok((row.get("observed"), row.get("people")))
    }
    async fn package(&mut self, raw: &Value, include_people: bool) -> ApiResult<Value> {
        let id = lower(raw, "Id");
        let mut groupids = BTreeSet::new();
        let mut appids = BTreeSet::new();
        for role in array(raw, "ResourceRoles") {
            let rid = lower(role, "ResourceOriginId");
            if rid.is_empty() {
                continue;
            }
            match s(role, "ResourceOriginSystem") {
                "AadGroup" => {
                    groupids.insert(rid);
                }
                "AadApplication" => {
                    appids.insert(rid);
                }
                _ => {}
            }
        }
        let groups = self
            .groups(
                &groupids.iter().cloned().collect::<Vec<_>>(),
                include_people,
            )
            .await?;
        let mut users = BTreeMap::new();
        let mut complete = true;
        for g in &groups {
            complete &= g["complete"] == true;
            for p in array(g, "users") {
                users
                    .entry(s(p, "id").to_owned())
                    .or_insert_with(|| p.clone());
            }
        }
        let mut applications = vec![];
        for appid in &appids {
            let resource = self.one("governance", "Resources", appid).await?;
            let members = if include_people {
                self.children("governance", "Members", std::slice::from_ref(appid))
                    .await?
            } else {
                vec![]
            };
            let summary = self
                .member_counts("governance", std::slice::from_ref(appid))
                .await?;
            let resource_complete = resource.as_ref().is_some_and(|r| {
                s(r, "MemberFetchNote").is_empty()
                    && r["MemberCount"].as_u64() == Some(summary.0 as u64)
            });
            complete &= resource_complete;
            let mut appusers = unique_people(&members);
            self.load_people(&appusers.keys().cloned().collect::<Vec<_>>())
                .await?;
            for p in appusers.values_mut() {
                self.enrich(p)
            }
            for (id, p) in &appusers {
                users.entry(id.clone()).or_insert_with(|| p.clone());
            }
            applications.push(json!({"id":format!("entra:{}:{}",self.tenant,appid),"service_principal_id":appid,"tenant_id":self.tenant,"name":resource.as_ref().map(|r|s(r,"DisplayName")).unwrap_or(appid),"user_count":if resource_complete{json!(summary.1)}else{Value::Null},"observed_user_count":summary.1}));
        }
        let observed_users:i64=sqlx::query_scalar(&crate::tenants::sql("SELECT count(DISTINCT lower(coalesce(nullif(m.data->>'Id',''),m.data->>'MemberId'))) FROM source_entity_current m WHERE m.collection='Members' AND m.tenant_id=$1 AND lower(coalesce(m.data->>'MemberType','')) IN ('','user','#microsoft.graph.user') AND coalesce(nullif(m.data->>'Id',''),nullif(m.data->>'MemberId','')) IS NOT NULL AND ((m.parent_id=ANY($2) AND m.source_id=CASE WHEN EXISTS(SELECT 1 FROM source_entity_current g WHERE g.source_id='groups' AND g.collection='Resources' AND g.tenant_id=m.tenant_id AND g.object_id=m.parent_id) THEN 'groups' ELSE 'governance' END) OR (m.parent_id=ANY($3) AND m.source_id='governance'))"))
            .bind(&self.tenant).bind(groupids.iter().cloned().collect::<Vec<_>>()).bind(appids.iter().cloned().collect::<Vec<_>>()).fetch_one(&mut *self.connection).await?;
        let mut users: Vec<_> = users.into_values().collect();
        sort_people(&mut users);
        let mut groups = groups;
        for g in &mut groups {
            g.as_object_mut().unwrap().remove("users");
        }
        Ok(
            json!({"type":"package","id":id,"tenant_id":self.tenant,"name":raw["DisplayName"],"catalog_id":raw["CatalogId"],"catalog_name":raw["CatalogDisplayName"],"user_count":if complete{json!(observed_users)}else{Value::Null},"member_count":if complete{json!(observed_users)}else{Value::Null},"observed_user_count":observed_users,"count_basis":"Distinct users in package resources","assignment_count":raw["AssignmentCount"],"complete":complete,"users":users,"groups":groups,"applications":applications,"source_completed_at":self.completed("packages"),"warnings":["Package resources are linked by object ID. Resource users and delivered package assignments are separate measures; assignment_count is unknown for a legacy seed."]}),
        )
    }
    async fn relevant_packages(&mut self, ids: &BTreeSet<String>) -> ApiResult<Vec<Value>> {
        let mut result = vec![];
        let rows:Vec<Value>=sqlx::query_scalar(&crate::tenants::sql("SELECT data FROM source_entity_current WHERE source_id='packages' AND collection='Packages' AND tenant_id=$1 AND public.package_resource_ids(data) && $2::text[] ORDER BY ordinal"))
            .bind(&self.tenant).bind(ids.iter().cloned().collect::<Vec<_>>()).fetch_all(&mut *self.connection).await?;
        for raw in rows {
            result.push(self.package(&raw, false).await?);
        }

        result.sort_by(|a, b| {
            s(a, "name")
                .to_lowercase()
                .cmp(&s(b, "name").to_lowercase())
        });
        Ok(result)
    }
    async fn assigned_apps(
        &mut self,
        groupids: &[String],
        userid: Option<&str>,
    ) -> ApiResult<Vec<Value>> {
        let rows=sqlx::query(&crate::tenants::sql("SELECT DISTINCT lower(data->>'ServicePrincipalId') AS id FROM source_entity_current WHERE source_id='assignments' AND collection='Records' AND tenant_id=$1 AND (lower(data->>'GroupObjectId')=ANY($2) OR (lower(data->>'PrincipalId')=$3 AND lower(data->>'PrincipalType')='user'))"))
            .bind(&self.tenant).bind(groupids).bind(userid.unwrap_or("")).fetch_all(&mut *self.connection).await?;
        let ids: Vec<String> = rows
            .into_iter()
            .filter_map(|r| r.get::<Option<String>, _>("id"))
            .collect();
        if ids.is_empty() {
            return Ok(vec![]);
        }
        let rows=sqlx::query(&crate::tenants::sql("SELECT object_id,data->>'DisplayName' AS name,data->>'AppId' AS app_id FROM source_entity_current WHERE source_id='enterprise' AND collection='Resources' AND tenant_id=$1 AND object_id=ANY($2)"))
            .bind(&self.tenant).bind(&ids).fetch_all(&mut *self.connection).await?;
        let names: HashMap<String, (String, Option<String>)> = rows
            .into_iter()
            .map(|r| {
                (
                    r.get("object_id"),
                    (
                        r.get::<Option<String>, _>("name").unwrap_or_default(),
                        r.get("app_id"),
                    ),
                )
            })
            .collect();
        let mut apps:Vec<_>=ids.into_iter().map(|id|{let(name,app_id)=names.get(&id).cloned().unwrap_or((id.clone(),None));json!({"id":format!("entra:{}:{}",self.tenant,id),"service_principal_id":id,"tenant_id":self.tenant,"name":name,"app_id":app_id})}).collect();
        apps.sort_by(|a, b| s(a, "name").cmp(s(b, "name")));
        Ok(apps)
    }
    async fn activity(
        &mut self,
        appid: Option<&str>,
        principal: Option<&str>,
        userid: Option<&str>,
    ) -> ApiResult<Value> {
        let metadata = self.metadata("access").clone();
        let accepted = metadata["collection_status"] == "Complete"
            && (metadata["collection_contract_version"] == 2
                || metadata["collection_contract_version"] == "2");
        let rank = metadata["UserActivityAvailable"] == true;
        let sql = if rank {
            "SELECT jsonb_build_object('id',user_id,'display_name',max(display_name),'upn',max(upn),'sign_in_count',sum(sign_in_count),'successful_sign_in_count',sum(successful_sign_in_count),'recorded_days',count(DISTINCT activity_date),'application_count',count(DISTINCT app_id),'last_sign_in_at',max(last_sign_in_at),'activity_basis','Observed interactive sign-in events in the accepted UTC window') data,count(*) OVER() total FROM source_user_activity WHERE tenant_id=$1 AND retired_at IS NULL AND ($2='' OR app_id=$2) AND ($3='' OR user_id=$3) AND activity_date>=left($4,10) AND activity_date<=left($5,10) AND $6 GROUP BY user_id ORDER BY sum(successful_sign_in_count) DESC,user_id LIMIT 101"
        } else {
            "SELECT jsonb_build_object('id',user_id,'display_name',max(display_name),'upn',max(upn),'sign_in_count',NULL,'successful_sign_in_count',NULL,'recorded_days',count(DISTINCT(app_id,activity_date)),'application_count',count(DISTINCT app_id),'last_sign_in_at',max(last_sign_in_at),'activity_basis','Latest recorded user per application/day') data,count(*) OVER() total FROM source_activity_observers WHERE tenant_id=$1 AND ($2='' OR app_id=$2) AND ($3='' OR user_id=$3) AND user_id<>'' AND $4::text IS NOT NULL AND $5::text IS NOT NULL AND $6 GROUP BY user_id ORDER BY max(last_sign_in_at) DESC NULLS LAST,user_id LIMIT 101"
        };
        let rows = sqlx::query(&crate::tenants::sql(sql))
            .bind(&self.tenant)
            .bind(appid.unwrap_or("").to_lowercase())
            .bind(userid.unwrap_or(""))
            .bind(s(&metadata, "ThirtyDayWindowStartUtc"))
            .bind(s(&metadata, "ThirtyDayWindowEndUtc"))
            .bind(accepted)
            .fetch_all(&mut *self.connection)
            .await?;
        let total = rows.first().map(|r| r.get::<i64, _>("total")).unwrap_or(0);
        let more = rows.len() > 100;
        let people: Vec<Value> = rows.into_iter().take(100).map(|r| r.get("data")).collect();
        let mut activity = json!({"basis":if rank{"Most active people by successful interactive sign-ins"}else{"Most recently recorded people"},"ranking_available":rank,
          "frequency_ranking_reason":if rank{"Counts come from accepted user/day event partitions. Failed attempts are included in total sign-ins and separated from successful sign-ins."}else{"Legacy application/day records identify only the last observed user. Recorded observations are not complete per-user sign-in totals."},
          "people":people,"people_total":total,"people_has_more":more,"daily":[],"window_end":metadata["ThirtyDayWindowEndUtc"]});
        let mut url = reqwest::Url::parse("https://fixture/objects").expect("constant URL");
        url.query_pairs_mut()
            .append_pair("type", "activity")
            .append_pair("tenant", &self.tenant);
        if let Some(id) = appid {
            url.query_pairs_mut().append_pair("app_id", id);
        }
        if let Some(id) = userid {
            url.query_pairs_mut().append_pair("user_id", id);
        }
        activity["people_url"] = json!(format!("{}?{}", url.path(), url.query().unwrap_or("")));
        if !rank && accepted {
            let mut daily:Vec<Value>=sqlx::query_scalar(&crate::tenants::sql("WITH page AS MATERIALIZED(SELECT * FROM source_activity_observers WHERE tenant_id=$1 AND ($2='' OR app_id=$2) AND ($3='' OR user_id=$3) ORDER BY activity_date DESC,row_id DESC LIMIT 101) SELECT jsonb_build_object('date',p.activity_date,'app_id',p.app_id,'last_user_id',p.user_id,'last_sign_in_at',p.last_sign_in_at,'sign_in_count',CASE WHEN $3='' THEN e.data->'Count' END) FROM page p JOIN source_entity_current e ON e.row_id=p.row_id ORDER BY p.activity_date DESC,p.row_id DESC"))
            .bind(&self.tenant).bind(appid.unwrap_or("").to_lowercase()).bind(userid.unwrap_or("")).fetch_all(&mut *self.connection).await?;
            activity["daily_has_more"] = json!(daily.len() > 100);
            daily.truncate(100);
            activity["daily"] = json!(daily);
        }
        self.load_people(
            &array(&activity, "people")
                .iter()
                .map(|p| s(p, "id").to_owned())
                .collect::<Vec<_>>(),
        )
        .await?;
        for p in activity["people"].as_array_mut().unwrap() {
            self.enrich(p)
        }
        let metadata = self.metadata("access").clone();
        let record = if let Some(principal) = principal {
            self.one("access", "Records", principal).await?
        } else {
            None
        };
        activity["source_completed_at"] = self.completed("access");
        activity["window_start"] = metadata["ThirtyDayWindowStartUtc"].clone();
        activity["collection_status"] = metadata["ThirtyDaySignInCountStatus"].clone();
        activity["sign_in_count"] = if userid.is_some() {
            activity["people"]
                .as_array()
                .and_then(|p| p.first())
                .map(|p| p["sign_in_count"].clone())
                .unwrap_or(Value::Null)
        } else if metadata["ThirtyDaySignInCountStatus"] == "Complete" {
            record
                .as_ref()
                .map(|r| r["ThirtyDayInteractiveSignInCount"].clone())
                .unwrap_or_else(|| {
                    if appid.is_none() {
                        metadata["ThirtyDayInteractiveSignInEventCount"].clone()
                    } else {
                        Value::Null
                    }
                })
        } else {
            Value::Null
        };
        activity["last_accessed_at"] = record
            .as_ref()
            .map(|r| r["ThirtyDayLastAccessedDateTime"].clone())
            .unwrap_or(Value::Null);
        activity["window_note"]=json!("Daily rows may include the collector's longer cache retention period; the 30-day total uses the source's separate 30-day metric.");
        if activity["ranking_available"] == true {
            activity["window_note"]=json!("Per-user rankings cover applications mapped to the accepted enterprise inventory within the displayed UTC window. Raw SignInEvents also retain unmapped application IDs.");
        }
        Ok(activity)
    }
}

/// A daily application total cannot be attributed to that day's one recorded last user.
#[cfg(test)]
fn activity_projection(rows: &[Value], userid: Option<&str>) -> Value {
    let mut people: BTreeMap<String, (Value, BTreeSet<String>, BTreeSet<String>)> = BTreeMap::new();
    let mut daily = vec![];
    for row in rows {
        let id = lower(row, "LastAccessedUserId");
        if userid.is_some_and(|wanted| wanted != id) {
            continue;
        }
        let day = s(row, "Date");
        let appid = s(row, "AppId");
        let last = s(row, "LastAccessedDateTime");
        daily.push(json!({"date":day,"app_id":appid,"sign_in_count":if userid.is_none(){row["Count"].clone()}else{Value::Null},"last_user_id":id,"last_sign_in_at":last}));
        if id.is_empty() {
            continue;
        }
        let entry=people.entry(id.clone()).or_insert_with(||(json!({"id":id,"display_name":s(row,"LastAccessedByDisplayName"),"upn":s(row,"LastAccessedByUserPrincipalName"),"last_sign_in_at":last,"sign_in_count":null,"activity_basis":"Latest recorded user per application/day"}),BTreeSet::new(),BTreeSet::new()));
        entry.1.insert(format!("{appid}:{day}"));
        entry.2.insert(appid.to_owned());
        if parsed_time(last) > parsed_time(s(&entry.0, "last_sign_in_at")) {
            entry.0["last_sign_in_at"] = json!(last);
        }
    }
    let mut people: Vec<_> = people
        .into_values()
        .map(|(mut p, days, apps)| {
            p["recorded_days"] = json!(days.len());
            p["application_count"] = json!(apps.len());
            p
        })
        .collect();
    people.sort_by(|a, b| {
        parsed_time(s(b, "last_sign_in_at"))
            .cmp(&parsed_time(s(a, "last_sign_in_at")))
            .then_with(|| s(a, "id").cmp(s(b, "id")))
    });
    daily.sort_by(|a, b| s(a, "date").cmp(s(b, "date")));
    json!({"basis":"Most recently recorded people","ranking_available":false,"frequency_ranking_reason":"The collector stores application/day sign-in totals and one last user per day, not every user's sign-in events. Recorded days show appearances as the latest user, not total sign-ins.","people":people,"daily":daily})
}
#[cfg(test)]
fn parsed_time(time: &str) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(time)
        .ok()
        .map(|v| v.with_timezone(&Utc))
}

async fn application(
    e: &mut Evidence<'_>,
    source: &Value,
    id: &str,
    spid: &str,
) -> ApiResult<Value> {
    let raw = e
        .one("enterprise", "Resources", spid)
        .await?
        .unwrap_or(Value::Null);
    let appid = if s(&raw, "AppId").is_empty() {
        s(source, "app_id")
    } else {
        s(&raw, "AppId")
    };
    let name = if s(&raw, "DisplayName").is_empty() {
        s(source, "display_name")
    } else {
        s(&raw, "DisplayName")
    };
    let assignment_count:i64=sqlx::query_scalar(&crate::tenants::sql("SELECT count(*) FROM source_entity_current WHERE source_id='assignments' AND collection='Records' AND tenant_id=$1 AND parent_id=$2")).bind(&e.tenant).bind(spid).fetch_one(&mut *e.connection).await?;
    let rows=sqlx::query(&crate::tenants::sql("SELECT DISTINCT lower(coalesce(nullif(data->>'GroupObjectId',''),data->>'PrincipalId')) id,coalesce(data->>'GroupDisplayName','') name FROM source_entity_current WHERE source_id='assignments' AND collection='Records' AND tenant_id=$1 AND parent_id=$2 AND (lower(data->>'PrincipalType')='group' OR coalesce(data->>'GroupObjectId','')<>'')")).bind(&e.tenant).bind(spid).fetch_all(&mut *e.connection).await?;
    let groupids: BTreeSet<String> = rows
        .iter()
        .filter_map(|r| r.get::<Option<String>, _>("id"))
        .filter(|id| !id.is_empty())
        .collect();
    let groupnames: HashMap<String, String> = rows
        .iter()
        .filter_map(|r| {
            r.get::<Option<String>, _>("id")
                .map(|id| (id, r.get("name")))
        })
        .collect();
    let mut groups = e
        .groups(&groupids.iter().cloned().collect::<Vec<_>>(), false)
        .await?;
    let people_page = crate::relationship_people::page(
        e.connection,
        &crate::relationship_people::PeopleQuery {
            kind: "application".into(),
            id: spid.into(),
            tenant: e.tenant.clone(),
            ..Default::default()
        },
    )
    .await?;
    let mut complete = e.has("assignments");
    let mut warnings = vec![];
    if !complete {
        warnings.push(
            "The assignments source has not been indexed for this tenant. User counts are unknown."
                .to_owned(),
        );
    }
    let assignment_meta = e.metadata("assignments");
    let failures = assignment_meta["FailedApplicationQueryCount"]
        .as_i64()
        .unwrap_or(0);
    let failure_samples:Vec<Value>=sqlx::query_scalar(&crate::tenants::sql("SELECT data FROM source_entity_current WHERE source_id='assignments' AND collection='FailedApplicationQuerySamples' AND tenant_id=$1 AND lower(data->>'ServicePrincipalId')=$2 LIMIT 1"))
        .bind(&e.tenant).bind(spid).fetch_all(&mut *e.connection).await?;
    let failed_this_app = array(&assignment_meta, "FailedApplicationQuerySamples")
        .iter()
        .chain(failure_samples.iter())
        .any(|v| lower(v, "ServicePrincipalId") == spid);
    if failures > 0 {
        warnings.push(format!("The assignments collection reports {failures} failed application queries. Counts reflect collected assignment evidence."));
    }
    if failed_this_app {
        complete = false;
        warnings.push(
            "This application's assignment query failed; its complete user counts are unknown."
                .into(),
        );
    }
    // Only a sample of failed application IDs is retained by this collector.
    // An empty row set cannot distinguish a successful zero from an unsampled failure.
    let assignments_complete =
        e.has("assignments") && !failed_this_app && !(failures > 0 && assignment_count == 0);
    complete &= assignments_complete;
    if failures > 0 && assignment_count == 0 && !failed_this_app {
        warnings.push("This application has no collected assignments and the collector retained only a sample of failed queries. A complete zero-user result cannot be verified.".into());
    }
    for group in &mut groups {
        if s(group, "name") == s(group, "id") {
            if let Some(name) = groupnames.get(s(group, "id")) {
                if !name.is_empty() {
                    group["name"] = json!(name);
                }
            }
        }
        complete &= group["complete"] == true;
    }
    if groups.iter().any(|g| g["complete"] != true) {
        warnings.push("Some assigned groups have missing or incomplete membership evidence. Observed users are shown; complete effective-user counts are unknown.".into());
    }
    let mut resourceids = groupids.clone();
    resourceids.insert(spid.to_owned());
    let mut packages = e.relevant_packages(&resourceids).await?;
    for p in &mut packages {
        p.as_object_mut().unwrap().remove("users");
    }
    let provisioning = e
        .one("provisioning", "Resources", spid)
        .await?
        .unwrap_or(Value::Null);
    let jobs=array(&provisioning["Provisioning"],"Jobs").iter().map(|j|json!({"id":j["JobId"],"name":j["TemplateId"],"status":j["Status"],"schedule_state":j["ScheduleState"],"scope_user_count":if complete{people_page["stats"]["assigned"].clone()}else{Value::Null},"source_completed_at":e.completed("provisioning")})).collect::<Vec<_>>();
    let activity = e.activity(Some(appid), Some(spid), None).await?;
    let users = people_page["people"].clone();
    for g in &mut groups {
        g.as_object_mut().unwrap().remove("users");
    }
    let mut requests = vec![];
    for key in array(
        &source["source_provenance"]["svr_candidates"],
        "request_keys",
    )
    .iter()
    .filter_map(Value::as_str)
    {
        let row=sqlx::query(&crate::tenants::sql("SELECT data FROM source_entity_current WHERE source_id='svr' AND collection='Records' AND tenant_id=$1 AND data->>'SvrRequestKey'=$2 LIMIT 1")).bind(&e.tenant).bind(key).fetch_optional(&mut *e.connection).await?;
        if let Some(row) = row {
            let r: Value = row.get("data");
            requests.push(json!({"key":key,"name":r["OfficialApplicationName"],"status":r["Status"],"owner":r["Owner"],"updated_at":r["UpdatedDate"],"basis":"Workbook name-based review candidate"}));
        }
    }
    let counts = json!({"direct_users":if assignments_complete{people_page["stats"]["direct"].clone()}else{Value::Null},"group_users":if complete{people_page["stats"]["group"].clone()}else{Value::Null},"effective_users":if complete{people_page["stats"]["assigned"].clone()}else{Value::Null},"observed_effective_users":people_page["stats"]["assigned"],"groups":groups.len(),"packages":packages.len(),"complete":complete,"basis":"Distinct assigned users plus direct user members of assigned groups"});
    Ok(
        json!({"application":{"id":id,"tenant_id":e.tenant,"service_principal_id":spid,"app_id":appid,"name":name},"counts":counts,"groups":groups,"packages":packages,"users":users,"people_page":people_page,"provisioning":{"jobs":jobs,"scope_user_count":if complete{people_page["stats"]["assigned"].clone()}else{Value::Null},"count_basis":"Potential assigned-user scope; successful provisioning is not recorded by these exports.","source_completed_at":e.completed("provisioning")},"activity":activity,"vendor_requests":requests,"sources":e.sources(),"warnings":warnings}),
    )
}

pub async fn app_connections(
    State(app): State<App>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> ApiResult<Json<Value>> {
    crate::permissions::identity(&app, &headers)?;
    let mut tx = app.pool.begin().await?;
    sqlx::query(&crate::tenants::sql(
        "SET TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY",
    ))
    .execute(&mut *tx)
    .await?;
    let row = sqlx::query(&crate::tenants::sql(
        "SELECT tenant_id,service_principal_id,source FROM platform_entra_applications WHERE id=$1",
    ))
    .bind(&id)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(|| missing("This application was not found."))?;
    let tenant: String = row.get("tenant_id");
    let spid: String = row.get("service_principal_id");
    let source: Value = row.get("source");
    let mut evidence = Evidence::new(&mut tx, tenant).await?;
    let result = application(&mut evidence, &source, &id, &spid).await?;
    tx.commit().await?;
    Ok(Json(result))
}

#[derive(Deserialize)]
pub struct ObjectQuery {
    #[serde(rename = "type")]
    kind: String,
    #[serde(default)]
    id: String,
    #[serde(default)]
    lookup: String,
    tenant: String,
}
pub async fn object(
    State(app): State<App>,
    headers: HeaderMap,
    Query(query): Query<ObjectQuery>,
) -> ApiResult<Json<Value>> {
    crate::permissions::require(&app, &headers, "evidence.read").await?;
    object_detail(app, headers, query, None).await
}

/// The proxy's authenticated identity is the only selector. Query parameters cannot
/// select another person, tenant, or fuzzy display-name match on this endpoint.
pub async fn profile(State(app): State<App>, headers: HeaderMap) -> ApiResult<Json<Value>> {
    let user = crate::permissions::identity(&app, &headers)?;
    let directories: Vec<String> = sqlx::query_scalar(&crate::tenants::sql(
        "SELECT lower(coalesce(nullif(metadata->>'tenant_id',''),metadata->>'TenantCode','')) FROM source_documents WHERE id='users' AND metadata->>'collection_status'='Complete' AND metadata->>'collection_contract_version'='2'",
    )).fetch_all(&app.pool).await?;
    if directories.len() != 1 {
        return Err(missing("Your workspace has no unambiguous collected directory profile. Ask an administrator to check directory collection."));
    }
    let query = ObjectQuery {
        kind: "user".into(),
        id: String::new(),
        lookup: String::new(),
        tenant: guid(&directories[0])?,
    };
    object_detail(app, headers, query, Some(user.name)).await
}

fn own_directory_id(directory: &HashMap<String, Value>, email: &str) -> ApiResult<String> {
    let email = email.trim();
    let matches: Vec<_> = directory
        .values()
        .filter(|p| {
            !email.is_empty()
                && ["upn", "mail"]
                    .iter()
                    .any(|key| s(p, key).eq_ignore_ascii_case(email))
        })
        .collect();
    if matches.len() != 1 {
        return Err(missing("Your signed-in email does not identify one collected directory profile. Ask an administrator to check directory collection and your email mapping."));
    }
    guid(s(matches[0], "id"))
}

async fn object_detail(
    app: App,
    headers: HeaderMap,
    query: ObjectQuery,
    own_email: Option<String>,
) -> ApiResult<Json<Value>> {
    crate::permissions::identity(&app, &headers)?;
    let workspace = crate::tenants::current()
        .map(|t| t.code)
        .unwrap_or_else(|| "DSUS".into());
    let tenant = if query.kind == "business-unit" && query.tenant.eq_ignore_ascii_case(&workspace) {
        let directories: Vec<String> = sqlx::query_scalar(&crate::tenants::sql("SELECT lower(COALESCE(metadata->>'TenantCode',metadata->>'tenant_id','')) FROM source_documents WHERE id='users'"))
            .fetch_all(&app.pool).await?;
        if directories.len() == 1 {
            directories[0].clone()
        } else {
            workspace.to_lowercase()
        }
    } else {
        crate::tenants::directory_id(&app.pool, &query.tenant).await?
    };
    if !["application", "group", "package", "user", "business-unit"].contains(&query.kind.as_str())
    {
        return Err(invalid(
            "Object type must be application, group, package, user, or business-unit.",
        ));
    }
    let mut tx = app.pool.begin().await?;
    sqlx::query(&crate::tenants::sql(
        "SET TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY",
    ))
    .execute(&mut *tx)
    .await?;
    let mut e = Evidence::new(&mut tx, tenant).await?;
    let id = if let Some(email) = &own_email {
        e.find_people(email.trim(), "email").await?;
        own_directory_id(&e.directory, email)?
    } else if query.kind == "business-unit" {
        if query.id.trim().is_empty() || query.id.len() > 200 {
            return Err(invalid("A business unit code or name is required."));
        }
        query.id.trim().to_owned()
    } else if !query.id.is_empty() {
        guid(&query.id)?
    } else {
        let lookup = query
            .lookup
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .to_lowercase();
        if lookup.is_empty() || lookup.len() > 500 || query.kind != "user" {
            return Err(invalid(
                "Select a directory object ID or an exact user name/email.",
            ));
        }
        let mut matches = e.find_people(&lookup, "lookup").await?;
        sort_people(&mut matches);
        if matches.len() != 1 {
            return Ok(Json(
                json!({"type":"user","tenant_id":e.tenant,"name":query.lookup,"resolution":if matches.is_empty(){"Not found"}else{"Ambiguous"},"candidates":matches}),
            ));
        }
        s(&matches[0], "id").to_owned()
    };
    let mut result = match query.kind.as_str() {
        "business-unit" => {
            let people_page = crate::relationship_people::page(
                e.connection,
                &crate::relationship_people::PeopleQuery {
                    kind: "business-unit".into(),
                    id: id.clone(),
                    tenant: e.tenant.clone(),
                    ..Default::default()
                },
            )
            .await?;
            let users = people_page["people"].clone();
            let can_read_portfolio = crate::permissions::effective(&app, &headers).await?
                ["permissions"]
                .as_array()
                .is_some_and(|p| p.iter().any(|v| v == "portfolio.read"));
            let mut applications = Vec::new();
            let mut application_total = 0_i64;
            let mut lines = BTreeSet::new();
            if can_read_portfolio {
                // The selected workspace's existing portfolio values define business lines.
                // Directory code/name pairs supply exact aliases, never fuzzy definitions.
                let aliases:Vec<String>=sqlx::query_scalar(&crate::tenants::sql("SELECT DISTINCT lower(v) FROM source_entity_current u CROSS JOIN LATERAL unnest(ARRAY[u.data->>'WorkdayBusinessLineCode',u.data->>'WorkdayBusinessLineCodeName']) v WHERE source_id='users' AND collection='Users' AND tenant_id=$1 AND (lower(data->>'WorkdayBusinessLineCode')=lower($2) OR lower(data->>'WorkdayBusinessLineCodeName')=lower($2)) AND coalesce(v,'')<>'' UNION SELECT lower($2)")).bind(&e.tenant).bind(&id).fetch_all(&mut *e.connection).await?;
                let workspace = crate::tenants::current()
                    .map(|t| t.code)
                    .unwrap_or_else(|| "DSUS".into());
                let catalog_scope = if e.has("users")
                    || e.has("enterprise")
                    || query.tenant.eq_ignore_ascii_case(&workspace)
                {
                    workspace.to_lowercase()
                } else {
                    String::new()
                };
                let totals=sqlx::query(&crate::tenants::sql("SELECT count(*) total,coalesce(array_agg(DISTINCT fields->>'business_unit') FILTER(WHERE nullif(fields->>'business_unit','') IS NOT NULL),ARRAY[]::text[]) lines FROM portfolio_asset_index WHERE (lower(tenant_id)=$1 OR lower(tenant_id)=$2) AND lower(fields->>'business_unit')=ANY($3)"))
                    .bind(&e.tenant).bind(&catalog_scope).bind(&aliases).fetch_one(&mut *e.connection).await?;
                application_total = totals.get("total");
                lines.extend(totals.get::<Vec<String>, _>("lines"));
                let rows=sqlx::query(&crate::tenants::sql("SELECT asset_id AS id,name,fields->>'business_unit' business_unit,slug,count(*) OVER() total FROM portfolio_asset_index WHERE (lower(tenant_id)=$1 OR lower(tenant_id)=$2) AND lower(fields->>'business_unit')=ANY($3) ORDER BY lower(name),asset_id LIMIT 100"))
                    .bind(&e.tenant).bind(if e.has("users")||e.has("enterprise")||query.tenant.eq_ignore_ascii_case(&workspace){workspace.to_lowercase()}else{String::new()}).bind(&aliases).fetch_all(&mut *e.connection).await?;
                for row in rows {
                    let line: String = row.get("business_unit");
                    lines.insert(line.clone());
                    applications.push(json!({"id":row.get::<String,_>("id"),"name":row.get::<String,_>("name"),"business_unit":line,"slug":row.get::<String,_>("slug")}));
                }
            }
            applications.sort_by_key(|v| s(v, "name").to_lowercase());
            let label = if lines.len() == 1 {
                lines.iter().next().unwrap().clone()
            } else {
                id.clone()
            };
            json!({"name":label,"code":id,"users":users,"people_page":people_page,"member_count":people_page["total"],"portfolio_applications":applications,"portfolio_total":application_total,"portfolio_has_more":application_total>100,"portfolio_business_lines":lines,
                "portfolio_status":if !can_read_portfolio {"Not permitted"} else if lines.is_empty(){"Unmatched"}else if lines.len()>1{"Multiple portfolio values"}else{"Matched"},
                "basis":"Existing portfolio business-line values; users joined by exact collected business-line code/name"})
        }
        "application" => {
            let row=sqlx::query(&crate::tenants::sql("SELECT id,source FROM it_applications WHERE tenant_id=$1 AND service_principal_id=$2")).bind(&e.tenant).bind(&id).fetch_optional(&mut *e.connection).await?;
            let (app_id, source) = if let Some(row) = row {
                (row.get::<String, _>("id"), row.get::<Value, _>("source"))
            } else {
                let raw = e
                    .one("enterprise", "Resources", &id)
                    .await?
                    .ok_or_else(|| {
                        missing("This application was not found in collected evidence.")
                    })?;
                (
                    format!("entra:{}:{id}", e.tenant),
                    json!({"display_name":raw["DisplayName"],"app_id":raw["AppId"]}),
                )
            };
            let mut result = application(&mut e, &source, &app_id, &id).await?;
            result["name"] = result["application"]["name"].clone();
            result
        }
        "group" => {
            let mut groups = e.groups(std::slice::from_ref(&id), false).await?;
            let mut group = groups.pop().unwrap();
            if group["source_id"].is_null() {
                return Err(missing("This group was not found in collected evidence."));
            }
            let mut packages = e.relevant_packages(&BTreeSet::from([id.clone()])).await?;
            for p in &mut packages {
                p.as_object_mut().unwrap().remove("users");
            }
            group["applications"] = json!(e.assigned_apps(std::slice::from_ref(&id), None).await?);
            group["packages"] = json!(packages);
            group["counts"] = json!({"users":group["user_count"],"members":group["member_count"],"observed_users":group["observed_user_count"]});
            group
        }
        "package" => {
            let raw = e.one("packages", "Packages", &id).await?.ok_or_else(|| {
                missing("This access package was not found in collected evidence.")
            })?;
            let mut p = e.package(&raw, false).await?;
            p["counts"] = json!({"users":p["user_count"],"observed_users":p["observed_user_count"],"assignment_count":p["assignment_count"]});
            p
        }
        "user" => {
            let rows=sqlx::query(&crate::tenants::sql("SELECT DISTINCT parent_id FROM source_entity_current WHERE source_id='groups' AND collection='Members' AND tenant_id=$1 AND object_id=$2")).bind(&e.tenant).bind(&id).fetch_all(&mut *e.connection).await?;
            let groupids: Vec<String> = rows.into_iter().map(|r| r.get("parent_id")).collect();
            e.load_people(std::slice::from_ref(&id)).await?;
            let mut user = if let Some(p) = e.directory.get(&id) {
                p.clone()
            } else {
                let raw = e
                    .one("groups", "Members", &id)
                    .await?
                    .or(e.one("governance", "Members", &id).await?);
                if let Some(raw) = raw {
                    person(&raw)
                } else if let Some(activity) = e.one("access", "DailyActivity", &id).await? {
                    let mut p = person(
                        &json!({"Id":id,"DisplayName":activity["LastAccessedByDisplayName"],"UserPrincipalName":activity["LastAccessedByUserPrincipalName"]}),
                    );
                    p["warnings"] = json!(["This identity is retained in activity evidence. A matching current directory or group-member profile is unavailable."]);
                    p
                } else {
                    return Err(missing("This user was not found in collected evidence."));
                }
            };
            let mut groups = e.groups(&groupids, false).await?;
            for g in &mut groups {
                g.as_object_mut().unwrap().remove("users");
            }
            let mut packages = e
                .relevant_packages(&groupids.iter().cloned().collect())
                .await?;
            for p in &mut packages {
                p.as_object_mut().unwrap().remove("users");
            }
            user["name"] = user["display_name"].clone();
            user["groups"] = json!(groups);
            user["applications"] = json!(e.assigned_apps(&groupids, Some(&id)).await?);
            user["packages"] = if own_email.is_some() {
                json!([])
            } else {
                json!(packages)
            };
            user["activity"] = e.activity(None, None, Some(&id)).await?;
            let mut logins:Vec<Value>=sqlx::query_scalar(&crate::tenants::sql(r#"
                WITH page AS MATERIALIZED (
                  SELECT * FROM source_signin_events WHERE tenant_id=$1 AND user_id=$2
                  ORDER BY occurred_at DESC NULLS LAST,event_id LIMIT 101)
                SELECT jsonb_build_object('id',event.event_id,'application',coalesce(app.name,nullif(btrim(event.application_name),''),'Unresolved application'),
                  'app_id',event.app_id,'application_name_source',CASE WHEN app.name IS NOT NULL THEN 'Collected Entra application' WHEN nullif(btrim(event.application_name),'') IS NOT NULL THEN 'Sign-in event' ELSE 'Name not retained; no collected application match' END,
                  'service_principal_id',app.object_id,'created_at',event.occurred_at,'successful',event.successful,'error_code',event.error_code)
                FROM page event
                LEFT JOIN LATERAL (SELECT CASE WHEN count(DISTINCT object_id)=1 THEN min(object_id) END AS object_id,
                  CASE WHEN count(DISTINCT nullif(btrim(data->>'DisplayName'),''))=1 THEN min(nullif(btrim(data->>'DisplayName'),'')) END AS name
                  FROM source_entity_current WHERE source_id='enterprise' AND collection='Resources'
                  AND tenant_id=$1 AND lower(data->>'AppId')=lower(event.app_id)) app ON true
                ORDER BY event.occurred_at DESC NULLS LAST,event.event_id
            "#)).bind(&e.tenant).bind(&id).fetch_all(&mut *e.connection).await?;
            user["login_activity_truncated"] = json!(logins.len() > 100);
            logins.truncate(100);
            user["login_activity"] = json!(logins);

            let meta = e.metadata("m365");
            user["m365"] = if meta["collection_status"] == "Complete" {
                let metrics:Vec<Value>=sqlx::query_scalar(&crate::tenants::sql("SELECT data FROM source_entity_current WHERE source_id='m365' AND collection='UserMetrics' AND tenant_id=$1 AND (lower(data->>'DirectoryUserId')=$2 OR (coalesce(data->>'DirectoryUserId','')='' AND lower(data->>'UserPrincipalName')=$3 AND $3<>'')) ORDER BY (lower(data->>'DirectoryUserId')=$2) DESC NULLS LAST LIMIT 3"))
                    .bind(&e.tenant).bind(&id).bind(lower(&user,"upn")).fetch_all(&mut *e.connection).await?;
                let by_id: Vec<&Value> = metrics
                    .iter()
                    .filter(|v| lower(v, "DirectoryUserId") == id)
                    .collect();
                let matches: Vec<&Value> = if by_id.is_empty() {
                    metrics.iter().collect()
                } else {
                    by_id
                };
                let bundle = e
                    .one("m365", "Resources", "m365")
                    .await?
                    .unwrap_or(Value::Null);
                json!({"status":if matches.len()==1{"Available"}else if matches.is_empty(){"No matching report"}else{"Ambiguous"},"record":if matches.len()==1{matches[0].clone()}else{Value::Null},"capabilities":bundle["Capabilities"],"report_period":bundle["ReportPeriod"],"collected_at":e.completed("m365")})
            } else {
                json!({"status":"Not collected","record":null,"capabilities":[],"collected_at":null})
            };
            user["counts"] = json!({"groups":groupids.len(),"applications":user["applications"].as_array().map(Vec::len)});
            user
        }
        _ => unreachable!(),
    };
    let permissions = crate::permissions::effective(&app, &headers).await?;
    let allowed = |permission: &str| {
        own_email.is_none()
            && permissions["permissions"]
                .as_array()
                .is_some_and(|p| p.iter().any(|v| v == permission))
    };
    if query.kind == "user" {
        result["shadow_ai"] = if allowed("evidence.read") {
            crate::shadow_ai::load(
                e.connection,
                Some(&e.tenant),
                Some(&id),
                allowed("portfolio.read"),
            )
            .await?
        } else {
            json!({"status":"Not permitted"})
        };
    }
    if query.kind == "user" && allowed("evidence.read") {
        let mut devices:Vec<Value>=sqlx::query_scalar(&crate::tenants::sql("SELECT r.data FROM source_device_profiles r JOIN source_documents d ON d.id=r.source_id WHERE r.retired_at IS NULL AND r.source_id='entra_devices' AND r.collection='Resources' AND r.tenant_id=$1 AND d.metadata->>'collection_status'='Complete' AND EXISTS(SELECT 1 FROM source_device_people p WHERE p.row_id=r.row_id AND p.tenant_id=$1 AND p.user_id=lower($2)) ORDER BY r.data->>'DisplayName'"))
            .bind(&e.tenant).bind(&id).fetch_all(&mut *e.connection).await?;
        let receipt:Option<Value>=sqlx::query_scalar(&crate::tenants::sql("SELECT jsonb_build_object('collected_at',d.source_completed_at,'status',d.metadata->>'collection_status','last_error',c.last_error) FROM source_documents d JOIN source_connections c ON c.id=d.id WHERE d.id='entra_devices' AND lower(d.metadata->>'tenant_id')=lower($1)"))
            .bind(&e.tenant).fetch_optional(&mut *e.connection).await?;
        let endpoint_access = allowed("collection.read");
        if endpoint_access && !devices.is_empty() {
            let ids: Vec<String> = devices
                .iter()
                .filter_map(|r| r["Id"].as_str().map(str::to_owned))
                .collect();
            let hardware = crate::endpoints::user_hardware(e.connection, &ids).await?;
            for device in &mut devices {
                if let Some(summary) = hardware.iter().find(|r| r["id"] == device["Id"]) {
                    device["Hardware"] = json!({"manufacturer":summary["manufacturer"],"model":summary["model"],"serial":summary["serial"],"intune_records":summary["intune_records"]});
                }
            }
        }
        result["devices"] =
            json!({"records":devices,"source":receipt,"endpoint_access":endpoint_access});
    }
    if query.kind == "user" && allowed("portfolio.read") {
        let rows = sqlx::query(&crate::tenants::sql(include_str!("portfolio_owned.sql")))
            .bind(&e.tenant)
            .bind(&id)
            .bind(crate::tenants::workspace_key(&e.tenant))
            .fetch_all(&mut *e.connection)
            .await?;
        result["owned_portfolio_total"] =
            json!(rows.first().map(|r| r.get::<i64, _>("total")).unwrap_or(0));
        result["owned_portfolio_has_more"] = json!(rows.len() > 100);
        result["owned_portfolio"] = json!(rows
            .into_iter()
            .take(100)
            .map(|r| r.get::<Value, _>("data"))
            .collect::<Vec<_>>());
    }
    result["type"] = json!(query.kind);
    result["id"] = json!(id);
    result["tenant_id"] = json!(e.tenant);
    result["sources"] = json!(e.sources());
    if result["warnings"].is_null() {
        result["warnings"] = json!([])
    }
    if ["group", "package"].contains(&query.kind.as_str()) {
        let page = crate::relationship_people::page(
            e.connection,
            &crate::relationship_people::PeopleQuery {
                kind: query.kind.clone(),
                id: id.clone(),
                tenant: e.tenant.clone(),
                ..Default::default()
            },
        )
        .await?;
        result["users"] = page["people"].clone();
        result["people_page"] = page;
    }
    let authority_input = if ["user", "group"].contains(&query.kind.as_str()) {
        let (source, collection) = if query.kind == "user" {
            ("users", "Users")
        } else {
            ("groups", "Resources")
        };
        let raw = e.one(source, collection, &id).await?.unwrap_or(Value::Null);
        Some((e.tenant.clone(), raw))
    } else {
        None
    };
    tx.commit().await?;
    if let Some((tenant, raw)) = authority_input {
        let legacy = raw
            .get("IsCloudManaged")
            .filter(|v| v.is_boolean())
            .unwrap_or(&raw["OnPremisesSyncBehavior"]["IsCloudManaged"]);
        result["authority_observations"] =
            crate::authority::Observations::load_scoped(&app.pool, &tenant, &id)
                .await?
                .project(&query.kind, &id, legacy, None);
    }
    if own_email.is_some() {
        // Personal view never exposes directory navigation or additional people
        // through optional portfolio/device/shadow-AI enrichment.
        let fields = result.as_object_mut().unwrap();
        for key in ["manager", "owned_portfolio", "devices", "shadow_ai"] {
            fields.remove(key);
        }
        result["self_profile"] = json!(true);
    }
    Ok(Json(result))
}

#[derive(Deserialize)]
pub struct ActivityQuery {
    tenant: Option<String>,
    app_id: Option<String>,
    user_id: Option<String>,
    search: Option<String>,
    department: Option<String>,
    evidence: Option<String>,
    filters: Option<String>,
    sort: Option<String>,
    direction: Option<String>,
    offset: Option<i64>,
    limit: Option<i64>,
    format: Option<String>,
}
// Source metadata names the accepted directory; never discover it by scanning event history.
async fn activity_tenant(connection: &mut PgConnection) -> ApiResult<String> {
    let tenant: Option<String> = sqlx::query_scalar(&crate::tenants::sql(
        "SELECT lower(coalesce(metadata->>'TenantCode',metadata->>'tenant_id','')) FROM source_documents WHERE id='access'",
    )).fetch_optional(connection).await?;
    guid(tenant.as_deref().unwrap_or(""))
        .map_err(|_| invalid("Select a tenant with indexed activity evidence."))
}
pub async fn activity(
    State(app): State<App>,
    headers: HeaderMap,
    Query(query): Query<ActivityQuery>,
) -> ApiResult<Response> {
    crate::permissions::identity(&app, &headers)?;
    tokio::time::timeout(
        std::time::Duration::from_secs(20),
        read_activity(&app, query),
    )
    .await
    .map_err(|_| {
        ApiError(
            StatusCode::SERVICE_UNAVAILABLE,
            "User Activity could not finish within its query budget. Select Refresh to retry."
                .into(),
        )
    })?
}
const ACTIVITY_ROW:&str="jsonb_build_object('id',user_id,'display_name',name,'upn',user_principal_name,'mail',mail,'department',department,'business_unit',business_unit,'sign_in_count',sign_in_count,'successful_sign_in_count',successful_sign_in_count,'recorded_days',recorded_days,'application_count',application_count,'last_sign_in_at',last_sign_in_at,'activity_observed',true,'direct_assignment',false,'group_ids','[]'::jsonb,'group_names','[]'::jsonb)";
async fn read_activity(app: &App, q: ActivityQuery) -> ApiResult<Response> {
    let filters = crate::table_query::parse(q.filters.as_deref())?;
    crate::table_query::columns(
        &filters,
        q.sort.as_deref(),
        &[
            "id",
            "name",
            "department",
            "evidence",
            "signins",
            "successful",
            "days",
            "last",
        ],
    )?;
    let limit = q.limit.unwrap_or(75);
    let offset = q.offset.unwrap_or(0);
    if !(1..=200).contains(&limit)
        || !(0..=1_000_000).contains(&offset)
        || q.search.as_ref().is_some_and(|s| s.len() > 1000)
        || q.department.as_ref().is_some_and(|s| s.len() > 1000)
        || q.format.as_ref().is_some_and(|s| s != "csv")
    {
        return Err(invalid(
            "Use 1–200 people per page and at most 1,000 search characters.",
        ));
    }
    let mut tx = app.pool.begin().await?;
    sqlx::query(&crate::tenants::sql(
        "SET TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY",
    ))
    .execute(&mut *tx)
    .await?;
    sqlx::query(&crate::tenants::sql(
        "SET LOCAL statement_timeout='10000ms'",
    ))
    .execute(&mut *tx)
    .await?;
    let tenant = if let Some(tenant) = &q.tenant {
        guid(tenant)?
    } else {
        activity_tenant(&mut tx).await?
    };
    let e = Evidence::new(&mut tx, tenant.clone()).await?;
    let metadata = e.metadata("access").clone();
    let sources = e.sources();
    let completed = e.completed("access");
    let accepted = metadata["collection_status"] == "Complete"
        && (metadata["collection_contract_version"] == 2
            || metadata["collection_contract_version"] == "2");
    let rank = metadata["UserActivityAvailable"] == true;
    let basis = if rank {
        "Most active people by successful interactive sign-ins"
    } else {
        "Most recently recorded people"
    };
    let reason = if rank {
        "Counts come from accepted user/day event partitions. Failed attempts are included in total sign-ins and separated from successful sign-ins."
    } else {
        "Legacy application/day records identify only the last observed user. Recorded observations are not complete per-user sign-in totals."
    };
    let sort = q
        .sort
        .as_deref()
        .unwrap_or(if rank { "successful" } else { "last" });
    let order = crate::table_query::order("fields", "$10", q.direction.as_deref().or(Some("desc")));
    let predicate=format!("($6='' OR strpos(lower(search),lower($6))>0) AND ($7='' OR department=$7 OR $7='__unknown' AND department='') AND $8 IN ('','all','activity') AND {}",crate::table_query::predicate("fields","$9"));
    let mut grid = include_str!("activity_grid.sql").to_owned();
    // Only canonical UUIDs enter these internal predicates; user strings remain bound.
    for (column, value) in [
        ("app_id", q.app_id.as_deref()),
        ("user_id", q.user_id.as_deref()),
    ] {
        if let Some(value) = value {
            let value = guid(value)?;
            for table in ["source_user_activity", "source_activity_observers"] {
                grid = grid.replace(
                    &format!("FROM {table} WHERE "),
                    &format!("FROM {table} WHERE {column}='{value}' AND "),
                );
            }
        }
    }
    macro_rules! bound {
        ($sql:expr) => {
            sqlx::query(&crate::tenants::sql($sql))
                .bind(&tenant)
                .bind(rank)
                .bind(s(&metadata, "ThirtyDayWindowStartUtc"))
                .bind(s(&metadata, "ThirtyDayWindowEndUtc"))
                .bind(accepted)
                .bind(q.search.as_deref().unwrap_or(""))
                .bind(q.department.as_deref().unwrap_or(""))
                .bind(q.evidence.as_deref().unwrap_or(""))
                .bind(&filters)
                .bind(sort)
        };
    }
    if q.format.as_deref() == Some("csv") {
        bound!(&format!("DECLARE activity_export NO SCROLL CURSOR FOR {grid} SELECT {ACTIVITY_ROW} AS data FROM grid WHERE {predicate} ORDER BY {order},user_id")).execute(&mut *tx).await?;
        let columns = [
            "id",
            "display_name",
            "upn",
            "mail",
            "department",
            "business_unit",
            "recorded_days",
            "successful_sign_in_count",
            "sign_in_count",
            "application_count",
            "last_sign_in_at",
        ];
        let heading = columns
            .iter()
            .map(|s| crate::csv_cell(&json!(s)))
            .collect::<Vec<_>>()
            .join(",")
            + "\r\n";
        let stream = futures_util::stream::try_unfold(
            (tx, Some(heading)),
            move |(mut tx, heading)| async move {
                if let Some(h) = heading {
                    return Ok::<_, std::io::Error>(Some((h, (tx, None))));
                }
                let rows = sqlx::query(&crate::tenants::sql(
                    "FETCH FORWARD 200 FROM activity_export",
                ))
                .fetch_all(&mut *tx)
                .await
                .map_err(std::io::Error::other)?;
                if rows.is_empty() {
                    tx.rollback().await.map_err(std::io::Error::other)?;
                    return Ok(None);
                }
                let mut csv = String::new();
                for r in rows {
                    let data: Value = r.get("data");
                    csv.push_str(
                        &columns
                            .iter()
                            .map(|k| crate::csv_cell(&data[*k]))
                            .collect::<Vec<_>>()
                            .join(","),
                    );
                    csv.push_str("\r\n");
                }
                Ok(Some((csv, (tx, None))))
            },
        );
        return Ok((
            [
                (header::CONTENT_TYPE, "text/csv; charset=utf-8"),
                (
                    header::CONTENT_DISPOSITION,
                    &crate::insights_reports::disposition("user-activity"),
                ),
            ],
            Body::from_stream(stream),
        )
            .into_response());
    }
    // Reuse one compact activity aggregate for the page, exact filtered count and
    // unfiltered filter choices, including empty/out-of-range pages.
    let row=bound!(&format!("{grid}, filtered AS MATERIALIZED(SELECT * FROM grid WHERE {predicate}), page AS MATERIALIZED(SELECT * FROM filtered ORDER BY {order},user_id LIMIT $11 OFFSET $12) SELECT coalesce((SELECT jsonb_agg(data ORDER BY ordinal) FROM (SELECT {ACTIVITY_ROW} AS data,row_number() OVER(ORDER BY {order},user_id) AS ordinal FROM page) p),'[]'::jsonb) AS people,(SELECT count(*) FROM filtered) AS total,(SELECT jsonb_build_object('people',count(*),'departments',coalesce(jsonb_agg(DISTINCT department ORDER BY department) FILTER(WHERE department<>''),'[]')) FROM grid) AS stats")).bind(limit).bind(offset).fetch_one(&mut *tx).await?;
    let people: Value = row.get("people");
    let total: i64 = row.get("total");
    let stats: Value = row.get("stats");
    tx.commit().await?;
    Ok(Json(json!({"tenant_id":tenant,"people":people,"total":total,"stats":stats,"paged":true,"offset":offset,"limit":limit,"sources":sources,"source_completed_at":completed,
 "basis":basis,"ranking_available":rank,"frequency_ranking_reason":reason,"daily":[],"window_start":metadata["ThirtyDayWindowStartUtc"],"window_end":metadata["ThirtyDayWindowEndUtc"],"collection_status":metadata["ThirtyDaySignInCountStatus"],
 "sign_in_count":if metadata["ThirtyDaySignInCountStatus"]=="Complete"{metadata["ThirtyDayInteractiveSignInEventCount"].clone()}else{Value::Null},
 "window_note":if rank{"Per-user rankings cover applications mapped to accepted enterprise inventory within the displayed UTC window."}else{"Legacy latest-user observations may include the retained cache period; they are not a complete activity ranking."}})).into_response())
}

#[cfg(test)]
pub(crate) async fn verify_compact_summaries(c: &mut PgConnection) -> anyhow::Result<()> {
    use anyhow::ensure;
    let tenant = "10000000-0000-4000-8000-000000000001";
    sqlx::raw_sql(&crate::tenants::sql(r#"INSERT INTO source_documents(id,label,kind,sha256,metadata)
      SELECT id,id,'fixture','fixture','{"TenantCode":"10000000-0000-4000-8000-000000000001","collection_status":"Complete","collection_contract_version":2}' FROM unnest(ARRAY['groups','packages','governance']) id ON CONFLICT(id) DO NOTHING;
      INSERT INTO source_records(source_id,collection,tenant_id,object_id,parent_id,ordinal,data)
      SELECT 'groups','Resources','10000000-0000-4000-8000-000000000001','compact-group-'||n,'',n,jsonb_build_object('Id','compact-group-'||n,'DisplayName','Group '||n,'MemberCount',1000) FROM generate_series(1,2) n;
      INSERT INTO source_records(source_id,collection,tenant_id,object_id,parent_id,ordinal,data)
      SELECT 'groups','Members','10000000-0000-4000-8000-000000000001','member-'||(n+g),'compact-group-'||g,n,jsonb_build_object('Id','member-'||(n+g),'DisplayName','Member '||(n+g),'MemberType','#microsoft.graph.user') FROM generate_series(1,1000) n CROSS JOIN generate_series(1,2) g;"#)).execute(&mut *c).await?;
    let mut e = Evidence::new(c, tenant.into())
        .await
        .map_err(|e| anyhow::anyhow!(e.1))?;
    let groups = e
        .groups(&["compact-group-1".into()], false)
        .await
        .map_err(|e| anyhow::anyhow!(e.1))?;
    ensure!(
        groups[0]["user_count"] == 1000
            && groups[0]["users"].as_array().unwrap().is_empty()
            && e.directory.is_empty(),
        "Group summary must count without loading/enriching all members"
    );
    let package = json!({"Id":"package-one","DisplayName":"Shared members","ResourceRoles":[{"ResourceOriginId":"compact-group-1","ResourceOriginSystem":"AadGroup"},{"ResourceOriginId":"compact-group-2","ResourceOriginSystem":"AadGroup"}]});
    let summary = e
        .package(&package, false)
        .await
        .map_err(|e| anyhow::anyhow!(e.1))?;
    ensure!(
        summary["user_count"] == 1001
            && summary["users"].as_array().unwrap().is_empty()
            && e.directory.is_empty(),
        "Package summary must deduplicate overlapping groups without hydrating them: {summary}"
    );
    sqlx::query(&crate::tenants::sql("INSERT INTO source_records(source_id,collection,tenant_id,object_id,ordinal,data) VALUES('packages','Packages',$1,'package-one',1,$2)"))
        .bind(tenant).bind(&package).execute(&mut *e.connection).await?;
    for (kind, id, total) in [
        ("group", "compact-group-1", 1000),
        ("package", "package-one", 1001),
    ] {
        let mut q = crate::relationship_people::PeopleQuery {
            kind: kind.into(),
            id: id.into(),
            tenant: tenant.into(),
            limit: Some(25),
            ..Default::default()
        };
        let first = crate::relationship_people::page(e.connection, &q)
            .await
            .map_err(|e| anyhow::anyhow!(e.1))?;
        ensure!(
            first["total"] == total && first["people"].as_array().unwrap().len() == 25,
            "Membership must page distinct identities before rendering: {first}"
        );
        q.offset = Some(25);
        let next = crate::relationship_people::page(e.connection, &q)
            .await
            .map_err(|e| anyhow::anyhow!(e.1))?;
        ensure!(
            first["people"][0]["id"] != next["people"][0]["id"],
            "Membership pages repeated"
        );
        q.offset = Some(0);
        q.search = Some("Member 1002".into());
        let filtered = crate::relationship_people::page(e.connection, &q)
            .await
            .map_err(|e| anyhow::anyhow!(e.1))?;
        ensure!(
            filtered["total"] == if kind == "package" { 1 } else { 0 },
            "Search must include off-page members without crossing resource scope: {filtered}"
        );
        ensure!(
            e.directory.is_empty(),
            "Paging must not populate the full directory map"
        );
    }
    let activity = e
        .activity(None, None, None)
        .await
        .map_err(|e| anyhow::anyhow!(e.1))?;
    ensure!(
        activity["people_total"] == 160
            && activity["people"].as_array().unwrap().len() == 100
            && activity["people_has_more"] == true,
        "Scoped activity must report total and bounded preview"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    #[ignore = "requires disposable SAM_INCREMENTAL_TEST_DATABASE_URL"]
    async fn dashboard_activity_single_aggregate() -> anyhow::Result<()> {
        use anyhow::ensure;
        let pool = sqlx::postgres::PgPoolOptions::new()
            .max_connections(1)
            .connect(&std::env::var("SAM_INCREMENTAL_TEST_DATABASE_URL")?)
            .await?;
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
        // Temp copies benchmark read paths without spending fixture time publishing
        // 400,000 synthetic source transactions; real projection parity has its own tests.
        sqlx::raw_sql(&crate::tenants::sql(r#"CREATE TEMP TABLE source_documents (LIKE public.source_documents INCLUDING ALL);
        CREATE TEMP TABLE source_user_activity (LIKE public.source_user_activity INCLUDING ALL);
        CREATE TEMP TABLE source_activity_observers (LIKE public.source_activity_observers INCLUDING ALL);
        CREATE TEMP TABLE source_entity_current (LIKE public.source_entity_profiles INCLUDING ALL);
        INSERT INTO source_documents(id,label,kind,sha256,metadata) VALUES ('access','Access','fixture','fixture','{"TenantCode":"10000000-0000-4000-8000-000000000001","collection_status":"Complete","collection_contract_version":2,"UserActivityAvailable":true,"ThirtyDayWindowStartUtc":"2026-11-01T00:00:00Z","ThirtyDayWindowEndUtc":"2026-11-25T00:00:00Z"}');
        INSERT INTO source_user_activity(row_id,tenant_id,app_id,user_id,activity_date,display_name,upn,sign_in_count,successful_sign_in_count,last_sign_in_at)
        SELECT n,'10000000-0000-4000-8000-000000000001','app-'||(n%10),'user-'||(n%4000),'2026-11-02','Person '||(n%4000),'user'||(n%4000)||'@example.invalid',2,1,'2026-11-02T00:00:00Z' FROM generate_series(1,400000)n;
        INSERT INTO source_entity_current(row_id,source_id,collection,tenant_id,object_id,parent_id,ordinal,data)
        SELECT n,'users','Users','10000000-0000-4000-8000-000000000001','user-'||n,'',n,jsonb_build_object('DisplayName','Person '||n,'Department',CASE WHEN n%2=0 THEN 'IT' ELSE 'Finance' END) FROM generate_series(0,3999)n;
        ANALYZE source_user_activity; ANALYZE source_entity_current;"#)).execute(&pool).await?;
        let app = App {
            pool: pool.clone(),
            auth: "proxy".into(),
            read_only: true,
            source_root: None,
        };
        for (request, total, count) in [
            (json!({}), 4000, 75),
            (json!({"department":"IT"}), 2000, 75),
            (json!({"search":"absent-person"}), 0, 0),
            (json!({"offset":5000}), 4000, 0),
            (
                json!({"filters":"[{\"column\":\"name\",\"type\":\"text\",\"op\":\"eq\",\"value\":\"Person 42\"}]"}),
                1,
                1,
            ),
        ] {
            let started = std::time::Instant::now();
            let response = read_activity(&app, serde_json::from_value(request.clone())?)
                .await
                .map_err(|e| anyhow::anyhow!(e.1))?;
            let data: Value = serde_json::from_slice(
                &axum::body::to_bytes(response.into_body(), 4 * 1024 * 1024).await?,
            )?;
            ensure!(
                data["total"] == total && data["people"].as_array().unwrap().len() == count,
                "Page/count mismatch: {data}"
            );
            ensure!(
                data["stats"]["people"] == 4000
                    && data["stats"]["departments"] == json!(["Finance", "IT"]),
                "Summary must remain unfiltered"
            );
            eprintln!(
                "400,000 activity rows / 4,000 people, request {request}: {:?}",
                started.elapsed()
            );
        }
        Ok(())
    }

    #[test]
    fn own_profile_requires_unique_email_never_display_name() {
        let id = "00000000-0000-0000-0000-000000000001";
        let other = "00000000-0000-0000-0000-000000000002";
        let mut directory = HashMap::from([(
            id.into(),
            json!({"id":id,"upn":"person@example.invalid","mail":"alias@example.invalid","display_name":"Someone Else"}),
        )]);
        assert_eq!(
            own_directory_id(&directory, "PERSON@example.invalid").unwrap(),
            id
        );
        assert_eq!(
            own_directory_id(&directory, "alias@example.invalid").unwrap(),
            id
        );
        assert!(own_directory_id(&directory, "Someone Else").is_err());
        assert!(own_directory_id(&directory, "").is_err());
        directory.insert(
            other.into(),
            json!({"id":other,"mail":"person@example.invalid"}),
        );
        assert!(own_directory_id(&directory, "person@example.invalid").is_err());
    }
    #[test]
    fn failed_or_unreconciled_membership_is_not_a_successful_zero() {
        assert!(membership_complete(&json!({"MemberCount":0}), 0));
        assert!(membership_complete(
            &json!({"MemberCount":0,"MemberFetchNote":"Governance is not evaluated by this group/member export."}),
            0
        ));
        assert!(!membership_complete(
            &json!({"MemberCount":0,"MemberFetchNote":"FetchFailed"}),
            0
        ));
        assert!(!membership_complete(&json!({"MemberCount":8}), 0));
        assert!(!membership_complete(&Value::Null, 0));
    }
    #[test]
    fn group_members_count_people_once_and_exclude_other_objects() {
        let rows = vec![
            json!({"Id":"U1","DisplayName":"Person","MemberType":"#microsoft.graph.user"}),
            json!({"Id":"u1","Mail":"person@example.invalid","MemberType":"#microsoft.graph.user"}),
            json!({"Id":"g1","MemberType":"#microsoft.graph.group"}),
        ];
        let people = unique_people(&rows);
        assert_eq!(people.len(), 1);
        assert_eq!(people["u1"]["mail"], "person@example.invalid");
    }
    #[test]
    fn daily_totals_never_become_user_sign_in_counts() {
        let rows = vec![
            json!({"AppId":"a","Date":"2026-09-20","Count":1500,"LastAccessedUserId":"u1","LastAccessedDateTime":"2026-09-20T09:00:00Z"}),
            json!({"AppId":"a","Date":"2026-09-21","Count":800,"LastAccessedUserId":"u1","LastAccessedDateTime":"2026-09-21T09:00:00Z"}),
            json!({"AppId":"a","Date":"2026-09-22","Count":999,"LastAccessedUserId":"u2","LastAccessedDateTime":"2026-09-22T09:00:00Z"}),
        ];
        let result = activity_projection(&rows, None);
        assert_eq!(result["ranking_available"], false);
        assert_eq!(result["people"][0]["id"], "u2");
        assert_eq!(result["people"][1]["recorded_days"], 2);
        assert!(result["people"][1]["sign_in_count"].is_null());
        assert_eq!(result["daily"][0]["sign_in_count"], 1500);
        let one = activity_projection(&rows, Some("u1"));
        assert_eq!(one["daily"].as_array().unwrap().len(), 2);
        assert!(one["daily"][0]["sign_in_count"].is_null());
    }
    #[test]
    fn date_order_uses_instants_not_text_offsets() {
        assert!(parsed_time("2026-09-20T01:00:00-05:00") > parsed_time("2026-09-20T05:00:00Z"));
    }
    #[test]
    fn identity_keys_require_guid_objects() {
        assert!(guid("../../sources").is_err());
        assert!(guid("617C6097-E5BA-42F8-B131-11B4D05A73CA").is_ok());
    }
}

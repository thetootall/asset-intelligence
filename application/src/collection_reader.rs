//! Shared accepted-evidence reader. Sources provide a projection and reducer,
//! never a second scheduler or whole-source payload cache.
use futures_util::TryStreamExt;
use serde_json::Value;
use sqlx::PgConnection;

pub struct Shape<'a> {
    pub source: &'a str,
    pub collection: &'a str,
    pub kind: Option<&'a str>,
    pub object: Option<&'a str>,
    pub require_complete: bool,
}

#[cfg(test)]
pub const RECORD: &str = "SELECT data FROM partition";

const SCOPE: &str = "FROM source_current_records r LEFT JOIN source_documents d ON d.id=r.source_id
        WHERE r.tenant_id=$1 AND r.source_id=$2 AND r.collection=$3
        AND ($4::text IS NULL OR r.data->>'Kind'=$4)
        AND ($5::text IS NULL OR r.object_id=$5)
        AND (NOT $6 OR d.metadata->>'collection_status'='Complete')";

/// Stream ordinary object records in a single query, without a query per object
/// or a fetch_all payload. Large daily bundles still use fold below so each day
/// has its own statement budget and is released before the next day is read.
pub async fn stream_records(
    connection: &mut PgConnection,
    tenant: &str,
    shape: Shape<'_>,
    mut reduce: impl FnMut(Value) -> Result<(), sqlx::Error> + Send,
) -> Result<usize, sqlx::Error> {
    let started = std::time::Instant::now();
    let query = format!("SELECT r.data {SCOPE} ORDER BY r.object_id");
    let partition_sql = crate::tenants::sql(&query);
    let mut rows = sqlx::query_scalar::<_, Value>(&partition_sql)
        .bind(tenant)
        .bind(shape.source)
        .bind(shape.collection)
        .bind(shape.kind)
        .bind(shape.object)
        .bind(shape.require_complete)
        .fetch(&mut *connection);
    let mut count = 0;
    while let Some(row) = rows.try_next().await? {
        reduce(row)?;
        count += 1;
    }
    if std::env::var("SAM_COLLECTION_READER_TIMING").as_deref() == Ok("1") {
        eprintln!(
            "collection reader source={} streamed_records={} elapsed_ms={}",
            shape.source,
            count,
            started.elapsed().as_millis()
        );
    }
    Ok(count)
}

/// Keep only partition identities between reads. A projection sees exactly one
/// tenant/source/collection partition. Consume its rows before reading the next;
/// SQL/decode/reducer failures propagate instead of becoming successful empties.
/// `projection` is application-owned SQL, never request or source field content.
#[cfg(test)]
pub async fn fold(
    connection: &mut PgConnection,
    tenant: &str,
    shape: Shape<'_>,
    projection: &'static str,
    mut reduce: impl FnMut(Value) -> Result<(), sqlx::Error> + Send,
) -> Result<usize, sqlx::Error> {
    let timing = std::env::var("SAM_COLLECTION_READER_TIMING").as_deref() == Ok("1");
    let started = std::time::Instant::now();
    let scope = SCOPE;
    let ids: Vec<String> = sqlx::query_scalar(&crate::tenants::sql(&format!(
        "SELECT r.object_id {scope} ORDER BY r.object_id"
    )))
    .bind(tenant)
    .bind(shape.source)
    .bind(shape.collection)
    .bind(shape.kind)
    .bind(shape.object)
    .bind(shape.require_complete)
    .fetch_all(&mut *connection)
    .await?;
    if timing {
        eprintln!(
            "collection reader source={} partitions={} enumerated_ms={}",
            shape.source,
            ids.len(),
            started.elapsed().as_millis()
        );
    }
    let query =
        format!("WITH partition AS (SELECT r.data {scope} AND r.object_id=$7) {projection}");
    let partition_sql = crate::tenants::sql(&query);
    for (index, id) in ids.iter().enumerate() {
        let mut rows = sqlx::query_scalar::<_, Value>(&partition_sql)
            .bind(tenant)
            .bind(shape.source)
            .bind(shape.collection)
            .bind(shape.kind)
            .bind(shape.object)
            .bind(shape.require_complete)
            .bind(id)
            .fetch(&mut *connection);
        while let Some(row) = rows.try_next().await? {
            reduce(row)?;
        }
        if timing {
            eprintln!(
                "collection reader source={} partition={}/{} elapsed_ms={}",
                shape.source,
                index + 1,
                ids.len(),
                started.elapsed().as_millis()
            );
        }
        // Dropping this stream releases this partition's working data. Only
        // the caller's compact reduction survives into the next iteration.
    }
    Ok(ids.len())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use sqlx::Connection;

    #[tokio::test]
    #[ignore = "requires an isolated TEST_DATABASE_URL"]
    async fn partitions_are_scoped_ordered_and_failures_propagate() {
        let mut connection = PgConnection::connect(&std::env::var("TEST_DATABASE_URL").unwrap())
            .await
            .unwrap();
        sqlx::raw_sql(&crate::tenants::sql("CREATE TEMP TABLE source_documents(id text, metadata jsonb);
            CREATE TEMP TABLE source_current_records(tenant_id text,source_id text,collection text,object_id text,data jsonb);
            INSERT INTO source_documents VALUES ('source','{\"collection_status\":\"Complete\"}'),('pending','{}');
            INSERT INTO source_current_records VALUES
            ('tenant','source','Resources','day-02','{\"Kind\":\"Day\",\"value\":2}'),
            ('tenant','source','Resources','day-01','{\"Kind\":\"Day\",\"value\":1}'),
            ('other','source','Resources','day-01','{\"Kind\":\"Day\",\"value\":99}'),
            ('tenant','source','Resources','manifest','{\"Kind\":\"Manifest\"}'),
            ('tenant','pending','Resources','day-01','{\"Kind\":\"Day\"}');"))
            .execute(&mut connection).await.unwrap();
        let shape = || Shape {
            source: "source",
            collection: "Resources",
            kind: Some("Day"),
            object: None,
            require_complete: true,
        };
        let mut seen = Vec::new();
        assert_eq!(
            fold(&mut connection, "tenant", shape(), RECORD, |row| {
                seen.push(row["value"].clone());
                Ok(())
            })
            .await
            .unwrap(),
            2
        );
        assert_eq!(seen, vec![json!(1), json!(2)]);
        let mut streamed = Vec::new();
        assert_eq!(
            stream_records(&mut connection, "tenant", shape(), |row| {
                streamed.push(row["value"].clone());
                Ok(())
            })
            .await
            .unwrap(),
            2
        );
        assert_eq!(streamed, seen);
        assert_eq!(
            stream_records(
                &mut connection,
                "tenant",
                Shape {
                    source: "pending",
                    ..shape()
                },
                |_| panic!("Pending stream data leaked")
            )
            .await
            .unwrap(),
            0
        );
        assert!(stream_records(&mut connection, "tenant", shape(), |_| {
            Err(sqlx::Error::Protocol("stream reducer failure".into()))
        })
        .await
        .is_err());
        assert_eq!(
            fold(
                &mut connection,
                "tenant",
                Shape {
                    source: "pending",
                    ..shape()
                },
                RECORD,
                |_| panic!("Pending data leaked")
            )
            .await
            .unwrap(),
            0
        );
        let mut calls = 0;
        assert!(fold(&mut connection, "tenant", shape(), RECORD, |_| {
            calls += 1;
            Err(sqlx::Error::Protocol("test failure".into()))
        })
        .await
        .is_err());
        assert_eq!(calls, 1);
        assert!(fold(
            &mut connection,
            "tenant",
            shape(),
            "SELECT ('invalid')::jsonb FROM partition",
            |_| Ok(())
        )
        .await
        .is_err());
    }
}

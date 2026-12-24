//! Fixed on-demand Job template. No client-controlled image, command, identity or volume.
use anyhow::{ensure, Result};
use serde_json::json;
use uuid::Uuid;

/// Reconcile terminal Kubernetes failures only. Silence, API failures and missing
/// Jobs are not proof of failure. Never restart, erase staging, or publish here.
pub async fn reconcile(pool: &sqlx::PgPool) -> Result<()> {
    use sqlx::Row;
    let runs = sqlx::query(&crate::tenants::sql("SELECT id,updated_at FROM collection.runs WHERE status IN ('Running','Queued') OR (status='Failed' AND updated_at>now()-interval '1 day') ORDER BY updated_at LIMIT 100"))
        .fetch_all(pool).await?;
    if runs.is_empty() {
        return Ok(());
    }
    let host = match std::env::var("KUBERNETES_SERVICE_HOST") {
        Ok(host) => host,
        Err(_) => return Ok(()),
    };
    let token =
        tokio::fs::read_to_string("/var/run/secrets/kubernetes.io/serviceaccount/token").await?;
    let ca = tokio::fs::read("/var/run/secrets/kubernetes.io/serviceaccount/ca.crt").await?;
    let client = reqwest::Client::builder()
        .add_root_certificate(reqwest::Certificate::from_pem(&ca)?)
        .timeout(std::time::Duration::from_secs(10))
        .build()?;
    for run in runs {
        let id: Uuid = run.get("id");
        let name = format!("sam-delta-{}", id.simple());
        let response = client
            .get(format!(
                "https://{host}:443/apis/batch/v1/namespaces/software-asset-manager/jobs/{name}"
            ))
            .bearer_auth(token.trim())
            .send()
            .await?;
        if response.status().as_u16() == 404 {
            continue;
        }
        ensure!(
            response.status().is_success(),
            "Collector Job inspection returned HTTP {}",
            response.status()
        );
        let job: serde_json::Value = response.json().await?;
        if !failed_job(id, &job) || !failure_after_observation(&job, run.get("updated_at")) {
            continue;
        }
        // Pod inspection supplies diagnostics only. A terminal Job remains a
        // terminal failure even if its pods were already garbage collected.
        let pods = client
            .get(format!(
                "https://{host}:443/api/v1/namespaces/software-asset-manager/pods"
            ))
            .query(&[("labelSelector", format!("job-name={name}"))])
            .bearer_auth(token.trim())
            .send()
            .await;
        let pods = match pods {
            Ok(response) if response.status().is_success() => {
                response.json().await.unwrap_or(serde_json::Value::Null)
            }
            _ => serde_json::Value::Null,
        };
        let message = failure_message(&job, &pods);
        if watchdog_failure(&job, &pods) && queue_recovery(pool, id, run.get("updated_at")).await? {
            continue;
        }
        record_failure(pool, id, run.get("updated_at"), &message).await?;
    }
    Ok(())
}

fn watchdog_failure(job: &serde_json::Value, pods: &serde_json::Value) -> bool {
    job["metadata"]["uid"].as_str().is_some_and(|uid| {
        pods["items"].as_array().into_iter().flatten().any(|pod| {
            pod["metadata"]["ownerReferences"]
                .as_array()
                .is_some_and(|owners| {
                    owners
                        .iter()
                        .any(|owner| owner["kind"] == "Job" && owner["uid"] == uid)
                })
                && pod["status"]["containerStatuses"]
                    .as_array()
                    .is_some_and(|containers| {
                        containers.iter().any(|c| {
                            c["name"] == "collector" && c["state"]["terminated"]["exitCode"] == 75
                        })
                    })
        })
    })
}

async fn queue_recovery(
    pool: &sqlx::PgPool,
    id: Uuid,
    observed: chrono::DateTime<chrono::Utc>,
) -> Result<bool> {
    let mut tx = pool.begin().await?;
    if !crate::collection_schedule::run_lock(&mut tx, id).await? {
        return Ok(false);
    }
    let attempts: i64 = sqlx::query_scalar(&crate::tenants::sql(
        "SELECT count(*) FROM collection.events WHERE run_id=$1 AND stage='Recovery'",
    ))
    .bind(id)
    .fetch_one(&mut *tx)
    .await?;
    if attempts >= 3 {
        return Ok(false);
    }
    let changed=sqlx::query(&crate::tenants::sql("UPDATE collection.runs SET status='Queued',stage='Waiting',waiting_for=jsonb_build_object('reason','Recovering saved run after transient operation failure','retry_after',now()+interval '5 minutes'),message='Recovery queued; saved commits and checkpoints retained',completed_at=NULL,updated_at=now() WHERE id=$1 AND updated_at=$2 AND status IN ('Running','Queued','Failed')"))
        .bind(id).bind(observed).execute(&mut *tx).await?;
    if changed.rows_affected() == 0 {
        return Ok(false);
    }
    sqlx::query(&crate::tenants::sql("INSERT INTO collection.events(run_id,source_id,stage,message) SELECT id,source_id,'Recovery',$2 FROM collection.runs WHERE id=$1"))
        .bind(id).bind(format!("Automatic recovery attempt {}/3 after terminal worker exit; original run and source ownership retained",attempts+1)).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(true)
}

fn failure_after_observation(
    job: &serde_json::Value,
    observed: chrono::DateTime<chrono::Utc>,
) -> bool {
    // Resume commits Queued before replacing the old terminal Job. Do not
    // mistake that old attempt for the newly requested attempt in this gap.
    job["status"]["conditions"]
        .as_array()
        .into_iter()
        .flatten()
        .any(|condition| {
            condition["type"] == "Failed"
                && condition["status"] == "True"
                && condition["lastTransitionTime"]
                    .as_str()
                    .and_then(|value| chrono::DateTime::parse_from_rfc3339(value).ok())
                    .is_some_and(|time| time >= observed)
        })
}

fn failed_job(id: Uuid, job: &serde_json::Value) -> bool {
    job["metadata"]["name"] == format!("sam-delta-{}", id.simple())
        && job["metadata"]["labels"]["sam-run-id"] == id.to_string()
        && job["metadata"]["labels"]["app.kubernetes.io/name"] == "software-asset-manager-collector"
        && job["status"]["active"].as_u64().unwrap_or(0) == 0
        && job["status"]["conditions"]
            .as_array()
            .is_some_and(|conditions| {
                conditions
                    .iter()
                    .any(|c| c["type"] == "Failed" && c["status"] == "True")
            })
}

fn failure_message(job: &serde_json::Value, pods: &serde_json::Value) -> String {
    let oom = job["metadata"]["uid"].as_str().is_some_and(|uid| {
        pods["items"].as_array().into_iter().flatten().any(|pod| {
            pod["metadata"]["ownerReferences"]
                .as_array()
                .is_some_and(|owners| {
                    owners
                        .iter()
                        .any(|owner| owner["kind"] == "Job" && owner["uid"] == uid)
                })
                && pod["status"]["containerStatuses"]
                    .as_array()
                    .is_some_and(|containers| {
                        containers.iter().any(|c| {
                            c["name"] == "collector"
                                && c["state"]["terminated"]["reason"] == "OOMKilled"
                        })
                    })
        })
    });
    let deadline = job["status"]["conditions"]
        .as_array()
        .into_iter()
        .flatten()
        .any(|c| {
            c["type"] == "Failed" && c["status"] == "True" && c["reason"] == "DeadlineExceeded"
        });
    let reason = if oom {
        "out of memory (OOMKilled)"
    } else if deadline {
        "execution deadline exceeded"
    } else {
        "Kubernetes Job failed"
    };
    format!("Collector stopped: {reason}. Saved successful partitions and accepted evidence are retained. Resume the unfinished run after correcting the cause.")
}

async fn record_failure(
    pool: &sqlx::PgPool,
    id: Uuid,
    observed: chrono::DateTime<chrono::Utc>,
    message: &str,
) -> Result<bool> {
    // Same lock as the worker and operator resume, plus an optimistic timestamp
    // guard: a stale Job observation must never overwrite a resumed/completed run.
    let mut tx = pool.begin().await?;
    let free = crate::collection_schedule::run_lock(&mut tx, id).await?;
    if !free {
        return Ok(false);
    }
    let updated = sqlx::query(&crate::tenants::sql("UPDATE collection.runs SET status='Failed',message=$3,updated_at=now(),completed_at=now() WHERE id=$1 AND updated_at=$2 AND status IN ('Running','Queued')"))
        .bind(id).bind(observed).bind(message).execute(&mut *tx).await?;
    if updated.rows_affected() == 0 {
        return Ok(false);
    }
    sqlx::query(&crate::tenants::sql("INSERT INTO collection.events(run_id,source_id,stage,message) SELECT id,source_id,'Failed',$2 FROM collection.runs WHERE id=$1"))
        .bind(id).bind(message).execute(&mut *tx).await?;
    sqlx::query(&crate::tenants::sql("UPDATE source_connections SET last_error=$2,last_attempt_at=now() WHERE id=(SELECT source_id FROM collection.runs WHERE id=$1)"))
        .bind(id).bind(message).execute(&mut *tx).await?;
    crate::collection_schedule::failed(pool, id).await?;
    tx.commit().await?;
    Ok(true)
}

pub async fn launch(pool: &sqlx::PgPool, id: Uuid) -> Result<()> {
    let tenant = crate::tenants::current();
    let binary: bool = sqlx::query_scalar(&crate::tenants::sql(
        "SELECT sources ? 'defender_software_evidence' FROM collection.runs WHERE id=$1",
    ))
    .bind(id)
    .fetch_one(pool)
    .await?;
    launch_profile(
        id,
        vec!["delta-worker".into(), "--run".into(), id.to_string()],
        tenant.as_ref().map(|t| t.code.as_str()),
        binary,
    )
    .await
}
pub async fn launch_command(id: Uuid, args: Vec<String>, tenant: Option<&str>) -> Result<()> {
    launch_profile(id, args, tenant, false).await
}
async fn launch_profile(
    id: Uuid,
    args: Vec<String>,
    tenant: Option<&str>,
    binary: bool,
) -> Result<()> {
    let namespace = "software-asset-manager";
    let name = format!("sam-delta-{}", id.simple());
    let token =
        tokio::fs::read_to_string("/var/run/secrets/kubernetes.io/serviceaccount/token").await?;
    let ca = tokio::fs::read("/var/run/secrets/kubernetes.io/serviceaccount/ca.crt").await?;
    let client = reqwest::Client::builder()
        .add_root_certificate(reqwest::Certificate::from_pem(&ca)?)
        .timeout(std::time::Duration::from_secs(30))
        .build()?;
    let host = std::env::var("KUBERNETES_SERVICE_HOST")?;
    let endpoint = format!("https://{host}:443/apis/batch/v1/namespaces/{namespace}/jobs");
    // Retry of an unfinished run replaces only its deterministic, terminal Job.
    let previous = client
        .get(format!("{endpoint}/{name}"))
        .bearer_auth(token.trim())
        .send()
        .await?;
    if previous.status().is_success() {
        let job: serde_json::Value = previous.json().await?;
        ensure!(
            job["metadata"]["labels"]["sam-run-id"] == id.to_string(),
            "Existing Job identity does not match run"
        );
        let terminal = job["status"]["conditions"].as_array().is_some_and(|a| {
            a.iter().any(|v| {
                v["status"] == "True" && (v["type"] == "Complete" || v["type"] == "Failed")
            })
        });
        if !terminal {
            return Ok(());
        }
        let response=client.delete(format!("{endpoint}/{name}")).bearer_auth(token.trim()).json(&json!({"propagationPolicy":"Foreground","preconditions":{"uid":job["metadata"]["uid"]}})).send().await?;
        ensure!(
            response.status().is_success(),
            "Cannot replace terminal collector Job"
        );
        for _ in 0..30 {
            if client
                .get(format!("{endpoint}/{name}"))
                .bearer_auth(token.trim())
                .send()
                .await?
                .status()
                .as_u16()
                == 404
            {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_secs(1)).await;
        }
    } else {
        ensure!(
            previous.status().as_u16() == 404,
            "Cannot inspect collector Job: HTTP {}",
            previous.status()
        );
    }
    let mut job = template(id, args, tenant)?;
    if binary {
        binary_resources(&mut job);
    }
    let response = client
        .post(endpoint)
        .bearer_auth(token.trim())
        .json(&job)
        .send()
        .await?;
    ensure!(
        response.status().is_success(),
        "Collector Job creation returned HTTP {}",
        response.status()
    );
    Ok(())
}

fn binary_resources(job: &mut serde_json::Value) {
    let container = &mut job["spec"]["template"]["spec"]["containers"][0];
    container["resources"] =
        json!({"requests":{"cpu":"2","memory":"2Gi"},"limits":{"cpu":"4","memory":"8Gi"}});
    container["env"]
        .as_array_mut()
        .unwrap()
        .push(json!({"name":"BINARY_PUBLICATION_WORKERS","value":"4"}));
}

pub fn template(id: Uuid, args: Vec<String>, tenant: Option<&str>) -> Result<serde_json::Value> {
    let image = std::env::var("DELTA_JOB_IMAGE")?;
    template_image(id, args, tenant, image)
}
fn template_image(
    id: Uuid,
    args: Vec<String>,
    tenant: Option<&str>,
    image: String,
) -> Result<serde_json::Value> {
    let supervised = args.first().is_some_and(|arg| arg == "delta-worker");
    let namespace = "software-asset-manager";
    let name = format!("sam-delta-{}", id.simple());
    let labels = json!({"app.kubernetes.io/name":"software-asset-manager-collector","azure.workload.identity/use":"true","sam-run-id":id.to_string()});
    let mut job = json!({"apiVersion":"batch/v1","kind":"Job","metadata":{"name":name,"namespace":namespace,"labels":labels},"spec":{
        "backoffLimit":0,"ttlSecondsAfterFinished":86400,
        "template":{"metadata":{"labels":labels},"spec":{
            "restartPolicy":"Never","serviceAccountName":"software-asset-manager-entra-collector",
            "securityContext":{"runAsNonRoot":true,"runAsUser":10001,"runAsGroup":10001,"fsGroup":10001,"seccompProfile":{"type":"RuntimeDefault"}},
            "volumes":[{"name":"delta","persistentVolumeClaim":{"claimName":"software-asset-manager-delta"}},{"name":"exchange-temp","emptyDir":{"medium":"Memory","sizeLimit":"256Mi"}}],
            "containers":[{"name":"collector","image":image,"args":args,
                "env":[{"name":"DATABASE_URL","valueFrom":{"secretKeyRef":{"name":"software-asset-manager-runtime","key":"DATABASE_URL"}}},{"name":"APP_ENV","value":"production"},{"name":"DELTA_DIRECTORY","value":"/delta"}],
                "volumeMounts":[{"name":"delta","mountPath":"/delta"},{"name":"exchange-temp","mountPath":"/tmp"}],
                "securityContext":{"allowPrivilegeEscalation":false,"readOnlyRootFilesystem":true,"capabilities":{"drop":["ALL"]}},
                "resources":{"requests":{"cpu":"250m","memory":"512Mi"},"limits":{"cpu":"2","memory":"4Gi"}}
            }]
        }}}
    });
    if supervised {
        job["spec"]["template"]["spec"]["containers"][0]["livenessProbe"] = json!({
            "exec":{"command":["sh","-c","test -s /tmp/collector-heartbeat && test $(($(date +%s)-$(cat /tmp/collector-heartbeat))) -lt 120"]},
            "initialDelaySeconds":180,"periodSeconds":30,"timeoutSeconds":5,"failureThreshold":3
        });
    }
    job["spec"]["template"]["spec"]["containers"][0]["env"].as_array_mut().unwrap().push(json!({"name":"COLLECTION_CONCURRENCY","value":crate::collection_schedule::limit().to_string()}));
    if let Some(code) = tenant {
        job["spec"]["template"]["spec"]["containers"][0]["env"]
            .as_array_mut()
            .unwrap()
            .push(json!({"name":"SAM_TENANT_CODE","value":code}));
    }
    Ok(job)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    #[ignore = "requires disposable PostgreSQL"]
    async fn recovery_fences_workers_preserves_progress_and_limits_retries() -> Result<()> {
        crate::schema_bootstrap::test_database(|pool| async move {
            sqlx::query(&crate::tenants::sql("CREATE SCHEMA collection")).execute(&pool).await?;
            crate::schema_bootstrap::run_migrations(&pool).await?;
            let id=Uuid::new_v4();
            sqlx::query(&crate::tenants::sql("INSERT INTO collection.runs(id,actor,sources,status,processed,total) VALUES($1,'fixture','[\"access\"]','Running',30,31)"))
                .bind(id).execute(&pool).await?;
            for attempt in 0..4 {
                let observed=sqlx::query_scalar(&crate::tenants::sql("SELECT updated_at FROM collection.runs WHERE id=$1")).bind(id).fetch_one(&pool).await?;
                let mut fence=pool.begin().await?;
                assert!(crate::collection_schedule::run_lock(&mut fence,id).await?);
                assert!(!queue_recovery(&pool,id,observed).await?,"A live writer must prevent recovery");
                fence.rollback().await?;
                assert_eq!(queue_recovery(&pool,id,observed).await?,attempt<3);
                assert!(!queue_recovery(&pool,id,observed).await?,"Repeated observation cannot queue twice");
                let progress:(i64,i64)=sqlx::query_as(&crate::tenants::sql("SELECT processed,total FROM collection.runs WHERE id=$1")).bind(id).fetch_one(&pool).await?;
                assert_eq!(progress,(30,31));
            }
            Ok(())
        }).await
    }
    #[test]
    fn binary_has_dedicated_capacity_and_no_wall_clock_cutoff() {
        let mut job = template_image(
            Uuid::new_v4(),
            vec!["delta-worker".into()],
            None,
            "fixture-image".into(),
        )
        .unwrap();
        assert!(job["spec"].get("activeDeadlineSeconds").is_none());
        binary_resources(&mut job);
        assert_eq!(
            job["spec"]["template"]["spec"]["containers"][0]["resources"]["requests"]["cpu"],
            "2"
        );
        assert!(job["spec"]["template"]["spec"]["containers"][0]["env"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v["name"] == "BINARY_PUBLICATION_WORKERS" && v["value"] == "4"));
    }
    #[test]
    fn terminal_job_evidence_is_required_and_oom_is_owner_scoped() {
        let id = Uuid::new_v4();
        let mut job = json!({"metadata":{"name":format!("sam-delta-{}",id.simple()),"uid":"current-job","labels":{"sam-run-id":id.to_string(),"app.kubernetes.io/name":"software-asset-manager-collector"}},"status":{}});
        assert!(!failed_job(id, &job));
        job["status"] =
            json!({"failed":1,"active":1,"conditions":[{"type":"Failed","status":"True"}]});
        assert!(!failed_job(id, &job));
        job["status"]["active"] = json!(0);
        assert!(failed_job(id, &job));
        assert!(!failed_job(Uuid::new_v4(), &job));
        let before = chrono::DateTime::parse_from_rfc3339("2026-11-06T23:06:00Z")
            .unwrap()
            .with_timezone(&chrono::Utc);
        assert!(!failure_after_observation(&job, before));
        job["status"]["conditions"][0]["lastTransitionTime"] = json!("2026-11-06T23:07:00Z");
        assert!(failure_after_observation(&job, before));
        assert!(!failure_after_observation(
            &job,
            before + chrono::Duration::minutes(2)
        ));
        let mut pods = json!({"items":[{"metadata":{"ownerReferences":[{"kind":"Job","uid":"old-job"}]},"status":{"containerStatuses":[{"name":"collector","state":{"terminated":{"reason":"OOMKilled"}}}]}}]});
        assert!(!failure_message(&job, &pods).contains("OOMKilled"));
        pods["items"][0]["status"]["containerStatuses"][0]["state"]["terminated"]["exitCode"] =
            json!(75);
        assert!(
            !watchdog_failure(&job, &pods),
            "A previous Job cannot authorize recovery"
        );
        pods["items"][0]["metadata"]["ownerReferences"][0]["uid"] = json!("current-job");
        assert!(failure_message(&job, &pods).contains("out of memory"));
        assert!(watchdog_failure(&job, &pods));
        pods["items"][0]["status"]["containerStatuses"][0]["state"]["terminated"]["exitCode"] =
            json!(137);
        assert!(
            !watchdog_failure(&job, &pods),
            "OOM must not automatically retry"
        );
        job["status"]["conditions"][0]["reason"] = json!("DeadlineExceeded");
        assert!(failure_message(&job, &serde_json::Value::Null).contains("deadline"));
        job["status"]["conditions"][0]["type"] = json!("Complete");
        assert!(!failed_job(id, &job));
    }

    #[tokio::test]
    #[ignore = "requires isolated SAM_COLLECTOR_TEST_DATABASE_URL"]
    async fn terminal_failure_preserves_evidence_and_rejects_stale_observations() -> Result<()> {
        let pool =
            sqlx::PgPool::connect(&std::env::var("SAM_COLLECTOR_TEST_DATABASE_URL")?).await?;
        let id = Uuid::new_v4();
        sqlx::query(&crate::tenants::sql("INSERT INTO collection.runs(id,status,stage,sources,source_id,actor,processed,total) VALUES($1,'Running','Hydrating','[\"defender_endpoint\"]','defender_endpoint','fixture',22,30)"))
            .bind(id).execute(&pool).await?;
        let observed = sqlx::query_scalar(&crate::tenants::sql(
            "SELECT updated_at FROM collection.runs WHERE id=$1",
        ))
        .bind(id)
        .fetch_one(&pool)
        .await?;
        let mut lock = pool.begin().await?;
        assert!(crate::collection_schedule::run_lock(&mut lock, id).await?);
        assert!(!record_failure(&pool, id, observed, "fixture").await?);
        lock.rollback().await?;
        assert!(
            record_failure(
                &pool,
                id,
                observed,
                "Collector stopped: out of memory. Saved successful partitions retained."
            )
            .await?
        );
        assert!(!record_failure(&pool, id, observed, "duplicate").await?);
        let state: (String, i64, i64) = sqlx::query_as(&crate::tenants::sql(
            "SELECT status,processed,total FROM collection.runs WHERE id=$1",
        ))
        .bind(id)
        .fetch_one(&pool)
        .await?;
        assert_eq!(state, ("Failed".into(), 22, 30));
        let events: i64 = sqlx::query_scalar(&crate::tenants::sql(
            "SELECT count(*) FROM collection.events WHERE run_id=$1",
        ))
        .bind(id)
        .fetch_one(&pool)
        .await?;
        assert_eq!(events, 1);
        sqlx::query(&crate::tenants::sql(
            "UPDATE collection.runs SET status='Running',updated_at=now() WHERE id=$1",
        ))
        .bind(id)
        .execute(&pool)
        .await?;
        assert!(!record_failure(&pool, id, observed, "stale").await?);
        sqlx::query(&crate::tenants::sql(
            "UPDATE collection.runs SET status='Succeeded' WHERE id=$1",
        ))
        .bind(id)
        .execute(&pool)
        .await?;
        let observed = sqlx::query_scalar(&crate::tenants::sql(
            "SELECT updated_at FROM collection.runs WHERE id=$1",
        ))
        .bind(id)
        .fetch_one(&pool)
        .await?;
        assert!(!record_failure(&pool, id, observed, "completed").await?);
        sqlx::query(&crate::tenants::sql(
            "DELETE FROM collection.events WHERE run_id=$1",
        ))
        .bind(id)
        .execute(&pool)
        .await?;
        sqlx::query(&crate::tenants::sql(
            "DELETE FROM collection.runs WHERE id=$1",
        ))
        .bind(id)
        .execute(&pool)
        .await?;
        Ok(())
    }
}

//! User-delegated, read-only SharePoint browsing. Tokens are never persisted.
use crate::{ApiError, ApiResult, App};
use axum::{
    extract::State,
    http::{HeaderMap, StatusCode},
    Json,
};
use serde::Deserialize;
use serde_json::{json, Value};
use std::time::Duration;

pub const MAX_WORKBOOK: usize = 20 * 1024 * 1024;
fn failure(status: StatusCode, message: &str) -> ApiError {
    ApiError(status, message.into())
}
pub async fn config(State(app): State<App>, headers: HeaderMap) -> ApiResult<Json<Value>> {
    let user = crate::permissions::require(&app, &headers, "collection.read").await?;
    let client = std::env::var("SAM_SHAREPOINT_CLIENT_ID")
        .ok()
        .filter(|s| uuid::Uuid::parse_str(s).is_ok());
    let tenant = std::env::var("SAM_SHAREPOINT_TENANT_ID")
        .ok()
        .filter(|s| uuid::Uuid::parse_str(s).is_ok());
    Ok(Json(
        json!({"configured":client.is_some()&&tenant.is_some(),"client_id":client,"tenant_id":tenant,"login_hint":user.name,"scopes":"https://graph.microsoft.com/User.Read https://graph.microsoft.com/Sites.Read.All","redirect_path":"/service/sharepoint-callback.html"}),
    ))
}
pub struct Delegated {
    client: reqwest::Client,
    token: String,
}
impl Delegated {
    pub async fn new(app: &App, headers: &HeaderMap) -> ApiResult<Self> {
        let user = crate::ingestion_setup::admin(app, headers)?;
        let token = crate::header_text(headers, "x-sam-sharepoint-token");
        if token.is_empty() || token.len() > 16000 {
            return Err(failure(
                StatusCode::UNAUTHORIZED,
                "Connect to SharePoint with your own account.",
            ));
        }
        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(45))
            .build()
            .map_err(|_| failure(StatusCode::BAD_GATEWAY, "SharePoint client unavailable."))?;
        let this = Self {
            client,
            token: token.into(),
        };
        let me = this
            .get("https://graph.microsoft.com/v1.0/me?$select=id,mail,userPrincipalName")
            .await?;
        if !["mail", "userPrincipalName"].iter().any(|k| {
            me[k]
                .as_str()
                .is_some_and(|s| s.eq_ignore_ascii_case(&user.name))
        }) {
            return Err(failure(
                StatusCode::FORBIDDEN,
                "Use the same Microsoft account that is signed in to this portal.",
            ));
        }
        Ok(this)
    }
    async fn get(&self, url: &str) -> ApiResult<Value> {
        let url = test_transport(url).map_err(crate::ingestion_setup::error)?;
        let response = self
            .client
            .get(url)
            .bearer_auth(&self.token)
            .send()
            .await
            .map_err(|_| {
                failure(
                    StatusCode::BAD_GATEWAY,
                    "SharePoint request could not complete.",
                )
            })?;
        if !response.status().is_success() {
            if response.status() == StatusCode::NOT_FOUND {
                return Err(failure(StatusCode::BAD_GATEWAY, "SharePoint could not find this site or workbook (HTTP 404). Check the URL and that your signed-in account can open it."));
            }
            return Err(failure(
                if response.status().as_u16() == 401 {
                    StatusCode::UNAUTHORIZED
                } else {
                    StatusCode::BAD_GATEWAY
                },
                &format!(
                    "SharePoint returned HTTP {}. Check access or reconnect.",
                    response.status().as_u16()
                ),
            ));
        }
        response
            .json()
            .await
            .map_err(|_| failure(StatusCode::BAD_GATEWAY, "Invalid SharePoint response."))
    }
    pub async fn workbook(
        &self,
        drive: &str,
        item: &str,
        etag: &str,
    ) -> ApiResult<(Vec<u8>, Value)> {
        let url = path(&["drives", drive, "items", item])?;
        let metadata = self.get(url.as_str()).await?;
        if !metadata["name"]
            .as_str()
            .is_some_and(|s| s.to_lowercase().ends_with(".xlsx"))
            || metadata["file"].is_null()
        {
            return Err(crate::invalid("Select an XLSX workbook."));
        }
        if metadata["eTag"].as_str() != Some(etag) {
            return Err(failure(
                StatusCode::CONFLICT,
                "The workbook changed. Browse and select its current version.",
            ));
        }
        if metadata["size"]
            .as_u64()
            .is_none_or(|n| n > MAX_WORKBOOK as u64)
        {
            return Err(crate::invalid("Workbook exceeds the 20 MB limit."));
        }
        let download = metadata["@microsoft.graph.downloadUrl"]
            .as_str()
            .ok_or_else(|| {
                failure(
                    StatusCode::BAD_GATEWAY,
                    "SharePoint did not provide workbook content.",
                )
            })?;
        let download = reqwest::Url::parse(download)
            .map_err(|_| crate::invalid("Invalid workbook download URL."))?;
        if download.scheme() != "https"
            || !download
                .host_str()
                .is_some_and(|s| s.ends_with(".sharepoint.com"))
            || !download.username().is_empty()
            || download.password().is_some()
            || download.port_or_known_default() != Some(443)
        {
            return Err(crate::invalid(
                "Workbook content must be hosted by SharePoint over HTTPS.",
            ));
        }
        // Preauthenticated file URL: never forward the Graph bearer token.
        let mut response = self
            .client
            .get(test_transport(download.as_str()).map_err(crate::ingestion_setup::error)?)
            .send()
            .await
            .map_err(|_| failure(StatusCode::BAD_GATEWAY, "Workbook download failed."))?;
        if !response.status().is_success() {
            return Err(failure(
                StatusCode::BAD_GATEWAY,
                "Workbook download failed; select the file again.",
            ));
        }
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(|_| {
            failure(
                StatusCode::BAD_GATEWAY,
                "Workbook download was interrupted.",
            )
        })? {
            if bytes.len() + chunk.len() > MAX_WORKBOOK {
                return Err(crate::invalid("Workbook exceeds the 20 MB limit."));
            }
            bytes.extend_from_slice(&chunk);
        }
        let after = self.get(url.as_str()).await?;
        if after["eTag"] != metadata["eTag"] {
            return Err(failure(
                StatusCode::CONFLICT,
                "Workbook changed during download. Select it again.",
            ));
        }
        let provenance = json!({"drive_id":drive,"item_id":item,"name":metadata["name"],"etag":metadata["eTag"],"web_url":metadata["webUrl"],"modified_at":metadata["lastModifiedDateTime"],"size":bytes.len()});
        Ok((bytes, provenance))
    }
}
fn path(parts: &[&str]) -> ApiResult<reqwest::Url> {
    if parts
        .iter()
        .any(|p| p.len() > 1024 || p.is_empty() || *p == "." || *p == "..")
    {
        return Err(crate::invalid("Invalid SharePoint selection."));
    }
    let mut url = reqwest::Url::parse("https://graph.microsoft.com/v1.0/").unwrap();
    url.path_segments_mut()
        .unwrap()
        .pop_if_empty()
        .extend(parts);
    Ok(url)
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Browse {
    action: String,
    query: Option<String>,
    site: Option<String>,
    drive: Option<String>,
    item: Option<String>,
    next: Option<String>,
}
fn sharepoint_url(value: &str) -> ApiResult<reqwest::Url> {
    let url = reqwest::Url::parse(value.trim())
        .map_err(|_| crate::invalid("Enter a SharePoint site or XLSX workbook URL."))?;
    if value.len() > 4096
        || url.scheme() != "https"
        || !url
            .host_str()
            .is_some_and(|h| h.ends_with(".sharepoint.com"))
        || !url.username().is_empty()
        || url.password().is_some()
        || url.port_or_known_default() != Some(443)
    {
        return Err(crate::invalid(
            "Enter an HTTPS SharePoint site or XLSX workbook URL.",
        ));
    }
    Ok(url)
}
fn site_lookup(site: &reqwest::Url) -> ApiResult<reqwest::Url> {
    let mut url = path(&["sites"])?;
    url.set_path(&format!(
        "/v1.0/sites/{}:{}",
        site.host_str().unwrap(),
        site.path()
    ));
    Ok(url)
}
fn decoded_segments(url: &reqwest::Url) -> ApiResult<Vec<String>> {
    url.path_segments()
        .unwrap()
        .filter(|s| !s.is_empty())
        .map(|s| {
            let value = crate::decode_url_component(s)
                .map_err(|_| crate::invalid("Invalid SharePoint URL encoding."))?;
            if value.contains(['/', '\\']) || value == "." || value == ".." {
                return Err(crate::invalid("Invalid SharePoint path."));
            }
            Ok(value)
        })
        .collect()
}
fn relative_workbook(
    file: &reqwest::Url,
    library: &reqwest::Url,
) -> ApiResult<Option<Vec<String>>> {
    if file.host_str() != library.host_str() {
        return Ok(None);
    }
    let file = decoded_segments(file)?;
    let library = decoded_segments(library)?;
    Ok((file.len() > library.len()
        && file
            .iter()
            .zip(&library)
            .all(|(a, b)| a.eq_ignore_ascii_case(b)))
    .then(|| file[library.len()..].to_vec()))
}
fn next_page(value: &str, current: &reqwest::Url) -> ApiResult<reqwest::Url> {
    let url = reqwest::Url::parse(value).map_err(|_| crate::invalid("Invalid next page."))?;
    if url.scheme() != "https"
        || url.host_str() != Some("graph.microsoft.com")
        || url.path() != current.path()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.port_or_known_default() != Some(443)
    {
        return Err(crate::invalid(
            "Next page must belong to the same SharePoint query.",
        ));
    }
    Ok(url)
}
fn picker_item(v: &Value) -> Value {
    json!({"id":v["id"],"name":v["name"],"displayName":v["displayName"],"webUrl":v["webUrl"],"folder":!v["folder"].is_null(),"file":!v["file"].is_null(),"etag":v["eTag"],"size":v["size"],"modified_at":v["lastModifiedDateTime"]})
}
async fn resolve_workbook(graph: &Delegated, file: &reqwest::Url) -> ApiResult<Value> {
    let parts = decoded_segments(file)?;
    let site_parts = if parts
        .first()
        .is_some_and(|p| p.eq_ignore_ascii_case("sites") || p.eq_ignore_ascii_case("teams"))
    {
        2
    } else {
        0
    };
    if parts.len() <= site_parts {
        return Err(crate::invalid("Enter the workbook's full XLSX URL."));
    }
    let mut site = file.clone();
    site.set_query(None);
    site.set_fragment(None);
    site.path_segments_mut()
        .unwrap()
        .clear()
        .extend(&parts[..site_parts]);
    let found = graph.get(site_lookup(&site)?.as_str()).await?;
    let site_id = found["id"].as_str().ok_or_else(|| {
        failure(
            StatusCode::BAD_GATEWAY,
            "SharePoint returned no site identity.",
        )
    })?;
    let mut listing = path(&["sites", site_id, "drives"])?;
    listing.query_pairs_mut().append_pair("$top", "50");
    let mut selected = None;
    for page in 0..10 {
        let data = graph.get(listing.as_str()).await?;
        let drives = data["value"].as_array().ok_or_else(|| {
            failure(
                StatusCode::BAD_GATEWAY,
                "Invalid SharePoint library listing.",
            )
        })?;
        for drive in drives {
            let Some(web_url) = drive["webUrl"].as_str() else {
                continue;
            };
            let library = sharepoint_url(web_url)?;
            if let Some(relative) = relative_workbook(file, &library)? {
                let id = drive["id"].as_str().ok_or_else(|| {
                    failure(
                        StatusCode::BAD_GATEWAY,
                        "SharePoint returned no library identity.",
                    )
                })?;
                if selected.is_some() {
                    return Err(crate::invalid(
                        "Multiple libraries match this URL. Browse from the site instead.",
                    ));
                }
                selected = Some((id.to_owned(), relative));
            }
        }
        let Some(next) = data["@odata.nextLink"].as_str() else {
            break;
        };
        if page == 9 {
            return Err(crate::invalid(
                "Too many libraries to resolve this URL. Browse from the site instead.",
            ));
        }
        listing = next_page(next, &listing)?;
    }
    let (drive,relative) = selected.ok_or_else(|| crate::invalid("No accessible document library matches this workbook URL. Enter the site URL and browse to the workbook."))?;
    let mut item_url = path(&["drives", &drive, "root:"])?;
    item_url.path_segments_mut().unwrap().extend(&relative);
    let item = graph.get(item_url.as_str()).await?;
    if item["file"].is_null()
        || !item["name"]
            .as_str()
            .is_some_and(|n| n.to_lowercase().ends_with(".xlsx"))
    {
        return Err(crate::invalid("The link must identify an XLSX workbook."));
    }
    let mut item = picker_item(&item);
    item["drive_id"] = json!(drive);
    Ok(json!({"items":[item],"next":null}))
}
pub async fn browse(
    State(app): State<App>,
    headers: HeaderMap,
    Json(input): Json<Browse>,
) -> ApiResult<Json<Value>> {
    let graph = Delegated::new(&app, &headers).await?;
    let mut url = match input.action.as_str() {
        "sites" => {
            let mut u = path(&["sites"])?;
            let q = input.query.as_deref().unwrap_or("").trim();
            if q.is_empty() || q.len() > 200 {
                return Err(crate::invalid("Enter a site name to search."));
            }
            u.query_pairs_mut().append_pair("search", q);
            u
        }
        "site" => {
            let site = sharepoint_url(input.site.as_deref().unwrap_or(""))?;
            if site.path().to_lowercase().ends_with(".xlsx") {
                if input.next.is_some() {
                    return Err(crate::invalid("A workbook URL has no next page."));
                }
                return Ok(Json(resolve_workbook(&graph, &site).await?));
            }
            site_lookup(&site)?
        }
        "item" => {
            if input.next.is_some() {
                return Err(crate::invalid("A saved workbook has no next page."));
            }
            let drive = input.drive.as_deref().unwrap_or("");
            let url = path(&[
                "drives",
                drive,
                "items",
                input.item.as_deref().unwrap_or(""),
            ])?;
            let data = graph.get(url.as_str()).await?;
            if data["file"].is_null()
                || !data["name"]
                    .as_str()
                    .is_some_and(|name| name.to_lowercase().ends_with(".xlsx"))
            {
                return Err(crate::invalid("The saved item must be an XLSX workbook."));
            }
            let mut item = picker_item(&data);
            item["drive_id"] = json!(drive);
            return Ok(Json(json!({"items":[item],"next":null})));
        }
        "drives" => path(&["sites", input.site.as_deref().unwrap_or(""), "drives"])?,
        "children" => match input.item.as_deref() {
            Some(item) => path(&[
                "drives",
                input.drive.as_deref().unwrap_or(""),
                "items",
                item,
                "children",
            ])?,
            None => path(&[
                "drives",
                input.drive.as_deref().unwrap_or(""),
                "root",
                "children",
            ])?,
        },
        _ => return Err(crate::invalid("Unsupported browse action.")),
    };
    if let Some(next) = input.next {
        url = next_page(&next, &url)?;
    } else if input.action != "site" {
        url.query_pairs_mut().append_pair("$top", "50");
    }
    let data = graph.get(url.as_str()).await?;
    let values = if input.action == "site" {
        vec![data.clone()]
    } else {
        data["value"]
            .as_array()
            .cloned()
            .ok_or_else(|| failure(StatusCode::BAD_GATEWAY, "Invalid SharePoint listing."))?
    };
    let values = values.iter().map(picker_item).collect::<Vec<_>>();
    Ok(Json(json!({"items":values,"next":data["@odata.nextLink"]})))
}

// Explicit local fixture transport; forbidden in production and never used by the UI.
fn test_transport(url: &str) -> anyhow::Result<String> {
    match crate::ingestion_setup::fixture_endpoint("SAM_SHAREPOINT_TEST_URL")? {
        Some(base) => {
            let source = reqwest::Url::parse(url)?;
            Ok(format!(
                "{}{}{}",
                base.trim_end_matches('/'),
                source.path(),
                source.query().map(|q| format!("?{q}")).unwrap_or_default()
            ))
        }
        None => Ok(url.to_owned()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn workbook_paths_preserve_encoded_names() {
        let file=sharepoint_url("https://fixture.sharepoint.com/sites/portfolio/Shared%20Documents/Folder%20%231/April%20%2B%20May.xlsx?web=1").unwrap();
        let library =
            sharepoint_url("https://fixture.sharepoint.com/sites/portfolio/Shared Documents")
                .unwrap();
        let relative = relative_workbook(&file, &library).unwrap().unwrap();
        assert_eq!(relative, vec!["Folder #1", "April + May.xlsx"]);
        let mut url = path(&["drives", "drive-one", "root:"]).unwrap();
        url.path_segments_mut().unwrap().extend(relative);
        assert_eq!(url.as_str(),"https://graph.microsoft.com/v1.0/drives/drive-one/root:/Folder%20%231/April%20+%20May.xlsx");
        assert!(url.query().is_none());
    }
    #[test]
    fn library_match_requires_host_and_path_boundary() {
        let file =
            sharepoint_url("https://fixture.sharepoint.com/sites/portfolio/Documents2/file.xlsx")
                .unwrap();
        for value in [
            "https://fixture.sharepoint.com/sites/portfolio/Documents",
            "https://other.sharepoint.com/sites/portfolio/Documents2",
        ] {
            assert!(relative_workbook(&file, &sharepoint_url(value).unwrap())
                .unwrap()
                .is_none());
        }
    }
    #[test]
    fn reject_untrusted_urls_and_cross_query_pagination() {
        for value in [
            "http://fixture.sharepoint.com/sites/p",
            "https://fixture.sharepoint.com.evil.invalid/sites/p",
            "https://user@fixture.sharepoint.com/sites/p",
            "https://fixture.sharepoint.com:444/sites/p",
        ] {
            assert!(sharepoint_url(value).is_err());
        }
        let current = path(&["sites", "site-one", "drives"]).unwrap();
        assert!(next_page(
            "https://graph.microsoft.com/v1.0/sites/site-one/drives?$skiptoken=two",
            &current
        )
        .is_ok());
        assert!(next_page("https://evil.invalid/v1.0/sites/site-one/drives", &current).is_err());
        assert!(next_page("https://graph.microsoft.com/v1.0/users", &current).is_err());
    }
}

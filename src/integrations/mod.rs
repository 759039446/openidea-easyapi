//! Apifox and YApi uploads.
//!
//! The Apifox token is sent as `Authorization: Bearer {{secret:apifox-token}}`.
//! OpenIDEA fills that placeholder from the keychain, so this code never reads
//! the token. YApi's import API reads the token from the form body, and
//! OpenIDEA only substitutes secrets in headers. The upload therefore asks for
//! the token each time, stores what was typed, and puts that same value in the
//! form. It is not written to config, logs, or the command result.

use openidea_plugin::{Error, HttpRequest, host};

use crate::model::ApiFile;

const APIFOX_VERSION: &str = "2024-03-28";

pub fn upload_apifox(api: &ApiFile, project_id: &str, overwrite: &str) -> Result<String, Error> {
    upload_apifox_with(api, project_id, overwrite, "apifox-token")
}

pub fn upload_apifox_with(
    api: &ApiFile,
    project_id: &str,
    overwrite: &str,
    secret_name: &str,
) -> Result<String, Error> {
    if project_id.is_empty() {
        return Err(
            "Set apifox.projectId in .easy-api.yaml or the apifoxProjectId setting.".into(),
        );
    }
    crate::config::check_project_id(project_id)?;
    require_secret(secret_name)?;
    if !host::secret_is_set(secret_name) {
        let Some(token) = host::input("Apifox access token", None)? else {
            return Ok(String::new());
        };
        if token.is_empty() {
            return Err("Apifox access token is empty.".into());
        }
        host::secret_set(secret_name, &token)?;
    }
    let document = crate::export::openapi_json(api);
    let behavior = apifox_behavior(overwrite);
    let body = serde_json::json!({
        "input": document,
        "options": {
            "endpointOverwriteBehavior": behavior,
            "schemaOverwriteBehavior": behavior,
        }
    });
    let request = HttpRequest::post(
        &format!("https://api.apifox.com/v1/projects/{project_id}/import-openapi"),
        body.to_string(),
    )
    .header("Content-Type", "application/json")
    .header("X-Apifox-Api-Version", APIFOX_VERSION)
    .header(
        "Authorization",
        &format!("Bearer {{{{secret:{secret_name}}}}}"),
    );
    let response = fetch_once(&request, behavior != "KEEP_EXISTING")?;
    let mut message = interpret_upload("Apifox", response.status, &response.text())?;
    if behavior == "KEEP_EXISTING" {
        message.push_str(" Apifox KEEP_EXISTING leaves existing endpoints in place. The response does not list which endpoints were skipped.");
    }
    if let Some(counters) = crate::present::upload_counters(&response.text()) {
        message.push(' ');
        message.push_str(&counters);
    }
    remember_link(
        api,
        &response.text(),
        &body.to_string(),
        &["https://app.apifox.com"],
    );
    Ok(message)
}

pub fn upload_yapi(api: &ApiFile, server: &str, merge: &str) -> Result<String, Error> {
    upload_yapi_with(api, server, merge, "yapi-token")
}

pub fn upload_yapi_with(
    api: &ApiFile,
    server: &str,
    merge: &str,
    secret_name: &str,
) -> Result<String, Error> {
    upload_yapi_with_token(api, server, merge, secret_name, None)
}

pub fn upload_yapi_with_token(
    api: &ApiFile,
    server: &str,
    merge: &str,
    secret_name: &str,
    preset_token: Option<&str>,
) -> Result<String, Error> {
    if server.is_empty() {
        return Err("Set yapi.server in .easy-api.yaml or the yapiServer setting.".into());
    }
    crate::config::check_http_base("yapi.server", server.trim())?;
    let token = match preset_token
        .map(str::trim)
        .filter(|token| !token.is_empty())
    {
        Some(token) => token.to_owned(),
        None => {
            require_secret(secret_name)?;
            let Some(token) = host::input("YApi project token", None)? else {
                return Ok(String::new());
            };
            if token.is_empty() {
                return Err("YApi project token is empty.".into());
            }
            host::secret_set(secret_name, &token)?;
            token
        }
    };
    let merge = yapi_merge_value(merge);
    let document = crate::export::openapi_json(api);
    let form = form_encode(&[
        ("type", "swagger"),
        ("merge", merge),
        ("token", &token),
        ("json", &document),
    ]);
    let url = format!("{}/api/open/import_data", server.trim_end_matches('/'));
    let response = fetch_once(
        &HttpRequest::post(&url, form).header("Content-Type", "application/x-www-form-urlencoded"),
        merge != "normal",
    )?;
    let mut message = interpret_upload("YApi", response.status, &response.text())?;
    if merge == "normal" {
        message.push_str(" YApi merge=normal does not import endpoints that already exist. The response is for the whole batch.");
    }
    if let Some(counters) = crate::present::upload_counters(&response.text()) {
        message.push(' ');
        message.push_str(&counters);
    } else {
        message.push_str(" YApi did not return per-endpoint counts.");
    }
    remember_link(api, &response.text(), &document, &[server.trim()]);
    Ok(message)
}

fn fetch_once(request: &HttpRequest, retry: bool) -> Result<openidea_plugin::HttpResponse, Error> {
    let response = host::fetch(request)?;
    if retry && matches!(response.status, 429 | 502 | 503 | 504) {
        return host::fetch(request);
    }
    Ok(response)
}

fn require_secret(name: &str) -> Result<(), Error> {
    if crate::config::declared_secret(name) {
        Ok(())
    } else {
        Err(format!(
            "token-ref `{name}` is not a declared secret. Declared names: {}.",
            crate::config::DECLARED_SECRETS.join(", ")
        )
        .into())
    }
}

pub fn apifox_behavior(strategy: &str) -> &str {
    match strategy {
        "overwrite" | "OVERWRITE_EXISTING" => "OVERWRITE_EXISTING",
        "create-only" | "KEEP_EXISTING" => "KEEP_EXISTING",
        // Unknown values become smart-merge. Config parse rejects them first.
        _ => "AUTO_MERGE",
    }
}

pub fn yapi_merge_value(strategy: &str) -> &str {
    match strategy {
        "overwrite" | "merge" => "merge",
        "create-only" | "normal" => "normal",
        // Unknown values become smart-merge. Config parse rejects them first.
        _ => "good",
    }
}

fn remember_link(api: &ApiFile, body: &str, request_body: &str, allowed_bases: &[&str]) {
    let Some(url) = crate::present::find_returned_url(body, request_body, allowed_bases) else {
        return;
    };
    for operation in &api.operations {
        for (verb, path) in crate::export::blocks(operation) {
            let _ = host::storage::set(&format!("easyapi.link:{} {path}", verb.as_str()), &url);
        }
    }
}

/// HTTP 2xx is not enough. YApi reports failure as `errcode` in a 200 body.
/// Apifox uses `success: false` or an `error` object. Neither response deletes
/// remote endpoints; this function only describes the import result.
pub(crate) fn interpret_upload(name: &str, status: u16, body: &str) -> Result<String, String> {
    if !(200..300).contains(&status) {
        let detail: String = body.chars().take(240).collect();
        return Err(format!("{name} returned {status}: {detail}"));
    }
    if let Ok(value) = serde_json::from_str::<serde_json::Value>(body) {
        if let Some(code) = value.get("errcode").and_then(serde_json::Value::as_i64)
            && code != 0
        {
            let message = value
                .get("errmsg")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("");
            return Err(format!("{name} returned errcode {code}: {message}"));
        }
        if value.get("success").and_then(serde_json::Value::as_bool) == Some(false) {
            let message = value
                .get("message")
                .or_else(|| value.get("errmsg"))
                .and_then(serde_json::Value::as_str)
                .unwrap_or("the import was rejected");
            return Err(format!("{name} rejected the import: {message}"));
        }
        if let Some(error) = value.get("error")
            && !error.is_null()
        {
            let message = error
                .get("message")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("the import was rejected");
            return Err(format!("{name} rejected the import: {message}"));
        }
    }
    Ok(format!("Uploaded to {name} ({status})."))
}

fn form_encode(pairs: &[(&str, &str)]) -> String {
    pairs
        .iter()
        .map(|(key, value)| format!("{}={}", encode(key), encode(value)))
        .collect::<Vec<_>>()
        .join("&")
}

fn encode(text: &str) -> String {
    let mut out = String::new();
    for byte in text.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(byte as char)
            }
            b' ' => out.push('+'),
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::interpret_upload;

    #[test]
    fn a_yapi_business_error_is_not_a_successful_upload() {
        let error = interpret_upload("YApi", 200, r#"{"errcode":40011,"errmsg":"token error"}"#)
            .unwrap_err();
        assert!(error.contains("40011"), "{error}");
        assert!(error.contains("token error"), "{error}");
        assert!(interpret_upload("YApi", 200, r#"{"errcode":0,"errmsg":"ok"}"#).is_ok());
    }

    #[test]
    fn an_apifox_error_object_is_not_a_successful_upload() {
        let error = interpret_upload(
            "Apifox",
            200,
            r#"{"success":false,"message":"project not found"}"#,
        )
        .unwrap_err();
        assert!(error.contains("project not found"), "{error}");
        assert!(interpret_upload("Apifox", 422, "nope").is_err());
        assert!(interpret_upload("Apifox", 200, "{}").is_ok());
    }
}

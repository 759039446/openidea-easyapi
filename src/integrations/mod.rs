//! Apifox and YApi uploads.
//!
//! The Apifox token is sent as `Authorization: Bearer {{secret:apifox-token}}`.
//! OpenIDEA fills that placeholder from the keychain, so this code never reads
//! the token. YApi's import API reads the token from the form body, and
//! OpenIDEA only substitutes secrets in headers. The upload therefore asks for
//! the token each time, stores what was typed, and puts that same value in the
//! form. It is not written to config, logs, or the command result.

use std::collections::BTreeMap;

use openidea_plugin::{Error, HttpRequest, NotificationLevel, host};
use serde_json::{Map, Value, json};

use crate::model::{ApiFile, Operation, ParamIn, Schema, SchemaBody};

const APIFOX_VERSION: &str = "2024-03-28";
const MAX_INLINE_DEPTH: usize = 16;
const UPLOAD_TIMEOUT_MS: u32 = 30_000;

fn with_timeout(mut request: HttpRequest) -> HttpRequest {
    request.timeout_ms = Some(UPLOAD_TIMEOUT_MS);
    request
}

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
    let task = host::begin_task("Uploading to Apifox", true);
    task.report(0, Some(1), Some("Uploading OpenAPI document..."));
    let document = crate::export::openapi_json(api);
    let behavior = apifox_behavior(overwrite);
    let body = serde_json::json!({
        "input": document,
        "options": {
            "endpointOverwriteBehavior": behavior,
            "schemaOverwriteBehavior": behavior,
        }
    });
    let request = with_timeout(
        HttpRequest::post(
            &format!("https://api.apifox.com/v1/projects/{project_id}/import-openapi"),
            body.to_string(),
        )
        .header("Content-Type", "application/json")
        .header("X-Apifox-Api-Version", APIFOX_VERSION)
        .header(
            "Authorization",
            &format!("Bearer {{{{secret:{secret_name}}}}}"),
        ),
    );
    let response = fetch_once(&request, behavior != "KEEP_EXISTING", None, &task)?;
    task.report(1, Some(1), Some("Done"));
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
    let task = host::begin_task("Uploading to YApi", true);
    task.report(0, None, Some("Connecting to YApi..."));
    let merge = yapi_merge_value(merge);
    let base = server.trim().trim_end_matches('/');
    match probe_yapi_project(base, &token, &task)? {
        YapiProbe::Native(project) => upload_yapi_native(api, base, &token, merge, project, &task),
        YapiProbe::FallbackImportData => upload_yapi_import_data(api, base, &token, merge, &task),
    }
}

struct YapiProject {
    id: i64,
    name: String,
    basepath: String,
    cats: BTreeMap<String, i64>,
}

enum YapiProbe {
    Native(YapiProject),
    FallbackImportData,
}

fn probe_yapi_project(base: &str, token: &str, task: &host::Task) -> Result<YapiProbe, Error> {
    let encoded_token = encode(token);
    let url = format!("{base}/api/project/get?token={encoded_token}");
    task.report(0, None, Some("Checking YApi project..."));
    let response = fetch_once(
        &with_timeout(HttpRequest::get(&url)),
        true,
        Some(token),
        task,
    )?;
    if matches!(response.status, 404 | 405) {
        return Ok(YapiProbe::FallbackImportData);
    }
    let body = response.text();
    if !(200..300).contains(&response.status) {
        let detail: String = redact_token(&body, token).chars().take(240).collect();
        return Err(format!("YApi returned {}: {detail}", response.status).into());
    }
    let Ok(value) = serde_json::from_str::<Value>(&body) else {
        return Ok(YapiProbe::FallbackImportData);
    };
    let Some(errcode) = value.get("errcode").and_then(Value::as_i64) else {
        return Ok(YapiProbe::FallbackImportData);
    };
    if errcode != 0 {
        let errmsg = redact_token(
            value.get("errmsg").and_then(Value::as_str).unwrap_or(""),
            token,
        );
        return Err(format!("YApi returned errcode {errcode}: {errmsg}").into());
    }
    let Some(data) = value.get("data") else {
        return Ok(YapiProbe::FallbackImportData);
    };
    let Some(project_id) = data.get("_id").and_then(Value::as_i64) else {
        return Ok(YapiProbe::FallbackImportData);
    };
    let name = data
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_owned();
    let basepath = data
        .get("basepath")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_owned();
    let mut cats = BTreeMap::new();
    if let Some(items) = data.get("cat").and_then(Value::as_array) {
        collect_yapi_cats(items, &mut cats);
    }
    Ok(YapiProbe::Native(YapiProject {
        id: project_id,
        name,
        basepath,
        cats,
    }))
}

fn collect_yapi_cats(items: &[Value], into: &mut BTreeMap<String, i64>) {
    for item in items {
        let Some(name) = item.get("name").and_then(Value::as_str) else {
            continue;
        };
        let Some(id) = item.get("_id").and_then(Value::as_i64) else {
            continue;
        };
        let name = name.trim();
        if !name.is_empty() {
            into.entry(name.to_owned()).or_insert(id);
        }
    }
}

fn load_yapi_cats(
    base: &str,
    project_id: i64,
    token: &str,
    cats: &mut BTreeMap<String, i64>,
    task: &host::Task,
) -> Result<(), Error> {
    if !cats.is_empty() {
        return Ok(());
    }
    let encoded_token = encode(token);
    let menu_url =
        format!("{base}/api/interface/getCatMenu?project_id={project_id}&token={encoded_token}");
    task.report(0, None, Some("Loading YApi categories..."));
    let response = fetch_once(
        &with_timeout(HttpRequest::get(&menu_url)),
        true,
        Some(token),
        task,
    )?;
    if try_parse_yapi_cat_list(&response, cats) {
        return Ok(());
    }
    let list_url =
        format!("{base}/api/interface/list_menu?project_id={project_id}&token={encoded_token}");
    task.report(0, None, Some("Loading YApi category menu..."));
    let fallback = fetch_once(
        &with_timeout(HttpRequest::get(&list_url)),
        true,
        Some(token),
        task,
    )?;
    let _ = try_parse_yapi_cat_list(&fallback, cats);
    Ok(())
}

fn try_parse_yapi_cat_list(
    response: &openidea_plugin::HttpResponse,
    cats: &mut BTreeMap<String, i64>,
) -> bool {
    if !(200..300).contains(&response.status) {
        return false;
    }
    let Ok(value) = serde_json::from_str::<Value>(&response.text()) else {
        return false;
    };
    if value.get("errcode").and_then(Value::as_i64) != Some(0) {
        return false;
    }
    if let Some(items) = value.get("data").and_then(Value::as_array) {
        collect_yapi_cats(items, cats);
    }
    true
}

#[allow(clippy::too_many_arguments)]
fn ensure_yapi_cat(
    base: &str,
    project_id: i64,
    token: &str,
    cat_name: &str,
    cat_desc: &str,
    cats: &mut BTreeMap<String, i64>,
    task: &host::Task,
    done: u32,
    total: u32,
) -> Result<i64, Error> {
    if let Some(&id) = cats.get(cat_name) {
        return Ok(id);
    }
    task.report(
        done,
        Some(total),
        Some(&format!("Creating category {cat_name}...")),
    );
    let body = json!({
        "token": token,
        "project_id": project_id,
        "name": cat_name,
        "desc": cat_desc,
    });
    let url = format!("{base}/api/interface/add_cat");
    let response = fetch_once(
        &with_timeout(
            HttpRequest::post(&url, body.to_string()).header("Content-Type", "application/json"),
        ),
        false,
        Some(token),
        task,
    )?;
    let text = response.text();
    if !(200..300).contains(&response.status) {
        let detail: String = redact_token(&text, token).chars().take(240).collect();
        return Err(format!("YApi add_cat returned {}: {detail}", response.status).into());
    }
    let value: Value = serde_json::from_str(&text)
        .map_err(|_| Error::from("YApi add_cat returned non-JSON response"))?;
    let errcode = value.get("errcode").and_then(Value::as_i64).unwrap_or(-1);
    if errcode != 0 {
        let errmsg = redact_token(
            value.get("errmsg").and_then(Value::as_str).unwrap_or(""),
            token,
        );
        return Err(format!("YApi add_cat returned errcode {errcode}: {errmsg}").into());
    }
    let cat_id = value
        .get("data")
        .and_then(|data| data.get("_id"))
        .and_then(Value::as_i64)
        .ok_or_else(|| Error::from("YApi add_cat did not return a category id"))?;
    cats.insert(cat_name.to_owned(), cat_id);
    Ok(cat_id)
}

fn upload_yapi_native(
    api: &ApiFile,
    base: &str,
    token: &str,
    merge: &str,
    mut project: YapiProject,
    task: &host::Task,
) -> Result<String, Error> {
    load_yapi_cats(base, project.id, token, &mut project.cats, task)?;
    let total: u32 = api
        .operations
        .iter()
        .map(|operation| crate::export::blocks(operation).len() as u32)
        .sum();
    let mut done: u32 = 0;
    let mut cancelled = false;
    let mut created = 0usize;
    let mut saved = 0usize;
    let mut updated = 0usize;
    let mut skipped = 0usize;
    let mut used_cats: Vec<String> = Vec::new();
    let mut endpoints: Vec<String> = Vec::new();

    'outer: for operation in &api.operations {
        if task.is_cancelled() {
            cancelled = true;
            break;
        }
        let cat_name = yapi_category_name(operation);
        let cat_desc = if !operation.class_description.trim().is_empty() {
            operation.class_description.trim()
        } else {
            cat_name.as_str()
        };
        let cat_id = ensure_yapi_cat(
            base,
            project.id,
            token,
            &cat_name,
            cat_desc,
            &mut project.cats,
            task,
            done,
            total,
        )?;
        if !used_cats.iter().any(|existing| existing == &cat_name) {
            used_cats.push(cat_name.clone());
        }
        for (verb, orig_path) in crate::export::blocks(operation) {
            if task.is_cancelled() {
                cancelled = true;
                break 'outer;
            }
            let yapi_path = yapi_interface_path(&orig_path, &project.basepath);
            task.report(
                done,
                Some(total),
                Some(&format!("Uploading {} {yapi_path}", verb.as_str())),
            );
            let mut payload = build_yapi_payload(
                api,
                operation,
                verb.as_str(),
                &yapi_path,
                token,
                project.id,
                cat_id,
            );
            let (endpoint_url, retry) = if merge == "normal" {
                (format!("{base}/api/interface/add"), false)
            } else {
                if let Value::Object(map) = &mut payload {
                    map.insert("dataSync".into(), Value::String(merge.to_owned()));
                }
                (format!("{base}/api/interface/save"), true)
            };
            let succeeded = created + saved + updated;
            let response = match fetch_once(
                &with_timeout(
                    HttpRequest::post(&endpoint_url, payload.to_string())
                        .header("Content-Type", "application/json"),
                ),
                retry,
                Some(token),
                task,
            ) {
                Ok(response) => response,
                Err(err @ (Error::Denied(_) | Error::Cancelled)) => return Err(err),
                Err(err) => {
                    let detail = redact_token(&err.to_string(), token);
                    return Err(format_yapi_endpoint_error(
                        verb.as_str(),
                        &yapi_path,
                        succeeded,
                        &detail,
                    ));
                }
            };
            let text = response.text();
            if !(200..300).contains(&response.status) {
                let detail: String = redact_token(&text, token).chars().take(240).collect();
                return Err(format_yapi_endpoint_error(
                    verb.as_str(),
                    &yapi_path,
                    succeeded,
                    &format!("YApi returned {}: {detail}", response.status),
                ));
            }
            let value: Value = serde_json::from_str(&text).map_err(|_| {
                format_yapi_endpoint_error(
                    verb.as_str(),
                    &yapi_path,
                    succeeded,
                    "YApi returned non-JSON response",
                )
            })?;
            let errcode = value.get("errcode").and_then(Value::as_i64).unwrap_or(-1);
            let errmsg = value.get("errmsg").and_then(Value::as_str).unwrap_or("");
            if merge == "normal"
                && (errcode == 40022 || (errcode != 0 && errmsg.contains("已存在")))
            {
                skipped += 1;
            } else if errcode != 0 {
                let errmsg = redact_token(errmsg, token);
                return Err(format_yapi_endpoint_error(
                    verb.as_str(),
                    &yapi_path,
                    succeeded,
                    &format!("YApi returned errcode {errcode}: {errmsg}"),
                ));
            } else if merge == "normal" {
                created += 1;
                if let Some(id) = value
                    .get("data")
                    .and_then(|data| data.get("_id"))
                    .and_then(Value::as_i64)
                {
                    remember_yapi_interface_link(base, project.id, id, verb.as_str(), &orig_path);
                } else {
                    remember_yapi_category_link(
                        base,
                        project.id,
                        cat_id,
                        verb.as_str(),
                        &orig_path,
                    );
                }
            } else if let Some(items) = value.get("data").and_then(Value::as_array)
                && !items.is_empty()
            {
                updated += 1;
                if let Some(id) = items[0].get("_id").and_then(Value::as_i64) {
                    remember_yapi_interface_link(base, project.id, id, verb.as_str(), &orig_path);
                } else {
                    remember_yapi_category_link(
                        base,
                        project.id,
                        cat_id,
                        verb.as_str(),
                        &orig_path,
                    );
                }
            } else {
                saved += 1;
                if let Some(id) = value
                    .get("data")
                    .and_then(|data| data.get("_id"))
                    .and_then(Value::as_i64)
                {
                    remember_yapi_interface_link(base, project.id, id, verb.as_str(), &orig_path);
                } else {
                    remember_yapi_category_link(
                        base,
                        project.id,
                        cat_id,
                        verb.as_str(),
                        &orig_path,
                    );
                }
            }
            endpoints.push(format!("{} {yapi_path}", verb.as_str()));
            done += 1;
        }
    }
    task.report(
        done,
        Some(total),
        Some(if cancelled { "Cancelled" } else { "Done" }),
    );

    let mut counts = Vec::new();
    if created > 0 {
        counts.push(format!("{created} created"));
    }
    if saved > 0 {
        counts.push(format!("{saved} saved"));
    }
    if updated > 0 {
        counts.push(format!("{updated} updated"));
    }
    if skipped > 0 {
        counts.push(format!("{skipped} skipped"));
    }
    if counts.is_empty() {
        counts.push("0 uploaded".into());
    }
    let project_label = if project.name.is_empty() {
        String::new()
    } else {
        format!(" ({})", project.name)
    };
    let cats_label = if used_cats.is_empty() {
        String::new()
    } else {
        format!(" [{}]", used_cats.join(", "))
    };
    let preview = if endpoints.len() > 5 {
        format!(
            " {}, ... (+{} more)",
            endpoints[..5].join(", "),
            endpoints.len() - 5
        )
    } else if !endpoints.is_empty() {
        format!(" {}", endpoints.join(", "))
    } else {
        String::new()
    };
    let cancel_note = if cancelled { " (cancelled)" } else { "" };
    Ok(format!(
        "Uploaded to YApi{project_label}: {}{cats_label}{preview}{cancel_note}",
        counts.join(", ")
    ))
}

fn remember_yapi_interface_link(
    base: &str,
    project_id: i64,
    interface_id: i64,
    verb: &str,
    orig_path: &str,
) {
    let url = format!("{base}/project/{project_id}/interface/api/{interface_id}");
    let _ = host::storage::set(&format!("easyapi.link:{verb} {orig_path}"), &url);
}

fn remember_yapi_category_link(
    base: &str,
    project_id: i64,
    cat_id: i64,
    verb: &str,
    orig_path: &str,
) {
    let url = format!("{base}/project/{project_id}/interface/api/cat_{cat_id}");
    let _ = host::storage::set(&format!("easyapi.link:{verb} {orig_path}"), &url);
}

fn yapi_category_name(operation: &Operation) -> String {
    if operation.explicit_tags
        && let Some(tag) = operation
            .tags
            .first()
            .map(|tag| tag.trim())
            .filter(|tag| !tag.is_empty())
    {
        return tag.to_owned();
    }
    let class_summary = operation.class_summary.trim();
    if !class_summary.is_empty() {
        return class_summary.to_owned();
    }
    let class_name = operation.class_name.trim();
    if !class_name.is_empty() {
        return class_name.to_owned();
    }
    "默认分类".into()
}

fn yapi_interface_path(raw_path: &str, basepath: &str) -> String {
    let mut path = raw_path.trim().to_owned();
    if !path.starts_with('/') {
        path.insert(0, '/');
    }
    let base = basepath.trim().trim_end_matches('/');
    if !base.is_empty() && base != "/" {
        let normalized_base = if base.starts_with('/') {
            base.to_owned()
        } else {
            format!("/{base}")
        };
        if let Some(rest) = path.strip_prefix(&normalized_base)
            && (rest.is_empty() || rest.starts_with('/'))
        {
            return if rest.is_empty() {
                "/".to_owned()
            } else {
                rest.to_owned()
            };
        }
    }
    path
}

fn build_yapi_payload(
    api: &ApiFile,
    operation: &Operation,
    method: &str,
    path: &str,
    token: &str,
    project_id: i64,
    cat_id: i64,
) -> Value {
    let title = if !operation.summary.trim().is_empty() {
        operation.summary.trim()
    } else if !operation.method_name.trim().is_empty() {
        operation.method_name.trim()
    } else {
        path
    };
    let status = match operation.status.trim().to_ascii_lowercase().as_str() {
        "undone" | "draft" | "todo" | "wip" | "developing" | "未完成" | "开发中" => "undone",
        _ => "done",
    };
    let yapi_tags: &[String] = if operation.explicit_tags {
        &operation.tags
    } else {
        &[]
    };

    let mut req_params = Vec::new();
    let mut req_query = Vec::new();
    let mut req_headers = Vec::new();
    for param in &operation.parameters {
        let example = crate::export::sample_text_of(&param.schema, api, &param.name);
        let required = if param.required { "1" } else { "0" };
        match param.location {
            ParamIn::Path => {
                req_params.push(json!({
                    "name": param.name,
                    "example": example,
                    "desc": param.description,
                }));
            }
            ParamIn::Query => {
                req_query.push(json!({
                    "name": param.name,
                    "value": "",
                    "example": example,
                    "desc": param.description,
                    "required": required,
                }));
            }
            ParamIn::Header => {
                req_headers.push(json!({
                    "name": param.name,
                    "value": "",
                    "example": example,
                    "desc": param.description,
                    "required": required,
                }));
            }
            ParamIn::Cookie => {}
        }
    }

    let is_form = operation.body.is_some()
        && (operation.body_content.contains("form")
            || operation.body_content.contains("multipart"));
    let is_json_body = operation.body.is_some() && !is_form;
    if is_json_body
        && !req_headers.iter().any(|item| {
            item.get("name")
                .and_then(Value::as_str)
                .is_some_and(|name| name.eq_ignore_ascii_case("content-type"))
        })
    {
        req_headers.push(json!({
            "name": "Content-Type",
            "value": "application/json",
            "example": "application/json",
            "desc": "",
            "required": "1",
        }));
    }

    let (req_body_type, req_body_is_json_schema, req_body_form, req_body_other) =
        match &operation.body {
            Some(body) if is_form => ("form", false, yapi_form_fields(body, api), String::new()),
            Some(body) => (
                "json",
                true,
                Vec::new(),
                inline_json_schema_string(body, api),
            ),
            None => ("raw", false, Vec::new(), String::new()),
        };

    let (res_body_is_json_schema, res_body) = match &operation.response {
        Some(response) => (true, inline_json_schema_string(response, api)),
        None => (false, String::new()),
    };

    json!({
        "token": token,
        "project_id": project_id,
        "catid": cat_id,
        "title": title,
        "path": path,
        "method": method,
        "desc": operation.description,
        "markdown": operation.description,
        "status": status,
        "tag": yapi_tags,
        "switch_notice": false,
        "req_params": req_params,
        "req_query": req_query,
        "req_headers": req_headers,
        "req_body_form": req_body_form,
        "req_body_type": req_body_type,
        "req_body_is_json_schema": req_body_is_json_schema,
        "req_body_other": req_body_other,
        "res_body_type": "json",
        "res_body_is_json_schema": res_body_is_json_schema,
        "res_body": res_body,
    })
}

fn yapi_form_fields(schema: &Schema, api: &ApiFile) -> Vec<Value> {
    let resolved = match schema {
        Schema::Ref(name) => api.schemas.get(name),
        Schema::Inline(_) => Some(schema),
    };
    let Some(Schema::Inline(inline)) = resolved else {
        return Vec::new();
    };
    let SchemaBody::Object { fields } = &inline.body else {
        return Vec::new();
    };
    fields
        .iter()
        .map(|field| {
            let field_type = if is_binary_schema(&field.schema, api, &mut Vec::new()) {
                "file"
            } else {
                "text"
            };
            let example = field
                .example
                .clone()
                .unwrap_or_else(|| crate::export::sample_text_of(&field.schema, api, &field.name));
            json!({
                "name": field.name,
                "type": field_type,
                "example": example,
                "desc": field.description.clone().unwrap_or_default(),
                "required": if field.required { "1" } else { "0" },
            })
        })
        .collect()
}

fn is_binary_schema<'a>(schema: &'a Schema, api: &'a ApiFile, seen: &mut Vec<&'a str>) -> bool {
    match schema {
        Schema::Ref(name) => {
            if seen.contains(&name.as_str()) {
                return false;
            }
            seen.push(name.as_str());
            let result = api
                .schemas
                .get(name)
                .is_some_and(|target| is_binary_schema(target, api, seen));
            seen.pop();
            result
        }
        Schema::Inline(inline) => match &inline.body {
            SchemaBody::String => inline.constraints.format.as_deref() == Some("binary"),
            SchemaBody::Array(item) => is_binary_schema(item, api, seen),
            _ => false,
        },
    }
}

fn inline_json_schema_string(schema: &Schema, api: &ApiFile) -> String {
    let mut stack = Vec::new();
    let mut root = inline_schema_value(schema, api, &mut stack, None, 0);
    if let Value::Object(map) = &mut root {
        map.insert(
            "$schema".into(),
            Value::String("http://json-schema.org/draft-04/schema#".into()),
        );
    }
    serde_json::to_string(&root).unwrap_or_else(|_| "{}".into())
}

fn inline_schema_value(
    schema: &Schema,
    api: &ApiFile,
    stack: &mut Vec<String>,
    field_desc: Option<&str>,
    depth: usize,
) -> Value {
    if depth >= MAX_INLINE_DEPTH {
        let desc = match field_desc.filter(|d| !d.is_empty()) {
            Some(d) => format!("{d} (Max schema depth {MAX_INLINE_DEPTH} reached)"),
            None => format!("Max schema depth {MAX_INLINE_DEPTH} reached"),
        };
        return json!({
            "type": "object",
            "description": desc,
        });
    }
    match schema {
        Schema::Ref(name) => {
            if stack.iter().any(|seen| seen == name) {
                let desc = match field_desc.filter(|d| !d.is_empty()) {
                    Some(d) => format!("{d} (Circular reference: {name})"),
                    None => format!("Circular reference: {name}"),
                };
                return json!({
                    "type": "object",
                    "description": desc,
                });
            }
            if let Some(target) = api.schemas.get(name) {
                stack.push(name.clone());
                let val = inline_schema_value(target, api, stack, field_desc, depth + 1);
                stack.pop();
                val
            } else {
                let desc = field_desc
                    .filter(|d| !d.is_empty())
                    .map(str::to_owned)
                    .unwrap_or_else(|| format!("Unresolved type: {name}"));
                json!({
                    "type": "object",
                    "description": desc,
                })
            }
        }
        Schema::Inline(inline) => {
            let mut map = Map::new();
            let desc = field_desc
                .filter(|d| !d.is_empty())
                .or_else(|| inline.description.as_deref().filter(|d| !d.is_empty()));
            if let Some(desc) = desc {
                map.insert("description".into(), Value::String(desc.to_owned()));
            }
            match &inline.body {
                SchemaBody::String => {
                    map.insert("type".into(), json!("string"));
                }
                SchemaBody::Integer => {
                    map.insert("type".into(), json!("integer"));
                }
                SchemaBody::Number => {
                    map.insert("type".into(), json!("number"));
                }
                SchemaBody::Boolean => {
                    map.insert("type".into(), json!("boolean"));
                }
                SchemaBody::Enum(values) => {
                    map.insert("type".into(), json!("string"));
                    map.insert("enum".into(), json!(values));
                }
                SchemaBody::Object { fields } => {
                    map.insert("type".into(), json!("object"));
                    let mut properties = Map::new();
                    let mut required = Vec::new();
                    for field in fields {
                        if field.required {
                            required.push(Value::String(field.name.clone()));
                        }
                        let mut prop = inline_schema_value(
                            &field.schema,
                            api,
                            stack,
                            field.description.as_deref(),
                            depth + 1,
                        );
                        if let Some(example) = field.example.as_deref().filter(|ex| !ex.is_empty())
                            && let Value::Object(prop_map) = &mut prop
                        {
                            prop_map.insert("mock".into(), json!({ "mock": example }));
                        }
                        properties.insert(field.name.clone(), prop);
                    }
                    map.insert("properties".into(), Value::Object(properties));
                    if !required.is_empty() {
                        map.insert("required".into(), Value::Array(required));
                    }
                }
                SchemaBody::Array(item) => {
                    map.insert("type".into(), json!("array"));
                    map.insert(
                        "items".into(),
                        inline_schema_value(item, api, stack, None, depth + 1),
                    );
                }
                SchemaBody::Map(value) => {
                    map.insert("type".into(), json!("object"));
                    map.insert(
                        "additionalProperties".into(),
                        inline_schema_value(value, api, stack, None, depth + 1),
                    );
                }
                SchemaBody::Unresolved(name) => {
                    map.insert("type".into(), json!("object"));
                    map.entry("description".to_owned())
                        .or_insert_with(|| Value::String(format!("Unresolved type: {name}")));
                }
            }
            let c = &inline.constraints;
            if let Some(format) = &c.format {
                map.insert("format".into(), json!(format));
            }
            if let Some(pattern) = &c.pattern {
                map.insert("pattern".into(), json!(pattern));
            }
            if let Some(min_length) = c.min_length {
                map.insert("minLength".into(), json!(min_length));
            }
            if let Some(max_length) = c.max_length {
                map.insert("maxLength".into(), json!(max_length));
            }
            if let Some(minimum) = c.minimum {
                map.insert("minimum".into(), json!(minimum));
                if c.exclusive_minimum {
                    map.insert("exclusiveMinimum".into(), json!(true));
                }
            }
            if let Some(maximum) = c.maximum {
                map.insert("maximum".into(), json!(maximum));
                if c.exclusive_maximum {
                    map.insert("exclusiveMaximum".into(), json!(true));
                }
            }
            if let Some(min_items) = c.min_items {
                map.insert("minItems".into(), json!(min_items));
            }
            if let Some(max_items) = c.max_items {
                map.insert("maxItems".into(), json!(max_items));
            }
            Value::Object(map)
        }
    }
}

fn upload_yapi_import_data(
    api: &ApiFile,
    base: &str,
    token: &str,
    merge: &str,
    task: &host::Task,
) -> Result<String, Error> {
    task.report(0, Some(1), Some("Importing OpenAPI document to YApi..."));
    let document = crate::export::openapi_json(api);
    let form = form_encode(&[
        ("type", "swagger"),
        ("merge", merge),
        ("token", token),
        ("json", &document),
    ]);
    let url = format!("{base}/api/open/import_data");
    let response = fetch_once(
        &with_timeout(
            HttpRequest::post(&url, form)
                .header("Content-Type", "application/x-www-form-urlencoded"),
        ),
        merge != "normal",
        Some(token),
        task,
    )?;
    task.report(1, Some(1), Some("Done"));
    let response_text = response.text();
    let mut message = interpret_upload(
        "YApi",
        response.status,
        &redact_token(&response_text, token),
    )?;
    if merge == "normal" {
        message.push_str(" YApi merge=normal does not import endpoints that already exist. The response is for the whole batch.");
    }
    if let Some(counters) = crate::present::upload_counters(&response_text) {
        message.push(' ');
        message.push_str(&counters);
    } else {
        message.push_str(" YApi did not return per-endpoint counts.");
    }
    remember_link(api, &response_text, &document, &[base]);
    Ok(message)
}

fn redact_token(text: &str, token: &str) -> String {
    if token.is_empty() {
        return text.to_owned();
    }
    let redacted = text.replace(token, "[REDACTED]");
    let encoded = encode(token);
    if encoded != token {
        redacted.replace(&encoded, "[REDACTED]")
    } else {
        redacted
    }
}

fn redact_error(err: Error, secret: Option<&str>) -> Error {
    let Some(token) = secret.filter(|token| !token.is_empty()) else {
        return err;
    };
    match err {
        Error::Denied(msg) => Error::Denied(redact_token(&msg, token)),
        Error::NotFound(msg) => Error::NotFound(redact_token(&msg, token)),
        Error::Invalid(msg) => Error::Invalid(redact_token(&msg, token)),
        Error::Failed(msg) => Error::Failed(redact_token(&msg, token)),
        other => other,
    }
}

fn format_yapi_endpoint_error(verb: &str, path: &str, succeeded: usize, detail: &str) -> Error {
    if succeeded > 0 {
        format!("Failed on {verb} {path} (after {succeeded} succeeded): {detail}").into()
    } else {
        format!("Failed on {verb} {path}: {detail}").into()
    }
}

fn is_transient_transport_error(message: &str) -> bool {
    let lower = message.to_ascii_lowercase();
    [
        "tls",
        "eof",
        "timed out",
        "timeout",
        "connection reset",
        "connection closed",
        "broken pipe",
        "client error (connect)",
        "connect error",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
}

fn fetch_once(
    request: &HttpRequest,
    retry: bool,
    secret: Option<&str>,
    task: &host::Task,
) -> Result<openidea_plugin::HttpResponse, Error> {
    let max_attempts = if retry { 3 } else { 1 };
    for attempt in 0..max_attempts {
        if attempt > 0 {
            if task.is_cancelled() {
                return Err(Error::Cancelled);
            }
            task.report(0, None, Some("Retrying request..."));
        }
        match host::fetch(request) {
            Ok(response) => {
                if attempt + 1 < max_attempts && matches!(response.status, 429 | 502 | 503 | 504) {
                    continue;
                }
                return Ok(response);
            }
            Err(Error::Denied(detail)) => {
                let detail = secret.map_or(detail.clone(), |token| redact_token(&detail, token));
                notify_network_denied(&detail);
                return Err(Error::Denied(detail));
            }
            Err(Error::Failed(msg))
                if attempt + 1 < max_attempts && is_transient_transport_error(&msg) =>
            {
                continue;
            }
            Err(err) => return Err(redact_error(err, secret)),
        }
    }
    unreachable!("max_attempts is at least 1")
}

fn notify_network_denied(detail: &str) {
    host::notify(
        NotificationLevel::Warning,
        "EasyApi",
        &format!(
            "Network access was denied ({detail}). Allow this host under Settings › Plugins › EasyApi › Permissions and retry."
        ),
    );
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
        if let Some(code) = value.get("errcode").and_then(serde_json::Value::as_i64) {
            if code != 0 {
                let message = value
                    .get("errmsg")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("");
                return Err(format!("{name} returned errcode {code}: {message}"));
            }
            if let Some(errmsg) = value
                .get("errmsg")
                .and_then(serde_json::Value::as_str)
                .map(str::trim)
                .filter(|msg| !msg.is_empty() && !msg.eq_ignore_ascii_case("ok"))
            {
                return Ok(format!("Uploaded to {name} ({status}): {errmsg}"));
            }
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
    use super::{interpret_upload, upload_yapi_with_token};
    use crate::config::Config;
    use crate::java::analyze;
    use openidea_plugin::mock::MockHost;
    use openidea_plugin::{Error, HttpResponse, NotificationLevel};

    fn empty_load(_: &str) -> Vec<(String, String)> {
        Vec::new()
    }

    #[test]
    fn a_yapi_business_error_is_not_a_successful_upload() {
        let error = interpret_upload("YApi", 200, r#"{"errcode":40011,"errmsg":"token error"}"#)
            .unwrap_err();
        assert!(error.contains("40011"), "{error}");
        assert!(error.contains("token error"), "{error}");
        assert_eq!(
            interpret_upload("YApi", 200, r#"{"errcode":0,"errmsg":"ok"}"#).unwrap(),
            "Uploaded to YApi (200)."
        );
        let with_msg =
            interpret_upload("YApi", 200, r#"{"errcode":0,"errmsg":"成功导入接口 0 个"}"#).unwrap();
        assert!(with_msg.contains("成功导入接口 0 个"), "{with_msg}");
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

    #[test]
    fn yapi_native_save_creates_missing_cat_inlines_schemas_and_handles_cycles() {
        let source = r#"
package com.example.aftersales;
import org.springframework.web.bind.annotation.*;
@RestController
@RequestMapping("/aftersales/param")
class AfterSalesParamConfigController {
    /**
     * 更新参数配置
     * @api.status released
     */
    @PostMapping("/config/{id}")
    NodeVO update(@PathVariable Long id, @RequestParam(required = false) String lang, @RequestBody UpdateReq req) {
        return null;
    }

    /**
     * 已有分类复用
     * @api.group ExistingCat
     */
    @GetMapping("/detail")
    NodeVO detail() { return null; }
}
class UpdateReq {
    /** 配置名 */
    @jakarta.validation.constraints.NotBlank
    private String name;
    private NodeVO parent;
}
class NodeVO {
    /** 节点ID */
    private Long id;
    /** 子节点 */
    private NodeVO next;
}
"#;
        let api = analyze(
            "/repo/aftersales-service/src/main/java/com/example/aftersales/AfterSalesParamConfigController.java",
            source,
            None,
            &Config::default(),
            &mut empty_load,
        )
        .unwrap();

        let host = MockHost::install().with_capabilities(&["storage", "net:localhost"]);
        host.on_fetch(|request| {
            let url = request.url.as_str();
            if url.contains("/api/project/get") {
                return Ok(HttpResponse {
                    status: 200,
                    headers: Vec::new(),
                    body: serde_json::json!({
                        "errcode": 0,
                        "errmsg": "成功！",
                        "data": {
                            "_id": 88,
                            "name": "交易服务",
                            "basepath": "/aftersales",
                            "cat": []
                        }
                    })
                    .to_string()
                    .into_bytes(),
                });
            }
            if url.contains("/api/interface/getCatMenu") {
                // Simulate legacy private project returning 406 -> triggers list_menu fallback.
                return Ok(HttpResponse {
                    status: 200,
                    headers: Vec::new(),
                    body: r#"{"errcode":406,"errmsg":"no permission"}"#.as_bytes().to_vec(),
                });
            }
            if url.contains("/api/interface/list_menu") {
                return Ok(HttpResponse {
                    status: 200,
                    headers: Vec::new(),
                    body: serde_json::json!({
                        "errcode": 0,
                        "data": [{ "_id": 101, "name": "ExistingCat" }]
                    })
                    .to_string()
                    .into_bytes(),
                });
            }
            if url.contains("/api/interface/add_cat") {
                return Ok(HttpResponse {
                    status: 200,
                    headers: Vec::new(),
                    body: serde_json::json!({
                        "errcode": 0,
                        "data": { "_id": 202 }
                    })
                    .to_string()
                    .into_bytes(),
                });
            }
            if url.contains("/api/interface/save") {
                let body: serde_json::Value =
                    serde_json::from_slice(request.body.as_deref().unwrap_or(&[])).unwrap();
                if body["path"] == "/param/detail" {
                    // Simulate update response returning array of interfaces.
                    return Ok(HttpResponse {
                        status: 200,
                        headers: Vec::new(),
                        body: serde_json::json!({
                            "errcode": 0,
                            "data": [{ "_id": 9002 }]
                        })
                        .to_string()
                        .into_bytes(),
                    });
                }
                return Ok(HttpResponse {
                    status: 200,
                    headers: Vec::new(),
                    body: serde_json::json!({
                        "errcode": 0,
                        "data": { "_id": 9001 }
                    })
                    .to_string()
                    .into_bytes(),
                });
            }
            panic!("unexpected request: {} {}", request.method, request.url);
        });

        let msg = upload_yapi_with_token(
            &api,
            "http://localhost:3000",
            "good",
            "yapi-token",
            Some("secret-yapi-tok"),
        )
        .unwrap();

        assert!(msg.contains("交易服务"), "{msg}");
        assert!(msg.contains("1 saved"), "{msg}");
        assert!(msg.contains("1 updated"), "{msg}");
        assert!(msg.contains("AfterSalesParamConfigController"), "{msg}");
        assert!(msg.contains("POST /param/config/{id}"), "{msg}");
        assert!(!msg.contains("secret-yapi-tok"), "{msg}");

        let sent = host.requests();
        // ExistingCat was reused; add_cat called ONLY ONCE for AfterSalesParamConfigController.
        let add_cats: Vec<_> = sent
            .iter()
            .filter(|req| req.url.contains("/api/interface/add_cat"))
            .collect();
        assert_eq!(add_cats.len(), 1, "{add_cats:?}");
        let add_cat_body: serde_json::Value =
            serde_json::from_slice(add_cats[0].body.as_deref().unwrap()).unwrap();
        assert_eq!(add_cat_body["name"], "AfterSalesParamConfigController");
        assert_eq!(add_cat_body["project_id"], 88);

        let saves: Vec<_> = sent
            .iter()
            .filter(|req| req.url.contains("/api/interface/save"))
            .collect();
        assert_eq!(saves.len(), 2);

        let post_body: serde_json::Value =
            serde_json::from_slice(saves[0].body.as_deref().unwrap()).unwrap();
        assert_eq!(post_body["project_id"], 88);
        assert_eq!(post_body["catid"], 202);
        assert_eq!(post_body["path"], "/param/config/{id}");
        assert_eq!(post_body["method"], "POST");
        assert_eq!(post_body["title"], "更新参数配置");
        assert_eq!(post_body["status"], "done");
        assert_eq!(post_body["dataSync"], "good");
        assert!(post_body.get("message").is_none(), "{post_body}");
        assert_eq!(post_body["req_body_type"], "json");
        assert_eq!(post_body["req_body_is_json_schema"], true);
        assert_eq!(post_body["res_body_is_json_schema"], true);
        assert!(
            post_body["req_headers"]
                .as_array()
                .unwrap()
                .iter()
                .any(|h| h["name"] == "Content-Type" && h["value"] == "application/json")
        );

        let req_schema = post_body["req_body_other"].as_str().unwrap();
        assert!(!req_schema.contains("$ref"), "{req_schema}");
        assert!(
            req_schema.contains("Circular reference: NodeVO"),
            "{req_schema}"
        );
        let req_schema_val: serde_json::Value = serde_json::from_str(req_schema).unwrap();
        assert_eq!(
            req_schema_val["$schema"],
            "http://json-schema.org/draft-04/schema#"
        );
        assert_eq!(
            req_schema_val["properties"]["name"]["description"],
            "配置名"
        );

        let res_schema = post_body["res_body"].as_str().unwrap();
        assert!(!res_schema.contains("$ref"), "{res_schema}");
        assert!(
            res_schema.contains("Circular reference: NodeVO"),
            "{res_schema}"
        );

        let get_body: serde_json::Value =
            serde_json::from_slice(saves[1].body.as_deref().unwrap()).unwrap();
        assert_eq!(get_body["catid"], 101);
        assert_eq!(get_body["path"], "/param/detail");
        assert_eq!(get_body["req_body_type"], "raw");
        assert_eq!(get_body["req_body_is_json_schema"], false);

        // Direct link remembered for Open in YApi.
        assert_eq!(
            openidea_plugin::host::storage::get("easyapi.link:POST /aftersales/param/config/{id}")
                .unwrap()
                .as_deref(),
            Some("http://localhost:3000/project/88/interface/api/9001")
        );
        assert_eq!(
            openidea_plugin::host::storage::get("easyapi.link:GET /aftersales/param/detail")
                .unwrap()
                .as_deref(),
            Some("http://localhost:3000/project/88/interface/api/9002")
        );
    }

    #[test]
    fn yapi_native_normal_merge_uses_add_and_counts_existing_as_skipped() {
        let source = r#"
import org.springframework.web.bind.annotation.*;
@RestController
class BookController {
    @GetMapping("/books")
    void list() {}
}
"#;
        let api = analyze(
            "/BookController.java",
            source,
            None,
            &Config::default(),
            &mut empty_load,
        )
        .unwrap();
        let host = MockHost::install().with_capabilities(&["storage", "net:localhost"]);
        host.on_fetch(|request| {
            if request.url.contains("/api/project/get") {
                return Ok(HttpResponse {
                    status: 200,
                    headers: Vec::new(),
                    body: r#"{"errcode":0,"data":{"_id":12,"name":"Books","basepath":""}}"#
                        .as_bytes()
                        .to_vec(),
                });
            }
            if request.url.contains("/api/interface/getCatMenu") {
                return Ok(HttpResponse {
                    status: 200,
                    headers: Vec::new(),
                    body: r#"{"errcode":0,"data":[{"_id":5,"name":"BookController"}]}"#
                        .as_bytes()
                        .to_vec(),
                });
            }
            if request.url.contains("/api/interface/add") {
                return Ok(HttpResponse {
                    status: 200,
                    headers: Vec::new(),
                    body: r#"{"errcode":40022,"errmsg":"已存在该接口"}"#.as_bytes().to_vec(),
                });
            }
            panic!("unexpected request: {}", request.url);
        });
        let msg = upload_yapi_with_token(
            &api,
            "http://localhost:3000",
            "normal",
            "yapi-token",
            Some("tok"),
        )
        .unwrap();
        assert!(msg.contains("1 skipped"), "{msg}");
        assert!(
            host.requests()
                .iter()
                .any(|req| req.url.contains("/api/interface/add"))
        );
    }

    #[test]
    fn yapi_falls_back_on_404_and_propagates_token_error_without_fallback() {
        let source = r#"
import org.springframework.web.bind.annotation.*;
@RestController
class PingController {
    @GetMapping("/ping")
    void ping() {}
}
"#;
        let api = analyze(
            "/PingController.java",
            source,
            None,
            &Config::default(),
            &mut empty_load,
        )
        .unwrap();

        // 404 on project/get -> falls back to /api/open/import_data and surfaces errmsg.
        let host = MockHost::install().with_capabilities(&["storage", "net:localhost"]);
        host.on_fetch(|request| {
            if request.url.contains("/api/project/get") {
                return Ok(HttpResponse {
                    status: 404,
                    headers: Vec::new(),
                    body: b"Not Found".to_vec(),
                });
            }
            if request.url.contains("/api/open/import_data") {
                return Ok(HttpResponse {
                    status: 200,
                    headers: Vec::new(),
                    body: r#"{"errcode":0,"errmsg":"成功导入接口 0 个"}"#.as_bytes().to_vec(),
                });
            }
            panic!("unexpected request: {}", request.url);
        });
        let msg = upload_yapi_with_token(
            &api,
            "http://localhost:3000",
            "good",
            "yapi-token",
            Some("tok"),
        )
        .unwrap();
        assert!(msg.contains("成功导入接口 0 个"), "{msg}");
        assert!(
            host.requests()
                .iter()
                .any(|req| req.url.contains("/api/open/import_data"))
        );

        // errcode 42014 (invalid token) -> errors immediately, does NOT fall back to import_data.
        let host = MockHost::install().with_capabilities(&["storage", "net:localhost"]);
        host.on_fetch(|request| {
            if request.url.contains("/api/project/get") {
                return Ok(HttpResponse {
                    status: 200,
                    headers: Vec::new(),
                    body: r#"{"errcode":42014,"errmsg":"token 无效"}"#.as_bytes().to_vec(),
                });
            }
            panic!("must not fall back on auth error: {}", request.url);
        });
        let err = upload_yapi_with_token(
            &api,
            "http://localhost:3000",
            "good",
            "yapi-token",
            Some("bad-tok"),
        )
        .unwrap_err();
        assert!(err.to_string().contains("42014"), "{err}");
        assert!(!err.to_string().contains("bad-tok"), "{err}");
    }

    #[test]
    fn yapi_denied_network_emits_warning_notification() {
        let source = r#"
import org.springframework.web.bind.annotation.*;
@RestController
class PingController {
    @GetMapping("/ping")
    void ping() {}
}
"#;
        let api = analyze(
            "/PingController.java",
            source,
            None,
            &Config::default(),
            &mut empty_load,
        )
        .unwrap();
        // Omit net:localhost capability so host::fetch returns Error::Denied.
        let host = MockHost::install().with_capabilities(&["storage"]);
        let err = upload_yapi_with_token(
            &api,
            "http://localhost:3000",
            "good",
            "yapi-token",
            Some("secret-tok"),
        )
        .unwrap_err();
        assert!(matches!(err, Error::Denied(_)), "{err:?}");
        let notes = host.notifications();
        assert!(!notes.is_empty(), "expected warning notification");
        assert_eq!(notes[0].level, NotificationLevel::Warning);
        assert!(
            notes[0]
                .body
                .contains("Settings › Plugins › EasyApi › Permissions"),
            "{}",
            notes[0].body
        );
        assert!(!notes[0].body.contains("secret-tok"), "{}", notes[0].body);
    }

    #[test]
    fn yapi_redacts_tokens_in_fetch_errors_and_notifications() {
        let source = r#"
import org.springframework.web.bind.annotation.*;
@RestController
class PingController {
    @GetMapping("/ping")
    void ping() {}
}
"#;
        let api = analyze(
            "/PingController.java",
            source,
            None,
            &Config::default(),
            &mut empty_load,
        )
        .unwrap();

        // Transport failure echoing URL with ?token=... must be redacted.
        let host = MockHost::install().with_capabilities(&["storage", "net:localhost"]);
        host.on_fetch(|request| Err(Error::Failed(format!("connect failed: {}", request.url))));
        let err = upload_yapi_with_token(
            &api,
            "http://localhost:3000",
            "good",
            "yapi-token",
            Some("secret+tok"),
        )
        .unwrap_err();
        let text = err.to_string();
        assert!(text.contains("[REDACTED]"), "{text}");
        assert!(!text.contains("secret+tok"), "{text}");
        assert!(!text.contains("secret%2Btok"), "{text}");

        // Denied error echoing ?token=... must be redacted in both error and notification.
        let host = MockHost::install().with_capabilities(&["storage", "net:localhost"]);
        host.on_fetch(|request| Err(Error::Denied(format!("blocked {}", request.url))));
        let err = upload_yapi_with_token(
            &api,
            "http://localhost:3000",
            "good",
            "yapi-token",
            Some("secret+tok"),
        )
        .unwrap_err();
        assert!(err.to_string().contains("[REDACTED]"), "{err}");
        assert!(!err.to_string().contains("secret+tok"), "{err}");
        assert!(!err.to_string().contains("secret%2Btok"), "{err}");
        let note = &host.notifications()[0].body;
        assert!(note.contains("[REDACTED]"), "{note}");
        assert!(!note.contains("secret+tok"), "{note}");
        assert!(!note.contains("secret%2Btok"), "{note}");
    }

    #[test]
    fn yapi_save_empty_array_counts_as_saved_and_schema_guards_cycles_and_depth() {
        let source = r#"
import org.springframework.web.bind.annotation.*;
@RestController
class PingController {
    @GetMapping("/ping")
    void ping() {}
}
"#;
        let mut api = analyze(
            "/PingController.java",
            source,
            None,
            &Config::default(),
            &mut empty_load,
        )
        .unwrap();

        let host = MockHost::install().with_capabilities(&["storage", "net:localhost"]);
        host.on_fetch(|request| {
            if request.url.contains("/api/project/get") {
                return Ok(HttpResponse {
                    status: 200,
                    headers: Vec::new(),
                    body: r#"{"errcode":0,"data":{"_id":7,"name":"Demo","basepath":""}}"#
                        .as_bytes()
                        .to_vec(),
                });
            }
            if request.url.contains("/api/interface/getCatMenu") {
                return Ok(HttpResponse {
                    status: 200,
                    headers: Vec::new(),
                    body: r#"{"errcode":0,"data":[{"_id":3,"name":"PingController"}]}"#
                        .as_bytes()
                        .to_vec(),
                });
            }
            if request.url.contains("/api/interface/save") {
                return Ok(HttpResponse {
                    status: 200,
                    headers: Vec::new(),
                    body: r#"{"errcode":0,"data":[]}"#.as_bytes().to_vec(),
                });
            }
            panic!("unexpected request: {}", request.url);
        });
        let msg = upload_yapi_with_token(
            &api,
            "http://localhost:3000",
            "good",
            "yapi-token",
            Some("tok"),
        )
        .unwrap();
        assert!(msg.contains("1 saved"), "{msg}");
        assert!(!msg.contains("updated"), "{msg}");

        // Cyclic Schema::Ref in is_binary_schema must terminate safely.
        api.schemas
            .insert("CycleA".into(), crate::model::Schema::Ref("CycleB".into()));
        api.schemas
            .insert("CycleB".into(), crate::model::Schema::Ref("CycleA".into()));
        assert!(!super::is_binary_schema(
            &crate::model::Schema::Ref("CycleA".into()),
            &api,
            &mut Vec::new()
        ));

        // Deeply nested schema (> MAX_INLINE_DEPTH) truncates safely without blowup.
        let mut deep = crate::model::Schema::string();
        for i in 0..24 {
            deep = crate::model::Schema::inline(crate::model::SchemaBody::Object {
                fields: vec![crate::model::Field {
                    name: format!("f{i}"),
                    required: false,
                    description: None,
                    schema: deep,
                    example: None,
                }],
            });
        }
        let json_str = super::inline_json_schema_string(&deep, &api);
        assert!(json_str.contains("Max schema depth"), "{json_str}");
    }

    #[test]
    fn yapi_skips_get_cat_menu_when_project_get_includes_cats_and_sets_timeouts() {
        let source = r#"
import org.springframework.web.bind.annotation.*;
@RestController
class PingController {
    @GetMapping("/ping")
    void ping() {}
}
"#;
        let api = analyze(
            "/PingController.java",
            source,
            None,
            &Config::default(),
            &mut empty_load,
        )
        .unwrap();

        let host = MockHost::install().with_capabilities(&["storage", "net:localhost"]);
        host.on_fetch(|request| {
            assert_eq!(request.timeout_ms, Some(30_000), "{request:?}");
            if request.url.contains("/api/project/get") {
                return Ok(HttpResponse {
                    status: 200,
                    headers: Vec::new(),
                    body: serde_json::json!({
                        "errcode": 0,
                        "data": {
                            "_id": 9,
                            "name": "FastProj",
                            "basepath": "",
                            "cat": [{ "_id": 44, "name": "PingController" }]
                        }
                    })
                    .to_string()
                    .into_bytes(),
                });
            }
            if request.url.contains("/api/interface/save") {
                return Ok(HttpResponse {
                    status: 200,
                    headers: Vec::new(),
                    body: r#"{"errcode":0,"data":{"_id":1001}}"#.as_bytes().to_vec(),
                });
            }
            panic!(
                "unexpected extra request (should skip getCatMenu/add_cat): {}",
                request.url
            );
        });

        let msg = upload_yapi_with_token(
            &api,
            "http://localhost:3000",
            "good",
            "yapi-token",
            Some("tok-fast"),
        )
        .unwrap();
        assert!(msg.contains("FastProj"), "{msg}");
        assert!(msg.contains("1 saved"), "{msg}");
        let sent = host.requests();
        assert_eq!(sent.len(), 2, "expected only project/get + interface/save");
        assert!(sent[0].url.contains("/api/project/get"));
        assert!(sent[1].url.contains("/api/interface/save"));
    }

    #[test]
    fn yapi_matches_easyyapi_category_status_tags_javadoc_void_and_cat_link() {
        let controller = r#"
package com.example.api;
import org.springframework.web.bind.annotation.*;

/**
 * 平台后台-开放应用与接口授权管理控制器
 * <p>安全边界：
 * 1. 所有接口必须走 {@link BaseController#getPlatformUser()}
 * 2. 仅允许 {@code ADMIN} 与 {@literal List<String>} 访问
 * </p>
 */
@RestController
@RequestMapping("/api/platform/open-app")
public class OpenAppPlatformController {
    /**
     * 查看数据库会员应用明文密钥（仅平台管理员）
     * <p>显式写入 {@code open_app_audit_log} 审计日志，参考 {@link AuditService 审计服务}</p>
     */
    @PostMapping("/secret")
    public WrapperResp<Void> revealSecret() { return null; }

    /**
     * 草稿接口
     * @api.status 未完成
     */
    @GetMapping("/draft")
    public WrapperResp<Void> draft() { return null; }
}

/**
 * 价格策略控制器说明
 * @menu 品类价格策略管理
 */
@RestController
@RequestMapping("/api/price")
public class PricePolicyController {
    @GetMapping("/list")
    public String list() { return "ok"; }
}

class WrapperResp<T> {
    private Integer code;
    private T data;
}
"#;
        let api = analyze(
            "/repo/api-service/src/main/java/com/example/api/OpenAppPlatformController.java",
            controller,
            None,
            &Config::default(),
            &mut empty_load,
        )
        .unwrap();

        // WrapperResp<Void> must NOT emit unresolved type `Void` warnings.
        assert!(
            !api.warnings
                .iter()
                .any(|warning| warning.contains("unresolved type `Void`")),
            "{:?}",
            api.warnings
        );

        let host = MockHost::install().with_capabilities(&["storage", "net:localhost"]);
        let next_cat_id = std::cell::Cell::new(500i64);
        host.on_fetch(move |request| {
            let url = request.url.as_str();
            if url.contains("/api/project/get") {
                return Ok(HttpResponse {
                    status: 200,
                    headers: Vec::new(),
                    body: serde_json::json!({
                        "errcode": 0,
                        "data": { "_id": 77, "name": "开放平台", "basepath": "", "cat": [] }
                    })
                    .to_string()
                    .into_bytes(),
                });
            }
            if url.contains("/api/interface/getCatMenu") {
                return Ok(HttpResponse {
                    status: 200,
                    headers: Vec::new(),
                    body: r#"{"errcode":0,"data":[]}"#.as_bytes().to_vec(),
                });
            }
            if url.contains("/api/interface/add_cat") {
                let id = next_cat_id.get();
                next_cat_id.set(id + 1);
                return Ok(HttpResponse {
                    status: 200,
                    headers: Vec::new(),
                    body: serde_json::json!({ "errcode": 0, "data": { "_id": id } })
                        .to_string()
                        .into_bytes(),
                });
            }
            if url.contains("/api/interface/save") {
                // YApi returns empty array for newly created interface.
                return Ok(HttpResponse {
                    status: 200,
                    headers: Vec::new(),
                    body: r#"{"errcode":0,"data":[]}"#.as_bytes().to_vec(),
                });
            }
            panic!("unexpected request: {}", request.url);
        });

        let msg = upload_yapi_with_token(
            &api,
            "http://localhost:3000",
            "good",
            "yapi-token",
            Some("tok-openapp"),
        )
        .unwrap();
        assert!(msg.contains("3 saved"), "{msg}");
        assert!(
            msg.contains("平台后台-开放应用与接口授权管理控制器"),
            "{msg}"
        );
        assert!(msg.contains("品类价格策略管理"), "{msg}");

        let sent = host.requests();
        let add_cats: Vec<serde_json::Value> = sent
            .iter()
            .filter(|req| req.url.contains("/api/interface/add_cat"))
            .map(|req| serde_json::from_slice(req.body.as_deref().unwrap()).unwrap())
            .collect();
        assert_eq!(add_cats.len(), 2, "{add_cats:#?}");
        // First category comes from class Javadoc first line, desc cleaned of {@code}/{@link}/<p>.
        assert_eq!(add_cats[0]["name"], "平台后台-开放应用与接口授权管理控制器");
        let cat_desc = add_cats[0]["desc"].as_str().unwrap();
        assert!(
            cat_desc.contains("BaseController#getPlatformUser()"),
            "{cat_desc}"
        );
        assert!(cat_desc.contains("`ADMIN`"), "{cat_desc}");
        assert!(cat_desc.contains("List<String>"), "{cat_desc}");
        assert!(!cat_desc.contains("{@code"), "{cat_desc}");
        assert!(!cat_desc.contains("{@link"), "{cat_desc}");
        assert!(!cat_desc.contains("<p>"), "{cat_desc}");
        // Second category prefers @menu over class Javadoc first line.
        assert_eq!(add_cats[1]["name"], "品类价格策略管理");

        let saves: Vec<serde_json::Value> = sent
            .iter()
            .filter(|req| req.url.contains("/api/interface/save"))
            .map(|req| serde_json::from_slice(req.body.as_deref().unwrap()).unwrap())
            .collect();
        assert_eq!(saves.len(), 3);

        // Method 1: title split at <p>, desc cleaned, default status = "done", tag = [].
        assert_eq!(
            saves[0]["title"],
            "查看数据库会员应用明文密钥（仅平台管理员）"
        );
        let desc = saves[0]["desc"].as_str().unwrap();
        assert!(desc.contains("`open_app_audit_log`"), "{desc}");
        assert!(desc.contains("审计服务"), "{desc}");
        assert!(!desc.contains("{@code"), "{desc}");
        assert!(!desc.contains("{@link"), "{desc}");
        assert!(!desc.contains("<p>"), "{desc}");
        assert_eq!(saves[0]["status"], "done");
        assert_eq!(saves[0]["tag"], serde_json::json!([]));

        // Method 2: @api.status 未完成 -> "undone".
        assert_eq!(saves[1]["status"], "undone");
        assert_eq!(saves[1]["tag"], serde_json::json!([]));

        // Fallback category link saved when /api/interface/save returns data: [].
        assert_eq!(
            openidea_plugin::host::storage::get("easyapi.link:POST /api/platform/open-app/secret")
                .unwrap()
                .as_deref(),
            Some("http://localhost:3000/project/77/interface/api/cat_500")
        );
    }

    #[test]
    fn yapi_retries_transient_transport_errors_and_reports_failing_endpoint_context() {
        let source = r#"
import org.springframework.web.bind.annotation.*;
@RestController
@RequestMapping("/api/platform/openApp")
class OpenAppController {
    @GetMapping("/list")
    void list() {}
    @PostMapping("/viewSecret")
    void viewSecret() {}
}
"#;
        let api = analyze(
            "/OpenAppController.java",
            source,
            None,
            &Config::default(),
            &mut empty_load,
        )
        .unwrap();

        // 1. Transient errors on /api/interface/save succeed on the 3rd attempt.
        let host = MockHost::install().with_capabilities(&["storage", "net:localhost"]);
        let save_attempts = std::cell::Cell::new(0u32);
        host.on_fetch(move |request| {
            if request.url.contains("/api/project/get") {
                return Ok(HttpResponse {
                    status: 200,
                    headers: Vec::new(),
                    body: serde_json::json!({
                        "errcode": 0,
                        "data": {
                            "_id": 15,
                            "name": "OpenApp",
                            "basepath": "",
                            "cat": [{ "_id": 31, "name": "OpenAppController" }]
                        }
                    })
                    .to_string()
                    .into_bytes(),
                });
            }
            if request.url.contains("/api/interface/save") {
                let body: serde_json::Value =
                    serde_json::from_slice(request.body.as_deref().unwrap()).unwrap();
                if body["path"] == "/api/platform/openApp/viewSecret" {
                    let n = save_attempts.get() + 1;
                    save_attempts.set(n);
                    if n == 1 {
                        return Err(Error::Failed(
                            "error sending request: tls handshake eof".into(),
                        ));
                    }
                    if n == 2 {
                        return Err(Error::Failed(
                            "error sending request: operation timed out".into(),
                        ));
                    }
                }
                return Ok(HttpResponse {
                    status: 200,
                    headers: Vec::new(),
                    body: r#"{"errcode":0,"data":{"_id":4001}}"#.as_bytes().to_vec(),
                });
            }
            panic!("unexpected request: {}", request.url);
        });

        let msg = upload_yapi_with_token(
            &api,
            "http://localhost:3000",
            "good",
            "yapi-token",
            Some("secret-retry-tok"),
        )
        .unwrap();
        assert!(msg.contains("2 saved"), "{msg}");
        let save_reqs = host
            .requests()
            .into_iter()
            .filter(|req| req.url.contains("/api/interface/save"))
            .count();
        assert_eq!(save_reqs, 4, "1 for /list + 3 attempts for /viewSecret");

        // 2. All 3 attempts fail on the 2nd endpoint -> error includes endpoint + prior succeeded count, no token.
        let host = MockHost::install().with_capabilities(&["storage", "net:localhost"]);
        host.on_fetch(|request| {
            if request.url.contains("/api/project/get") {
                return Ok(HttpResponse {
                    status: 200,
                    headers: Vec::new(),
                    body: serde_json::json!({
                        "errcode": 0,
                        "data": {
                            "_id": 15,
                            "name": "OpenApp",
                            "basepath": "",
                            "cat": [{ "_id": 31, "name": "OpenAppController" }]
                        }
                    })
                    .to_string()
                    .into_bytes(),
                });
            }
            if request.url.contains("/api/interface/save") {
                let body: serde_json::Value =
                    serde_json::from_slice(request.body.as_deref().unwrap()).unwrap();
                if body["path"] == "/api/platform/openApp/viewSecret" {
                    return Err(Error::Failed(
                        "tls handshake eof for token=secret-fail-tok".into(),
                    ));
                }
                return Ok(HttpResponse {
                    status: 200,
                    headers: Vec::new(),
                    body: r#"{"errcode":0,"data":{"_id":4001}}"#.as_bytes().to_vec(),
                });
            }
            panic!("unexpected request: {}", request.url);
        });

        let err = upload_yapi_with_token(
            &api,
            "http://localhost:3000",
            "good",
            "yapi-token",
            Some("secret-fail-tok"),
        )
        .unwrap_err();
        let err_text = err.to_string();
        assert!(
            err_text
                .contains("Failed on POST /api/platform/openApp/viewSecret (after 1 succeeded):"),
            "{err_text}"
        );
        assert!(!err_text.contains("secret-fail-tok"), "{err_text}");
        assert!(err_text.contains("[REDACTED]"), "{err_text}");
        let save_reqs = host
            .requests()
            .into_iter()
            .filter(|req| req.url.contains("/api/interface/save"))
            .count();
        assert_eq!(
            save_reqs, 4,
            "1 for /list + 3 failed attempts for /viewSecret"
        );

        // 3. Non-idempotent merge="normal" (/api/interface/add, retry == false) must NOT retry on transport error.
        let host = MockHost::install().with_capabilities(&["storage", "net:localhost"]);
        host.on_fetch(|request| {
            if request.url.contains("/api/project/get") {
                return Ok(HttpResponse {
                    status: 200,
                    headers: Vec::new(),
                    body: serde_json::json!({
                        "errcode": 0,
                        "data": {
                            "_id": 15,
                            "name": "OpenApp",
                            "basepath": "",
                            "cat": [{ "_id": 31, "name": "OpenAppController" }]
                        }
                    })
                    .to_string()
                    .into_bytes(),
                });
            }
            if request.url.contains("/api/interface/add") {
                return Err(Error::Failed("operation timed out".into()));
            }
            panic!("unexpected request: {}", request.url);
        });
        let err = upload_yapi_with_token(
            &api,
            "http://localhost:3000",
            "normal",
            "yapi-token",
            Some("tok-normal"),
        )
        .unwrap_err();
        assert!(
            err.to_string()
                .contains("Failed on GET /api/platform/openApp/list:"),
            "{err}"
        );
        let add_reqs = host
            .requests()
            .into_iter()
            .filter(|req| req.url.contains("/api/interface/add"))
            .count();
        assert_eq!(
            add_reqs, 1,
            "merge=normal must not retry /api/interface/add"
        );
    }
}

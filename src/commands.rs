//! IDE commands. Every command parses on demand and then copies, exports, or uploads.

use crate::config::{self, Config};
use crate::export::{
    call_note, call_target, curl, http_request, json_schema, markdown, markdown_table,
    openapi_json, openapi_yaml, postman_collection, rendered_example, request_schema,
    sample_text_of, typescript, xml_example, yaml_example,
};
use crate::integrations::{upload_apifox, upload_yapi};
use crate::java::{EndpointScanner, analyze};
use crate::model::{ApiFile, Operation};
use openidea_plugin::{
    ContentTab, ContextValue, Error, HttpRequest, Invocation, Location, NotificationLevel,
    PickItem, Position, Range, endpoints::Endpoint, host,
};
use std::collections::BTreeMap;

pub fn run(id: &str, ctx: &Invocation, _arg: Option<&str>) -> Result<Option<String>, Error> {
    refresh_target(ctx);
    let result = match id {
        "copy-api-url" => copy_urls(ctx),
        "copy-curl" => copy_curl(ctx),
        "copy-request-json" => copy_schema(ctx, true),
        "copy-response-json" => copy_schema(ctx, false),
        "copy-dto-json" => copy_focus(ctx, false),
        "copy-dto-schema" => copy_focus(ctx, true),
        "preview-api" => preview(ctx),
        "export-openapi-json" => export_doc(
            ctx,
            "easy-api/openapi.json",
            "openapi.json",
            "json",
            openapi_json,
        ),
        "export-openapi-yaml" => export_doc(
            ctx,
            "easy-api/openapi.yaml",
            "openapi.yaml",
            "yaml",
            openapi_yaml,
        ),
        "export-markdown" => export_doc(ctx, "easy-api/api.md", "api.md", "markdown", markdown),
        "export-postman" => export_doc(
            ctx,
            "easy-api/collection.json",
            "collection.json",
            "json",
            postman_collection,
        ),
        "call-api" => call_api(ctx),
        "upload-apifox" => upload(ctx, true),
        "upload-yapi" => upload(ctx, false),
        "upload-default" => upload_default(ctx),
        "repeat-last" => repeat_last(ctx),
        "copy-api-path" => copy_rendered(ctx, Render::Path),
        "copy-full-url" => copy_rendered(ctx, Render::FullUrl),
        "copy-signature" => copy_rendered(ctx, Render::Signature),
        "copy-response-data" => copy_rendered(ctx, Render::ResponseData),
        "copy-api-markdown" => copy_rendered(ctx, Render::Markdown),
        "generate-http" => http_file(ctx),
        "fields-json" => copy_focus(ctx, false),
        "fields-schema" => copy_focus(ctx, true),
        "fields-typescript" => fields_to(ctx, FieldFormat::TypeScript),
        "fields-yaml" => fields_to(ctx, FieldFormat::Yaml),
        "fields-markdown" => fields_to(ctx, FieldFormat::Markdown),
        "fields-xml" => fields_to(ctx, FieldFormat::Xml),
        "preview-schema" => fields_to(ctx, FieldFormat::Preview),
        "inspect-api" => inspect(ctx),
        "open-apifox" => open_remote(ctx),
        "open-yapi" => open_remote(ctx),
        "migrate-easyyapi" => migrate_easyyapi(ctx),
        other => Err(Error::NotFound(format!("command {other}"))),
    };
    if result.is_ok() && id != "repeat-last" {
        let _ = host::storage::set("easyapi.last", id);
    }
    result
}

fn refresh_target(ctx: &Invocation) {
    let Some(editor) = ctx.editor() else {
        return;
    };
    if editor.language() != "java" {
        let _ = host::set_context("target", ContextValue::Text("file".into()));
        return;
    }
    let Ok(document) = editor.document() else {
        return;
    };
    let Ok(selections) = editor.selections() else {
        return;
    };
    let (line, column) = selections
        .first()
        .map(|range| (range.start.line, range.start.character))
        .unwrap_or((0, 0));
    let target = crate::java::classify(&document.text, line, column);
    let _ = host::set_context("target", ContextValue::Text(target.into()));
}

pub fn endpoints(ctx: &Invocation) -> Result<Vec<Endpoint>, Error> {
    let Some(project) = ctx.project() else {
        return Ok(Vec::new());
    };
    let config = load_config(ctx);
    let mut paths = Vec::new();
    for glob in [
        "**/*Controller.java",
        "**/*Resource.java",
        "**/*Api.java",
        "**/*Client.java",
    ] {
        if let Ok(found) = project.find_files(glob, 500) {
            paths.extend(found);
        }
    }
    if let Some(editor) = ctx.editor()
        && editor.language() == "java"
        && !paths.iter().any(|path| path == &editor.path())
    {
        paths.push(editor.path());
    }
    paths.retain(|path| !is_generated(path));
    paths.sort();
    paths.dedup();
    paths.truncate(500);
    let mut listed = Vec::new();
    let total = paths.len() as u32;
    let task = host::begin_task("Scanning endpoints", true);
    task.report(0, Some(total), None);
    let mut scanner = EndpointScanner::new(&config);
    let mut load = |name: &str| load_types(ctx, name);
    for (index, path) in paths.into_iter().enumerate() {
        if task.is_cancelled() {
            break;
        }
        if index > 0 && index % 8 == 0 {
            task.report(index as u32, Some(total), None);
        }
        let Ok(text) = project.read_file(&path) else {
            continue;
        };
        for operation in scanner.scan_file(&path, &text, &mut load) {
            let verbs: Vec<Option<String>> = if operation.http_methods.is_empty() {
                vec![None]
            } else {
                operation
                    .http_methods
                    .iter()
                    .map(|method| Some(method.as_str().to_owned()))
                    .collect()
            };
            for path in &operation.paths {
                for method in &verbs {
                    listed.push(Endpoint {
                        method: method.clone(),
                        path: path.clone(),
                        framework: if operation.outbound {
                            "Feign".into()
                        } else {
                            "Spring MVC".into()
                        },
                        handler: Some(operation.id.clone()),
                        location: Location {
                            path: operation.file.clone(),
                            range: Range::new(
                                Position::new(operation.start_line, operation.start_column),
                                Position::new(operation.start_line, operation.start_column),
                            ),
                        },
                    });
                }
            }
        }
    }
    task.report(total, Some(total), None);
    Ok(listed)
}

fn copy_urls(ctx: &Invocation) -> Result<Option<String>, Error> {
    let api = parse_selection(ctx)?;
    if api.operations.is_empty() {
        let name = match &api.focus_schema {
            Some(crate::model::Schema::Ref(name)) => name.as_str(),
            _ => "",
        };
        if name.is_empty() {
            return Err("the caret is not inside a method".into());
        }
        return Err(format!("`{name}` has no Spring MVC endpoint").into());
    }
    let copied = api
        .operations
        .iter()
        .flat_map(|operation| operation.urls.iter().cloned())
        .collect::<Vec<_>>()
        .join("\n");
    deliver_copy("Copied API URL", &copied, &api.warnings)?;
    Ok(Some(copied))
}

fn copy_curl(ctx: &Invocation) -> Result<Option<String>, Error> {
    let api = parse_selection(ctx)?;
    let config = load_config(ctx);
    let copied = api
        .operations
        .iter()
        .map(|operation| curl(operation, &api, &config.headers))
        .collect::<Vec<_>>()
        .join("\n\n");
    deliver_copy("Copied cURL", &copied, &api.warnings)?;
    Ok(Some(copied))
}

fn copy_schema(ctx: &Invocation, request: bool) -> Result<Option<String>, Error> {
    let api = parse_selection(ctx)?;
    let Some(operation) = one(&api, request)? else {
        return Ok(None);
    };
    let schema = if request {
        request_schema(operation)
    } else {
        operation.response.clone()
    };
    let Some(schema) = schema else {
        return Err(if request {
            "this API has no request body or query parameters"
        } else {
            "this API has no response body"
        }
        .into());
    };
    let (copied, warnings) = with_example_warnings(&api, &schema);
    deliver_copy(
        if request {
            "Copied request JSON"
        } else {
            "Copied response JSON"
        },
        &copied,
        &warnings,
    )?;
    Ok(Some(copied))
}

fn copy_focus(ctx: &Invocation, as_schema: bool) -> Result<Option<String>, Error> {
    let api = parse_selection(ctx)?;
    let Some(schema) = api.focus_schema.clone().or(api.focus_response.clone()) else {
        return Err("point the caret at a DTO, record, enum, or a method that returns one".into());
    };
    let (copied, warnings) = if as_schema {
        (json_schema(&schema, &api), api.warnings.clone())
    } else {
        with_example_warnings(&api, &schema)
    };
    deliver_copy(
        if as_schema {
            "Copied JSON Schema"
        } else {
            "Copied DTO JSON"
        },
        &copied,
        &warnings,
    )?;
    Ok(Some(copied))
}

fn with_example_warnings(api: &ApiFile, schema: &crate::model::Schema) -> (String, Vec<String>) {
    let (text, extra) = rendered_example(schema, api);
    let mut warnings = api.warnings.clone();
    for warning in extra {
        if !warnings.contains(&warning) {
            warnings.push(warning);
        }
    }
    (text, warnings)
}

fn preview(ctx: &Invocation) -> Result<Option<String>, Error> {
    let api = parse_selection(ctx)?;
    let text = markdown(&api);
    host::open_content_tab(&ContentTab {
        key: "easyapi-preview".into(),
        title: "API preview".into(),
        file_name: Some("api.md".into()),
        language: Some("markdown".into()),
        content: text.clone(),
        read_only: true,
        actions: Vec::new(),
    })?;
    Ok(Some(text))
}

fn export_doc(
    ctx: &Invocation,
    relative: &str,
    file_name: &str,
    language: &str,
    render: fn(&ApiFile) -> String,
) -> Result<Option<String>, Error> {
    let mut api = parse_selection(ctx)?;
    api.operations = choose(&api.operations, true)?;
    if api.operations.is_empty() {
        return Ok(None);
    }
    let text = render(&api);
    let mut note = String::new();
    if let Some(project) = ctx.project()
        && let Ok(root) = project.root()
    {
        let path = format!("{root}/{relative}");
        if let Err(error) = project.write_file(&path, &text) {
            note = format!("Could not write {path}: {error}");
        } else {
            note = format!("Wrote {path}");
        }
    }
    host::copy_to_clipboard(&text)?;
    host::open_content_tab(&ContentTab {
        key: format!("easyapi-{language}"),
        title: file_name.into(),
        file_name: Some(file_name.into()),
        language: Some(language.into()),
        content: text.clone(),
        read_only: true,
        actions: Vec::new(),
    })?;
    let count = api.operations.len();
    let mut lines = Vec::new();
    if !note.is_empty() {
        lines.push(note);
    }
    lines.push(format!(
        "{count} operation{} copied to the clipboard.",
        if count == 1 { "" } else { "s" }
    ));
    if !api.warnings.is_empty() {
        lines.push(
            api.warnings
                .iter()
                .take(6)
                .cloned()
                .collect::<Vec<_>>()
                .join("\n"),
        );
    }
    let level = if api.warnings.is_empty() {
        NotificationLevel::Info
    } else {
        NotificationLevel::Warning
    };
    host::notify(level, "Exported API", &lines.join("\n\n"));
    Ok(Some(text))
}

fn call_api(ctx: &Invocation) -> Result<Option<String>, Error> {
    let api = parse_selection(ctx)?;
    let config = load_config(ctx);
    let Some(operation) = one(&api, false)? else {
        return Ok(None);
    };
    let http = http_request(operation, &api, &config.headers);
    host::open_content_tab(&ContentTab {
        key: format!("easyapi-http-{}", operation.id),
        title: operation.summary.clone(),
        file_name: Some(format!("{}.http", operation.method_name)),
        language: Some("http".into()),
        content: http.clone(),
        read_only: false,
        actions: Vec::new(),
    })?;
    let (verb, url) = call_target(operation, &api);
    crate::config::check_call_url(&url)?;
    let note = call_note(operation, &verb);
    let note = if note.is_empty() {
        String::new()
    } else {
        format!("\n{note}")
    };
    if operation.body_content.contains("multipart") {
        host::notify(
            NotificationLevel::Info,
            "Call API",
            &format!(
                "{verb} {url}\nmultipart bodies are not sent by Call API; use the opened .http file.{note}"
            ),
        );
        return Ok(Some(http));
    }
    let mut request = HttpRequest {
        method: verb.clone(),
        url: url.clone(),
        headers: Vec::new(),
        body: None,
        timeout_ms: Some(10_000),
    };
    for (name, value) in &config.headers {
        if name.eq_ignore_ascii_case("content-type") && operation.body.is_some() {
            continue;
        }
        request.headers.push((name.clone(), value.clone()));
    }
    for parameter in operation
        .parameters
        .iter()
        .filter(|parameter| parameter.location == crate::model::ParamIn::Header)
    {
        if request
            .headers
            .iter()
            .any(|(name, _)| name.eq_ignore_ascii_case(&parameter.name))
        {
            continue;
        }
        let sample = sample_text_of(&parameter.schema, &api, &parameter.name);
        if sample.is_empty() {
            continue;
        }
        request.headers.push((parameter.name.clone(), sample));
    }
    if operation.authenticated
        && !request
            .headers
            .iter()
            .any(|(name, _)| name.eq_ignore_ascii_case("authorization"))
    {
        request
            .headers
            .push(("Authorization".into(), "Bearer {{token}}".into()));
    }
    let cookies: Vec<String> = operation
        .parameters
        .iter()
        .filter(|parameter| parameter.location == crate::model::ParamIn::Cookie)
        .map(|parameter| {
            format!(
                "{}={}",
                parameter.name,
                sample_text_of(&parameter.schema, &api, &parameter.name)
            )
        })
        .collect();
    if !cookies.is_empty() {
        request.headers.push(("Cookie".into(), cookies.join("; ")));
    }
    if let Some(body) = &operation.body {
        let content = if operation.body_content.is_empty() {
            "application/json"
        } else {
            operation.body_content.as_str()
        };
        request
            .headers
            .push(("Content-Type".into(), content.to_owned()));
        if content.contains("form") && !content.contains("multipart") {
            request.body = Some(call_form_body(body, &api).into_bytes());
        } else {
            request.body = Some(rendered_example(body, &api).0.into_bytes());
        }
    }
    match host::fetch(&request) {
        Ok(response) => host::notify(
            NotificationLevel::Info,
            "Call API",
            &format!(
                "{verb} {url}\n{} {}{note}",
                response.status,
                response.text().chars().take(240).collect::<String>()
            ),
        ),
        Err(error) => host::notify(
            NotificationLevel::Warning,
            "Call API",
            &format!("{verb} {url}\n{error}\n\nThe HTTP request is open in an editor tab.{note}"),
        ),
    }
    Ok(Some(http))
}

fn call_form_body(schema: &crate::model::Schema, api: &ApiFile) -> String {
    use crate::model::{Schema, SchemaBody};
    let Schema::Inline(inline) = schema else {
        return rendered_example(schema, api).0;
    };
    let SchemaBody::Object { fields } = &inline.body else {
        return rendered_example(schema, api).0;
    };
    fields
        .iter()
        .map(|field| {
            format!(
                "{}={}",
                encode_form(&field.name),
                encode_form(&sample_text_of(&field.schema, api, &field.name))
            )
        })
        .collect::<Vec<_>>()
        .join("&")
}

fn encode_form(text: &str) -> String {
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

fn http_file(ctx: &Invocation) -> Result<Option<String>, Error> {
    let api = parse_selection(ctx)?;
    let config = load_config(ctx);
    let Some(operation) = one(&api, false)? else {
        return Ok(None);
    };
    let http = http_request(operation, &api, &config.headers);
    if http.contains("Bearer ")
        && http.lines().any(|line| {
            let lower = line.to_ascii_lowercase();
            lower.contains("bearer ") && !lower.contains("{{") && lower.contains("ey")
        })
    {
        return Err("Refusing to write a real-looking token into an HTTP file.".into());
    }
    host::open_content_tab(&ContentTab {
        key: format!("easyapi-http-{}", operation.id),
        title: operation.summary.clone(),
        file_name: Some(format!("{}.http", operation.method_name)),
        language: Some("http".into()),
        content: http.clone(),
        read_only: false,
        actions: Vec::new(),
    })?;
    Ok(Some(http))
}

fn upload(ctx: &Invocation, apifox: bool) -> Result<Option<String>, Error> {
    let mut api = parse_selection(ctx)?;
    let config = load_config(ctx);
    if !config.profiles.is_empty() {
        return upload_grouped(
            ctx,
            api,
            &config,
            if apifox { Some("apifox") } else { Some("yapi") },
        );
    }
    if api.operations.is_empty() {
        let detail = if !api.warnings.is_empty() {
            api.warnings.join("\n")
        } else {
            "no Spring MVC endpoint was selected to upload".into()
        };
        return Err(detail.into());
    }
    api.operations = choose(&api.operations, true)?;
    if api.operations.is_empty() {
        return Ok(None);
    }
    refuse_blocked(&api)?;
    // Keep analyze()'s server+contextPath join. Overwriting with config.server
    // dropped contextPath from OpenAPI servers.url on non-profile uploads.
    let message = if apifox {
        upload_apifox(&api, &config.apifox_project_id, &config.apifox_overwrite)?
    } else if config.has_yapi_tokens() {
        upload_yapi_batches(
            &api,
            &config.yapi_server,
            &config.yapi_merge,
            "yapi-token",
            &config,
        )?
    } else {
        upload_yapi(&api, &config.yapi_server, &config.yapi_merge)?
    };
    if message.is_empty() {
        return Ok(None);
    }
    host::notify(NotificationLevel::Info, "EasyApi", &message);
    Ok(Some(message))
}

fn parse_selection(ctx: &Invocation) -> Result<ApiFile, Error> {
    let config = load_config(ctx);
    let sources = sources(ctx)?;
    if sources.is_empty() {
        return Err("open a Java file or select Java files in the project".into());
    }
    let task = host::begin_task("Analyzing APIs", true);
    let total = sources.len() as u32;
    task.report(0, Some(total), None);
    let mut combined: Option<ApiFile> = None;
    let mut errors = Vec::new();
    let mut type_cache: BTreeMap<String, Vec<(String, String)>> = BTreeMap::new();
    let mut loads_since_report: u32 = 0;
    for (index, source) in sources.iter().enumerate() {
        if task.is_cancelled() {
            return Err(Error::Cancelled);
        }
        task.report(index as u32, Some(total), None);
        let mut load = |name: &str| {
            if let Some(cached) = type_cache.get(name) {
                return cached.clone();
            }
            loads_since_report += 1;
            if loads_since_report >= 4 {
                loads_since_report = 0;
                task.report(index as u32, Some(total), None);
            }
            let files = load_types(ctx, name);
            type_cache.insert(name.to_owned(), files.clone());
            files
        };
        match analyze(&source.path, &source.text, source.caret, &config, &mut load) {
            Ok(mut api) => {
                if !config.load_error.is_empty() && !api.warnings.contains(&config.load_error) {
                    api.warnings.insert(0, config.load_error.clone());
                }
                combined = Some(merge(combined, api));
            }
            Err(error) => errors.push(error),
        }
    }
    task.report(total, Some(total), None);
    match combined {
        Some(mut api) if !api.operations.is_empty() || api.focus_schema.is_some() => {
            for error in errors {
                if !api.warnings.contains(&error) {
                    api.warnings.push(error);
                }
            }
            Ok(api)
        }
        _ => {
            let mut message = if errors.len() == 1 {
                errors.remove(0)
            } else {
                errors.join("\n")
            };
            if !config.load_error.is_empty() {
                message = format!("{}\n{message}", config.load_error);
            }
            Err(message.into())
        }
    }
}

struct Source {
    path: String,
    text: String,
    caret: Option<(u32, u32)>,
}

fn sources(ctx: &Invocation) -> Result<Vec<Source>, Error> {
    let selected = ctx.selected_paths();
    if !selected.is_empty() {
        return project_sources(ctx, &selected);
    }
    let editor = ctx.editor().ok_or("no file is open")?;
    if editor.language() != "java" {
        return Err("EasyApi runs from a Java editor".into());
    }
    let document = editor.document()?;
    let caret = editor
        .selections()?
        .first()
        .map(|range| (range.start.line, range.start.character))
        .unwrap_or((0, 0));
    Ok(vec![Source {
        path: editor.path(),
        text: document.text,
        caret: Some(caret),
    }])
}

fn project_sources(ctx: &Invocation, selected: &[String]) -> Result<Vec<Source>, Error> {
    let Some(project) = ctx.project() else {
        return Err("select files inside a project".into());
    };
    let mut sources = Vec::new();
    for path in selected {
        if path.ends_with(".java") {
            if is_generated(path) {
                continue;
            }
            if let Ok(text) = project.read_file(path) {
                sources.push(Source {
                    path: path.clone(),
                    text,
                    caret: None,
                });
            }
            continue;
        }
        let glob = format!("{path}/**/*.java");
        let Ok(found) = project.find_files(&glob, 500) else {
            continue;
        };
        for file in found {
            if sources.len() >= 500 || is_generated(&file) {
                continue;
            }
            if let Ok(text) = project.read_file(&file) {
                sources.push(Source {
                    path: file,
                    text,
                    caret: None,
                });
            }
        }
    }
    Ok(sources)
}

fn merge(combined: Option<ApiFile>, extra: ApiFile) -> ApiFile {
    let Some(mut combined) = combined else {
        return extra;
    };
    combined.operations.extend(extra.operations);
    for (name, schema) in extra.schemas {
        combined.schemas.entry(name).or_insert(schema);
    }
    for (name, params) in extra.type_params {
        combined.type_params.entry(name).or_insert(params);
    }
    for warning in extra.warnings {
        if !combined.warnings.contains(&warning) {
            combined.warnings.push(warning);
        }
    }
    if combined.focus_schema.is_none() {
        combined.focus_schema = extra.focus_schema;
    }
    if combined.focus_request.is_none() {
        combined.focus_request = extra.focus_request;
    }
    if combined.focus_response.is_none() {
        combined.focus_response = extra.focus_response;
    }
    combined
}

fn choose(operations: &[Operation], confirm_first: bool) -> Result<Vec<Operation>, Error> {
    let chosen = if operations.len() > 1 {
        let mut items = Vec::with_capacity(operations.len() + 1);
        items.push(
            PickItem::new(
                "__all__",
                &format!(
                    "{} ({})",
                    crate::i18n::text("Select all", "全选"),
                    operations.len()
                ),
            )
            .description(&crate::i18n::text(
                "Include every listed API",
                "选中此项即选择列表中的全部接口",
            )),
        );
        items.extend(operations.iter().enumerate().map(|(index, operation)| {
            PickItem::new(&index.to_string(), &operation.urls.join(", "))
                .description(&format!("{} ({})", operation.file, operation.id))
        }));
        let Some(keys) = host::pick_many("Select APIs", &items)? else {
            return Ok(Vec::new());
        };
        if keys.iter().any(|key| key == "__all__") {
            operations.to_vec()
        } else {
            operations
                .iter()
                .enumerate()
                .filter(|(index, _)| keys.iter().any(|key| key == &index.to_string()))
                .map(|(_, operation)| operation.clone())
                .collect()
        }
    } else {
        operations.to_vec()
    };
    if chosen.is_empty() {
        return Ok(chosen);
    }
    if confirm_first {
        let body = chosen
            .iter()
            .flat_map(|operation| operation.urls.iter().cloned())
            .collect::<Vec<_>>()
            .join("\n");
        if !host::confirm("EasyApi", &body)? {
            return Ok(Vec::new());
        }
    }
    Ok(chosen)
}

fn one(api: &ApiFile, _request: bool) -> Result<Option<&Operation>, Error> {
    if api.operations.len() <= 1 {
        return Ok(api.operations.first());
    }
    let items: Vec<PickItem> = api
        .operations
        .iter()
        .enumerate()
        .map(|(index, operation)| PickItem::new(&index.to_string(), &operation.urls.join(", ")))
        .collect();
    let Some(key) = host::pick("Select an API", &items)? else {
        return Ok(None);
    };
    let index = key.parse::<usize>().unwrap_or(usize::MAX);
    Ok(api.operations.get(index))
}

fn deliver_copy(title: &str, copied: &str, warnings: &[String]) -> Result<(), Error> {
    host::copy_to_clipboard(copied)?;
    let (level, body) = if warnings.is_empty() {
        (NotificationLevel::Info, copied.to_owned())
    } else {
        (
            NotificationLevel::Warning,
            format!("{copied}\n\n{}", warnings.join("\n")),
        )
    };
    host::notify(level, title, &body);
    Ok(())
}

pub(crate) fn load_config(ctx: &Invocation) -> Config {
    let mut config = Config::default();
    if let Some(project) = ctx.project()
        && let Ok(root) = project.root()
    {
        let primary = format!("{root}/.easy-api.yaml");
        let fallbacks = [
            (".easy.api.yml", format!("{root}/.easy.api.yml")),
            (".easy.api.yaml", format!("{root}/.easy.api.yaml")),
        ];
        if let Ok(text) = project.read_file(&primary) {
            match config::parse_yaml(&text) {
                Ok(parsed) => config = parsed,
                Err(error) => {
                    config.load_error = format!(".easy-api.yaml was not applied: {error}");
                }
            }
            if config.load_error.is_empty()
                && (!config.yapi_server_set || !config.has_yapi_tokens())
            {
                for (_, path) in &fallbacks {
                    if let Ok(extra_text) = project.read_file(path)
                        && let Ok(extra) = config::parse_yaml(&extra_text)
                    {
                        merge_missing_yapi(&mut config, extra);
                        break;
                    }
                }
            }
        } else {
            for (label, path) in &fallbacks {
                if let Ok(text) = project.read_file(path) {
                    match config::parse_yaml(&text) {
                        Ok(parsed) => config = parsed,
                        Err(error) => {
                            config.load_error = format!("{label} was not applied: {error}");
                        }
                    }
                    break;
                }
            }
        }
    }
    if !config.server_set
        && let Some(value) = host::setting_string("serverBaseUrl")
        && !value.is_empty()
    {
        match config::check_http_base("serverBaseUrl", value.trim()) {
            Ok(()) => config.server = value.trim().to_owned(),
            Err(error) => note_config(
                &mut config,
                &format!("serverBaseUrl was not applied: {error}"),
            ),
        }
    }
    if !config.title_set
        && let Some(value) = host::setting_string("docTitle")
        && !value.is_empty()
    {
        config.title = value;
    }
    if !config.apifox_project_set
        && let Some(value) = host::setting_string("apifoxProjectId")
        && !value.is_empty()
    {
        match config::check_project_id(value.trim()) {
            Ok(()) => config.apifox_project_id = value.trim().to_owned(),
            Err(error) => note_config(
                &mut config,
                &format!("apifoxProjectId was not applied: {error}"),
            ),
        }
    }
    if !config.yapi_server_set
        && let Some(value) = host::setting_string("yapiServer")
        && !value.is_empty()
    {
        let value = value.trim().trim_end_matches('/');
        match config::check_http_base("yapiServer", value) {
            Ok(()) => config.yapi_server = value.to_owned(),
            Err(error) => note_config(&mut config, &format!("yapiServer was not applied: {error}")),
        }
    }
    config
}

fn note_config(config: &mut Config, message: &str) {
    if config.load_error.is_empty() {
        config.load_error = message.to_owned();
    }
}

fn merge_missing_yapi(config: &mut Config, extra: Config) {
    if !config.yapi_server_set && extra.yapi_server_set {
        config.yapi_server = extra.yapi_server;
        config.yapi_server_set = true;
    }
    if !config.has_yapi_tokens() {
        if !extra.yapi_token.is_empty() {
            config.yapi_token = extra.yapi_token;
        }
        if !extra.yapi_tokens.is_empty() {
            config.yapi_tokens = extra.yapi_tokens;
        }
    }
}

fn upload_yapi_batches(
    api: &ApiFile,
    server: &str,
    merge: &str,
    secret_name: &str,
    config: &Config,
) -> Result<String, Error> {
    if !config.has_yapi_tokens() {
        return crate::integrations::upload_yapi_with(api, server, merge, secret_name);
    }
    let mut groups: Vec<(Option<String>, Vec<Operation>)> = Vec::new();
    for operation in &api.operations {
        let token = config
            .resolve_yapi_token(&operation.module_name)
            .map(str::to_owned);
        if let Some((_, bucket)) = groups.iter_mut().find(|(key, _)| key == &token) {
            bucket.push(operation.clone());
        } else {
            groups.push((token, vec![operation.clone()]));
        }
    }
    let mut messages = Vec::new();
    for (token, operations) in groups {
        let mut batch = api.clone();
        batch.operations = operations;
        let message = crate::integrations::upload_yapi_with_token(
            &batch,
            server,
            merge,
            secret_name,
            token.as_deref(),
        )?;
        if message.is_empty() {
            if messages.is_empty() {
                return Ok(String::new());
            }
            messages.push("Remaining YApi upload batch(es) were cancelled.".into());
            break;
        }
        messages.push(message);
    }
    Ok(messages.join("\n\n"))
}

fn load_types(ctx: &Invocation, simple: &str) -> Vec<(String, String)> {
    let Some(project) = ctx.project() else {
        return Vec::new();
    };
    let Some(pattern) = java_type_glob(simple) else {
        return Vec::new();
    };
    let Ok(paths) = project.find_files(&pattern, 20) else {
        return Vec::new();
    };
    paths
        .into_iter()
        .filter(|path| !is_generated(path))
        .filter_map(|path| project.read_file(&path).ok().map(|text| (path, text)))
        .collect()
}

fn java_type_glob(simple: &str) -> Option<String> {
    if !simple.is_empty()
        && simple
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == '_' || ch == '$')
    {
        Some(format!("**/{simple}.java"))
    } else {
        None
    }
}

fn is_generated(path: &str) -> bool {
    let path = path.replace('\\', "/");
    [
        "/target/classes/",
        "/target/test-classes/",
        "/target/generated-sources/",
        "/target/generated-test-sources/",
        "/target/generated/",
        "/target/kapt/",
        "/build/classes/",
        "/build/generated/",
        "/build/tmp/",
        "/out/production/",
        "/out/test/",
        "/bin/main/",
        "/bin/test/",
    ]
    .iter()
    .any(|marker| path.contains(marker))
}

enum Render {
    Path,
    FullUrl,
    Signature,
    ResponseData,
    Markdown,
}

enum FieldFormat {
    TypeScript,
    Yaml,
    Markdown,
    Xml,
    Preview,
}

fn copy_rendered(ctx: &Invocation, kind: Render) -> Result<Option<String>, Error> {
    let api = parse_selection(ctx)?;
    let config = load_config(ctx);
    let Some(operation) = one(&api, false)? else {
        return Ok(None);
    };
    let text = match kind {
        Render::Path => crate::present::api_paths(operation),
        Render::FullUrl => crate::present::full_url(operation, &config),
        Render::Signature => crate::present::signature(operation),
        Render::ResponseData => crate::present::response_data(operation, &api, &config.wrappers)?,
        Render::Markdown => markdown(&ApiFile {
            operations: vec![operation.clone()],
            ..api.clone()
        }),
    };
    deliver_copy("EasyApi", &text, &api.warnings)?;
    Ok(Some(text))
}

fn fields_to(ctx: &Invocation, format: FieldFormat) -> Result<Option<String>, Error> {
    let api = parse_selection(ctx)?;
    let config = load_config(ctx);
    let Some(schema) = api.focus_schema.clone().or(api.focus_response.clone()) else {
        return Err("The caret is not inside a class, record, or interface with fields.".into());
    };
    let root = schema_name(&schema);
    let text = match format {
        FieldFormat::TypeScript => typescript(&schema, &api, &config),
        FieldFormat::Yaml => yaml_example(&schema, &api),
        FieldFormat::Markdown => markdown_table(&schema, &api),
        FieldFormat::Xml => xml_example(&schema, &api, &root),
        FieldFormat::Preview => {
            let mut out = typescript(&schema, &api, &config);
            out.push('\n');
            out.push_str(&markdown_table(&schema, &api));
            out
        }
    };
    if matches!(format, FieldFormat::Preview) {
        host::open_content_tab(&ContentTab {
            key: "easyapi-schema".into(),
            title: "Schema preview".into(),
            file_name: Some("schema.md".into()),
            language: Some("markdown".into()),
            content: text.clone(),
            read_only: true,
            actions: Vec::new(),
        })?;
    } else {
        deliver_copy("EasyApi", &text, &api.warnings)?;
    }
    Ok(Some(text))
}

fn schema_name(schema: &crate::model::Schema) -> String {
    match schema {
        crate::model::Schema::Ref(name) => name.clone(),
        crate::model::Schema::Inline(_) => "object".into(),
    }
}

fn inspect(ctx: &Invocation) -> Result<Option<String>, Error> {
    let api = parse_selection(ctx)?;
    let text = crate::present::inspect(&api);
    host::open_content_tab(&ContentTab {
        key: "easyapi-inspect".into(),
        title: crate::i18n::text("Inspect API", "检查接口"),
        file_name: Some("inspect.md".into()),
        language: Some("markdown".into()),
        content: text.clone(),
        read_only: true,
        actions: Vec::new(),
    })?;
    Ok(Some(text))
}

fn open_remote(ctx: &Invocation) -> Result<Option<String>, Error> {
    let api = parse_selection(ctx)?;
    let config = load_config(ctx);
    let Some(operation) = one(&api, false)? else {
        return Ok(None);
    };
    let verbs: Vec<String> = if operation.http_methods.is_empty() {
        vec!["GET".into()]
    } else {
        operation
            .http_methods
            .iter()
            .map(|method| method.as_str().to_owned())
            .collect()
    };
    let paths = if operation.paths.is_empty() {
        vec!["/".to_owned()]
    } else {
        operation.paths.clone()
    };
    let mut allowed = vec![api.server.as_str(), config.server.as_str()];
    if !config.yapi_server.is_empty() {
        allowed.push(config.yapi_server.as_str());
    }
    for profile in &config.profiles {
        if !profile.server.is_empty() {
            allowed.push(profile.server.as_str());
        }
    }
    for verb in &verbs {
        for path in &paths {
            let Some(url) = host::storage::get(&format!("easyapi.link:{verb} {path}"))? else {
                continue;
            };
            if !(url.starts_with("https://") || url.starts_with("http://")) {
                return Err("The saved remote link is not an http(s) URL.".into());
            }
            if !crate::present::remote_link_allowed(&url, &allowed) {
                return Err(
                    "The saved remote link is not on Apifox or a configured YApi/server host."
                        .into(),
                );
            }
            host::open_url(&url)?;
            return Ok(Some(url));
        }
    }
    Err("Upload this API first. EasyApi only opens a URL the platform returned; it does not guess one.".into())
}

fn repeat_last(ctx: &Invocation) -> Result<Option<String>, Error> {
    let Some(id) = host::storage::get("easyapi.last")? else {
        return Err("There is no previous EasyApi action to repeat.".into());
    };
    if id == "repeat-last" {
        return Err("There is no previous EasyApi action to repeat.".into());
    }
    run(&id, ctx, None)
}

fn upload_default(ctx: &Invocation) -> Result<Option<String>, Error> {
    let api = parse_selection(ctx)?;
    let config = load_config(ctx);
    if config.profiles.is_empty() {
        if !config.apifox_project_id.is_empty() && config.yapi_server.is_empty() {
            return upload(ctx, true);
        }
        if config.apifox_project_id.is_empty() && !config.yapi_server.is_empty() {
            return upload(ctx, false);
        }
        let Some(choice) = host::pick(
            "Upload to",
            &[
                PickItem::new("apifox", "Apifox"),
                PickItem::new("yapi", "YApi"),
            ],
        )?
        else {
            return Ok(None);
        };
        return upload(ctx, choice == "apifox");
    }
    upload_grouped(ctx, api, &config, None)
}

fn refuse_blocked(api: &ApiFile) -> Result<(), Error> {
    if !crate::present::blocks_upload(api) {
        return Ok(());
    }
    let error = api
        .warnings
        .iter()
        .find(|warning| crate::present::diagnostic_level(warning) == crate::present::Level::Error)
        .map(String::as_str)
        .unwrap_or("see Inspect API");
    Err(format!(
        "Upload is blocked because a parsed endpoint has an error. Run Inspect API. {error}"
    )
    .into())
}

fn upload_grouped(
    ctx: &Invocation,
    mut api: ApiFile,
    config: &crate::config::Config,
    platform: Option<&str>,
) -> Result<Option<String>, Error> {
    let _ = ctx;
    refuse_blocked(&api)?;
    let skipped = api
        .operations
        .iter()
        .filter(|operation| operation.outbound)
        .count();
    api.operations.retain(|operation| !operation.outbound);
    if api.operations.is_empty() {
        return Err(
            "Feign clients are outbound and are not uploaded with server controllers.".into(),
        );
    }
    let mut groups: Vec<(crate::config::Profile, Vec<Operation>)> = Vec::new();
    let mut unmatched = Vec::new();
    for operation in api.operations.clone() {
        let methods = operation
            .http_methods
            .iter()
            .map(crate::model::HttpMethod::as_str)
            .map(str::to_owned)
            .collect::<Vec<_>>();
        let key = crate::config::EndpointKey {
            package_name: &operation.package_name,
            module_name: &operation.module_name,
            paths: &operation.paths,
            methods: &methods,
        };
        match crate::config::route(config, key, platform) {
            crate::config::Route::One(profile) | crate::config::Route::Fallback(Some(profile)) => {
                if let Some((_, bucket)) =
                    groups.iter_mut().find(|(saved, _)| saved.id == profile.id)
                {
                    bucket.push(operation);
                } else {
                    groups.push((profile, vec![operation]));
                }
            }
            crate::config::Route::Choose(profiles) => {
                let labels = profiles
                    .iter()
                    .map(|profile| format!("{} ({})", profile.name, profile.platform))
                    .collect::<Vec<_>>()
                    .join(", ");
                unmatched.push(format!(
                    "{} matches more than one profile: {labels}",
                    operation.urls.join(", ")
                ));
            }
            crate::config::Route::Fallback(None) => {
                unmatched.push(format!(
                    "{} has no matching profile",
                    operation.urls.join(", ")
                ));
            }
        }
    }
    if !unmatched.is_empty() {
        return Err(unmatched.join("\n").into());
    }
    let mut plan = String::new();
    for (profile, operations) in &groups {
        plan.push_str(&format!(
            "{} → {}\n  {} API{}\n\n",
            profile.name,
            profile.platform,
            operations.len(),
            if operations.len() == 1 { "" } else { "s" }
        ));
        for operation in operations {
            let directory = crate::present::category_of(
                &operation.package_name,
                &operation.class_name,
                operation.paths.first().map(String::as_str).unwrap_or(""),
                &operation.module_name,
                profile,
            );
            plan.push_str(&format!(
                "  {}  {}\n",
                operation.urls.first().map(String::as_str).unwrap_or(""),
                directory
            ));
        }
        plan.push('\n');
    }
    if skipped > 0 {
        plan.push_str(&format!(
            "{skipped} Feign client method(s) were left out.\n"
        ));
    }
    plan.push_str("Tags are sent as written. A slash is not a promise that the platform stores nested folders.\n");
    if !host::confirm("EasyApi upload", &plan)? {
        return Ok(None);
    }
    let mut lines = Vec::new();
    for (profile, operations) in groups {
        let mut batch = api.clone();
        batch.operations = operations;
        for operation in &mut batch.operations {
            if !profile.category_strategy.is_empty() {
                let directory = crate::present::category_of(
                    &operation.package_name,
                    &operation.class_name,
                    operation.paths.first().map(String::as_str).unwrap_or(""),
                    &operation.module_name,
                    &profile,
                );
                if !directory.is_empty() {
                    operation.tags = vec![directory];
                    operation.explicit_tags = true;
                }
            }
        }
        let secret = if profile.token_ref.is_empty() {
            if profile.platform.eq_ignore_ascii_case("apifox") {
                "apifox-token"
            } else {
                "yapi-token"
            }
        } else {
            profile.token_ref.as_str()
        };
        let message = if profile.platform.eq_ignore_ascii_case("apifox") {
            let project = if profile.project_id.is_empty() {
                config.apifox_project_id.as_str()
            } else {
                profile.project_id.as_str()
            };
            crate::integrations::upload_apifox_with(&batch, project, &profile.strategy, secret)?
        } else {
            let server = if profile.server.is_empty() {
                config.yapi_server.as_str()
            } else {
                profile.server.as_str()
            };
            if !profile.token_ref.is_empty() {
                crate::integrations::upload_yapi_with(&batch, server, &profile.strategy, secret)?
            } else {
                upload_yapi_batches(&batch, server, &profile.strategy, secret, config)?
            }
        };
        if message.is_empty() {
            return Ok(None);
        }
        lines.push(format!(
            "{} / {}\n{message}",
            profile.platform, profile.name
        ));
    }
    let message = lines.join("\n\n");
    host::notify(NotificationLevel::Info, "EasyApi", &message);
    Ok(Some(message))
}

fn migrate_easyyapi(ctx: &Invocation) -> Result<Option<String>, Error> {
    let Some(project) = ctx.project() else {
        return Err("Open a project first.".into());
    };
    let root = project.root()?;
    let source = project
        .read_file(&format!("{root}/.easy.api.config"))
        .map_err(|_| "No .easy.api.config was found in the project root.".to_owned())?;
    let migration = crate::migrate::migrate_properties(&source);
    let preview = format!(
        "{}\n\n{}",
        crate::migrate::report(&migration),
        migration.yaml
    );
    host::open_content_tab(&ContentTab {
        key: "easyapi-migrate".into(),
        title: "EasyYapi migration".into(),
        file_name: Some("migrated.easy-api.yaml".into()),
        language: Some("yaml".into()),
        content: preview.clone(),
        read_only: true,
        actions: Vec::new(),
    })?;
    if !host::confirm(
        "Save the converted EasyApi config?",
        "The original .easy.api.config is not modified. A new file is written only if .easy-api.yaml does not already exist.",
    )? {
        return Ok(Some(preview));
    }
    let destination = format!("{root}/.easy-api.yaml");
    if project.read_file(&destination).is_ok() {
        let sibling = format!("{root}/easy-api/migrated.easy-api.yaml");
        project.write_file(&sibling, &migration.yaml)?;
        return Ok(Some(format!(
            "Converted: {}\nPartial: {}\nUnsupported: {}\n\n.easy-api.yaml already exists, so the result was written to {sibling}.",
            migration.converted,
            migration.partial,
            migration.unsupported.len()
        )));
    }
    project.write_file(&destination, &migration.yaml)?;
    Ok(Some(format!(
        "Converted: {}\nPartial: {}\nUnsupported: {}\n\nWrote {destination}.",
        migration.converted,
        migration.partial,
        migration.unsupported.len()
    )))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::java::position;
    use openidea_plugin::mock::MockHost;
    use openidea_plugin::{Error, HttpResponse, NotificationLevel};
    use std::fs;
    use std::path::PathBuf;

    #[test]
    fn fixtures_match_their_expected_url_or_error() {
        let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
        let mut seen = 0;
        for entry in fs::read_dir(&dir).unwrap() {
            let path = entry.unwrap().path();
            if path.extension().and_then(|ext| ext.to_str()) != Some("java") {
                continue;
            }
            seen += 1;
            let raw = fs::read_to_string(&path).unwrap();
            let (source, line, column) = strip_caret(&raw, &path);
            let stem = path.file_stem().unwrap().to_string_lossy();
            let result = copy_source(&source, line, column);
            if let Ok(expected) = fs::read_to_string(dir.join(format!("{stem}.url"))) {
                let expected = expected.replace("\r\n", "\n");
                let copied = result.unwrap_or_else(|err| panic!("{}: {err}", path.display()));
                assert_eq!(
                    copied.as_deref(),
                    Some(expected.trim_end_matches('\n')),
                    "{}",
                    path.display()
                );
                let note = last_notification();
                if let Ok(warning) = fs::read_to_string(dir.join(format!("{stem}.warn"))) {
                    assert_eq!(note.0, NotificationLevel::Warning, "{}", path.display());
                    assert!(
                        note.1.contains(warning.trim()),
                        "{}\n{}",
                        path.display(),
                        note.1
                    );
                } else {
                    assert_eq!(
                        note.0,
                        NotificationLevel::Info,
                        "{}: {}",
                        path.display(),
                        note.1
                    );
                }
            } else if let Ok(expected) = fs::read_to_string(dir.join(format!("{stem}.err"))) {
                let expected = expected.replace("\r\n", "\n");
                let err = result.expect_err(&path.display().to_string());
                assert_eq!(
                    err.to_string(),
                    expected.trim_end_matches('\n'),
                    "{}",
                    path.display()
                );
            } else {
                panic!(
                    "{} has neither a .url nor a .err expectation",
                    path.display()
                );
            }
        }
        assert!(seen >= 8, "expected the Java fixtures, found {seen}");
    }

    #[test]
    fn generated_output_is_not_a_package_named_target() {
        assert!(is_generated(
            "/repo/app/target/classes/com/example/OrdersController.java"
        ));
        assert!(is_generated(
            r"C:\repo\app\build\generated\com\example\OrdersController.java"
        ));
        assert!(!is_generated(
            "/repo/app/src/main/java/com/target/OrdersController.java"
        ));
        assert!(java_type_glob("UserVO").is_some());
        assert!(java_type_glob("*").is_none());
        assert!(java_type_glob("../Secret").is_none());
    }

    #[test]
    fn a_broken_config_blocks_upload_and_a_pick_selects_one_overload() {
        let host = MockHost::install();
        host.add_file(
            "/project/.easy-api.yaml",
            "apifox:\n  projectId: \"42/../9\"\n",
        );
        host.add_file(
            "/project/src/main/java/com/target/KeepController.java",
            "package com.target;\nimport org.springframework.web.bind.annotation.*;\n@RestController\nclass KeepController {\n    @GetMapping(\"/keep\")\n    void keep() {}\n}\n",
        );
        host.add_file(
            "/project/target/classes/com/example/SkipController.java",
            "package com.example;\nimport org.springframework.web.bind.annotation.*;\n@RestController\nclass SkipController {\n    @GetMapping(\"/skip\")\n    void skip() {}\n}\n",
        );
        host.add_file(
            "/project/src/main/java/com/example/UserClient.java",
            "package com.example;\nimport org.springframework.web.bind.annotation.*;\nimport org.springframework.cloud.openfeign.FeignClient;\n@FeignClient(name = \"users\", path = \"/api\")\ninterface UserClient {\n    @GetMapping(\"/users\")\n    String get();\n}\n",
        );
        let listed = endpoints(&host.invocation()).unwrap();
        let paths: Vec<_> = listed.iter().map(|item| item.path.clone()).collect();
        assert!(paths.iter().any(|path| path == "/keep"), "{paths:?}");
        assert!(!paths.iter().any(|path| path == "/skip"), "{paths:?}");
        assert!(
            listed.iter().any(|item| item.framework == "Feign"),
            "{listed:?}"
        );
        let source = "\
import org.springframework.web.bind.annotation.*;
@RestController
class Orders {
    @GetMapping(\"/a\")
    void list() {}
    @GetMapping(\"/b\")
    void list(@RequestParam String id) {}
}
";
        host.open_editor("/project/src/Orders.java", "java", source, &[(1, 6, 1, 6)]);
        host.answer_next_prompt(Some(&["0"]));
        host.answer_next_prompt(Some(&["ok"]));
        let json = run("export-openapi-json", &host.invocation(), None)
            .unwrap()
            .unwrap();
        assert!(json.contains("\"/a\""), "{json}");
        assert!(!json.contains("\"/b\""), "{json}");
        let note = host.notifications().last().unwrap().body.clone();
        assert!(note.contains("was not applied"), "{note}");
        host.answer_next_prompt(Some(&["0"]));
        host.answer_next_prompt(Some(&["ok"]));
        let blocked = run("upload-apifox", &host.invocation(), None).unwrap_err();
        assert!(
            blocked.to_string().contains("Upload is blocked"),
            "{blocked}"
        );
    }

    #[test]
    fn a_non_java_editor_is_rejected() {
        let host = MockHost::install();
        host.open_editor("/project/A.kt", "kotlin", "class A", &[(0, 0, 0, 0)]);
        let err = run("copy-api-url", &host.invocation(), None).unwrap_err();
        assert_eq!(err.to_string(), "EasyApi runs from a Java editor");
    }

    #[test]
    fn missing_clipboard_permission_fails_the_command() {
        let host = MockHost::install().with_capabilities(&["editor.read"]);
        let source = "\
@org.springframework.web.bind.annotation.RestController
class Health {
    @org.springframework.web.bind.annotation.GetMapping(\"/health\")
    void health() {}
}
";
        host.open_editor("/project/Health.java", "java", source, &[(2, 4, 2, 4)]);
        let err = run("copy-api-url", &host.invocation(), None).unwrap_err();
        assert_eq!(err, Error::Denied("clipboard".into()));
        assert!(host.clipboard().is_none());
    }

    #[test]
    fn preview_returns_markdown_for_the_method() {
        let host = MockHost::install();
        host.open_editor("/project/A.java", "java", preview_source(), &[(3, 4, 3, 4)]);
        let text = run("preview-api", &host.invocation(), None)
            .unwrap()
            .unwrap();
        assert!(text.contains("## GET /books"), "{text}");
        assert!(text.contains("Page of books"), "{text}");
    }

    #[test]
    fn export_and_upload_use_the_same_document() {
        let host = MockHost::install().with_capabilities(&[
            "editor.read",
            "clipboard",
            "project.read",
            "project.write",
            "secrets",
            "net:api.apifox.com",
            "net:localhost",
        ]);
        host.declare_secret("apifox-token");
        host.declare_secret("yapi-token");
        host.set_secret("apifox-token", "test-token");
        host.add_file("/project/.easy-api.yaml", "apifox:\n  projectId: \"42\"\n  overwrite: OVERWRITE_EXISTING\nyapi:\n  server: http://localhost:3000\n  merge: good\n");
        host.add_file(
            "/project/src/UserVO.java",
            "package shop;\nclass UserVO { private String name; }\n",
        );
        host.open_editor(
            "/project/src/UserController.java",
            "java",
            upload_source(),
            &[(4, 8, 4, 8)],
        );
        host.answer_next_prompt(Some(&["ok"]));
        let json = run("export-openapi-json", &host.invocation(), None)
            .unwrap()
            .unwrap();
        let parsed: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert_eq!(
            parsed["paths"]["/users"]["get"]["operationId"],
            "UserController_list_GET"
        );
        assert!(parsed["components"]["schemas"]["UserVO"].is_object());
        assert_eq!(host.clipboard().as_deref(), Some(json.as_str()));

        host.answer_next_prompt(Some(&["ok"]));
        host.on_fetch(|request| {
            assert!(
                request
                    .headers
                    .iter()
                    .any(|(name, value)| name == "Authorization" && value == "Bearer test-token"),
                "{:?}",
                request.headers
            );
            assert!(
                request
                    .headers
                    .iter()
                    .any(|(name, value)| name == "X-Apifox-Api-Version" && value == "2024-03-28")
            );
            assert!(
                request
                    .body
                    .as_ref()
                    .unwrap()
                    .windows(6)
                    .any(|window| window == b"UserVO")
            );
            Ok(HttpResponse {
                status: 200,
                headers: Vec::new(),
                body: b"{}".to_vec(),
            })
        });
        let message = run("upload-apifox", &host.invocation(), None)
            .unwrap()
            .unwrap();
        assert!(message.contains("Apifox"), "{message}");

        host.answer_next_prompt(Some(&["ok"]));
        host.answer_next_prompt(Some(&["project-token"]));
        host.on_fetch(|_request| {
            Ok(HttpResponse {
                status: 200,
                headers: Vec::new(),
                body: b"{}".to_vec(),
            })
        });
        let message = run("upload-yapi", &host.invocation(), None)
            .unwrap()
            .unwrap();
        assert!(message.contains("YApi"), "{message}");
        assert!(!message.contains("project-token"));
        let sent = host.requests();
        let yapi = sent.last().unwrap();
        let body = String::from_utf8(yapi.body.clone().unwrap()).unwrap();
        assert!(body.contains("token=project-token"), "{body}");
        assert!(body.contains("type=swagger"), "{body}");
        assert!(
            yapi.url.contains("localhost:3000/api/open/import_data"),
            "{}",
            yapi.url
        );
    }

    #[test]
    fn class_level_post_is_exported_and_uploaded_as_post() {
        assert_orders_post(class_post_source(false));
        assert_orders_post(class_post_source(true));
    }

    fn assert_orders_post(source: &str) {
        let host = MockHost::install().with_capabilities(&[
            "editor.read",
            "clipboard",
            "project.read",
            "project.write",
            "secrets",
            "net:api.apifox.com",
        ]);
        host.declare_secret("apifox-token");
        host.set_secret("apifox-token", "test-token");
        host.add_file(
            "/project/.easy-api.yaml",
            "apifox:\n  projectId: \"42\"\n  overwrite: OVERWRITE_EXISTING\n",
        );
        host.open_editor(
            "/project/src/OrdersController.java",
            "java",
            source,
            &[(5, 18, 5, 18)],
        );
        host.answer_next_prompt(Some(&["ok"]));
        let json = run("export-openapi-json", &host.invocation(), None)
            .unwrap()
            .unwrap();
        let parsed: serde_json::Value = serde_json::from_str(&json).unwrap();
        let path = &parsed["paths"]["/orders/create"];
        assert!(path.get("get").is_none(), "{path}");
        assert_eq!(path["post"]["operationId"], "OrdersController_create_POST");

        host.answer_next_prompt(Some(&["ok"]));
        host.on_fetch(|request| {
            let raw = String::from_utf8(request.body.clone().unwrap()).unwrap();
            let envelope: serde_json::Value = serde_json::from_str(&raw).unwrap();
            let document: serde_json::Value =
                serde_json::from_str(envelope["input"].as_str().unwrap()).unwrap();
            let path = &document["paths"]["/orders/create"];
            assert!(path.get("get").is_none(), "{document}");
            assert_eq!(path["post"]["operationId"], "OrdersController_create_POST");
            Ok(HttpResponse {
                status: 200,
                headers: Vec::new(),
                body: b"{}".to_vec(),
            })
        });
        let message = run("upload-apifox", &host.invocation(), None)
            .unwrap()
            .unwrap();
        assert_eq!(message, "Uploaded to Apifox (200).");
    }

    #[test]
    fn class_and_method_verbs_are_exported_and_uploaded_as_a_union() {
        assert_union(union_source(true), &["get", "post"], &["put"]);
        assert_union(union_source(false), &["get", "post"], &["put"]);
    }

    fn assert_union(source: &str, present: &[&str], absent: &[&str]) {
        let host = MockHost::install().with_capabilities(&[
            "editor.read",
            "clipboard",
            "project.read",
            "project.write",
            "secrets",
            "net:api.apifox.com",
        ]);
        host.declare_secret("apifox-token");
        host.set_secret("apifox-token", "test-token");
        host.add_file(
            "/project/.easy-api.yaml",
            "apifox:\n  projectId: \"42\"\n  overwrite: OVERWRITE_EXISTING\n",
        );
        host.open_editor(
            "/project/src/OrdersController.java",
            "java",
            source,
            &[(5, 18, 5, 18)],
        );
        host.answer_next_prompt(Some(&["ok"]));
        let json = run("export-openapi-json", &host.invocation(), None)
            .unwrap()
            .unwrap();
        assert_verbs(&json, present, absent);

        let curl = run("copy-curl", &host.invocation(), None).unwrap().unwrap();
        for verb in present {
            assert!(
                curl.contains(&format!("-X {}", verb.to_uppercase())),
                "{curl}"
            );
        }
        for verb in absent {
            assert!(
                !curl.contains(&format!("-X {}", verb.to_uppercase())),
                "{curl}"
            );
        }

        let present = present
            .iter()
            .map(|verb| (*verb).to_owned())
            .collect::<Vec<_>>();
        let absent = absent
            .iter()
            .map(|verb| (*verb).to_owned())
            .collect::<Vec<_>>();
        host.answer_next_prompt(Some(&["ok"]));
        host.on_fetch(move |request| {
            let raw = String::from_utf8(request.body.clone().unwrap()).unwrap();
            let envelope: serde_json::Value = serde_json::from_str(&raw).unwrap();
            let document = envelope["input"].as_str().unwrap().to_owned();
            assert_verbs(
                &document,
                &present.iter().map(String::as_str).collect::<Vec<_>>(),
                &absent.iter().map(String::as_str).collect::<Vec<_>>(),
            );
            Ok(HttpResponse {
                status: 200,
                headers: Vec::new(),
                body: b"{}".to_vec(),
            })
        });
        let message = run("upload-apifox", &host.invocation(), None)
            .unwrap()
            .unwrap();
        assert_eq!(message, "Uploaded to Apifox (200).");
    }

    fn assert_verbs(document: &str, present: &[&str], absent: &[&str]) {
        let parsed: serde_json::Value = serde_json::from_str(document).unwrap();
        let path = &parsed["paths"]["/orders/create"];
        for verb in present {
            assert!(path.get(*verb).is_some(), "{path}");
            assert_eq!(
                path[*verb]["operationId"],
                format!("OrdersController_create_{}", verb.to_uppercase())
            );
        }
        for verb in absent {
            assert!(path.get(*verb).is_none(), "{path}");
        }
    }

    fn union_source(subset: bool) -> &'static str {
        if subset {
            "\
package shop;
@org.springframework.web.bind.annotation.RestController
@org.springframework.web.bind.annotation.RequestMapping(path=\"/orders\", method={org.springframework.web.bind.annotation.RequestMethod.GET, org.springframework.web.bind.annotation.RequestMethod.POST})
class OrdersController {
    @org.springframework.web.bind.annotation.PostMapping(\"/create\")
    public String create() { return \"ok\"; }
}
"
        } else {
            "\
package shop;
@org.springframework.web.bind.annotation.RestController
@org.springframework.web.bind.annotation.RequestMapping(path=\"/orders\", method=org.springframework.web.bind.annotation.RequestMethod.GET)
class OrdersController {
    @org.springframework.web.bind.annotation.PostMapping(\"/create\")
    public String create() { return \"ok\"; }
}
"
        }
    }

    fn class_post_source(explicit_method: bool) -> &'static str {
        if explicit_method {
            "\
package shop;
@org.springframework.web.bind.annotation.RestController
@org.springframework.web.bind.annotation.RequestMapping(path=\"/orders\", method=org.springframework.web.bind.annotation.RequestMethod.POST)
class OrdersController {
    @org.springframework.web.bind.annotation.PostMapping(\"/create\")
    public String create() { return \"ok\"; }
}
"
        } else {
            "\
package shop;
@org.springframework.web.bind.annotation.RestController
@org.springframework.web.bind.annotation.RequestMapping(path=\"/orders\", method=org.springframework.web.bind.annotation.RequestMethod.POST)
class OrdersController {
    @org.springframework.web.bind.annotation.RequestMapping(\"/create\")
    public String create() { return \"ok\"; }
}
"
        }
    }

    fn preview_source() -> &'static str {
        "\
package shop;
@org.springframework.web.bind.annotation.RestController
class BookController {
    /** Page of books. */
    @org.springframework.web.bind.annotation.GetMapping(\"/books\")
    void books() {}
}
"
    }

    fn upload_source() -> &'static str {
        "\
package shop;
@org.springframework.web.bind.annotation.RestController
class UserController {
    @org.springframework.web.bind.annotation.GetMapping(\"/users\")
    UserVO list() { return null; }
}
"
    }

    fn copy_source(source: &str, line: u32, column: u32) -> Result<Option<String>, Error> {
        let host = MockHost::install();
        host.open_editor(
            "/project/src/main/java/Demo.java",
            "java",
            source,
            &[(line, column, line, column)],
        );
        let result = run("copy-api-url", &host.invocation(), None);
        if let Ok(copied) = &result {
            assert_eq!(host.clipboard().as_deref(), copied.as_deref());
        }
        LAST_NOTE.with(|note| {
            *note.borrow_mut() = host
                .notifications()
                .last()
                .map(|note| (note.level, note.body.clone()));
        });
        result
    }

    fn last_notification() -> (NotificationLevel, String) {
        LAST_NOTE.with(|note| note.borrow().clone().expect("notification"))
    }

    thread_local! {
        static LAST_NOTE: std::cell::RefCell<Option<(NotificationLevel, String)>> = const { std::cell::RefCell::new(None) };
    }

    #[test]
    fn yaml_server_wins_and_the_setting_fills_a_gap() {
        let host = MockHost::install();
        host.open_editor("/project/A.java", "java", "class A {}", &[(0, 0, 0, 0)]);
        host.add_file("/project/.easy-api.yaml", "server: http://from-yaml\n");
        host.set_setting("serverBaseUrl", "\"http://from-setting\"");
        assert_eq!(load_config(&host.invocation()).server, "http://from-yaml");

        let host = MockHost::install();
        host.open_editor("/project/A.java", "java", "class A {}", &[(0, 0, 0, 0)]);
        host.set_setting("serverBaseUrl", "\"http://from-setting\"");
        assert_eq!(
            load_config(&host.invocation()).server,
            "http://from-setting"
        );
    }

    #[test]
    fn load_config_reads_easy_api_yml_and_merges_missing_yapi_fields() {
        // Fallback to .easy.api.yml when .easy-api.yaml does not exist.
        let host = MockHost::install();
        host.open_editor("/project/A.java", "java", "class A {}", &[(0, 0, 0, 0)]);
        host.add_file(
            "/project/.easy.api.yml",
            r#"
yapi:
    server: https://yapi.example.com
    token:
        micro-services.aftersales-service.main: tok-aftersales
"#,
        );
        let cfg = load_config(&host.invocation());
        assert_eq!(cfg.yapi_server, "https://yapi.example.com");
        assert!(cfg.yapi_server_set);
        assert_eq!(
            cfg.resolve_yapi_token("aftersales-service"),
            Some("tok-aftersales")
        );

        // Coexistence: .easy-api.yaml takes precedence, .easy.api.yml fills missing yapi tokens/server.
        let host = MockHost::install();
        host.open_editor("/project/A.java", "java", "class A {}", &[(0, 0, 0, 0)]);
        host.add_file(
            "/project/.easy-api.yaml",
            "server: http://localhost:9000\nyapi:\n  server: https://primary-yapi.example.com\n",
        );
        host.add_file(
            "/project/.easy.api.yml",
            r#"
yapi:
    server: https://fallback-yapi.example.com
    token:
        micro-services.order-service.main: tok-order
"#,
        );
        let cfg = load_config(&host.invocation());
        assert_eq!(cfg.server, "http://localhost:9000");
        assert_eq!(cfg.yapi_server, "https://primary-yapi.example.com");
        assert_eq!(cfg.resolve_yapi_token("order-service"), Some("tok-order"));

        // Broken .easy-api.yaml must not merge .easy.api.yml.
        let host = MockHost::install();
        host.open_editor("/project/A.java", "java", "class A {}", &[(0, 0, 0, 0)]);
        host.add_file(
            "/project/.easy-api.yaml",
            "apifox:\n  projectId: \"42/../9\"\n",
        );
        host.add_file(
            "/project/.easy.api.yml",
            "yapi:\n    server: https://fallback-yapi.example.com\n    token: should-not-load\n",
        );
        let cfg = load_config(&host.invocation());
        assert!(!cfg.load_error.is_empty());
        assert!(cfg.yapi_server.is_empty());
        assert!(!cfg.has_yapi_tokens());
    }

    #[test]
    fn upload_yapi_uses_module_tokens_from_easy_api_yml_without_prompt_or_leak() {
        let aftersales_src = r#"
package com.example.aftersales;
import org.springframework.web.bind.annotation.*;
@RestController
class AftersalesController {
    @GetMapping("/aftersales/list")
    String list() { return "ok"; }
}
"#;
        let order_src = r#"
package com.example.order;
import org.springframework.web.bind.annotation.*;
@RestController
class OrderController {
    @GetMapping("/orders/list")
    String list() { return "ok"; }
}
"#;
        let unknown_src = r#"
package com.example.other;
import org.springframework.web.bind.annotation.*;
@RestController
class OtherController {
    @GetMapping("/other/list")
    String list() { return "ok"; }
}
"#;
        let easy_api_yml = r#"
yapi:
    server: http://localhost:3000
    token:
        micro-services.aftersales-service.main: secret-aftersales-tok
        micro-services.order-service.main: secret-order-tok
"#;

        // 1. Single module: auto-matched token, no input prompt, no token leakage.
        let host = MockHost::install().with_capabilities(&[
            "editor.read",
            "project.read",
            "secrets",
            "net:localhost",
        ]);
        host.add_file("/project/.easy.api.yml", easy_api_yml);
        host.open_editor(
            "/project/aftersales-service/src/main/java/com/example/aftersales/AftersalesController.java",
            "java",
            aftersales_src,
            &[(5, 8, 5, 8)],
        );
        // Only the upload confirmation prompt is answered; NO token input prompt is queued!
        host.answer_next_prompt(Some(&["ok"]));
        host.on_fetch(|_request| {
            Ok(HttpResponse {
                status: 200,
                headers: Vec::new(),
                body: b"{\"errcode\":0,\"errmsg\":\"ok\"}".to_vec(),
            })
        });
        let message = run("upload-yapi", &host.invocation(), None)
            .unwrap()
            .unwrap();
        assert!(message.contains("YApi"), "{message}");
        assert!(!message.contains("secret-aftersales-tok"), "{message}");
        for note in host.notifications() {
            assert!(
                !note.body.contains("secret-aftersales-tok"),
                "{}",
                note.body
            );
        }
        let sent = host.requests();
        let imports: Vec<_> = sent
            .iter()
            .filter(|req| req.url.contains("/api/open/import_data"))
            .collect();
        assert_eq!(imports.len(), 1);
        let body = String::from_utf8(imports[0].body.clone().unwrap()).unwrap();
        assert!(body.contains("token=secret-aftersales-tok"), "{body}");
        assert!(body.contains("%2Faftersales%2Flist"), "{body}");

        // 2. Multi-module batch: each module uploads with its own token.
        let host = MockHost::install().with_capabilities(&[
            "editor.read",
            "project.read",
            "secrets",
            "net:localhost",
        ]);
        host.add_file("/project/.easy.api.yml", easy_api_yml);
        let p_aftersales = "/project/aftersales-service/src/main/java/com/example/aftersales/AftersalesController.java";
        let p_order = "/project/order-service/src/main/java/com/example/order/OrderController.java";
        host.add_file(p_aftersales, aftersales_src);
        host.add_file(p_order, order_src);
        host.select_paths(&[p_aftersales, p_order]);
        // Pick both APIs + confirm; NO token input prompts queued.
        host.answer_next_prompt(Some(&["0", "1"]));
        host.answer_next_prompt(Some(&["ok"]));
        host.on_fetch(|_request| {
            Ok(HttpResponse {
                status: 200,
                headers: Vec::new(),
                body: b"{\"errcode\":0,\"errmsg\":\"ok\"}".to_vec(),
            })
        });
        let message = run("upload-yapi", &host.invocation(), None)
            .unwrap()
            .unwrap();
        assert!(!message.contains("secret-aftersales-tok"), "{message}");
        assert!(!message.contains("secret-order-tok"), "{message}");
        for note in host.notifications() {
            assert!(
                !note.body.contains("secret-aftersales-tok"),
                "{}",
                note.body
            );
            assert!(!note.body.contains("secret-order-tok"), "{}", note.body);
        }
        let sent = host.requests();
        let imports: Vec<_> = sent
            .iter()
            .filter(|req| req.url.contains("/api/open/import_data"))
            .collect();
        assert_eq!(imports.len(), 2, "expected 2 module batches");
        let first_body = String::from_utf8(imports[0].body.clone().unwrap()).unwrap();
        let second_body = String::from_utf8(imports[1].body.clone().unwrap()).unwrap();
        assert!(
            first_body.contains("token=secret-aftersales-tok"),
            "{first_body}"
        );
        assert!(first_body.contains("%2Faftersales%2Flist"), "{first_body}");
        assert!(
            second_body.contains("token=secret-order-tok"),
            "{second_body}"
        );
        assert!(second_body.contains("%2Forders%2Flist"), "{second_body}");

        // 3. Unmatched module: falls back to prompting the user for the token.
        let host = MockHost::install().with_capabilities(&[
            "editor.read",
            "project.read",
            "secrets",
            "net:localhost",
        ]);
        host.declare_secret("yapi-token");
        host.add_file("/project/.easy.api.yml", easy_api_yml);
        host.open_editor(
            "/project/unknown-service/src/main/java/com/example/other/OtherController.java",
            "java",
            unknown_src,
            &[(5, 8, 5, 8)],
        );
        host.answer_next_prompt(Some(&["ok"]));
        host.answer_next_prompt(Some(&["manual-prompt-tok"]));
        host.on_fetch(|_request| {
            Ok(HttpResponse {
                status: 200,
                headers: Vec::new(),
                body: b"{\"errcode\":0,\"errmsg\":\"ok\"}".to_vec(),
            })
        });
        let message = run("upload-yapi", &host.invocation(), None)
            .unwrap()
            .unwrap();
        assert!(!message.contains("manual-prompt-tok"), "{message}");
        let sent = host.requests();
        let imports: Vec<_> = sent
            .iter()
            .filter(|req| req.url.contains("/api/open/import_data"))
            .collect();
        assert_eq!(imports.len(), 1);
        let body = String::from_utf8(imports[0].body.clone().unwrap()).unwrap();
        assert!(body.contains("token=manual-prompt-tok"), "{body}");

        // 4. Partial cancel: first matched batch succeeds, second unmatched batch is cancelled;
        //    keep the first batch's result and note the cancellation.
        let host = MockHost::install().with_capabilities(&[
            "editor.read",
            "project.read",
            "secrets",
            "net:localhost",
        ]);
        host.declare_secret("yapi-token");
        host.add_file("/project/.easy.api.yml", easy_api_yml);
        let p_aftersales = "/project/aftersales-service/src/main/java/com/example/aftersales/AftersalesController.java";
        let p_unknown =
            "/project/unknown-service/src/main/java/com/example/other/OtherController.java";
        host.add_file(p_aftersales, aftersales_src);
        host.add_file(p_unknown, unknown_src);
        host.select_paths(&[p_aftersales, p_unknown]);
        host.answer_next_prompt(Some(&["0", "1"]));
        host.answer_next_prompt(Some(&["ok"]));
        // Cancel the token prompt for the unmatched batch.
        host.answer_next_prompt(None);
        host.on_fetch(|_request| {
            Ok(HttpResponse {
                status: 200,
                headers: Vec::new(),
                body: b"{\"errcode\":0,\"errmsg\":\"ok\"}".to_vec(),
            })
        });
        let message = run("upload-yapi", &host.invocation(), None)
            .unwrap()
            .unwrap();
        assert!(message.contains("Uploaded to YApi (200)."), "{message}");
        assert!(message.contains("cancelled"), "{message}");
        assert!(!message.contains("secret-aftersales-tok"), "{message}");
    }

    #[test]
    fn upload_on_dto_returns_error_instead_of_silent_none() {
        let host = MockHost::install();
        host.add_file(
            "/project/.easy-api.yaml",
            "yapi:\n  server: http://localhost:3000\n",
        );
        host.open_editor(
            "/project/src/UserDTO.java",
            "java",
            "class UserDTO { private String name; }\n",
            &[(0, 6, 0, 6)],
        );
        let err = run("upload-yapi", &host.invocation(), None).unwrap_err();
        assert!(err.to_string().contains("no Spring MVC endpoint"), "{err}");
    }

    #[test]
    fn choose_select_all_returns_every_operation_and_index_selection_stays_intact() {
        let source = r#"
import org.springframework.web.bind.annotation.*;
@RestController
class MultiController {
    @GetMapping("/a")
    void a() {}
    @PostMapping("/b")
    void b() {}
    @DeleteMapping("/c")
    void c() {}
}
"#;
        let api = analyze(
            "/MultiController.java",
            source,
            None,
            &Config::default(),
            &mut |_| Vec::new(),
        )
        .unwrap();
        assert_eq!(api.operations.len(), 3);

        // Selecting "__all__" returns all 3 operations.
        let host = MockHost::install();
        host.answer_next_prompt(Some(&["__all__"]));
        let all = choose(&api.operations, false).unwrap();
        assert_eq!(all.len(), 3);
        assert_eq!(all[0].method_name, "a");
        assert_eq!(all[1].method_name, "b");
        assert_eq!(all[2].method_name, "c");

        // Selecting "0" still returns only the first operation.
        host.answer_next_prompt(Some(&["0"]));
        let first = choose(&api.operations, false).unwrap();
        assert_eq!(first.len(), 1);
        assert_eq!(first[0].method_name, "a");
    }

    fn strip_caret(raw: &str, path: &std::path::Path) -> (String, u32, u32) {
        const MARKER: &str = "/*^*/";
        let byte = raw
            .find(MARKER)
            .unwrap_or_else(|| panic!("{} is missing {MARKER}", path.display()));
        let source = raw.replacen(MARKER, "", 1);
        let pos = position(&source, byte);
        (source, pos.line, pos.character)
    }
}

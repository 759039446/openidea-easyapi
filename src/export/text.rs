//! Markdown, cURL, JSON examples, and an IntelliJ `.http` request.

use serde_json::{Map, Value, json};

use crate::export::openapi::{reachable, schema_in};
use crate::model::{ApiFile, Field, HttpMethod, Operation, ParamIn, Schema, SchemaBody};

pub fn markdown(api: &ApiFile) -> String {
    let mut out = format!("# {}\n\n", api.title);
    if api.operations.is_empty() {
        out.push_str("No Spring MVC endpoints were selected.\n");
        return out;
    }
    for operation in &api.operations {
        for line in &operation.urls {
            out.push_str(&format!("## {line}\n\n"));
        }
        if !operation.summary.is_empty() {
            out.push_str(&operation.summary);
            out.push_str("\n\n");
        }
        if !operation.description.is_empty() {
            out.push_str(&operation.description);
            out.push_str("\n\n");
        }
        if !operation.parameters.is_empty() {
            out.push_str("| Name | In | Required | Description |\n| --- | --- | --- | --- |\n");
            for parameter in &operation.parameters {
                let location = match parameter.location {
                    ParamIn::Path => "path",
                    ParamIn::Query => "query",
                    ParamIn::Header => "header",
                    ParamIn::Cookie => "cookie",
                };
                out.push_str(&format!(
                    "| {} | {location} | {} | {} |\n",
                    cell(&parameter.name),
                    if parameter.required { "yes" } else { "no" },
                    cell(&parameter.description),
                ));
            }
            out.push('\n');
        }
        if let Some(body) = &operation.body {
            out.push_str("### Request\n\n```json\n");
            out.push_str(&json_example(body, api));
            out.push_str("\n```\n\n");
        } else if let Some(query) = request_schema(operation) {
            out.push_str("### Query\n\n```json\n");
            out.push_str(&json_example(&query, api));
            out.push_str("\n```\n\n");
        }
        if let Some(response) = &operation.response {
            out.push_str("### Response\n\n```json\n");
            out.push_str(&json_example(response, api));
            out.push_str("\n```\n\n");
        }
    }
    if !api.warnings.is_empty() {
        out.push_str("## Warnings\n\n");
        for warning in &api.warnings {
            out.push_str(&format!("- {warning}\n"));
        }
    }
    out
}

pub fn curl(operation: &Operation, api: &ApiFile, headers: &[(String, String)]) -> String {
    blocks(operation)
        .into_iter()
        .map(|(verb, path)| curl_one(operation, api, headers, verb, &path))
        .collect::<Vec<_>>()
        .join("\n\n")
}

pub fn http_request(operation: &Operation, api: &ApiFile, headers: &[(String, String)]) -> String {
    let blocks = blocks(operation);
    let mut names = Vec::new();
    for (_, path) in &blocks {
        for name in path_names(path) {
            if !names.iter().any(|seen| seen == &name) {
                names.push(name);
            }
        }
    }
    let mut out = format!("@baseUrl = {}\n", api.server.trim_end_matches('/'));
    for name in &names {
        out.push_str(&format!(
            "@{name} = {}\n",
            path_sample(operation, api, name)
        ));
    }
    if operation.authenticated {
        out.push_str("@token = \n");
    }
    for (verb, path) in blocks {
        out.push('\n');
        out.push_str(&format!("### {}\n", operation.summary));
        out.push_str(&format!(
            "{} {{{{baseUrl}}}}{}\n",
            verb.as_str(),
            request_path(&path, operation, api, true)
        ));
        let multipart = operation.body_content.contains("multipart");
        let header_view: Vec<(String, String)> = headers
            .iter()
            .filter(|(name, _)| !(multipart && name.eq_ignore_ascii_case("content-type")))
            .cloned()
            .collect();
        write_headers(&mut out, operation, api, &header_view);
        if let Some(body) = &operation.body {
            let content = if operation.body_content.is_empty() {
                "application/json"
            } else {
                operation.body_content.as_str()
            };
            if content.contains("multipart") {
                // Multipart bodies need the boundary; override a configured Content-Type.
                out.push_str("Content-Type: multipart/form-data; boundary=EasyApiBoundary\n");
            } else if !header_view
                .iter()
                .any(|(name, _)| name.eq_ignore_ascii_case("content-type"))
            {
                out.push_str(&format!("Content-Type: {content}\n"));
            }
            out.push('\n');
            if content.contains("multipart") {
                out.push_str(&multipart_body(body, api));
            } else {
                out.push_str(&json_example(body, api));
            }
            out.push('\n');
        }
    }
    out
}

fn multipart_body(schema: &Schema, api: &ApiFile) -> String {
    let Schema::Inline(inline) = schema else {
        return json_example(schema, api);
    };
    let SchemaBody::Object { fields } = &inline.body else {
        return json_example(schema, api);
    };
    let mut out = String::new();
    for field in fields {
        out.push_str("--EasyApiBoundary\n");
        let file = matches!(
            &field.schema,
            Schema::Inline(inline) if inline.constraints.format.as_deref() == Some("binary")
        );
        if file {
            out.push_str(&format!(
                "Content-Disposition: form-data; name=\"{}\"; filename=\"{}.bin\"\n\n",
                field.name, field.name
            ));
            out.push_str(&format!("< ./{}.bin\n", field.name));
        } else {
            out.push_str(&format!(
                "Content-Disposition: form-data; name=\"{}\"\n\n{}\n",
                field.name,
                json_example(&field.schema, api)
            ));
        }
    }
    out.push_str("--EasyApiBoundary--\n");
    out
}

/// The request this command actually sends: the first verb and the first path.
pub fn call_target(operation: &Operation, api: &ApiFile) -> (String, String) {
    let (verb, path) = blocks(operation)
        .into_iter()
        .next()
        .unwrap_or((HttpMethod::Get, "/".into()));
    let url = format!(
        "{}{}",
        api.server.trim_end_matches('/'),
        request_path(&path, operation, api, false)
    );
    (verb.as_str().to_owned(), url)
}

/// Tells the user when Call API sent one verb of a mapping that has several.
pub fn call_note(operation: &Operation, verb: &str) -> String {
    let others: Vec<&str> = operation
        .http_methods
        .iter()
        .map(HttpMethod::as_str)
        .filter(|method| *method != verb)
        .collect();
    if others.is_empty() && operation.paths.len() <= 1 {
        return String::new();
    }
    let mut note = format!("Called {verb} only.");
    if !others.is_empty() {
        note.push_str(" Not called: ");
        note.push_str(&others.join(", "));
        note.push('.');
    }
    if operation.paths.len() > 1 {
        note.push_str(" Other paths on this method were not called.");
    }
    note
}

/// Body schema, or a JSON object of the query parameters when there is no body.
pub fn request_schema(operation: &Operation) -> Option<Schema> {
    if operation.body.is_some() {
        return operation.body.clone();
    }
    let fields: Vec<Field> = operation
        .parameters
        .iter()
        .filter(|parameter| parameter.location == ParamIn::Query)
        .map(|parameter| Field {
            name: parameter.name.clone(),
            required: parameter.required,
            description: if parameter.description.is_empty() {
                None
            } else {
                Some(parameter.description.clone())
            },
            schema: parameter.schema.clone(),
            example: None,
        })
        .collect();
    if fields.is_empty() {
        None
    } else {
        Some(Schema::inline(SchemaBody::Object { fields }))
    }
}

pub fn sample_text_of(schema: &Schema, api: &ApiFile, hint: &str) -> String {
    scalar_sample(schema, api, hint)
}

pub fn json_example(schema: &Schema, api: &ApiFile) -> String {
    rendered_example(schema, api).0
}

pub fn rendered_example(schema: &Schema, api: &ApiFile) -> (String, Vec<String>) {
    let mut warnings = Vec::new();
    let value = crate::model::example_with(
        schema,
        &api.schemas,
        &mut Vec::new(),
        &mut warnings,
        "",
        &api.samples(),
    );
    let text = serde_json::to_string_pretty(&value).unwrap_or_else(|_| "null".into());
    (text, warnings)
}

pub fn json_schema(schema: &Schema, api: &ApiFile) -> String {
    let used = reachable(schema, &api.schemas);
    let mut defs = Map::new();
    for (name, item) in &api.schemas {
        if used.contains(name) {
            defs.insert(name.clone(), schema_in(item, "#/$defs/"));
        }
    }
    let mut root = Map::new();
    root.insert(
        "$schema".into(),
        json!("https://json-schema.org/draft/2020-12/schema"),
    );
    if let Value::Object(body) = schema_in(schema, "#/$defs/") {
        for (key, value) in body {
            root.insert(key, value);
        }
    }
    if !defs.is_empty() {
        root.insert("$defs".into(), Value::Object(defs));
    }
    serde_json::to_string_pretty(&Value::Object(root)).unwrap_or_else(|_| "{}".into())
}

fn curl_one(
    operation: &Operation,
    api: &ApiFile,
    headers: &[(String, String)],
    verb: HttpMethod,
    path: &str,
) -> String {
    let url = format!(
        "{}{}",
        api.server.trim_end_matches('/'),
        request_path(path, operation, api, false)
    );
    let mut lines = vec![format!(
        "curl -X {} '{}'",
        verb.as_str(),
        url.replace('\'', "'\\''")
    )];
    for (name, value) in headers {
        if operation.body.is_some() && name.eq_ignore_ascii_case("content-type") {
            // Body Content-Type comes from the operation, not a stale config header.
            continue;
        }
        lines.push(format!(
            "  -H '{}: {}'",
            name.replace('\'', "'\\''"),
            value.replace('\'', "'\\''")
        ));
    }
    for parameter in operation
        .parameters
        .iter()
        .filter(|parameter| parameter.location == ParamIn::Header)
    {
        if headers.iter().any(|(name, _)| name == &parameter.name) {
            continue;
        }
        let sample = scalar_sample(&parameter.schema, api, &parameter.name);
        if !sample.is_empty() {
            lines.push(format!(
                "  -H '{}: {}'",
                parameter.name.replace('\'', "'\\''"),
                sample.replace('\'', "'\\''")
            ));
        }
    }
    if operation.authenticated {
        lines.push("  -H 'Authorization: Bearer {{token}}'".into());
    }
    if let Some(cookie) = cookie_header(operation, api) {
        lines.push(format!("  -H 'Cookie: {}'", cookie.replace('\'', "'\\''")));
    }
    if let Some(body) = &operation.body {
        let content = if operation.body_content.is_empty() {
            "application/json"
        } else {
            operation.body_content.as_str()
        };
        if content.contains("multipart") {
            for part in curl_multipart_parts(body, api) {
                lines.push(format!("  -F '{}'", part.replace('\'', "'\\''")));
            }
        } else {
            lines.push(format!(
                "  -H 'Content-Type: {}'",
                content.replace('\'', "'\\''")
            ));
            lines.push(format!(
                "  -d '{}'",
                json_example(body, api).replace('\'', "'\\''")
            ));
        }
    }
    lines.join(" \\\n")
}

fn curl_multipart_parts(schema: &Schema, api: &ApiFile) -> Vec<String> {
    let Schema::Inline(inline) = schema else {
        return vec!["body=@./body.bin".into()];
    };
    let SchemaBody::Object { fields } = &inline.body else {
        return vec!["body=@./body.bin".into()];
    };
    if fields.is_empty() {
        return vec!["file=@./file.bin".into()];
    }
    fields
        .iter()
        .map(|field| {
            let file = matches!(
                &field.schema,
                Schema::Inline(inner) if inner.constraints.format.as_deref() == Some("binary")
            );
            if file {
                format!("{}=@./{}.bin", field.name, field.name)
            } else {
                format!(
                    "{}={}",
                    field.name,
                    scalar_sample(&field.schema, api, &field.name)
                        .replace('\\', "\\\\")
                        .replace(';', "\\;")
                        .replace('\'', "'\\''")
                )
            }
        })
        .collect()
}

fn cookie_header(operation: &Operation, api: &ApiFile) -> Option<String> {
    let cookies: Vec<String> = operation
        .parameters
        .iter()
        .filter(|parameter| parameter.location == ParamIn::Cookie)
        .map(|parameter| {
            format!(
                "{}={}",
                parameter.name,
                scalar_sample(&parameter.schema, api, &parameter.name)
            )
        })
        .collect();
    if cookies.is_empty() {
        None
    } else {
        Some(cookies.join("; "))
    }
}

fn write_headers(
    out: &mut String,
    operation: &Operation,
    api: &ApiFile,
    headers: &[(String, String)],
) {
    for (name, value) in headers {
        out.push_str(&format!("{name}: {value}\n"));
    }
    for parameter in operation
        .parameters
        .iter()
        .filter(|parameter| parameter.location == ParamIn::Header)
    {
        if headers.iter().any(|(name, _)| name == &parameter.name) {
            continue;
        }
        out.push_str(&format!(
            "{}: {}\n",
            parameter.name,
            scalar_sample(&parameter.schema, api, &parameter.name)
        ));
    }
    if operation.authenticated {
        out.push_str("Authorization: Bearer {{token}}\n");
    }
    if let Some(cookie) = cookie_header(operation, api) {
        out.push_str(&format!("Cookie: {cookie}\n"));
    }
}

pub(crate) fn blocks(operation: &Operation) -> Vec<(HttpMethod, String)> {
    let verbs = if operation.http_methods.is_empty() {
        vec![HttpMethod::Get]
    } else {
        operation.http_methods.clone()
    };
    let paths = if operation.paths.is_empty() {
        vec!["/".to_owned()]
    } else {
        operation.paths.clone()
    };
    let mut out = Vec::new();
    for path in paths {
        for verb in &verbs {
            out.push((*verb, path.clone()));
        }
    }
    out
}

fn request_path(path: &str, operation: &Operation, api: &ApiFile, templated: bool) -> String {
    let mut out = String::new();
    let mut rest = path;
    while let Some(start) = rest.find('{') {
        out.push_str(&rest[..start]);
        rest = &rest[start + 1..];
        let Some(end) = rest.find('}') else {
            out.push('{');
            out.push_str(rest);
            return with_query(out, operation, api);
        };
        let name = &rest[..end];
        rest = &rest[end + 1..];
        if templated {
            out.push_str(&format!("{{{{{name}}}}}"));
        } else {
            out.push_str(&encode(&path_sample(operation, api, name)));
        }
    }
    out.push_str(rest);
    with_query(out, operation, api)
}

fn with_query(mut path: String, operation: &Operation, api: &ApiFile) -> String {
    let query: Vec<String> = operation
        .parameters
        .iter()
        .filter(|parameter| parameter.location == ParamIn::Query)
        .map(|parameter| {
            format!(
                "{}={}",
                encode(&parameter.name),
                encode(&scalar_sample(&parameter.schema, api, &parameter.name))
            )
        })
        .collect();
    if !query.is_empty() {
        path.push('?');
        path.push_str(&query.join("&"));
    }
    path
}

fn path_sample(operation: &Operation, api: &ApiFile, name: &str) -> String {
    operation
        .parameters
        .iter()
        .find(|parameter| parameter.location == ParamIn::Path && parameter.name == name)
        .map(|parameter| scalar_sample(&parameter.schema, api, name))
        .unwrap_or_else(|| name.to_owned())
}

fn scalar_sample(schema: &Schema, api: &ApiFile, hint: &str) -> String {
    let mut warnings = Vec::new();
    let value = crate::model::example_with(
        schema,
        &api.schemas,
        &mut Vec::new(),
        &mut warnings,
        hint,
        &api.samples(),
    );
    sample_text(&value, hint)
}

fn sample_text(value: &Value, hint: &str) -> String {
    match value {
        Value::String(text) if text.is_empty() => {
            if hint.is_empty() {
                "string".into()
            } else {
                hint.to_owned()
            }
        }
        Value::String(text) => text.clone(),
        Value::Number(number) => number.to_string(),
        Value::Bool(flag) => flag.to_string(),
        Value::Null => "null".into(),
        _ => {
            if hint.is_empty() {
                "value".into()
            } else {
                hint.to_owned()
            }
        }
    }
}

fn path_names(path: &str) -> Vec<String> {
    let mut names = Vec::new();
    let mut rest = path;
    while let Some(start) = rest.find('{') {
        rest = &rest[start + 1..];
        let Some(end) = rest.find('}') else { break };
        names.push(rest[..end].to_owned());
        rest = &rest[end + 1..];
    }
    names
}

fn encode(text: &str) -> String {
    let mut out = String::new();
    for byte in text.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(byte as char);
            }
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

fn cell(text: &str) -> String {
    text.replace('|', "\\|").replace(['\n', '\r'], " ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Constraints, InlineSchema, ParamIn, Parameter};

    fn sample_api() -> (ApiFile, Operation) {
        let mut email = Schema::string();
        if let Schema::Inline(inline) = &mut email {
            inline.constraints = Constraints {
                format: Some("email".into()),
                ..Constraints::default()
            };
        }
        let operation = Operation {
            id: "UserController.create".into(),
            class_name: "UserController".into(),
            method_name: "create".into(),
            http_methods: vec![HttpMethod::Post],
            paths: vec!["/users/{id}".into()],
            urls: vec!["POST /users/{id}".into()],
            summary: "Create".into(),
            description: String::new(),
            tags: vec!["UserController".into()],
            class_summary: String::new(),
            class_description: String::new(),
            explicit_tags: false,
            parameters: vec![
                Parameter {
                    name: "id".into(),
                    location: ParamIn::Path,
                    required: true,
                    description: String::new(),
                    schema: Schema::inline(SchemaBody::Integer),
                    style: None,
                },
                Parameter {
                    name: "q".into(),
                    location: ParamIn::Query,
                    required: false,
                    description: "Filter".into(),
                    schema: Schema::string(),
                    style: None,
                },
            ],
            body: Some(email),
            body_required: true,
            body_content: "application/json".into(),
            response: None,
            response_content: String::new(),
            response_status: 204,
            mapping_name: None,
            api_versions: Vec::new(),
            cors: None,
            deprecated: false,
            authenticated: false,
            file: "UserController.java".into(),
            start_line: 1,
            start_column: 0,
            package_name: "shop".into(),
            module_name: String::new(),
            outbound: false,
            response_type: String::new(),
            throws: Vec::new(),
            status: String::new(),
            order: None,
            mock: String::new(),
        };
        let mut schemas = std::collections::BTreeMap::new();
        schemas.insert(
            "UserVO".into(),
            Schema::Inline(InlineSchema {
                description: None,
                nullable: false,
                body: SchemaBody::Object { fields: Vec::new() },
                constraints: Constraints::default(),
            }),
        );
        schemas.insert(
            "Unused".into(),
            Schema::inline(SchemaBody::Object { fields: Vec::new() }),
        );
        let api = ApiFile {
            title: "API".into(),
            version: "0.0.0".into(),
            server: "http://localhost:8080".into(),
            operations: vec![operation.clone()],
            schemas,
            warnings: Vec::new(),
            focus_schema: Some(Schema::Ref("UserVO".into())),
            focus_request: None,
            focus_response: None,
            type_params: std::collections::BTreeMap::new(),
            sample_mode: "example".into(),
            sample_seed: 1,
            sample_size: 1,
            sample_minimal: false,
            sample_depth: 8,
            sample_names: std::collections::BTreeMap::new(),
        };
        (api, operation)
    }

    #[test]
    fn curl_fills_the_path_and_query() {
        let (api, operation) = sample_api();
        let text = curl(&operation, &api, &[("X-Tenant".into(), "demo".into())]);
        assert!(
            text.contains("POST 'http://localhost:8080/users/1?q=q'"),
            "{text}"
        );
        assert!(text.contains("X-Tenant: demo"), "{text}");
        assert!(text.contains("user@example.com"), "{text}");
    }

    #[test]
    fn dto_schema_refs_point_at_local_defs() {
        let (api, _) = sample_api();
        let text = json_schema(&Schema::Ref("UserVO".into()), &api);
        assert!(text.contains("\"$ref\": \"#/$defs/UserVO\""), "{text}");
        assert!(text.contains("\"$defs\""), "{text}");
        assert!(!text.contains("Unused"), "{text}");
        assert!(!text.contains("#/components/schemas/"), "{text}");
    }
}

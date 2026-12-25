//! OpenAPI 3.0.3 from the shared parse.

use std::collections::{BTreeMap, BTreeSet};

use serde_json::{Map, Value, json};

use crate::model::{ApiFile, HttpMethod, InlineSchema, Operation, ParamIn, Schema, SchemaBody};

pub fn openapi_json(api: &ApiFile) -> String {
    serde_json::to_string_pretty(&openapi_value(api)).unwrap_or_else(|_| "{}".into())
}

pub fn openapi_yaml(api: &ApiFile) -> String {
    to_yaml(&openapi_value(api), 0)
}

pub fn openapi_value(api: &ApiFile) -> Value {
    let mut paths = Map::new();
    let mut collisions = Vec::new();
    let mut used_ids = BTreeSet::new();
    for operation in &api.operations {
        let verbs = if operation.http_methods.is_empty() {
            vec![HttpMethod::Get]
        } else {
            operation.http_methods.clone()
        };
        for path in &operation.paths {
            let item = paths
                .entry(path.clone())
                .or_insert_with(|| Value::Object(Map::new()));
            let Value::Object(item) = item else { continue };
            for verb in &verbs {
                let key = verb.as_str().to_lowercase();
                if item.contains_key(&key) {
                    collisions.push(format!(
                        "{key} {path} is declared more than once; the OpenAPI document keeps the last operation"
                    ));
                }
                let operation_id = unique_operation_id(&mut used_ids, operation, *verb);
                item.insert(key, operation_value(api, operation, &operation_id));
            }
        }
    }
    let used = reachable_from(api);
    let mut schemas = Map::new();
    for (name, schema) in &api.schemas {
        if used.contains(name) {
            schemas.insert(name.clone(), schema_in(schema, COMPONENTS));
        }
    }
    let mut components = Map::new();
    if api
        .operations
        .iter()
        .any(|operation| operation.authenticated)
    {
        components.insert(
            "securitySchemes".into(),
            json!({"bearerAuth": {"type": "http", "scheme": "bearer"}}),
        );
    }
    components.insert("schemas".into(), Value::Object(schemas));
    json!({
        "openapi": "3.0.3",
        "info": info_value(api, &collisions),
        "servers": [{"url": api.server}],
        "paths": Value::Object(paths),
        "components": Value::Object(components),
    })
}

fn info_value(api: &ApiFile, collisions: &[String]) -> Value {
    let mut info = Map::new();
    info.insert("title".into(), json!(api.title));
    info.insert("version".into(), json!(api.version));
    let mut diagnostics = api.warnings.clone();
    diagnostics.extend(collisions.iter().cloned());
    if !diagnostics.is_empty() {
        info.insert("x-easyapi-diagnostics".into(), json!(diagnostics));
    }
    Value::Object(info)
}

fn unique_operation_id(
    used: &mut BTreeSet<String>,
    operation: &Operation,
    verb: HttpMethod,
) -> String {
    let base = if let Some(name) = operation
        .mapping_name
        .as_deref()
        .filter(|name| !name.is_empty())
    {
        name.to_owned()
    } else {
        format!(
            "{}_{}_{}",
            operation.class_name,
            operation.method_name,
            verb.as_str()
        )
    };
    if used.insert(base.clone()) {
        return base;
    }
    let extra = operation
        .parameters
        .iter()
        .map(|parameter| parameter.name.as_str())
        .collect::<Vec<_>>()
        .join("_");
    let mut n = 2u32;
    let mut candidate = if extra.is_empty() {
        format!("{base}_{n}")
    } else {
        format!("{base}_{extra}")
    };
    while !used.insert(candidate.clone()) {
        n += 1;
        candidate = if extra.is_empty() {
            format!("{base}_{n}")
        } else {
            format!("{base}_{extra}_{n}")
        };
    }
    candidate
}

fn operation_value(api: &ApiFile, operation: &Operation, operation_id: &str) -> Value {
    let mut value = Map::new();
    value.insert("operationId".into(), json!(operation_id));
    value.insert("summary".into(), json!(operation.summary));
    if !operation.description.is_empty() {
        value.insert("description".into(), json!(operation.description));
    }
    value.insert("tags".into(), json!(operation.tags));
    if operation.deprecated {
        value.insert("deprecated".into(), Value::Bool(true));
    }
    if operation.authenticated {
        value.insert("security".into(), json!([{"bearerAuth": []}]));
    }
    let parameters: Vec<Value> = operation
        .parameters
        .iter()
        .map(|parameter| {
            let mut item = Map::new();
            item.insert("name".into(), json!(parameter.name));
            item.insert(
                "in".into(),
                json!(match parameter.location {
                    ParamIn::Path => "path",
                    ParamIn::Query => "query",
                    ParamIn::Header => "header",
                    ParamIn::Cookie => "cookie",
                }),
            );
            item.insert(
                "required".into(),
                Value::Bool(parameter.required || parameter.location == ParamIn::Path),
            );
            if !parameter.description.is_empty() {
                item.insert("description".into(), json!(parameter.description));
            }
            if let Some(style) = &parameter.style {
                item.insert("style".into(), json!(style));
                if style == "matrix" {
                    item.insert("explode".into(), Value::Bool(false));
                }
            }
            item.insert("schema".into(), schema_in(&parameter.schema, COMPONENTS));
            Value::Object(item)
        })
        .collect();
    if !parameters.is_empty() {
        value.insert("parameters".into(), Value::Array(parameters));
    }
    if !operation.api_versions.is_empty() {
        value.insert("x-api-version".into(), json!(operation.api_versions));
    }
    if let Some(cors) = &operation.cors {
        let mut cors_value = Map::new();
        cors_value.insert("origins".into(), json!(cors.origins));
        if !cors.methods.is_empty() {
            cors_value.insert("methods".into(), json!(cors.methods));
        }
        if !cors.headers.is_empty() {
            cors_value.insert("headers".into(), json!(cors.headers));
        }
        if let Some(credentials) = cors.credentials {
            cors_value.insert("credentials".into(), Value::Bool(credentials));
        }
        value.insert("x-cors".into(), Value::Object(cors_value));
    }
    if let Some(body) = &operation.body {
        let example = example_of(body, api);
        value.insert(
            "requestBody".into(),
            json!({
                "required": operation.body_required,
                "content": content_object(&operation.body_content, body, &example)
            }),
        );
    }
    let status_key = operation.response_status.to_string();
    let status_description = http_status_description(operation.response_status);
    let responses = if let Some(response) = &operation.response {
        let example = example_of(response, api);
        json!({
            status_key: {
                "description": status_description,
                "content": content_object(&operation.response_content, response, &example)
            }
        })
    } else if !operation.response_content.is_empty()
        && operation.response_content != "application/json"
    {
        let mut content = Map::new();
        content.insert(
            operation.response_content.clone(),
            json!({"schema": {"type": "string", "description": "no static schema"}}),
        );
        json!({status_key: {"description": status_description, "content": Value::Object(content)}})
    } else {
        json!({status_key: {"description": status_description}})
    };
    value.insert("responses".into(), responses);
    Value::Object(value)
}

fn http_status_description(status: u16) -> &'static str {
    match status {
        200 => "OK",
        201 => "Created",
        202 => "Accepted",
        204 => "No Content",
        301 => "Moved Permanently",
        302 => "Found",
        304 => "Not Modified",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        409 => "Conflict",
        422 => "Unprocessable Entity",
        500 => "Internal Server Error",
        _ => "Response",
    }
}

fn example_of(schema: &Schema, api: &ApiFile) -> Value {
    let mut warnings = Vec::new();
    crate::model::example_with(
        schema,
        &api.schemas,
        &mut Vec::new(),
        &mut warnings,
        "",
        &api.samples(),
    )
}

const COMPONENTS: &str = "#/components/schemas/";

pub(crate) fn schema_in(schema: &Schema, prefix: &str) -> Value {
    match schema {
        Schema::Ref(name) => json!({"$ref": format!("{prefix}{name}")}),
        Schema::Inline(schema) => component_inline(schema, prefix),
    }
}

/// Names reachable from `schema`, including the schema itself when it is a ref.
pub(crate) fn reachable(schema: &Schema, schemas: &BTreeMap<String, Schema>) -> BTreeSet<String> {
    let mut used = BTreeSet::new();
    mark(schema, schemas, &mut used);
    used
}

fn reachable_from(api: &ApiFile) -> BTreeSet<String> {
    let mut used = BTreeSet::new();
    for operation in &api.operations {
        for parameter in &operation.parameters {
            mark(&parameter.schema, &api.schemas, &mut used);
        }
        if let Some(body) = &operation.body {
            mark(body, &api.schemas, &mut used);
        }
        if let Some(response) = &operation.response {
            mark(response, &api.schemas, &mut used);
        }
    }
    used
}

fn mark(schema: &Schema, schemas: &BTreeMap<String, Schema>, used: &mut BTreeSet<String>) {
    match schema {
        Schema::Ref(name) => {
            if used.insert(name.clone())
                && let Some(target) = schemas.get(name)
            {
                mark(target, schemas, used);
            }
        }
        Schema::Inline(schema) => match &schema.body {
            SchemaBody::Object { fields } => {
                for field in fields {
                    mark(&field.schema, schemas, used);
                }
            }
            SchemaBody::Array(item) | SchemaBody::Map(item) => mark(item, schemas, used),
            _ => {}
        },
    }
}

fn component_inline(schema: &InlineSchema, prefix: &str) -> Value {
    let mut value = Map::new();
    if let Some(description) = &schema.description {
        value.insert("description".into(), json!(description));
    }
    if schema.nullable {
        value.insert("nullable".into(), Value::Bool(true));
    }
    match &schema.body {
        SchemaBody::String => {
            value.insert("type".into(), json!("string"));
        }
        SchemaBody::Integer => {
            value.insert("type".into(), json!("integer"));
        }
        SchemaBody::Number => {
            value.insert("type".into(), json!("number"));
        }
        SchemaBody::Boolean => {
            value.insert("type".into(), json!("boolean"));
        }
        SchemaBody::Enum(items) => {
            value.insert("type".into(), json!("string"));
            value.insert("enum".into(), json!(items));
        }
        SchemaBody::Object { fields } => {
            value.insert("type".into(), json!("object"));
            let mut properties = Map::new();
            let mut required = Vec::new();
            for field in fields {
                properties.insert(field.name.clone(), schema_in(&field.schema, prefix));
                if field.required {
                    required.push(Value::String(field.name.clone()));
                }
            }
            value.insert("properties".into(), Value::Object(properties));
            if !required.is_empty() {
                value.insert("required".into(), Value::Array(required));
            }
        }
        SchemaBody::Array(item) => {
            value.insert("type".into(), json!("array"));
            value.insert("items".into(), schema_in(item, prefix));
        }
        SchemaBody::Map(item) => {
            value.insert("type".into(), json!("object"));
            value.insert("additionalProperties".into(), schema_in(item, prefix));
        }
        SchemaBody::Unresolved(name) => {
            value.insert("type".into(), json!("object"));
            value.insert(
                "description".into(),
                json!(format!("unresolved type `{name}`")),
            );
        }
    }
    let constraints = &schema.constraints;
    if let Some(min) = constraints.min_length {
        value.insert("minLength".into(), json!(min));
    }
    if let Some(max) = constraints.max_length {
        value.insert("maxLength".into(), json!(max));
    }
    if let Some(min) = constraints.minimum {
        value.insert("minimum".into(), json!(min));
        if constraints.exclusive_minimum {
            value.insert("exclusiveMinimum".into(), Value::Bool(true));
        }
    }
    if let Some(max) = constraints.maximum {
        value.insert("maximum".into(), json!(max));
        if constraints.exclusive_maximum {
            value.insert("exclusiveMaximum".into(), Value::Bool(true));
        }
    }
    if let Some(pattern) = &constraints.pattern {
        value.insert("pattern".into(), json!(pattern));
    }
    if let Some(format) = &constraints.format {
        value.insert("format".into(), json!(format));
    }
    if let Some(min) = constraints.min_items {
        value.insert("minItems".into(), json!(min));
    }
    if let Some(max) = constraints.max_items {
        value.insert("maxItems".into(), json!(max));
    }
    Value::Object(value)
}

fn content_object(media: &str, schema: &Schema, example: &Value) -> Value {
    let media = if media.is_empty() {
        "application/json"
    } else {
        media
    };
    let mut content = Map::new();
    content.insert(
        media.to_owned(),
        json!({"schema": schema_in(schema, COMPONENTS), "example": example}),
    );
    Value::Object(content)
}

fn to_yaml(value: &Value, indent: usize) -> String {
    match value {
        Value::Object(map) if map.is_empty() => "{}\n".into(),
        Value::Array(items) if items.is_empty() => "[]\n".into(),
        Value::Object(map) => {
            let mut out = String::new();
            let pad = " ".repeat(indent);
            for (key, child) in map {
                match child {
                    Value::Object(nested) if nested.is_empty() => {
                        out.push_str(&format!("{pad}{}: {{}}\n", yaml_key(key)));
                    }
                    Value::Array(items) if items.is_empty() => {
                        out.push_str(&format!("{pad}{}: []\n", yaml_key(key)));
                    }
                    Value::Object(nested) if !nested.is_empty() => {
                        out.push_str(&format!(
                            "{pad}{}:\n{}",
                            yaml_key(key),
                            to_yaml(child, indent + 2)
                        ));
                    }
                    Value::Array(items) if !items.is_empty() => {
                        out.push_str(&format!("{pad}{}:\n", yaml_key(key)));
                        for item in items {
                            push_yaml_sequence_item(&mut out, &pad, item, indent);
                        }
                    }
                    _ => out.push_str(&format!("{pad}{}: {}\n", yaml_key(key), scalar(child))),
                }
            }
            out
        }
        Value::Array(items) => {
            let mut out = String::new();
            let pad = " ".repeat(indent);
            for item in items {
                push_yaml_sequence_item(&mut out, &pad, item, indent);
            }
            out
        }
        other => format!("{}\n", scalar(other)),
    }
}

fn push_yaml_sequence_item(out: &mut String, pad: &str, item: &Value, indent: usize) {
    if matches!(item, Value::Object(_) | Value::Array(_)) {
        let child_indent = indent + 2;
        let child_pad = " ".repeat(child_indent);
        let rendered = to_yaml(item, child_indent);
        let mut lines = rendered.lines();
        if let Some(first) = lines.next() {
            let first = first
                .strip_prefix(&child_pad)
                .unwrap_or_else(|| first.trim_start());
            out.push_str(&format!("{pad}- {first}\n"));
        }
        for line in lines {
            let rest = line
                .strip_prefix(&child_pad)
                .unwrap_or_else(|| line.trim_start());
            out.push_str(&format!("{pad}  {rest}\n"));
        }
    } else {
        out.push_str(&format!("{pad}- {}\n", scalar(item)));
    }
}

fn yaml_key(key: &str) -> String {
    if key
        .chars()
        .all(|ch| ch.is_ascii_alphanumeric() || ch == '_' || ch == '-')
    {
        key.to_owned()
    } else {
        format!("\"{}\"", key.replace('\\', "\\\\").replace('"', "\\\""))
    }
}

fn scalar(value: &Value) -> String {
    match value {
        Value::Null => "null".into(),
        Value::Bool(value) => value.to_string(),
        Value::Number(value) => value.to_string(),
        Value::String(value) => quote(value),
        Value::Array(_) | Value::Object(_) => quote(&value.to_string()),
    }
}

fn quote(value: &str) -> String {
    if super::markup::needs_yaml_quotes(value) {
        format!(
            "\"{}\"",
            value
                .replace('\\', "\\\\")
                .replace('"', "\\\"")
                .replace('\n', "\\n")
        )
    } else {
        value.to_owned()
    }
}

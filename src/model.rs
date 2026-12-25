//! The API description every export channel shares.

use std::collections::BTreeMap;

use serde_json::Value;

/// HTTP method named by a Spring mapping annotation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HttpMethod {
    Get,
    Post,
    Put,
    Delete,
    Patch,
    Head,
    Options,
    Trace,
}

impl HttpMethod {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Get => "GET",
            Self::Post => "POST",
            Self::Put => "PUT",
            Self::Delete => "DELETE",
            Self::Patch => "PATCH",
            Self::Head => "HEAD",
            Self::Options => "OPTIONS",
            Self::Trace => "TRACE",
        }
    }

    /// `RequestMethod.GET` and a static import `GET`.
    pub fn from_enum_constant(name: &str) -> Option<Self> {
        Some(match name {
            "GET" => Self::Get,
            "POST" => Self::Post,
            "PUT" => Self::Put,
            "DELETE" => Self::Delete,
            "PATCH" => Self::Patch,
            "HEAD" => Self::Head,
            "OPTIONS" => Self::Options,
            "TRACE" => Self::Trace,
            _ => return None,
        })
    }
}

/// Where a parameter is sent.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ParamIn {
    Path,
    Query,
    Header,
    Cookie,
}

/// One parsed API, shared by copy, export, preview, and upload.
#[derive(Clone, Debug, PartialEq)]
pub struct ApiFile {
    pub title: String,
    pub version: String,
    pub server: String,
    pub operations: Vec<Operation>,
    pub schemas: BTreeMap<String, Schema>,
    pub warnings: Vec<String>,
    /// Schema of the type at the caret, or the focused method's return type.
    pub focus_schema: Option<Schema>,
    pub focus_request: Option<Schema>,
    pub focus_response: Option<Schema>,
    /// Java type parameters of a schema, when the schema is the generic declaration.
    pub type_params: BTreeMap<String, Vec<String>>,
    /// How JSON examples are filled. Every copy and export path reads this.
    pub sample_mode: String,
    pub sample_seed: u64,
    pub sample_size: usize,
    pub sample_minimal: bool,
    pub sample_depth: usize,
    pub sample_names: BTreeMap<String, String>,
}

/// A Spring MVC method and every path it serves.
#[derive(Clone, Debug, PartialEq)]
pub struct Operation {
    pub id: String,
    pub class_name: String,
    pub method_name: String,
    pub http_methods: Vec<HttpMethod>,
    pub paths: Vec<String>,
    /// `GET /api/users/{id}` lines, the same text Copy API URL uses.
    pub urls: Vec<String>,
    pub summary: String,
    pub description: String,
    pub tags: Vec<String>,
    /// Class-level category title (`@menu` / `@module` / `@api.group` or first line of class Javadoc).
    pub class_summary: String,
    /// Full cleaned class Javadoc description.
    pub class_description: String,
    /// True when `tags` came from explicit config/annotation/Javadoc rather than falling back to `class_name`.
    pub explicit_tags: bool,
    pub parameters: Vec<Parameter>,
    pub body: Option<Schema>,
    /// `@RequestBody(required = false)` and `Optional` bodies are not required.
    pub body_required: bool,
    /// `application/json` or `multipart/form-data`. Empty means JSON.
    pub body_content: String,
    pub response: Option<Schema>,
    /// `application/json`, `application/octet-stream`, or `text/event-stream`.
    pub response_content: String,
    /// HTTP status from `@ResponseStatus`, otherwise 200 or 204.
    pub response_status: u16,
    /// `@RequestMapping(name=…)` when present.
    pub mapping_name: Option<String>,
    /// Spring 6.1+ `@RequestMapping(version=…)`.
    pub api_versions: Vec<String>,
    /// From `@CrossOrigin` on the type or method.
    pub cors: Option<CorsPolicy>,
    pub deprecated: bool,
    pub authenticated: bool,
    pub file: String,
    pub start_line: u32,
    pub start_column: u32,
    pub package_name: String,
    /// Maven or Gradle module directory, when the file path has `src/main/java`.
    pub module_name: String,
    /// A Feign client. Uploads leave these out of a server batch.
    pub outbound: bool,
    /// Outer return type, used only to recognize a configured response wrapper.
    pub response_type: String,
    /// `@throws` text. This is not an HTTP status.
    pub throws: Vec<String>,
    pub status: String,
    pub order: Option<i32>,
    pub mock: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Parameter {
    pub name: String,
    pub location: ParamIn,
    pub required: bool,
    pub description: String,
    pub schema: Schema,
    /// OpenAPI style, e.g. `matrix` for `@MatrixVariable`.
    pub style: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CorsPolicy {
    pub origins: Vec<String>,
    pub methods: Vec<String>,
    pub headers: Vec<String>,
    pub credentials: Option<bool>,
}

/// A JSON schema node. Named objects live in [`ApiFile::schemas`] and are referenced.
#[derive(Clone, Debug, PartialEq)]
pub enum Schema {
    Ref(String),
    Inline(InlineSchema),
}

#[derive(Clone, Debug, PartialEq)]
pub struct InlineSchema {
    pub description: Option<String>,
    pub nullable: bool,
    pub body: SchemaBody,
    pub constraints: Constraints,
}

#[derive(Clone, Debug, PartialEq)]
pub enum SchemaBody {
    String,
    Integer,
    Number,
    Boolean,
    Enum(Vec<String>),
    Object {
        fields: Vec<Field>,
    },
    Array(Box<Schema>),
    Map(Box<Schema>),
    /// The source named this type and no declaration could be read.
    Unresolved(String),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Field {
    pub name: String,
    pub required: bool,
    pub description: Option<String>,
    pub schema: Schema,
    /// `@api.example` or `@Schema(example)`. Project rules still win at generation time.
    pub example: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Default)]
pub struct Constraints {
    pub min_length: Option<u64>,
    pub max_length: Option<u64>,
    pub minimum: Option<f64>,
    pub maximum: Option<f64>,
    pub exclusive_minimum: bool,
    pub exclusive_maximum: bool,
    pub pattern: Option<String>,
    pub format: Option<String>,
    pub min_items: Option<u64>,
    pub max_items: Option<u64>,
}

impl Schema {
    pub fn string() -> Self {
        Self::inline(SchemaBody::String)
    }

    pub fn inline(body: SchemaBody) -> Self {
        Self::Inline(InlineSchema {
            description: None,
            nullable: false,
            body,
            constraints: Constraints::default(),
        })
    }

    pub fn with_description(mut self, description: impl Into<String>) -> Self {
        let description = description.into();
        if description.is_empty() {
            return self;
        }
        match &mut self {
            Self::Inline(schema) => schema.description = Some(description),
            Self::Ref(_) => {}
        }
        self
    }
}

/// How a JSON example is chosen. OpenAPI `example` is never written as `default`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SampleMode {
    /// Placeholders that match the type: `"string"`, `1`, `true`.
    Placeholder,
    /// Field names, formats, enums, and validation bounds.
    Semantic,
    /// Values inside the known bounds. The same seed repeats.
    Random,
}

/// Settings shared by every example: copy, preview, OpenAPI, call, and YAML.
#[derive(Clone, Copy)]
pub struct Samples<'a> {
    pub mode: SampleMode,
    pub seed: u64,
    pub size: usize,
    pub minimal: bool,
    pub max_depth: usize,
    pub names: &'a BTreeMap<String, String>,
}

impl Samples<'static> {
    #[allow(dead_code)]
    pub fn semantic() -> Self {
        Self {
            mode: SampleMode::Semantic,
            seed: 1,
            size: 1,
            minimal: false,
            max_depth: 8,
            names: empty_names(),
        }
    }
}

fn empty_names() -> &'static BTreeMap<String, String> {
    use std::sync::OnceLock;
    static NAMES: OnceLock<BTreeMap<String, String>> = OnceLock::new();
    NAMES.get_or_init(BTreeMap::new)
}

impl ApiFile {
    pub fn samples(&self) -> Samples<'_> {
        Samples {
            mode: match self.sample_mode.as_str() {
                "default" | "placeholder" => SampleMode::Placeholder,
                "random" => SampleMode::Random,
                _ => SampleMode::Semantic,
            },
            seed: self.sample_seed,
            size: self.sample_size.max(1),
            minimal: self.sample_minimal,
            max_depth: self.sample_depth.max(1),
            names: &self.sample_names,
        }
    }
}

/// JSON example for a schema. A cycle becomes `null` and is reported in `warnings`.
///
/// Strings use the field name, or a value that matches `format` (`date`, `email`, `uuid`, …).
#[allow(dead_code)]
pub fn example(
    schema: &Schema,
    schemas: &BTreeMap<String, Schema>,
    stack: &mut Vec<String>,
    warnings: &mut Vec<String>,
) -> Value {
    example_with(schema, schemas, stack, warnings, "", &Samples::semantic())
}

pub(crate) fn example_with(
    schema: &Schema,
    schemas: &BTreeMap<String, Schema>,
    stack: &mut Vec<String>,
    warnings: &mut Vec<String>,
    hint: &str,
    samples: &Samples<'_>,
) -> Value {
    if is_secret_name(hint) {
        warnings.push(format!(
            "`{hint}` is a credential-shaped name; the example is a placeholder, not a real secret"
        ));
        return Value::String("placeholder-not-a-secret".into());
    }
    if stack.len() >= samples.max_depth {
        warnings.push(format!(
            "example stopped at depth {}; a recursive value is null",
            samples.max_depth
        ));
        return Value::Null;
    }
    match schema {
        Schema::Ref(name) => {
            if stack.iter().any(|seen| seen == name) {
                warnings.push(format!("`{name}` refers to itself; its example is null"));
                return Value::Null;
            }
            let Some(target) = schemas.get(name) else {
                warnings.push(format!("schema `{name}` is missing; its example is null"));
                return Value::Null;
            };
            stack.push(name.clone());
            let value = example_with(target, schemas, stack, warnings, hint, samples);
            stack.pop();
            value
        }
        Schema::Inline(inline) => match &inline.body {
            SchemaBody::String => Value::String(string_sample(inline, hint, samples)),
            SchemaBody::Integer => Value::from(number_sample(inline, hint, samples) as i64),
            SchemaBody::Number => serde_json::json!(number_sample(inline, hint, samples)),
            SchemaBody::Boolean => Value::Bool(bool_sample(hint, samples)),
            SchemaBody::Enum(values) => Value::String(enum_sample(values, hint, samples)),
            SchemaBody::Array(item) => {
                let count = samples.size.max(1);
                let items = (0..count)
                    .map(|index| {
                        let child = mix(samples.seed, &format!("{hint}#{index}"));
                        let nested = Samples {
                            seed: child,
                            ..*samples
                        };
                        example_with(item, schemas, stack, warnings, hint, &nested)
                    })
                    .collect();
                Value::Array(items)
            }
            SchemaBody::Map(value) => {
                let mut object = serde_json::Map::new();
                object.insert(
                    "key".into(),
                    example_with(value, schemas, stack, warnings, "value", samples),
                );
                Value::Object(object)
            }
            SchemaBody::Object { fields } => {
                let mut object = serde_json::Map::new();
                let mut kept = 0;
                for field in fields {
                    if samples.minimal && !field.required {
                        continue;
                    }
                    kept += 1;
                    object.insert(
                        field.name.clone(),
                        field_value(field, schemas, stack, warnings, samples),
                    );
                }
                if samples.minimal && kept == 0 && !fields.is_empty() {
                    warnings.push(
                        "no field is known to be required; the minimal example is empty".into(),
                    );
                }
                Value::Object(object)
            }
            SchemaBody::Unresolved(name) => {
                warnings.push(format!("unresolved type `{name}`; its example is null"));
                Value::Null
            }
        },
    }
}

fn field_value(
    field: &Field,
    schemas: &BTreeMap<String, Schema>,
    stack: &mut Vec<String>,
    warnings: &mut Vec<String>,
    samples: &Samples<'_>,
) -> Value {
    if let Some(text) = samples
        .names
        .get(&field.name)
        .map(String::as_str)
        .or(field.example.as_deref())
        && let Some(value) = explicit_value(text, &field.schema)
    {
        return value;
    }
    example_with(
        &field.schema,
        schemas,
        stack,
        warnings,
        &field.name,
        samples,
    )
}

fn explicit_value(text: &str, schema: &Schema) -> Option<Value> {
    let Schema::Inline(inline) = schema else {
        return serde_json::from_str(text).ok();
    };
    match &inline.body {
        SchemaBody::String => Some(Value::String(text.to_owned())),
        SchemaBody::Integer => text.parse::<i64>().ok().map(Value::from),
        SchemaBody::Number => text
            .parse::<f64>()
            .ok()
            .filter(|n| n.is_finite())
            .map(|n| serde_json::json!(n)),
        SchemaBody::Boolean => match text {
            "true" => Some(Value::Bool(true)),
            "false" => Some(Value::Bool(false)),
            _ => None,
        },
        SchemaBody::Enum(values) if values.iter().any(|value| value == text) => {
            Some(Value::String(text.to_owned()))
        }
        _ => serde_json::from_str(text).ok(),
    }
}

fn string_sample(schema: &InlineSchema, hint: &str, samples: &Samples<'_>) -> String {
    if let Some(formatted) = format_sample(schema.constraints.format.as_deref()) {
        return formatted;
    }
    match samples.mode {
        SampleMode::Placeholder => "string".into(),
        SampleMode::Random => {
            let words = ["alpha", "bravo", "cedar", "delta"];
            words[mix(samples.seed, hint) as usize % words.len()].to_owned()
        }
        SampleMode::Semantic => semantic_string(hint),
    }
}

fn semantic_string(hint: &str) -> String {
    match normalize_name(hint).as_str() {
        "email" | "mail" => "alice@example.com".into(),
        "username" | "user" | "login" => "alice".into(),
        "name" | "nickname" => "alice".into(),
        "phone" | "mobile" | "tel" => "13800000000".into(),
        "status" | "state" => "ACTIVE".into(),
        "birthday" | "birthdate" => "2000-01-01".into(),
        "" => "string".into(),
        _ => hint.to_owned(),
    }
}

fn format_sample(format: Option<&str>) -> Option<String> {
    Some(match format? {
        "date" => "2020-01-01".into(),
        "date-time" => "2020-01-01T00:00:00Z".into(),
        "time" => "00:00:00".into(),
        "uuid" => "00000000-0000-0000-0000-000000000000".into(),
        "uri" => "https://example.com".into(),
        "email" => "user@example.com".into(),
        "byte" | "binary" => return None,
        _ => return None,
    })
}

fn number_sample(schema: &InlineSchema, hint: &str, samples: &Samples<'_>) -> f64 {
    let min = match schema.constraints.minimum {
        Some(min) if schema.constraints.exclusive_minimum => min + 1.0,
        Some(min) => min,
        None => 1.0,
    };
    let max = schema.constraints.maximum;
    if samples.mode != SampleMode::Random {
        return match max {
            Some(max) if min > max => max,
            _ => min,
        };
    }
    let upper = max.unwrap_or(min + 99.0);
    let span = (upper - min).max(0.0);
    let picked = min + (mix(samples.seed, hint) % 10_000) as f64 / 10_000.0 * span;
    if schema.constraints.exclusive_maximum && max.is_some_and(|max| picked >= max) {
        min
    } else {
        picked
    }
}

fn bool_sample(hint: &str, samples: &Samples<'_>) -> bool {
    match samples.mode {
        SampleMode::Random => mix(samples.seed, hint).is_multiple_of(2),
        _ => true,
    }
}

fn enum_sample(values: &[String], hint: &str, samples: &Samples<'_>) -> String {
    if values.is_empty() {
        return String::new();
    }
    let index = match samples.mode {
        SampleMode::Random => mix(samples.seed, hint) as usize % values.len(),
        _ => 0,
    };
    values[index].clone()
}

fn is_secret_name(hint: &str) -> bool {
    matches!(
        normalize_name(hint).as_str(),
        "password" | "passwd" | "token" | "secret" | "apikey" | "accesstoken" | "refreshtoken"
    )
}

fn normalize_name(hint: &str) -> String {
    hint.chars()
        .filter(|ch| ch.is_ascii_alphanumeric())
        .flat_map(|ch| ch.to_lowercase())
        .collect()
}

fn mix(seed: u64, hint: &str) -> u64 {
    let mut value = seed ^ 0x9E37_79B9_7F4A_7C15;
    for byte in hint.bytes() {
        value = value.wrapping_mul(131).wrapping_add(u64::from(byte));
    }
    value
}

//! Project `.easy-api.yaml`.
//!
//! Tokens are not fields of this file. Apifox and YApi credentials stay in
//! OpenIDEA's secret store (`apifox-token`, `yapi-token`).

use std::collections::BTreeMap;
use std::fmt;

/// Rules applied while parsing. Missing keys keep the defaults.
#[derive(Clone, PartialEq, Eq)]
pub struct Config {
    pub title: String,
    pub version: String,
    pub server: String,
    pub group: String,
    pub ignore_types: Vec<String>,
    pub ignore_fields: Vec<String>,
    pub ignore_operations: Vec<String>,
    /// Java type name to a schema kind: `string`, `integer`, `number`, `boolean`,
    /// or `string:date-time`.
    pub type_mappings: BTreeMap<String, String>,
    pub headers: Vec<(String, String)>,
    /// Simple names of annotations that mark an authenticated operation.
    pub auth_annotations: Vec<String>,
    pub apifox_project_id: String,
    pub apifox_overwrite: String,
    pub yapi_server: String,
    pub yapi_merge: String,
    /// Scalar `yapi.token` from `.easy-api.yaml` / `.easy.api.yml`.
    pub yapi_token: String,
    /// Per-module `yapi.token` mapping from `.easy.api.yml`.
    pub yapi_tokens: BTreeMap<String, String>,
    /// The key was present. An explicit default is not the same as a missing key.
    pub server_set: bool,
    pub title_set: bool,
    pub apifox_project_set: bool,
    pub yapi_server_set: bool,
    pub context_path: String,
    /// Spring `${property}` / `${property:default}` substitutions for mapping paths.
    pub placeholders: BTreeMap<String, String>,
    /// Fallback path constants when neither source nor imported built-ins define them.
    pub constants: BTreeMap<String, String>,
    pub default_profile: Option<String>,
    pub profiles: Vec<Profile>,
    pub ignore_paths: Vec<String>,
    pub ignore_param_annotations: Vec<String>,
    pub example_fields: BTreeMap<String, String>,
    pub example_mode: String,
    pub example_collection: usize,
    pub example_seed: u64,
    pub example_depth: usize,
    pub example_minimal: bool,
    pub wrappers: Vec<Wrapper>,
    pub category_strategy: String,
    pub category_strip: String,
    pub category_aliases: BTreeMap<String, String>,
    pub import_strategy: String,
    pub typescript_style: String,
    pub typescript_comments: bool,
    pub typescript_dependencies: bool,
    pub typescript_enum: String,
    pub typescript_mappings: BTreeMap<String, String>,
    /// Set when `.easy-api.yaml` exists but was not applied. Empty when there is no file or it parsed.
    pub load_error: String,
}

impl fmt::Debug for Config {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let yapi_token = if self.yapi_token.is_empty() {
            ""
        } else {
            "[REDACTED]"
        };
        let yapi_tokens: BTreeMap<&str, &str> = self
            .yapi_tokens
            .keys()
            .map(|key| (key.as_str(), "[REDACTED]"))
            .collect();
        f.debug_struct("Config")
            .field("title", &self.title)
            .field("version", &self.version)
            .field("server", &self.server)
            .field("group", &self.group)
            .field("ignore_types", &self.ignore_types)
            .field("ignore_fields", &self.ignore_fields)
            .field("ignore_operations", &self.ignore_operations)
            .field("type_mappings", &self.type_mappings)
            .field("headers", &self.headers)
            .field("auth_annotations", &self.auth_annotations)
            .field("apifox_project_id", &self.apifox_project_id)
            .field("apifox_overwrite", &self.apifox_overwrite)
            .field("yapi_server", &self.yapi_server)
            .field("yapi_merge", &self.yapi_merge)
            .field("yapi_token", &yapi_token)
            .field("yapi_tokens", &yapi_tokens)
            .field("server_set", &self.server_set)
            .field("title_set", &self.title_set)
            .field("apifox_project_set", &self.apifox_project_set)
            .field("yapi_server_set", &self.yapi_server_set)
            .field("context_path", &self.context_path)
            .field("placeholders", &self.placeholders)
            .field("constants", &self.constants)
            .field("default_profile", &self.default_profile)
            .field("profiles", &self.profiles)
            .field("ignore_paths", &self.ignore_paths)
            .field("ignore_param_annotations", &self.ignore_param_annotations)
            .field("example_fields", &self.example_fields)
            .field("example_mode", &self.example_mode)
            .field("example_collection", &self.example_collection)
            .field("example_seed", &self.example_seed)
            .field("example_depth", &self.example_depth)
            .field("example_minimal", &self.example_minimal)
            .field("wrappers", &self.wrappers)
            .field("category_strategy", &self.category_strategy)
            .field("category_strip", &self.category_strip)
            .field("category_aliases", &self.category_aliases)
            .field("import_strategy", &self.import_strategy)
            .field("typescript_style", &self.typescript_style)
            .field("typescript_comments", &self.typescript_comments)
            .field("typescript_dependencies", &self.typescript_dependencies)
            .field("typescript_enum", &self.typescript_enum)
            .field("typescript_mappings", &self.typescript_mappings)
            .field("load_error", &self.load_error)
            .finish()
    }
}

/// One export target. A project can upload student and admin APIs without editing tokens.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Profile {
    pub id: String,
    pub name: String,
    pub platform: String,
    pub server: String,
    pub project_id: String,
    pub token_ref: String,
    pub priority: i32,
    pub paths: Vec<String>,
    pub packages: Vec<String>,
    pub modules: Vec<String>,
    pub methods: Vec<String>,
    pub strategy: String,
    pub category_strategy: String,
    pub strip_prefix: String,
    pub aliases: BTreeMap<String, String>,
}

/// A response wrapper is recognized only when its type is configured.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Wrapper {
    pub type_name: String,
    pub data_path: String,
}

/// What a profile match decided. Equal priorities are never broken by file order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Route {
    One(Profile),
    Choose(Vec<Profile>),
    Fallback(Option<Profile>),
}

/// The parts of an endpoint a profile can match. Conditions that are empty are not tested.
#[derive(Clone, Copy, Debug)]
pub struct EndpointKey<'a> {
    pub package_name: &'a str,
    pub module_name: &'a str,
    pub paths: &'a [String],
    pub methods: &'a [String],
}

impl Default for Config {
    fn default() -> Self {
        Self {
            title: "API".into(),
            version: "0.0.0".into(),
            server: "http://localhost:8080".into(),
            group: String::new(),
            ignore_types: default_ignored_types(),
            ignore_fields: vec!["serialVersionUID".into()],
            ignore_operations: Vec::new(),
            type_mappings: BTreeMap::new(),
            headers: Vec::new(),
            auth_annotations: Vec::new(),
            apifox_project_id: String::new(),
            apifox_overwrite: "AUTO_MERGE".into(),
            yapi_server: String::new(),
            yapi_merge: "good".into(),
            yapi_token: String::new(),
            yapi_tokens: BTreeMap::new(),
            server_set: false,
            title_set: false,
            apifox_project_set: false,
            yapi_server_set: false,
            context_path: String::new(),
            placeholders: BTreeMap::new(),
            constants: BTreeMap::new(),
            default_profile: None,
            profiles: Vec::new(),
            ignore_paths: Vec::new(),
            ignore_param_annotations: Vec::new(),
            example_fields: BTreeMap::new(),
            example_mode: "example".into(),
            example_collection: 1,
            example_seed: 1,
            example_depth: 8,
            example_minimal: false,
            wrappers: Vec::new(),
            category_strategy: String::new(),
            category_strip: String::new(),
            category_aliases: BTreeMap::new(),
            import_strategy: "smart-merge".into(),
            typescript_style: "interface".into(),
            typescript_comments: true,
            typescript_dependencies: true,
            typescript_enum: "union".into(),
            typescript_mappings: BTreeMap::new(),
            load_error: String::new(),
        }
    }
}

impl Config {
    /// Replace Spring `${name}` and `${name:default}` using [`Self::placeholders`].
    pub fn resolve_placeholder(&self, raw: &str) -> String {
        resolve_placeholders(raw, &self.placeholders)
    }

    pub fn ignores_type(&self, name: &str) -> bool {
        self.ignore_types
            .iter()
            .any(|ignored| ignored == name || ignored.rsplit('.').next() == Some(name))
    }

    pub fn ignores_field(&self, name: &str) -> bool {
        self.ignore_fields
            .iter()
            .any(|ignored| field_glob(ignored, name))
    }

    pub fn ignores_path(&self, path: &str) -> bool {
        self.ignore_paths
            .iter()
            .any(|pattern| glob_match(pattern, path))
    }

    pub fn ignores_annotation(&self, name: &str) -> bool {
        self.ignore_param_annotations
            .iter()
            .any(|ignored| ignored == name || ignored.rsplit('.').next() == Some(name))
    }

    pub fn ignores_operation(&self, class_name: &str, method_name: &str) -> bool {
        let id = format!("{class_name}.{method_name}");
        self.ignore_operations
            .iter()
            .any(|ignored| ignored == &id || ignored == method_name)
    }

    pub fn has_yapi_tokens(&self) -> bool {
        !self.yapi_token.is_empty() || !self.yapi_tokens.is_empty()
    }

    /// Resolve a configured YApi token for `module_name` without guessing
    /// across ambiguous suffix matches.
    pub fn resolve_yapi_token(&self, module_name: &str) -> Option<&str> {
        let module = module_name.trim();
        if !module.is_empty() && !self.yapi_tokens.is_empty() {
            if let Some(token) = self.yapi_tokens.get(module)
                && !token.is_empty()
            {
                return Some(token.as_str());
            }
            let main_key = format!("{module}.main");
            if let Some(token) = self.yapi_tokens.get(&main_key)
                && !token.is_empty()
            {
                return Some(token.as_str());
            }
            let main_suffix = format!(".{module}.main");
            if let Some(token) = unique_suffix_token(&self.yapi_tokens, &main_suffix) {
                return Some(token);
            }
            let module_suffix = format!(".{module}");
            if let Some(token) = unique_suffix_token(&self.yapi_tokens, &module_suffix) {
                return Some(token);
            }
        }
        if !self.yapi_token.is_empty() {
            return Some(self.yapi_token.as_str());
        }
        for fallback in ["default", "*"] {
            if let Some(token) = self.yapi_tokens.get(fallback)
                && !token.is_empty()
            {
                return Some(token.as_str());
            }
        }
        None
    }
}

fn unique_suffix_token<'a>(tokens: &'a BTreeMap<String, String>, suffix: &str) -> Option<&'a str> {
    let mut hits = tokens
        .iter()
        .filter(|(key, value)| key.ends_with(suffix) && !value.is_empty());
    let (_, first) = hits.next()?;
    if hits.next().is_some() {
        return None;
    }
    Some(first.as_str())
}

pub fn default_ignored_types() -> Vec<String> {
    [
        "HttpServletRequest",
        "HttpServletResponse",
        "MultipartRequest",
        "MultipartHttpServletRequest",
        "HttpHeaders",
        "HttpMethod",
        "TimeZone",
        "ZoneId",
        "ServletRequest",
        "ServletResponse",
        "HttpSession",
        "BindingResult",
        "Errors",
        "Model",
        "ModelMap",
        "RedirectAttributes",
        "Principal",
        "Authentication",
        "Locale",
        "InputStream",
        "OutputStream",
        "Reader",
        "Writer",
        "UriComponentsBuilder",
        "WebRequest",
        "NativeWebRequest",
        "PushBuilder",
        "Pageable",
        "Sort",
        "SessionStatus",
        "ServerWebExchange",
        "ServerHttpRequest",
        "ServerHttpResponse",
    ]
    .into_iter()
    .map(str::to_owned)
    .collect()
}

/// Reads the restricted YAML this plugin accepts: nested mappings, lists of
/// scalars, and comments. Anchors and multiline strings are rejected.
pub fn parse_yaml(text: &str) -> Result<Config, String> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let value = parse_value(text)?;
    let mut config = Config::default();
    let Some(root) = value.as_map() else {
        return Err(".easy-api.yaml must be a mapping".into());
    };
    if let Some(info) = root.get("info").and_then(Yaml::as_map) {
        if let Some(title) = info.get("title").and_then(Yaml::as_str) {
            config.title = title.to_owned();
            config.title_set = true;
        }
        if let Some(version) = info.get("version").and_then(Yaml::as_str) {
            config.version = version.to_owned();
        }
    }
    if let Some(server) = root.get("server").and_then(Yaml::as_str) {
        let server = server.trim();
        check_http_base("server", server)?;
        config.server = server.to_owned();
        config.server_set = true;
    }
    if let Some(context) = root
        .get("contextPath")
        .or_else(|| root.get("context-path"))
        .and_then(Yaml::as_str)
    {
        config.context_path = context.to_owned();
    }
    for key in ["placeholders", "properties"] {
        if let Some(map) = root.get(key).and_then(Yaml::as_map) {
            for (name, value) in map {
                let Some(value) = value.as_str() else {
                    return Err(format!("{key}.{name} must be a string"));
                };
                config.placeholders.insert(name.clone(), value.to_owned());
            }
        }
    }
    if let Some(map) = root.get("constants").and_then(Yaml::as_map) {
        for (name, value) in map {
            let Some(value) = value.as_str() else {
                return Err(format!("constants.{name} must be a string"));
            };
            config.constants.insert(name.clone(), value.to_owned());
        }
    }
    if let Some(group) = root.get("group").and_then(Yaml::as_str) {
        config.group = group.to_owned();
    }
    extend_strings(&mut config.ignore_types, root.get("ignoreTypes"));
    extend_strings(&mut config.ignore_fields, root.get("ignoreFields"));
    extend_strings(&mut config.ignore_operations, root.get("ignoreOperations"));
    extend_strings(&mut config.auth_annotations, root.get("authAnnotations"));
    if let Some(mappings) = root.get("typeMappings").and_then(Yaml::as_map) {
        for (key, value) in mappings {
            let Some(value) = value.as_str() else {
                return Err(format!("typeMappings.{key} must be a string"));
            };
            config.type_mappings.insert(key.clone(), value.to_owned());
        }
    }
    if let Some(headers) = root.get("headers").and_then(Yaml::as_list) {
        for header in headers {
            let Some(header) = header.as_map() else {
                return Err("each headers entry must be a mapping with name and value".into());
            };
            let name = header
                .get("name")
                .and_then(Yaml::as_str)
                .ok_or("a header is missing name")?;
            let value = header
                .get("value")
                .and_then(Yaml::as_str)
                .ok_or("a header is missing value")?;
            if name.is_empty()
                || name
                    .bytes()
                    .any(|byte| byte == b':' || byte.is_ascii_whitespace())
                || name.chars().any(char::is_control)
                || value.chars().any(char::is_control)
            {
                return Err(
                    "a header name or value contains a control character, a space, or a colon"
                        .into(),
                );
            }
            config.headers.push((name.to_owned(), value.to_owned()));
        }
    }
    if let Some(apifox) = root.get("apifox").and_then(Yaml::as_map) {
        if let Some(id) = apifox.get("projectId").and_then(Yaml::as_str) {
            let id = id.trim();
            check_project_id(id)?;
            config.apifox_project_id = id.to_owned();
            config.apifox_project_set = true;
        }
        if let Some(mode) = apifox.get("overwrite").and_then(Yaml::as_str) {
            check_apifox_overwrite(mode)?;
            config.apifox_overwrite = mode.to_owned();
        }
    }
    if let Some(yapi) = root.get("yapi").and_then(Yaml::as_map) {
        if let Some(server) = yapi.get("server").and_then(Yaml::as_str) {
            let server = server.trim().trim_end_matches('/');
            check_http_base("yapi.server", server)?;
            config.yapi_server = server.to_owned();
            config.yapi_server_set = true;
        }
        if let Some(merge) = yapi.get("merge").and_then(Yaml::as_str) {
            check_yapi_merge(merge)?;
            config.yapi_merge = merge.to_owned();
        }
        if let Some(token) = yapi.get("token") {
            match token {
                Yaml::Scalar(text) => {
                    let value = text.trim();
                    if !value.is_empty() {
                        config.yapi_token = value.to_owned();
                    }
                }
                Yaml::Map(map) => {
                    for (module, value) in map {
                        let Some(value) = value.as_str() else {
                            return Err(format!("yapi.token.{module} must be a string"));
                        };
                        let value = value.trim();
                        if !value.is_empty() {
                            config.yapi_tokens.insert(module.clone(), value.to_owned());
                        }
                    }
                }
                Yaml::List(_) => {
                    return Err("yapi.token must be a string or a mapping".into());
                }
            }
        }
    }
    if let Some(defaults) = root.get("defaults").and_then(Yaml::as_map)
        && let Some(profile) = defaults.get("profile").and_then(Yaml::as_str)
        && !profile.is_empty()
    {
        config.default_profile = Some(profile.to_owned());
    }
    if let Some(profiles) = root.get("profiles").and_then(Yaml::as_map) {
        for (id, value) in profiles {
            let Some(body) = value.as_map() else {
                return Err(format!("profiles.{id} must be a mapping"));
            };
            config.profiles.push(read_profile(id, body)?);
        }
    }
    if let Some(strategy) = root.get("import-strategy").and_then(Yaml::as_str) {
        check_import_strategy(strategy)?;
        config.import_strategy = strategy.to_owned();
    }
    read_category(
        root.get("category"),
        &mut config.category_strategy,
        &mut config.category_strip,
        &mut config.category_aliases,
    )?;
    read_rules(root.get("rules"), &mut config)?;
    read_examples(root.get("examples"), &mut config)?;
    read_response(root.get("response"), &mut config)?;
    read_typescript(root.get("typescript"), &mut config)?;
    Ok(config)
}

fn read_profile(id: &str, body: &BTreeMap<String, Yaml>) -> Result<Profile, String> {
    let mut profile = Profile {
        id: id.to_owned(),
        name: body
            .get("name")
            .and_then(Yaml::as_str)
            .unwrap_or(id)
            .to_owned(),
        platform: body
            .get("platform")
            .and_then(Yaml::as_str)
            .unwrap_or("yapi")
            .to_owned(),
        server: body
            .get("server")
            .and_then(Yaml::as_str)
            .unwrap_or("")
            .to_owned(),
        project_id: body
            .get("project-id")
            .or_else(|| body.get("projectId"))
            .and_then(Yaml::as_str)
            .unwrap_or("")
            .to_owned(),
        token_ref: body
            .get("token-ref")
            .or_else(|| body.get("tokenRef"))
            .and_then(Yaml::as_str)
            .unwrap_or("")
            .to_owned(),
        priority: body
            .get("priority")
            .and_then(Yaml::as_str)
            .and_then(|text| text.parse().ok())
            .unwrap_or(0),
        paths: Vec::new(),
        packages: Vec::new(),
        modules: Vec::new(),
        methods: Vec::new(),
        strategy: body
            .get("import-strategy")
            .and_then(Yaml::as_str)
            .unwrap_or("smart-merge")
            .to_owned(),
        category_strategy: String::new(),
        strip_prefix: String::new(),
        aliases: BTreeMap::new(),
    };
    if let Some(matched) = body.get("match").and_then(Yaml::as_map) {
        profile.paths = string_list(matched.get("paths"));
        profile.packages = string_list(matched.get("packages"));
        profile.modules = string_list(matched.get("modules"));
        profile.methods = string_list(matched.get("methods"));
    }
    read_category(
        body.get("category"),
        &mut profile.category_strategy,
        &mut profile.strip_prefix,
        &mut profile.aliases,
    )?;
    if !profile.server.is_empty() {
        check_http_base(&format!("profiles.{id}.server"), &profile.server)?;
    }
    check_project_id(&profile.project_id).map_err(|error| format!("profiles.{id}: {error}"))?;
    check_import_strategy(&profile.strategy).map_err(|error| format!("profiles.{id}: {error}"))?;
    if !profile.token_ref.is_empty() && !declared_secret(&profile.token_ref) {
        return Err(format!(
            "profiles.{id}: token-ref `{}` is not a declared secret",
            profile.token_ref
        ));
    }
    Ok(profile)
}

fn read_category(
    value: Option<&Yaml>,
    strategy: &mut String,
    strip: &mut String,
    aliases: &mut BTreeMap<String, String>,
) -> Result<(), String> {
    let Some(body) = value.and_then(Yaml::as_map) else {
        return Ok(());
    };
    if let Some(text) = body.get("strategy").and_then(Yaml::as_str) {
        *strategy = text.to_owned();
    }
    if let Some(text) = body
        .get("strip-prefix")
        .or_else(|| body.get("stripPrefix"))
        .and_then(Yaml::as_str)
    {
        *strip = text.to_owned();
    }
    if let Some(map) = body.get("aliases").and_then(Yaml::as_map) {
        for (key, value) in map {
            let Some(value) = value.as_str() else {
                return Err(format!("category alias `{key}` must be a string"));
            };
            aliases.insert(key.clone(), value.to_owned());
        }
    }
    Ok(())
}

fn read_rules(value: Option<&Yaml>, config: &mut Config) -> Result<(), String> {
    let Some(rules) = value.and_then(Yaml::as_map) else {
        return Ok(());
    };
    if let Some(ignore) = rules.get("ignore").and_then(Yaml::as_map) {
        if let Some(parameters) = ignore.get("parameters").and_then(Yaml::as_map) {
            extend_strings(&mut config.ignore_types, parameters.get("types"));
            config.ignore_param_annotations = string_list(parameters.get("annotations"));
        }
        extend_strings(&mut config.ignore_fields, ignore.get("fields"));
        for pattern in string_list(ignore.get("endpoints")) {
            if pattern.contains('/') || pattern.contains('*') {
                config.ignore_paths.push(pattern);
            } else {
                config.ignore_operations.push(pattern);
            }
        }
    }
    if let Some(types) = rules.get("types").and_then(Yaml::as_map) {
        for (name, value) in types {
            let spec = match value {
                Yaml::Scalar(text) => text.clone(),
                Yaml::Map(body) => {
                    let kind = body.get("type").and_then(Yaml::as_str).unwrap_or("string");
                    let format = body.get("format").and_then(Yaml::as_str).unwrap_or("");
                    if format.is_empty() {
                        kind.to_owned()
                    } else {
                        format!("{kind}:{format}")
                    }
                }
                _ => return Err(format!("rules.types.{name} must be a string or a mapping")),
            };
            config.type_mappings.insert(name.clone(), spec);
        }
    }
    if let Some(security) = rules.get("security").and_then(Yaml::as_map)
        && let Some(annotations) = security.get("annotations").and_then(Yaml::as_map)
    {
        for name in annotations.keys() {
            if !config
                .auth_annotations
                .iter()
                .any(|existing| existing == name)
            {
                config.auth_annotations.push(name.clone());
            }
        }
    }
    if let Some(examples) = rules.get("examples") {
        read_examples(Some(examples), config)?;
    }
    Ok(())
}

fn read_examples(value: Option<&Yaml>, config: &mut Config) -> Result<(), String> {
    let Some(body) = value.and_then(Yaml::as_map) else {
        return Ok(());
    };
    if let Some(mode) = body.get("mode").and_then(Yaml::as_str) {
        config.example_mode = mode.to_owned();
        config.example_minimal = mode == "minimal";
    }
    if let Some(size) = body
        .get("collection-size")
        .or_else(|| body.get("collectionSize"))
        .and_then(Yaml::as_str)
        && let Ok(size) = size.parse::<usize>()
    {
        config.example_collection = size.max(1);
    }
    if let Some(depth) = body
        .get("max-depth")
        .or_else(|| body.get("maxDepth"))
        .and_then(Yaml::as_str)
        && let Ok(depth) = depth.parse::<usize>()
    {
        config.example_depth = depth.max(1);
    }
    if let Some(seed) = body.get("seed").and_then(Yaml::as_str)
        && let Ok(seed) = seed.parse::<u64>()
    {
        config.example_seed = seed;
    }
    if let Some(fields) = body.get("fields").and_then(Yaml::as_map) {
        for (name, value) in fields {
            let Some(value) = value.as_str() else {
                return Err(format!("examples.fields.{name} must be a string"));
            };
            config.example_fields.insert(name.clone(), value.to_owned());
        }
    }
    Ok(())
}

fn read_response(value: Option<&Yaml>, config: &mut Config) -> Result<(), String> {
    let Some(body) = value.and_then(Yaml::as_map) else {
        return Ok(());
    };
    let Some(wrappers) = body.get("wrappers").and_then(Yaml::as_list) else {
        return Ok(());
    };
    for wrapper in wrappers {
        let Some(wrapper) = wrapper.as_map() else {
            return Err("each response wrapper must be a mapping".into());
        };
        let type_name = wrapper
            .get("type")
            .and_then(Yaml::as_str)
            .ok_or("a response wrapper is missing type")?;
        let data_path = wrapper
            .get("data-path")
            .or_else(|| wrapper.get("dataPath"))
            .and_then(Yaml::as_str)
            .unwrap_or("data");
        config.wrappers.push(Wrapper {
            type_name: type_name.to_owned(),
            data_path: data_path.to_owned(),
        });
    }
    Ok(())
}

fn read_typescript(value: Option<&Yaml>, config: &mut Config) -> Result<(), String> {
    let Some(body) = value.and_then(Yaml::as_map) else {
        return Ok(());
    };
    if let Some(style) = body.get("style").and_then(Yaml::as_str) {
        config.typescript_style = style.to_owned();
    }
    if let Some(flag) = body.get("include-comments").and_then(Yaml::as_str) {
        config.typescript_comments = flag != "false";
    }
    if let Some(flag) = body.get("include-dependencies").and_then(Yaml::as_str) {
        config.typescript_dependencies = flag != "false";
    }
    if let Some(style) = body.get("enum-style").and_then(Yaml::as_str) {
        config.typescript_enum = style.to_owned();
    }
    if let Some(mappings) = body.get("type-mappings").and_then(Yaml::as_map) {
        for (name, value) in mappings {
            let Some(value) = value.as_str() else {
                return Err(format!("typescript.type-mappings.{name} must be a string"));
            };
            config
                .typescript_mappings
                .insert(name.clone(), value.to_owned());
        }
    }
    Ok(())
}

fn string_list(value: Option<&Yaml>) -> Vec<String> {
    value
        .and_then(Yaml::as_list)
        .map(|items| {
            items
                .iter()
                .filter_map(Yaml::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

/// Picks a profile. Several matches of the same priority stay unresolved.
pub fn route(config: &Config, key: EndpointKey<'_>, platform: Option<&str>) -> Route {
    let mut matched: Vec<&Profile> = config
        .profiles
        .iter()
        .filter(|profile| platform.is_none_or(|want| profile.platform.eq_ignore_ascii_case(want)))
        .filter(|profile| profile_matches(profile, key))
        .collect();
    if matched.is_empty() {
        let fallback = config.default_profile.as_deref().and_then(|id| {
            config.profiles.iter().find(|profile| {
                profile.id == id
                    && platform.is_none_or(|want| profile.platform.eq_ignore_ascii_case(want))
            })
        });
        return Route::Fallback(fallback.cloned());
    }
    let best = matched
        .iter()
        .map(|profile| profile.priority)
        .max()
        .unwrap_or(0);
    matched.retain(|profile| profile.priority == best);
    if matched.len() == 1 {
        Route::One(matched[0].clone())
    } else {
        Route::Choose(matched.into_iter().cloned().collect())
    }
}

fn profile_matches(profile: &Profile, key: EndpointKey<'_>) -> bool {
    let mut seen = false;
    if !profile.paths.is_empty() {
        seen = true;
        if !key.paths.iter().any(|path| {
            profile
                .paths
                .iter()
                .any(|pattern| glob_match(pattern, path))
        }) {
            return false;
        }
    }
    if !profile.packages.is_empty() {
        seen = true;
        if !profile
            .packages
            .iter()
            .any(|pattern| glob_match(pattern, key.package_name))
        {
            return false;
        }
    }
    if !profile.modules.is_empty() {
        seen = true;
        if !profile
            .modules
            .iter()
            .any(|pattern| pattern == key.module_name || glob_match(pattern, key.module_name))
        {
            return false;
        }
    }
    if !profile.methods.is_empty() {
        seen = true;
        if !key.methods.iter().any(|method| {
            profile
                .methods
                .iter()
                .any(|pattern| pattern.eq_ignore_ascii_case(method))
        }) {
            return false;
        }
    }
    seen
}

/// Expand Spring-style placeholders. Unknown keys without a default are left intact.
pub fn resolve_placeholders(raw: &str, values: &BTreeMap<String, String>) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut rest = raw;
    while let Some(start) = rest.find("${") {
        out.push_str(&rest[..start]);
        rest = &rest[start + 2..];
        let Some(end) = rest.find('}') else {
            out.push_str("${");
            out.push_str(rest);
            return out;
        };
        let body = &rest[..end];
        rest = &rest[end + 1..];
        let (name, default) = match body.split_once(':') {
            Some((name, default)) => (name.trim(), Some(default)),
            None => (body.trim(), None),
        };
        if let Some(value) = values.get(name) {
            out.push_str(value);
        } else if let Some(default) = default {
            out.push_str(default);
        } else {
            out.push_str("${");
            out.push_str(body);
            out.push('}');
        }
    }
    out.push_str(rest);
    out
}

pub fn glob_match(pattern: &str, text: &str) -> bool {
    let pattern = pattern.trim();
    if pattern.is_empty() || pattern == "*" || pattern == "**" {
        return true;
    }
    if let Some(prefix) = pattern
        .strip_suffix("/**")
        .or_else(|| pattern.strip_suffix(".**"))
    {
        return text == prefix
            || text.starts_with(&format!("{prefix}/"))
            || text.starts_with(&format!("{prefix}."));
    }
    if let Some(prefix) = pattern
        .strip_suffix("/*")
        .or_else(|| pattern.strip_suffix(".*"))
    {
        let Some(rest) = text.strip_prefix(prefix) else {
            return false;
        };
        let Some(rest) = rest.strip_prefix('/').or_else(|| rest.strip_prefix('.')) else {
            return false;
        };
        return !rest.contains('/') && !rest.contains('.');
    }
    pattern == text
}

fn field_glob(pattern: &str, name: &str) -> bool {
    if pattern == name {
        return true;
    }
    if let Some(suffix) = pattern
        .strip_prefix("**.")
        .or_else(|| pattern.strip_prefix("*."))
    {
        return name == suffix || name.ends_with(&format!(".{suffix}"));
    }
    false
}

/// Secret names this plugin is allowed to store. OpenIDEA rejects any other name.
pub const DECLARED_SECRETS: &[&str] = &[
    "apifox-token",
    "yapi-token",
    "apifox-admin",
    "yapi-student",
    "yapi-teacher",
];

pub fn declared_secret(name: &str) -> bool {
    DECLARED_SECRETS.contains(&name)
}

/// Apifox project ids are one URL path segment. A slash or query would change the import request.
pub fn check_project_id(value: &str) -> Result<(), String> {
    if value.is_empty() {
        return Ok(());
    }
    if value.len() <= 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-')
    {
        Ok(())
    } else {
        Err("apifox.projectId must be one project id, without a slash, query, or space".into())
    }
}

/// A configured base URL. A userinfo, backslash, or control character is rejected.
pub fn check_http_base(label: &str, value: &str) -> Result<(), String> {
    if value
        .chars()
        .any(|ch| ch.is_control() || ch.is_whitespace())
    {
        return Err(format!(
            "{label} contains whitespace or a control character"
        ));
    }
    let rest = value
        .strip_prefix("https://")
        .or_else(|| value.strip_prefix("http://"))
        .ok_or_else(|| format!("{label} must start with http:// or https://"))?;
    if rest.is_empty()
        || rest.starts_with('/')
        || rest.contains('@')
        || rest.contains('\\')
        || rest.contains('#')
        || rest.contains('?')
    {
        return Err(format!(
            "{label} must be an http(s) host and optional path, without user info, a query, or a fragment"
        ));
    }
    Ok(())
}

/// The URL Call API is about to send. Query strings are allowed; userinfo, fragments, and control characters are not.
pub fn check_call_url(value: &str) -> Result<(), String> {
    if value
        .chars()
        .any(|ch| ch.is_control() || ch.is_whitespace())
    {
        return Err("the call URL contains whitespace or a control character".into());
    }
    let rest = value
        .strip_prefix("https://")
        .or_else(|| value.strip_prefix("http://"))
        .ok_or_else(|| "the call URL must start with http:// or https://".to_owned())?;
    if rest.is_empty()
        || rest.starts_with('/')
        || rest.contains('@')
        || rest.contains('\\')
        || rest.contains('#')
    {
        return Err("the call URL must name a host, without user info or a fragment".into());
    }
    Ok(())
}

/// Apifox overwrite / import-strategy aliases accepted in `.easy-api.yaml`.
pub fn check_apifox_overwrite(value: &str) -> Result<(), String> {
    match value {
        "" | "smart-merge" | "AUTO_MERGE" | "overwrite" | "OVERWRITE_EXISTING" | "create-only"
        | "KEEP_EXISTING" => Ok(()),
        other => Err(format!(
            "unknown Apifox overwrite `{other}`; use smart-merge, overwrite, or create-only"
        )),
    }
}

/// YApi merge / import-strategy aliases accepted in `.easy-api.yaml`.
pub fn check_yapi_merge(value: &str) -> Result<(), String> {
    match value {
        "" | "smart-merge" | "good" | "overwrite" | "merge" | "create-only" | "normal" => Ok(()),
        other => Err(format!(
            "unknown YApi merge `{other}`; use smart-merge, overwrite, or create-only"
        )),
    }
}

/// Shared `import-strategy` values that both platforms understand.
pub fn check_import_strategy(value: &str) -> Result<(), String> {
    match value {
        "" | "smart-merge" | "overwrite" | "create-only" => Ok(()),
        other => Err(format!(
            "unknown import-strategy `{other}`; use smart-merge, overwrite, or create-only"
        )),
    }
}

fn extend_strings(into: &mut Vec<String>, value: Option<&Yaml>) {
    let Some(list) = value.and_then(Yaml::as_list) else {
        return;
    };
    for item in list {
        if let Some(text) = item.as_str()
            && !into.iter().any(|existing| existing == text)
        {
            into.push(text.to_owned());
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
enum Yaml {
    Scalar(String),
    List(Vec<Yaml>),
    Map(BTreeMap<String, Yaml>),
}

impl Yaml {
    fn as_str(&self) -> Option<&str> {
        match self {
            Self::Scalar(value) => Some(value),
            _ => None,
        }
    }

    fn as_list(&self) -> Option<&[Yaml]> {
        match self {
            Self::List(values) => Some(values),
            _ => None,
        }
    }

    fn as_map(&self) -> Option<&BTreeMap<String, Yaml>> {
        match self {
            Self::Map(values) => Some(values),
            _ => None,
        }
    }
}

fn parse_value(text: &str) -> Result<Yaml, String> {
    let mut lines = Vec::new();
    for (number, raw) in text.lines().enumerate() {
        let code = strip_comment(raw);
        if code.trim().is_empty() {
            continue;
        }
        let indent = code.chars().take_while(|ch| *ch == ' ').count();
        if code.contains('\t') {
            return Err(format!(
                "line {}: tabs are not allowed in .easy-api.yaml",
                number + 1
            ));
        }
        lines.push((number + 1, indent, code.trim().to_owned()));
    }
    let mut index = 0;
    parse_block(&lines, 0, &mut index)
}

fn parse_block(
    lines: &[(usize, usize, String)],
    indent: usize,
    index: &mut usize,
) -> Result<Yaml, String> {
    if *index >= lines.len() {
        return Ok(Yaml::Map(BTreeMap::new()));
    }
    let first = &lines[*index].2;
    if first.starts_with("- ") || first == "-" {
        let mut items = Vec::new();
        while *index < lines.len()
            && lines[*index].1 == indent
            && (lines[*index].2.starts_with("- ") || lines[*index].2 == "-")
        {
            let (number, _, text) = &lines[*index];
            // `trim()` turns a line that was only `- ` into `-`.
            let item = if text == "-" { "" } else { text[2..].trim() };
            *index += 1;
            if item.is_empty() {
                items.push(parse_block(lines, indent + 2, index)?);
            } else if item.contains(':') && !item.starts_with('"') && !item.starts_with('\'') {
                let mut nested = Vec::new();
                nested.push((*number, indent + 2, item.to_owned()));
                while *index < lines.len() && lines[*index].1 > indent {
                    nested.push(lines[*index].clone());
                    *index += 1;
                }
                let mut nested_index = 0;
                items.push(parse_block(&nested, indent + 2, &mut nested_index)?);
            } else {
                items.push(Yaml::Scalar(unquote(item)));
            }
        }
        return Ok(Yaml::List(items));
    }
    let mut map = BTreeMap::new();
    while *index < lines.len() && lines[*index].1 == indent {
        let (number, _, text) = &lines[*index];
        let Some((key, rest)) = text.split_once(':') else {
            return Err(format!("line {number}: expected key: value"));
        };
        let key = unquote(key.trim());
        if key.is_empty() {
            return Err(format!("line {number}: empty key"));
        }
        let rest = rest.trim();
        *index += 1;
        let value = if rest.is_empty() {
            if *index < lines.len() && lines[*index].1 > indent {
                parse_block(lines, lines[*index].1, index)?
            } else {
                Yaml::Scalar(String::new())
            }
        } else if rest.starts_with('[') && rest.ends_with(']') {
            let inner = &rest[1..rest.len() - 1];
            let items = if inner.trim().is_empty() {
                Vec::new()
            } else {
                inner
                    .split(',')
                    .map(|item| Yaml::Scalar(unquote(item.trim())))
                    .collect()
            };
            Yaml::List(items)
        } else if rest.starts_with('{')
            || rest.starts_with('&')
            || rest.starts_with('*')
            || rest.starts_with('|')
            || rest.starts_with('>')
        {
            return Err(format!(
                "line {number}: flow-style mappings, anchors, and block scalars are not supported; use a block map"
            ));
        } else {
            Yaml::Scalar(unquote(rest))
        };
        map.insert(key, value);
    }
    Ok(Yaml::Map(map))
}

/// `#` starts a comment only outside quotes and after whitespace, matching YAML plain scalars.
fn strip_comment(raw: &str) -> &str {
    let mut quote = None;
    let mut escaped = false;
    let mut after_space = true;
    for (index, ch) in raw.char_indices() {
        if escaped {
            escaped = false;
            after_space = false;
            continue;
        }
        if quote == Some('"') && ch == '\\' {
            escaped = true;
            after_space = false;
            continue;
        }
        if ch == '"' || ch == '\'' {
            if quote == Some(ch) {
                quote = None;
            } else if quote.is_none() {
                quote = Some(ch);
            }
            after_space = false;
            continue;
        }
        if ch == '#' && quote.is_none() && after_space {
            return &raw[..index];
        }
        after_space = ch.is_whitespace();
    }
    raw
}

fn unquote(text: &str) -> String {
    let text = text.trim();
    if text.len() >= 2 {
        let bytes = text.as_bytes();
        if (bytes[0] == b'"' && bytes[text.len() - 1] == b'"')
            || (bytes[0] == b'\'' && bytes[text.len() - 1] == b'\'')
        {
            return text[1..text.len() - 1].to_owned();
        }
    }
    text.to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_project_rules() {
        let config = parse_yaml(
            r#"
info:
  title: Shop
  version: "1.2"
server: http://localhost:9090
placeholders:
  api.prefix: /api/v1
ignoreTypes:
  - Pageable
ignoreFields: [password]
typeMappings:
  com.example.Money: number
headers:
  - name: X-Tenant
    value: demo
authAnnotations: [PreAuthorize]
apifox:
  projectId: "42"
yapi:
  server: https://yapi.example.com
  merge: merge
"#,
        )
        .unwrap();
        assert_eq!(config.title, "Shop");
        assert_eq!(config.version, "1.2");
        assert_eq!(config.server, "http://localhost:9090");
        assert_eq!(
            config.resolve_placeholder("${api.prefix}/users"),
            "/api/v1/users"
        );
        assert_eq!(
            config.resolve_placeholder("${missing:/fallback}"),
            "/fallback"
        );
        assert!(config.ignores_type("Pageable"));
        assert!(config.ignores_field("password"));
        assert_eq!(config.type_mappings["com.example.Money"], "number");
        assert_eq!(config.headers, vec![("X-Tenant".into(), "demo".into())]);
        assert_eq!(config.auth_annotations, vec![String::from("PreAuthorize")]);
        assert_eq!(config.apifox_project_id, "42");
        assert_eq!(config.yapi_server, "https://yapi.example.com");
        assert_eq!(config.yapi_merge, "merge");
        assert!(config.server_set);
        assert!(config.profiles.is_empty());
    }

    #[test]
    fn an_explicit_default_server_is_not_treated_as_unset() {
        let config = parse_yaml("server: http://localhost:8080\n").unwrap();
        assert!(config.server_set);
        assert_eq!(config.server, "http://localhost:8080");
        let missing = parse_yaml("info:\n  title: Shop\n").unwrap();
        assert!(!missing.server_set);
        assert!(missing.title_set);
    }

    #[test]
    fn profiles_match_on_path_and_package_and_do_not_use_file_order() {
        let config = parse_yaml(
            r#"
defaults:
  profile: student
profiles:
  student:
    name: 学生端接口
    platform: yapi
    server: https://yapi.example.com
    token-ref: yapi-student
    priority: 1
    match:
      paths:
        - /student/**
  teacher:
    name: 教师端接口
    platform: yapi
    server: https://yapi.example.com
    token-ref: yapi-teacher
    priority: 1
    match:
      paths:
        - /student/**
  admin:
    name: 管理端接口
    platform: apifox
    project-id: "123456"
    token-ref: apifox-admin
    match:
      packages:
        - com.example.admin.**
      paths:
        - /admin/**
rules:
  ignore:
    fields:
      - "**.serialVersionUID"
    endpoints:
      - /internal/**
  types:
    java.time.LocalDate:
      type: string
      format: date
response:
  wrappers:
    - type: com.example.common.ApiRes
      data-path: data
examples:
  mode: example
  seed: 42
  fields:
    username: alice
"#,
        )
        .unwrap();
        assert_eq!(config.default_profile.as_deref(), Some("student"));
        assert!(config.ignores_field("serialVersionUID"));
        assert!(config.ignores_path("/internal/health"));
        assert_eq!(
            config
                .type_mappings
                .get("java.time.LocalDate")
                .map(String::as_str),
            Some("string:date")
        );
        assert_eq!(config.wrappers[0].data_path, "data");
        assert_eq!(config.example_fields["username"], "alice");
        assert_eq!(config.example_seed, 42);
        let student = EndpointKey {
            package_name: "com.example.student",
            module_name: "student-api",
            paths: &["/student/list".into()],
            methods: &["GET".into()],
        };
        match route(&config, student, None) {
            Route::Choose(profiles) => {
                let ids: Vec<_> = profiles.iter().map(|profile| profile.id.as_str()).collect();
                assert!(
                    ids.contains(&"student") && ids.contains(&"teacher"),
                    "{ids:?}"
                );
            }
            other => panic!("expected a tie, got {other:?}"),
        }
        let admin = EndpointKey {
            package_name: "com.example.admin.web",
            module_name: "",
            paths: &["/admin/users".into()],
            methods: &["GET".into()],
        };
        match route(&config, admin, Some("apifox")) {
            Route::One(profile) => assert_eq!(profile.id, "admin"),
            other => panic!("expected admin, got {other:?}"),
        }
        let other = EndpointKey {
            package_name: "com.example.other",
            module_name: "",
            paths: &["/other".into()],
            methods: &["GET".into()],
        };
        match route(&config, other, None) {
            Route::Fallback(Some(profile)) => assert_eq!(profile.id, "student"),
            other => panic!("expected the default profile, got {other:?}"),
        }
        match route(&config, other, Some("apifox")) {
            Route::Fallback(None) => {}
            other => panic!("a yapi default must not satisfy an Apifox upload, got {other:?}"),
        }
    }

    #[test]
    fn quoted_hashes_bom_and_unsafe_urls_stay_intact_or_fail() {
        let config = parse_yaml(
            "\u{feff}server: \"http://example.com/api\"\nheaders:\n  - name: X-Trace\n    value: \"abc#def\"\n  - name: X-Plain\n    value: abc#def\n",
        )
        .unwrap();
        assert_eq!(config.server, "http://example.com/api");
        assert_eq!(
            config.headers,
            vec![
                ("X-Trace".into(), "abc#def".into()),
                ("X-Plain".into(), "abc#def".into())
            ]
        );
        let commented = parse_yaml("server: http://localhost:8080 # local\n").unwrap();
        assert_eq!(commented.server, "http://localhost:8080");
        let injected = parse_yaml("apifox:\n  projectId: \"42/../9\"\n").unwrap_err();
        assert!(injected.contains("project id"), "{injected}");
        let header = parse_yaml("headers:\n  - name: X-Evil\n    value: \"a\rb\"\n").unwrap_err();
        assert!(header.contains("control"), "{header}");
        let userinfo =
            parse_yaml("yapi:\n  server: https://user:token@evil.example\n").unwrap_err();
        assert!(userinfo.contains("user info"), "{userinfo}");
    }

    #[test]
    fn parses_easyyapi_four_space_yapi_tokens_and_resolves_without_guessing() {
        let cfg = parse_yaml(
            r#"
yapi:
    server: https://yapi.shushangyun.com
    token:
        micro-services.aftersales-service.main: tok-aftersales
        micro-services.order-service.main: tok-order
        exact-service: tok-exact
        main-service.main: tok-main
        legacy.plain-service: tok-plain
        proj-a.dup-service.main: tok-dup-a
        proj-b.dup-service.main: tok-dup-b
"#,
        )
        .unwrap();
        assert_eq!(cfg.yapi_server, "https://yapi.shushangyun.com");
        assert!(cfg.yapi_server_set);
        assert!(cfg.yapi_token.is_empty());
        assert_eq!(
            cfg.resolve_yapi_token("aftersales-service"),
            Some("tok-aftersales")
        );
        assert_eq!(cfg.resolve_yapi_token("order-service"), Some("tok-order"));
        assert_eq!(cfg.resolve_yapi_token("exact-service"), Some("tok-exact"));
        assert_eq!(cfg.resolve_yapi_token("main-service"), Some("tok-main"));
        assert_eq!(cfg.resolve_yapi_token("plain-service"), Some("tok-plain"));
        // Ambiguous suffix match must not guess.
        assert_eq!(cfg.resolve_yapi_token("dup-service"), None);
        assert_eq!(cfg.resolve_yapi_token("unknown-service"), None);

        // Scalar yapi.token and default/* fallbacks.
        let scalar =
            parse_yaml("yapi:\n    server: https://yapi.example.com\n    token: scalar-tok\n")
                .unwrap();
        assert_eq!(scalar.yapi_token, "scalar-tok");
        assert_eq!(scalar.resolve_yapi_token("any-service"), Some("scalar-tok"));

        let fallback = parse_yaml("yapi:\n  token:\n    default: fallback-tok\n").unwrap();
        assert_eq!(
            fallback.resolve_yapi_token("unmatched"),
            Some("fallback-tok")
        );

        let wildcard = parse_yaml("yapi:\n  token:\n    \"*\": star-tok\n").unwrap();
        assert_eq!(wildcard.resolve_yapi_token("unmatched"), Some("star-tok"));

        // Non-string map entry errors cleanly without echoing secrets.
        let bad =
            parse_yaml("yapi:\n  token:\n    mod-a:\n      nested: secret-val\n").unwrap_err();
        assert!(bad.contains("yapi.token.mod-a must be a string"), "{bad}");
        assert!(!bad.contains("secret-val"), "{bad}");

        // Debug output must redact plaintext tokens.
        let map_debug = format!("{cfg:?}");
        assert!(map_debug.contains("[REDACTED]"), "{map_debug}");
        assert!(!map_debug.contains("tok-aftersales"), "{map_debug}");
        assert!(!map_debug.contains("tok-order"), "{map_debug}");
        let scalar_debug = format!("{scalar:?}");
        assert!(scalar_debug.contains("[REDACTED]"), "{scalar_debug}");
        assert!(!scalar_debug.contains("scalar-tok"), "{scalar_debug}");
    }
}

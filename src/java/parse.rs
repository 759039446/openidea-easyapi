//! Tree-sitter Java: mappings, string constants, and the method at a caret.
//!
//! A caret in the method's Javadoc counts, because comments sit outside the
//! method node. String constants in another file are loaded by the caller
//! before these functions run.

use crate::model::HttpMethod;
use crate::spring::{self, MethodSpec};
use std::collections::{BTreeMap, BTreeSet};
use tree_sitter::{Node, Parser};

pub(crate) const TYPE_KINDS: &[&str] = &[
    "class_declaration",
    "record_declaration",
    "interface_declaration",
    "enum_declaration",
    "annotation_type_declaration",
];

pub(crate) fn new_parser() -> Result<Parser, String> {
    let mut parser = Parser::new();
    let language: tree_sitter::Language = tree_sitter_java::LANGUAGE.into();
    parser
        .set_language(&language)
        .map_err(|err| format!("tree-sitter Java failed to load: {err}"))?;
    Ok(parser)
}

pub(crate) fn parse_with(parser: &mut Parser, source: &str) -> Result<tree_sitter::Tree, String> {
    parser
        .parse(source, None)
        .ok_or_else(|| "tree-sitter produced no Java tree".to_owned())
}

pub(crate) fn parse_tree(source: &str) -> Result<tree_sitter::Tree, String> {
    let mut parser = new_parser()?;
    parse_with(&mut parser, source)
}

#[derive(Clone)]
pub(crate) struct Mapping {
    pub present: bool,
    pub paths: Vec<String>,
    pub methods: Vec<HttpMethod>,
    /// Later Spring mapping annotations. Spring Framework uses only the first.
    pub ignored_siblings: Vec<String>,
    /// `params` expressions (`token`, `a=1`, `!debug`).
    pub params: Vec<String>,
    /// `headers` expressions after Content-Type / Accept are folded into media.
    pub headers: Vec<String>,
    /// Mapping name from `@RequestMapping(name=…)`.
    pub name: Option<String>,
    /// Spring 6.1+ `version` attributes.
    pub versions: Vec<String>,
    /// Consumes contributed by composed `@AliasFor` (or direct mapping attrs).
    pub consumes: Vec<String>,
    /// Produces contributed by composed `@AliasFor` (or direct mapping attrs).
    pub produces: Vec<String>,
}

pub(crate) fn read_mapping(
    node: Node,
    source: &str,
    scope: &Scope,
    enclosing: &[String],
    root: Node,
    stack: &mut Vec<String>,
) -> Result<Mapping, String> {
    let mut mapping = Mapping {
        present: false,
        paths: Vec::new(),
        methods: Vec::new(),
        ignored_siblings: Vec::new(),
        params: Vec::new(),
        headers: Vec::new(),
        name: None,
        versions: Vec::new(),
        consumes: Vec::new(),
        produces: Vec::new(),
    };
    let mut bare_verb = false;
    let mut spring_taken = false;
    // Spring 6.2.8 keeps a direct `@RequestMapping` over composed verb shortcuts
    // when both are present on the same element.
    let prefer_request_mapping = annotations(node).into_iter().any(|annotation| {
        spring::is_spring_mapping(&annotation_name(annotation, source))
            && annotation_name(annotation, source) == "RequestMapping"
    });
    for annotation in annotations(node) {
        let simple = annotation_name(annotation, source);
        if let Some(spec) = spring::mapping_spec(&simple) {
            if spring::is_spring_mapping(&simple) {
                if prefer_request_mapping && simple != "RequestMapping" {
                    mapping.ignored_siblings.push(simple);
                    continue;
                }
                if spring_taken {
                    mapping.ignored_siblings.push(simple);
                    continue;
                }
                spring_taken = true;
            }
            mapping.present = true;
            merge_constraint_expressions(&mut mapping, annotation, source, &BTreeMap::new());
            merge_media_expressions(&mut mapping, annotation, source, &BTreeMap::new());
            merge_versions(&mut mapping, annotation, source, &BTreeMap::new());
            if mapping.name.is_none() {
                mapping.name = ann_name(annotation, source);
            }
            let (paths, methods) =
                annotation_arguments(annotation, source, scope, enclosing, &BTreeMap::new())?;
            let contributed = !paths.is_empty();
            if contributed {
                mapping.paths.extend(paths);
            }
            match spec {
                MethodSpec::Fixed(verb) => {
                    mapping.methods.push(verb);
                    // `@GET` next to `@Path` must not add a second, empty path.
                    if !contributed {
                        bare_verb = true;
                    }
                }
                MethodSpec::FromAttribute => {
                    mapping.methods.extend(methods);
                    if !contributed {
                        mapping.paths.push(String::new());
                    }
                }
            }
            continue;
        }
        if stack.iter().any(|seen| seen == &simple) || !scope.has_local_annotation(&simple) {
            continue;
        }
        let Some(decl) = annotation_declaration(root, &simple, source) else {
            continue;
        };
        stack.push(simple);
        let meta = read_mapping(
            decl,
            source,
            scope,
            &enclosing_names(decl, source),
            root,
            stack,
        )?;
        let aliases = alias_for_map(decl, source);
        stack.pop();
        if !meta.present {
            continue;
        }
        mapping.present = true;
        let (paths, methods) =
            annotation_arguments(annotation, source, scope, enclosing, &aliases)?;
        if paths.is_empty() {
            mapping.paths.extend(meta.paths);
        } else {
            mapping.paths.extend(paths);
        }
        if mapping.methods.is_empty() {
            if methods.is_empty() {
                mapping.methods.extend(meta.methods);
            } else {
                mapping.methods.extend(methods);
            }
        }
        for expression in meta.params {
            push_unique(&mut mapping.params, expression);
        }
        for expression in meta.headers {
            push_unique(&mut mapping.headers, expression);
        }
        for expression in meta.versions {
            push_unique(&mut mapping.versions, expression);
        }
        for media in meta.consumes {
            push_unique(&mut mapping.consumes, media);
        }
        for media in meta.produces {
            push_unique(&mut mapping.produces, media);
        }
        merge_constraint_expressions(&mut mapping, annotation, source, &aliases);
        merge_media_expressions(&mut mapping, annotation, source, &aliases);
        merge_versions(&mut mapping, annotation, source, &aliases);
        if mapping.name.is_none() {
            mapping.name = meta.name.or_else(|| ann_name(annotation, source));
        }
    }
    if mapping.paths.is_empty() && bare_verb {
        mapping.paths.push(String::new());
    }
    Ok(mapping)
}

pub(crate) fn annotation_declaration<'a>(
    root: Node<'a>,
    simple: &str,
    source: &str,
) -> Option<Node<'a>> {
    fn walk<'a>(node: Node<'a>, simple: &str, source: &str) -> Option<Node<'a>> {
        if matches!(
            node.kind(),
            "block"
                | "constructor_body"
                | "static_initializer"
                | "method_declaration"
                | "constructor_declaration"
                | "compact_constructor_declaration"
                | "field_declaration"
                | "constant_declaration"
                | "import_declaration"
                | "package_declaration"
        ) {
            return None;
        }
        if node.kind() == "annotation_type_declaration"
            && node
                .child_by_field_name("name")
                .is_some_and(|name| node_text(name, source) == simple)
        {
            return Some(node);
        }
        for (_, child) in children(node) {
            if let Some(found) = walk(child, simple, source) {
                return Some(found);
            }
        }
        None
    }
    walk(root, simple, source)
}

pub(crate) fn annotation_arguments(
    annotation: Node,
    source: &str,
    scope: &Scope,
    enclosing: &[String],
    aliases: &BTreeMap<String, String>,
) -> Result<(Vec<String>, Vec<HttpMethod>), String> {
    let mut paths = Vec::new();
    let mut methods = Vec::new();
    let Some(args) = annotation.child_by_field_name("arguments") else {
        return Ok((paths, methods));
    };
    let values: Vec<Node> = children(args)
        .into_iter()
        .map(|(_, child)| child)
        .filter(|child| child.is_named())
        .collect();
    if values.len() == 1 && values[0].kind() != "element_value_pair" {
        paths.extend(path_list(values[0], source, scope, enclosing)?);
        return Ok((paths, methods));
    }
    let mut value_paths = None;
    let mut path_paths = None;
    for pair in values {
        if pair.kind() != "element_value_pair" {
            return Err(format!("unsupported annotation argument ({})", pair.kind()));
        }
        let key = node_text(
            pair.child_by_field_name("key")
                .ok_or_else(|| missing(pair, "annotation key"))?,
            source,
        );
        let spring_key = aliases.get(key).map(String::as_str).unwrap_or(key);
        let value = visible(
            pair.child_by_field_name("value")
                .ok_or_else(|| missing(pair, "annotation value"))?,
        );
        match spring_key {
            "value" => value_paths = Some(path_list(value, source, scope, enclosing)?),
            "path" => path_paths = Some(path_list(value, source, scope, enclosing)?),
            "method" => methods.extend(method_list(value, source)?),
            _ => {}
        }
    }
    match (value_paths, path_paths) {
        (Some(left), Some(right)) if left == right => paths.extend(left),
        (Some(_), Some(_)) => {
            return Err(
                "RequestMapping `value` and `path` differ; Spring treats them as @AliasFor".into(),
            );
        }
        (Some(left), None) | (None, Some(left)) => paths.extend(left),
        (None, None) => {}
    }
    Ok((paths, methods))
}

fn merge_constraint_expressions(
    mapping: &mut Mapping,
    annotation: Node,
    source: &str,
    aliases: &BTreeMap<String, String>,
) {
    for expression in aliased_expressions(annotation, source, aliases, "params") {
        push_unique(&mut mapping.params, expression);
    }
    for expression in aliased_expressions(annotation, source, aliases, "headers") {
        let lower = expression.to_ascii_lowercase();
        if lower.starts_with("content-type") || lower.starts_with("accept") {
            continue;
        }
        push_unique(&mut mapping.headers, expression);
    }
}

fn merge_media_expressions(
    mapping: &mut Mapping,
    annotation: Node,
    source: &str,
    aliases: &BTreeMap<String, String>,
) {
    for media in aliased_expressions(annotation, source, aliases, "consumes") {
        push_unique(&mut mapping.consumes, media);
    }
    for media in aliased_expressions(annotation, source, aliases, "produces") {
        push_unique(&mut mapping.produces, media);
    }
}

fn merge_versions(
    mapping: &mut Mapping,
    annotation: Node,
    source: &str,
    aliases: &BTreeMap<String, String>,
) {
    for version in aliased_expressions(annotation, source, aliases, "version") {
        push_unique(&mut mapping.versions, version);
    }
}

fn aliased_expressions(
    annotation: Node,
    source: &str,
    aliases: &BTreeMap<String, String>,
    spring_key: &str,
) -> Vec<String> {
    let mut out = Vec::new();
    for expression in named_expressions(annotation, source, spring_key) {
        push_unique(&mut out, expression);
    }
    for (local, target) in aliases {
        if target == spring_key {
            for expression in named_expressions(annotation, source, local) {
                push_unique(&mut out, expression);
            }
        }
    }
    out
}

fn named_expressions(annotation: Node, source: &str, key: &str) -> Vec<String> {
    let Some(args) = annotation.child_by_field_name("arguments") else {
        return Vec::new();
    };
    for (_, child) in children(args) {
        if child.kind() != "element_value_pair" {
            continue;
        }
        let Some(name) = child.child_by_field_name("key") else {
            continue;
        };
        if node_text(name, source) != key {
            continue;
        }
        let Some(value) = child.child_by_field_name("value") else {
            continue;
        };
        let value = visible(value);
        if value.kind() == "element_value_array_initializer" {
            return children(value)
                .into_iter()
                .map(|(_, item)| item)
                .filter(|item| item.is_named())
                .map(|item| unquote_annotation(node_text(visible(item), source)))
                .collect();
        }
        return vec![unquote_annotation(node_text(value, source))];
    }
    Vec::new()
}

fn ann_name(annotation: Node, source: &str) -> Option<String> {
    let args = annotation.child_by_field_name("arguments")?;
    for (_, child) in children(args) {
        if child.kind() != "element_value_pair" {
            continue;
        }
        let Some(key) = child.child_by_field_name("key") else {
            continue;
        };
        if node_text(key, source) != "name" {
            continue;
        }
        let Some(value) = child.child_by_field_name("value") else {
            continue;
        };
        let text = unquote_annotation(node_text(visible(value), source));
        if text.is_empty() {
            return None;
        }
        return Some(text);
    }
    None
}

fn push_unique(values: &mut Vec<String>, value: String) {
    if !values.contains(&value) {
        values.push(value);
    }
}

/// Map composed-annotation attributes to `@RequestMapping` attributes via `@AliasFor`.
pub(crate) fn alias_for_map(decl: Node, source: &str) -> BTreeMap<String, String> {
    let mut aliases = BTreeMap::new();
    let Some(body) = decl.child_by_field_name("body").or_else(|| {
        children(decl)
            .into_iter()
            .map(|(_, child)| child)
            .find(|child| child.kind() == "annotation_type_body")
    }) else {
        return aliases;
    };
    for (_, child) in children(body) {
        if child.kind() != "annotation_type_element_declaration" {
            continue;
        }
        let Some(name_node) = child.child_by_field_name("name") else {
            continue;
        };
        let local = node_text(name_node, source).to_owned();
        let Some(attribute) = alias_for_attribute(child, source, &local) else {
            continue;
        };
        aliases.insert(local, attribute);
    }
    aliases
}

fn alias_for_attribute(element: Node, source: &str, local: &str) -> Option<String> {
    for annotation in annotations(element) {
        if annotation_name(annotation, source) != "AliasFor" {
            continue;
        }
        let mut annotation_target = None;
        let mut attribute = None;
        let Some(args) = annotation.child_by_field_name("arguments") else {
            return Some(local.to_owned());
        };
        for (_, child) in children(args) {
            if child.kind() != "element_value_pair" {
                // Bare value on @AliasFor is unusual; ignore.
                continue;
            }
            let Some(key) = child.child_by_field_name("key") else {
                continue;
            };
            let Some(value) = child.child_by_field_name("value") else {
                continue;
            };
            match node_text(key, source) {
                "annotation" => {
                    annotation_target = Some(class_literal_name(visible(value), source));
                }
                "attribute" | "value" => {
                    attribute = Some(unquote_annotation(node_text(visible(value), source)));
                }
                _ => {}
            }
        }
        if annotation_target
            .as_deref()
            .is_some_and(|name| name != "RequestMapping")
        {
            continue;
        }
        return Some(attribute.unwrap_or_else(|| local.to_owned()));
    }
    None
}

fn class_literal_name(node: Node, source: &str) -> String {
    let node = visible(node);
    if node.kind() == "field_access" {
        let field = node
            .child_by_field_name("field")
            .map(|field| node_text(field, source))
            .unwrap_or("");
        if field == "class"
            && let Some(object) = node.child_by_field_name("object")
        {
            return last_identifier(object, source);
        }
    }
    let text = node_text(node, source);
    text.strip_suffix(".class")
        .unwrap_or(text)
        .rsplit('.')
        .next()
        .unwrap_or(text)
        .to_owned()
}

fn unquote_annotation(text: &str) -> String {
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

fn path_list(
    node: Node,
    source: &str,
    scope: &Scope,
    enclosing: &[String],
) -> Result<Vec<String>, String> {
    let node = visible(node);
    if node.kind() == "element_value_array_initializer" {
        return children(node)
            .into_iter()
            .map(|(_, child)| child)
            .filter(|child| child.is_named())
            .map(|child| eval_path(child, source, scope, enclosing, &mut Vec::new()))
            .collect();
    }
    Ok(vec![eval_path(
        node,
        source,
        scope,
        enclosing,
        &mut Vec::new(),
    )?])
}

fn method_list(node: Node, source: &str) -> Result<Vec<HttpMethod>, String> {
    let node = visible(node);
    if node.kind() == "element_value_array_initializer" {
        return children(node)
            .into_iter()
            .map(|(_, child)| child)
            .filter(|child| child.is_named())
            .map(|child| http_method(child, source))
            .collect();
    }
    Ok(vec![http_method(node, source)?])
}

fn http_method(node: Node, source: &str) -> Result<HttpMethod, String> {
    let node = visible(node);
    let name = match node.kind() {
        "field_access" => node_text(
            node.child_by_field_name("field")
                .ok_or_else(|| missing(node, "enum constant"))?,
            source,
        ),
        "identifier" => node_text(node, source),
        "parenthesized_expression" => {
            let inner = children(node)
                .into_iter()
                .map(|(_, child)| child)
                .find(|child| child.is_named());
            return http_method(
                inner.ok_or_else(|| missing(node, "method expression"))?,
                source,
            );
        }
        other => return Err(format!("unsupported HTTP method expression ({other})")),
    };
    HttpMethod::from_enum_constant(name)
        .ok_or_else(|| format!("`{name}` is not a Spring RequestMethod constant"))
}

#[derive(Clone, Debug)]
enum Expr {
    Literal(String),
    Name(String),
    Qualified { owner: String, field: String },
    Concat(Box<Expr>, Box<Expr>),
    Invalid(String),
}

#[derive(Clone, Default)]
pub(crate) struct Scope {
    by_key: BTreeMap<(String, String), Vec<Constant>>,
    /// Per-file package and import tables. Index 0 is the primary file.
    files: Vec<FileContext>,
    /// Simple names of `@interface` declarations in the primary file.
    local_annotations: BTreeSet<String>,
    /// Fallback path constants from `.easy-api.yaml`.
    config_constants: BTreeMap<String, String>,
}

impl Scope {
    pub(crate) fn set_config_constants(&mut self, constants: &BTreeMap<String, String>) {
        self.config_constants = constants.clone();
    }

    pub(crate) fn has_local_annotation(&self, name: &str) -> bool {
        self.local_annotations.contains(name)
    }
}

#[derive(Clone, Default)]
struct FileContext {
    package: String,
    imports: Imports,
}

#[derive(Clone, Default)]
struct Imports {
    /// Simple class name -> fully qualified class name(s) from `import pkg.Class;`.
    single_types: BTreeMap<String, Vec<String>>,
    /// Package prefixes from `import pkg.*;`.
    wildcard_packages: Vec<String>,
    /// Member name -> fully qualified owner class name(s) from `import static pkg.Class.FIELD;`.
    static_members: BTreeMap<String, Vec<String>>,
    /// Fully qualified owner class names from `import static pkg.Class.*;`.
    static_wildcards: Vec<String>,
}

#[derive(Clone)]
struct Constant {
    owner: String,
    field: String,
    expr: Expr,
    /// Enclosing type names, innermost first.
    enclosing: Vec<String>,
    /// Index into `Scope::files` for the file that declared this constant.
    file_id: usize,
}

pub(crate) fn merge_scope(into: &mut Scope, extra: Scope) {
    let offset = into.files.len();
    into.files.extend(extra.files);
    for (key, values) in extra.by_key {
        let entry = into.by_key.entry(key).or_default();
        for mut constant in values {
            constant.file_id += offset;
            entry.push(constant);
        }
    }
}

pub(crate) fn constants(root: Node, source: &str) -> Scope {
    let file_ctx = FileContext {
        package: collect_package(root, source),
        imports: collect_imports(root, source),
    };
    let mut scope = Scope {
        by_key: BTreeMap::new(),
        files: vec![file_ctx],
        local_annotations: BTreeSet::new(),
        config_constants: BTreeMap::new(),
    };
    collect_constants(root, source, &mut Vec::new(), &mut scope);
    scope
}

fn collect_package(root: Node, source: &str) -> String {
    for (_, child) in children(root) {
        if child.kind() == "package_declaration" {
            return children(child)
                .into_iter()
                .map(|(_, node)| node)
                .filter(|node| node.kind() == "identifier" || node.kind() == "scoped_identifier")
                .map(|node| dotted_scoped(node, source))
                .next_back()
                .unwrap_or_default();
        }
    }
    String::new()
}

fn collect_imports(root: Node, source: &str) -> Imports {
    let mut imports = Imports::default();
    for (_, child) in children(root) {
        if child.kind() != "import_declaration" {
            continue;
        }
        let mut is_static = false;
        let mut is_wildcard = false;
        let mut target = None;
        for (_, part) in children(child) {
            match part.kind() {
                "static" => is_static = true,
                "asterisk" => is_wildcard = true,
                "scoped_identifier" | "identifier" => {
                    target = Some(dotted_scoped(part, source));
                }
                _ => {}
            }
        }
        let Some(target) = target else {
            continue;
        };
        if target.is_empty() {
            continue;
        }
        match (is_static, is_wildcard) {
            (false, false) => {
                if let Some((_, simple)) = target.rsplit_once('.') {
                    push_unique(
                        imports.single_types.entry(simple.to_owned()).or_default(),
                        target,
                    );
                }
            }
            (false, true) => {
                push_unique(&mut imports.wildcard_packages, target);
            }
            (true, false) => {
                if let Some((owner, member)) = target.rsplit_once('.') {
                    push_unique(
                        imports.static_members.entry(member.to_owned()).or_default(),
                        owner.to_owned(),
                    );
                }
            }
            (true, true) => {
                push_unique(&mut imports.static_wildcards, target);
            }
        }
    }
    imports
}

fn dotted_scoped(node: Node, source: &str) -> String {
    match node.kind() {
        "identifier" => node_text(node, source).to_owned(),
        "scoped_identifier" => {
            let scope = node
                .child_by_field_name("scope")
                .map(|scope| dotted_scoped(scope, source))
                .unwrap_or_default();
            let name = node
                .child_by_field_name("name")
                .map(|name| node_text(name, source))
                .unwrap_or("");
            if scope.is_empty() {
                name.to_owned()
            } else {
                format!("{scope}.{name}")
            }
        }
        _ => node_text(node, source).to_owned(),
    }
}

fn collect_constants(node: Node, source: &str, stack: &mut Vec<String>, scope: &mut Scope) {
    if matches!(
        node.kind(),
        "block"
            | "constructor_body"
            | "static_initializer"
            | "method_declaration"
            | "constructor_declaration"
            | "compact_constructor_declaration"
            | "import_declaration"
            | "package_declaration"
    ) {
        return;
    }
    if TYPE_KINDS.contains(&node.kind()) {
        let Some(name) = node.child_by_field_name("name") else {
            return;
        };
        let type_name = node_text(name, source).to_owned();
        if node.kind() == "annotation_type_declaration" {
            scope.local_annotations.insert(type_name.clone());
        }
        stack.push(type_name);
        for (_, child) in children(node) {
            collect_constants(child, source, stack, scope);
        }
        stack.pop();
        return;
    }
    if let Some((field, expr)) = constant_declarator(node, source) {
        let Some(owner) = stack.last().cloned() else {
            return;
        };
        let enclosing = stack.iter().rev().cloned().collect();
        scope
            .by_key
            .entry((owner.clone(), field.clone()))
            .or_default()
            .push(Constant {
                owner,
                field,
                expr,
                enclosing,
                file_id: 0,
            });
        return;
    }
    for (_, child) in children(node) {
        collect_constants(child, source, stack, scope);
    }
}

pub(crate) fn is_path_constant_decl(declaration: Node, source: &str) -> bool {
    let is_constant = match declaration.kind() {
        "constant_declaration" => true,
        "field_declaration" => {
            has_keyword(declaration, "static") && has_keyword(declaration, "final")
        }
        _ => false,
    };
    is_constant && is_path_constant_type(declaration, source)
}

fn constant_declarator(node: Node, source: &str) -> Option<(String, Expr)> {
    let declaration = node.parent()?;
    if node.kind() != "variable_declarator" || !is_path_constant_decl(declaration, source) {
        return None;
    }
    let name = node.child_by_field_name("name")?;
    let value = node.child_by_field_name("value")?;
    Some((
        node_text(name, source).to_owned(),
        expression(visible(value), source),
    ))
}

fn is_path_constant_type(declaration: Node, source: &str) -> bool {
    let Some(ty) = declaration.child_by_field_name("type") else {
        return false;
    };
    if ty.kind() == "array_type"
        || ty.kind() == "generic_type"
        || ty.child_by_field_name("type_arguments").is_some()
    {
        return false;
    }
    matches!(
        last_identifier(ty, source).as_str(),
        "String" | "char" | "Character"
    )
}

pub(crate) fn eval_path_node(
    node: Node,
    source: &str,
    scope: &Scope,
    enclosing: &[String],
) -> Result<String, String> {
    eval_path(node, source, scope, enclosing, &mut Vec::new())
}

fn eval_path(
    node: Node,
    source: &str,
    scope: &Scope,
    enclosing: &[String],
    stack: &mut Vec<(String, String)>,
) -> Result<String, String> {
    let raw = eval(&expression(node, source), scope, enclosing, 0, stack)?;
    Ok(as_path(&raw))
}

enum Lookup<'a> {
    Found(&'a Constant),
    Missing,
    Ambiguous(String),
}

fn eval(
    expr: &Expr,
    scope: &Scope,
    enclosing: &[String],
    file_id: usize,
    stack: &mut Vec<(String, String)>,
) -> Result<String, String> {
    match expr {
        Expr::Literal(value) => Ok(value.clone()),
        Expr::Concat(left, right) => Ok(format!(
            "{}{}",
            eval(left, scope, enclosing, file_id, stack)?,
            eval(right, scope, enclosing, file_id, stack)?
        )),
        Expr::Invalid(message) => Err(message.clone()),
        Expr::Name(name) => match lookup_simple(scope, name, enclosing) {
            Lookup::Found(constant) => eval_constant(constant, scope, stack),
            Lookup::Ambiguous(error) => Err(error),
            Lookup::Missing => {
                if let Some(value) = lookup_imported_simple(scope, file_id, name) {
                    return Ok(value.to_owned());
                }
                if let Some(value) = lookup_config_simple(scope, file_id, name) {
                    return Ok(value.to_owned());
                }
                Err(format!("constant `{name}` is not defined in this file"))
            }
        },
        Expr::Qualified { owner, field } => match lookup_qualified(scope, owner, field) {
            Lookup::Found(constant) => eval_constant(constant, scope, stack),
            Lookup::Ambiguous(error) => Err(error),
            Lookup::Missing => {
                if let Some(value) = lookup_imported_qualified(scope, file_id, owner, field) {
                    return Ok(value.to_owned());
                }
                if let Some(value) = lookup_config_qualified(scope, file_id, owner, field) {
                    return Ok(value.to_owned());
                }
                Err(format!(
                    "constant `{}` is not defined in this file",
                    dotted(owner, field)
                ))
            }
        },
    }
}

fn eval_constant(
    constant: &Constant,
    scope: &Scope,
    stack: &mut Vec<(String, String)>,
) -> Result<String, String> {
    let key = (constant.owner.clone(), constant.field.clone());
    if stack.iter().any(|seen| seen == &key) {
        return Err(format!(
            "constant `{}` refers to itself",
            dotted(&key.0, &key.1)
        ));
    }
    stack.push(key);
    let value = eval(
        &constant.expr,
        scope,
        &constant.enclosing,
        constant.file_id,
        stack,
    );
    stack.pop();
    value
}

fn lookup_simple<'a>(scope: &'a Scope, name: &str, enclosing: &[String]) -> Lookup<'a> {
    for owner in enclosing {
        match unique(scope, owner, name) {
            Ok(Some(found)) => return Lookup::Found(found),
            Ok(None) => {}
            Err(error) => return Lookup::Ambiguous(error),
        }
    }
    let mut hits: Vec<&Constant> = scope
        .by_key
        .values()
        .flatten()
        .filter(|constant| constant.field == name)
        .collect();
    match hits.len() {
        1 => Lookup::Found(hits.remove(0)),
        0 => Lookup::Missing,
        _ => {
            hits.sort_by_key(|constant| constant.owner.as_str());
            let owners = hits
                .iter()
                .map(|constant| constant.owner.as_str())
                .collect::<Vec<_>>()
                .join(", ");
            Lookup::Ambiguous(format!(
                "constant `{name}` is ambiguous in this file ({owners})"
            ))
        }
    }
}

fn lookup_qualified<'a>(scope: &'a Scope, owner: &str, field: &str) -> Lookup<'a> {
    match unique(scope, owner, field) {
        Ok(Some(found)) => return Lookup::Found(found),
        Ok(None) => {}
        Err(error) => return Lookup::Ambiguous(error),
    }
    let simple = owner.rsplit('.').next().unwrap_or(owner);
    if simple != owner {
        match unique(scope, simple, field) {
            Ok(Some(found)) => return Lookup::Found(found),
            Ok(None) => {}
            Err(error) => return Lookup::Ambiguous(error),
        }
    }
    Lookup::Missing
}

fn lookup_imported_simple(scope: &Scope, file_id: usize, name: &str) -> Option<&'static str> {
    let ctx = scope.files.get(file_id)?;
    if let Some(owners) = ctx.imports.static_members.get(name) {
        for owner in owners {
            if let Some(value) = builtin_constant(owner, name) {
                return Some(value);
            }
        }
    }
    for owner in &ctx.imports.static_wildcards {
        if let Some(value) = builtin_constant(owner, name) {
            return Some(value);
        }
    }
    None
}

fn lookup_imported_qualified(
    scope: &Scope,
    file_id: usize,
    owner: &str,
    field: &str,
) -> Option<&'static str> {
    if owner.contains('.') {
        return builtin_constant(owner, field);
    }
    let ctx = scope.files.get(file_id)?;
    if let Some(fqns) = ctx.imports.single_types.get(owner) {
        for fqn in fqns {
            if let Some(value) = builtin_constant(fqn, field) {
                return Some(value);
            }
        }
    }
    for pkg in &ctx.imports.wildcard_packages {
        let fqn = format!("{pkg}.{owner}");
        if let Some(value) = builtin_constant(&fqn, field) {
            return Some(value);
        }
    }
    if !ctx.package.is_empty() {
        let fqn = format!("{}.{owner}", ctx.package);
        if let Some(value) = builtin_constant(&fqn, field) {
            return Some(value);
        }
    }
    None
}

fn lookup_config_simple<'a>(scope: &'a Scope, file_id: usize, name: &str) -> Option<&'a str> {
    if scope.config_constants.is_empty() {
        return None;
    }
    if let Some(ctx) = scope.files.get(file_id) {
        if let Some(owners) = ctx.imports.static_members.get(name) {
            for owner in owners {
                if let Some(value) = scope.config_constants.get(&dotted(owner, name)) {
                    return Some(value.as_str());
                }
                let simple = owner.rsplit('.').next().unwrap_or(owner);
                if let Some(value) = scope.config_constants.get(&dotted(simple, name)) {
                    return Some(value.as_str());
                }
            }
        }
        for owner in &ctx.imports.static_wildcards {
            if let Some(value) = scope.config_constants.get(&dotted(owner, name)) {
                return Some(value.as_str());
            }
            let simple = owner.rsplit('.').next().unwrap_or(owner);
            if let Some(value) = scope.config_constants.get(&dotted(simple, name)) {
                return Some(value.as_str());
            }
        }
    }
    scope.config_constants.get(name).map(String::as_str)
}

fn lookup_config_qualified<'a>(
    scope: &'a Scope,
    file_id: usize,
    owner: &str,
    field: &str,
) -> Option<&'a str> {
    if scope.config_constants.is_empty() {
        return None;
    }
    if let Some(value) = scope.config_constants.get(&dotted(owner, field)) {
        return Some(value.as_str());
    }
    if !owner.contains('.')
        && let Some(ctx) = scope.files.get(file_id)
    {
        if let Some(fqns) = ctx.imports.single_types.get(owner) {
            for fqn in fqns {
                if let Some(value) = scope.config_constants.get(&dotted(fqn, field)) {
                    return Some(value.as_str());
                }
            }
        }
        for pkg in &ctx.imports.wildcard_packages {
            let fqn = format!("{pkg}.{owner}.{field}");
            if let Some(value) = scope.config_constants.get(&fqn) {
                return Some(value.as_str());
            }
        }
        if !ctx.package.is_empty() {
            let fqn = format!("{}.{owner}.{field}", ctx.package);
            if let Some(value) = scope.config_constants.get(&fqn) {
                return Some(value.as_str());
            }
        }
    }
    let simple = owner.rsplit('.').next().unwrap_or(owner);
    if simple != owner
        && let Some(value) = scope.config_constants.get(&dotted(simple, field))
    {
        return Some(value.as_str());
    }
    None
}

/// Compile-time literal constants from well-known Java utility libraries.
/// Only consulted when the declaring file explicitly imports the owner or
/// spells its fully qualified name.
fn builtin_constant(fqn: &str, field: &str) -> Option<&'static str> {
    match fqn {
        "cn.hutool.core.text.CharPool" | "cn.hutool.core.util.CharUtil" => match field {
            "SPACE" => Some(" "),
            "TAB" => Some("\t"),
            "DOT" => Some("."),
            "SLASH" => Some("/"),
            "BACKSLASH" => Some("\\"),
            "CR" => Some("\r"),
            "LF" => Some("\n"),
            "DASHED" => Some("-"),
            "UNDERLINE" => Some("_"),
            "COMMA" => Some(","),
            "DELIM_START" => Some("{"),
            "DELIM_END" => Some("}"),
            "BRACKET_START" => Some("["),
            "BRACKET_END" => Some("]"),
            "DOUBLE_QUOTES" => Some("\""),
            "SINGLE_QUOTE" => Some("'"),
            "AMP" => Some("&"),
            "COLON" => Some(":"),
            "AT" => Some("@"),
            _ => None,
        },
        "cn.hutool.core.text.StrPool" | "cn.hutool.core.util.StrUtil" => match field {
            "C_SPACE" | "SPACE" => Some(" "),
            "C_TAB" | "TAB" => Some("\t"),
            "C_DOT" | "DOT" => Some("."),
            "DOUBLE_DOT" => Some(".."),
            "C_SLASH" | "SLASH" => Some("/"),
            "C_BACKSLASH" | "BACKSLASH" => Some("\\"),
            "C_CR" | "CR" => Some("\r"),
            "C_LF" | "LF" => Some("\n"),
            "CRLF" => Some("\r\n"),
            "DASHED" => Some("-"),
            "C_UNDERLINE" | "UNDERLINE" => Some("_"),
            "C_COMMA" | "COMMA" => Some(","),
            "C_DELIM_START" | "DELIM_START" => Some("{"),
            "C_DELIM_END" | "DELIM_END" => Some("}"),
            "C_BRACKET_START" | "BRACKET_START" => Some("["),
            "C_BRACKET_END" | "BRACKET_END" => Some("]"),
            "C_COLON" | "COLON" => Some(":"),
            "C_AT" | "AT" => Some("@"),
            "DOUBLE_QUOTES" => Some("\""),
            "SINGLE_QUOTE" => Some("'"),
            "AMP" => Some("&"),
            "EMPTY" => Some(""),
            "EMPTY_JSON" => Some("{}"),
            "HTML_NBSP" => Some("&nbsp;"),
            "HTML_AMP" => Some("&amp;"),
            "HTML_QUOTE" => Some("&quot;"),
            "HTML_APOS" => Some("&apos;"),
            "HTML_LT" => Some("&lt;"),
            "HTML_GT" => Some("&gt;"),
            _ => None,
        },
        "org.apache.commons.lang3.StringUtils" => match field {
            "EMPTY" => Some(""),
            "SPACE" => Some(" "),
            "LF" => Some("\n"),
            "CR" => Some("\r"),
            _ => None,
        },
        _ => None,
    }
}

fn unique<'a>(scope: &'a Scope, owner: &str, field: &str) -> Result<Option<&'a Constant>, String> {
    let Some(found) = scope.by_key.get(&(owner.to_owned(), field.to_owned())) else {
        return Ok(None);
    };
    if found.len() == 1 {
        return Ok(Some(&found[0]));
    }
    Err(format!(
        "constant `{}` is ambiguous in this file",
        dotted(owner, field)
    ))
}

fn expression(node: Node, source: &str) -> Expr {
    let node = visible(node);
    match node.kind() {
        "string_literal" => match java_string(node, source) {
            Ok(value) => Expr::Literal(value),
            Err(message) => Expr::Invalid(message),
        },
        "character_literal" => match java_char(node, source) {
            Ok(value) => Expr::Literal(value),
            Err(message) => Expr::Invalid(message),
        },
        "parenthesized_expression" => children(node)
            .into_iter()
            .map(|(_, child)| child)
            .find(|child| child.is_named())
            .map(|child| expression(child, source))
            .unwrap_or_else(|| Expr::Invalid("empty parenthesized path".to_owned())),
        "binary_expression" => {
            let operator = node
                .child_by_field_name("operator")
                .map(|op| node_text(op, source))
                .unwrap_or("");
            if operator != "+" {
                return Expr::Invalid(format!("`{operator}` cannot build a path"));
            }
            let left = node.child_by_field_name("left");
            let right = node.child_by_field_name("right");
            match (left, right) {
                (Some(left), Some(right)) => Expr::Concat(
                    Box::new(expression(left, source)),
                    Box::new(expression(right, source)),
                ),
                _ => Expr::Invalid(missing(node, "string concatenation")),
            }
        }
        "identifier" => Expr::Name(node_text(node, source).to_owned()),
        "field_access" => {
            let Some(object) = node.child_by_field_name("object") else {
                return Expr::Invalid(missing(node, "constant owner"));
            };
            let Some(field) = node.child_by_field_name("field") else {
                return Expr::Invalid(missing(node, "constant field"));
            };
            Expr::Qualified {
                owner: dotted_name(object, source),
                field: node_text(field, source).to_owned(),
            }
        }
        other => Expr::Invalid(format!(
            "cannot use this path expression ({other}); phase 1 supports string literals, concatenation, and constants in this file"
        )),
    }
}

fn java_string(node: Node, source: &str) -> Result<String, String> {
    let mut parts = String::new();
    let mut text_block = false;
    for (_, child) in children(node) {
        match child.kind() {
            "string_fragment" | "multiline_string_fragment" => {
                parts.push_str(node_text(child, source))
            }
            "escape_sequence" => parts.push_str(&decode_escape(node_text(child, source))?),
            "string_interpolation" => {
                return Err("string interpolation cannot be a path constant".into());
            }
            _ => {}
        }
        if child.kind() == "multiline_string_fragment" {
            text_block = true;
        }
    }
    if text_block || node_text(node, source).starts_with("\"\"\"") {
        strip_text_block(&parts)
    } else {
        Ok(parts)
    }
}

fn java_char(node: Node, source: &str) -> Result<String, String> {
    let raw = node_text(node, source);
    let inner = raw
        .strip_prefix('\'')
        .and_then(|rest| rest.strip_suffix('\''))
        .ok_or_else(|| format!("invalid character literal `{raw}`"))?;
    if inner.starts_with('\\') {
        return decode_escape(inner);
    }
    let mut chars = inner.chars();
    match (chars.next(), chars.next()) {
        (Some(ch), None) => Ok(ch.to_string()),
        _ => Err(format!("invalid character literal `{raw}`")),
    }
}

fn decode_escape(raw: &str) -> Result<String, String> {
    let body = raw
        .strip_prefix('\\')
        .ok_or_else(|| format!("invalid escape `{raw}`"))?;
    let ch = match body {
        "n" => '\n',
        "r" => '\r',
        "t" => '\t',
        "b" => '\u{0008}',
        "f" => '\u{000c}',
        "s" => ' ',
        "'" | "\"" | "\\" => return Ok(body.to_owned()),
        other if other.starts_with('\n') || other.starts_with('\r') => return Ok(String::new()),
        other if other.starts_with("u{") && other.ends_with('}') => {
            return code_point(&other[2..other.len() - 1]);
        }
        other if other.starts_with('u') => return code_point(other.trim_start_matches('u')),
        other if !other.is_empty() && other.chars().all(|ch| ('0'..='7').contains(&ch)) => {
            return octal(other);
        }
        _ => return Err(format!("unsupported escape `{raw}` in a path constant")),
    };
    Ok(ch.to_string())
}

fn code_point(hex: &str) -> Result<String, String> {
    let value =
        u32::from_str_radix(hex, 16).map_err(|_| format!("invalid unicode escape `\\u{hex}`"))?;
    char::from_u32(value)
        .map(|ch| ch.to_string())
        .ok_or_else(|| format!("invalid unicode escape `\\u{hex}`"))
}

fn octal(digits: &str) -> Result<String, String> {
    let value =
        u32::from_str_radix(digits, 8).map_err(|_| format!("invalid octal escape `\\{digits}`"))?;
    char::from_u32(value)
        .map(|ch| ch.to_string())
        .ok_or_else(|| format!("invalid octal escape `\\{digits}`"))
}

/// Java text-block incidental-whitespace removal for a path.
fn strip_text_block(content: &str) -> Result<String, String> {
    let mut normalized = content.replace("\r\n", "\n").replace('\r', "\n");
    if !normalized.starts_with('\n') {
        return Err("a text block path must start on the line after \"\"\"".into());
    }
    normalized.remove(0);
    let lines: Vec<&str> = normalized.split('\n').collect();
    let last = lines.len() - 1;
    let mut indent = usize::MAX;
    for (index, line) in lines.iter().enumerate() {
        if index != last && line.trim().is_empty() {
            continue;
        }
        let width = line
            .chars()
            .take_while(|ch| *ch == ' ' || *ch == '\t')
            .count();
        indent = indent.min(width);
    }
    let indent = if indent == usize::MAX { 0 } else { indent };
    let mut out = String::new();
    for (index, line) in lines.iter().take(last).enumerate() {
        if index > 0 {
            out.push('\n');
        }
        if line.trim().is_empty() {
            continue;
        }
        out.push_str(&line.chars().skip(indent).collect::<String>());
    }
    if lines.len() > 1 {
        out.push('\n');
    }
    Ok(out)
}

fn as_path(value: &str) -> String {
    value
        .trim_matches(|ch: char| ch == '\n' || ch == '\r' || ch == ' ' || ch == '\t')
        .to_owned()
}

pub(crate) fn method_at<'a>(root: Node<'a>, byte: usize, source: &str) -> Option<Node<'a>> {
    if let Some(method) = innermost(root, byte, "method_declaration") {
        return Some(method);
    }
    if let Some(comment) = innermost_kind(root, byte, &["block_comment", "line_comment"])
        && let Some(method) = next_method(root, comment.end_byte())
        && trivia(&source[comment.end_byte()..method.start_byte()])
    {
        return Some(method);
    }
    if byte > 0
        && let Some(method) = innermost(root, byte - 1, "method_declaration")
        && byte == method.end_byte()
    {
        return Some(method);
    }
    None
}

fn next_method(root: Node, after: usize) -> Option<Node> {
    fn search<'a>(node: Node<'a>, after: usize, best: &mut Option<Node<'a>>) {
        if node.kind() == "method_declaration" && node.start_byte() >= after {
            let closer = best.is_none_or(|current| node.start_byte() < current.start_byte());
            if closer {
                *best = Some(node);
            }
        }
        for (_, child) in children(node) {
            search(child, after, best);
        }
    }
    let mut best = None;
    search(root, after, &mut best);
    best
}

fn innermost<'a>(node: Node<'a>, byte: usize, kind: &str) -> Option<Node<'a>> {
    for (_, child) in children(node) {
        if byte >= child.start_byte()
            && byte < child.end_byte()
            && let Some(found) = innermost(child, byte, kind)
        {
            return Some(found);
        }
    }
    (node.kind() == kind && byte >= node.start_byte() && byte < node.end_byte()).then_some(node)
}

fn innermost_kind<'a>(node: Node<'a>, byte: usize, kinds: &[&str]) -> Option<Node<'a>> {
    for (_, child) in children(node) {
        if byte >= child.start_byte()
            && byte < child.end_byte()
            && let Some(found) = innermost_kind(child, byte, kinds)
        {
            return Some(found);
        }
    }
    (kinds.contains(&node.kind()) && byte >= node.start_byte() && byte < node.end_byte())
        .then_some(node)
}

fn trivia(gap: &str) -> bool {
    let mut rest = gap;
    while !rest.is_empty() {
        if let Some(stripped) = rest.strip_prefix("/*") {
            let Some(end) = stripped.find("*/") else {
                return false;
            };
            rest = &stripped[end + 2..];
        } else if let Some(stripped) = rest.strip_prefix("//") {
            rest = stripped
                .find('\n')
                .map_or("", |index| &stripped[index + 1..]);
        } else if rest.starts_with(char::is_whitespace) {
            rest = &rest[rest.chars().next().map_or(0, char::len_utf8)..];
        } else {
            return false;
        }
    }
    true
}

pub(crate) fn annotations(node: Node) -> Vec<Node> {
    let Some(modifiers) = modifiers_of(node) else {
        return Vec::new();
    };
    children(modifiers)
        .into_iter()
        .map(|(_, child)| child)
        .filter(|child| child.kind() == "annotation" || child.kind() == "marker_annotation")
        .collect()
}

pub(crate) fn annotation_name(annotation: Node, source: &str) -> String {
    match annotation.child_by_field_name("name") {
        Some(name) => last_identifier(name, source),
        None => last_identifier(annotation, source),
    }
}

pub(crate) fn enclosing_type(node: Node) -> Option<Node> {
    let mut current = node.parent();
    while let Some(candidate) = current {
        if TYPE_KINDS.contains(&candidate.kind()) {
            return Some(candidate);
        }
        current = candidate.parent();
    }
    None
}

fn enclosing_names(node: Node, source: &str) -> Vec<String> {
    let mut names = Vec::new();
    let mut current = Some(node);
    while let Some(candidate) = current {
        if TYPE_KINDS.contains(&candidate.kind())
            && let Some(name) = candidate.child_by_field_name("name")
        {
            names.push(node_text(name, source).to_owned());
        }
        current = candidate.parent();
    }
    names
}

fn modifiers_of(node: Node) -> Option<Node> {
    children(node)
        .into_iter()
        .map(|(_, child)| child)
        .find(|child| child.kind() == "modifiers")
}

fn has_keyword(node: Node, keyword: &str) -> bool {
    let Some(modifiers) = modifiers_of(node) else {
        return false;
    };
    children(modifiers)
        .into_iter()
        .any(|(_, child)| child.kind() == keyword)
}

pub(crate) fn last_identifier(node: Node, source: &str) -> String {
    if node.kind() == "identifier" || node.kind() == "type_identifier" {
        return node_text(node, source).to_owned();
    }
    if let Some(name) = node.child_by_field_name("name") {
        return last_identifier(name, source);
    }
    children(node)
        .into_iter()
        .map(|(_, child)| child)
        .rfind(|child| child.kind() == "identifier" || child.kind() == "type_identifier")
        .map(|child| node_text(child, source).to_owned())
        .unwrap_or_else(|| node_text(node, source).to_owned())
}

fn dotted_name(node: Node, source: &str) -> String {
    match node.kind() {
        "identifier" | "type_identifier" => node_text(node, source).to_owned(),
        "field_access" => {
            let object = node
                .child_by_field_name("object")
                .map(|object| dotted_name(object, source))
                .unwrap_or_default();
            let field = node
                .child_by_field_name("field")
                .map(|field| node_text(field, source))
                .unwrap_or("");
            dotted(&object, field)
        }
        _ => last_identifier(node, source),
    }
}

/// Tree-sitter supertype rules can wrap the concrete node. Step through a
/// single-child wrapper so callers see `string_literal`, not `expression`.
pub(crate) fn visible(node: Node) -> Node {
    let mut current = node;
    while matches!(
        current.kind(),
        "expression" | "primary_expression" | "declaration" | "statement"
    ) {
        let mut named = children(current)
            .into_iter()
            .map(|(_, child)| child)
            .filter(|child| child.is_named());
        let Some(only) = named.next() else { break };
        if named.next().is_some() {
            break;
        }
        current = only;
    }
    current
}

pub(crate) fn children(node: Node) -> Vec<(Option<&'static str>, Node)> {
    let mut cursor = node.walk();
    let mut out = Vec::new();
    if cursor.goto_first_child() {
        loop {
            out.push((cursor.field_name(), cursor.node()));
            if !cursor.goto_next_sibling() {
                break;
            }
        }
    }
    out
}

pub(crate) fn node_text<'a>(node: Node, source: &'a str) -> &'a str {
    node.utf8_text(source.as_bytes()).unwrap_or("")
}

fn dotted(owner: &str, field: &str) -> String {
    format!("{owner}.{field}")
}

#[cfg(test)]
fn dump_tree(source: &str) -> String {
    let mut parser = Parser::new();
    let language: tree_sitter::Language = tree_sitter_java::LANGUAGE.into();
    parser.set_language(&language).unwrap();
    parser.parse(source, None).unwrap().root_node().to_sexp()
}

#[test]
fn empty_mapping_parentheses_still_parse_as_a_mapping() {
    let sexp = dump_tree("@GetMapping()\nvoid health() {}\n");
    assert!(sexp.contains("(annotation "), "{sexp}");
    assert!(!sexp.contains("ERROR"), "{sexp}");
    assert!(!sexp.contains("MISSING"), "{sexp}");
}

fn missing(node: Node, what: &str) -> String {
    let sexp = node.to_sexp();
    let sexp = sexp.chars().take(240).collect::<String>();
    format!(
        "internal parse error: missing {what} in `{}` ({sexp})",
        node.kind()
    )
}

//! One Spring MVC parse shared by every export channel.
//!
//! Paths and constants go through [`super::parse`], which is the same code Copy
//! API URL already tests. Types, generics, Jackson, and validation are read
//! from the same tree and from files the caller loads by simple name.

use std::collections::{BTreeMap, BTreeSet};

use tree_sitter::Node;

use super::parse::{
    Mapping, Scope, alias_for_map, annotation_arguments, annotation_declaration, annotation_name,
    annotations, children, constants, eval_path_node, is_path_constant_decl, merge_scope,
    new_parser, node_text, parse_tree, parse_with, read_mapping, visible,
};
use super::{offset, position};
use crate::config::Config;
use crate::model::{
    ApiFile, Constraints, Field, HttpMethod, Operation, ParamIn, Parameter, Schema, SchemaBody,
};
use crate::spring::{self, effective_methods, format_url_lines, split_template};

/// `load` returns every file whose public type has this simple name.
/// An empty list means the type is not in the project.
pub fn analyze(
    path: &str,
    source: &str,
    caret: Option<(u32, u32)>,
    config: &Config,
    load: &mut dyn FnMut(&str) -> Vec<(String, String)>,
) -> Result<ApiFile, String> {
    let mut world = World {
        config,
        types: Vec::new(),
        files: BTreeMap::new(),
        seen: BTreeSet::new(),
        loaded_names: BTreeSet::new(),
        diagnostics: Vec::new(),
        load,
    };
    ingest(&mut world, path, source)?;
    apply_external(&mut world)?;
    load_parents(&mut world);
    inherit_members(&mut world);
    let tree = parse_tree(source)?;
    let root = tree.root_node();
    let selection = select(root, source, caret)?;
    let mut built = Built::default();
    let mut operations = Vec::new();
    let focus_names: Vec<String> = selection.types.clone();
    let mut selected_errors = Vec::new();
    let mut jobs = Vec::new();
    for (type_index, ty) in world.types.iter().enumerate() {
        if ty.path != path || !selection.types.iter().any(|name| name == &ty.name) {
            continue;
        }
        for (method_index, method) in ty.methods.iter().enumerate() {
            if selection.methods.contains(&method.start)
                || (method.inherited && !selection.single_method)
            {
                jobs.push((type_index, method_index));
            }
        }
    }
    for (type_index, method_index) in jobs {
        let ty = world.types[type_index].clone();
        let method = ty.methods[method_index].clone();
        if let Some(error) = &method.error {
            selected_errors.push(error.clone());
            continue;
        }
        if let Some(error) = &ty.class_error {
            selected_errors.push(error.clone());
            continue;
        }
        if !method.mapping.present {
            if selection.single_method {
                return Err(not_endpoint(&method.name));
            }
            continue;
        }
        if config.ignores_operation(&ty.name, &method.name) || method.docs.api_ignore {
            built.warnings.push(format!(
                "ignored `{}.{}` because a project rule or @api.ignore says so",
                ty.name, method.name
            ));
            continue;
        }
        match operation_of(&mut world, &mut built, &ty, &method) {
            Ok(operation) => {
                if operation.paths.iter().any(|path| config.ignores_path(path)) {
                    built.warnings.push(format!(
                        "ignored `{}` because rules.ignore.endpoints matches it",
                        operation.urls.join(", ")
                    ));
                } else {
                    operations.push(operation);
                }
            }
            Err(error) if selection.single_method => return Err(error),
            Err(error) => built
                .warnings
                .push(format!("skipped `{}.{}`: {error}", ty.name, method.name)),
        }
    }
    if selection.single_method
        && let Some(error) = selected_errors.first()
    {
        return Err(error.clone());
    }
    let focus_schema = focus_schema(&mut world, &mut built, &selection, &operations);
    if operations.is_empty() && focus_schema.is_none() {
        if let Some(error) = selected_errors.into_iter().next() {
            return Err(error);
        }
        return Err(empty_selection(&selection, &focus_names));
    }
    let focused = if selection.single_method {
        operations.first()
    } else {
        None
    };
    let focus_request = focused
        .and_then(|operation| operation.body.clone())
        .or_else(|| focused.and_then(|operation| query_object(&operation.parameters)));
    let focus_response = focused.and_then(|operation| operation.response.clone());
    for warning in stereotype_warnings(&world, path, &operations) {
        if !built.warnings.contains(&warning) {
            built.warnings.push(warning);
        }
    }
    for warning in world.diagnostics {
        if !built.warnings.contains(&warning) {
            built.warnings.push(warning);
        }
    }
    Ok(ApiFile {
        title: config.title.clone(),
        version: config.version.clone(),
        server: join_context(&config.server, &config.context_path),
        operations,
        schemas: built.schemas,
        warnings: built.warnings,
        focus_schema,
        focus_request,
        focus_response,
        type_params: built.type_params,
        sample_mode: config.example_mode.clone(),
        sample_seed: config.example_seed,
        sample_size: config.example_collection,
        sample_minimal: config.example_minimal,
        sample_depth: config.example_depth,
        sample_names: config.example_fields.clone(),
    })
}

fn join_context(server: &str, context: &str) -> String {
    let context = context.trim().trim_matches('/');
    if context.is_empty() {
        return server.to_owned();
    }
    let server = server.trim_end_matches('/');
    if server.ends_with(&format!("/{context}")) {
        server.to_owned()
    } else {
        format!("{server}/{context}")
    }
}

fn not_endpoint(method: &str) -> String {
    format!(
        "`{method}` is not a Spring MVC endpoint. Recognized mappings are @RequestMapping, @GetMapping, @PostMapping, @PutMapping, @DeleteMapping, @PatchMapping, JAX-RS @Path with @GET/@POST/@PUT/@DELETE/@PATCH, and annotations that are themselves annotated with one of those."
    )
}

fn empty_selection(selection: &Selection, types: &[String]) -> String {
    if selection.single_method {
        return "the caret is not inside a method".into();
    }
    match types {
        [name] => format!("`{name}` has no Spring MVC endpoint"),
        [] => "the caret is not inside a method".into(),
        [first, ..] => format!("`{first}` has no Spring MVC endpoint"),
    }
}

fn stereotype_warnings(world: &World, path: &str, operations: &[Operation]) -> Vec<String> {
    let mut warnings = Vec::new();
    for ty in world
        .types
        .iter()
        .filter(|ty| ty.path == path && !ty.controller)
    {
        if operations
            .iter()
            .any(|operation| operation.class_name == ty.name)
        {
            warnings.push(format!(
                "`{}` is not annotated with @Controller or @RestController",
                ty.name
            ));
        }
    }
    warnings
}

fn query_object(parameters: &[Parameter]) -> Option<Schema> {
    let fields: Vec<Field> = parameters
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

fn focus_schema(
    world: &mut World,
    built: &mut Built,
    selection: &Selection,
    operations: &[Operation],
) -> Option<Schema> {
    let name = selection.focus_type.as_deref()?;
    let index = world.types.iter().position(|ty| ty.name == name)?;
    let has_shape = world.types[index].fields.iter().any(|field| !field.skip)
        || !world.types[index].enum_constants.is_empty()
        || world.types[index].kind == Kind::Record;
    if has_shape {
        let ty = Ty::named(name);
        return Some(schema_for(
            world,
            built,
            &ty,
            &BTreeMap::new(),
            Side::Both,
            &mut Vec::new(),
        ));
    }
    operations
        .first()
        .and_then(|operation| operation.response.clone())
}

struct Selection {
    /// Type simple names in scope.
    types: Vec<String>,
    /// Method start bytes in scope.
    methods: Vec<usize>,
    single_method: bool,
    focus_type: Option<String>,
}

fn select(root: Node, source: &str, caret: Option<(u32, u32)>) -> Result<Selection, String> {
    let Some((line, column)) = caret else {
        return Ok(whole_file(root, source));
    };
    let byte = offset(source, line, column)
        .ok_or_else(|| "the caret is past the end of the file".to_owned())?;
    if let Some(method) = super::parse::method_at(root, byte, source) {
        let ty = super::parse::enclosing_type(method);
        let name = ty
            .and_then(|ty| ty.child_by_field_name("name"))
            .map(|name| node_text(name, source).to_owned());
        return Ok(Selection {
            types: name.clone().into_iter().collect(),
            methods: vec![method.start_byte()],
            single_method: true,
            focus_type: name,
        });
    }
    if let Some(ty) = innermost_type(root, byte) {
        let name = ty
            .child_by_field_name("name")
            .map(|name| node_text(name, source).to_owned());
        let mut methods = Vec::new();
        collect_method_starts(ty, &mut methods);
        return Ok(Selection {
            types: name.clone().into_iter().collect(),
            methods,
            single_method: false,
            focus_type: name,
        });
    }
    Ok(whole_file(root, source))
}

fn whole_file(root: Node, source: &str) -> Selection {
    let mut types = Vec::new();
    let mut methods = Vec::new();
    fn walk(node: Node, source: &str, types: &mut Vec<String>, methods: &mut Vec<usize>) {
        if super::parse::TYPE_KINDS.contains(&node.kind())
            && let Some(name) = node.child_by_field_name("name")
        {
            types.push(node_text(name, source).to_owned());
        }
        if node.kind() == "method_declaration" {
            methods.push(node.start_byte());
        }
        for (_, child) in children(node) {
            walk(child, source, types, methods);
        }
    }
    walk(root, source, &mut types, &mut methods);
    let focus_type = types.first().cloned();
    Selection {
        types,
        methods,
        single_method: false,
        focus_type,
    }
}

fn innermost_type(node: Node, byte: usize) -> Option<Node> {
    for (_, child) in children(node) {
        if byte >= child.start_byte()
            && byte < child.end_byte()
            && let Some(found) = innermost_type(child, byte)
        {
            return Some(found);
        }
    }
    (super::parse::TYPE_KINDS.contains(&node.kind())
        && byte >= node.start_byte()
        && byte < node.end_byte())
    .then_some(node)
}

fn collect_method_starts(node: Node, into: &mut Vec<usize>) {
    if node.kind() == "method_declaration" {
        into.push(node.start_byte());
    }
    for (_, child) in children(node) {
        if !super::parse::TYPE_KINDS.contains(&child.kind()) {
            collect_method_starts(child, into);
        }
    }
}

struct World<'a> {
    config: &'a Config,
    types: Vec<JType>,
    files: BTreeMap<String, String>,
    seen: BTreeSet<String>,
    /// Simple type names already passed to `load` (positive and negative cache).
    loaded_names: BTreeSet<String>,
    diagnostics: Vec<String>,
    load: &'a mut dyn FnMut(&str) -> Vec<(String, String)>,
}

#[derive(Clone)]
struct JType {
    path: String,
    package: String,
    name: String,
    kind: Kind,
    params: Vec<String>,
    superclass: Option<Ty>,
    fields: Vec<JField>,
    enum_constants: Vec<String>,
    methods: Vec<JMethod>,
    controller: bool,
    class_paths: Vec<String>,
    class_methods: Vec<HttpMethod>,
    class_produces: Vec<String>,
    class_consumes: Vec<String>,
    class_params: Vec<String>,
    class_headers: Vec<String>,
    class_versions: Vec<String>,
    class_ignored: Vec<String>,
    cors: Option<Cors>,
    class_error: Option<String>,
    meta_present: bool,
    meta_paths: Vec<String>,
    meta_methods: Vec<HttpMethod>,
    meta_aliases: BTreeMap<String, String>,
    /// `@RestController` (or `@ResponseBody` on the type) means JSON/body responses.
    rest: bool,
    class_summary: String,
    description: String,
    ignored_properties: Vec<String>,
    tag: String,
    interfaces: Vec<Ty>,
    class_mapping: bool,
    /// Set when the file named this type but the tree could not be read.
    unresolved: Option<String>,
    outbound: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum FieldAccess {
    Both,
    Read,
    Write,
}

/// Read is the response shape, write is the request shape.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Side {
    Both,
    Read,
    Write,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Class,
    Interface,
    Enum,
    Record,
    Annotation,
}

#[derive(Clone)]
struct JMethod {
    name: String,
    start: usize,
    mapping: Mapping,
    error: Option<String>,
    unhandled: Vec<String>,
    params: Vec<JParam>,
    ret: Ty,
    summary: String,
    description: String,
    deprecated: bool,
    authenticated: bool,
    syntax_error: bool,
    owner_path: String,
    produces: Vec<String>,
    consumes: Vec<String>,
    inherited: bool,
    docs: JavaDoc,
    /// From `@ResponseStatus` / `@ResponseStatus(code=…)`.
    response_status: Option<u16>,
    /// Method-level `@ResponseBody` (also implied by `@RestController`).
    response_body: bool,
    cors: Option<Cors>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Cors {
    origins: Vec<String>,
    methods: Vec<String>,
    headers: Vec<String>,
    credentials: Option<bool>,
}

#[derive(Clone)]
struct JParam {
    name: String,
    ty: Ty,
    annotations: Vec<String>,
    attr: BTreeMap<String, String>,
    description: String,
    required_attr: Option<bool>,
}

#[derive(Clone)]
struct JField {
    name: String,
    ty: Ty,
    required: bool,
    description: Option<String>,
    constraints: Constraints,
    skip: bool,
    access: FieldAccess,
    example: Option<String>,
    required_conflict: bool,
}

#[derive(Clone, Debug)]
enum Ty {
    Void,
    Named {
        name: String,
        args: Vec<Ty>,
        array: bool,
    },
}

impl Ty {
    fn named(name: &str) -> Self {
        Self::Named {
            name: name.to_owned(),
            args: Vec::new(),
            array: false,
        }
    }

    fn simple(&self) -> &str {
        match self {
            Self::Void => "void",
            Self::Named { name, .. } => name,
        }
    }
}

#[derive(Default)]
struct Built {
    schemas: BTreeMap<String, Schema>,
    warnings: Vec<String>,
    type_params: BTreeMap<String, Vec<String>>,
}

fn ingest(world: &mut World, path: &str, source: &str) -> Result<(), String> {
    if !world.seen.insert(path.to_owned()) {
        return Ok(());
    }
    world.files.insert(path.to_owned(), source.to_owned());
    let tree = parse_tree(source)?;
    let root = tree.root_node();
    let mut scope = constants(root, source);
    scope.set_config_constants(&world.config.constants);
    let mut seen_files = BTreeSet::new();
    seen_files.insert(path.to_owned());
    preload(
        root,
        source,
        &mut scope,
        world.load,
        &mut BTreeSet::new(),
        &mut seen_files,
    )?;
    let package = package_of(root, source);
    let mut stack = Vec::new();
    collect_types(
        world, root, root, source, &scope, path, &package, &mut stack,
    );
    Ok(())
}

fn preload(
    root: Node,
    source: &str,
    scope: &mut Scope,
    load: &mut dyn FnMut(&str) -> Vec<(String, String)>,
    seen_owners: &mut BTreeSet<String>,
    seen_files: &mut BTreeSet<String>,
) -> Result<(), String> {
    let mut owners = Vec::new();
    owners_in(root, source, &mut owners);
    owners.sort();
    owners.dedup();
    for owner in owners {
        if is_ignored_preload_owner(&owner) || !seen_owners.insert(owner.clone()) {
            continue;
        }
        for (loaded_path, text) in load(&owner) {
            if !seen_files.insert(loaded_path) {
                continue;
            }
            let tree = parse_tree(&text)?;
            merge_scope(scope, constants(tree.root_node(), &text));
            preload(
                tree.root_node(),
                &text,
                scope,
                load,
                seen_owners,
                seen_files,
            )?;
        }
    }
    Ok(())
}

fn is_ignored_preload_owner(name: &str) -> bool {
    matches!(name, "RequestMethod" | "MediaType")
}

fn owners_in(node: Node, source: &str, into: &mut Vec<String>) {
    if matches!(
        node.kind(),
        "block" | "constructor_body" | "static_initializer"
    ) {
        return;
    }
    if node.kind() == "annotation" || node.kind() == "marker_annotation" {
        owner_names(node, source, into);
        return;
    }
    if node.kind() == "import_declaration" {
        collect_static_import_owner(node, source, into);
        return;
    }
    if is_path_constant_decl(node, source) {
        for (_, child) in children(node) {
            if child.kind() == "variable_declarator"
                && let Some(value) = child.child_by_field_name("value")
            {
                owner_names(value, source, into);
            }
        }
        return;
    }
    for (_, child) in children(node) {
        owners_in(child, source, into);
    }
}

fn collect_static_import_owner(node: Node, source: &str, into: &mut Vec<String>) {
    let mut is_static = false;
    let mut is_wildcard = false;
    let mut target = None;
    for (_, part) in children(node) {
        match part.kind() {
            "static" => is_static = true,
            "asterisk" => is_wildcard = true,
            "scoped_identifier" | "identifier" => {
                target = Some(dotted(part, source));
            }
            _ => {}
        }
    }
    if !is_static {
        return;
    }
    let Some(target) = target else {
        return;
    };
    let owner_fqn = if is_wildcard {
        target.as_str()
    } else if let Some((owner, _)) = target.rsplit_once('.') {
        owner
    } else {
        return;
    };
    if is_standard_library_prefix(owner_fqn) {
        return;
    }
    if let Some(simple) = owner_fqn
        .split('.')
        .find(|part| part.chars().next().is_some_and(char::is_uppercase))
    {
        into.push(simple.to_owned());
    }
}

fn is_standard_library_prefix(fqn: &str) -> bool {
    [
        "java.",
        "javax.",
        "jakarta.",
        "org.springframework.",
        "cn.hutool.",
        "org.apache.commons.",
        "org.junit.",
        "org.mockito.",
        "org.assertj.",
    ]
    .iter()
    .any(|prefix| fqn.starts_with(prefix))
}

fn owner_names(node: Node, source: &str, into: &mut Vec<String>) {
    if node.kind() == "field_access" {
        if let Some(object) = node.child_by_field_name("object") {
            let object = visible(object);
            match object.kind() {
                "identifier" => {
                    into.push(node_text(object, source).to_owned());
                }
                "field_access" => {
                    if let Some(owner) = owner_from_qualified(object, source) {
                        into.push(owner);
                    }
                }
                _ => owner_names(object, source, into),
            }
        }
        return;
    }
    for (_, child) in children(node) {
        owner_names(child, source, into);
    }
}

fn owner_from_qualified(node: Node, source: &str) -> Option<String> {
    let mut parts = Vec::new();
    fn collect(node: Node, source: &str, parts: &mut Vec<String>) {
        let node = visible(node);
        match node.kind() {
            "identifier" => parts.push(node_text(node, source).to_owned()),
            "field_access" => {
                if let Some(object) = node.child_by_field_name("object") {
                    collect(object, source, parts);
                }
                if let Some(field) = node.child_by_field_name("field") {
                    parts.push(node_text(field, source).to_owned());
                }
            }
            _ => {}
        }
    }
    collect(node, source, &mut parts);
    // For `com.example.ApiPaths` pick `ApiPaths`; for `Outer.Inner` pick `Outer`.
    parts
        .iter()
        .find(|part| part.chars().next().is_some_and(char::is_uppercase))
        .cloned()
}

#[allow(clippy::too_many_arguments)]
fn collect_types<'a>(
    world: &mut World,
    file_root: Node<'a>,
    node: Node<'a>,
    source: &str,
    scope: &super::parse::Scope,
    path: &str,
    package: &str,
    stack: &mut Vec<String>,
) {
    if super::parse::TYPE_KINDS.contains(&node.kind()) {
        if let Some(ty) = extract_type(node, file_root, source, scope, path, package, stack) {
            let name = ty.name.clone();
            world.types.push(ty);
            stack.push(name);
            if let Some(body) = body_of(node) {
                for (_, child) in children(body) {
                    if super::parse::TYPE_KINDS.contains(&child.kind())
                        || child.kind() == "enum_body_declarations"
                    {
                        collect_types(world, file_root, child, source, scope, path, package, stack);
                    }
                }
            }
            stack.pop();
        }
        return;
    }
    for (_, child) in children(node) {
        if super::parse::TYPE_KINDS.contains(&child.kind())
            || child.kind() == "enum_body_declarations"
        {
            collect_types(world, file_root, child, source, scope, path, package, stack);
        }
    }
}

fn body_of(node: Node) -> Option<Node> {
    node.child_by_field_name("body").or_else(|| {
        children(node)
            .into_iter()
            .map(|(_, child)| child)
            .find(|child| {
                matches!(
                    child.kind(),
                    "class_body" | "interface_body" | "enum_body" | "annotation_type_body"
                )
            })
    })
}

fn extract_type<'a>(
    node: Node<'a>,
    file_root: Node<'a>,
    source: &str,
    scope: &super::parse::Scope,
    path: &str,
    package: &str,
    stack: &[String],
) -> Option<JType> {
    let name = node.child_by_field_name("name")?;
    let name = node_text(name, source).to_owned();
    let kind = match node.kind() {
        "interface_declaration" => Kind::Interface,
        "enum_declaration" => Kind::Enum,
        "record_declaration" => Kind::Record,
        "annotation_type_declaration" => Kind::Annotation,
        _ => Kind::Class,
    };
    let mut enclosing: Vec<String> = stack.iter().rev().cloned().collect();
    enclosing.insert(0, name.clone());
    let mapping = match read_mapping(node, source, scope, &enclosing, file_root, &mut Vec::new()) {
        Ok(mapping) => (mapping, None),
        Err(error) => (
            Mapping {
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
            },
            Some(error),
        ),
    };
    let type_annotations: Vec<_> = annotations(node)
        .into_iter()
        .map(|annotation| annotation_name(annotation, source))
        .collect();
    let class_docs = parse_javadoc(&raw_doc(node, source));
    let class_summary = if !class_docs.menu.is_empty() {
        class_docs.menu.clone()
    } else if !class_docs.api_group.is_empty() {
        class_docs.api_group.clone()
    } else {
        class_docs
            .summary
            .lines()
            .map(str::trim)
            .find(|line| !line.is_empty())
            .unwrap_or("")
            .to_owned()
    };
    let mut ty = JType {
        path: path.to_owned(),
        package: package.to_owned(),
        name,
        kind,
        params: type_params(node, source),
        superclass: superclass_of(node, source),
        fields: Vec::new(),
        enum_constants: Vec::new(),
        methods: Vec::new(),
        controller: type_annotations
            .iter()
            .any(|simple| spring::is_controller_stereotype(simple)),
        class_paths: mapping.0.paths,
        class_methods: mapping.0.methods,
        class_produces: media_list(node, source, "produces"),
        class_consumes: media_list(node, source, "consumes"),
        class_params: mapping.0.params,
        class_headers: mapping.0.headers,
        class_versions: mapping.0.versions,
        class_ignored: mapping.0.ignored_siblings,
        class_error: mapping.1,
        meta_present: false,
        meta_paths: Vec::new(),
        meta_methods: Vec::new(),
        meta_aliases: BTreeMap::new(),
        rest: type_annotations
            .iter()
            .any(|simple| simple == "RestController" || simple == "ResponseBody"),
        cors: annotations(node).into_iter().find_map(|annotation| {
            (annotation_name(annotation, source) == "CrossOrigin")
                .then(|| cors_of(&annotation, source))
        }),
        class_summary,
        description: class_docs.prose,
        ignored_properties: ignored_properties(node, source),
        tag: tag_of(node, source),
        interfaces: implemented(node, source),
        class_mapping: mapping.0.present,
        unresolved: None,
        outbound: false,
    };
    for annotation in annotations(node) {
        if annotation_name(annotation, source) != "FeignClient" {
            continue;
        }
        ty.outbound = true;
        match feign_path(&annotation, source, scope, &enclosing) {
            Ok(Some(path)) if ty.class_paths.is_empty() => {
                ty.class_paths.push(path);
                ty.class_mapping = true;
            }
            Ok(_) => {}
            Err(error) => {
                if ty.class_error.is_none() {
                    ty.class_error = Some(error);
                }
            }
        }
    }
    if kind == Kind::Annotation {
        ty.meta_present =
            !ty.class_paths.is_empty() || !ty.class_methods.is_empty() || mapping.0.present;
        ty.meta_paths = ty.class_paths.clone();
        ty.meta_methods = ty.class_methods.clone();
        ty.meta_aliases = alias_for_map(node, source);
        ty.class_paths.clear();
        ty.class_methods.clear();
        ty.class_produces.clear();
        ty.class_consumes.clear();
        ty.class_params.clear();
        ty.class_headers.clear();
        ty.class_versions.clear();
        ty.class_ignored.clear();
        ty.cors = None;
    }
    if let Some(body) = body_of(node) {
        if kind == Kind::Enum {
            enum_constants(body, source, &mut ty.enum_constants);
        }
        if kind == Kind::Record {
            record_components(node, source, &mut ty.fields);
        }
        for (_, child) in children(body) {
            match child.kind() {
                "field_declaration" if kind != Kind::Interface => {
                    push_fields(child, source, &mut ty.fields)
                }
                "method_declaration" => {
                    if let Some(method) =
                        extract_method(child, source, scope, &enclosing, file_root, path)
                    {
                        ty.methods.push(method);
                    }
                }
                _ => {}
            }
        }
    }
    let _ = mapping.0.present;
    Some(ty)
}

fn extract_method(
    node: Node,
    source: &str,
    scope: &super::parse::Scope,
    enclosing: &[String],
    root: Node,
    path: &str,
) -> Option<JMethod> {
    let name = node.child_by_field_name("name")?;
    let name = node_text(name, source).to_owned();
    let (mapping, error) = match read_mapping(node, source, scope, enclosing, root, &mut Vec::new())
    {
        Ok(mapping) => (mapping, None),
        Err(error) => (
            Mapping {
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
            },
            Some(error),
        ),
    };
    let mut unhandled = Vec::new();
    let mut response_status = None;
    let mut response_body = false;
    let mut cors = None;
    for annotation in annotations(node) {
        let simple = annotation_name(annotation, source);
        if simple == "ResponseBody" {
            response_body = true;
        }
        if simple == "ResponseStatus" {
            response_status = response_status_of(&annotation, source);
        }
        if simple == "CrossOrigin" {
            cors = Some(cors_of(&annotation, source));
        }
        let handled = spring::mapping_spec(&simple).is_some()
            || scope.has_local_annotation(&simple)
            || matches!(
                simple.as_str(),
                "ResponseBody" | "ResponseStatus" | "CrossOrigin" | "ModelAttribute"
            );
        if !handled {
            unhandled.push(simple);
        }
    }
    let mut params = Vec::new();
    if let Some(list) = node.child_by_field_name("parameters") {
        for (_, child) in children(list) {
            if (child.kind() == "formal_parameter" || child.kind() == "spread_parameter")
                && let Some(param) = extract_param(child, source)
            {
                params.push(param);
            }
        }
    }
    let ret = node
        .child_by_field_name("type")
        .map(|ty| read_ty(ty, source))
        .unwrap_or(Ty::Void);
    let docs = parse_javadoc(&raw_doc(node, source));
    for param in &mut params {
        if param.description.is_empty()
            && let Some(text) = docs.params.get(&param.name)
        {
            param.description = text.clone();
        }
    }
    let produces = merge_media(media_list(node, source, "produces"), &mapping.produces);
    let consumes = merge_media(media_list(node, source, "consumes"), &mapping.consumes);
    Some(JMethod {
        name,
        start: node.start_byte(),
        mapping,
        error,
        unhandled,
        params,
        ret,
        summary: if docs.api_name.is_empty() {
            docs.summary.clone()
        } else {
            docs.api_name.clone()
        },
        description: if docs.api_description.is_empty() {
            docs.body.clone()
        } else {
            docs.api_description.clone()
        },
        deprecated: docs.deprecated.is_some()
            || annotations(node)
                .into_iter()
                .any(|annotation| annotation_name(annotation, source) == "Deprecated"),
        authenticated: false,
        syntax_error: node.has_error(),
        owner_path: path.to_owned(),
        produces,
        consumes,
        inherited: false,
        docs,
        response_status,
        response_body,
        cors,
    })
}

fn extract_param(node: Node, source: &str) -> Option<JParam> {
    let name = node.child_by_field_name("name")?;
    let mut ty = if node.kind() == "spread_parameter" {
        let raw = children(node)
            .into_iter()
            .map(|(_, child)| child)
            .find(|child| !matches!(child.kind(), "modifiers" | "identifier"))?;
        let mut ty = read_ty(raw, source);
        if let Ty::Named { array, .. } = &mut ty {
            *array = true;
        }
        ty
    } else {
        read_ty(node.child_by_field_name("type")?, source)
    };
    if node.child_by_field_name("dimensions").is_some()
        && let Ty::Named { array, .. } = &mut ty
    {
        *array = true;
    }
    let mut attr = BTreeMap::new();
    let mut names = Vec::new();
    let mut description = String::new();
    let mut required_attr = None;
    for annotation in annotations(node) {
        let simple = annotation_name(annotation, source);
        if matches!(
            simple.as_str(),
            "Parameter" | "ApiParam" | "Schema" | "ApiModelProperty"
        ) && let Some(text) = ann_string(&annotation, source, &["description", "value", "notes"])
        {
            description = text;
        }
        if let Some(flag) = ann_bool(&annotation, source, "required") {
            required_attr = Some(flag);
        }
        for key in ["value", "name", "defaultValue", "path"] {
            if let Some(text) = ann_string(&annotation, source, &[key]) {
                attr.insert(format!("{simple}.{key}"), text);
            }
        }
        names.push(simple);
    }
    Some(JParam {
        name: node_text(name, source).to_owned(),
        ty,
        annotations: names,
        attr,
        description,
        required_attr,
    })
}

fn push_fields(node: Node, source: &str, fields: &mut Vec<JField>) {
    let Some(ty_node) = node.child_by_field_name("type") else {
        return;
    };
    let ty = read_ty(ty_node, source);
    let mut skip = has_modifier(node, "static")
        || annotations(node)
            .iter()
            .any(|annotation| annotation_name(*annotation, source) == "JsonIgnore");
    let renamed = annotations(node).iter().find_map(|annotation| {
        (annotation_name(*annotation, source) == "JsonProperty")
            .then(|| ann_string(annotation, source, &["value"]))
            .flatten()
    });
    let field_docs = parse_javadoc(&raw_doc(node, source));
    let schema_example = annotations(node).iter().find_map(|annotation| {
        let simple = annotation_name(*annotation, source);
        (matches!(simple.as_str(), "Schema" | "ApiModelProperty"))
            .then(|| ann_string(annotation, source, &["example"]))
            .flatten()
    });
    let example = if field_docs.api_example.is_empty() {
        schema_example
    } else {
        Some(field_docs.api_example.clone())
    };
    let description = if !field_docs.api_description.is_empty() {
        Some(field_docs.api_description.clone())
    } else {
        annotations(node)
            .iter()
            .find_map(|annotation| {
                let simple = annotation_name(*annotation, source);
                if matches!(simple.as_str(), "Schema" | "ApiModelProperty") {
                    ann_string(annotation, source, &["description", "value"])
                } else {
                    None
                }
            })
            .or_else(|| {
                if field_docs.prose.is_empty() {
                    None
                } else {
                    Some(field_docs.prose.clone())
                }
            })
    };
    let access = field_access(node, source);
    let annotated_required = annotations(node).iter().any(|annotation| {
        matches!(
            annotation_name(*annotation, source).as_str(),
            "NotNull" | "NotBlank" | "NotEmpty"
        )
    });
    let required_conflict = annotated_required && field_docs.api_required == Some(false);
    let required = annotated_required || field_docs.api_required == Some(true);
    skip = skip || field_docs.api_ignore;
    let mut constraints = Constraints::default();
    for annotation in annotations(node) {
        apply_constraint(&annotation, source, &mut constraints);
    }
    for (_, child) in children(node) {
        if child.kind() != "variable_declarator" {
            continue;
        }
        let Some(name) = child.child_by_field_name("name") else {
            continue;
        };
        let mut field_ty = ty.clone();
        if child.child_by_field_name("dimensions").is_some()
            && let Ty::Named { array, .. } = &mut field_ty
        {
            *array = true;
        }
        fields.push(JField {
            name: renamed
                .clone()
                .unwrap_or_else(|| node_text(name, source).to_owned()),
            ty: field_ty,
            required,
            description: description.clone(),
            constraints: constraints.clone(),
            skip,
            access,
            example: example.clone(),
            required_conflict,
        });
    }
}

fn record_components(node: Node, source: &str, fields: &mut Vec<JField>) {
    let Some(list) = node.child_by_field_name("parameters") else {
        return;
    };
    for (_, child) in children(list) {
        if child.kind() != "formal_parameter" {
            continue;
        }
        let Some(param) = extract_param(child, source) else {
            continue;
        };
        let mut constraints = Constraints::default();
        for annotation in annotations(child) {
            apply_constraint(&annotation, source, &mut constraints);
        }
        fields.push(JField {
            name: param.name,
            ty: param.ty,
            required: param.required_attr.unwrap_or(true),
            description: if param.description.is_empty() {
                None
            } else {
                Some(param.description)
            },
            constraints,
            skip: false,
            access: field_access(child, source),
            example: None,
            required_conflict: false,
        });
    }
}

fn apply_constraint(annotation: &Node, source: &str, constraints: &mut Constraints) {
    match annotation_name(*annotation, source).as_str() {
        "Size" | "Length" => {
            constraints.min_length = ann_number(annotation, source, "min").map(|n| n as u64);
            constraints.max_length = ann_number(annotation, source, "max").map(|n| n as u64);
        }
        "Min" | "DecimalMin" => constraints.minimum = ann_number(annotation, source, "value"),
        "Max" | "DecimalMax" => constraints.maximum = ann_number(annotation, source, "value"),
        "Positive" => {
            constraints.minimum = Some(0.0);
            constraints.exclusive_minimum = true;
        }
        "PositiveOrZero" => constraints.minimum = Some(0.0),
        "Negative" => {
            constraints.maximum = Some(0.0);
            constraints.exclusive_maximum = true;
        }
        "NegativeOrZero" => constraints.maximum = Some(0.0),
        "NotBlank" | "NotEmpty" => {
            if constraints.min_length.unwrap_or(0) < 1 {
                constraints.min_length = Some(1);
            }
        }
        "Pattern" => constraints.pattern = ann_string(annotation, source, &["regexp", "value"]),
        "Email" => constraints.format = Some("email".into()),
        _ => {}
    }
}

fn enum_constants(body: Node, source: &str, into: &mut Vec<String>) {
    for (_, child) in children(body) {
        if child.kind() == "enum_constant"
            && let Some(name) = child.child_by_field_name("name")
        {
            into.push(node_text(name, source).to_owned());
        }
    }
}

fn apply_external(world: &mut World) -> Result<(), String> {
    let pending: Vec<(usize, usize, String)> = world
        .types
        .iter()
        .enumerate()
        .flat_map(|(type_index, ty)| {
            ty.methods
                .iter()
                .enumerate()
                .flat_map(move |(method_index, method)| {
                    method
                        .unhandled
                        .iter()
                        .map(move |name| (type_index, method_index, name.clone()))
                })
        })
        .collect();
    for (type_index, method_index, name) in pending {
        if world.types[type_index].methods[method_index]
            .mapping
            .present
            && world.types[type_index].methods[method_index]
                .unhandled
                .is_empty()
        {
            continue;
        }
        ensure(world, &name);
        let Some(meta) = world
            .types
            .iter()
            .find(|ty| ty.kind == Kind::Annotation && ty.name == name && ty.meta_present)
        else {
            continue;
        };
        let paths = meta.meta_paths.clone();
        let methods = meta.meta_methods.clone();
        let aliases = meta.meta_aliases.clone();
        let file_path = world.types[type_index].path.clone();
        let file = world.files.get(&file_path).cloned().unwrap_or_default();
        let start = world.types[type_index].methods[method_index].start;
        let use_args = use_site_args(
            &file_path,
            &file,
            start,
            &name,
            &aliases,
            world.config,
            world.load,
        );
        let method = &mut world.types[type_index].methods[method_index];
        match use_args {
            Err(error) => method.error = Some(error),
            Ok((use_paths, use_methods)) => {
                method.mapping.present = true;
                if use_paths.is_empty() {
                    method.mapping.paths.extend(paths);
                } else {
                    method.mapping.paths.extend(use_paths);
                }
                if method.mapping.methods.is_empty() {
                    if use_methods.is_empty() {
                        method.mapping.methods.extend(methods);
                    } else {
                        method.mapping.methods.extend(use_methods);
                    }
                }
            }
        }
    }
    for ty in &mut world.types {
        for method in &mut ty.methods {
            method.authenticated = method.unhandled.iter().any(|name| {
                world
                    .config
                    .auth_annotations
                    .iter()
                    .any(|auth| auth == name)
            });
        }
    }
    Ok(())
}

fn use_site_args(
    path: &str,
    source: &str,
    start: usize,
    annotation: &str,
    external_aliases: &BTreeMap<String, String>,
    config: &Config,
    load: &mut dyn FnMut(&str) -> Vec<(String, String)>,
) -> Result<(Vec<String>, Vec<HttpMethod>), String> {
    let tree = parse_tree(source)?;
    let root = tree.root_node();
    let Some(method) = find_method(root, start) else {
        return Ok((Vec::new(), Vec::new()));
    };
    let mut scope = constants(root, source);
    scope.set_config_constants(&config.constants);
    let mut seen_files = BTreeSet::new();
    seen_files.insert(path.to_owned());
    let _ = preload(
        root,
        source,
        &mut scope,
        load,
        &mut BTreeSet::new(),
        &mut seen_files,
    );
    let enclosing = enclosing_of(method, source);
    for node in annotations(method) {
        if annotation_name(node, source) == annotation {
            let aliases = if external_aliases.is_empty() {
                annotation_declaration(root, annotation, source)
                    .map(|decl| alias_for_map(decl, source))
                    .unwrap_or_default()
            } else {
                external_aliases.clone()
            };
            return annotation_arguments(node, source, &scope, &enclosing, &aliases);
        }
    }
    Ok((Vec::new(), Vec::new()))
}

fn find_method(node: Node, start: usize) -> Option<Node> {
    if node.kind() == "method_declaration" && node.start_byte() == start {
        return Some(node);
    }
    for (_, child) in children(node) {
        if let Some(found) = find_method(child, start) {
            return Some(found);
        }
    }
    None
}

fn enclosing_of(node: Node, source: &str) -> Vec<String> {
    let mut names = Vec::new();
    let mut current = node.parent();
    while let Some(candidate) = current {
        if super::parse::TYPE_KINDS.contains(&candidate.kind())
            && let Some(name) = candidate.child_by_field_name("name")
        {
            names.push(node_text(name, source).to_owned());
        }
        current = candidate.parent();
    }
    names
}

fn ensure(world: &mut World, simple: &str) {
    if simple.is_empty()
        || is_builtin(simple)
        || world.types.iter().any(|ty| ty.name == simple)
        || !world.loaded_names.insert(simple.to_owned())
    {
        return;
    }
    let files = (world.load)(simple);
    for (path, source) in files {
        if let Err(error) = ingest(world, &path, &source) {
            world.types.push(placeholder(&path, simple, &error));
        }
    }
}

fn feign_path(
    annotation: &Node,
    source: &str,
    scope: &Scope,
    enclosing: &[String],
) -> Result<Option<String>, String> {
    let Some(args) = annotation.child_by_field_name("arguments") else {
        return Ok(None);
    };
    for (_, child) in children(args) {
        if child.kind() != "element_value_pair" {
            continue;
        }
        let Some(key) = child.child_by_field_name("key") else {
            continue;
        };
        if node_text(key, source) != "path" {
            continue;
        }
        let Some(value) = child.child_by_field_name("value") else {
            return Ok(None);
        };
        let path = eval_path_node(visible(value), source, scope, enclosing)?;
        return Ok((!path.is_empty()).then_some(path));
    }
    Ok(None)
}

fn placeholder(path: &str, name: &str, _error: &str) -> JType {
    JType {
        path: path.to_owned(),
        package: String::new(),
        name: name.to_owned(),
        kind: Kind::Class,
        params: Vec::new(),
        superclass: None,
        fields: Vec::new(),
        enum_constants: Vec::new(),
        methods: Vec::new(),
        controller: false,
        class_paths: Vec::new(),
        class_methods: Vec::new(),
        class_produces: Vec::new(),
        class_consumes: Vec::new(),
        class_params: Vec::new(),
        class_headers: Vec::new(),
        class_versions: Vec::new(),
        class_ignored: Vec::new(),
        class_error: None,
        meta_present: false,
        meta_paths: Vec::new(),
        meta_methods: Vec::new(),
        meta_aliases: BTreeMap::new(),
        rest: false,
        cors: None,
        class_summary: String::new(),
        description: String::new(),
        ignored_properties: Vec::new(),
        tag: String::new(),
        interfaces: Vec::new(),
        class_mapping: false,
        unresolved: Some(_error.to_owned()),
        outbound: false,
    }
}

fn operation_of(
    world: &mut World,
    built: &mut Built,
    ty: &JType,
    method: &JMethod,
) -> Result<Operation, String> {
    let class_paths = if ty.class_paths.is_empty() && ty.class_methods.is_empty() {
        Vec::new()
    } else {
        ty.class_paths
            .iter()
            .map(|path| world.config.resolve_placeholder(path))
            .collect()
    };
    let method_paths: Vec<String> = method
        .mapping
        .paths
        .iter()
        .map(|path| world.config.resolve_placeholder(path))
        .collect();
    let http_methods = effective_methods(&ty.class_methods, &method.mapping.methods);
    let urls = format_url_lines(&class_paths, &method_paths, &http_methods)?;
    let (urls, templates) = plain_templates(urls);
    if http_methods.is_empty() {
        warn(
            built,
            format!(
                "`{}.{}` names no HTTP method; Spring accepts every method, and export/call use GET as a stand-in",
                ty.name, method.name
            ),
        );
    }
    if !method.mapping.ignored_siblings.is_empty() {
        warn(
            built,
            format!(
                "multiple mapping annotations on `{}.{}`; Spring keeps the first and ignores {}",
                ty.name,
                method.name,
                method.mapping.ignored_siblings.join(", ")
            ),
        );
    }
    if !ty.class_ignored.is_empty() {
        warn(
            built,
            format!(
                "multiple mapping annotations on `{}`; Spring keeps the first and ignores {}",
                ty.name,
                ty.class_ignored.join(", ")
            ),
        );
    }
    let paths = urls
        .iter()
        .map(|line| {
            line.split_once(' ')
                .map(|(_, path)| path.to_owned())
                .unwrap_or_else(|| line.clone())
        })
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect::<Vec<_>>();
    for path in &paths {
        if path.contains("${") {
            warn(
                built,
                format!(
                    "`{path}` still contains a Spring property placeholder; it was not resolved from configuration"
                ),
            );
        }
    }
    let mut parameters = Vec::new();
    let mut body = None;
    let mut body_content = String::new();
    let mut body_required = true;
    let mut bindings = BTreeMap::new();
    for param in &method.params {
        bind_param(
            world,
            built,
            param,
            &mut BindOut {
                parameters: &mut parameters,
                body: &mut body,
                body_content: &mut body_content,
                body_required: &mut body_required,
            },
            &mut bindings,
        )?;
    }
    export_request_conditions(
        built,
        &ty.class_params,
        &method.mapping.params,
        ParamIn::Query,
        &mut parameters,
    );
    export_request_conditions(
        built,
        &ty.class_headers,
        &method.mapping.headers,
        ParamIn::Header,
        &mut parameters,
    );
    let versions = {
        let mut versions = ty.class_versions.clone();
        for version in &method.mapping.versions {
            if !versions.contains(version) {
                versions.push(version.clone());
            }
        }
        versions
    };
    if !versions.is_empty()
        && !parameters.iter().any(|parameter| {
            parameter.location == ParamIn::Header
                && parameter.name.eq_ignore_ascii_case("API-Version")
        })
    {
        parameters.push(Parameter {
            name: "API-Version".into(),
            location: ParamIn::Header,
            required: true,
            description: format!("Spring API version; allowed: {}", versions.join(", ")),
            schema: Schema::string(),
            style: None,
        });
    }
    synthesize_path_params(&paths, &mut parameters);
    warn_path_variable_mismatches(built, &paths, &parameters);
    drop_mismatched_path_variables(&paths, &mut parameters);
    apply_template_patterns(&mut parameters, &templates);
    drop_query_params_shadowed_by_path(&mut parameters);
    for (name, _) in &world.config.headers {
        // Keep the configured header name on the operation, but never put the
        // header value into exported docs. Values often hold secrets.
        parameters.push(Parameter {
            name: name.clone(),
            location: ParamIn::Header,
            required: false,
            description: String::new(),
            schema: Schema::string(),
            style: None,
        });
    }
    let consumes = listed(&method.consumes, &ty.class_consumes);
    let produces = listed(&method.produces, &ty.class_produces);
    if body.is_some() && body_content.is_empty() {
        if let Some(media) = consumes.iter().find(|media| media.contains('/')) {
            body_content = media.clone();
        } else if consumes.iter().any(|media| !media.contains('/')) {
            warn(
                built,
                "consumes is not a string literal; the request stays application/json unless a multipart part names the body",
            );
            body_content = "application/json".into();
        } else {
            body_content = "application/json".into();
        }
    }
    if body.is_none()
        && let Some(media) = consumes
            .iter()
            .find(|media| media.contains("form") || media.contains("multipart"))
    {
        body_content = media.clone();
        body = Some(Schema::inline(SchemaBody::Object { fields: vec![] }));
        warn(
            built,
            format!(
                "consumes `{media}` but no form fields were bound; exporting an empty form body"
            ),
        );
    }
    let media_consumes: Vec<&String> = consumes
        .iter()
        .filter(|media| media.contains('/'))
        .collect();
    if body.is_some() && media_consumes.len() > 1 {
        warn(
            built,
            format!(
                "multiple consumes {:?}; exporting {}",
                media_consumes
                    .iter()
                    .map(|media| media.as_str())
                    .collect::<Vec<_>>(),
                media_consumes[0]
            ),
        );
    }
    let media_produces: Vec<&String> = produces
        .iter()
        .filter(|media| media.contains('/'))
        .collect();
    if media_produces.len() > 1 {
        warn(
            built,
            format!(
                "multiple produces {:?}; exporting {}",
                media_produces
                    .iter()
                    .map(|media| media.as_str())
                    .collect::<Vec<_>>(),
                media_produces[0]
            ),
        );
    }
    let (response, response_content) = response_of(world, built, ty, method, produces);
    let response_status = method.response_status.unwrap_or(
        if response.is_none()
            && (response_content.is_empty() || response_content == "application/json")
        {
            204
        } else {
            200
        },
    );
    let path_for_category = urls
        .first()
        .and_then(|line| line.split_once(' ').map(|(_, path)| path.to_owned()))
        .unwrap_or_default();
    let module_name = module_of(&method.owner_path);
    let configured = crate::present::category_from_config(
        &ty.package,
        &ty.name,
        &path_for_category,
        &module_name,
        world.config,
    );
    let mut tags = Vec::new();
    if !configured.is_empty() {
        tags.push(configured);
    } else if !method.docs.api_group.is_empty() {
        tags.push(method.docs.api_group.clone());
    } else if !ty.tag.is_empty() {
        tags.push(ty.tag.clone());
    }
    if !world.config.group.is_empty() && !tags.contains(&world.config.group) {
        tags.push(world.config.group.clone());
    }
    let explicit_tags = !tags.is_empty();
    if tags.is_empty() {
        tags.push(ty.name.clone());
    }
    let mut description = if method.description.is_empty() {
        method.docs.body.clone()
    } else {
        method.description.clone()
    };
    if let Some(note) = &method.docs.deprecated
        && !note.is_empty()
        && !description.contains(note)
    {
        description.push_str("\n\nDeprecated: ");
        description.push_str(note);
    }
    if !method.docs.since.is_empty() {
        description.push_str("\n\nSince: ");
        description.push_str(&method.docs.since);
    }
    if !method.docs.throws.is_empty() {
        description.push_str("\n\nThrows (not an HTTP status):\n");
        for item in &method.docs.throws {
            description.push_str("- ");
            description.push_str(item);
            description.push('\n');
        }
    }
    let point = position(
        world
            .files
            .get(&method.owner_path)
            .map(String::as_str)
            .unwrap_or(""),
        method.start,
    );
    if method.syntax_error {
        built.warnings.push(
            "this method has a syntax error; the URL uses only the mapping syntax that parsed"
                .into(),
        );
    }
    Ok(Operation {
        id: format!("{}.{}", ty.name, method.name),
        class_name: ty.name.clone(),
        method_name: method.name.clone(),
        http_methods,
        paths,
        urls,
        summary: if method.summary.is_empty() {
            method.name.clone()
        } else {
            method.summary.clone()
        },
        description,
        tags,
        class_summary: ty.class_summary.clone(),
        class_description: ty.description.clone(),
        explicit_tags,
        parameters,
        body,
        body_content,
        body_required,
        response,
        response_content,
        response_status,
        mapping_name: method.mapping.name.clone(),
        api_versions: {
            let mut versions = ty.class_versions.clone();
            for version in &method.mapping.versions {
                if !versions.contains(version) {
                    versions.push(version.clone());
                }
            }
            versions
        },
        cors: method.cors.clone().or_else(|| ty.cors.clone()).map(|cors| {
            crate::model::CorsPolicy {
                origins: cors.origins,
                methods: cors.methods,
                headers: cors.headers,
                credentials: cors.credentials,
            }
        }),
        deprecated: method.deprecated,
        authenticated: method.authenticated
            || method.unhandled.iter().any(|name| {
                world
                    .config
                    .auth_annotations
                    .iter()
                    .any(|auth| auth == name)
            }),
        file: method.owner_path.clone(),
        start_line: point.line,
        start_column: point.character,
        package_name: ty.package.clone(),
        module_name,
        outbound: ty.outbound,
        response_type: ty_label(&method.ret),
        throws: method.docs.throws.clone(),
        status: method.docs.api_status.clone(),
        order: method.docs.api_order,
        mock: method.docs.api_mock.clone(),
    })
}

fn module_of(path: &str) -> String {
    let normalized = path.replace('\\', "/");
    for marker in ["/src/main/java/", "/src/test/java/", "/src/main/kotlin/"] {
        if let Some(index) = normalized.find(marker) {
            let prefix = &normalized[..index];
            return prefix.rsplit('/').next().unwrap_or("").to_owned();
        }
    }
    String::new()
}

fn ty_label(ty: &Ty) -> String {
    match ty {
        Ty::Void => "void".into(),
        Ty::Named { name, args, array } => {
            let mut text = name.clone();
            if !args.is_empty() {
                text.push('<');
                text.push_str(&args.iter().map(ty_label).collect::<Vec<_>>().join(", "));
                text.push('>');
            }
            if *array {
                text.push_str("[]");
            }
            text
        }
    }
}

struct BindOut<'a> {
    parameters: &'a mut Vec<Parameter>,
    body: &'a mut Option<Schema>,
    body_content: &'a mut String,
    body_required: &'a mut bool,
}

fn bind_param(
    world: &mut World,
    built: &mut Built,
    param: &JParam,
    out: &mut BindOut<'_>,
    _bindings: &mut BTreeMap<String, Ty>,
) -> Result<(), String> {
    let parameters = &mut *out.parameters;
    let body = &mut *out.body;
    let body_content = &mut *out.body_content;
    let body_required = &mut *out.body_required;
    let (ty, optional) = unwrap_optional(&param.ty);
    if world.config.ignores_type(ty.simple())
        || param.annotations.iter().any(|name| {
            matches!(
                name.as_str(),
                "AuthenticationPrincipal" | "RequestAttribute" | "SessionAttribute" | "Context"
            )
        })
    {
        warn(
            built,
            format!(
                "ignored injection parameter `{}` ({})",
                param.name,
                param.ty.simple()
            ),
        );
        return Ok(());
    }
    let description = param.description.clone();
    if is_multipart(&ty) {
        push_part(body, body_content, &param.name, binary_schema());
        warn(
            built,
            format!(
                "`{}` is a multipart file; the body is multipart/form-data, not JSON",
                param.name
            ),
        );
        return Ok(());
    }
    if param.annotations.iter().any(|name| name == "RequestPart") {
        let schema = schema_for(
            world,
            built,
            &ty,
            &BTreeMap::new(),
            Side::Write,
            &mut Vec::new(),
        );
        let name = param_name(param, &["RequestPart"]).unwrap_or_else(|| param.name.clone());
        push_part(body, body_content, &name, schema);
        return Ok(());
    }
    if world
        .config
        .ignores_annotation(&param.annotations.join(" "))
        || param
            .annotations
            .iter()
            .any(|name| world.config.ignores_annotation(name))
    {
        warn(
            built,
            format!(
                "ignored parameter `{}` because a project rule ignores its annotation",
                param.name
            ),
        );
        return Ok(());
    }
    if let Some(name) = param_name(param, &["PathVariable", "PathParam"]) {
        parameters.push(Parameter {
            name,
            location: ParamIn::Path,
            required: !optional && param.required_attr.unwrap_or(true),
            description,
            schema: schema_for(
                world,
                built,
                &ty,
                &BTreeMap::new(),
                Side::Both,
                &mut Vec::new(),
            ),
            style: None,
        });
        return Ok(());
    }
    if let Some(name) = param_name(param, &["RequestHeader", "HeaderParam"]) {
        parameters.push(Parameter {
            name,
            location: ParamIn::Header,
            required: parameter_required(param, optional),
            description,
            schema: schema_for(
                world,
                built,
                &ty,
                &BTreeMap::new(),
                Side::Both,
                &mut Vec::new(),
            ),
            style: None,
        });
        return Ok(());
    }
    if let Some(name) = param_name(param, &["CookieValue", "CookieParam"]) {
        parameters.push(Parameter {
            name,
            location: ParamIn::Cookie,
            required: parameter_required(param, optional),
            description,
            schema: schema_for(
                world,
                built,
                &ty,
                &BTreeMap::new(),
                Side::Both,
                &mut Vec::new(),
            ),
            style: None,
        });
        return Ok(());
    }
    if let Some(name) = param_name(param, &["FormParam"]) {
        let schema = schema_for(
            world,
            built,
            &ty,
            &BTreeMap::new(),
            Side::Write,
            &mut Vec::new(),
        );
        push_form_field(body, body_content, &name, schema);
        return Ok(());
    }
    if let Some(name) = param_name(param, &["MatrixVariable"]) {
        parameters.push(Parameter {
            name,
            location: ParamIn::Path,
            required: parameter_required(param, optional),
            description: if description.is_empty() {
                "Spring matrix variable".into()
            } else {
                description
            },
            schema: schema_for(
                world,
                built,
                &ty,
                &BTreeMap::new(),
                Side::Both,
                &mut Vec::new(),
            ),
            style: Some("matrix".into()),
        });
        return Ok(());
    }
    if param.annotations.iter().any(|name| name == "RequestBody")
        || matches!(ty.simple(), "HttpEntity" | "RequestEntity")
    {
        if !body_content.is_empty() && body_content != "application/json" {
            warn(
                built,
                "both a multipart part and @RequestBody are present; the JSON body is exported",
            );
        }
        let body_ty = entity_body(&ty);
        *body = Some(schema_for(
            world,
            built,
            &body_ty,
            &BTreeMap::new(),
            Side::Write,
            &mut Vec::new(),
        ));
        if optional || param.required_attr == Some(false) {
            *body_required = false;
        }
        body_content.clear();
        return Ok(());
    }
    if param
        .annotations
        .iter()
        .any(|name| name == "ModelAttribute")
    {
        let prefix = param_name(param, &["ModelAttribute"]).unwrap_or_else(|| param.name.clone());
        expand_query(
            world,
            built,
            &ty,
            &prefix,
            0,
            &mut BTreeSet::new(),
            parameters,
        );
        return Ok(());
    }
    if param
        .annotations
        .iter()
        .any(|name| name == "RequestParam" || name == "QueryParam")
    {
        if is_request_param_map(&ty) {
            warn(
                built,
                format!(
                    "`@RequestParam {}` binds every query parameter; exported as a free-form query map",
                    param.name
                ),
            );
            parameters.push(Parameter {
                name: param_name(param, &["RequestParam", "QueryParam"])
                    .unwrap_or_else(|| param.name.clone()),
                location: ParamIn::Query,
                required: false,
                description: if description.is_empty() {
                    "all query parameters".into()
                } else {
                    description
                },
                schema: Schema::inline(SchemaBody::Map(Box::new(Schema::string()))),
                style: None,
            });
            return Ok(());
        }
        parameters.push(Parameter {
            name: param_name(param, &["RequestParam", "QueryParam"])
                .unwrap_or_else(|| param.name.clone()),
            location: ParamIn::Query,
            required: parameter_required(param, optional),
            description,
            schema: schema_for(
                world,
                built,
                &ty,
                &BTreeMap::new(),
                Side::Both,
                &mut Vec::new(),
            ),
            style: None,
        });
        return Ok(());
    }
    if is_simple(world, &ty) {
        parameters.push(Parameter {
            name: param.name.clone(),
            location: ParamIn::Query,
            required: parameter_required(param, optional),
            description,
            schema: schema_for(
                world,
                built,
                &ty,
                &BTreeMap::new(),
                Side::Both,
                &mut Vec::new(),
            ),
            style: None,
        });
        return Ok(());
    }
    let prefix = if is_collection(&param.ty) {
        param.name.clone()
    } else {
        String::new()
    };
    expand_query(
        world,
        built,
        &ty,
        &prefix,
        0,
        &mut BTreeSet::new(),
        parameters,
    );
    Ok(())
}

fn param_name(param: &JParam, annotations: &[&str]) -> Option<String> {
    for annotation in annotations {
        if !param.annotations.iter().any(|name| name == annotation) {
            continue;
        }
        for key in ["value", "name"] {
            if let Some(value) = param.attr.get(&format!("{annotation}.{key}")) {
                return Some(value.clone());
            }
        }
        return Some(param.name.clone());
    }
    None
}

fn plain_templates(urls: Vec<String>) -> (Vec<String>, Vec<crate::spring::TemplateVariable>) {
    let mut plain = Vec::new();
    let mut templates = Vec::new();
    for line in urls {
        let Some((verb, path)) = line.split_once(' ') else {
            let (path, vars) = split_template(&line);
            templates.extend(vars);
            plain.push(path);
            continue;
        };
        let (path, vars) = split_template(path);
        templates.extend(vars);
        plain.push(format!("{verb} {path}"));
    }
    (plain, templates)
}

fn apply_template_patterns(
    parameters: &mut [Parameter],
    templates: &[crate::spring::TemplateVariable],
) {
    for variable in templates {
        let Some(parameter) = parameters.iter_mut().find(|parameter| {
            parameter.location == ParamIn::Path && parameter.name == variable.name
        }) else {
            continue;
        };
        if let Some(pattern) = &variable.pattern
            && let Schema::Inline(inline) = &mut parameter.schema
            && inline.constraints.pattern.is_none()
        {
            inline.constraints.pattern = Some(pattern.clone());
        }
        if variable.remainder && parameter.description.is_empty() {
            parameter.description = "captures the remainder of the path".into();
        }
    }
}

fn unwrap_optional(ty: &Ty) -> (Ty, bool) {
    match ty {
        Ty::Named { name, args, array } if name == "Optional" && !*array => (
            args.first().cloned().unwrap_or_else(|| Ty::named("Object")),
            true,
        ),
        other => (other.clone(), false),
    }
}

fn entity_body(ty: &Ty) -> Ty {
    match ty {
        Ty::Named { name, args, .. } if matches!(name.as_str(), "HttpEntity" | "RequestEntity") => {
            args.first().cloned().unwrap_or_else(|| Ty::named("Object"))
        }
        other => other.clone(),
    }
}

fn parameter_required(param: &JParam, optional: bool) -> bool {
    if optional || param.attr.keys().any(|key| key.ends_with(".defaultValue")) {
        false
    } else {
        param.required_attr.unwrap_or(true)
    }
}

fn same_signature(left: &JMethod, right: &JMethod) -> bool {
    left.name == right.name
        && left.params.len() == right.params.len()
        && left
            .params
            .iter()
            .zip(&right.params)
            .all(|(left, right)| ty_key(&left.ty) == ty_key(&right.ty))
}

fn synthesize_path_params(paths: &[String], parameters: &mut Vec<Parameter>) {
    for path in paths {
        let (_, variables) = crate::spring::split_template(path);
        for variable in variables {
            if parameters.iter().any(|parameter| {
                parameter.location == ParamIn::Path && parameter.name == variable.name
            }) {
                continue;
            }
            parameters.push(Parameter {
                name: variable.name,
                location: ParamIn::Path,
                required: true,
                description: if variable.remainder {
                    "captures the remainder of the path".into()
                } else {
                    String::new()
                },
                schema: Schema::string(),
                style: None,
            });
        }
    }
}

fn path_template_names(paths: &[String]) -> BTreeSet<String> {
    let mut template_names = BTreeSet::new();
    for path in paths {
        let (_, variables) = crate::spring::split_template(path);
        for variable in variables {
            template_names.insert(variable.name);
        }
    }
    template_names
}

/// `@PathVariable("userId")` on `/{id}` binds nothing in Spring; warn when names diverge.
fn warn_path_variable_mismatches(built: &mut Built, paths: &[String], parameters: &[Parameter]) {
    let template_names = path_template_names(paths);
    if template_names.is_empty() {
        return;
    }
    for parameter in parameters {
        if parameter.location != ParamIn::Path {
            continue;
        }
        if template_names.contains(&parameter.name) {
            continue;
        }
        warn(
            built,
            format!(
                "`@PathVariable(\"{}\")` does not match path template variables {:?}",
                parameter.name,
                template_names.iter().cloned().collect::<Vec<_>>()
            ),
        );
    }
}

/// Keep path params that match the template; drop annotation names Spring cannot bind.
/// Matrix variables stay: they ride on a path segment and are not URI template names.
fn drop_mismatched_path_variables(paths: &[String], parameters: &mut Vec<Parameter>) {
    let template_names = path_template_names(paths);
    if template_names.is_empty() {
        return;
    }
    parameters.retain(|parameter| {
        parameter.location != ParamIn::Path
            || parameter.style.as_deref() == Some("matrix")
            || template_names.contains(&parameter.name)
    });
}

/// Unannotated simple parameters become query params, but a name that already
/// appears in the path template is a path variable for the exported contract.
fn drop_query_params_shadowed_by_path(parameters: &mut Vec<Parameter>) {
    let path_names: BTreeSet<String> = parameters
        .iter()
        .filter(|parameter| parameter.location == ParamIn::Path)
        .map(|parameter| parameter.name.clone())
        .collect();
    parameters.retain(|parameter| {
        !(parameter.location == ParamIn::Query && path_names.contains(&parameter.name))
    });
}

struct QueryTarget<'a> {
    ty: &'a Ty,
    prefix: &'a str,
    depth: usize,
    meta: Option<&'a QueryField>,
}

fn expand_query(
    world: &mut World,
    built: &mut Built,
    ty: &Ty,
    prefix: &str,
    depth: usize,
    seen: &mut BTreeSet<String>,
    parameters: &mut Vec<Parameter>,
) {
    expand_query_target(
        world,
        built,
        QueryTarget {
            ty,
            prefix,
            depth,
            meta: None,
        },
        seen,
        parameters,
    );
}

fn expand_query_target(
    world: &mut World,
    built: &mut Built,
    target: QueryTarget<'_>,
    seen: &mut BTreeSet<String>,
    parameters: &mut Vec<Parameter>,
) {
    let QueryTarget {
        ty,
        prefix,
        depth,
        meta,
    } = target;
    let Ty::Named { name, args, array } = ty else {
        return;
    };
    if matches!(name.as_str(), "List" | "Set" | "Collection" | "Iterable") && !*array {
        let item = args.first().cloned().unwrap_or_else(|| Ty::named("?"));
        let qualified = if prefix.is_empty() {
            name.clone()
        } else {
            prefix.to_owned()
        };
        if is_simple(world, &item) || matches!(item.simple(), "?" | "Object") {
            let mut schema = schema_for(
                world,
                built,
                ty,
                &BTreeMap::new(),
                Side::Both,
                &mut Vec::new(),
            );
            if let Some(meta) = meta {
                attach_constraints(&mut schema, &meta.constraints, None);
            }
            parameters.push(Parameter {
                name: qualified,
                location: ParamIn::Query,
                required: meta.is_some_and(|m| m.required),
                description: meta.and_then(|m| m.description.clone()).unwrap_or_default(),
                schema,
                style: None,
            });
            return;
        }
        if depth > 4 {
            built
                .warnings
                .push(format!("stopped expanding `{prefix}` after 4 levels"));
            return;
        }
        warn(
            built,
            format!(
                "expanded `{qualified}[0]` because a collection of objects has no single query value"
            ),
        );
        expand_query_target(
            world,
            built,
            QueryTarget {
                ty: &item,
                prefix: &format!("{qualified}[0]"),
                depth: depth + 1,
                meta: None,
            },
            seen,
            parameters,
        );
        return;
    }
    if *array || is_simple_name(name) {
        let mut schema = schema_for(
            world,
            built,
            ty,
            &BTreeMap::new(),
            Side::Both,
            &mut Vec::new(),
        );
        if let Some(meta) = meta {
            attach_constraints(&mut schema, &meta.constraints, None);
        }
        parameters.push(Parameter {
            name: if prefix.is_empty() {
                name.clone()
            } else {
                prefix.to_owned()
            },
            location: ParamIn::Query,
            required: meta.is_some_and(|m| m.required),
            description: meta.and_then(|m| m.description.clone()).unwrap_or_default(),
            schema,
            style: None,
        });
        return;
    }
    if depth > 4 {
        built
            .warnings
            .push(format!("stopped expanding `{prefix}` after 4 levels"));
        return;
    }
    ensure(world, name);
    let Some(index) = resolve_index(world, name) else {
        built.warnings.push(format!("unresolved type `{name}`"));
        parameters.push(Parameter {
            name: if prefix.is_empty() {
                name.clone()
            } else {
                prefix.to_owned()
            },
            location: ParamIn::Query,
            required: false,
            description: format!("unresolved type `{name}`"),
            schema: Schema::inline(SchemaBody::Unresolved(name.clone())),
            style: None,
        });
        return;
    };
    if !seen.insert(world.types[index].name.clone()) {
        built.warnings.push(format!(
            "`{name}` refers to itself while expanding query fields"
        ));
        return;
    }
    let mut bindings = BTreeMap::new();
    for (param, arg) in world.types[index].params.iter().zip(args.iter()) {
        bindings.insert(param.clone(), arg.clone());
    }
    let fields = query_fields_of(world, built, index, &bindings, &mut BTreeSet::new());
    if fields.is_empty() && world.types[index].enum_constants.is_empty() {
        parameters.push(Parameter {
            name: if prefix.is_empty() {
                name.clone()
            } else {
                prefix.to_owned()
            },
            location: ParamIn::Query,
            required: false,
            description: format!("unresolved type `{name}`"),
            schema: Schema::inline(SchemaBody::Unresolved(name.clone())),
            style: None,
        });
        seen.remove(&world.types[index].name);
        return;
    }
    for field in fields {
        let qualified = if prefix.is_empty() {
            field.name.clone()
        } else {
            format!("{prefix}.{}", field.name)
        };
        if is_simple(world, &field.ty) {
            let mut schema = schema_for(
                world,
                built,
                &field.ty,
                &BTreeMap::new(),
                Side::Both,
                &mut Vec::new(),
            );
            attach_constraints(&mut schema, &field.constraints, None);
            parameters.push(Parameter {
                name: qualified,
                location: ParamIn::Query,
                required: field.required,
                description: field.description.unwrap_or_default(),
                schema,
                style: None,
            });
        } else {
            expand_query_target(
                world,
                built,
                QueryTarget {
                    ty: &field.ty,
                    prefix: &qualified,
                    depth: depth + 1,
                    meta: Some(&field),
                },
                seen,
                parameters,
            );
        }
    }
    let type_name = world.types[index].name.clone();
    seen.remove(&type_name);
}

struct QueryField {
    name: String,
    ty: Ty,
    required: bool,
    description: Option<String>,
    constraints: Constraints,
}

fn query_fields_of(
    world: &mut World,
    built: &mut Built,
    index: usize,
    bindings: &BTreeMap<String, Ty>,
    super_seen: &mut BTreeSet<String>,
) -> Vec<QueryField> {
    let type_name = world.types[index].name.clone();
    if !super_seen.insert(type_name.clone()) {
        return Vec::new();
    }
    let mut fields = Vec::new();
    let superclass = world.types[index].superclass.clone();
    let ignored = world.types[index].ignored_properties.clone();
    if let Some(super_ty) = superclass {
        let super_ty = substitute(&super_ty, bindings);
        if let Ty::Named { name, args, .. } = super_ty
            && !is_builtin(&name)
        {
            ensure(world, &name);
            if let Some(super_index) = resolve_index(world, &name) {
                let mut next = BTreeMap::new();
                for (param, arg) in world.types[super_index].params.iter().zip(args.iter()) {
                    next.insert(param.clone(), arg.clone());
                }
                fields.extend(query_fields_of(
                    world,
                    built,
                    super_index,
                    &next,
                    super_seen,
                ));
            } else {
                warn(
                    built,
                    format!("unresolved supertype `{name}`; its fields were left out"),
                );
            }
        }
    }
    if !ignored.is_empty() {
        fields.retain(|field| !ignored.iter().any(|name| name == &field.name));
    }
    let own: Vec<JField> = world.types[index].fields.clone();
    for field in own {
        if field.skip
            || field.access == FieldAccess::Read
            || world.config.ignores_field(&field.name)
            || ignored.iter().any(|name| name == &field.name)
        {
            continue;
        }
        let item = QueryField {
            name: field.name.clone(),
            ty: substitute(&field.ty, bindings),
            required: field.required,
            description: field.description,
            constraints: field.constraints,
        };
        if let Some(existing) = fields
            .iter_mut()
            .find(|existing| existing.name == item.name)
        {
            *existing = item;
        } else {
            fields.push(item);
        }
    }
    super_seen.remove(&type_name);
    fields
}

fn schema_for(
    world: &mut World,
    built: &mut Built,
    ty: &Ty,
    bindings: &BTreeMap<String, Ty>,
    side: Side,
    stack: &mut Vec<String>,
) -> Schema {
    let ty = substitute(ty, bindings);
    let Ty::Named { name, args, array } = &ty else {
        warn(built, "void has no schema");
        return unresolved("void");
    };
    if *array && matches!(name.as_str(), "byte" | "Byte") {
        warn(
            built,
            "byte[] is exported as a base64 string, which is how Jackson serializes it",
        );
        return string_schema(Some("byte"));
    }
    let mut schema = schema_named(world, built, name, args, side, stack);
    if *array {
        schema = Schema::inline(SchemaBody::Array(Box::new(schema)));
    }
    schema
}

fn schema_named(
    world: &mut World,
    built: &mut Built,
    name: &str,
    args: &[Ty],
    side: Side,
    stack: &mut Vec<String>,
) -> Schema {
    if name == "?" || name.starts_with("? ") {
        warn(
            built,
            format!("`{name}` is not a concrete type and was not given a schema"),
        );
        return unresolved(name);
    }
    if let Some(mapped) = mapped_schema(world.config, name) {
        return mapped;
    }
    if let Some(schema) = builtin_schema(name, args, world, built, side, stack) {
        return schema;
    }
    ensure(world, name);
    let Some(index) = resolve_index(world, name) else {
        if let Some(schema) = framework_stand_in(name, args, world, built, side, stack) {
            return schema;
        }
        warn(built, format!("unresolved type `{name}`"));
        return unresolved(name);
    };
    if world.types[index].unresolved.is_some() {
        let reason = world.types[index].unresolved.clone().unwrap_or_default();
        warn(built, format!("unresolved type `{name}`: {reason}"));
        return unresolved(name);
    }
    if world.types[index].kind == Kind::Enum {
        return named_enum(world, built, index);
    }
    let directed = has_directed(world, index, &mut BTreeSet::new());
    let key = schema_key(&world.types[index], args, side, directed);
    if stack.iter().any(|seen| seen == &key) {
        return Schema::Ref(key);
    }
    if built.schemas.contains_key(&key) {
        return Schema::Ref(key);
    }
    stack.push(key.clone());
    built.schemas.insert(
        key.clone(),
        Schema::inline(SchemaBody::Object { fields: Vec::new() }),
    );
    let mut next = BTreeMap::new();
    let params = world.types[index].params.clone();
    if args.is_empty() && !params.is_empty() {
        built.type_params.insert(key.clone(), params.clone());
    }
    for (param, arg) in params.iter().zip(args.iter()) {
        next.insert(param.clone(), arg.clone());
    }
    let fields = fields_of(world, built, index, &next, side, stack);
    let description = world.types[index].description.clone();
    let mut schema = Schema::inline(SchemaBody::Object { fields });
    if !description.is_empty() {
        schema = schema.with_description(description);
    }
    if fields_empty(&schema) && world.types[index].kind != Kind::Record {
        warn(
            built,
            format!("`{name}` has no readable fields; the schema is an empty object"),
        );
    }
    built.schemas.insert(key.clone(), schema);
    stack.pop();
    Schema::Ref(key)
}

fn named_enum(world: &World, built: &mut Built, index: usize) -> Schema {
    let key = world.types[index].name.clone();
    if !built.schemas.contains_key(&key) {
        built.schemas.insert(
            key.clone(),
            Schema::inline(SchemaBody::Enum(world.types[index].enum_constants.clone())),
        );
    }
    Schema::Ref(key)
}

fn fields_of(
    world: &mut World,
    built: &mut Built,
    index: usize,
    bindings: &BTreeMap<String, Ty>,
    side: Side,
    stack: &mut Vec<String>,
) -> Vec<Field> {
    let mut fields = Vec::new();
    let superclass = world.types[index].superclass.clone();
    let ignored = world.types[index].ignored_properties.clone();
    if let Some(super_ty) = superclass {
        let super_ty = substitute(&super_ty, bindings);
        if let Ty::Named { name, args, .. } = super_ty {
            ensure(world, &name);
            if let Some(super_index) = resolve_index(world, &name) {
                let mut next = BTreeMap::new();
                for (param, arg) in world.types[super_index].params.iter().zip(args.iter()) {
                    next.insert(param.clone(), arg.clone());
                }
                let super_key = schema_key(
                    &world.types[super_index],
                    &args,
                    side,
                    has_directed(world, super_index, &mut BTreeSet::new()),
                );
                if !stack.iter().any(|seen| seen == &super_key) {
                    fields.extend(fields_of(world, built, super_index, &next, side, stack));
                }
            } else {
                warn(
                    built,
                    format!("unresolved supertype `{name}`; its fields were left out"),
                );
            }
        }
    }
    let own: Vec<JField> = world.types[index].fields.clone();
    if own.iter().any(|field| !field.skip) {
        for field in own {
            if field.skip
                || world.config.ignores_field(&field.name)
                || ignored.iter().any(|name| name == &field.name)
            {
                continue;
            }
            if field.required_conflict {
                warn(
                    built,
                    format!(
                        "`{}` is required by a constraint and @api.required is false; the schema stays required",
                        field.name
                    ),
                );
            }
            if side == Side::Read && field.access == FieldAccess::Write {
                warn(
                    built,
                    format!(
                        "`{}` is write-only and was left out of the response",
                        field.name
                    ),
                );
                continue;
            }
            if side == Side::Write && field.access == FieldAccess::Read {
                warn(
                    built,
                    format!(
                        "`{}` is read-only and was left out of the request",
                        field.name
                    ),
                );
                continue;
            }
            let mut schema = schema_for(world, built, &field.ty, bindings, side, stack);
            attach_constraints(&mut schema, &field.constraints, field.description.clone());
            fields.push(Field {
                name: field.name,
                required: field.required
                    || matches!(
                        field.ty.simple(),
                        "int" | "long" | "boolean" | "double" | "float" | "short" | "byte" | "char"
                    ),
                description: field.description,
                schema,
                example: field.example.clone(),
            });
        }
    } else {
        let methods: Vec<(String, Ty)> = world.types[index]
            .methods
            .iter()
            .filter(|method| method.mapping.paths.is_empty() && !method.mapping.present)
            .filter_map(|method| getter_name(&method.name).map(|name| (name, method.ret.clone())))
            .filter(|(name, _)| name != "class" && !world.config.ignores_field(name))
            .collect();
        for (name, ret) in methods {
            fields.push(Field {
                name,
                required: false,
                description: None,
                schema: schema_for(world, built, &unwrap_response(&ret), bindings, side, stack),
                example: None,
            });
        }
    }
    fields
}

fn getter_name(method: &str) -> Option<String> {
    let rest = method
        .strip_prefix("get")
        .or_else(|| method.strip_prefix("is"))?;
    let mut chars = rest.chars();
    let first = chars.next()?;
    if !first.is_uppercase() {
        return None;
    }
    Some(format!("{}{}", first.to_lowercase(), chars.as_str()))
}

fn schema_key(ty: &JType, args: &[Ty], side: Side, directed: bool) -> String {
    let base = if args.is_empty() {
        ty.name.clone()
    } else {
        format!(
            "{}_{}",
            ty.name,
            args.iter().map(ty_key).collect::<Vec<_>>().join("_")
        )
    };
    if !directed || side == Side::Both {
        base
    } else if side == Side::Read {
        format!("{base}__response")
    } else {
        format!("{base}__request")
    }
}

fn ty_key(ty: &Ty) -> String {
    match ty {
        Ty::Void => "void".into(),
        Ty::Named { name, args, array } => {
            let mut key = if args.is_empty() {
                name.clone()
            } else {
                format!(
                    "{name}_{}",
                    args.iter().map(ty_key).collect::<Vec<_>>().join("_")
                )
            };
            if *array {
                key.push_str("Array");
            }
            key
        }
    }
}

fn builtin_schema(
    name: &str,
    args: &[Ty],
    world: &mut World,
    built: &mut Built,
    side: Side,
    stack: &mut Vec<String>,
) -> Option<Schema> {
    let scalar = match name {
        "String" | "CharSequence" | "char" | "Character" => Some(string_schema(None)),
        "int" | "Integer" | "long" | "Long" | "short" | "Short" | "byte" | "Byte" => {
            Some(Schema::inline(SchemaBody::Integer))
        }
        "float" | "Float" | "double" | "Double" | "BigDecimal" | "BigInteger" => {
            Some(Schema::inline(SchemaBody::Number))
        }
        "boolean" | "Boolean" => Some(Schema::inline(SchemaBody::Boolean)),
        "LocalDate" => Some(string_schema(Some("date"))),
        "LocalDateTime" | "Instant" | "OffsetDateTime" | "ZonedDateTime" | "Date" => {
            Some(string_schema(Some("date-time")))
        }
        "LocalTime" => Some(string_schema(Some("time"))),
        "UUID" => Some(string_schema(Some("uuid"))),
        "URI" | "URL" => Some(string_schema(Some("uri"))),
        "Void" => Some(Schema::inline(SchemaBody::Object { fields: Vec::new() })),
        _ => None,
    };
    if scalar.is_some() {
        return scalar;
    }
    if matches!(name, "List" | "Set" | "Collection" | "Iterable") {
        let item = args.first().cloned().unwrap_or_else(|| Ty::named("Object"));
        if args.is_empty() {
            warn(
                built,
                format!("raw `{name}` has no type argument; the item is unresolved Object"),
            );
        }
        return Some(Schema::inline(SchemaBody::Array(Box::new(schema_for(
            world,
            built,
            &item,
            &BTreeMap::new(),
            side,
            stack,
        )))));
    }
    if name == "Map" {
        let value = args.get(1).cloned().unwrap_or_else(|| Ty::named("Object"));
        if args.first().is_some_and(|key| key.simple() != "String") {
            warn(built, "Map key is not String; exported as string keys");
        }
        if args.len() < 2 {
            warn(
                built,
                "raw Map has no type arguments; the value is unresolved Object",
            );
        }
        return Some(Schema::inline(SchemaBody::Map(Box::new(schema_for(
            world,
            built,
            &value,
            &BTreeMap::new(),
            side,
            stack,
        )))));
    }
    if matches!(
        name,
        "Optional" | "ResponseEntity" | "HttpEntity" | "Mono" | "CompletableFuture" | "Future"
    ) {
        let inner = args.first().cloned().unwrap_or(Ty::Void);
        return Some(schema_for(
            world,
            built,
            &inner,
            &BTreeMap::new(),
            side,
            stack,
        ));
    }
    if name == "Flux" {
        let item = args.first().cloned().unwrap_or_else(|| Ty::named("Object"));
        return Some(Schema::inline(SchemaBody::Array(Box::new(schema_for(
            world,
            built,
            &item,
            &BTreeMap::new(),
            side,
            stack,
        )))));
    }
    if name == "Object" {
        warn(built, "java.lang.Object has no schema");
        return Some(unresolved("Object"));
    }
    None
}

fn string_schema(format: Option<&str>) -> Schema {
    let mut schema = Schema::inline(SchemaBody::String);
    if let Schema::Inline(inline) = &mut schema
        && let Some(format) = format
    {
        inline.constraints.format = Some(format.to_owned());
    }
    schema
}

fn mapped_schema(config: &Config, name: &str) -> Option<Schema> {
    let spec = config.type_mappings.get(name).or_else(|| {
        config
            .type_mappings
            .iter()
            .find(|(key, _)| key.rsplit('.').next() == Some(name))
            .map(|(_, value)| value)
    })?;
    let (kind, format) = spec.split_once(':').unwrap_or((spec.as_str(), ""));
    let mut schema = match kind {
        "integer" => Schema::inline(SchemaBody::Integer),
        "number" => Schema::inline(SchemaBody::Number),
        "boolean" => Schema::inline(SchemaBody::Boolean),
        _ => Schema::inline(SchemaBody::String),
    };
    if !format.is_empty()
        && let Schema::Inline(inline) = &mut schema
    {
        inline.constraints.format = Some(format.to_owned());
    }
    Some(schema)
}

fn unwrap_response(ty: &Ty) -> Ty {
    let Ty::Named { name, args, array } = ty else {
        return Ty::Void;
    };
    if *array {
        return ty.clone();
    }
    if matches!(
        name.as_str(),
        "ResponseEntity"
            | "HttpEntity"
            | "Optional"
            | "Mono"
            | "CompletableFuture"
            | "Future"
            | "DeferredResult"
            | "Callable"
            | "WebAsyncTask"
            | "ListenableFuture"
    ) {
        return args
            .first()
            .cloned()
            .map(|inner| unwrap_response(&inner))
            .unwrap_or(Ty::Void);
    }
    if name == "Flux" {
        let mut item = args.first().cloned().unwrap_or_else(|| Ty::named("Object"));
        if let Ty::Named { array, .. } = &mut item {
            *array = true;
        }
        return item;
    }
    ty.clone()
}

fn is_simple(world: &mut World, ty: &Ty) -> bool {
    let Ty::Named { name, array, .. } = ty else {
        return true;
    };
    if *array || is_simple_name(name) || mapped_schema(world.config, name).is_some() {
        return true;
    }
    ensure(world, name);
    match resolve_index(world, name).map(|index| world.types[index].kind) {
        Some(Kind::Enum) => true,
        Some(_) => false,
        None => false,
    }
}

fn is_simple_name(name: &str) -> bool {
    matches!(
        name,
        "String"
            | "CharSequence"
            | "int"
            | "Integer"
            | "long"
            | "Long"
            | "short"
            | "Short"
            | "byte"
            | "Byte"
            | "char"
            | "Character"
            | "float"
            | "Float"
            | "double"
            | "Double"
            | "boolean"
            | "Boolean"
            | "BigDecimal"
            | "BigInteger"
            | "LocalDate"
            | "LocalDateTime"
            | "LocalTime"
            | "Instant"
            | "OffsetDateTime"
            | "ZonedDateTime"
            | "Date"
            | "UUID"
            | "URI"
            | "URL"
    )
}

fn is_builtin(name: &str) -> bool {
    is_simple_name(name)
        || matches!(
            name,
            "List"
                | "Set"
                | "Collection"
                | "Iterable"
                | "Map"
                | "Optional"
                | "Object"
                | "void"
                | "Void"
        )
}

fn find_type(world: &World, simple: &str) -> Option<usize> {
    let mut hits: Vec<usize> = world
        .types
        .iter()
        .enumerate()
        .filter(|(_, ty)| ty.name == simple)
        .map(|(index, _)| index)
        .collect();
    if hits.is_empty() {
        return None;
    }
    hits.sort_by_key(|index| world.types[*index].package.len());
    Some(hits[0])
}

fn resolve_index(world: &mut World, simple: &str) -> Option<usize> {
    let mut hits: Vec<usize> = world
        .types
        .iter()
        .enumerate()
        .filter(|(_, ty)| ty.name == simple)
        .map(|(index, _)| index)
        .collect();
    if hits.is_empty() {
        return None;
    }
    hits.sort_by_key(|index| world.types[*index].package.len());
    if hits.len() > 1 {
        let listed = hits
            .iter()
            .map(|index| {
                format!(
                    "`{}` in `{}`",
                    world.types[*index].package, world.types[*index].path
                )
            })
            .collect::<Vec<_>>()
            .join(", ");
        let chosen = &world.types[hits[0]];
        let message = format!(
            "type `{simple}` is ambiguous ({listed}); using `{}`",
            chosen.path
        );
        if !world.diagnostics.iter().any(|seen| seen == &message) {
            world.diagnostics.push(message);
        }
    }
    Some(hits[0])
}

fn read_ty(node: Node, source: &str) -> Ty {
    let node = visible(node);
    match node.kind() {
        "void_type" => Ty::Void,
        "array_type" => {
            let element = node.child_by_field_name("element").unwrap_or(node);
            let mut ty = read_ty(element, source);
            if let Ty::Named { array, .. } = &mut ty {
                *array = true;
            }
            ty
        }
        "annotated_type" => children(node)
            .into_iter()
            .map(|(_, child)| child)
            .rev()
            .find(|child| child.kind() != "annotation" && child.kind() != "marker_annotation")
            .map(|child| read_ty(child, source))
            .unwrap_or_else(|| Ty::named("Object")),
        "generic_type" => {
            let args = type_args(node, source);
            let name = children(node)
                .into_iter()
                .map(|(_, child)| child)
                .find(|child| child.kind() != "type_arguments")
                .map(|child| simple_name(child, source))
                .unwrap_or_else(|| node_text(node, source).to_owned());
            Ty::Named {
                name,
                args,
                array: false,
            }
        }
        "wildcard" => {
            let lower = children(node)
                .iter()
                .any(|(_, child)| child.kind() == "super");
            let bound = children(node)
                .into_iter()
                .map(|(_, child)| child)
                .find(|child| {
                    child.is_named()
                        && !matches!(child.kind(), "annotation" | "marker_annotation" | "super")
                        && node_text(*child, source) != "?"
                });
            match bound {
                Some(bound) if lower => {
                    let inner = read_ty(bound, source);
                    Ty::named(&format!("? super {}", inner.simple()))
                }
                Some(bound) => read_ty(bound, source),
                None => Ty::named("?"),
            }
        }
        "scoped_type_identifier"
        | "type_identifier"
        | "integral_type"
        | "floating_point_type"
        | "boolean_type"
        | "identifier" => Ty::named(&simple_name(node, source)),
        other => {
            let name = simple_name(node, source);
            if name.is_empty() {
                Ty::named(other)
            } else {
                Ty::named(&name)
            }
        }
    }
}

fn simple_name(node: Node, source: &str) -> String {
    if matches!(
        node.kind(),
        "type_identifier"
            | "identifier"
            | "integral_type"
            | "floating_point_type"
            | "boolean_type"
            | "void_type"
    ) {
        return node_text(node, source).to_owned();
    }
    children(node)
        .into_iter()
        .map(|(_, child)| child)
        .rfind(|child| child.kind() == "type_identifier" || child.kind() == "identifier")
        .map(|child| node_text(child, source).to_owned())
        .unwrap_or_else(|| node_text(node, source).to_owned())
}

fn type_args(node: Node, source: &str) -> Vec<Ty> {
    let Some(args) = children(node)
        .into_iter()
        .map(|(_, child)| child)
        .find(|child| child.kind() == "type_arguments")
    else {
        return Vec::new();
    };
    children(args)
        .into_iter()
        .map(|(_, child)| child)
        .filter(|child| child.is_named())
        .map(|child| read_ty(child, source))
        .collect()
}

fn type_params(node: Node, source: &str) -> Vec<String> {
    let Some(params) = node.child_by_field_name("type_parameters") else {
        return Vec::new();
    };
    children(params)
        .into_iter()
        .map(|(_, child)| child)
        .filter(|child| child.kind() == "type_parameter")
        .filter_map(|child| {
            child.child_by_field_name("name").or_else(|| {
                children(child)
                    .into_iter()
                    .map(|(_, node)| node)
                    .find(|node| node.kind() == "type_identifier")
            })
        })
        .map(|name| node_text(name, source).to_owned())
        .collect()
}

fn superclass_of(node: Node, source: &str) -> Option<Ty> {
    let superclass = node.child_by_field_name("superclass")?;
    let ty = children(superclass)
        .into_iter()
        .map(|(_, child)| child)
        .find(|child| child.is_named())?;
    Some(read_ty(ty, source))
}

fn package_of(root: Node, source: &str) -> String {
    for (_, child) in children(root) {
        if child.kind() == "package_declaration" {
            return children(child)
                .into_iter()
                .map(|(_, node)| node)
                .filter(|node| node.kind() == "identifier" || node.kind() == "scoped_identifier")
                .map(|node| dotted(node, source))
                .next_back()
                .unwrap_or_default();
        }
    }
    String::new()
}

fn dotted(node: Node, source: &str) -> String {
    match node.kind() {
        "identifier" => node_text(node, source).to_owned(),
        "scoped_identifier" => {
            let scope = node
                .child_by_field_name("scope")
                .map(|scope| dotted(scope, source))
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

fn tag_of(node: Node, source: &str) -> String {
    for annotation in annotations(node) {
        let simple = annotation_name(annotation, source);
        if (simple == "Tag" || simple == "Api")
            && let Some(value) = ann_string(&annotation, source, &["name", "value", "tags"])
        {
            return value;
        }
    }
    String::new()
}

fn ignored_properties(node: Node, source: &str) -> Vec<String> {
    for annotation in annotations(node) {
        if annotation_name(annotation, source) == "JsonIgnoreProperties" {
            return ann_strings(&annotation, source, "value");
        }
    }
    Vec::new()
}

#[derive(Clone, Default)]
struct JavaDoc {
    summary: String,
    body: String,
    prose: String,
    params: BTreeMap<String, String>,
    returns: String,
    throws: Vec<String>,
    since: String,
    see: Vec<String>,
    deprecated: Option<String>,
    api_name: String,
    api_group: String,
    menu: String,
    api_ignore: bool,
    api_example: String,
    api_required: Option<bool>,
    api_status: String,
    api_order: Option<i32>,
    api_description: String,
    api_mock: String,
}

fn raw_doc(node: Node, source: &str) -> String {
    let mut current = node.prev_sibling();
    while let Some(sib) = current {
        if sib.kind() == "block_comment" {
            let text = node_text(sib, source);
            if text.starts_with("/**") {
                return text.to_owned();
            }
        }
        if sib.is_named() && sib.kind() != "line_comment" && sib.kind() != "block_comment" {
            break;
        }
        current = sib.prev_sibling();
    }
    String::new()
}

fn parse_javadoc(raw: &str) -> JavaDoc {
    if raw.is_empty() {
        return JavaDoc::default();
    }
    let body = raw.trim().trim_start_matches("/**").trim_end_matches("*/");
    let mut prose = Vec::new();
    let mut tag = String::new();
    let mut text = String::new();
    let mut tags = Vec::new();
    let flush = |tag: &mut String, text: &mut String, tags: &mut Vec<(String, String)>| {
        if !tag.is_empty() {
            tags.push((tag.clone(), text.trim().to_owned()));
            tag.clear();
            text.clear();
        }
    };
    for line in body.lines() {
        let line = line.trim().trim_start_matches('*').trim();
        if let Some(rest) = line.strip_prefix('@') {
            flush(&mut tag, &mut text, &mut tags);
            let mut parts = rest.splitn(2, char::is_whitespace);
            tag = parts.next().unwrap_or("").to_owned();
            text = parts.next().unwrap_or("").trim().to_owned();
        } else if !tag.is_empty() {
            if !line.is_empty() {
                if !text.is_empty() {
                    text.push(' ');
                }
                text.push_str(line);
            }
        } else {
            prose.push(line.to_owned());
        }
    }
    flush(&mut tag, &mut text, &mut tags);
    let prose = html_to_text(&prose.join("\n")).trim().to_owned();
    let (summary, body) = split_summary(&prose);
    let mut docs = JavaDoc {
        summary,
        body,
        prose: prose.clone(),
        ..JavaDoc::default()
    };
    for (name, value) in tags {
        let value = html_to_text(&value);
        match name.as_str() {
            "param" => {
                let mut parts = value.splitn(2, char::is_whitespace);
                let param = parts.next().unwrap_or("").trim();
                let note = parts.next().unwrap_or("").trim();
                if !param.is_empty() {
                    docs.params.insert(param.to_owned(), note.to_owned());
                }
            }
            "return" => docs.returns = value,
            "throws" | "exception" => docs.throws.push(value),
            "since" => docs.since = value,
            "see" | "link" => docs.see.push(value),
            "deprecated" => docs.deprecated = Some(value),
            "api.name" => docs.api_name = value,
            "api.group" => docs.api_group = value,
            "menu" => docs.menu = value,
            "module" => {
                if docs.menu.is_empty() {
                    docs.menu = value;
                }
            }
            "api.ignore" => docs.api_ignore = true,
            "api.example" => docs.api_example = value,
            "api.required" => {
                docs.api_required = Some(!matches!(value.as_str(), "false" | "no" | "0"));
            }
            "api.status" => docs.api_status = value,
            "api.order" => docs.api_order = value.parse().ok(),
            "api.description" => docs.api_description = value,
            "api.mock" => docs.api_mock = value,
            _ => {}
        }
    }
    docs
}

fn split_summary(text: &str) -> (String, String) {
    let text = text.trim();
    if text.is_empty() {
        return (String::new(), String::new());
    }
    let paragraph = text.split("\n\n").next().unwrap_or(text).trim();
    let mut end = paragraph.len();
    for (index, ch) in paragraph.char_indices() {
        if ch == '。' {
            end = index;
            break;
        }
        if ch == '.' {
            let rest = &paragraph[index + ch.len_utf8()..];
            if rest.is_empty() || rest.starts_with([' ', '\n']) {
                end = index;
                break;
            }
        }
    }
    let summary = paragraph[..end]
        .trim()
        .trim_end_matches(['.', '。'])
        .to_owned();
    let body = text[end..]
        .trim()
        .trim_start_matches(['.', '。'])
        .trim()
        .to_owned();
    (summary, body)
}

fn strip_inline_javadoc_tags(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'{'
            && i + 1 < bytes.len()
            && bytes[i + 1] == b'@'
            && let Some((replacement, next)) = parse_inline_javadoc_tag(text, i)
        {
            out.push_str(&replacement);
            i = next;
            continue;
        }
        let ch = text[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn parse_inline_javadoc_tag(text: &str, start: usize) -> Option<(String, usize)> {
    let rest = &text[start + 2..];
    let tag_end = rest
        .find(|ch: char| ch.is_whitespace() || ch == '}')
        .unwrap_or(rest.len());
    let tag = &rest[..tag_end];
    if !matches!(tag, "code" | "link" | "linkplain" | "literal") {
        return None;
    }
    let body_start = start + 2 + tag_end;
    let mut depth = 1usize;
    let mut end = None;
    for (offset, ch) in text[body_start..].char_indices() {
        match ch {
            '{' => depth += 1,
            '}' => {
                depth -= 1;
                if depth == 0 {
                    end = Some(body_start + offset);
                    break;
                }
            }
            _ => {}
        }
    }
    let close = end?;
    let content = text[body_start..close].trim();
    let escaped = content.replace('<', "&lt;").replace('>', "&gt;");
    let rendered = match tag {
        "code" => {
            if escaped.is_empty() {
                String::new()
            } else {
                format!("`{escaped}`")
            }
        }
        "literal" => escaped,
        "link" | "linkplain" => javadoc_link_text(&escaped),
        _ => return None,
    };
    Some((rendered, close + 1))
}

fn javadoc_link_text(content: &str) -> String {
    let content = content.trim();
    if content.is_empty() {
        return String::new();
    }
    // Split optional label at the first whitespace outside parentheses.
    let mut paren_depth = 0usize;
    for (idx, ch) in content.char_indices() {
        match ch {
            '(' => paren_depth += 1,
            ')' => paren_depth = paren_depth.saturating_sub(1),
            c if c.is_whitespace() && paren_depth == 0 => {
                let label = content[idx..].trim();
                if !label.is_empty() {
                    return label.to_owned();
                }
                return content[..idx].trim().to_owned();
            }
            _ => {}
        }
    }
    content.to_owned()
}

fn normalize_paragraphs(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut blank_run = 0usize;
    for line in text.lines() {
        let trimmed = line.trim_end();
        if trimmed.trim().is_empty() {
            if !out.is_empty() {
                blank_run += 1;
            }
            continue;
        }
        if !out.is_empty() {
            if blank_run > 0 {
                out.push_str("\n\n");
            } else {
                out.push('\n');
            }
        }
        blank_run = 0;
        out.push_str(trimmed);
    }
    out
}

fn html_to_text(text: &str) -> String {
    let text = strip_inline_javadoc_tags(text)
        .replace("<br>", "\n")
        .replace("<br/>", "\n")
        .replace("<br />", "\n")
        .replace("<p>", "\n\n")
        .replace("<p/>", "\n\n")
        .replace("<p />", "\n\n")
        .replace("</p>", "\n\n")
        .replace("<li>", "\n- ")
        .replace("</li>", "")
        .replace("<code>", "`")
        .replace("</code>", "`")
        .replace("<pre>", "\n```\n")
        .replace("</pre>", "\n```\n");
    let mut out = String::new();
    let mut tag = false;
    for ch in text.chars() {
        if ch == '<' {
            tag = true;
        } else if ch == '>' && tag {
            tag = false;
        } else if !tag {
            out.push(ch);
        }
    }
    let unescaped = out
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&amp;", "&")
        .replace("&quot;", "\"");
    normalize_paragraphs(&unescaped)
}

fn has_modifier(node: Node, keyword: &str) -> bool {
    annotations_parent(node).is_some_and(|modifiers| {
        children(modifiers)
            .into_iter()
            .any(|(_, child)| child.kind() == keyword)
    })
}

fn annotations_parent(node: Node) -> Option<Node> {
    children(node)
        .into_iter()
        .map(|(_, child)| child)
        .find(|child| child.kind() == "modifiers")
}

fn ann_string(annotation: &Node, source: &str, keys: &[&str]) -> Option<String> {
    let pairs = ann_pairs(annotation, source);
    for key in keys {
        if let Some(value) = pairs.iter().find(|(name, _)| name == key) {
            return Some(unquote(&value.1));
        }
    }
    None
}

fn ann_strings(annotation: &Node, source: &str, key: &str) -> Vec<String> {
    let Some(args) = annotation.child_by_field_name("arguments") else {
        return Vec::new();
    };
    for (_, child) in children(args) {
        if !child.is_named() {
            continue;
        }
        let value = if child.kind() == "element_value_pair" {
            let pair_key = child
                .child_by_field_name("key")
                .map(|key| node_text(key, source))
                .unwrap_or("");
            if pair_key != key {
                continue;
            }
            child.child_by_field_name("value")
        } else if key == "value" {
            Some(child)
        } else {
            None
        };
        let Some(value) = value else { continue };
        let value = visible(value);
        if value.kind() == "element_value_array_initializer" {
            return children(value)
                .into_iter()
                .map(|(_, item)| item)
                .filter(|item| item.is_named())
                .map(|item| unquote(node_text(visible(item), source)))
                .collect();
        }
        return vec![unquote(node_text(value, source))];
    }
    Vec::new()
}

fn ann_bool(annotation: &Node, source: &str, key: &str) -> Option<bool> {
    let text = ann_string(annotation, source, &[key])?;
    match text.as_str() {
        "true" => Some(true),
        "false" => Some(false),
        _ => None,
    }
}

fn ann_number(annotation: &Node, source: &str, key: &str) -> Option<f64> {
    ann_string(annotation, source, &[key])?.parse().ok()
}

fn ann_pairs(annotation: &Node, source: &str) -> Vec<(String, String)> {
    let Some(args) = annotation.child_by_field_name("arguments") else {
        return Vec::new();
    };
    let mut pairs = Vec::new();
    for (_, child) in children(args) {
        if !child.is_named() {
            continue;
        }
        if child.kind() == "element_value_pair" {
            let key = child
                .child_by_field_name("key")
                .map(|key| node_text(key, source).to_owned())
                .unwrap_or_default();
            let value = child
                .child_by_field_name("value")
                .map(|value| node_text(visible(value), source).to_owned())
                .unwrap_or_default();
            pairs.push((key, value));
        } else {
            pairs.push(("value".into(), node_text(visible(child), source).to_owned()));
        }
    }
    pairs
}

fn unquote(text: &str) -> String {
    let text = text.trim();
    if text.len() >= 2
        && ((text.starts_with('"') && text.ends_with('"'))
            || (text.starts_with('\'') && text.ends_with('\'')))
    {
        text[1..text.len() - 1].to_owned()
    } else {
        text.to_owned()
    }
}

fn warn(built: &mut Built, message: impl Into<String>) {
    let message = message.into();
    if !built.warnings.contains(&message) {
        built.warnings.push(message);
    }
}

fn unresolved(name: &str) -> Schema {
    Schema::inline(SchemaBody::Unresolved(name.to_owned()))
        .with_description(format!("unresolved type `{name}`"))
}

fn substitute(ty: &Ty, bindings: &BTreeMap<String, Ty>) -> Ty {
    fn walk(ty: &Ty, bindings: &BTreeMap<String, Ty>, seen: &mut Vec<String>) -> Ty {
        match ty {
            Ty::Void => Ty::Void,
            Ty::Named { name, args, array } => {
                let args: Vec<Ty> = args.iter().map(|arg| walk(arg, bindings, seen)).collect();
                if args.is_empty()
                    && let Some(bound) = bindings.get(name)
                    && !seen.iter().any(|item| item == name)
                {
                    seen.push(name.clone());
                    let mut bound = walk(bound, bindings, seen);
                    seen.pop();
                    if *array && let Ty::Named { array: slot, .. } = &mut bound {
                        *slot = true;
                    }
                    return bound;
                }
                Ty::Named {
                    name: name.clone(),
                    args,
                    array: *array,
                }
            }
        }
    }
    walk(ty, bindings, &mut Vec::new())
}

fn attach_constraints(schema: &mut Schema, constraints: &Constraints, description: Option<String>) {
    let Schema::Inline(inline) = schema else {
        return;
    };
    if description.is_some() {
        inline.description = description;
    }
    let format = constraints
        .format
        .clone()
        .or_else(|| inline.constraints.format.clone());
    if matches!(inline.body, SchemaBody::Array(_)) {
        inline.constraints.min_items = constraints.min_length.or(constraints.min_items);
        inline.constraints.max_items = constraints.max_length.or(constraints.max_items);
        inline.constraints.minimum = constraints.minimum;
        inline.constraints.maximum = constraints.maximum;
        inline.constraints.exclusive_minimum = constraints.exclusive_minimum;
        inline.constraints.exclusive_maximum = constraints.exclusive_maximum;
        inline.constraints.pattern = constraints.pattern.clone();
        inline.constraints.format = format;
        return;
    }
    inline.constraints = constraints.clone();
    inline.constraints.format = format;
}

fn fields_empty(schema: &Schema) -> bool {
    match schema {
        Schema::Inline(inline) => match &inline.body {
            SchemaBody::Object { fields } => fields.is_empty(),
            _ => false,
        },
        Schema::Ref(_) => false,
    }
}

fn has_directed(world: &World, index: usize, seen: &mut BTreeSet<String>) -> bool {
    let name = world.types[index].name.clone();
    if !seen.insert(name) {
        return false;
    }
    if world.types[index]
        .fields
        .iter()
        .any(|field| field.access != FieldAccess::Both)
    {
        return true;
    }
    let Some(super_ty) = world.types[index].superclass.clone() else {
        return false;
    };
    find_type(world, super_ty.simple())
        .is_some_and(|super_index| has_directed(world, super_index, seen))
}

fn framework_stand_in(
    name: &str,
    args: &[Ty],
    world: &mut World,
    built: &mut Built,
    side: Side,
    stack: &mut Vec<String>,
) -> Option<Schema> {
    if matches!(name, "Page" | "Slice") {
        warn(
            built,
            format!(
                "Spring Data `{name}` is not in the project; exported as content and totalElements"
            ),
        );
        let item = args.first().cloned().unwrap_or_else(|| Ty::named("?"));
        let content = Schema::inline(SchemaBody::Array(Box::new(schema_for(
            world,
            built,
            &item,
            &BTreeMap::new(),
            side,
            stack,
        ))));
        return Some(Schema::inline(SchemaBody::Object {
            fields: vec![
                Field {
                    name: "content".into(),
                    required: false,
                    description: Some(
                        "stand-in; the Spring Data source was not in the project".into(),
                    ),
                    schema: content,
                    example: None,
                },
                Field {
                    name: "totalElements".into(),
                    required: false,
                    description: None,
                    schema: Schema::inline(SchemaBody::Integer),
                    example: None,
                },
            ],
        }));
    }
    if matches!(name, "JsonNode" | "ObjectNode" | "ArrayNode") {
        warn(
            built,
            format!("Jackson `{name}` has no static schema and was left unresolved"),
        );
        return Some(unresolved(name));
    }
    None
}

fn listed<'a>(method: &'a [String], class: &'a [String]) -> &'a [String] {
    if method.is_empty() { class } else { method }
}

fn response_of(
    world: &mut World,
    built: &mut Built,
    ty: &JType,
    method: &JMethod,
    produces_list: &[String],
) -> (Option<Schema>, String) {
    let produces = produces_list
        .iter()
        .find(|media| media.contains('/'))
        .cloned();
    if produces.is_none() && produces_list.iter().any(|media| !media.contains('/')) {
        warn(
            built,
            "produces is not a string literal; the response stays application/json unless the return type names a file or event stream",
        );
    }
    if is_sse(&method.ret) {
        warn(
            built,
            "SSE is not a JSON body; the response media type is text/event-stream",
        );
        let schema = sse_payload(&method.ret).map(|ty| {
            schema_for(
                world,
                built,
                &ty,
                &BTreeMap::new(),
                Side::Read,
                &mut Vec::new(),
            )
        });
        return (schema, "text/event-stream".into());
    }
    let response_ty = unwrap_response(&method.ret);
    // `@Controller` without `@ResponseBody` returning String is a view name, not a body.
    if !ty.rest
        && !method.response_body
        && produces.is_none()
        && matches!(&response_ty, Ty::Named { name, array, args }
            if name == "String" && !*array && args.is_empty())
    {
        warn(
            built,
            format!(
                "`{}.{}` looks like a Spring MVC view name; no response body is exported",
                ty.name, method.name
            ),
        );
        return (None, String::new());
    }
    match &response_ty {
        Ty::Void => (None, String::new()),
        Ty::Named { name, .. } if name == "void" || name == "Void" => (None, String::new()),
        Ty::Named { name, .. } if is_binary_name(name) => {
            warn(
                built,
                format!("`{name}` is exported as a binary download, not a JSON object"),
            );
            (
                Some(binary_schema()),
                produces.unwrap_or_else(|| "application/octet-stream".into()),
            )
        }
        other => (
            Some(schema_for(
                world,
                built,
                other,
                &BTreeMap::new(),
                Side::Read,
                &mut Vec::new(),
            )),
            produces.unwrap_or_else(|| "application/json".into()),
        ),
    }
}

fn is_sse(ty: &Ty) -> bool {
    match ty {
        Ty::Named { name, args, .. } if name == "SseEmitter" || name == "ResponseBodyEmitter" => {
            true
        }
        Ty::Named { name, args, .. }
            if name == "Flux"
                && args
                    .first()
                    .is_some_and(|item| item.simple() == "ServerSentEvent") =>
        {
            true
        }
        Ty::Named { name, args, .. }
            if matches!(name.as_str(), "ResponseEntity" | "HttpEntity") =>
        {
            args.first().is_some_and(is_sse)
        }
        _ => false,
    }
}

fn sse_payload(ty: &Ty) -> Option<Ty> {
    match ty {
        Ty::Named { name, args, .. } if name == "Flux" => args.first().and_then(|item| {
            if item.simple() == "ServerSentEvent" {
                match item {
                    Ty::Named { args, .. } => args.first().cloned(),
                    Ty::Void => None,
                }
            } else {
                None
            }
        }),
        Ty::Named { name, args, .. }
            if matches!(name.as_str(), "ResponseEntity" | "HttpEntity") =>
        {
            args.first().and_then(sse_payload)
        }
        _ => None,
    }
}

fn is_binary_name(name: &str) -> bool {
    matches!(
        name,
        "Resource"
            | "InputStreamResource"
            | "ByteArrayResource"
            | "ClassPathResource"
            | "FileSystemResource"
            | "InputStream"
    )
}

fn binary_schema() -> Schema {
    string_schema(Some("binary"))
}

fn is_multipart(ty: &Ty) -> bool {
    match ty {
        Ty::Named { name, array, .. } if *array => {
            matches!(name.as_str(), "MultipartFile" | "Part")
        }
        Ty::Named { name, .. } => matches!(name.as_str(), "MultipartFile" | "Part"),
        Ty::Void => false,
    }
}

fn is_collection(ty: &Ty) -> bool {
    matches!(ty.simple(), "List" | "Set" | "Collection" | "Iterable")
}

fn is_request_param_map(ty: &Ty) -> bool {
    matches!(
        ty.simple(),
        "Map" | "MultiValueMap" | "HttpHeaders" | "MultiValueMapAdapter"
    )
}

fn merge_media(mut base: Vec<String>, extra: &[String]) -> Vec<String> {
    for raw in extra {
        let value = resolve_media_type(raw);
        if value.starts_with('!') {
            continue;
        }
        if !base.contains(&value) {
            base.push(value);
        }
    }
    base
}

fn cors_of(annotation: &Node, source: &str) -> Cors {
    let mut origins = ann_strings(annotation, source, "origins");
    if origins.is_empty() {
        origins = ann_strings(annotation, source, "value");
    }
    if origins.is_empty() {
        origins.push("*".into());
    }
    let methods = ann_strings(annotation, source, "methods")
        .into_iter()
        .map(|method| {
            method
                .rsplit(['.', ':'])
                .next()
                .unwrap_or(&method)
                .trim()
                .to_owned()
        })
        .collect();
    let headers = ann_strings(annotation, source, "allowedHeaders");
    Cors {
        origins,
        methods,
        headers,
        credentials: ann_bool(annotation, source, "allowCredentials"),
    }
}

fn export_request_conditions(
    built: &mut Built,
    class_expressions: &[String],
    method_expressions: &[String],
    location: ParamIn,
    parameters: &mut Vec<Parameter>,
) {
    let mut seen = BTreeSet::new();
    for expression in class_expressions.iter().chain(method_expressions.iter()) {
        if !seen.insert(expression.clone()) {
            continue;
        }
        let Some(parameter) = condition_parameter(expression, location) else {
            warn(
                built,
                format!(
                    "could not export request condition `{expression}` as an OpenAPI parameter"
                ),
            );
            continue;
        };
        if parameters.iter().any(|existing| {
            existing.location == parameter.location && existing.name == parameter.name
        }) {
            continue;
        }
        parameters.push(parameter);
    }
}

fn condition_parameter(expression: &str, location: ParamIn) -> Option<Parameter> {
    let expression = expression.trim();
    if expression.is_empty() {
        return None;
    }
    if let Some(name) = expression.strip_prefix('!') {
        let name = name.trim();
        if name.is_empty() || name.contains('=') {
            return None;
        }
        return Some(Parameter {
            name: name.to_owned(),
            location,
            required: false,
            description: format!("Spring condition: `{expression}` (must be absent)"),
            schema: Schema::string(),
            style: None,
        });
    }
    if let Some((name, value)) = expression.split_once("!=") {
        let name = name.trim();
        let value = value.trim();
        if name.is_empty() {
            return None;
        }
        return Some(Parameter {
            name: name.to_owned(),
            location,
            required: false,
            description: format!("Spring condition: must not equal `{value}`"),
            schema: Schema::string(),
            style: None,
        });
    }
    if let Some((name, value)) = expression.split_once('=') {
        let name = name.trim();
        let value = value.trim();
        if name.is_empty() {
            return None;
        }
        return Some(Parameter {
            name: name.to_owned(),
            location,
            required: true,
            description: format!("Spring condition: must equal `{value}`"),
            schema: Schema::string(),
            style: None,
        });
    }
    Some(Parameter {
        name: expression.to_owned(),
        location,
        required: true,
        description: "Spring request condition: must be present".into(),
        schema: Schema::string(),
        style: None,
    })
}

fn response_status_of(annotation: &Node, source: &str) -> Option<u16> {
    if let Some(code) = ann_string(annotation, source, &["code", "value"]) {
        return resolve_http_status(&code);
    }
    None
}

fn resolve_http_status(raw: &str) -> Option<u16> {
    let name = raw.rsplit(['.', ':']).next().unwrap_or(raw).trim();
    match name {
        "CONTINUE" => Some(100),
        "OK" => Some(200),
        "CREATED" => Some(201),
        "ACCEPTED" => Some(202),
        "NO_CONTENT" => Some(204),
        "MOVED_PERMANENTLY" => Some(301),
        "FOUND" => Some(302),
        "SEE_OTHER" => Some(303),
        "NOT_MODIFIED" => Some(304),
        "TEMPORARY_REDIRECT" => Some(307),
        "PERMANENT_REDIRECT" => Some(308),
        "BAD_REQUEST" => Some(400),
        "UNAUTHORIZED" => Some(401),
        "FORBIDDEN" => Some(403),
        "NOT_FOUND" => Some(404),
        "METHOD_NOT_ALLOWED" => Some(405),
        "CONFLICT" => Some(409),
        "GONE" => Some(410),
        "UNSUPPORTED_MEDIA_TYPE" => Some(415),
        "UNPROCESSABLE_ENTITY" => Some(422),
        "TOO_MANY_REQUESTS" => Some(429),
        "INTERNAL_SERVER_ERROR" => Some(500),
        "NOT_IMPLEMENTED" => Some(501),
        "BAD_GATEWAY" => Some(502),
        "SERVICE_UNAVAILABLE" => Some(503),
        other => other.parse().ok(),
    }
}

fn push_part(body: &mut Option<Schema>, content: &mut String, name: &str, schema: Schema) {
    *content = "multipart/form-data".into();
    push_body_field(body, name, schema);
}

fn push_form_field(body: &mut Option<Schema>, content: &mut String, name: &str, schema: Schema) {
    if !content.contains("multipart") {
        *content = "application/x-www-form-urlencoded".into();
    }
    push_body_field(body, name, schema);
}

fn push_body_field(body: &mut Option<Schema>, name: &str, schema: Schema) {
    let field = Field {
        name: name.to_owned(),
        required: true,
        description: None,
        schema,
        example: None,
    };
    if let Some(Schema::Inline(inline)) = body
        && let SchemaBody::Object { fields } = &mut inline.body
    {
        fields.push(field);
        return;
    }
    *body = Some(Schema::inline(SchemaBody::Object {
        fields: vec![field],
    }));
}

fn media_list(node: Node, source: &str, key: &str) -> Vec<String> {
    let mut values = Vec::new();
    let anns = annotations(node);
    let prefer_request_mapping = anns.iter().any(|annotation| {
        let simple = annotation_name(*annotation, source);
        spring::is_spring_mapping(&simple) && simple == "RequestMapping"
    });
    let mut spring_taken = false;
    for annotation in anns {
        let simple = annotation_name(annotation, source);
        let is_spring = spring::is_spring_mapping(&simple);
        if is_spring {
            if prefer_request_mapping && simple != "RequestMapping" {
                continue;
            }
            // Spring keeps only one mapping annotation; later ones are ignored.
            if spring_taken {
                continue;
            }
            spring_taken = true;
        }
        let jakarta = (key == "produces" && simple == "Produces")
            || (key == "consumes" && simple == "Consumes");
        let taken = if jakarta {
            ann_strings(&annotation, source, "value")
        } else if is_spring {
            ann_strings(&annotation, source, key)
        } else {
            Vec::new()
        };
        for value in taken {
            push_media(&mut values, &value);
        }
        if is_spring {
            for expression in header_media_expressions(&annotation, source, key) {
                push_media(&mut values, &expression);
            }
        }
    }
    values
}

fn push_media(values: &mut Vec<String>, raw: &str) {
    let value = resolve_media_type(raw);
    if value.starts_with('!') {
        // Spring negated media expressions are not consumable/producible types.
        return;
    }
    if !values.contains(&value) {
        values.push(value);
    }
}

/// Spring folds `Content-Type=…` / `Accept=…` header conditions into consumes/produces.
fn header_media_expressions(annotation: &Node, source: &str, key: &str) -> Vec<String> {
    let wanted = match key {
        "consumes" => "content-type",
        "produces" => "accept",
        _ => return Vec::new(),
    };
    let mut out = Vec::new();
    for expression in ann_strings(annotation, source, "headers") {
        let expression = expression.trim();
        let Some((name, value)) = expression.split_once('=') else {
            continue;
        };
        if name.trim().eq_ignore_ascii_case(wanted) {
            let value = value.trim();
            if !value.is_empty() {
                out.push(value.to_owned());
            }
        }
    }
    out
}

/// Map well-known `MediaType.*_VALUE` field access to the string Spring uses.
fn resolve_media_type(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.contains('/') {
        return trimmed.to_owned();
    }
    let name = trimmed.rsplit(['.', ':']).next().unwrap_or(trimmed).trim();
    match name {
        "APPLICATION_JSON_VALUE" | "APPLICATION_JSON" => "application/json".into(),
        "APPLICATION_JSON_UTF8_VALUE" => "application/json;charset=UTF-8".into(),
        "APPLICATION_XML_VALUE" | "APPLICATION_XML" => "application/xml".into(),
        "APPLICATION_ATOM_XML_VALUE" => "application/atom+xml".into(),
        "APPLICATION_FORM_URLENCODED_VALUE" => "application/x-www-form-urlencoded".into(),
        "APPLICATION_OCTET_STREAM_VALUE" => "application/octet-stream".into(),
        "APPLICATION_PDF_VALUE" => "application/pdf".into(),
        "APPLICATION_PROBLEM_JSON_VALUE" => "application/problem+json".into(),
        "APPLICATION_PROBLEM_XML_VALUE" => "application/problem+xml".into(),
        "APPLICATION_CBOR_VALUE" => "application/cbor".into(),
        "APPLICATION_PROTOBUF_VALUE" => "application/x-protobuf".into(),
        "APPLICATION_YAML_VALUE" | "APPLICATION_YML_VALUE" => "application/yaml".into(),
        "MULTIPART_FORM_DATA_VALUE" => "multipart/form-data".into(),
        "MULTIPART_MIXED_VALUE" => "multipart/mixed".into(),
        "MULTIPART_RELATED_VALUE" => "multipart/related".into(),
        "TEXT_PLAIN_VALUE" | "TEXT_PLAIN" => "text/plain".into(),
        "TEXT_HTML_VALUE" | "TEXT_HTML" => "text/html".into(),
        "TEXT_XML_VALUE" | "TEXT_XML" => "text/xml".into(),
        "TEXT_EVENT_STREAM_VALUE" => "text/event-stream".into(),
        "IMAGE_GIF_VALUE" => "image/gif".into(),
        "IMAGE_JPEG_VALUE" => "image/jpeg".into(),
        "IMAGE_PNG_VALUE" => "image/png".into(),
        "ALL_VALUE" | "ALL" => "*/*".into(),
        _ => trimmed.to_owned(),
    }
}

fn field_access(node: Node, source: &str) -> FieldAccess {
    for annotation in annotations(node) {
        if annotation_name(annotation, source) != "JsonProperty" {
            continue;
        }
        let Some(access) = ann_string(&annotation, source, &["access"]) else {
            continue;
        };
        if access.contains("WRITE_ONLY") {
            return FieldAccess::Write;
        }
        if access.contains("READ_ONLY") {
            return FieldAccess::Read;
        }
    }
    FieldAccess::Both
}

fn implemented(node: Node, source: &str) -> Vec<Ty> {
    let mut out = Vec::new();
    if let Some(interfaces) = node.child_by_field_name("interfaces") {
        push_types(interfaces, source, &mut out);
    }
    for (_, child) in children(node) {
        if child.kind() == "extends_interfaces" {
            push_types(child, source, &mut out);
        }
    }
    out
}

fn push_types(node: Node, source: &str, out: &mut Vec<Ty>) {
    if matches!(
        node.kind(),
        "generic_type" | "type_identifier" | "scoped_type_identifier"
    ) {
        out.push(read_ty(node, source));
        return;
    }
    for (_, child) in children(node) {
        push_types(child, source, out);
    }
}

fn load_parents(world: &mut World) {
    for _ in 0..8 {
        let pending: Vec<String> = world
            .types
            .iter()
            .flat_map(|ty| {
                ty.superclass
                    .iter()
                    .map(|super_ty| super_ty.simple().to_owned())
                    .chain(ty.interfaces.iter().map(|iface| iface.simple().to_owned()))
            })
            .filter(|name| !is_builtin(name) && find_type(world, name).is_none())
            .collect();
        let mut unique = Vec::new();
        for name in pending {
            if !unique.contains(&name) {
                unique.push(name);
            }
        }
        if unique.is_empty() {
            break;
        }
        let before = world.types.len();
        for name in unique {
            ensure(world, &name);
        }
        if world.types.len() == before {
            break;
        }
    }
}

type MappingOverlay = (String, Mapping, Vec<String>, Vec<String>);

fn inherit_members(world: &mut World) {
    let count = world.types.len();
    let mut class_updates = vec![None; count];
    let mut method_updates = vec![Vec::new(); count];
    let mut mapping_overlays: Vec<Vec<MappingOverlay>> = vec![Vec::new(); count];
    let mut notes = Vec::new();
    for index in 0..count {
        if world.types[index].kind == Kind::Annotation || world.types[index].unresolved.is_some() {
            continue;
        }
        if !world.types[index].class_mapping
            && world.types[index].class_error.is_none()
            && let Some(owner) = mapping_owner(world, index, &mut BTreeSet::new())
        {
            class_updates[index] = Some((
                world.types[owner].class_paths.clone(),
                world.types[owner].class_methods.clone(),
                world.types[owner].class_produces.clone(),
                world.types[owner].class_consumes.clone(),
            ));
            notes.push(format!(
                "`{}` uses the class mapping from `{}`",
                world.types[index].name, world.types[owner].name
            ));
        }
        let mut ancestors = Vec::new();
        collect_ancestors(world, index, &mut BTreeSet::new(), &mut ancestors);
        for ancestor in ancestors {
            for method in &world.types[ancestor].methods {
                if !method.mapping.present {
                    continue;
                }
                if let Some(existing) = world.types[index]
                    .methods
                    .iter()
                    .find(|item| same_signature(item, method))
                {
                    // An override without its own mapping still inherits the
                    // interface/superclass RequestMappingInfo (Spring RMHM).
                    if !existing.mapping.present
                        && !mapping_overlays[index]
                            .iter()
                            .any(|(name, _, _, _)| name == &method.name)
                    {
                        mapping_overlays[index].push((
                            method.name.clone(),
                            method.mapping.clone(),
                            method.produces.clone(),
                            method.consumes.clone(),
                        ));
                        notes.push(format!(
                            "inherited mapping for `{}.{}` onto `{}`",
                            world.types[ancestor].name, method.name, world.types[index].name
                        ));
                    }
                    continue;
                }
                if method_updates[index]
                    .iter()
                    .any(|item: &JMethod| same_signature(item, method))
                {
                    continue;
                }
                notes.push(format!(
                    "inherited `{}.{}` onto `{}`",
                    world.types[ancestor].name, method.name, world.types[index].name
                ));
                let mut method = method.clone();
                method.inherited = true;
                method_updates[index].push(method);
            }
        }
    }
    for (index, update) in class_updates.into_iter().enumerate() {
        if let Some((paths, methods, produces, consumes)) = update {
            world.types[index].class_paths = paths;
            world.types[index].class_methods = methods;
            if world.types[index].class_produces.is_empty() {
                world.types[index].class_produces = produces;
            }
            if world.types[index].class_consumes.is_empty() {
                world.types[index].class_consumes = consumes;
            }
        }
        for (name, mapping, produces, consumes) in mapping_overlays[index].drain(..) {
            if let Some(method) = world.types[index]
                .methods
                .iter_mut()
                .find(|method| method.name == name && !method.mapping.present)
            {
                method.mapping = mapping;
                if method.produces.is_empty() {
                    method.produces = produces;
                }
                if method.consumes.is_empty() {
                    method.consumes = consumes;
                }
                method.inherited = true;
            }
        }
        world.types[index]
            .methods
            .append(&mut method_updates[index]);
    }
    for note in notes {
        if !world.diagnostics.iter().any(|seen| seen == &note) {
            world.diagnostics.push(note);
        }
    }
}

fn mapping_owner(world: &World, index: usize, seen: &mut BTreeSet<String>) -> Option<usize> {
    let superclass = world.types[index].superclass.clone();
    if let Some(super_ty) = superclass
        && let Some(owner) = owner_named(world, super_ty.simple(), seen)
    {
        return Some(owner);
    }
    let interfaces = world.types[index].interfaces.clone();
    for iface in interfaces {
        if let Some(owner) = owner_named(world, iface.simple(), seen) {
            return Some(owner);
        }
    }
    None
}

fn owner_named(world: &World, name: &str, seen: &mut BTreeSet<String>) -> Option<usize> {
    if !seen.insert(name.to_owned()) {
        return None;
    }
    let index = find_type(world, name)?;
    if world.types[index].class_mapping {
        return Some(index);
    }
    mapping_owner(world, index, seen)
}

fn collect_ancestors(
    world: &World,
    index: usize,
    seen: &mut BTreeSet<String>,
    out: &mut Vec<usize>,
) {
    let mut parents = Vec::new();
    if let Some(super_ty) = &world.types[index].superclass {
        parents.push(super_ty.simple().to_owned());
    }
    for iface in &world.types[index].interfaces {
        parents.push(iface.simple().to_owned());
    }
    for name in parents {
        if !seen.insert(name.clone()) {
            continue;
        }
        let Some(parent) = find_type(world, &name) else {
            continue;
        };
        out.push(parent);
        collect_ancestors(world, parent, seen, out);
    }
}

/// Lightweight routing information extracted for OpenIDEA's HTTP Client index.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScannedEndpoint {
    pub id: String,
    pub http_methods: Vec<HttpMethod>,
    pub paths: Vec<String>,
    pub outbound: bool,
    pub file: String,
    pub start_line: u32,
    pub start_column: u32,
}

#[derive(Clone)]
struct CachedConstFile {
    scope: Scope,
    owners: Vec<String>,
}

#[derive(Clone)]
struct CachedMetaAnnotation {
    paths: Vec<String>,
    methods: Vec<HttpMethod>,
    aliases: BTreeMap<String, String>,
}

#[derive(Clone)]
struct LightType {
    package: String,
    name: String,
    kind: Kind,
    superclass: Option<String>,
    interfaces: Vec<String>,
    class_paths: Vec<String>,
    class_methods: Vec<HttpMethod>,
    class_mapping: bool,
    class_error: bool,
    outbound: bool,
    methods: Vec<LightMethod>,
}

#[derive(Clone)]
struct LightMethod {
    name: String,
    param_sig: Vec<String>,
    mapping: Mapping,
    has_error: bool,
    api_ignore: bool,
    owner_path: String,
    start_line: u32,
    start_column: u32,
}

/// Reusable, low-cost scanner for `EndpointsProvider::endpoints`.
///
/// Shares file lookups (positive and negative), parsed constant scopes,
/// composed mapping annotations, and parsed parent types across all scanned
/// controller/API files while skipping DTOs, fields, Javadoc prose, and
/// OpenAPI schema construction.
pub struct EndpointScanner<'a> {
    config: &'a Config,
    parser: Option<tree_sitter::Parser>,
    type_files_cache: BTreeMap<String, Vec<(String, String)>>,
    const_file_cache: BTreeMap<String, CachedConstFile>,
    meta_ann_cache: BTreeMap<String, Option<CachedMetaAnnotation>>,
    parent_type_cache: BTreeMap<String, Vec<LightType>>,
}

impl<'a> EndpointScanner<'a> {
    pub fn new(config: &'a Config) -> Self {
        Self {
            config,
            parser: None,
            type_files_cache: BTreeMap::new(),
            const_file_cache: BTreeMap::new(),
            meta_ann_cache: BTreeMap::new(),
            parent_type_cache: BTreeMap::new(),
        }
    }

    pub fn scan_file(
        &mut self,
        path: &str,
        source: &str,
        load: &mut dyn FnMut(&str) -> Vec<(String, String)>,
    ) -> Vec<ScannedEndpoint> {
        // A file with no annotations and no inheritance cannot declare or inherit routes.
        if !source.contains('@') && !source.contains("extends") && !source.contains("implements") {
            return Vec::new();
        }
        let Ok(tree) = self.parse(source) else {
            return Vec::new();
        };
        let root = tree.root_node();
        let scope = self.build_scope(path, root, source, load);
        let package = package_of(root, source);
        let mut all_types = Vec::new();
        let mut stack = Vec::new();
        self.collect_light_types(
            root,
            root,
            source,
            &scope,
            path,
            &package,
            &mut stack,
            &mut all_types,
            load,
        );
        let local_count = all_types.len();
        if local_count == 0 {
            return Vec::new();
        }
        self.load_light_parents(&mut all_types, load);
        inherit_light_members(&mut all_types, local_count);

        let mut endpoints = Vec::new();
        for ty in all_types.into_iter().take(local_count) {
            if ty.kind == Kind::Annotation || ty.class_error {
                continue;
            }
            let class_paths: Vec<String> =
                if ty.class_paths.is_empty() && ty.class_methods.is_empty() {
                    Vec::new()
                } else {
                    ty.class_paths
                        .iter()
                        .map(|raw| self.config.resolve_placeholder(raw))
                        .collect()
                };
            for method in ty.methods {
                if method.has_error || !method.mapping.present {
                    continue;
                }
                if self.config.ignores_operation(&ty.name, &method.name) || method.api_ignore {
                    continue;
                }
                let method_paths: Vec<String> = method
                    .mapping
                    .paths
                    .iter()
                    .map(|raw| self.config.resolve_placeholder(raw))
                    .collect();
                let http_methods = effective_methods(&ty.class_methods, &method.mapping.methods);
                let Ok(urls) = format_url_lines(&class_paths, &method_paths, &http_methods) else {
                    continue;
                };
                let (urls, _) = plain_templates(urls);
                let paths: Vec<String> = urls
                    .iter()
                    .map(|line| {
                        line.split_once(' ')
                            .map(|(_, path)| path.to_owned())
                            .unwrap_or_else(|| line.clone())
                    })
                    .collect::<BTreeSet<_>>()
                    .into_iter()
                    .collect();
                if paths.iter().any(|path| self.config.ignores_path(path)) {
                    continue;
                }
                endpoints.push(ScannedEndpoint {
                    id: format!("{}.{}", ty.name, method.name),
                    http_methods,
                    paths,
                    outbound: ty.outbound,
                    file: method.owner_path,
                    start_line: method.start_line,
                    start_column: method.start_column,
                });
            }
        }
        endpoints
    }

    fn parse(&mut self, source: &str) -> Result<tree_sitter::Tree, String> {
        if self.parser.is_none() {
            self.parser = Some(new_parser()?);
        }
        parse_with(self.parser.as_mut().expect("parser"), source)
    }

    fn ensure_loaded(&mut self, simple: &str, load: &mut dyn FnMut(&str) -> Vec<(String, String)>) {
        if !self.type_files_cache.contains_key(simple) {
            let files = load(simple);
            self.type_files_cache.insert(simple.to_owned(), files);
        }
    }

    fn load_cached(
        &mut self,
        simple: &str,
        load: &mut dyn FnMut(&str) -> Vec<(String, String)>,
    ) -> Vec<(String, String)> {
        self.ensure_loaded(simple, load);
        self.type_files_cache
            .get(simple)
            .cloned()
            .unwrap_or_default()
    }

    fn build_scope(
        &mut self,
        path: &str,
        root: Node,
        source: &str,
        load: &mut dyn FnMut(&str) -> Vec<(String, String)>,
    ) -> Scope {
        let mut scope = constants(root, source);
        scope.set_config_constants(&self.config.constants);
        let mut queue = Vec::new();
        owners_in(root, source, &mut queue);
        queue.sort();
        queue.dedup();
        let mut seen_owners = BTreeSet::new();
        let mut seen_files = BTreeSet::new();
        seen_files.insert(path.to_owned());
        let mut index = 0;
        while index < queue.len() {
            let owner = queue[index].clone();
            index += 1;
            if is_ignored_preload_owner(&owner) || !seen_owners.insert(owner.clone()) {
                continue;
            }
            self.ensure_loaded(&owner, load);
            let file_count = self.type_files_cache.get(&owner).map_or(0, Vec::len);
            for file_idx in 0..file_count {
                let const_path = self.type_files_cache[&owner][file_idx].0.clone();
                if !seen_files.insert(const_path.clone()) {
                    continue;
                }
                if !self.const_file_cache.contains_key(&const_path) {
                    if self.parser.is_none() {
                        let Ok(parser) = new_parser() else {
                            continue;
                        };
                        self.parser = Some(parser);
                    }
                    let const_text = &self.type_files_cache[&owner][file_idx].1;
                    let Ok(tree) = parse_with(self.parser.as_mut().expect("parser"), const_text)
                    else {
                        continue;
                    };
                    let const_root = tree.root_node();
                    let const_scope = constants(const_root, const_text);
                    let mut const_owners = Vec::new();
                    owners_in(const_root, const_text, &mut const_owners);
                    const_owners.sort();
                    const_owners.dedup();
                    self.const_file_cache.insert(
                        const_path.clone(),
                        CachedConstFile {
                            scope: const_scope,
                            owners: const_owners,
                        },
                    );
                }
                if let Some(cached) = self.const_file_cache.get(&const_path) {
                    merge_scope(&mut scope, cached.scope.clone());
                    for next_owner in &cached.owners {
                        if !seen_owners.contains(next_owner) {
                            queue.push(next_owner.clone());
                        }
                    }
                }
            }
        }
        scope
    }

    fn resolve_meta_annotation(
        &mut self,
        simple: &str,
        load: &mut dyn FnMut(&str) -> Vec<(String, String)>,
    ) -> Option<CachedMetaAnnotation> {
        if is_non_mapping_annotation(simple) {
            return None;
        }
        if let Some(cached) = self.meta_ann_cache.get(simple) {
            return cached.clone();
        }
        // Pre-insert None to guard against cyclic meta-annotations.
        self.meta_ann_cache.insert(simple.to_owned(), None);
        let files = self.load_cached(simple, load);
        for (ann_path, ann_text) in files {
            let Ok(tree) = self.parse(&ann_text) else {
                continue;
            };
            let ann_root = tree.root_node();
            let Some(decl) = annotation_declaration(ann_root, simple, &ann_text) else {
                continue;
            };
            let ann_scope = self.build_scope(&ann_path, ann_root, &ann_text, load);
            let enclosing = vec![simple.to_owned()];
            let mut mapping = match read_mapping(
                decl,
                &ann_text,
                &ann_scope,
                &enclosing,
                ann_root,
                &mut Vec::new(),
            ) {
                Ok(mapping) => mapping,
                Err(_) => continue,
            };
            let mut has_error = false;
            self.apply_external_mapping(
                decl,
                &ann_text,
                &ann_scope,
                &enclosing,
                &mut mapping,
                &mut has_error,
                load,
            );
            if !has_error && mapping.present {
                let meta = CachedMetaAnnotation {
                    paths: mapping.paths,
                    methods: mapping.methods,
                    aliases: alias_for_map(decl, &ann_text),
                };
                self.meta_ann_cache
                    .insert(simple.to_owned(), Some(meta.clone()));
                return Some(meta);
            }
        }
        None
    }

    #[allow(clippy::too_many_arguments)]
    fn apply_external_mapping(
        &mut self,
        node: Node,
        source: &str,
        scope: &Scope,
        enclosing: &[String],
        mapping: &mut Mapping,
        has_error: &mut bool,
        load: &mut dyn FnMut(&str) -> Vec<(String, String)>,
    ) {
        for annotation in annotations(node) {
            let simple = annotation_name(annotation, source);
            if spring::mapping_spec(&simple).is_some()
                || scope.has_local_annotation(&simple)
                || is_non_mapping_annotation(&simple)
            {
                continue;
            }
            let Some(meta) = self.resolve_meta_annotation(&simple, load) else {
                continue;
            };
            match annotation_arguments(annotation, source, scope, enclosing, &meta.aliases) {
                Err(_) => *has_error = true,
                Ok((use_paths, use_methods)) => {
                    mapping.present = true;
                    if use_paths.is_empty() {
                        mapping.paths.extend(meta.paths);
                    } else {
                        mapping.paths.extend(use_paths);
                    }
                    if mapping.methods.is_empty() {
                        if use_methods.is_empty() {
                            mapping.methods.extend(meta.methods);
                        } else {
                            mapping.methods.extend(use_methods);
                        }
                    }
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn collect_light_types<'n>(
        &mut self,
        file_root: Node<'n>,
        node: Node<'n>,
        source: &str,
        scope: &Scope,
        path: &str,
        package: &str,
        stack: &mut Vec<String>,
        out: &mut Vec<LightType>,
        load: &mut dyn FnMut(&str) -> Vec<(String, String)>,
    ) {
        if super::parse::TYPE_KINDS.contains(&node.kind()) {
            if let Some(ty) =
                self.extract_light_type(node, file_root, source, scope, path, package, stack, load)
            {
                let name = ty.name.clone();
                out.push(ty);
                stack.push(name);
                if let Some(body) = body_of(node) {
                    for (_, child) in children(body) {
                        if super::parse::TYPE_KINDS.contains(&child.kind())
                            || child.kind() == "enum_body_declarations"
                        {
                            self.collect_light_types(
                                file_root, child, source, scope, path, package, stack, out, load,
                            );
                        }
                    }
                }
                stack.pop();
            }
            return;
        }
        for (_, child) in children(node) {
            if super::parse::TYPE_KINDS.contains(&child.kind())
                || child.kind() == "enum_body_declarations"
            {
                self.collect_light_types(
                    file_root, child, source, scope, path, package, stack, out, load,
                );
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn extract_light_type<'n>(
        &mut self,
        node: Node<'n>,
        file_root: Node<'n>,
        source: &str,
        scope: &Scope,
        path: &str,
        package: &str,
        stack: &[String],
        load: &mut dyn FnMut(&str) -> Vec<(String, String)>,
    ) -> Option<LightType> {
        let name = node_text(node.child_by_field_name("name")?, source).to_owned();
        let kind = match node.kind() {
            "interface_declaration" => Kind::Interface,
            "enum_declaration" => Kind::Enum,
            "record_declaration" => Kind::Record,
            "annotation_type_declaration" => Kind::Annotation,
            _ => Kind::Class,
        };
        if kind == Kind::Annotation {
            return Some(LightType {
                package: package.to_owned(),
                name,
                kind,
                superclass: None,
                interfaces: Vec::new(),
                class_paths: Vec::new(),
                class_methods: Vec::new(),
                class_mapping: false,
                class_error: false,
                outbound: false,
                methods: Vec::new(),
            });
        }
        let mut enclosing: Vec<String> = stack.iter().rev().cloned().collect();
        enclosing.insert(0, name.clone());
        let (mut mapping, mut class_error) =
            match read_mapping(node, source, scope, &enclosing, file_root, &mut Vec::new()) {
                Ok(mapping) => (mapping, false),
                Err(_) => (empty_mapping(), true),
            };
        self.apply_external_mapping(
            node,
            source,
            scope,
            &enclosing,
            &mut mapping,
            &mut class_error,
            load,
        );
        let mut class_paths = mapping.paths;
        let class_methods = mapping.methods;
        let mut class_mapping = mapping.present;
        let mut outbound = false;
        for annotation in annotations(node) {
            if annotation_name(annotation, source) != "FeignClient" {
                continue;
            }
            outbound = true;
            match feign_path(&annotation, source, scope, &enclosing) {
                Ok(Some(feign_prefix)) if class_paths.is_empty() => {
                    class_paths.push(feign_prefix);
                    class_mapping = true;
                }
                Ok(_) => {}
                Err(_) => class_error = true,
            }
        }
        let superclass = superclass_of(node, source).map(|ty| ty.simple().to_owned());
        let interfaces = implemented(node, source)
            .into_iter()
            .map(|ty| ty.simple().to_owned())
            .collect();
        let mut methods = Vec::new();
        if let Some(body) = body_of(node) {
            for (_, child) in children(body) {
                if child.kind() == "method_declaration"
                    && let Some(method) = self.extract_light_method(
                        child, source, scope, &enclosing, file_root, path, load,
                    )
                {
                    methods.push(method);
                }
            }
        }
        Some(LightType {
            package: package.to_owned(),
            name,
            kind,
            superclass,
            interfaces,
            class_paths,
            class_methods,
            class_mapping,
            class_error,
            outbound,
            methods,
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn extract_light_method(
        &mut self,
        node: Node,
        source: &str,
        scope: &Scope,
        enclosing: &[String],
        root: Node,
        path: &str,
        load: &mut dyn FnMut(&str) -> Vec<(String, String)>,
    ) -> Option<LightMethod> {
        let name = node_text(node.child_by_field_name("name")?, source).to_owned();
        let (mut mapping, mut has_error) =
            match read_mapping(node, source, scope, enclosing, root, &mut Vec::new()) {
                Ok(mapping) => (mapping, false),
                Err(_) => (empty_mapping(), true),
            };
        self.apply_external_mapping(
            node,
            source,
            scope,
            enclosing,
            &mut mapping,
            &mut has_error,
            load,
        );
        let api_ignore = has_api_ignore_tag(&raw_doc(node, source));
        let (start_line, start_column) = node_start_position(source, node);
        let param_sig = light_param_sig(node, source);
        Some(LightMethod {
            name,
            param_sig,
            mapping,
            has_error,
            api_ignore,
            owner_path: path.to_owned(),
            start_line,
            start_column,
        })
    }

    fn load_light_parents(
        &mut self,
        all_types: &mut Vec<LightType>,
        load: &mut dyn FnMut(&str) -> Vec<(String, String)>,
    ) {
        let mut attempted = BTreeSet::new();
        for _ in 0..8 {
            let mut pending = Vec::new();
            for ty in all_types.iter() {
                if let Some(super_name) = &ty.superclass
                    && !is_builtin(super_name)
                    && !all_types
                        .iter()
                        .any(|existing| existing.name == *super_name)
                    && !attempted.contains(super_name)
                    && !pending.contains(super_name)
                {
                    pending.push(super_name.clone());
                }
                for iface in &ty.interfaces {
                    if !is_builtin(iface)
                        && !all_types.iter().any(|existing| existing.name == *iface)
                        && !attempted.contains(iface)
                        && !pending.contains(iface)
                    {
                        pending.push(iface.clone());
                    }
                }
            }
            if pending.is_empty() {
                break;
            }
            let before = all_types.len();
            for name in pending {
                attempted.insert(name.clone());
                all_types.extend(self.load_parent_types(&name, load));
            }
            if all_types.len() == before {
                break;
            }
        }
    }

    fn load_parent_types(
        &mut self,
        simple: &str,
        load: &mut dyn FnMut(&str) -> Vec<(String, String)>,
    ) -> Vec<LightType> {
        if simple.is_empty() || is_builtin(simple) {
            return Vec::new();
        }
        if let Some(cached) = self.parent_type_cache.get(simple) {
            return cached.clone();
        }
        // Pre-insert empty Vec to guard against cyclic inheritance.
        self.parent_type_cache.insert(simple.to_owned(), Vec::new());
        let files = self.load_cached(simple, load);
        let mut parsed = Vec::new();
        for (parent_path, parent_text) in files {
            let Ok(tree) = self.parse(&parent_text) else {
                continue;
            };
            let parent_root = tree.root_node();
            let scope = self.build_scope(&parent_path, parent_root, &parent_text, load);
            let package = package_of(parent_root, &parent_text);
            let mut stack = Vec::new();
            self.collect_light_types(
                parent_root,
                parent_root,
                &parent_text,
                &scope,
                &parent_path,
                &package,
                &mut stack,
                &mut parsed,
                load,
            );
        }
        self.parent_type_cache
            .insert(simple.to_owned(), parsed.clone());
        parsed
    }
}

fn empty_mapping() -> Mapping {
    Mapping {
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
    }
}

fn has_api_ignore_tag(raw: &str) -> bool {
    if raw.is_empty() {
        return false;
    }
    let body = raw.trim().trim_start_matches("/**").trim_end_matches("*/");
    body.lines().any(|line| {
        let line = line.trim().trim_start_matches('*').trim();
        line.strip_prefix("@api.ignore")
            .is_some_and(|rest| rest.is_empty() || rest.starts_with(char::is_whitespace))
    })
}

fn node_start_position(source: &str, node: Node) -> (u32, u32) {
    let start_byte = node.start_byte();
    let point = node.start_position();
    if let Some(line_start) = start_byte.checked_sub(point.column)
        && source.is_char_boundary(line_start)
        && source.is_char_boundary(start_byte)
    {
        let character = source[line_start..start_byte]
            .chars()
            .map(|ch| ch.len_utf16() as u32)
            .sum();
        return (point.row as u32, character);
    }
    let pos = position(source, start_byte);
    (pos.line, pos.character)
}

fn light_param_sig(node: Node, source: &str) -> Vec<String> {
    let Some(list) = node.child_by_field_name("parameters") else {
        return Vec::new();
    };
    let mut sig = Vec::new();
    for (_, child) in children(list) {
        if child.kind() != "formal_parameter" && child.kind() != "spread_parameter" {
            continue;
        }
        let mut ty = if child.kind() == "spread_parameter" {
            let Some(raw) = children(child)
                .into_iter()
                .map(|(_, item)| item)
                .find(|item| !matches!(item.kind(), "modifiers" | "identifier"))
            else {
                continue;
            };
            let mut ty = read_ty(raw, source);
            if let Ty::Named { array, .. } = &mut ty {
                *array = true;
            }
            ty
        } else {
            let Some(ty_node) = child.child_by_field_name("type") else {
                continue;
            };
            read_ty(ty_node, source)
        };
        if child.child_by_field_name("dimensions").is_some()
            && let Ty::Named { array, .. } = &mut ty
        {
            *array = true;
        }
        sig.push(ty_key(&ty));
    }
    sig
}

fn same_light_signature(left: &LightMethod, right: &LightMethod) -> bool {
    left.name == right.name && left.param_sig == right.param_sig
}

fn find_light_type(types: &[LightType], simple: &str) -> Option<usize> {
    let mut hits: Vec<usize> = types
        .iter()
        .enumerate()
        .filter(|(_, ty)| ty.name == simple)
        .map(|(index, _)| index)
        .collect();
    if hits.is_empty() {
        return None;
    }
    hits.sort_by_key(|index| types[*index].package.len());
    Some(hits[0])
}

fn light_mapping_owner(
    types: &[LightType],
    index: usize,
    seen: &mut BTreeSet<String>,
) -> Option<usize> {
    if let Some(super_name) = &types[index].superclass
        && let Some(owner) = light_owner_named(types, super_name, seen)
    {
        return Some(owner);
    }
    for iface in &types[index].interfaces {
        if let Some(owner) = light_owner_named(types, iface, seen) {
            return Some(owner);
        }
    }
    None
}

fn light_owner_named(
    types: &[LightType],
    name: &str,
    seen: &mut BTreeSet<String>,
) -> Option<usize> {
    if !seen.insert(name.to_owned()) {
        return None;
    }
    let index = find_light_type(types, name)?;
    if types[index].class_mapping {
        return Some(index);
    }
    light_mapping_owner(types, index, seen)
}

fn collect_light_ancestors(
    types: &[LightType],
    index: usize,
    seen: &mut BTreeSet<String>,
    out: &mut Vec<usize>,
) {
    let mut parents = Vec::new();
    if let Some(super_name) = &types[index].superclass {
        parents.push(super_name.clone());
    }
    for iface in &types[index].interfaces {
        parents.push(iface.clone());
    }
    for name in parents {
        if !seen.insert(name.clone()) {
            continue;
        }
        let Some(parent) = find_light_type(types, &name) else {
            continue;
        };
        out.push(parent);
        collect_light_ancestors(types, parent, seen, out);
    }
}

fn inherit_light_members(types: &mut [LightType], local_count: usize) {
    let mut class_updates = vec![None; local_count];
    let mut method_updates: Vec<Vec<LightMethod>> = vec![Vec::new(); local_count];
    let mut mapping_overlays: Vec<Vec<(String, Vec<String>, Mapping)>> =
        vec![Vec::new(); local_count];
    for index in 0..local_count {
        if types[index].kind == Kind::Annotation {
            continue;
        }
        if !types[index].class_mapping
            && !types[index].class_error
            && let Some(owner) = light_mapping_owner(types, index, &mut BTreeSet::new())
        {
            class_updates[index] = Some((
                types[owner].class_paths.clone(),
                types[owner].class_methods.clone(),
            ));
        }
        let mut ancestors = Vec::new();
        collect_light_ancestors(types, index, &mut BTreeSet::new(), &mut ancestors);
        for ancestor in ancestors {
            for method in &types[ancestor].methods {
                if !method.mapping.present {
                    continue;
                }
                if let Some(existing) = types[index]
                    .methods
                    .iter()
                    .find(|item| same_light_signature(item, method))
                {
                    if !existing.mapping.present
                        && !mapping_overlays[index]
                            .iter()
                            .any(|(name, sig, _)| name == &method.name && sig == &method.param_sig)
                    {
                        mapping_overlays[index].push((
                            method.name.clone(),
                            method.param_sig.clone(),
                            method.mapping.clone(),
                        ));
                    }
                    continue;
                }
                if method_updates[index]
                    .iter()
                    .any(|item| same_light_signature(item, method))
                {
                    continue;
                }
                method_updates[index].push(method.clone());
            }
        }
    }
    for (index, update) in class_updates.into_iter().enumerate() {
        if let Some((paths, methods)) = update {
            types[index].class_paths = paths;
            types[index].class_methods = methods;
            types[index].class_mapping = true;
        }
        for (name, sig, mapping) in mapping_overlays[index].drain(..) {
            if let Some(method) = types[index].methods.iter_mut().find(|method| {
                method.name == name && method.param_sig == sig && !method.mapping.present
            }) {
                method.mapping = mapping;
            }
        }
        types[index].methods.append(&mut method_updates[index]);
    }
}

/// Well-known standard Java / Spring / Lombok / Swagger / validation annotations
/// that are never composed Spring MVC mapping annotations.
fn is_non_mapping_annotation(simple: &str) -> bool {
    matches!(
        simple,
        "Override"
            | "Deprecated"
            | "SuppressWarnings"
            | "SafeVarargs"
            | "FunctionalInterface"
            | "Documented"
            | "Retention"
            | "Target"
            | "Inherited"
            | "Repeatable"
            | "Transactional"
            | "Async"
            | "Scheduled"
            | "Cacheable"
            | "CacheEvict"
            | "CachePut"
            | "Caching"
            | "EventListener"
            | "Order"
            | "Primary"
            | "Lazy"
            | "Scope"
            | "Bean"
            | "Component"
            | "Service"
            | "Repository"
            | "Configuration"
            | "Controller"
            | "RestController"
            | "ResponseBody"
            | "ResponseStatus"
            | "CrossOrigin"
            | "Autowired"
            | "Resource"
            | "Inject"
            | "Qualifier"
            | "Value"
            | "Validated"
            | "Valid"
            | "ExceptionHandler"
            | "InitBinder"
            | "ModelAttribute"
            | "ControllerAdvice"
            | "RestControllerAdvice"
            | "FeignClient"
            | "Profile"
            | "Conditional"
            | "PreAuthorize"
            | "PostAuthorize"
            | "Secured"
            | "RolesAllowed"
            | "Slf4j"
            | "Log"
            | "Log4j"
            | "Log4j2"
            | "Data"
            | "Getter"
            | "Setter"
            | "Builder"
            | "NoArgsConstructor"
            | "AllArgsConstructor"
            | "RequiredArgsConstructor"
            | "ToString"
            | "EqualsAndHashCode"
            | "Api"
            | "ApiOperation"
            | "ApiParam"
            | "ApiImplicitParam"
            | "ApiImplicitParams"
            | "ApiResponse"
            | "ApiResponses"
            | "ApiModel"
            | "ApiModelProperty"
            | "ApiIgnore"
            | "Tag"
            | "Operation"
            | "Parameter"
            | "Parameters"
            | "Schema"
            | "Hidden"
            | "JsonIgnore"
            | "JsonProperty"
            | "JsonFormat"
            | "Nullable"
            | "NonNull"
            | "NotNull"
            | "NotBlank"
            | "NotEmpty"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nested_generic_page_expands_the_user() {
        let controller = r#"
            package shop;
            import org.springframework.web.bind.annotation.*;
            @RestController
            @RequestMapping("/api")
            class UserController {
                /** Page of users. */
                @GetMapping("/users")
                ApiRes<PageRes<UserVO>> page(UserQuery query, @RequestHeader("X-Trace") String trace) { return null; }
            }
        "#;
        let user = r#"
            package shop;
            class UserVO {
                @com.fasterxml.jackson.annotation.JsonProperty("user_name")
                @jakarta.validation.constraints.NotBlank
                @jakarta.validation.constraints.Size(min = 1, max = 40)
                private String name;
                @com.fasterxml.jackson.annotation.JsonIgnore
                private String password;
                private Role role;
                private java.util.List<String> tags;
            }
        "#;
        let role = "package shop; enum Role { ADMIN, MEMBER }";
        let page = "package shop; class PageRes<T> { private java.util.List<T> records; private int total; }";
        let wrap = "package shop; class ApiRes<T> { private T data; }";
        let query =
            "package shop; class UserQuery { private String name; private Address address; }";
        let address = "package shop; class Address { private String city; }";
        let files = [
            ("UserVO.java", user),
            ("Role.java", role),
            ("PageRes.java", page),
            ("ApiRes.java", wrap),
            ("UserQuery.java", query),
            ("Address.java", address),
        ];
        let api = analyze(
            "/UserController.java",
            controller,
            Some((6, 20)),
            &Config::default(),
            &mut |name| {
                files
                    .iter()
                    .filter(|(file, _)| file.starts_with(name))
                    .map(|(file, text)| (file.to_string(), (*text).to_owned()))
                    .collect()
            },
        )
        .unwrap_or_else(|err| panic!("{err}"));
        assert_eq!(api.operations.len(), 1);
        let operation = &api.operations[0];
        assert_eq!(operation.urls, vec!["GET /api/users".to_owned()]);
        assert!(
            operation
                .parameters
                .iter()
                .any(|parameter| parameter.name == "name" && parameter.location == ParamIn::Query)
        );
        assert!(
            operation
                .parameters
                .iter()
                .any(|parameter| parameter.name == "address.city")
        );
        assert!(
            operation
                .parameters
                .iter()
                .any(|parameter| parameter.name == "X-Trace"
                    && parameter.location == ParamIn::Header)
        );
        let response = operation.response.as_ref().unwrap();
        assert!(matches!(response, Schema::Ref(name) if name == "ApiRes_PageRes_UserVO"));
        let user_schema = api.schemas.get("UserVO").unwrap();
        let Schema::Inline(inline) = user_schema else {
            panic!("user schema")
        };
        let SchemaBody::Object { fields } = &inline.body else {
            panic!("object")
        };
        assert!(
            fields
                .iter()
                .any(|field| field.name == "user_name" && field.required)
        );
        assert!(
            !fields
                .iter()
                .any(|field| field.name == "password" || field.name == "name")
        );
        let mut warnings = Vec::new();
        let value = crate::model::example(response, &api.schemas, &mut Vec::new(), &mut warnings);
        let text = value.to_string();
        assert!(text.contains("user_name"), "{text}");
        assert!(text.contains("ADMIN") || text.contains("role"), "{text}");
        assert!(warnings.is_empty(), "{warnings:?}");
    }

    #[test]
    fn a_cycle_becomes_a_ref_and_a_null_example() {
        let source =
            "package shop;\nclass Node {\n    private Node next;\n    private Missing extra;\n}\n";
        let api = analyze(
            "/Node.java",
            source,
            Some((1, 0)),
            &Config::default(),
            &mut |_| Vec::new(),
        )
        .unwrap();
        let schema = api.focus_schema.expect("focus");
        assert!(matches!(schema, Schema::Ref(ref name) if name == "Node"));
        let Schema::Inline(inline) = api.schemas.get("Node").unwrap() else {
            panic!("inline")
        };
        let SchemaBody::Object { fields } = &inline.body else {
            panic!("object")
        };
        assert!(matches!(fields[0].schema, Schema::Ref(ref name) if name == "Node"));
        assert!(
            matches!(fields[1].schema, Schema::Inline(ref inline) if matches!(inline.body, SchemaBody::Unresolved(_)))
        );
        let mut warnings = Vec::new();
        let value = crate::model::example(&schema, &api.schemas, &mut Vec::new(), &mut warnings);
        assert!(value["next"].is_null(), "{value}");
        assert!(
            warnings
                .iter()
                .any(|warning| warning.contains("refers to itself"))
        );
        assert!(warnings.iter().any(|warning| warning.contains("Missing")));
    }

    #[test]
    fn shop_project_covers_inheritance_generics_and_http_shapes() {
        let api = analyze_fixture("OrderController.java", None);
        let urls: Vec<_> = api
            .operations
            .iter()
            .flat_map(|operation| operation.urls.iter().cloned())
            .collect();
        assert!(urls.contains(&"POST /api/orders".to_owned()), "{urls:?}");
        assert!(urls.contains(&"GET /api/health".to_owned()), "{urls:?}");
        assert!(
            urls.contains(&"PUT /api/orders/{id}".to_owned()),
            "{urls:?}"
        );
        assert!(
            api.warnings
                .iter()
                .any(|warning| warning.contains("inherited `BaseController.health`")),
            "{:?}",
            api.warnings
        );

        let create = api
            .operations
            .iter()
            .find(|operation| operation.method_name == "create")
            .unwrap();
        assert!(
            matches!(create.response.as_ref(), Some(Schema::Ref(name)) if name == "ApiRes_PageResult_OrderVO")
        );
        let page = inline_object(&api, "PageResult_OrderVO");
        let data = page.iter().find(|field| field.name == "data").unwrap();
        assert!(
            matches!(data.schema, Schema::Inline(ref inline) if matches!(inline.body, SchemaBody::Array(_))),
            "inherited Envelope<List<T>> should be an array, got {:?}",
            data.schema
        );
        assert!(page.iter().any(|field| field.name == "total"));

        let form = inline_object(&api, "OrderForm");
        let title = form.iter().find(|field| field.name == "title").unwrap();
        let Schema::Inline(title_schema) = &title.schema else {
            panic!("title");
        };
        assert_eq!(title_schema.constraints.min_length, Some(1));
        assert_eq!(title_schema.constraints.max_length, Some(40));
        let email = form.iter().find(|field| field.name == "email").unwrap();
        let Schema::Inline(email_schema) = &email.schema else {
            panic!("email");
        };
        assert_eq!(email_schema.constraints.format.as_deref(), Some("email"));
        let tags = form.iter().find(|field| field.name == "tags").unwrap();
        let Schema::Inline(tags_schema) = &tags.schema else {
            panic!("tags");
        };
        assert_eq!(tags_schema.constraints.min_items, Some(1));
        assert_eq!(tags_schema.constraints.max_items, Some(5));

        let request = inline_object(&api, "OrderVO__request");
        let response = inline_object(&api, "OrderVO__response");
        assert!(request.iter().any(|field| field.name == "password"));
        assert!(!request.iter().any(|field| field.name == "id"));
        assert!(response.iter().any(|field| field.name == "id"));
        assert!(!response.iter().any(|field| field.name == "password"));
        assert!(response.iter().any(|field| field.name == "createdBy"));
        let title = response.iter().find(|field| field.name == "title").unwrap();
        assert_eq!(title.description.as_deref(), Some("Buyer-facing title."));

        let search = api
            .operations
            .iter()
            .find(|operation| operation.method_name == "search")
            .unwrap();
        assert!(
            search
                .parameters
                .iter()
                .any(|parameter| parameter.name == "q")
        );
        assert!(
            search
                .parameters
                .iter()
                .any(|parameter| parameter.name == "addresses[0].city")
        );
        assert!(
            !search
                .parameters
                .iter()
                .any(|parameter| parameter.name == "title" || parameter.name == "user")
        );
        assert!(
            matches!(search.response.as_ref(), Some(Schema::Inline(inline)) if matches!(inline.body, SchemaBody::Object { .. }))
        );
        assert!(
            api.warnings
                .iter()
                .any(|warning| warning.contains("Spring Data `Page`")),
            "{:?}",
            api.warnings
        );

        let upload = api
            .operations
            .iter()
            .find(|operation| operation.method_name == "upload")
            .unwrap();
        assert_eq!(upload.body_content, "multipart/form-data");
        let download = api
            .operations
            .iter()
            .find(|operation| operation.method_name == "download")
            .unwrap();
        assert_eq!(download.response_content, "application/octet-stream");
        let events = api
            .operations
            .iter()
            .find(|operation| operation.method_name == "events")
            .unwrap();
        assert_eq!(events.response_content, "text/event-stream");
        assert!(events.response.is_none());
        let raw = api
            .operations
            .iter()
            .find(|operation| operation.method_name == "raw")
            .unwrap();
        let Schema::Inline(raw_schema) = raw.response.as_ref().unwrap() else {
            panic!("raw");
        };
        assert_eq!(raw_schema.constraints.format.as_deref(), Some("byte"));
        let current = api
            .operations
            .iter()
            .find(|operation| operation.method_name == "current")
            .unwrap();
        assert!(
            current
                .parameters
                .iter()
                .any(|parameter| parameter.name == "sid" && parameter.location == ParamIn::Cookie)
        );

        let document = crate::export::openapi_json(&api);
        let parsed: serde_json::Value = serde_json::from_str(&document).unwrap();
        assert!(parsed["info"]["x-easyapi-diagnostics"].is_array());
        assert!(
            parsed["paths"]["/api/orders/file"]["post"]["requestBody"]["content"]
                .get("multipart/form-data")
                .is_some(),
            "{document}"
        );
        assert!(
            parsed["paths"]["/api/orders/events"]["get"]["responses"]["200"]["content"]
                .get("text/event-stream")
                .is_some(),
            "{document}"
        );
    }

    #[test]
    fn an_implemented_interface_keeps_its_mapping() {
        let api = analyze_fixture("HookController.java", Some((13, 6)));
        assert_eq!(
            api.operations
                .iter()
                .flat_map(|operation| operation.urls.clone())
                .collect::<Vec<_>>(),
            vec!["POST /hooks/ping".to_owned()]
        );
    }

    #[test]
    fn a_lower_bounded_wildcard_stays_unresolved() {
        let source =
            "package shop;\nclass Box<T> { private java.util.List<? super String> values; }\n";
        let api = analyze(
            "/Box.java",
            source,
            Some((1, 0)),
            &Config::default(),
            &mut |_| Vec::new(),
        )
        .unwrap();
        let fields = inline_object(&api, "Box");
        let Schema::Inline(item) = &fields[0].schema else {
            panic!("list");
        };
        let SchemaBody::Array(inner) = &item.body else {
            panic!("array {:?}", item.body);
        };
        assert!(
            matches!(inner.as_ref(), Schema::Inline(inline) if matches!(inline.body, SchemaBody::Unresolved(_))),
            "{inner:?}"
        );
        assert!(
            api.warnings
                .iter()
                .any(|warning| warning.contains("? super String")),
            "{:?}",
            api.warnings
        );
    }

    #[test]
    fn class_media_types_apply_until_the_method_names_its_own() {
        let inherited = analyze_source(
            "\
package shop;
@org.springframework.web.bind.annotation.RestController
@org.springframework.web.bind.annotation.RequestMapping(path=\"/orders\", produces=\"application/xml\", consumes=\"application/xml\")
class OrdersController {
    @org.springframework.web.bind.annotation.PostMapping(\"/create\")
    String create(@org.springframework.web.bind.annotation.RequestBody String body) { return body; }
}
",
            (5, 11),
        );
        let operation = &inherited.operations[0];
        assert_eq!(operation.response_content, "application/xml");
        assert_eq!(operation.body_content, "application/xml");

        let replaced = analyze_source(
            "\
package shop;
@org.springframework.web.bind.annotation.RestController
@org.springframework.web.bind.annotation.RequestMapping(path=\"/orders\", produces=\"application/xml\")
class OrdersController {
    @org.springframework.web.bind.annotation.GetMapping(path=\"/create\", produces=\"text/plain\")
    String create() { return \"ok\"; }
}
",
            (5, 11),
        );
        assert_eq!(replaced.operations[0].response_content, "text/plain");
    }

    #[test]
    fn stacked_spring_mappings_keep_the_first_and_request_conditions_are_warned() {
        let api = analyze_source(
            "\
package shop;
@org.springframework.web.bind.annotation.RestController
@org.springframework.web.bind.annotation.RequestMapping(path=\"/orders\", params=\"kind\")
class OrdersController {
    @org.springframework.web.bind.annotation.GetMapping(\"/create\")
    @org.springframework.web.bind.annotation.PostMapping(\"/remove\")
    String create() { return \"ok\"; }
}
",
            (6, 11),
        );
        assert_eq!(
            api.operations[0].urls,
            vec!["GET /orders/create".to_owned()]
        );
        assert!(
            api.warnings
                .iter()
                .any(|warning| warning.contains("ignores PostMapping")),
            "{:?}",
            api.warnings
        );
        assert!(
            api.operations[0].parameters.iter().any(|parameter| {
                parameter.name == "kind" && parameter.location == ParamIn::Query
            }),
            "{:?}",
            api.operations[0].parameters
        );

        // Spring 6.2.8 keeps @RequestMapping over composed shortcuts on the same element.
        let prefer = analyze_source(
            "\
package shop;
@org.springframework.web.bind.annotation.RestController
class PreferRequestMapping {
    @org.springframework.web.bind.annotation.GetMapping(\"/x\")
    @org.springframework.web.bind.annotation.RequestMapping(path=\"/y\", consumes=\"application/xml\", produces=\"text/plain\")
    String both(@org.springframework.web.bind.annotation.RequestBody String body) { return body; }
}
",
            (5, 11),
        );
        assert_eq!(prefer.operations[0].urls, vec!["* /y".to_owned()]);
        assert_eq!(prefer.operations[0].body_content, "application/xml");
        assert_eq!(prefer.operations[0].response_content, "text/plain");
        assert!(
            prefer
                .warnings
                .iter()
                .any(|warning| warning.contains("ignores GetMapping")),
            "{:?}",
            prefer.warnings
        );
    }

    #[test]
    fn version_cors_matrix_and_alias_for_media_are_exported() {
        let versioned = analyze_source(
            "\
package shop;
@org.springframework.web.bind.annotation.RestController
class Versioned {
    @org.springframework.web.bind.annotation.GetMapping(path=\"/items\", version=\"1.0\")
    String list() { return \"ok\"; }
}
",
            (4, 11),
        );
        assert_eq!(versioned.operations[0].api_versions, vec!["1.0".to_owned()]);
        assert!(
            versioned.operations[0]
                .parameters
                .iter()
                .any(|parameter| parameter.name == "API-Version"),
            "{:?}",
            versioned.operations[0].parameters
        );

        let cors = analyze_source(
            "\
package shop;
@org.springframework.web.bind.annotation.RestController
@org.springframework.web.bind.annotation.CrossOrigin(origins=\"https://app.example\", allowCredentials=\"true\")
class CorsController {
    @org.springframework.web.bind.annotation.GetMapping(\"/ping\")
    String ping() { return \"ok\"; }
}
",
            (5, 11),
        );
        let policy = cors.operations[0].cors.as_ref().expect("cors");
        assert_eq!(policy.origins, vec!["https://app.example".to_owned()]);
        assert_eq!(policy.credentials, Some(true));

        let matrix = analyze_source(
            "\
package shop;
@org.springframework.web.bind.annotation.RestController
class MatrixController {
    @org.springframework.web.bind.annotation.GetMapping(\"/pets/{petId}\")
    String one(
        @org.springframework.web.bind.annotation.PathVariable String petId,
        @org.springframework.web.bind.annotation.MatrixVariable int q
    ) { return petId; }
}
",
            (5, 11),
        );
        let matrix_param = matrix.operations[0]
            .parameters
            .iter()
            .find(|parameter| parameter.name == "q")
            .expect("matrix");
        assert_eq!(matrix_param.style.as_deref(), Some("matrix"));

        let media = analyze_source(
            "\
package shop;
import java.lang.annotation.*;
@Target(ElementType.METHOD)
@Retention(RetentionPolicy.RUNTIME)
@org.springframework.web.bind.annotation.RequestMapping(method = org.springframework.web.bind.annotation.RequestMethod.POST)
@interface JsonPost {
    @org.springframework.core.annotation.AliasFor(annotation = org.springframework.web.bind.annotation.RequestMapping.class, attribute = \"path\")
    String uri() default \"\";
    @org.springframework.core.annotation.AliasFor(annotation = org.springframework.web.bind.annotation.RequestMapping.class, attribute = \"consumes\")
    String[] contentType() default {};
    @org.springframework.core.annotation.AliasFor(annotation = org.springframework.web.bind.annotation.RequestMapping.class, attribute = \"produces\")
    String[] accept() default {};
}
@org.springframework.web.bind.annotation.RestController
class MediaAlias {
    @JsonPost(uri=\"/echo\", contentType=\"application/xml\", accept=\"text/plain\")
    String echo(@org.springframework.web.bind.annotation.RequestBody String body) { return body; }
}
",
            (16, 11),
        );
        assert_eq!(media.operations[0].urls, vec!["POST /echo".to_owned()]);
        assert_eq!(media.operations[0].body_content, "application/xml");
        assert_eq!(media.operations[0].response_content, "text/plain");
    }

    #[test]
    fn alias_for_response_status_view_and_request_param_map_are_supported() {
        let aliased = analyze_source(
            "\
package shop;
import java.lang.annotation.*;
@Target(ElementType.METHOD)
@Retention(RetentionPolicy.RUNTIME)
@org.springframework.web.bind.annotation.RequestMapping(method = org.springframework.web.bind.annotation.RequestMethod.GET)
@interface GetJson {
    @org.springframework.core.annotation.AliasFor(annotation = org.springframework.web.bind.annotation.RequestMapping.class, attribute = \"path\")
    String uri() default \"\";
}
@org.springframework.web.bind.annotation.RestController
class AliasController {
    @GetJson(uri = \"/books\")
    String list() { return \"ok\"; }
}
",
            (14, 11),
        );
        assert_eq!(aliased.operations[0].urls, vec!["GET /books".to_owned()]);

        let created = analyze_source(
            "\
package shop;
@org.springframework.web.bind.annotation.RestController
class CreatedController {
    @org.springframework.web.bind.annotation.PostMapping(\"/items\")
    @org.springframework.web.bind.annotation.ResponseStatus(org.springframework.http.HttpStatus.CREATED)
    String create() { return \"ok\"; }
}
",
            (5, 11),
        );
        assert_eq!(created.operations[0].response_status, 201);

        let view = analyze_source(
            "\
package shop;
@org.springframework.stereotype.Controller
@org.springframework.web.bind.annotation.RequestMapping(\"/mvc\")
class PageController {
    @org.springframework.web.bind.annotation.GetMapping(\"/page\")
    String page() { return \"page\"; }
}
",
            (5, 11),
        );
        assert!(
            view.operations[0].response.is_none(),
            "{:?}",
            view.operations[0]
        );
        assert!(
            view.warnings
                .iter()
                .any(|warning| warning.contains("view name")),
            "{:?}",
            view.warnings
        );

        let map_params = analyze_source(
            "\
package shop;
@org.springframework.web.bind.annotation.RestController
class MapController {
    @org.springframework.web.bind.annotation.GetMapping(\"/search\")
    String search(@org.springframework.web.bind.annotation.RequestParam java.util.Map<String, String> all) {
        return \"ok\";
    }
}
",
            (4, 11),
        );
        let parameter = &map_params.operations[0].parameters[0];
        assert_eq!(parameter.name, "all");
        assert_eq!(parameter.location, ParamIn::Query);
        assert!(matches!(
            &parameter.schema,
            Schema::Inline(inline) if matches!(inline.body, SchemaBody::Map(_))
        ));
    }

    #[test]
    fn unequal_request_mapping_value_and_path_are_rejected() {
        let error = analyze(
            "/Bad.java",
            "\
package shop;
@org.springframework.web.bind.annotation.RestController
class Bad {
    @org.springframework.web.bind.annotation.RequestMapping(value=\"/a\", path=\"/b\")
    String bad() { return \"ok\"; }
}
",
            Some((4, 11)),
            &Config::default(),
            &mut |_| Vec::new(),
        )
        .expect_err("unequal value/path must fail");
        assert!(
            error.contains("`value` and `path` differ") || error.contains("@AliasFor"),
            "{error}"
        );
    }

    #[test]
    fn path_variable_name_mismatch_and_multi_consumes_are_warned() {
        let mismatch = analyze_source(
            "\
package shop;
@org.springframework.web.bind.annotation.RestController
@org.springframework.web.bind.annotation.RequestMapping(\"/users\")
class Users {
    @org.springframework.web.bind.annotation.GetMapping(\"/{id}\")
    String one(@org.springframework.web.bind.annotation.PathVariable(\"userId\") String userId) {
        return userId;
    }
}
",
            (5, 11),
        );
        assert!(
            mismatch
                .warnings
                .iter()
                .any(|warning| warning.contains("@PathVariable(\"userId\")")
                    && warning.contains("does not match")),
            "{:?}",
            mismatch.warnings
        );
        assert_eq!(
            mismatch.operations[0]
                .parameters
                .iter()
                .filter(|parameter| parameter.location == ParamIn::Path)
                .map(|parameter| parameter.name.as_str())
                .collect::<Vec<_>>(),
            vec!["id"],
            "{:?}",
            mismatch.operations[0].parameters
        );

        let multi = analyze_source(
            "\
package shop;
@org.springframework.web.bind.annotation.RestController
@org.springframework.web.bind.annotation.RequestMapping(path=\"/mc\", consumes={\"application/xml\", \"application/json\"})
class Multi {
    @org.springframework.web.bind.annotation.PostMapping(\"/all\")
    String all(@org.springframework.web.bind.annotation.RequestBody String body) { return body; }
}
",
            (5, 11),
        );
        assert_eq!(multi.operations[0].body_content, "application/xml");
        assert!(
            multi
                .warnings
                .iter()
                .any(|warning| warning.contains("multiple consumes")),
            "{:?}",
            multi.warnings
        );

        let headers = analyze_source(
            "\
package shop;
@org.springframework.web.bind.annotation.RestController
@org.springframework.web.bind.annotation.RequestMapping(path=\"/both\", headers={\"Content-Type=application/xml\", \"Accept=text/plain\"})
class Both {
    @org.springframework.web.bind.annotation.PostMapping(\"/x\")
    String x(@org.springframework.web.bind.annotation.RequestBody String body) { return body; }
}
",
            (5, 11),
        );
        assert_eq!(headers.operations[0].body_content, "application/xml");
        assert_eq!(headers.operations[0].response_content, "text/plain");
        assert!(
            !headers
                .warnings
                .iter()
                .any(|warning| warning.contains("`headers`")),
            "{:?}",
            headers.warnings
        );
    }

    #[test]
    fn unmapped_override_inherits_interface_spring_mapping() {
        let api = analyze_source(
            "\
package shop;
@org.springframework.web.bind.annotation.RequestMapping(\"/iface\")
interface ItemApi {
    @org.springframework.web.bind.annotation.GetMapping(\"/items\")
    String items();
}
@org.springframework.web.bind.annotation.RestController
class ItemsController implements ItemApi {
    @Override
    public String items() { return \"ok\"; }
}
",
            (8, 6),
        );
        assert_eq!(api.operations[0].urls, vec!["GET /iface/items".to_owned()]);
    }

    #[test]
    fn inherited_class_media_and_unresolved_placeholders_stay_visible() {
        let implemented = analyze_source(
            "\
package shop;
@org.springframework.web.bind.annotation.RequestMapping(path=\"/api\", produces=\"application/xml\")
interface ItemApi {
    @org.springframework.web.bind.annotation.GetMapping(\"/items\")
    String items();
}
@org.springframework.web.bind.annotation.RestController
class ItemsController implements ItemApi {
}
",
            (7, 6),
        );
        assert_eq!(
            implemented.operations[0].urls,
            vec!["GET /api/items".to_owned()]
        );
        assert_eq!(
            implemented.operations[0].response_content,
            "application/xml"
        );

        let own_media = analyze_source(
            "\
package shop;
@org.springframework.web.bind.annotation.RequestMapping(path=\"/api\", produces=\"application/xml\", consumes=\"application/xml\")
class Base {}
@org.springframework.web.bind.annotation.RestController
@jakarta.ws.rs.Produces(\"text/plain\")
@jakarta.ws.rs.Consumes(\"text/plain\")
class Child extends Base {
    @org.springframework.web.bind.annotation.PostMapping(\"/x\")
    String x(@org.springframework.web.bind.annotation.RequestBody String body) { return body; }
}
",
            (8, 11),
        );
        assert_eq!(own_media.operations[0].urls, vec!["POST /api/x".to_owned()]);
        assert_eq!(own_media.operations[0].response_content, "text/plain");
        assert_eq!(own_media.operations[0].body_content, "text/plain");

        let placeholder = analyze_source(
            "\
package shop;
@org.springframework.web.bind.annotation.RestController
class C {
    @org.springframework.web.bind.annotation.GetMapping(\"/${api.prefix}/users\")
    String list() { return \"ok\"; }
}
",
            (4, 11),
        );
        assert_eq!(
            placeholder.operations[0].paths,
            vec!["/${api.prefix}/users".to_owned()]
        );
        assert!(
            placeholder
                .warnings
                .iter()
                .any(|warning| warning.contains("property placeholder")),
            "{:?}",
            placeholder.warnings
        );

        let mut config = Config::default();
        config
            .placeholders
            .insert("api.prefix".into(), "/api/v1".into());
        let resolved = analyze(
            "/Resolved.java",
            "\
package shop;
@org.springframework.web.bind.annotation.RestController
class C {
    @org.springframework.web.bind.annotation.GetMapping(\"${api.prefix}/users\")
    String list() { return \"ok\"; }
}
",
            Some((4, 11)),
            &config,
            &mut |_| Vec::new(),
        )
        .unwrap();
        assert_eq!(
            resolved.operations[0].paths,
            vec!["/api/v1/users".to_owned()]
        );
        assert!(
            !resolved
                .warnings
                .iter()
                .any(|warning| warning.contains("property placeholder")),
            "{:?}",
            resolved.warnings
        );

        let error = analyze(
            "/OrdersController.java",
            "\
package shop;
@org.springframework.web.bind.annotation.RestController
@org.springframework.web.bind.annotation.RequestMapping(\"/*.html\")
class OrdersController {
    @org.springframework.web.bind.annotation.GetMapping(\"/other/hotel.html\")
    String page() { return \"ok\"; }
}
",
            Some((5, 11)),
            &Config::default(),
            &mut |_| Vec::new(),
        )
        .unwrap_err();
        assert!(error.contains("cannot combine patterns"), "{error}");
    }

    #[test]
    fn a_method_header_condition_is_exported_without_changing_the_verb() {
        let api = analyze_source(
            "\
package shop;
@org.springframework.web.bind.annotation.RestController
class OrdersController {
    @org.springframework.web.bind.annotation.GetMapping(path=\"/orders\", headers=\"X-Tenant\")
    String list() { return \"ok\"; }
}
",
            (4, 11),
        );
        assert_eq!(api.operations[0].urls, vec!["GET /orders".to_owned()]);
        assert!(
            api.operations[0].parameters.iter().any(|parameter| {
                parameter.name == "X-Tenant" && parameter.location == ParamIn::Header
            }),
            "{:?}",
            api.operations[0].parameters
        );
    }

    #[test]
    fn templates_optionals_entities_and_overloads_keep_the_contract() {
        let api = analyze_source(
            "\
package shop;
@org.springframework.web.bind.annotation.RestController
class OrdersController {
    @org.springframework.web.bind.annotation.GetMapping(\"/orders/{id:[0-9]+}/files/{*path}\")
    String one(@org.springframework.web.bind.annotation.PathVariable long id) { return \"ok\"; }
    @org.springframework.web.bind.annotation.GetMapping(\"/search\")
    String search(@org.springframework.web.bind.annotation.RequestParam java.util.Optional<String> q, org.springframework.http.HttpHeaders headers, org.springframework.http.HttpMethod verb) { return \"ok\"; }
    @org.springframework.web.bind.annotation.PostMapping(\"/draft\")
    String draft(@org.springframework.web.bind.annotation.RequestBody(required = false) String body) { return body; }
    @org.springframework.web.bind.annotation.PostMapping(\"/entity\")
    String entity(org.springframework.http.HttpEntity<String> entity) { return \"ok\"; }
}
",
            (2, 6),
        );
        let one = operation(&api, "one");
        assert_eq!(one.paths, vec!["/orders/{id}/files/{path}".to_owned()]);
        let id = one
            .parameters
            .iter()
            .find(|parameter| parameter.name == "id")
            .unwrap();
        let Schema::Inline(id_schema) = &id.schema else {
            panic!("id schema");
        };
        assert_eq!(id_schema.constraints.pattern.as_deref(), Some("[0-9]+"));
        let path = one
            .parameters
            .iter()
            .find(|parameter| parameter.name == "path")
            .unwrap();
        assert!(
            path.description.contains("remainder"),
            "{}",
            path.description
        );
        assert!(
            !one.parameters
                .iter()
                .any(|parameter| parameter.name.contains(':') || parameter.name.contains('*')),
            "{:?}",
            one.parameters
        );

        let search = operation(&api, "search");
        assert_eq!(search.parameters.len(), 1, "{:?}", search.parameters);
        assert_eq!(search.parameters[0].name, "q");
        assert!(!search.parameters[0].required);
        assert!(search.body.is_none());

        let draft = operation(&api, "draft");
        assert!(draft.body.is_some());
        assert!(!draft.body_required);
        let entity = operation(&api, "entity");
        assert!(entity.body.is_some());
        assert!(entity.body_required);
        assert!(
            entity
                .parameters
                .iter()
                .all(|parameter| parameter.name != "entity"),
            "{:?}",
            entity.parameters
        );

        let document = crate::export::openapi_json(&api);
        let parsed: serde_json::Value = serde_json::from_str(&document).unwrap();
        assert!(
            parsed["paths"]
                .get("/orders/{id:[0-9]+}/files/{*path}")
                .is_none()
        );
        assert_eq!(
            parsed["paths"]["/orders/{id}/files/{path}"]["get"]["parameters"][0]["schema"]["pattern"],
            "[0-9]+"
        );
        assert_eq!(
            parsed["paths"]["/draft"]["post"]["requestBody"]["required"],
            false
        );

        let inherited = analyze_source(
            "\
package shop;
interface ItemApi {
    @org.springframework.web.bind.annotation.GetMapping(\"/items\")
    String list();
    @org.springframework.web.bind.annotation.GetMapping(\"/items/{id}\")
    String list(@org.springframework.web.bind.annotation.PathVariable String id);
}
@org.springframework.web.bind.annotation.RestController
class ItemsController implements ItemApi {
    public String list(String id) { return id; }
}
",
            (8, 6),
        );
        let mut urls: Vec<_> = inherited
            .operations
            .iter()
            .flat_map(|operation| operation.urls.clone())
            .collect();
        urls.sort();
        // Unmapped `list(String)` still inherits `/items/{id}` from the interface;
        // the no-arg `list()` stays as a separate inherited handler.
        assert_eq!(
            urls,
            vec!["GET /items".to_owned(), "GET /items/{id}".to_owned()],
            "{urls:?}"
        );
    }

    fn operation<'a>(api: &'a ApiFile, name: &str) -> &'a Operation {
        api.operations
            .iter()
            .find(|operation| operation.method_name == name)
            .unwrap_or_else(|| {
                panic!(
                    "missing {name}: {:?}",
                    api.operations
                        .iter()
                        .map(|operation| operation.method_name.clone())
                        .collect::<Vec<_>>()
                )
            })
    }

    #[test]
    fn a_catch_all_class_path_does_not_keep_the_wildcard_in_the_url() {
        let api = analyze_source(
            "\
package shop;
@org.springframework.web.bind.annotation.RestController
@org.springframework.web.bind.annotation.RequestMapping(\"/api/**\")
class OrdersController {
    @org.springframework.web.bind.annotation.GetMapping(\"/orders/{id}\")
    String one() { return \"ok\"; }
}
",
            (5, 11),
        );
        assert_eq!(
            api.operations[0].urls,
            vec!["GET /api/orders/{id}".to_owned()]
        );
        assert!(api.warnings.is_empty(), "{:?}", api.warnings);
    }

    fn analyze_source(source: &str, caret: (u32, u32)) -> ApiFile {
        analyze(
            "/OrdersController.java",
            source,
            Some(caret),
            &Config::default(),
            &mut |_| Vec::new(),
        )
        .unwrap_or_else(|err| panic!("{err}"))
    }

    fn analyze_fixture(file: &str, caret: Option<(u32, u32)>) -> ApiFile {
        let dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/parse");
        let mut files = Vec::new();
        for entry in std::fs::read_dir(&dir).unwrap() {
            let path = entry.unwrap().path();
            if path.extension().and_then(|ext| ext.to_str()) != Some("java") {
                continue;
            }
            files.push((
                path.file_name().unwrap().to_string_lossy().to_string(),
                std::fs::read_to_string(&path).unwrap(),
            ));
        }
        let source = files
            .iter()
            .find(|(name, _)| name == file)
            .unwrap_or_else(|| panic!("missing {file}"))
            .1
            .clone();
        analyze(
            &format!("/{file}"),
            &source,
            caret,
            &Config::default(),
            &mut |name| {
                files
                    .iter()
                    .filter(|(file, _)| file == &format!("{name}.java"))
                    .map(|(file, text)| (file.clone(), text.clone()))
                    .collect()
            },
        )
        .unwrap_or_else(|err| panic!("{file}: {err}"))
    }

    fn inline_object<'a>(api: &'a ApiFile, name: &str) -> &'a [Field] {
        let Schema::Inline(inline) = api
            .schemas
            .get(name)
            .unwrap_or_else(|| panic!("missing {name}"))
        else {
            panic!("{name} is not inline");
        };
        let SchemaBody::Object { fields } = &inline.body else {
            panic!("{name} is not an object");
        };
        fields
    }
}

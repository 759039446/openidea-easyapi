//! Java syntax for the method at the caret and the types it names.
//!
//! Tree-sitter Java builds the tree. Positions match the editor: 0-based lines
//! and UTF-16 columns. Types in other files are read on demand.

mod cursor;
mod doc;
mod parse;

pub use doc::{EndpointScanner, analyze};

use crate::spring;

pub(crate) use cursor::{offset, position};

/// `method` for a mapped method, `type` for a controller or client, `dto` for a data type, `file` otherwise.
pub fn classify(source: &str, line: u32, column: u32) -> &'static str {
    let Ok(tree) = parse::parse_tree(source) else {
        return "file";
    };
    let Some(byte) = cursor::offset(source, line, column) else {
        return "file";
    };
    let root = tree.root_node();
    if let Some(method) = parse::method_at(root, byte, source)
        && method_is_endpoint(method, source)
    {
        return "method";
    }
    let node = parse::method_at(root, byte, source).or_else(|| innermost_type(root, byte));
    let Some(node) = node else {
        return "file";
    };
    let Some(ty) =
        parse::enclosing_type(node).or(parse::TYPE_KINDS.contains(&node.kind()).then_some(node))
    else {
        return "file";
    };
    if type_is_endpoint(ty, source) {
        "type"
    } else {
        "dto"
    }
}

fn method_is_endpoint(method: tree_sitter::Node, source: &str) -> bool {
    parse::annotations(method).into_iter().any(|annotation| {
        spring::mapping_spec(&parse::annotation_name(annotation, source)).is_some()
    })
}

fn type_is_endpoint(node: tree_sitter::Node, source: &str) -> bool {
    parse::annotations(node).into_iter().any(|annotation| {
        let name = parse::annotation_name(annotation, source);
        spring::is_controller_stereotype(&name)
            || spring::mapping_spec(&name).is_some()
            || name == "FeignClient"
    })
}

fn innermost_type<'a>(node: tree_sitter::Node<'a>, byte: usize) -> Option<tree_sitter::Node<'a>> {
    for (_, child) in parse::children(node) {
        if byte >= child.start_byte()
            && byte < child.end_byte()
            && let Some(found) = innermost_type(child, byte)
        {
            return Some(found);
        }
    }
    (parse::TYPE_KINDS.contains(&node.kind())
        && byte >= node.start_byte()
        && byte < node.end_byte())
    .then_some(node)
}

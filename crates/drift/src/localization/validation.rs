use std::collections::{BTreeMap, BTreeSet};

use fluent_bundle::{FluentArgs, FluentResource, concurrent::FluentBundle};
use fluent_syntax::ast;
use unic_langid::LanguageIdentifier;

pub type Bundle = FluentBundle<FluentResource>;
pub type Messages<'a> = BTreeMap<&'a str, BTreeSet<&'a str>>;

pub fn parse(mut source: String) -> Result<FluentResource, String> {
    if source.starts_with('\u{feff}') {
        source.drain(..'\u{feff}'.len_utf8());
    }
    FluentResource::try_new(source).map_err(|(_, errors)| format!("{errors:?}"))
}

pub fn prepare(
    tag: LanguageIdentifier,
    resource: FluentResource,
    expected: &Messages<'_>,
) -> Result<(Bundle, Box<[String]>), String> {
    let translated = messages(&resource)?;
    for (id, args) in expected {
        match translated.get(id) {
            None => return Err(format!("missing message {id}")),
            Some(found) if found != args => {
                return Err(format!("{id} requires {args:?}, found {found:?}"));
            }
            _ => {}
        }
    }
    if let Some(id) = translated.keys().find(|id| !expected.contains_key(*id)) {
        return Err(format!("unknown message {id}"));
    }

    let mut bundle = Bundle::new_concurrent(vec![tag]);
    bundle
        .add_resource(resource)
        .map_err(|errors| format!("{errors:?}"))?;
    let mut labels = Vec::new();
    for (id, variables) in expected {
        let pattern = bundle
            .get_message(id)
            .and_then(|message| message.value())
            .expect("validated message value");
        let mut errors = Vec::new();
        if variables.is_empty() {
            labels.push(
                bundle
                    .format_pattern(pattern, None, &mut errors)
                    .into_owned(),
            );
        } else {
            for count in [0, 1, 2, 5, 11, 100] {
                let args: FluentArgs = variables.iter().map(|&arg| (arg, count)).collect();
                let _ = bundle.format_pattern(pattern, Some(&args), &mut errors);
            }
        }
        if !errors.is_empty() {
            return Err(format!("{id}: {errors:?}"));
        }
    }
    Ok((bundle, labels.into_boxed_slice()))
}

pub fn messages(resource: &FluentResource) -> Result<Messages<'_>, String> {
    let mut messages = BTreeMap::new();
    let mut terms = BTreeSet::new();
    for entry in resource.entries() {
        match entry {
            ast::Entry::Message(message) => {
                let id = message.id.name;
                let pattern = message
                    .value
                    .as_ref()
                    .ok_or_else(|| format!("{id} has no value"))?;
                let mut args = BTreeSet::new();
                pattern_args(pattern, &mut args);
                if messages.insert(id, args).is_some() {
                    return Err(format!("duplicate message {id}"));
                }
            }
            ast::Entry::Term(term) if !terms.insert(term.id.name) => {
                return Err(format!("duplicate term {}", term.id.name));
            }
            _ => {}
        }
    }
    Ok(messages)
}

fn pattern_args<'a>(pattern: &ast::Pattern<&'a str>, args: &mut BTreeSet<&'a str>) {
    for element in &pattern.elements {
        if let ast::PatternElement::Placeable { expression } = element {
            expression_args(expression, args);
        }
    }
}

fn expression_args<'a>(expression: &ast::Expression<&'a str>, args: &mut BTreeSet<&'a str>) {
    match expression {
        ast::Expression::Inline(inline) => inline_args(inline, args),
        ast::Expression::Select { selector, variants } => {
            inline_args(selector, args);
            for variant in variants {
                pattern_args(&variant.value, args);
            }
        }
    }
}

fn inline_args<'a>(expression: &ast::InlineExpression<&'a str>, args: &mut BTreeSet<&'a str>) {
    match expression {
        ast::InlineExpression::VariableReference { id } => {
            args.insert(id.name);
        }
        ast::InlineExpression::Placeable { expression } => expression_args(expression, args),
        ast::InlineExpression::FunctionReference { arguments, .. }
        | ast::InlineExpression::TermReference {
            arguments: Some(arguments),
            ..
        } => {
            for value in arguments
                .positional
                .iter()
                .chain(arguments.named.iter().map(|arg| &arg.value))
            {
                inline_args(value, args);
            }
        }
        _ => {}
    }
}

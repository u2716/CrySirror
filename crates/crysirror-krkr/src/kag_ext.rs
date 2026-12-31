//! Native ExtKAGParser object/value policy; scenario execution stays in the
//! first-class KAG VM and all rendering/storage remain CrySirror services.
use super::*;

fn member(rt: &Rt, h: ObjectHandle, key: &str) -> Result<ObjectHandle> {
    rt.object_member(h, key)
        .object_handle()
        .ok_or_else(|| error(format!("ExtKAGParser {key} dictionary missing")))
}
pub(super) fn attrs(rt: &Rt, h: ObjectHandle) -> Result<Vec<Attribute>> {
    attributes(rt.object_members(h), false)
}

pub(super) fn read_pairs(rt: &Rt, h: ObjectHandle) -> Result<Vec<(String, Variant)>> {
    let values = rt.array_elements(h).ok_or_else(|| error("KAG parameter pair list must be Array"))?;
    if values.len() > 8192 || values.len() % 2 != 0 {
        return Err(error("KAG parameter pair list bounds"));
    }
    values.chunks_exact(2)
        .map(|pair| Ok((pair[0].to_tjs_string()?, pair[1].clone())))
        .collect()
}

pub(super) fn pair_array(rt: &mut Rt, pairs: Vec<(String, Variant)>) -> ObjectHandle {
    rt.alloc_array_object(pairs.into_iter()
        .flat_map(|(name, value)| [Variant::String(name), value]).collect())
}

pub(super) fn attributes(pairs: Vec<(String, Variant)>, macro_refs: bool) -> Result<Vec<Attribute>> {
    pairs
        .into_iter()
        .map(|(name, value)| {
            let value = match value {
                Variant::Void => AttributeValue::Void,
                value => {
                    let text = value.to_tjs_string()?;
                    match text.as_bytes().first().filter(|_| macro_refs) {
                        Some(b'&') => AttributeValue::Expression(text[1..].to_owned()),
                        Some(b'%') if text.len() > 1 => AttributeValue::MacroArgument(text[1..].to_owned()),
                        _ => AttributeValue::Literal(text),
                    }
                }
            };
            Ok(Attribute::named(name, value))
        })
        .collect()
}

fn macro_attributes(rt: &Rt, h: ObjectHandle, ordered_pairs: bool) -> Result<Vec<Attribute>> {
    if ordered_pairs { attributes(read_pairs(rt, h)?, true) } else { attrs(rt, h) }
}
pub(super) fn copy_struct(rt: &mut Rt, from: ObjectHandle) -> Result<ObjectHandle> {
    let destination = rt.alloc_dictionary_object();
    let class = rt
        .global_member("Dictionary")
        .object_handle()
        .ok_or_else(|| error("Dictionary class missing"))?;
    let method = rt
        .object_member(class, "assignStruct")
        .object_handle()
        .ok_or_else(|| error("Dictionary.assignStruct missing"))?;
    rt.call_function(
        Variant::Closure(crysirror_tjs2::runtime::Closure::new(
            method,
            Some(destination),
        )),
        vec![Variant::Object(from)],
    )?;
    Ok(destination)
}
fn copy_array_struct(rt: &mut Rt, from: ObjectHandle) -> Result<ObjectHandle> {
    let destination = rt.alloc_array_object(Vec::new());
    let class = rt
        .global_member("Array")
        .object_handle()
        .ok_or_else(|| error("Array class missing"))?;
    let method = rt
        .object_member(class, "assignStruct")
        .object_handle()
        .ok_or_else(|| error("Array.assignStruct missing"))?;
    rt.call_function(
        Variant::Closure(crysirror_tjs2::runtime::Closure::new(
            method,
            Some(destination),
        )),
        vec![Variant::Object(from)],
    )?;
    Ok(destination)
}
fn copy_dict(rt: &mut Rt, from: ObjectHandle) -> ObjectHandle {
    let to = rt.alloc_dictionary_object();
    for (n, v) in rt.object_members(from) {
        rt.set_object_member(to, n, v);
    }
    to
}
/// ExtKAGParser's native operator= uses Array.assign for LocalVariables and
/// Dictionary.assign for ParamMacros, preserving contained object identities.
/// Its active MacroArgs dictionaries are separately allocated shallow copies.
pub(super) fn assign_values(
    rt: &mut Rt,
    destination: ObjectHandle,
    source: ObjectHandle,
) -> Result<()> {
    let locals = rt
        .array_elements(member(rt, source, "__kag_locals")?)
        .ok_or_else(|| error("ExtKAGParser localVariables array missing"))?
        .to_vec();
    assign_arguments(rt, destination, source)?;
    let macros = rt.object_members(member(rt, source, "__kag_pmacros")?);
    let aliases = copy_dict(rt, member(rt, source, "__kag_aliases")?);
    rt.set_object_member(destination, "__kag_aliases", Variant::Object(aliases));
    let destination_locals = member(rt, destination, "__kag_locals")?;
    rt.array_clear(destination_locals);
    for value in locals {
        rt.array_push(destination_locals, value);
    }
    let destination_macros = member(rt, destination, "__kag_pmacros")?;
    for (name, _) in rt.object_members(destination_macros) {
        rt.delete_object_member(destination_macros, &name);
    }
    for (name, value) in macros {
        rt.set_object_member(destination_macros, name, value);
    }
    Ok(())
}
/// Shallow copies of the live argument dictionaries of all macro levels.
pub(super) fn assign_arguments(
    rt: &mut Rt,
    destination: ObjectHandle,
    source: ObjectHandle,
) -> Result<()> {
    let source_args = rt
        .array_elements(member(rt, source, "__kag_arg_stack")?)
        .ok_or_else(|| error("ExtKAGParser argument stack missing"))?
        .to_vec();
    let depth = rt.object_member(source, "__kag_arg_depth").to_integer()? as usize;
    let mut arguments = Vec::new();
    for value in source_args.into_iter().take(depth + 1) {
        arguments.push(Variant::Object(copy_dict(
            rt,
            value
                .object_handle()
                .ok_or_else(|| error("ExtKAGParser macro argument dictionary missing"))?,
        )));
    }
    let params = arguments
        .last()
        .cloned()
        .ok_or_else(|| error("ExtKAGParser argument base missing"))?;
    let stack = rt.alloc_array_object(arguments);
    rt.set_object_member(destination, "__kag_arg_stack", Variant::Object(stack));
    rt.set_object_member(
        destination,
        "__kag_arg_depth",
        Variant::Integer(depth as i64),
    );
    rt.set_object_member(destination, "__kag_params", params);
    Ok(())
}
pub(super) fn initialize(rt: &mut Rt, h: ObjectHandle) {
    let base = rt.alloc_dictionary_object();
    let array = rt.alloc_array_object(vec![Variant::Object(base)]);
    rt.set_object_member(h, "__kag_locals", Variant::Object(array));
    for key in ["__kag_params", "__kag_pmacros", "__kag_aliases"] {
        let object = rt.alloc_dictionary_object();
        rt.set_object_member(h, key, Variant::Object(object));
    }
    let params = rt.object_member(h, "__kag_params");
    let stack = rt.alloc_array_object(vec![params]);
    rt.set_object_member(h, "__kag_arg_stack", Variant::Object(stack));
    rt.set_object_member(h, "__kag_arg_depth", Variant::Integer(0));
}
pub(super) fn macro_values(rt: &Rt, h: ObjectHandle) -> Result<Vec<Attribute>> {
    attrs(rt, member(rt, h, "__kag_params")?)
}
pub(super) fn reset_arguments(rt: &mut Rt, h: ObjectHandle) {
    let base = rt.alloc_dictionary_object();
    let frames = rt.alloc_array_object(vec![Variant::Object(base)]);
    rt.set_object_member(h, "__kag_arg_stack", Variant::Object(frames));
    rt.set_object_member(h, "__kag_arg_depth", Variant::Integer(0));
    rt.set_object_member(h, "__kag_params", Variant::Object(base));
    rt.delete_object_member(h, "__kag_tag_values");
}
/// `clearCallStack` drops the arguments of all macro levels. An expansion that
/// is still in progress goes on without them.
pub(super) fn drop_arguments(rt: &mut Rt, h: ObjectHandle) -> Result<()> {
    let depth = rt.object_member(h, "__kag_arg_depth").to_integer()?;
    let frames: Vec<_> = (0..=depth)
        .map(|_| Variant::Object(rt.alloc_dictionary_object()))
        .collect();
    let current = frames.last().cloned().unwrap_or(Variant::Void);
    let stack = rt.alloc_array_object(frames);
    rt.set_object_member(h, "__kag_arg_stack", Variant::Object(stack));
    rt.set_object_member(h, "__kag_params", current);
    rt.delete_object_member(h, "__kag_tag_values");
    Ok(())
}
pub(super) fn restore_arguments(rt: &mut Rt, h: ObjectHandle, p: &KagParser) -> Result<()> {
    let depth = p.macro_argument_depth();
    let current = rt
        .array_elements(member(rt, h, "__kag_arg_stack")?)
        .and_then(|frames| frames.get(depth))
        .cloned()
        .ok_or_else(|| error("ExtKAGParser pending argument checkpoint missing"))?;
    rt.set_object_member(h, "__kag_arg_depth", Variant::Integer(depth as i64));
    rt.set_object_member(h, "__kag_params", current);
    Ok(())
}
pub(super) fn prepare_tag_values(
    rt: &mut Rt,
    h: ObjectHandle,
    original: &Tag,
    resolved: &Tag,
) -> Result<()> {
    let args = member(rt, h, "__kag_params")?;
    let ex_literal = state(rt, h)?.parser.is_ex()
        && rt.object_member(h, "__kag_arg_depth").to_integer()? == 0;
    let mut overrides = std::collections::BTreeMap::new();
    for attribute in &original.attributes {
        match attribute {
            Attribute::Spread => {
                for (name, value) in rt.object_members(args) {
                    overrides.insert(name, value);
                }
            }
            Attribute::Named {
                name,
                value: AttributeValue::MacroArgument(spec),
            } if !ex_literal => {
                let (source, default) = spec
                    .split_once('|')
                    .map_or((spec.as_str(), None), |(s, d)| (s, Some(d)));
                let value = match rt.object_member(args, source) {
                    Variant::Void => default.map_or(Variant::Void, |v| Variant::String(v.into())),
                    value => value,
                };
                overrides.insert(name.clone(), value);
            }
            Attribute::Named { name, .. } => {
                overrides.remove(name);
            }
        }
    }
    let values = rt.alloc_dictionary_object();
    for (name, value) in overrides {
        if name != "tagname"
            && name != "cond"
            && resolved
                .attributes
                .iter()
                .any(|a| a.name() == Some(name.as_str()))
        {
            rt.set_object_member(values, name, value);
        }
    }
    rt.set_object_member(h, "__kag_tag_values", Variant::Object(values));
    Ok(())
}
pub(super) fn apply_tag_values(
    rt: &mut Rt,
    owner: ObjectHandle,
    destination: ObjectHandle,
) -> Result<()> {
    if let Some(values) = rt.object_member(owner, "__kag_tag_values").object_handle() {
        for (name, value) in rt.object_members(values) {
            rt.set_object_member(destination, name, value);
        }
    }
    Ok(())
}
pub(super) fn reset_locals(rt: &mut Rt, h: ObjectHandle) -> Result<()> {
    let array = member(rt, h, "__kag_locals")?;
    let base = rt.alloc_dictionary_object();
    rt.array_clear(array);
    rt.array_push(array, Variant::Object(base));
    Ok(())
}

// A cached view is valid only after a round trip through the script table.
// The table owns the child handles. Always check it before following them:
// script code can replace a child, edit it in place or reorder its members.
#[derive(Clone)]
pub(super) struct ParameterVersion {
    pub(super) table: ObjectHandle,
    content: u64,
    children: Vec<ParameterChild>,
}

#[derive(Clone)]
enum ParameterChild {
    Dictionary(ObjectHandle, (u64, u64)),
    Pairs(ObjectHandle),
}

impl ParameterVersion {
    fn matches(&self, rt: &Rt, table: ObjectHandle, parser: &KagParser) -> bool {
        if self.table != table || rt.object_member_revision(table) != Some(self.content) {
            return false;
        }
        if !parser.uses_parameter_pairs() {
            return self.children.iter().all(|child| {
                matches!(child, ParameterChild::Dictionary(id, revision)
                    if rt.object_enumeration_revision(*id) == Some(*revision))
            });
        }
        // Array elements live outside the symbol table. Ex and Exb also
        // preserve duplicate names, so compare their ordered values directly.
        let mut definitions = parser.parameter_macros();
        for child in &self.children {
            let ParameterChild::Pairs(id) = child else {
                return false;
            };
            let Some((_, attrs)) = definitions.next() else {
                return false;
            };
            if !rt.object_valid(*id) {
                return false;
            }
            let Some(values) = rt.array_elements(*id) else {
                return false;
            };
            if values.len() != 2 * attrs.len() {
                return false;
            }
            for (pair, attribute) in values.chunks_exact(2).zip(attrs) {
                let Attribute::Named { name, value } = attribute else {
                    return false;
                };
                if !matches!(&pair[0], Variant::String(key) if key == name) {
                    return false;
                }
                let same = match (&pair[1], value) {
                    (Variant::Void, AttributeValue::Void) => true,
                    (Variant::String(s), AttributeValue::Literal(v)) => s == v,
                    (Variant::String(s), AttributeValue::Expression(v)) => {
                        s.strip_prefix('&') == Some(v.as_str())
                    }
                    (Variant::String(s), AttributeValue::MacroArgument(v)) => {
                        s.strip_prefix('%') == Some(v.as_str())
                    }
                    _ => false,
                };
                if !same {
                    return false;
                }
            }
        }
        definitions.next().is_none()
    }
}

fn parameters_in_sync(
    rt: &Rt,
    owner: ObjectHandle,
    table: ObjectHandle,
    parser: &KagParser,
) -> Result<bool> {
    let prior = state(rt, owner)?;
    Ok(parser.shares_parameter_macros(&prior.parser)
        && prior
            .parameters
            .as_ref()
            .is_some_and(|v| v.matches(rt, table, parser)))
}

pub(super) fn read(rt: &Rt, h: ObjectHandle, parser: &mut KagParser) -> Result<()> {
    if !parser.is_ext_kag() {
        parser.set_macro_params(macro_values(rt, h)?);
        return Ok(());
    }
    if parser.is_exb() {
        let aliases = member(rt, h, "__kag_aliases")?;
        parser.set_attribute_aliases(rt.object_members(aliases).into_iter().filter_map(|(name,v)| {
            if let Variant::String(target) = v { Some((name, target)) } else { None }
        }).collect()).map_err(error)?;
    }
    parser.set_macro_params(attrs(rt, member(rt, h, "__kag_params")?)?);
    let macros = member(rt, h, "__kag_pmacros")?;
    if parameters_in_sync(rt, h, macros, parser)? {
        return Ok(());
    }
    read_parameter_macros(rt, macros, parser)
}

fn read_parameter_macros(rt: &Rt, macros: ObjectHandle, parser: &mut KagParser) -> Result<()> {
    let mut entries = Vec::new();
    for (n, v) in rt.object_members(macros) {
        entries.push((
            n,
            macro_attributes(
                rt,
                v.object_handle()
                    .ok_or_else(|| error("native parameter macro object missing"))?,
                parser.uses_parameter_pairs(),
            )?,
        ));
    }
    parser.set_parameter_macros(entries).map_err(error)
}
pub(super) fn publish(rt: &mut Rt, h: ObjectHandle, parser: &KagParser) -> Result<()> {
    if !parser.is_ext_kag() {
        return publish_arguments(rt, h, parser);
    }
    let locals = member(rt, h, "__kag_locals")?;
    let mut values = rt
        .array_elements(locals)
        .ok_or_else(|| error("ExtKAGParser localVariables array missing"))?
        .to_vec();
    if values.len() < parser.local_variables_depth() {
        return Err(error("ExtKAGParser native local scope was not created"));
    }
    values.truncate(parser.local_variables_depth());
    rt.array_clear(locals);
    for v in values {
        rt.array_push(locals, v);
    }
    publish_arguments(rt, h, parser)?;
    if parser.is_exb() {
        let aliases = member(rt, h, "__kag_aliases")?;
        let values: std::collections::BTreeMap<_,_> = parser.attribute_aliases().collect();
        for (name, v) in rt.object_members(aliases) {
            if matches!(v, Variant::String(_)) && !values.contains_key(name.as_str()) {
                rt.delete_object_member(aliases, &name);
            }
        }
        for (key,target) in values {
            if !matches!(rt.object_member(aliases, key), Variant::String(s) if s == target) {
                rt.set_object_member(aliases, key, Variant::String(target.to_owned()));
            }
        }
    }
    let macros = member(rt, h, "__kag_pmacros")?;
    if parameters_in_sync(rt, h, macros, parser)? {
        // KAG stores the names in sorted order. Reproduce the normal raw
        // lookups on the outer TJS dictionary, where a hit can still reorder
        // a collision chain. The child tables need no materialization.
        for (name, _) in parser.parameter_macros() {
            let _ = rt.object_member(macros, name);
        }
        return Ok(());
    }
    // A newly allocated dictionary can enumerate its attributes in a
    // different order. Observe a full read/write round trip before reuse.
    let mut children = Some(Vec::new());
    for (n, _) in rt.object_members(macros) {
        if !parser.parameter_macros().any(|(name, _)| name == n) {
            rt.delete_object_member(macros, &n);
            children = None;
        }
    }
    for (n, a) in parser.parameter_macros() {
        // A native shallow assign shares the contained dictionaries. Ordinary
        // parsing must not replace them just to publish an unchanged VM view.
        if let Some(existing) = rt.object_member(macros, n).object_handle() {
            if macro_attributes(rt, existing, parser.uses_parameter_pairs())?.as_slice() == a {
                if let Some(seen) = &mut children {
                    if parser.uses_parameter_pairs() {
                        seen.push(ParameterChild::Pairs(existing));
                    } else if let Some(revision) = rt.object_enumeration_revision(existing) {
                        seen.push(ParameterChild::Dictionary(existing, revision));
                    } else {
                        children = None;
                    }
                }
                continue;
            }
        }
        let d = if parser.uses_parameter_pairs() {
            let pairs = a.iter().filter_map(|attribute| {
                let Attribute::Named { name, value } = attribute else { return None; };
                let value = match value {
                    AttributeValue::Literal(v) => Variant::String(v.clone()),
                    AttributeValue::Expression(v) => Variant::String(format!("&{v}")),
                    AttributeValue::MacroArgument(v) => Variant::String(format!("%{v}")),
                    AttributeValue::Void => Variant::Void,
                };
                Some((name.clone(), value))
            }).collect();
            pair_array(rt, pairs)
        } else {
            dict(rt, a)?
        };
        rt.set_object_member(macros, n, Variant::Object(d));
        children = None;
    }
    let parameters = children.and_then(|children| {
        Some(ParameterVersion {
            table: macros,
            content: rt.object_member_revision(macros)?,
            children,
        })
    });
    if let Some(state) = rt.host_mut().parsers.get_mut(&h.0) {
        state.parameters = parameters;
    }
    Ok(())
}
/// Follow the macro levels of the parser: a new level gets its own dictionary,
/// a finished level gives the dictionary below back to `mp`.
fn publish_arguments(rt: &mut Rt, h: ObjectHandle, parser: &KagParser) -> Result<()> {
    let stack = member(rt, h, "__kag_arg_stack")?;
    let mut frames = rt
        .array_elements(stack)
        .ok_or_else(|| error("ExtKAGParser argument stack missing"))?
        .to_vec();
    let depth = parser.macro_argument_depth();
    let previous = rt.object_member(h, "__kag_arg_depth").to_integer()? as usize;
    if depth > previous {
        if depth != previous + 1 {
            return Err(error("ExtKAGParser unobserved macro argument push"));
        }
        let incoming = dict(rt, parser.macro_params())?;
        apply_tag_values(rt, h, incoming)?;
        if depth == frames.len() {
            frames.push(Variant::Object(incoming));
        } else {
            let destination = frames[depth]
                .object_handle()
                .ok_or_else(|| error("ExtKAGParser macro argument dictionary missing"))?;
            for (name, _) in rt.object_members(destination) {
                rt.delete_object_member(destination, &name);
            }
            for (name, value) in rt.object_members(incoming) {
                rt.set_object_member(destination, name, value);
            }
        }
    }
    let current = frames
        .get(depth)
        .cloned()
        .ok_or_else(|| error("ExtKAGParser argument base missing"))?;
    rt.array_clear(stack);
    for frame in frames {
        rt.array_push(stack, frame);
    }
    rt.set_object_member(h, "__kag_params", current);
    rt.set_object_member(h, "__kag_arg_depth", Variant::Integer(depth as i64));
    Ok(())
}
fn local(rt: &Rt, h: ObjectHandle, previous: bool) -> Result<Option<ObjectHandle>> {
    let values = rt
        .array_elements(member(rt, h, "__kag_locals")?)
        .ok_or_else(|| error("ExtKAGParser locals missing"))?;
    Ok(values
        .len()
        .checked_sub(if previous { 2 } else { 1 })
        .and_then(|i| values[i].object_handle()))
}
pub(super) fn get_local(rt: &Rt, h: ObjectHandle, name: &str) -> Result<Option<String>> {
    match rt.object_member(
        local(rt, h, false)?.ok_or_else(|| error("ExtKAGParser local variable stack empty"))?,
        name,
    ) {
        Variant::Void => Ok(None),
        v => v.to_tjs_string().map(Some),
    }
}
pub(super) fn update_locals(
    rt: &mut Rt,
    h: ObjectHandle,
    tag: &Tag,
    push: bool,
    copy: bool,
) -> Result<()> {
    let array = member(rt, h, "__kag_locals")?;
    let destination = if push {
        let d = if copy {
            copy_dict(
                rt,
                local(rt, h, false)?.ok_or_else(|| error("ExtKAGParser local stack empty"))?,
            )
        } else {
            rt.alloc_dictionary_object()
        };
        rt.array_push(array, Variant::Object(d));
        d
    } else {
        local(rt, h, false)?.ok_or_else(|| error("ExtKAGParser local stack empty"))?
    };
    let source = dict(rt, &tag.attributes)?;
    for (n, v) in rt.object_members(source) {
        rt.set_object_member(destination, n, v);
    }
    // Native CopyDicToCurrentLocalVariables includes tagname/storage/target.
    rt.set_object_member(destination, "tagname", Variant::String(tag.tagname.clone()));
    Ok(())
}
pub(super) fn install(rt: &mut Rt, c: ObjectHandle, profile: Profile) {
    for name in [
        "multiLineTagEnabled",
        "numericMacroArgumentsEnabled",
        "currentLocalVariables",
        "lf",
        "prelf",
        "localVariables",
        "localVariablesDepth",
        "whileStackDepth",
        "ifLevel",
        "attribNameMacros",
        "pmacros",
        "paramMacros",
        "enableNP",
        "fuzzyReturn",
        "returnErrorStorage",
    ] {
        if profile == Profile::Ex && !matches!(name, "multiLineTagEnabled" | "paramMacros") {
            continue;
        }
        if name == "attribNameMacros" && profile != Profile::Exb { continue; }
        rt.register_object_native_property(
            c,
            name,
            move |rt, t| {
                let h = this_of(rt, t, "ExtKAGParser")?;
                let p = &state(rt, h)?.parser;
                if !p.is_ext_kag() {
                    return Err(error("ExtKAGParser instance required"));
                }
                Ok(match name {
                    "multiLineTagEnabled" => Variant::Integer(p.multi_line_tag_enabled() as i64),
                    "numericMacroArgumentsEnabled" => {
                        Variant::Integer(p.numeric_macro_arguments_enabled() as i64)
                    }
                    "localVariablesDepth" => Variant::Integer(p.local_variables_depth() as i64),
                    "whileStackDepth" => Variant::Integer(p.while_stack_depth() as i64),
                    "ifLevel" => Variant::Integer(p.if_level() as i64),
                    "currentLocalVariables" | "lf" => Variant::self_bound(
                        local(rt, h, false)?
                            .ok_or_else(|| error("ExtKAGParser local variable stack empty"))?,
                    ),
                    "prelf" => Variant::self_bound(local(rt, h, true)?.ok_or_else(|| {
                        error("ExtKAGParser previous local variable stack underflow")
                    })?),
                    "localVariables" => Variant::Object(member(rt, h, "__kag_locals")?),
                    "attribNameMacros" if p.is_exb() => Variant::Object(member(rt, h, "__kag_aliases")?),
                    "pmacros" | "paramMacros" => Variant::Object(member(rt, h, "__kag_pmacros")?),
                    "enableNP" => Variant::Integer(p.enable_np() as i64),
                    "fuzzyReturn" => Variant::Integer(p.fuzzy_return() as i64),
                    "returnErrorStorage" => Variant::String(p.return_error_storage().to_owned()),
                    _ => return Err(error("unknown ExtKAGParser property")),
                })
            },
            move |rt, t, v| match name {
                "multiLineTagEnabled" | "numericMacroArgumentsEnabled" => operate(rt, t, |p, _| {
                    if name == "multiLineTagEnabled" {
                        p.set_multi_line_tag_enabled(v.is_truthy())?;
                    } else {
                        p.set_numeric_macro_arguments_enabled(v.is_truthy())?;
                    }
                    Ok(Variant::Void)
                })
                .map(|_| ()),
                "fuzzyReturn" => operate(rt, t, |p, _| {
                    p.set_fuzzy_return(v.is_truthy())?;
                    Ok(Variant::Void)
                })
                .map(|_| ()),
                "enableNP" => operate(rt, t, |p, _| {
                    p.set_enable_np(v.is_truthy())?;
                    Ok(Variant::Void)
                })
                .map(|_| ()),
                "returnErrorStorage" => {
                    let storage = v.to_tjs_string()?;
                    operate(rt, t, |p, _| {
                        p.set_return_error_storage(storage)?;
                        Ok(Variant::Void)
                    }).map(drop)
                }
                _ => Err(error(format!("ExtKAGParser {name} is read-only"))),
            },
        );
    }
}

/// Original dictionaries retain caller loops and macro line buffers.
pub(super) fn capture(rt: &mut Rt, owner: ObjectHandle, p: &KagParser) -> Result<Variant> {
    let value = crate::kag_save::capture(rt, p)?;
    let h = value.object_handle().unwrap();
    let d = copy_parameter_macros(rt, member(rt, owner, "__kag_pmacros")?, p)?;
    rt.set_object_member(h, "paramMacros", Variant::Object(d));
    if p.is_ex() {
        super::extended_save::augment(rt, h, owner, p)?;
        return Ok(value);
    }
    if p.is_exb() {
        let aliases = copy_dict(rt, member(rt, owner, "__kag_aliases")?);
        rt.set_object_member(h, "AttribNameMacros", Variant::Object(aliases));
        super::extended_save::augment(rt, h, owner, p)?;
        return Ok(value);
    }
    let a = copy_array_struct(rt, member(rt, owner, "__kag_locals")?)?;
    rt.set_object_member(h, "LocalVariables", Variant::Object(a));
    rt.set_object_member(h, "IgnoreCR", Variant::Integer(p.ignore_cr() as i64));
    rt.set_object_member(h, "EnableNP", Variant::Integer(p.enable_np() as i64));
    super::extended_save::augment(rt, h, owner, p)?;
    Ok(value)
}
pub(super) fn restore_values(
    rt: &mut Rt,
    owner: ObjectHandle,
    data: ObjectHandle,
    parser: &mut KagParser,
    multiline: bool,
    numeric: bool,
) -> Result<()> {
    if parser.is_ex() {
        if !rt.has_object_member(data, "paramMacros") {
            // Keep this parser's synchronized definitions, including script edits.
            return validate_classic_checkpoint(rt, data);
        }
        return restore_parameter_macros(rt, owner, data, parser);
    }
    if parser.is_exb() {
        // Exb Store capitalizes this key, while Restore also occurs with a lower-case a.
        let aliases = rt.object_member(data, "AttribNameMacros").object_handle()
            .or_else(|| rt.object_member(data, "attribNameMacros").object_handle());
        let values = aliases.map(|a| rt.object_members(a)).unwrap_or_default();
        if values.len() > 4096 { return Err(error("Exb saved alias limit")); }
        let dest = member(rt, owner, "__kag_aliases")?;
        for (key, _) in rt.object_members(dest) { rt.delete_object_member(dest, &key); }
        for (key, value) in values { rt.set_object_member(dest, key, value); }
        return restore_parameter_macros(rt, owner, data, parser);
    }
    parser.enable_ext_kag();
    parser.set_enable_np(rt.object_member(data, "EnableNP").is_truthy()).map_err(error)?;
    parser
        .set_multi_line_tag_enabled(multiline)
        .map_err(error)?;
    parser
        .set_numeric_macro_arguments_enabled(numeric)
        .map_err(error)?;
    parser.set_ignore_cr(rt.object_member(data, "IgnoreCR").is_truthy());
    let source = rt
        .object_member(data, "LocalVariables")
        .object_handle()
        .ok_or_else(|| error("ExtKAGParser original LocalVariables missing"))?;
    let values = rt
        .array_elements(source)
        .ok_or_else(|| error("ExtKAGParser LocalVariables must be array"))?
        .to_vec();
    if values.is_empty() || values.len() > 1024 || values.len() < parser.local_variables_depth() {
        return Err(error("native Ext saved local stack count mismatch"));
    }
    if values.iter().any(|value| value.object_handle().is_none()) {
        return Err(error("native local Dictionary required"));
    }
    let cloned = copy_array_struct(rt, source)?;
    let locals = rt.array_elements(cloned).unwrap().to_vec();
    let a = member(rt, owner, "__kag_locals")?;
    rt.array_clear(a);
    for local in locals.into_iter().take(parser.local_variables_depth()) {
        rt.array_push(a, local);
    }
    restore_parameter_macros(rt, owner, data, parser)
}

// wamsoft Store and Restore call Dictionary.assign. Only the outer
// dictionary is new, so script-held references to pair arrays stay live.
fn copy_parameter_macros(rt: &mut Rt, source: ObjectHandle, p: &KagParser) -> Result<ObjectHandle> {
    if p.is_ex() {
        Ok(copy_dict(rt, source))
    } else {
        copy_struct(rt, source)
    }
}

fn validate_classic_checkpoint(rt: &Rt, data: ObjectHandle) -> Result<()> {
    // Older CrySirror builds used the KAG3 store layout for wamsoft Ex.
    // Only an idle checkpoint has enough information to resume without a
    // saved parameter table. Never infer one for Ext, Exb or an active frame.
    if !matches!(rt.object_member(data, "storageName"), Variant::String(s) if !s.is_empty())
        || !matches!(rt.object_member(data, "curLabel"), Variant::String(_))
        || !matches!(rt.object_member(data, "lineBuffer"), Variant::String(s) if s.is_empty())
        || ["curLine", "curPos", "lineBufferUsing", "macroArgStackBase", "macroArgStackDepth"]
            .iter()
            .any(|key| !matches!(rt.object_member(data, key), Variant::Integer(n) if n >= 0))
        || ["AttribNameMacros", "attribNameMacros", "LocalVariables", "whileStack", "WhileStack"]
            .iter()
            .any(|key| rt.has_object_member(data, key))
    {
        return Err(error("KAGParserEx incomplete classic checkpoint"));
    }
    crate::kag_save::validate(rt, data)
}

fn restore_parameter_macros(
    rt: &mut Rt,
    owner: ObjectHandle,
    data: ObjectHandle,
    parser: &mut KagParser,
) -> Result<()> {
    let source = rt
        .object_member(data, "paramMacros")
        .object_handle()
        .ok_or_else(|| error("ExtKAGParser original paramMacros missing"))?;
    if parser.is_ex() && !rt.is_dictionary_instance(source) {
        return Err(error("KAGParserEx paramMacros must be a Dictionary"));
    }
    let copied = copy_parameter_macros(rt, source, parser)?;
    // Check all pair arrays on the staged parser before touching any
    // script-held dictionary or replacing its shared arrays.
    read_parameter_macros(rt, copied, parser)?;
    let destination = member(rt, owner, "__kag_pmacros")?;
    let pairs = rt.object_members(copied);
    replace_pairs(rt, destination, pairs);
    Ok(())
}

pub(super) fn replace_pairs(rt: &mut Rt, table: ObjectHandle, pairs: Vec<(String, Variant)>) {
    for (name, _) in rt.object_members(table) {
        rt.delete_object_member(table, &name);
    }
    for (name, value) in pairs {
        rt.set_object_member(table, name, value);
    }
}

pub(super) fn restore_saved_arguments(
    rt: &mut Rt,
    owner: ObjectHandle,
    data: ObjectHandle,
    ordered_pairs: bool,
    retained: usize,
) -> Result<()> {
    let source = member(rt, data, "macroArgs")?;
    let values = rt
        .array_elements(source)
        .ok_or_else(|| error("native macroArgs must be Array"))?
        .to_vec();
    if retained > values.len() || values.len() > 1024 {
        return Err(error("native macroArgs stack budget"));
    }
    let base = rt.alloc_dictionary_object();
    let mut frames = vec![Variant::Object(base)];
    for value in values.into_iter().take(retained) {
        let source = value.object_handle().ok_or_else(|| error("native macroArgs object required"))?;
        let frame = if ordered_pairs {
            let values = read_pairs(rt, source)?;
            let frame = rt.alloc_dictionary_object();
            for (name, value) in values {
                rt.set_object_member(frame, name, value);
            }
            frame
        } else {
            copy_struct(rt, source)?
        };
        frames.push(Variant::Object(frame));
    }
    let current = frames.last().cloned().unwrap();
    let depth = frames.len() - 1;
    let stack = rt.alloc_array_object(frames);
    rt.set_object_member(owner, "__kag_arg_stack", Variant::Object(stack));
    rt.set_object_member(owner, "__kag_params", current);
    rt.set_object_member(owner, "__kag_arg_depth", Variant::Integer(depth as i64));
    rt.delete_object_member(owner, "__kag_tag_values");
    Ok(())
}

#[cfg(test)]
mod parameter_order_tests {
    use super::*;
    fn setup() -> (Rt, ObjectHandle, ObjectHandle, KagParser) {
        let mut rt = Rt::with_host(crate::host::KrkrHost::new([4, 4], "default".into()));
        let owner = rt.alloc_ordinary_object();
        let mut parser = KagParser::new();
        parser.enable_ext_kag();
        initialize(&mut rt, owner);
        rt.host_mut().parsers.insert(
            owner.0,
            ParserState {
                parser: parser.clone(),
                ..Default::default()
            },
        );
        let table = member(&rt, owner, "__kag_pmacros").unwrap();
        let child = rt.alloc_dictionary_object();
        // TJS2's eight-bucket table moves a read of l to the front.
        for name in ["e", "l", "w", "y", "ab"] {
            rt.set_object_member(child, name, Variant::String(format!("value_{name}")));
        }
        rt.set_object_member(table, "paint", Variant::Object(child));
        read(&rt, owner, &mut parser).unwrap();
        publish(&mut rt, owner, &parser).unwrap();
        rt.host_mut().parsers.get_mut(&owner.0).unwrap().parser = parser.clone();
        (rt, owner, child, parser)
    }
    fn ordered(p: &KagParser) -> Vec<Attribute> {
        p.parameter_macros()
            .find(|(name, _)| *name == "paint")
            .unwrap()
            .1
            .to_vec()
    }
    #[test]
    fn child_read_respects_live_tag_enumeration() {
        let (mut rt, owner, child, mut parser) = setup();
        let before = rt.object_member_revision(child);
        let old = ordered(&parser);
        let _ = rt.object_member(child, "l");
        assert_eq!(before, rt.object_member_revision(child));
        let actual = attrs(&rt, child).unwrap();
        assert_ne!(actual, old, "fixture must reorder the child");
        let a = dict(&mut rt, &actual).unwrap();
        let b = dict(&mut rt, &old).unwrap();
        assert_ne!(
            rt.object_members(a),
            rt.object_members(b),
            "the new order is visible to a tag consumer"
        );
        read(&rt, owner, &mut parser).unwrap();
        assert_eq!(
            ordered(&parser),
            actual,
            "reused stale dictionary order after a read"
        );
    }
    #[test]
    fn cached_publication_preserves_lookup_order_on_the_outer_dictionary() {
        let (mut rt, owner, child, mut parser) = setup();
        let table = rt.alloc_dictionary_object();
        let reference = rt.alloc_dictionary_object();
        // The four colliding chain entries start in sorted order. Looking
        // them up once makes the last entry the head of the chain.
        for key in ["e", "y", "w", "l", "ab"] {
            rt.set_object_member(table, key, Variant::Object(child));
            rt.set_object_member(reference, key, Variant::Object(child));
        }
        rt.set_object_member(owner, "__kag_pmacros", Variant::Object(table));
        let mut changed = false;
        for _ in 0..4 {
            let original = rt.object_members(reference);
            read(&rt, owner, &mut parser).unwrap();
            for (name, _) in parser.parameter_macros() {
                let _ = rt.object_member(reference, name);
            }
            publish(&mut rt, owner, &parser).unwrap();
            rt.host_mut().parsers.get_mut(&owner.0).unwrap().parser = parser.clone();
            changed |= original != rt.object_members(reference);
            assert_eq!(rt.object_members(table), rt.object_members(reference));
        }
        assert!(changed);
    }

    #[test]
    fn unmodified_child_stays_shared_but_edits_detach() {
        let (mut rt, owner, child, mut parser) = setup();
        let old = parser.clone();
        read(&rt, owner, &mut parser).unwrap();
        assert_eq!(ordered(&parser), attrs(&rt, child).unwrap());
        assert!(parser.shares_parameter_macros(&old));
        rt.set_object_member(child, "w", Variant::String("modified".to_owned()));
        read(&rt, owner, &mut parser).unwrap();
        assert_eq!(ordered(&parser), attrs(&rt, child).unwrap());
        assert_ne!(ordered(&parser), ordered(&old));
    }
}

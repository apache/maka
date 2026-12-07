/*
 * Licensed to the Apache Software Foundation (ASF) under one
 * or more contributor license agreements.  See the NOTICE file
 * distributed with this work for additional information
 * regarding copyright ownership.  The ASF licenses this file
 * to you under the Apache License, Version 2.0 (the
 * "License"); you may not use this file except in compliance
 * with the License.  You may obtain a copy of the License at
 *
 *     http://www.apache.org/licenses/LICENSE-2.0
 *
 * Unless required by applicable law or agreed to in writing,
 * software distributed under the License is distributed on an
 * "AS IS" BASIS, WITHOUT WARRANTIES OR CONDITIONS OF ANY
 * KIND, either express or implied.  See the License for the
 * specific language governing permissions and limitations
 * under the License.
 */

use std::collections::BTreeMap;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{Error, Schema};

/// Shared immutable UTF-8 resource contract. Content schemas are checked by
/// consumers; a resource name never confers access to its bytes.
pub fn text_resource_type() -> ResourceType {
    ResourceType {
        name: "maka.text.utf8".into(),
        version: 1,
    }
}

/// Shared immutable binary bytes. Consumers validate their content separately.
pub fn binary_resource_type() -> ResourceType {
    ResourceType {
        name: "maka.bytes".into(),
        version: 1,
    }
}

/// Public contract definitions are package data, not live registration records.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Contract {
    pub name: String,
    pub version: u32,
    pub transport: Transport,
    pub interface: Interface,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Transport {
    Local,
    Remote,
}

#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Interface {
    Service { methods: BTreeMap<String, Method> },
    Value { schema: Schema },
    Resource { resource: String, schema: Schema },
}

// Deserialize the fields directly instead of buffering the entire tagged enum
// as serde Content, which copies every nested schema before building its Value.
impl<'de> Deserialize<'de> for Interface {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(rename_all = "snake_case")]
        enum Kind {
            Service,
            Value,
            Resource,
        }

        // A present JSON null must remain present for Value fields and must fail
        // for typed fields. Ordinary Option deserialization would lose both rules.
        fn present<'de, D, T>(deserializer: D) -> Result<Option<T>, D::Error>
        where
            D: serde::Deserializer<'de>,
            T: Deserialize<'de>,
        {
            T::deserialize(deserializer).map(Some)
        }

        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Fields {
            kind: Kind,
            #[serde(default, deserialize_with = "present")]
            methods: Option<BTreeMap<String, Method>>,
            #[serde(default, deserialize_with = "present")]
            schema: Option<Schema>,
            #[serde(default, deserialize_with = "present")]
            resource: Option<String>,
        }

        struct FieldsVisitor;
        impl<'de> serde::de::Visitor<'de> for FieldsVisitor {
            type Value = Fields;

            fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                formatter.write_str("an interface object")
            }

            fn visit_map<M: serde::de::MapAccess<'de>>(self, map: M) -> Result<Fields, M::Error> {
                Fields::deserialize(serde::de::value::MapAccessDeserializer::new(map))
            }
        }
        let fields = deserializer.deserialize_map(FieldsVisitor)?;
        let allowed: &'static [&'static str] = match fields.kind {
            Kind::Service => &["kind", "methods"],
            Kind::Value => &["kind", "schema"],
            Kind::Resource => &["kind", "resource", "schema"],
        };
        for (name, present) in [
            ("methods", fields.methods.is_some()),
            ("schema", fields.schema.is_some()),
            ("resource", fields.resource.is_some()),
        ] {
            if present && !allowed.contains(&name) {
                return Err(serde::de::Error::unknown_field(name, allowed));
            }
        }
        fn required<T, E: serde::de::Error>(value: Option<T>, name: &'static str) -> Result<T, E> {
            value.ok_or_else(|| E::missing_field(name))
        }
        Ok(match fields.kind {
            Kind::Service => Self::Service {
                methods: required(fields.methods, "methods")?,
            },
            Kind::Value => Self::Value {
                schema: required(fields.schema, "schema")?,
            },
            Kind::Resource => Self::Resource {
                resource: required(fields.resource, "resource")?,
                schema: required(fields.schema, "schema")?,
            },
        })
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Method {
    pub mode: MethodMode,
    pub input: Schema,
    pub output: Schema,
    /// Bounded transient observations from this mutation, separate from its
    /// original final receipt. Only mutation methods may declare progress.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub progress: Option<Schema>,
    pub resources: BTreeMap<String, ResourceSlot>,
}

/// One declared input slot: its nominal type and whether the caller may omit it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ResourceSlot {
    #[serde(rename = "type")]
    pub resource_type: ResourceType,
    pub optional: bool,
}
impl ResourceType {
    pub fn required(self) -> ResourceSlot {
        ResourceSlot {
            resource_type: self,
            optional: false,
        }
    }
    pub fn optional(self) -> ResourceSlot {
        ResourceSlot {
            resource_type: self,
            optional: true,
        }
    }
}

/// Nominal read-only resource shape, not a resource id or authorization token.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ResourceType {
    pub name: String,
    pub version: u32,
}
impl ResourceType {
    pub fn validate(&self) -> Result<(), Error> {
        crate::name(&self.name)?;
        if self.version == 0 {
            return Err(Error::Declaration(
                "resource version must be positive".into(),
            ));
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum MethodMode {
    Query,
    Mutation,
    Subscription,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Import {
    pub contract: Contract,
    pub cardinality: Cardinality,
}

/// A selected service is either an imported provider or the caller's own export.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum ServiceTarget {
    Import {
        #[schemars(length(min = 1))]
        name: String,
    },
    Export {
        #[schemars(length(min = 1))]
        name: String,
    },
}
impl ServiceTarget {
    /// The selected import or export name.
    pub fn name(&self) -> &str {
        match self {
            Self::Import { name } | Self::Export { name } => name,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Cardinality {
    One,
    Optional,
    Many { min: usize, max: usize },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Export {
    pub contract: Contract,
    pub availability: Availability,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Availability {
    Required,
    Optional,
}

impl Contract {
    pub fn validate(&self) -> Result<(), Error> {
        crate::name(&self.name)?;
        if self.version == 0 {
            return Err(Error::Declaration(
                "contract version must be positive".into(),
            ));
        }
        match &self.interface {
            Interface::Service { methods } => {
                for (name, method) in methods {
                    crate::name(name)?;
                    crate::schema(&method.input)?;
                    crate::schema(&method.output)?;
                    if let Some(progress) = &method.progress {
                        if method.mode != MethodMode::Mutation {
                            return Err(Error::Declaration(
                                "only mutation methods may declare progress".into(),
                            ));
                        }
                        crate::schema(progress)?;
                    }
                    for (slot, resource) in &method.resources {
                        crate::name(slot)?;
                        resource.resource_type.validate()?;
                    }
                }
            }
            Interface::Value { schema } => crate::schema(schema)?,
            Interface::Resource { resource, schema } => {
                crate::name(resource)?;
                crate::schema(schema)?;
            }
        }
        Ok(())
    }

    /// Conservative structural compatibility: nominal identity (`name`, `version`)
    /// and `transport` must match; service contracts allow a provider that supplies
    /// every required method with contravariant inputs and covariant outputs/progress
    /// (for example, an older `ToolProvider@1` omitting a newly added optional output
    /// field), while rejecting breaking or unknown schema changes.
    pub fn accepts(&self, provider: &Self) -> bool {
        if self == provider {
            return true;
        }
        if self.name != provider.name
            || self.version != provider.version
            || self.transport != provider.transport
        {
            return false;
        }
        match (&self.interface, &provider.interface) {
            (
                Interface::Service { methods: required },
                Interface::Service { methods: provided },
            ) => {
                required.len() == provided.len()
                    && required.iter().all(|(name, req)| {
                        provided.get(name).is_some_and(|prov| {
                            req.mode == prov.mode
                                && req.resources == prov.resources
                                && schema_subsumes(&prov.input, &req.input)
                                && schema_subsumes(&req.output, &prov.output)
                                && match (&req.progress, &prov.progress) {
                                    (None, None) => true,
                                    (Some(r), Some(p)) => schema_subsumes(r, p),
                                    _ => false,
                                }
                        })
                    })
            }
            (Interface::Value { schema: req }, Interface::Value { schema: prov }) => {
                schema_subsumes(req, prov)
            }
            (
                Interface::Resource {
                    resource: req_res,
                    schema: req,
                },
                Interface::Resource {
                    resource: prov_res,
                    schema: prov,
                },
            ) => req_res == prov_res && schema_subsumes(req, prov),
            _ => false,
        }
    }
}

const MAX_SCHEMA_DEPTH: usize = 64;
const MAX_REF_HOPS: usize = 16;

/// Returns `true` only when every JSON value accepted by `sub` is guaranteed to
/// be accepted by `sup`. Unrecognized or cross-keyword schema constructs are
/// rejected unless the whole subtree is identical without cross-root `$ref`s.
fn supported_dialect(root: &serde_json::Value) -> bool {
    match root.as_object().and_then(|m| m.get("$schema")) {
        None => true,
        Some(serde_json::Value::String(uri)) => matches!(
            uri.as_str(),
            "https://json-schema.org/draft/2020-12/schema"
                | "http://json-schema.org/draft-07/schema#"
                | "https://json-schema.org/draft-07/schema#"
        ),
        Some(_) => false,
    }
}

fn has_unsupported_context_keyword(value: &serde_json::Value, is_root: bool) -> bool {
    match value {
        serde_json::Value::Object(map) => {
            for (k, v) in map {
                match k.as_str() {
                    "$dynamicRef" | "$dynamicAnchor" | "$recursiveRef" | "$recursiveAnchor"
                    | "$id" | "$vocabulary" | "$anchor" => return true,
                    "$schema" if !is_root => return true,
                    // `properties` and `$defs` keys are field/definition names, not keywords;
                    // still inspect their child schemas.
                    "properties" | "$defs" | "definitions" => {
                        if let serde_json::Value::Object(children) = v
                            && children
                                .values()
                                .any(|child| has_unsupported_context_keyword(child, false))
                        {
                            return true;
                        }
                    }
                    _ => {
                        if has_unsupported_context_keyword(v, false) {
                            return true;
                        }
                    }
                }
            }
            false
        }
        serde_json::Value::Array(arr) => arr
            .iter()
            .any(|item| has_unsupported_context_keyword(item, false)),
        _ => false,
    }
}

fn schema_subsumes(sup: &serde_json::Value, sub: &serde_json::Value) -> bool {
    if sup.as_object().and_then(|m| m.get("$schema"))
        != sub.as_object().and_then(|m| m.get("$schema"))
        || !supported_dialect(sup)
        || !supported_dialect(sub)
        || has_unsupported_context_keyword(sup, true)
        || has_unsupported_context_keyword(sub, true)
    {
        return false;
    }
    let mut active = Vec::new();
    schema_subsumes_inner(sup, sup, sub, sub, &mut active, false, 0)
}

fn contains_ref(value: &serde_json::Value) -> bool {
    match value {
        serde_json::Value::Object(map) => {
            map.contains_key("$ref")
                || map.contains_key("$dynamicRef")
                || map.contains_key("$recursiveRef")
                || map.values().any(contains_ref)
        }
        serde_json::Value::Array(arr) => arr.iter().any(contains_ref),
        _ => false,
    }
}

fn resolve_local_ref<'a>(
    root: &'a serde_json::Value,
    reference: &str,
) -> Option<&'a serde_json::Value> {
    let pointer = reference.strip_prefix('#')?;
    if pointer.is_empty() {
        return Some(root);
    }
    // `Value::pointer` does not percent-decode URI fragments; conservatively reject
    // encoded fragments so they cannot alias literal `%XX` keys in `$defs`.
    if pointer.contains('%') {
        return None;
    }
    root.pointer(pointer)
}

fn unwrap_trivial_wrapper(schema: &serde_json::Value) -> &serde_json::Value {
    if let serde_json::Value::Object(map) = schema {
        let meaningful: Vec<(&String, &serde_json::Value)> = map
            .iter()
            .filter(|(k, _)| !matches!(k.as_str(), "description" | "title" | "default" | "$schema"))
            .collect();
        if meaningful.len() == 1
            && meaningful[0].0 == "allOf"
            && let serde_json::Value::Array(items) = meaningful[0].1
            && items.len() == 1
        {
            return unwrap_trivial_wrapper(&items[0]);
        }
    }
    schema
}

fn extract_pure_ref(schema: &serde_json::Value) -> Option<&str> {
    let serde_json::Value::Object(map) = schema else {
        return None;
    };
    let mut found = None;
    for (k, v) in map {
        match k.as_str() {
            "$ref" => found = v.as_str(),
            "description" | "title" | "default" | "$schema" | "$defs" | "definitions" => {}
            _ => return None,
        }
    }
    found
}

/// Follows local `$ref` chains and single-element `allOf` wrappers without
/// structural progress. Returns `None` on unresolvable references or cycles.
fn resolve_node<'a>(
    root: &'a serde_json::Value,
    mut current: &'a serde_json::Value,
) -> Option<&'a serde_json::Value> {
    let mut seen: Vec<*const serde_json::Value> = Vec::new();
    for _ in 0..MAX_REF_HOPS {
        current = unwrap_trivial_wrapper(current);
        let Some(ref_str) = extract_pure_ref(current) else {
            return Some(current);
        };
        let ptr = current as *const serde_json::Value;
        if seen.contains(&ptr) {
            return None;
        }
        seen.push(ptr);
        current = resolve_local_ref(root, ref_str)?;
    }
    None
}

fn json_types(value: &serde_json::Value) -> Option<std::collections::BTreeSet<&str>> {
    match value {
        serde_json::Value::String(s) => Some(std::collections::BTreeSet::from([s.as_str()])),
        serde_json::Value::Array(arr) => arr
            .iter()
            .map(|v| v.as_str())
            .collect::<Option<std::collections::BTreeSet<_>>>(),
        _ => None,
    }
}

fn required_set(
    map: &serde_json::Map<String, serde_json::Value>,
) -> Option<std::collections::BTreeSet<&str>> {
    match map.get("required") {
        None => Some(std::collections::BTreeSet::new()),
        Some(serde_json::Value::Array(arr)) => arr
            .iter()
            .map(|v| v.as_str())
            .collect::<Option<std::collections::BTreeSet<_>>>(),
        _ => None,
    }
}

fn schema_subsumes_inner(
    sup_root: &serde_json::Value,
    sup: &serde_json::Value,
    sub_root: &serde_json::Value,
    sub: &serde_json::Value,
    active: &mut Vec<(*const serde_json::Value, *const serde_json::Value)>,
    stepped: bool,
    depth: usize,
) -> bool {
    if depth >= MAX_SCHEMA_DEPTH {
        return false;
    }

    let Some(sup) = resolve_node(sup_root, sup) else {
        return false;
    };
    let Some(sub) = resolve_node(sub_root, sub) else {
        return false;
    };

    if sup == sub && (sup_root == sub_root || !contains_ref(sup)) {
        return true;
    }
    if matches!(sup, serde_json::Value::Bool(true)) || matches!(sub, serde_json::Value::Bool(false))
    {
        return true;
    }

    let pair = (
        sup as *const serde_json::Value,
        sub as *const serde_json::Value,
    );
    if active.contains(&pair) {
        return stepped;
    }
    active.push(pair);
    let result = schema_subsumes_object(sup_root, sup, sub_root, sub, active, depth);
    active.pop();
    result
}

fn schema_subsumes_object(
    sup_root: &serde_json::Value,
    sup: &serde_json::Value,
    sub_root: &serde_json::Value,
    sub: &serde_json::Value,
    active: &mut Vec<(*const serde_json::Value, *const serde_json::Value)>,
    depth: usize,
) -> bool {
    let (serde_json::Value::Object(sup_obj), serde_json::Value::Object(sub_obj)) = (sup, sub)
    else {
        return false;
    };

    const HANDLED: &[&str] = &[
        "$schema",
        "$defs",
        "definitions",
        "title",
        "description",
        "default",
        "type",
        "properties",
        "required",
        "additionalProperties",
        "items",
        "anyOf",
        "allOf",
    ];

    // Pure value-domain constraints that never alter sibling property/item evaluation.
    const EXACT_VALUE_KEYWORDS: &[&str] = &[
        "enum",
        "const",
        "format",
        "minLength",
        "maxLength",
        "pattern",
        "minimum",
        "maximum",
        "exclusiveMinimum",
        "exclusiveMaximum",
        "multipleOf",
        "minItems",
        "maxItems",
        "uniqueItems",
        "minProperties",
        "maxProperties",
    ];

    // Reject unknown or cross-keyword constructs (e.g. `oneOf`, `not`, `patternProperties`,
    // `unevaluatedProperties`, `if`/`then`/`else`) unless handled by exact-equality fast path.
    for key in sup_obj.keys().chain(sub_obj.keys()) {
        let k = key.as_str();
        if HANDLED.contains(&k) {
            continue;
        }
        if EXACT_VALUE_KEYWORDS.contains(&k) {
            let sv = sup_obj.get(key);
            let bv = sub_obj.get(key);
            if sv != bv
                || (sup_root != sub_root
                    && (sv.is_some_and(contains_ref) || bv.is_some_and(contains_ref)))
            {
                return false;
            }
            continue;
        }
        return false;
    }

    // Compare `type` (superset must include every type allowed by subset).
    match (sup_obj.get("type"), sub_obj.get("type")) {
        (None, _) => {}
        (Some(_), None) => return false,
        (Some(st), Some(bt)) => {
            let (Some(st_set), Some(bt_set)) = (json_types(st), json_types(bt)) else {
                return false;
            };
            if !bt_set.is_subset(&st_set) {
                return false;
            }
        }
    }

    // Compare `anyOf` unions conservatively.
    match (sup_obj.get("anyOf"), sub_obj.get("anyOf")) {
        (None, None) => {}
        (Some(serde_json::Value::Array(sup_any)), Some(serde_json::Value::Array(sub_any))) => {
            if !sub_any.iter().all(|b| {
                sup_any.iter().any(|s| {
                    schema_subsumes_inner(sup_root, s, sub_root, b, active, false, depth + 1)
                })
            }) {
                return false;
            }
        }
        (Some(serde_json::Value::Array(sup_any)), None) => {
            if !sup_any.iter().any(|s| {
                schema_subsumes_inner(sup_root, s, sub_root, sub, active, false, depth + 1)
            }) {
                return false;
            }
        }
        (None, Some(serde_json::Value::Array(sub_any))) => {
            if !sub_any.iter().all(|b| {
                schema_subsumes_inner(sup_root, sup, sub_root, b, active, false, depth + 1)
            }) {
                return false;
            }
        }
        _ => return false,
    }

    // Compare `allOf` conservatively.
    match (sup_obj.get("allOf"), sub_obj.get("allOf")) {
        (None, None) => {}
        (Some(serde_json::Value::Array(sup_all)), Some(serde_json::Value::Array(sub_all)))
            if sup_all.len() == sub_all.len() =>
        {
            if !sup_all.iter().zip(sub_all.iter()).all(|(s, b)| {
                schema_subsumes_inner(sup_root, s, sub_root, b, active, false, depth + 1)
            }) {
                return false;
            }
        }
        _ => return false,
    }

    // Compare `required`: every field required by superset must be required by subset.
    let (Some(sup_req), Some(sub_req)) = (required_set(sup_obj), required_set(sub_obj)) else {
        return false;
    };
    if !sup_req.is_subset(&sub_req) {
        return false;
    }

    // Compare `additionalProperties` and `properties`.
    let default_open = serde_json::Value::Bool(true);
    let sup_add = sup_obj.get("additionalProperties").unwrap_or(&default_open);
    let sub_add = sub_obj.get("additionalProperties").unwrap_or(&default_open);
    if !schema_subsumes_inner(
        sup_root,
        sup_add,
        sub_root,
        sub_add,
        active,
        true,
        depth + 1,
    ) {
        return false;
    }

    let empty_props = serde_json::Map::new();
    let sup_props = match sup_obj.get("properties") {
        None => &empty_props,
        Some(serde_json::Value::Object(m)) => m,
        Some(_) => return false,
    };
    let sub_props = match sub_obj.get("properties") {
        None => &empty_props,
        Some(serde_json::Value::Object(m)) => m,
        Some(_) => return false,
    };

    for (k, sub_prop) in sub_props {
        let sup_target = sup_props.get(k).unwrap_or(sup_add);
        if !schema_subsumes_inner(
            sup_root,
            sup_target,
            sub_root,
            sub_prop,
            active,
            true,
            depth + 1,
        ) {
            return false;
        }
    }
    for (k, sup_prop) in sup_props {
        if !sub_props.contains_key(k)
            && !matches!(sub_add, serde_json::Value::Bool(false))
            && !schema_subsumes_inner(
                sup_root,
                sup_prop,
                sub_root,
                sub_add,
                active,
                true,
                depth + 1,
            )
        {
            return false;
        }
    }

    // Compare `items` for array schemas.
    match (sup_obj.get("items"), sub_obj.get("items")) {
        (None, None) => {}
        (Some(s), Some(b))
            if (s.is_object() || s.is_boolean()) && (b.is_object() || b.is_boolean()) =>
        {
            if !schema_subsumes_inner(sup_root, s, sub_root, b, active, true, depth + 1) {
                return false;
            }
        }
        (s, b) => {
            if s != b
                || (sup_root != sub_root
                    && (s.is_some_and(contains_ref) || b.is_some_and(contains_ref)))
            {
                return false;
            }
        }
    }

    true
}
impl Cardinality {
    pub(crate) fn validate(&self) -> Result<(), Error> {
        if let Self::Many { min, max } = self
            && min > max
        {
            return Err(Error::Declaration("invalid import cardinality".into()));
        }
        Ok(())
    }

    pub(crate) fn accepts(&self, total: usize, guaranteed: usize) -> bool {
        match *self {
            Self::One => total == 1 && guaranteed == 1,
            Self::Optional => total <= 1,
            Self::Many { min, max } => guaranteed >= min && total <= max,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn service_contract(
        version: u32,
        input: serde_json::Value,
        output: serde_json::Value,
    ) -> Contract {
        Contract {
            name: "maka.agent.ToolProvider".into(),
            version,
            transport: Transport::Remote,
            interface: Interface::Service {
                methods: BTreeMap::from([(
                    "listTools".into(),
                    Method {
                        mode: MethodMode::Query,
                        progress: None,
                        input: input.into(),
                        output: output.into(),
                        resources: BTreeMap::new(),
                    },
                )]),
            },
        }
    }

    #[test]
    fn accepts_additive_optional_output_field_and_rejects_reverse_or_breaking() {
        let empty_in = json!({"type": "object", "additionalProperties": false});
        let old_output = json!({
            "$defs": {
                "AgentToolProviderTool": {
                    "type": "object",
                    "properties": {
                        "name": { "type": "string", "minLength": 1 },
                        "description": { "type": "string", "minLength": 1 },
                        "inputSchema": true,
                        "nestable": { "type": "boolean", "default": true }
                    },
                    "additionalProperties": false,
                    "required": ["name", "description", "inputSchema"]
                }
            },
            "type": "object",
            "properties": {
                "tools": {
                    "type": "array",
                    "items": { "$ref": "#/$defs/AgentToolProviderTool" }
                }
            },
            "additionalProperties": false,
            "required": ["tools"]
        });
        let new_output = json!({
            "$defs": {
                "AgentToolProviderTool": {
                    "type": "object",
                    "properties": {
                        "name": { "type": "string", "minLength": 1 },
                        "description": { "type": "string", "minLength": 1 },
                        "inputSchema": true,
                        "nestable": { "type": "boolean", "default": true },
                        "presentation": { "type": ["string", "null"] }
                    },
                    "additionalProperties": false,
                    "required": ["name", "description", "inputSchema"]
                }
            },
            "type": "object",
            "properties": {
                "tools": {
                    "type": "array",
                    "items": { "$ref": "#/$defs/AgentToolProviderTool" }
                }
            },
            "additionalProperties": false,
            "required": ["tools"]
        });
        let required_new_output = json!({
            "$defs": {
                "AgentToolProviderTool": {
                    "type": "object",
                    "properties": {
                        "name": { "type": "string", "minLength": 1 },
                        "description": { "type": "string", "minLength": 1 },
                        "inputSchema": true,
                        "nestable": { "type": "boolean", "default": true },
                        "presentation": { "type": "string" }
                    },
                    "additionalProperties": false,
                    "required": ["name", "description", "inputSchema", "presentation"]
                }
            },
            "type": "object",
            "properties": {
                "tools": {
                    "type": "array",
                    "items": { "$ref": "#/$defs/AgentToolProviderTool" }
                }
            },
            "additionalProperties": false,
            "required": ["tools"]
        });

        let old_contract = service_contract(1, empty_in.clone(), old_output);
        let new_contract = service_contract(1, empty_in.clone(), new_output);
        let req_contract = service_contract(1, empty_in.clone(), required_new_output);

        // New consumer accepts old provider omitting optional `presentation`.
        assert!(new_contract.accepts(&old_contract));
        // Old consumer with `additionalProperties: false` rejects new provider that may emit `presentation`.
        assert!(!old_contract.accepts(&new_contract));
        // New consumer requiring `presentation` rejects old provider.
        assert!(!req_contract.accepts(&old_contract));
        // Version mismatch is always rejected.
        assert!(
            !service_contract(2, empty_in.clone(), new_contract.interface_output())
                .accepts(&old_contract)
        );

        // Contravariant input check: consumer sending an extra optional input field must be rejected by old provider.
        let new_input = json!({
            "type": "object",
            "properties": { "filter": { "type": "string" } },
            "additionalProperties": false
        });
        let consumer_new_in = service_contract(1, new_input, json!({"type": "object"}));
        let provider_old_in = service_contract(1, empty_in, json!({"type": "object"}));
        assert!(!consumer_new_in.accepts(&provider_old_in));
        assert!(provider_old_in.accepts(&consumer_new_in));
    }

    #[test]
    fn schema_subsumes_rejects_ref_def_breaks_anyof_pollution_cycles_and_cross_keywords() {
        // 1. Unmodeled `oneOf` referencing mutated `$defs` must be rejected.
        let oneof_str = json!({
            "$defs": { "Level": { "type": "string", "enum": ["low", "high"] } },
            "oneOf": [{ "type": "object", "properties": { "level": { "$ref": "#/$defs/Level" } } }]
        });
        let oneof_int = json!({
            "$defs": { "Level": { "type": "integer" } },
            "oneOf": [{ "type": "object", "properties": { "level": { "$ref": "#/$defs/Level" } } }]
        });
        assert!(!schema_subsumes(&oneof_str, &oneof_int));

        // 2. Failed `anyOf` branch must backtrack active pairs so sibling branch cannot misclassify.
        let anyof_sup = json!({
            "$defs": { "A": { "type": "string" } },
            "anyOf": [
                { "type": "object", "properties": { "x": { "$ref": "#/$defs/A" }, "y": { "type": "number" } } },
                { "type": "object", "properties": { "x": { "$ref": "#/$defs/A" }, "y": { "type": "string" } } }
            ]
        });
        let anyof_sub = json!({
            "$defs": { "B": { "type": "boolean" } },
            "type": "object",
            "properties": { "x": { "$ref": "#/$defs/B" }, "y": { "type": "string" } }
        });
        assert!(!schema_subsumes(&anyof_sup, &anyof_sub));

        // 3. One-sided cyclic `$ref` terminates safely and is rejected (no stack overflow).
        let cyclic_ref = json!({
            "$defs": { "Loop": { "$ref": "#/$defs/Loop" } },
            "$ref": "#/$defs/Loop"
        });
        let plain = json!({ "type": "object" });
        assert!(!schema_subsumes(&plain, &cyclic_ref));
        assert!(!schema_subsumes(&cyclic_ref, &plain));
        assert!(!schema_subsumes(&cyclic_ref, &cyclic_ref));

        // 4. Cross-keyword `patternProperties` and `unevaluatedProperties` are rejected conservatively.
        let pat_sup = json!({
            "properties": { "x_1": { "type": "number" } },
            "patternProperties": { "^x_": { "type": "string" } },
            "additionalProperties": false
        });
        let pat_sub = json!({
            "patternProperties": { "^x_": { "type": "string" } },
            "additionalProperties": false
        });
        assert!(!schema_subsumes(&pat_sup, &pat_sub));

        let uneval_sup = json!({
            "allOf": [{ "properties": { "a": { "type": "string" } } }],
            "unevaluatedProperties": false
        });
        let uneval_sub = json!({
            "allOf": [{ "properties": { "a": { "type": "string" }, "b": { "type": "string" } } }],
            "unevaluatedProperties": false
        });
        assert!(!schema_subsumes(&uneval_sup, &uneval_sub));

        // 5. Differing or unsupported `$schema` dialects (e.g. Draft 4 vs 2020-12) must be rejected.
        let draft4_const = json!({
            "$schema": "http://json-schema.org/draft-04/schema#",
            "type": "string",
            "const": "ready"
        });
        let draft2020_const = json!({
            "$schema": "https://json-schema.org/draft/2020-12/schema",
            "type": "string",
            "const": "ready"
        });
        assert!(!schema_subsumes(&draft2020_const, &draft4_const));
        assert!(!schema_subsumes(&draft4_const, &draft2020_const));

        // 6. `$dynamicRef` / `$dynamicAnchor` across roots must never short-circuit as equal.
        let dyn_sup = json!({
            "$schema": "https://json-schema.org/draft/2020-12/schema",
            "$defs": { "node": { "$dynamicAnchor": "T", "type": "string" } },
            "type": "object",
            "properties": { "v": { "$dynamicRef": "#T" } }
        });
        let dyn_sub = json!({
            "$schema": "https://json-schema.org/draft/2020-12/schema",
            "$defs": { "node": { "$dynamicAnchor": "T", "type": "integer" } },
            "type": "object",
            "properties": { "v": { "$dynamicRef": "#T" } }
        });
        assert!(!schema_subsumes(&dyn_sup, &dyn_sub));

        // 7. Percent-encoded JSON Pointer fragments must be rejected conservatively.
        let pct_sup = json!({
            "$defs": {
                "Request class": { "type": "string" },
                "Request%20class": { "type": "string" }
            },
            "type": "object",
            "properties": { "r": { "$ref": "#/$defs/Request%20class" } }
        });
        let pct_sub = json!({
            "$defs": {
                "Request class": { "type": "integer" },
                "Request%20class": { "type": "string" }
            },
            "type": "object",
            "properties": { "r": { "$ref": "#/$defs/Request%20class" } }
        });
        assert!(!schema_subsumes(&pct_sup, &pct_sub));
    }

    impl Contract {
        fn interface_output(&self) -> serde_json::Value {
            match &self.interface {
                Interface::Service { methods } => (*methods["listTools"].output).clone(),
                _ => unreachable!(),
            }
        }
    }
}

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
    Dynamic { max: usize },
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
    pub fn digest(&self) -> Result<String, Error> {
        use sha2::{Digest, Sha256};
        let mut value = serde_json::to_value(self).map_err(|e| Error::Contract(e.to_string()))?;
        value.sort_all_objects();
        let bytes = serde_json::to_vec(&value).map_err(|e| Error::Contract(e.to_string()))?;
        Ok(format!("sha256-{}", hex::encode(Sha256::digest(bytes))))
    }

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

    /// Structural compatibility check with a precise mismatch diagnostic:
    /// nominal identity (`name`, `version`) and `transport` must match; service
    /// contracts use width subtyping (non-empty required subset of provider
    /// methods) with strict contravariant inputs and open-world covariant
    /// outputs/progress (allowing additive response fields even when an older
    /// consumer snapshot recorded `additionalProperties: false`).
    pub fn check_accepts(&self, provider: &Self) -> Result<(), String> {
        if self == provider {
            return Ok(());
        }
        if self.name != provider.name || self.version != provider.version {
            return Err(format!(
                "contract mismatch: expected {}@{}, got {}@{}",
                self.name, self.version, provider.name, provider.version
            ));
        }
        if self.transport != provider.transport {
            return Err(format!(
                "contract {}@{} transport mismatch: expected {:?}, got {:?}",
                self.name, self.version, self.transport, provider.transport
            ));
        }
        match (&self.interface, &provider.interface) {
            (
                Interface::Service { methods: required },
                Interface::Service { methods: provided },
            ) => {
                if required.is_empty() && !provided.is_empty() {
                    return Err(format!(
                        "contract {}@{} requires at least one method",
                        self.name, self.version
                    ));
                }
                for (name, req) in required {
                    let Some(prov) = provided.get(name) else {
                        return Err(format!(
                            "contract {}@{} is missing required method '{name}'",
                            self.name, self.version
                        ));
                    };
                    if req.mode != prov.mode {
                        return Err(format!(
                            "contract {}@{} method '{name}' mode mismatch: expected {:?}, got {:?}",
                            self.name, self.version, req.mode, prov.mode
                        ));
                    }
                    if req.resources != prov.resources {
                        return Err(format!(
                            "contract {}@{} method '{name}' resources mismatch",
                            self.name, self.version
                        ));
                    }
                    if prov.input != req.input
                        && !schema_subsumes_with(&prov.input, &req.input, SchemaMode::Strict)
                    {
                        return Err(format!(
                            "contract {}@{} method '{name}' input schema is incompatible",
                            self.name, self.version
                        ));
                    }
                    if req.output != prov.output
                        && !schema_subsumes_with(&req.output, &prov.output, SchemaMode::OpenOutput)
                    {
                        return Err(format!(
                            "contract {}@{} method '{name}' output schema is incompatible",
                            self.name, self.version
                        ));
                    }
                    match (&req.progress, &prov.progress) {
                        (None, None) => {}
                        (Some(r), Some(p))
                            if r == p || schema_subsumes_with(r, p, SchemaMode::OpenOutput) => {}
                        _ => {
                            return Err(format!(
                                "contract {}@{} method '{name}' progress schema is incompatible",
                                self.name, self.version
                            ));
                        }
                    }
                }
                Ok(())
            }
            (Interface::Value { schema: req }, Interface::Value { schema: prov }) => {
                if schema_subsumes_with(req, prov, SchemaMode::OpenOutput) {
                    Ok(())
                } else {
                    Err(format!(
                        "value contract {}@{} schema is incompatible",
                        self.name, self.version
                    ))
                }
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
            ) => {
                if req_res != prov_res {
                    return Err(format!(
                        "resource contract {}@{} resource mismatch: expected '{req_res}', got '{prov_res}'",
                        self.name, self.version
                    ));
                }
                if schema_subsumes_with(req, prov, SchemaMode::OpenOutput) {
                    Ok(())
                } else {
                    Err(format!(
                        "resource contract {}@{} schema is incompatible",
                        self.name, self.version
                    ))
                }
            }
            _ => Err(format!(
                "contract {}@{} interface kind mismatch",
                self.name, self.version
            )),
        }
    }

    pub fn accepts(&self, provider: &Self) -> bool {
        self.check_accepts(provider).is_ok()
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SchemaMode {
    /// Exact JSON Schema subsumption (used for method inputs).
    Strict,
    /// Open-world response evolution (used for outputs, progress, values, resources):
    /// treats `additionalProperties: false` on the consumer's expected object schema
    /// as open for additive provider fields, while preserving typed `additionalProperties`
    /// schemas, required fields, property types, and union variants.
    OpenOutput,
}

#[cfg(test)]
fn schema_subsumes(sup: &serde_json::Value, sub: &serde_json::Value) -> bool {
    schema_subsumes_with(sup, sub, SchemaMode::Strict)
}

fn schema_subsumes_with(
    sup: &serde_json::Value,
    sub: &serde_json::Value,
    mode: SchemaMode,
) -> bool {
    if sup.as_object().and_then(|m| m.get("$schema"))
        != sub.as_object().and_then(|m| m.get("$schema"))
        || !supported_dialect(sup)
        || !supported_dialect(sub)
        || has_unsupported_context_keyword(sup, true)
        || has_unsupported_context_keyword(sub, true)
    {
        return false;
    }
    let mut ctx = SubsumptionCtx {
        sup_root: sup,
        sub_root: sub,
        mode,
        active: Vec::new(),
    };
    ctx.subsumes(sup, sub, false, 0)
}

struct SubsumptionCtx<'a> {
    sup_root: &'a serde_json::Value,
    sub_root: &'a serde_json::Value,
    mode: SchemaMode,
    active: Vec<(*const serde_json::Value, *const serde_json::Value)>,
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

/// Returns `true` when `sup` and `sub` are structurally identical JSON values
/// and every local `$ref` reachable from them resolves to identical schemas in
/// their respective roots. This allows unchanged subgraphs (including keywords
/// like `unevaluatedProperties` in unrelated `$defs`) to short-circuit soundly.
fn schemas_structurally_equal(
    sup_root: &serde_json::Value,
    sup: &serde_json::Value,
    sub_root: &serde_json::Value,
    sub: &serde_json::Value,
    seen: &mut Vec<(*const serde_json::Value, *const serde_json::Value)>,
    depth: usize,
) -> bool {
    if depth >= MAX_SCHEMA_DEPTH || sup != sub {
        return false;
    }
    if sup_root == sub_root || !contains_ref(sup) {
        return true;
    }
    let pair = (
        sup as *const serde_json::Value,
        sub as *const serde_json::Value,
    );
    if seen.contains(&pair) {
        return true;
    }
    seen.push(pair);
    let ok = match (sup, sub) {
        (serde_json::Value::Object(sup_map), serde_json::Value::Object(sub_map)) => {
            if sup_map.contains_key("$dynamicRef") || sup_map.contains_key("$recursiveRef") {
                false
            } else {
                let ref_ok = match sup_map.get("$ref") {
                    Some(serde_json::Value::String(ref_str)) => match (
                        resolve_local_ref(sup_root, ref_str),
                        resolve_local_ref(sub_root, ref_str),
                    ) {
                        (Some(st), Some(bt)) => {
                            schemas_structurally_equal(sup_root, st, sub_root, bt, seen, depth + 1)
                        }
                        _ => false,
                    },
                    Some(_) => false,
                    None => true,
                };
                ref_ok
                    && sup_map.iter().all(|(k, sv)| {
                        let Some(bv) = sub_map.get(k) else {
                            return false;
                        };
                        match k.as_str() {
                            "$defs" | "definitions" | "$ref" => true,
                            "properties" | "patternProperties" | "dependentSchemas" => {
                                match (sv, bv) {
                                    (
                                        serde_json::Value::Object(sm),
                                        serde_json::Value::Object(bm),
                                    ) => sm.iter().all(|(prop, sp)| {
                                        bm.get(prop).is_some_and(|bp| {
                                            schemas_structurally_equal(
                                                sup_root,
                                                sp,
                                                sub_root,
                                                bp,
                                                seen,
                                                depth + 1,
                                            )
                                        })
                                    }),
                                    _ => false,
                                }
                            }
                            "allOf" | "anyOf" | "oneOf" | "prefixItems" => match (sv, bv) {
                                (serde_json::Value::Array(sa), serde_json::Value::Array(ba)) => {
                                    sa.iter().zip(ba.iter()).all(|(si, bi)| {
                                        schemas_structurally_equal(
                                            sup_root,
                                            si,
                                            sub_root,
                                            bi,
                                            seen,
                                            depth + 1,
                                        )
                                    })
                                }
                                _ => false,
                            },
                            "items" => match (sv, bv) {
                                (serde_json::Value::Array(sa), serde_json::Value::Array(ba)) => {
                                    sa.iter().zip(ba.iter()).all(|(si, bi)| {
                                        schemas_structurally_equal(
                                            sup_root,
                                            si,
                                            sub_root,
                                            bi,
                                            seen,
                                            depth + 1,
                                        )
                                    })
                                }
                                _ => schemas_structurally_equal(
                                    sup_root,
                                    sv,
                                    sub_root,
                                    bv,
                                    seen,
                                    depth + 1,
                                ),
                            },
                            "additionalProperties"
                            | "additionalItems"
                            | "contains"
                            | "propertyNames"
                            | "not"
                            | "if"
                            | "then"
                            | "else"
                            | "unevaluatedProperties"
                            | "unevaluatedItems"
                            | "contentSchema" => schemas_structurally_equal(
                                sup_root,
                                sv,
                                sub_root,
                                bv,
                                seen,
                                depth + 1,
                            ),
                            "dependencies" => match (sv, bv) {
                                (serde_json::Value::Object(sm), serde_json::Value::Object(bm)) => {
                                    sm.iter().all(|(prop, sp)| {
                                        bm.get(prop).is_some_and(|bp| {
                                            if sp.is_object() || sp.is_boolean() {
                                                schemas_structurally_equal(
                                                    sup_root,
                                                    sp,
                                                    sub_root,
                                                    bp,
                                                    seen,
                                                    depth + 1,
                                                )
                                            } else {
                                                !contains_ref(sp) && sp == bp
                                            }
                                        })
                                    })
                                }
                                _ => false,
                            },
                            "const" | "enum" | "default" | "examples" => true,
                            _ => !contains_ref(sv) && sv == bv,
                        }
                    })
            }
        }
        (serde_json::Value::Bool(_), serde_json::Value::Bool(_)) => true,
        _ => false,
    };
    seen.pop();
    ok
}

fn json_numbers_equal(a: &serde_json::Number, b: &serde_json::Number) -> bool {
    if a == b {
        return true;
    }
    if let (Some(ai), Some(bi)) = (a.as_i64(), b.as_i64()) {
        return ai == bi;
    }
    if let (Some(au), Some(bu)) = (a.as_u64(), b.as_u64()) {
        return au == bu;
    }
    fn int_eq_f64(i: i128, f: f64) -> bool {
        if !f.is_finite() || f.fract() != 0.0 {
            return false;
        }
        const MAX_EXCLUSIVE: f64 = 170_141_183_460_469_231_731_687_303_715_884_105_728.0;
        f >= i128::MIN as f64 && f < MAX_EXCLUSIVE && (f as i128) == i
    }
    match (
        a.as_i64(),
        a.as_u64(),
        a.as_f64(),
        b.as_i64(),
        b.as_u64(),
        b.as_f64(),
    ) {
        (Some(ai), _, _, None, None, Some(bf)) => int_eq_f64(ai as i128, bf),
        (_, Some(au), _, None, None, Some(bf)) => int_eq_f64(au as i128, bf),
        (None, None, Some(af), Some(bi), _, _) => int_eq_f64(bi as i128, af),
        (None, None, Some(af), _, Some(bu), _) => int_eq_f64(bu as i128, af),
        (None, None, Some(af), None, None, Some(bf)) => af == bf,
        _ => false,
    }
}

fn json_values_equal(a: &serde_json::Value, b: &serde_json::Value) -> bool {
    match (a, b) {
        (serde_json::Value::Number(an), serde_json::Value::Number(bn)) => {
            json_numbers_equal(an, bn)
        }
        (serde_json::Value::Array(aa), serde_json::Value::Array(ba)) => {
            aa.len() == ba.len()
                && aa
                    .iter()
                    .zip(ba.iter())
                    .all(|(x, y)| json_values_equal(x, y))
        }
        (serde_json::Value::Object(ao), serde_json::Value::Object(bo)) => {
            ao.len() == bo.len()
                && ao
                    .iter()
                    .all(|(k, av)| bo.get(k).is_some_and(|bv| json_values_equal(av, bv)))
        }
        _ => a == b,
    }
}

fn allowed_literals(
    root: &serde_json::Value,
    schema: &serde_json::Value,
) -> Option<Vec<serde_json::Value>> {
    let obj = resolve_node(root, schema)?.as_object()?;
    if obj.contains_key("$ref") {
        return None;
    }
    match (obj.get("const"), obj.get("enum")) {
        (Some(c), Some(serde_json::Value::Array(items))) => {
            if items.iter().any(|item| json_values_equal(c, item)) {
                Some(vec![c.clone()])
            } else {
                Some(Vec::new())
            }
        }
        (Some(_), Some(_)) => None,
        (Some(c), None) => Some(vec![c.clone()]),
        (None, Some(serde_json::Value::Array(items))) => Some(items.clone()),
        _ => None,
    }
}

fn types_disjoint(
    a: &std::collections::BTreeSet<&str>,
    b: &std::collections::BTreeSet<&str>,
) -> bool {
    let overlap_number = (a.contains("number") && b.contains("integer"))
        || (b.contains("number") && a.contains("integer"));
    !overlap_number && a.is_disjoint(b)
}

fn is_exact_object_type(obj: &serde_json::Map<String, serde_json::Value>) -> bool {
    obj.get("type")
        .and_then(json_types)
        .is_some_and(|types| types.len() == 1 && types.contains("object"))
}

/// Conservatively returns `true` only when no JSON value accepted by `sub` can
/// also satisfy `other` (under `mode`: in `OpenOutput`, `other` is a sibling
/// consumer `oneOf` branch whose `additionalProperties: false` is relaxed, while
/// `sub` itself is never relaxed).
fn schemas_disjoint(
    sub_root: &serde_json::Value,
    sub: &serde_json::Value,
    other_root: &serde_json::Value,
    other: &serde_json::Value,
    mode: SchemaMode,
    seen: &mut Vec<(*const serde_json::Value, *const serde_json::Value)>,
    depth: usize,
) -> bool {
    if depth >= MAX_SCHEMA_DEPTH {
        return false;
    }
    let (Some(sub), Some(other)) = (resolve_node(sub_root, sub), resolve_node(other_root, other))
    else {
        return false;
    };
    if matches!(sub, serde_json::Value::Bool(false))
        || matches!(other, serde_json::Value::Bool(false))
    {
        return true;
    }
    let pair = (
        sub as *const serde_json::Value,
        other as *const serde_json::Value,
    );
    if seen.contains(&pair) {
        return false;
    }
    seen.push(pair);
    let result = (|| {
        let (serde_json::Value::Object(so), serde_json::Value::Object(oo)) = (sub, other) else {
            return false;
        };
        // Draft-07 ignores sibling keywords alongside $ref; if resolve_node left
        // an unexpanded $ref (due to sibling keywords), do not trust siblings.
        if so.contains_key("$ref") || oo.contains_key("$ref") {
            return false;
        }
        if let Some(serde_json::Value::Array(branches)) =
            oo.get("anyOf").or_else(|| oo.get("oneOf"))
            && !branches.is_empty()
            && branches
                .iter()
                .all(|b| schemas_disjoint(sub_root, sub, other_root, b, mode, seen, depth + 1))
        {
            return true;
        }
        if let (Some(st), Some(ot)) = (
            so.get("type").and_then(json_types),
            oo.get("type").and_then(json_types),
        ) && types_disjoint(&st, &ot)
        {
            return true;
        }
        if let (Some(sl), Some(ol)) = (
            allowed_literals(sub_root, sub),
            allowed_literals(other_root, other),
        ) && sl
            .iter()
            .all(|sv| ol.iter().all(|ov| !json_values_equal(sv, ov)))
        {
            return true;
        }
        if !is_exact_object_type(so) || !is_exact_object_type(oo) {
            return false;
        }
        let (Some(s_req), Some(o_req)) = (required_set(so), required_set(oo)) else {
            return false;
        };
        let s_props = so.get("properties").and_then(serde_json::Value::as_object);
        let o_props = oo.get("properties").and_then(serde_json::Value::as_object);
        if let (Some(sp), Some(op)) = (s_props, o_props) {
            // Internally tagged unions (e.g. #[serde(tag = "kind")]): disjoint required discriminator.
            for key in s_req.intersection(&o_req) {
                if let (Some(sv), Some(ov)) = (sp.get(*key), op.get(*key))
                    && schemas_disjoint(sub_root, sv, other_root, ov, mode, seen, depth + 1)
                {
                    return true;
                }
            }
        }
        // Externally tagged unions: closed sub forbids a key required by other.
        if matches!(
            so.get("additionalProperties"),
            Some(serde_json::Value::Bool(false))
        ) && !so.contains_key("patternProperties")
            && o_req
                .iter()
                .any(|k| !s_props.is_some_and(|sp| sp.contains_key(*k)))
        {
            return true;
        }
        // In Strict mode, other is not relaxed either, so closed other forbidding
        // a key required by sub also proves disjointness.
        if mode == SchemaMode::Strict
            && matches!(
                oo.get("additionalProperties"),
                Some(serde_json::Value::Bool(false))
            )
            && !oo.contains_key("patternProperties")
            && s_req
                .iter()
                .any(|k| !o_props.is_some_and(|op| op.contains_key(*k)))
        {
            return true;
        }
        false
    })();
    seen.pop();
    result
}

impl<'a> SubsumptionCtx<'a> {
    fn subsumes_one_of(
        &mut self,
        sup_one: &'a [serde_json::Value],
        sub: &'a serde_json::Value,
        depth: usize,
    ) -> bool {
        sup_one.iter().enumerate().any(|(i, sup_branch)| {
            self.subsumes(sup_branch, sub, false, depth)
                && sup_one.iter().enumerate().all(|(j, other)| {
                    i == j
                        || schemas_disjoint(
                            self.sub_root,
                            sub,
                            self.sup_root,
                            other,
                            self.mode,
                            &mut Vec::new(),
                            depth,
                        )
                })
        })
    }

    fn subsumes(
        &mut self,
        sup: &'a serde_json::Value,
        sub: &'a serde_json::Value,
        stepped: bool,
        depth: usize,
    ) -> bool {
        if depth >= MAX_SCHEMA_DEPTH {
            return false;
        }

        let Some(sup) = resolve_node(self.sup_root, sup) else {
            return false;
        };
        let Some(sub) = resolve_node(self.sub_root, sub) else {
            return false;
        };

        if schemas_structurally_equal(self.sup_root, sup, self.sub_root, sub, &mut Vec::new(), 0) {
            return true;
        }
        if matches!(sup, serde_json::Value::Bool(true))
            || matches!(sub, serde_json::Value::Bool(false))
        {
            return true;
        }

        let pair = (
            sup as *const serde_json::Value,
            sub as *const serde_json::Value,
        );
        if self.active.contains(&pair) {
            return stepped;
        }
        self.active.push(pair);
        let result = self.subsumes_object(sup, sub, depth);
        self.active.pop();
        result
    }

    fn subsumes_object(
        &mut self,
        sup: &'a serde_json::Value,
        sub: &'a serde_json::Value,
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
            "prefixItems",
            "anyOf",
            "oneOf",
            "allOf",
            "enum",
            "const",
        ];

        const EXACT_VALUE_KEYWORDS: &[&str] = &[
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

        for key in sup_obj.keys().chain(sub_obj.keys()) {
            let k = key.as_str();
            if HANDLED.contains(&k) {
                continue;
            }
            if EXACT_VALUE_KEYWORDS.contains(&k) {
                let sv = sup_obj.get(key);
                let bv = sub_obj.get(key);
                if sv != bv
                    || (self.sup_root != self.sub_root
                        && (sv.is_some_and(contains_ref) || bv.is_some_and(contains_ref)))
                {
                    return false;
                }
                continue;
            }
            return false;
        }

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

        if sup_obj.contains_key("enum") || sup_obj.contains_key("const") {
            let (Some(sup_lits), Some(sub_lits)) = (
                allowed_literals(self.sup_root, sup),
                allowed_literals(self.sub_root, sub),
            ) else {
                return false;
            };
            if !sub_lits
                .iter()
                .all(|v| sup_lits.iter().any(|sv| json_values_equal(v, sv)))
            {
                return false;
            }
        }

        match (sup_obj.get("anyOf"), sub_obj.get("anyOf")) {
            (None, None) => {}
            (Some(serde_json::Value::Array(sup_any)), Some(serde_json::Value::Array(sub_any))) => {
                if !sub_any.iter().all(|b| {
                    sup_any
                        .iter()
                        .any(|s| self.subsumes(s, b, false, depth + 1))
                }) {
                    return false;
                }
            }
            (Some(serde_json::Value::Array(sup_any)), None) => {
                if !sup_any
                    .iter()
                    .any(|s| self.subsumes(s, sub, false, depth + 1))
                {
                    return false;
                }
            }
            (None, Some(serde_json::Value::Array(sub_any))) => {
                if !sub_any
                    .iter()
                    .all(|b| self.subsumes(sup, b, false, depth + 1))
                {
                    return false;
                }
            }
            _ => return false,
        }

        match (sup_obj.get("oneOf"), sub_obj.get("oneOf")) {
            (None, None) => {}
            (Some(serde_json::Value::Array(sup_one)), Some(serde_json::Value::Array(sub_one))) => {
                if !sub_one
                    .iter()
                    .all(|b| self.subsumes_one_of(sup_one, b, depth + 1))
                {
                    return false;
                }
            }
            (Some(serde_json::Value::Array(sup_one)), None) => {
                if !self.subsumes_one_of(sup_one, sub, depth + 1) {
                    return false;
                }
            }
            (None, Some(serde_json::Value::Array(sub_one))) => {
                if !sub_one
                    .iter()
                    .all(|b| self.subsumes(sup, b, false, depth + 1))
                {
                    return false;
                }
            }
            _ => return false,
        }

        match (sup_obj.get("allOf"), sub_obj.get("allOf")) {
            (None, None) => {}
            (Some(serde_json::Value::Array(sup_all)), Some(serde_json::Value::Array(sub_all)))
                if sup_all.len() == sub_all.len() =>
            {
                if !sup_all
                    .iter()
                    .zip(sub_all.iter())
                    .all(|(s, b)| self.subsumes(s, b, false, depth + 1))
                {
                    return false;
                }
            }
            _ => return false,
        }

        let (Some(sup_req), Some(sub_req)) = (required_set(sup_obj), required_set(sub_obj)) else {
            return false;
        };
        if !sup_req.is_subset(&sub_req) {
            return false;
        }

        static DEFAULT_OPEN: serde_json::Value = serde_json::Value::Bool(true);
        let sup_add_raw = sup_obj.get("additionalProperties").unwrap_or(&DEFAULT_OPEN);
        let sup_add = if self.mode == SchemaMode::OpenOutput
            && matches!(sup_add_raw, serde_json::Value::Bool(false))
        {
            &DEFAULT_OPEN
        } else {
            sup_add_raw
        };
        let sub_add = sub_obj.get("additionalProperties").unwrap_or(&DEFAULT_OPEN);
        if !self.subsumes(sup_add, sub_add, true, depth + 1) {
            return false;
        }

        let sup_props = match sup_obj.get("properties") {
            None => None,
            Some(serde_json::Value::Object(m)) => Some(m),
            Some(_) => return false,
        };
        let sub_props = match sub_obj.get("properties") {
            None => None,
            Some(serde_json::Value::Object(m)) => Some(m),
            Some(_) => return false,
        };

        if let Some(sub_props) = sub_props {
            for (k, sub_prop) in sub_props {
                let sup_target = sup_props.and_then(|m| m.get(k)).unwrap_or(sup_add);
                if !self.subsumes(sup_target, sub_prop, true, depth + 1) {
                    return false;
                }
            }
        }
        if let Some(sup_props) = sup_props {
            for (k, sup_prop) in sup_props {
                if !sub_props.is_some_and(|m| m.contains_key(k))
                    && !matches!(sub_add, serde_json::Value::Bool(false))
                    && !self.subsumes(sup_prop, sub_add, true, depth + 1)
                {
                    return false;
                }
            }
        }

        match (sup_obj.get("items"), sub_obj.get("items")) {
            (None, None) => {}
            (Some(s), Some(b))
                if (s.is_object() || s.is_boolean()) && (b.is_object() || b.is_boolean()) =>
            {
                if !self.subsumes(s, b, true, depth + 1) {
                    return false;
                }
            }
            (s, b) => {
                if s != b
                    || (self.sup_root != self.sub_root
                        && (s.is_some_and(contains_ref) || b.is_some_and(contains_ref)))
                {
                    return false;
                }
            }
        }

        match (sup_obj.get("prefixItems"), sub_obj.get("prefixItems")) {
            (None, None) => {}
            (
                Some(serde_json::Value::Array(sup_items)),
                Some(serde_json::Value::Array(sub_items)),
            ) if sup_items.len() == sub_items.len() => {
                if !sup_items
                    .iter()
                    .zip(sub_items.iter())
                    .all(|(s, b)| self.subsumes(s, b, true, depth + 1))
                {
                    return false;
                }
            }
            _ => return false,
        }

        true
    }
}

impl Cardinality {
    pub fn is_dynamic(&self) -> bool {
        matches!(self, Self::Dynamic { .. })
    }

    pub(crate) fn validate(&self) -> Result<(), Error> {
        match *self {
            Self::Many { min, max } if min > max => {
                return Err(Error::Declaration("invalid import cardinality".into()));
            }
            Self::Dynamic { max: 0 } => {
                return Err(Error::Declaration("invalid import cardinality".into()));
            }
            _ => {}
        }
        Ok(())
    }

    pub(crate) fn accepts(&self, total: usize, guaranteed: usize) -> bool {
        match *self {
            Self::One => total == 1 && guaranteed == 1,
            Self::Optional => total <= 1,
            Self::Many { min, max } => guaranteed >= min && total <= max,
            Self::Dynamic { max } => total <= max,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// Soundness oracle backed by the real `jsonschema` validator: whenever
    /// `schema_subsumes(sup, sub)` returns `true`, every witness accepted by
    /// `validator_for(sub)` must also be accepted by `validator_for(sup)`.
    #[test]
    fn schema_subsumes_is_sound_against_jsonschema_validator() {
        let pairs: Vec<(serde_json::Value, serde_json::Value, serde_json::Value)> = vec![
            (
                json!({
                    "$defs": { "L": { "type": "string", "enum": ["low"] } },
                    "oneOf": [{ "type": "object", "properties": { "l": { "$ref": "#/$defs/L" } } }]
                }),
                json!({
                    "$defs": { "L": { "type": "integer" } },
                    "oneOf": [{ "type": "object", "properties": { "l": { "$ref": "#/$defs/L" } } }]
                }),
                json!({ "l": 1 }),
            ),
            (
                json!({
                    "$defs": { "A": { "type": "string" } },
                    "anyOf": [
                        { "type": "object", "properties": { "x": { "$ref": "#/$defs/A" }, "y": { "type": "number" } } },
                        { "type": "object", "properties": { "x": { "$ref": "#/$defs/A" }, "y": { "type": "string" } } }
                    ]
                }),
                json!({
                    "$defs": { "B": { "type": "boolean" } },
                    "type": "object",
                    "properties": { "x": { "$ref": "#/$defs/B" }, "y": { "type": "string" } }
                }),
                json!({ "x": true, "y": "ok" }),
            ),
            (
                json!({
                    "properties": { "x_1": { "type": "number" } },
                    "patternProperties": { "^x_": { "type": "string" } },
                    "additionalProperties": false
                }),
                json!({
                    "patternProperties": { "^x_": { "type": "string" } },
                    "additionalProperties": false
                }),
                json!({ "x_1": "hi" }),
            ),
            (
                json!({
                    "allOf": [{ "properties": { "a": { "type": "string" } } }],
                    "unevaluatedProperties": false
                }),
                json!({
                    "allOf": [{ "properties": { "a": { "type": "string" }, "b": { "type": "string" } } }],
                    "unevaluatedProperties": false
                }),
                json!({ "b": "hi" }),
            ),
            (
                json!({ "$schema": "https://json-schema.org/draft/2020-12/schema", "type": "string", "const": "ready" }),
                json!({ "$schema": "http://json-schema.org/draft-04/schema#", "type": "string", "const": "ready" }),
                json!("pending"),
            ),
            (
                json!({
                    "$schema": "https://json-schema.org/draft/2020-12/schema",
                    "$defs": { "n": { "$dynamicAnchor": "T", "type": "string" } },
                    "type": "object",
                    "properties": { "v": { "$dynamicRef": "#T" } }
                }),
                json!({
                    "$schema": "https://json-schema.org/draft/2020-12/schema",
                    "$defs": { "n": { "$dynamicAnchor": "T", "type": "integer" } },
                    "type": "object",
                    "properties": { "v": { "$dynamicRef": "#T" } }
                }),
                json!({ "v": 42 }),
            ),
            (
                json!({
                    "$defs": { "Request class": { "type": "string" }, "Request%20class": { "type": "string" } },
                    "type": "object",
                    "properties": { "r": { "$ref": "#/$defs/Request%20class" } }
                }),
                json!({
                    "$defs": { "Request class": { "type": "integer" }, "Request%20class": { "type": "string" } },
                    "type": "object",
                    "properties": { "r": { "$ref": "#/$defs/Request%20class" } }
                }),
                json!({ "r": 7 }),
            ),
            // integer overlaps number in JSON Schema, so oneOf(integer, number) rejects 1.
            (
                json!({ "oneOf": [{ "type": "integer" }, { "type": "number" }] }),
                json!({ "type": "integer" }),
                json!(1),
            ),
            // Object keywords without "type": "object" do not constrain non-objects like null.
            (
                json!({
                    "oneOf": [
                        { "required": ["kind"], "properties": { "kind": { "const": "a" } } },
                        { "required": ["kind"], "properties": { "kind": { "const": "b" } } }
                    ]
                }),
                json!({ "required": ["kind"], "properties": { "kind": { "const": "a" } } }),
                json!(null),
            ),
            // additionalProperties: false does not forbid keys matched by patternProperties.
            (
                json!({
                    "oneOf": [
                        {
                            "type": "object",
                            "required": ["a"],
                            "properties": { "a": { "type": "string" } },
                            "patternProperties": { "^x_": { "type": "integer" } },
                            "additionalProperties": false
                        },
                        {
                            "type": "object",
                            "required": ["x_1"],
                            "properties": { "x_1": { "type": "integer" } },
                            "patternProperties": { "^a$": { "type": "string" } },
                            "additionalProperties": false
                        }
                    ]
                }),
                json!({
                    "type": "object",
                    "required": ["a", "x_1"],
                    "properties": { "a": { "type": "string" }, "x_1": { "type": "integer" } },
                    "additionalProperties": false
                }),
                json!({ "a": "ok", "x_1": 1 }),
            ),
            // Contradictory const + enum accepts nothing.
            (
                json!({ "const": "a", "enum": ["b"] }),
                json!({ "const": "a" }),
                json!("a"),
            ),
            // JSON Schema numeric equality: 1 == 1.0, so oneOf(const 1, const 1.0) rejects 1.
            (
                json!({ "oneOf": [{ "const": 1 }, { "const": 1.0 }] }),
                json!({ "const": 1 }),
                json!(1),
            ),
            // Property literally named "definitions" or "$ref" must still resolve its $ref target.
            (
                json!({
                    "$defs": { "Payload": { "type": "string" } },
                    "type": "object",
                    "required": ["definitions"],
                    "properties": { "definitions": { "$ref": "#/$defs/Payload" } }
                }),
                json!({
                    "$defs": { "Payload": { "type": "integer" } },
                    "type": "object",
                    "required": ["definitions"],
                    "properties": { "definitions": { "$ref": "#/$defs/Payload" } }
                }),
                json!({ "definitions": 42 }),
            ),
            (
                json!({
                    "$defs": { "T": { "type": "string" } },
                    "type": "object",
                    "required": ["$ref"],
                    "properties": { "$ref": { "$ref": "#/$defs/T" } }
                }),
                json!({
                    "$defs": { "T": { "type": "integer" } },
                    "type": "object",
                    "required": ["$ref"],
                    "properties": { "$ref": { "$ref": "#/$defs/T" } }
                }),
                json!({ "$ref": 42 }),
            ),
            // Draft-07 ignores sibling keywords alongside $ref, so type: "string" next to
            // $ref -> ["string", "null"] does not make the branch disjoint from type: "null".
            (
                json!({
                    "$schema": "http://json-schema.org/draft-07/schema#",
                    "definitions": { "MaybeText": { "type": ["string", "null"] } },
                    "oneOf": [
                        { "type": "null" },
                        { "$ref": "#/definitions/MaybeText", "type": "string" }
                    ]
                }),
                json!({
                    "$schema": "http://json-schema.org/draft-07/schema#",
                    "type": "null"
                }),
                json!(null),
            ),
        ];

        for (sup, sub, witness) in &pairs {
            let sup_v = jsonschema::validator_for(sup).expect("valid sup schema");
            let sub_v = jsonschema::validator_for(sub).expect("valid sub schema");
            assert!(sub_v.is_valid(witness), "witness must satisfy sub: {sub}");
            if schema_subsumes(sup, sub) {
                assert!(
                    sup_v.is_valid(witness),
                    "unsound subsumption: accepted {witness} for sub={sub} rejected by sup={sup}"
                );
            }
        }

        // Cyclic local `$ref` (including recursive required fields in oneOf) must terminate.
        let cyclic =
            json!({ "$defs": { "Loop": { "$ref": "#/$defs/Loop" } }, "$ref": "#/$defs/Loop" });
        let plain = json!({ "type": "object" });
        assert!(!schema_subsumes(&plain, &cyclic));
        assert!(!schema_subsumes(&cyclic, &plain));
        assert!(!schema_subsumes(&cyclic, &cyclic));

        let recursive_one_of = json!({
            "$defs": {
                "Node": {
                    "type": "object",
                    "required": ["next"],
                    "properties": { "next": { "$ref": "#/$defs/Node" } }
                }
            },
            "oneOf": [{ "$ref": "#/$defs/Node" }, { "$ref": "#/$defs/Node" }]
        });
        let recursive_sub = json!({
            "$defs": {
                "Node": {
                    "type": "object",
                    "required": ["next"],
                    "properties": { "next": { "$ref": "#/$defs/Node" } }
                }
            },
            "$ref": "#/$defs/Node"
        });
        assert!(!schema_subsumes(&recursive_one_of, &recursive_sub));
    }

    #[test]
    fn service_accepts_enforces_variance_and_width_subtyping() {
        let make = |version: u32, input: serde_json::Value, output: serde_json::Value| Contract {
            name: "maka.agent.ToolProvider".into(),
            version,
            transport: Transport::Remote,
            interface: Interface::Service {
                methods: BTreeMap::from([(
                    "call".into(),
                    Method {
                        mode: MethodMode::Query,
                        progress: None,
                        input: input.into(),
                        output: output.into(),
                        resources: BTreeMap::new(),
                    },
                )]),
            },
        };
        let closed = json!({ "type": "object", "additionalProperties": false });
        let with_opt = json!({
            "type": "object",
            "properties": { "opt": { "type": ["string", "null"] } },
            "additionalProperties": false
        });
        let with_req = json!({
            "type": "object",
            "properties": { "opt": { "type": "string" } },
            "required": ["opt"],
            "additionalProperties": false
        });

        // Open-world covariant output (additive provider fields accepted even against closed
        // consumer snapshots), strict contravariant input, exact version and method set.
        assert!(make(1, closed.clone(), with_opt.clone()).accepts(&make(
            1,
            closed.clone(),
            closed.clone()
        )));
        assert!(make(1, closed.clone(), closed.clone()).accepts(&make(
            1,
            closed.clone(),
            with_opt.clone()
        )));
        assert!(make(1, closed.clone(), closed.clone()).accepts(&make(
            1,
            closed.clone(),
            with_req.clone()
        )));
        assert!(!make(1, closed.clone(), with_req).accepts(&make(
            1,
            closed.clone(),
            closed.clone()
        )));
        // Breaking output type change and typed additionalProperties map mismatch are still rejected.
        let str_map = json!({ "type": "object", "additionalProperties": { "type": "string" } });
        let int_map = json!({ "type": "object", "additionalProperties": { "type": "integer" } });
        let map_err = make(1, closed.clone(), str_map)
            .check_accepts(&make(1, closed.clone(), int_map))
            .unwrap_err();
        assert!(
            map_err.contains("call") && map_err.contains("output"),
            "{map_err}"
        );

        // Tagged oneOf output union accepts additive fields inside a variant, rejects type break.
        let union_v1 = json!({
            "oneOf": [
                {
                    "type": "object",
                    "required": ["kind", "id"],
                    "properties": {
                        "kind": { "const": "direct" },
                        "id": { "type": "string" }
                    },
                    "additionalProperties": false
                },
                {
                    "type": "object",
                    "required": ["kind", "id"],
                    "properties": {
                        "kind": { "const": "room" },
                        "id": { "type": "string" }
                    },
                    "additionalProperties": false
                }
            ]
        });
        let union_v1_additive = json!({
            "oneOf": [
                {
                    "type": "object",
                    "required": ["kind", "id", "hasSystemPrompt"],
                    "properties": {
                        "kind": { "const": "direct" },
                        "id": { "type": "string" },
                        "hasSystemPrompt": { "type": "boolean" }
                    },
                    "additionalProperties": false
                },
                {
                    "type": "object",
                    "required": ["kind", "id"],
                    "properties": {
                        "kind": { "const": "room" },
                        "id": { "type": "string" }
                    },
                    "additionalProperties": false
                }
            ]
        });
        let union_v1_broken = json!({
            "oneOf": [
                {
                    "type": "object",
                    "required": ["kind", "id"],
                    "properties": {
                        "kind": { "const": "direct" },
                        "id": { "type": "integer" }
                    },
                    "additionalProperties": false
                },
                {
                    "type": "object",
                    "required": ["kind", "id"],
                    "properties": {
                        "kind": { "const": "room" },
                        "id": { "type": "string" }
                    },
                    "additionalProperties": false
                }
            ]
        });
        assert!(make(1, closed.clone(), union_v1.clone()).accepts(&make(
            1,
            closed.clone(),
            union_v1_additive
        )));
        assert!(!make(1, closed.clone(), union_v1).accepts(&make(
            1,
            closed.clone(),
            union_v1_broken
        )));

        // Externally tagged oneOf output: additive payload fields inside one variant pass,
        // while a dual-tagged object matching both branches is rejected even in OpenOutput.
        let ext_union_v1 = json!({
            "oneOf": [
                {
                    "type": "object",
                    "required": ["alpha"],
                    "properties": {
                        "alpha": {
                            "type": "object",
                            "required": ["x"],
                            "properties": { "x": { "type": "string" } },
                            "additionalProperties": false
                        }
                    },
                    "additionalProperties": false
                },
                {
                    "type": "object",
                    "required": ["beta"],
                    "properties": { "beta": { "type": "string" } },
                    "additionalProperties": false
                }
            ]
        });
        let ext_union_additive = json!({
            "type": "object",
            "required": ["alpha"],
            "properties": {
                "alpha": {
                    "type": "object",
                    "required": ["x", "extra"],
                    "properties": {
                        "x": { "type": "string" },
                        "extra": { "type": "boolean" }
                    },
                    "additionalProperties": false
                }
            },
            "additionalProperties": false
        });
        let ext_union_dual_tag = json!({
            "type": "object",
            "required": ["alpha", "beta"],
            "properties": {
                "alpha": {
                    "type": "object",
                    "required": ["x"],
                    "properties": { "x": { "type": "string" } },
                    "additionalProperties": false
                },
                "beta": { "type": "string" }
            },
            "additionalProperties": false
        });
        assert!(make(1, closed.clone(), ext_union_v1.clone()).accepts(&make(
            1,
            closed.clone(),
            ext_union_additive
        )));
        assert!(!make(1, closed.clone(), ext_union_v1).accepts(&make(
            1,
            closed.clone(),
            ext_union_dual_tag
        )));

        // Strict contravariant input: provider refusing consumer's optional input is rejected.
        let in_err = make(1, with_opt.clone(), closed.clone())
            .check_accepts(&make(1, closed.clone(), closed.clone()))
            .unwrap_err();
        assert!(
            in_err.contains("call") && in_err.contains("input"),
            "{in_err}"
        );
        assert!(make(1, closed.clone(), closed.clone()).accepts(&make(
            1,
            with_opt,
            closed.clone()
        )));
        assert!(!make(2, closed.clone(), closed.clone()).accepts(&make(
            1,
            closed.clone(),
            closed.clone()
        )));

        let mut extra = make(1, closed.clone(), closed.clone());
        if let Interface::Service { methods } = &mut extra.interface {
            methods.insert(
                "extra".into(),
                Method {
                    mode: MethodMode::Query,
                    progress: None,
                    input: closed.clone().into(),
                    output: closed.clone().into(),
                    resources: BTreeMap::new(),
                },
            );
        }
        // Width subtyping: consumer declaring a non-empty subset accepts a provider
        // with additional methods, while the reverse or an empty required set is rejected.
        assert!(make(1, closed.clone(), closed.clone()).accepts(&extra));
        assert!(!extra.accepts(&make(1, closed.clone(), closed.clone())));

        let mut empty_service = make(1, closed.clone(), closed.clone());
        if let Interface::Service { methods } = &mut empty_service.interface {
            methods.clear();
        }
        assert!(!empty_service.accepts(&make(1, closed.clone(), closed.clone())));
        assert!(empty_service.accepts(&empty_service));

        // Identical root schemas containing $id must still match under strict method subsets.
        let with_id = json!({
            "$id": "https://example.invalid/schemas/input.json",
            "type": "object",
            "additionalProperties": false
        });
        let subset_with_id = make(1, with_id.clone(), closed.clone());
        let mut superset_with_id = make(1, with_id, closed.clone());
        if let Interface::Service { methods } = &mut superset_with_id.interface {
            methods.insert(
                "extra".into(),
                Method {
                    mode: MethodMode::Query,
                    progress: None,
                    input: closed.clone().into(),
                    output: closed.into(),
                    resources: BTreeMap::new(),
                },
            );
        }
        assert!(subset_with_id.accepts(&superset_with_id));
    }
}

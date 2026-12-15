//! Build-time OpenAPI 3.0.3 Rust codegen from `../../api/openapi.yaml`.
//!
//! Generates two files in `OUT_DIR`:
//! - `openapi_schemas.rs`: typed Rust models for every schema in `components.schemas`.
//!   A schema marked `x-vesper-rust-owned: true` is also a UniFFI record (or enum) named
//!   `Api<Schema>`, so client logic crates can take the API value Swift already holds;
//!   `uniffi-bindgen swift-api` then aliases `API.<Schema>` to it instead of declaring a struct.
//! - `openapi_operations.rs`: `OPERATIONS` table, `find_operation`, `ApiOperationId`, and
//!   `build_operation_path`.

use serde_yaml::Value;
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::env;
use std::fmt::Write as _;
use std::fs;
use std::path::PathBuf;

fn main() {
    println!("cargo:rerun-if-changed=../../../../api/openapi.yaml");
    println!("cargo:rerun-if-changed=../../../vesper-client/domain-api-schemas.yaml");

    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let spec_path = manifest_dir.join("../../../../api/openapi.yaml");
    let raw = fs::read_to_string(&spec_path)
        .unwrap_or_else(|e| panic!("failed to read {}: {e}", spec_path.display()));
    let spec: Value = serde_yaml::from_str(&raw)
        .unwrap_or_else(|e| panic!("failed to parse {}: {e}", spec_path.display()));

    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR"));

    let spec_version = spec
        .get("info")
        .and_then(|v| v.get("version"))
        .and_then(Value::as_str)
        .unwrap_or("0.0.0");

    let (schemas_code, schema_count) = generate_schemas(&spec);
    fs::write(out_dir.join("openapi_schemas.rs"), schemas_code)
        .expect("failed to write openapi_schemas.rs");

    let operations_code = generate_operations(&spec, spec_version, schema_count);
    fs::write(out_dir.join("openapi_operations.rs"), operations_code)
        .expect("failed to write openapi_operations.rs");

    let domain_path = manifest_dir.join("../../../vesper-client/domain-api-schemas.yaml");
    let domain_raw = fs::read_to_string(&domain_path)
        .unwrap_or_else(|e| panic!("failed to read {}: {e}", domain_path.display()));
    let domain_code = generate_domain_schemas(&domain_raw);
    fs::write(out_dir.join("domain_api_schemas.rs"), domain_code)
        .expect("failed to write domain_api_schemas.rs");
}

// ---------------------------------------------------------------------------
// Schema IR and code generation
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
enum IrFieldType {
    Primitive(&'static str),
    Ref(String),
    Vec(Box<IrFieldType>),
    Map(Box<IrFieldType>),
    Option(Box<IrFieldType>),
    Boxed(Box<IrFieldType>),
}

impl IrFieldType {
    fn is_option(&self) -> bool {
        matches!(self, IrFieldType::Option(_))
    }

    fn is_collection_defaultable(&self) -> bool {
        matches!(self, IrFieldType::Vec(_) | IrFieldType::Map(_))
    }

    fn into_option(self) -> Self {
        if self.is_option() {
            self
        } else {
            IrFieldType::Option(Box::new(self))
        }
    }

    fn render(&self) -> String {
        match self {
            IrFieldType::Primitive(p) => (*p).to_string(),
            IrFieldType::Ref(name) => name.clone(),
            IrFieldType::Vec(inner) => format!("Vec<{}>", inner.render()),
            IrFieldType::Map(inner) => {
                format!("std::collections::BTreeMap<String, {}>", inner.render())
            }
            IrFieldType::Option(inner) => format!("Option<{}>", inner.render()),
            IrFieldType::Boxed(inner) => format!("Box<{}>", inner.render()),
        }
    }

    /// Direct (non-heap-indirected) references to named types.
    fn direct_refs(&self, out: &mut BTreeSet<String>) {
        match self {
            IrFieldType::Ref(name) => {
                out.insert(name.clone());
            }
            IrFieldType::Option(inner) => inner.direct_refs(out),
            // Vec, Map, and Box heap-allocate so they break infinite-size cycles.
            IrFieldType::Primitive(_)
            | IrFieldType::Vec(_)
            | IrFieldType::Map(_)
            | IrFieldType::Boxed(_) => {}
        }
    }

    fn box_ref_if(&mut self, target: &str) {
        match self {
            IrFieldType::Ref(name) if name == target => {
                let inner = IrFieldType::Ref(name.clone());
                *self = IrFieldType::Boxed(Box::new(inner));
            }
            IrFieldType::Option(inner) => inner.box_ref_if(target),
            _ => {}
        }
    }
}

#[derive(Debug, Clone)]
struct IrField {
    rust_ident: String,
    json_name: String,
    ty: IrFieldType,
    nullable: bool,
}

#[derive(Debug, Clone)]
enum IrType {
    Struct {
        name: String,
        fields: Vec<IrField>,
        extra_map_value: Option<IrFieldType>,
    },
    StringEnum {
        name: String,
        variants: Vec<(String, String)>,
    },
    UntaggedEnum {
        name: String,
        variants: Vec<(String, IrFieldType)>,
    },
    Alias {
        name: String,
        target: IrFieldType,
    },
}

struct SchemaGenerator<'a> {
    raw_schemas: BTreeMap<String, &'a Value>,
    ir_types: BTreeMap<String, IrType>,
    used_names: HashSet<String>,
    /// Canonical Rust type name for each raw component schema key.
    component_rust_names: BTreeMap<String, String>,
    /// Component schemas marked `x-vesper-rust-owned: true`.
    rust_owned: BTreeSet<String>,
    /// UniFFI name of every rust-owned type, inline enums of rust-owned schemas included.
    foreign_names: BTreeMap<String, String>,
}

impl<'a> SchemaGenerator<'a> {
    fn new(raw_schemas: BTreeMap<String, &'a Value>) -> Self {
        let mut used_names = HashSet::new();
        let mut component_rust_names = BTreeMap::new();
        let mut rust_owned = BTreeSet::new();
        for (key, schema) in &raw_schemas {
            let base = to_pascal_ident(key);
            let unique = alloc_unique_name(&base, &mut used_names);
            if schema.get(RUST_OWNED_KEY).and_then(Value::as_bool) == Some(true) {
                // Swift derives its names from the key too; a key both sides keep verbatim is
                // what lets them agree on `Api<Key>` without sharing code.
                assert!(
                    unique == *key,
                    "{key}: {RUST_OWNED_KEY} schemas need a PascalCase key (Rust names it {unique})"
                );
                rust_owned.insert(unique.clone());
            }
            component_rust_names.insert(key.clone(), unique);
        }
        Self {
            raw_schemas,
            ir_types: BTreeMap::new(),
            used_names,
            component_rust_names,
            rust_owned,
            foreign_names: BTreeMap::new(),
        }
    }

    fn alloc_aux_name(&mut self, hint: &str) -> String {
        let base = to_pascal_ident(hint);
        alloc_unique_name(&base, &mut self.used_names)
    }

    fn component_name_for_ref(&self, ref_str: &str) -> Option<String> {
        let key = ref_str.strip_prefix("#/components/schemas/")?;
        self.component_rust_names.get(key).cloned()
    }

    fn generate_all(&mut self) {
        let keys: Vec<String> = self.raw_schemas.keys().cloned().collect();
        for key in keys {
            let rust_name = self.component_rust_names[&key].clone();
            let schema = self.raw_schemas[&key];
            let ir = self.build_top_level(&rust_name, schema);
            self.ir_types.insert(rust_name, ir);
        }
        self.break_cycles();
        self.resolve_rust_owned();
    }

    /// Names every rust-owned type for UniFFI and checks each can cross FFI and still round-trip
    /// JSON exactly as the plain serde struct did. Panics on any other shape, so a bad flag fails
    /// the build instead of producing a lossy record.
    fn resolve_rust_owned(&mut self) {
        let owned: Vec<String> = self.rust_owned.iter().cloned().collect();
        for name in owned {
            let foreign = format!("Api{name}");
            match self.ir_types[&name].clone() {
                IrType::StringEnum { variants, .. } => check_rust_owned_enum(&name, &variants),
                IrType::Struct {
                    fields,
                    extra_map_value,
                    ..
                } => {
                    assert!(
                        extra_map_value.is_none(),
                        "{name}: additionalProperties can't be {RUST_OWNED_KEY}"
                    );
                    for f in fields {
                        let at = format!("{name}.{}", f.json_name);
                        assert!(
                            is_rust_owned_snake(&f.json_name) && f.rust_ident == f.json_name,
                            "{at}: {RUST_OWNED_KEY} fields need snake_case names"
                        );
                        assert!(
                            !f.nullable,
                            "{at}: nullable fields can't be {RUST_OWNED_KEY}"
                        );
                        let hint = format!("{foreign}{}", to_pascal_ident(&f.json_name));
                        self.claim_rust_owned_field(&at, &f.ty, &hint);
                    }
                }
                _ => panic!("{name}: only objects and string enums can be {RUST_OWNED_KEY}"),
            }
            self.insert_foreign_name(&name, foreign);
        }
    }

    /// Checks one field type of a rust-owned struct, naming its inline enums `hint` (plus `Item`
    /// per array level), which is how Swift names the nested type it aliases.
    fn claim_rust_owned_field(&mut self, at: &str, ty: &IrFieldType, hint: &str) {
        match ty {
            IrFieldType::Primitive("String" | "i64" | "f64" | "bool") => {}
            IrFieldType::Option(inner) => self.claim_rust_owned_field(at, inner, hint),
            IrFieldType::Vec(inner) => {
                self.claim_rust_owned_field(at, inner, &format!("{hint}Item"))
            }
            IrFieldType::Ref(target) if self.rust_owned.contains(target) => {}
            IrFieldType::Ref(target) => {
                let inline_enum = match &self.ir_types[target] {
                    IrType::StringEnum { variants, .. }
                        if !self.component_rust_names.values().any(|c| c == target) =>
                    {
                        Some(variants.clone())
                    }
                    _ => None,
                };
                let Some(variants) = inline_enum else {
                    panic!(
                        "{at}: refers to {target}, which isn't {RUST_OWNED_KEY} (inline objects \
                         need their own component schema)"
                    );
                };
                check_rust_owned_enum(at, &variants);
                self.insert_foreign_name(target, hint.to_string());
            }
            other => panic!("{at}: {} can't be {RUST_OWNED_KEY}", other.render()),
        }
    }

    fn insert_foreign_name(&mut self, rust_name: &str, foreign: String) {
        assert!(
            !self.foreign_names.values().any(|f| *f == foreign),
            "{rust_name}: UniFFI name {foreign} is taken by another {RUST_OWNED_KEY} type"
        );
        self.foreign_names.insert(rust_name.to_string(), foreign);
    }

    fn build_top_level(&mut self, rust_name: &str, schema: &Value) -> IrType {
        // Direct $ref alias
        if let Some(ref_str) = schema.get("$ref").and_then(Value::as_str) {
            let mut target = self
                .component_name_for_ref(ref_str)
                .map(IrFieldType::Ref)
                .unwrap_or(IrFieldType::Primitive("serde_json::Value"));
            if is_nullable(schema) {
                target = target.into_option();
            }
            return IrType::Alias {
                name: rust_name.to_string(),
                target,
            };
        }

        // String enum
        if let Some(variants) = extract_string_enum(schema) {
            return IrType::StringEnum {
                name: rust_name.to_string(),
                variants,
            };
        }

        // allOf
        if let Some(all_of) = schema.get("allOf").and_then(Value::as_sequence) {
            return self.build_all_of_top_level(rust_name, schema, all_of);
        }

        // oneOf / anyOf
        if let Some(variants) = schema
            .get("oneOf")
            .or_else(|| schema.get("anyOf"))
            .and_then(Value::as_sequence)
        {
            return self.build_union_top_level(rust_name, schema, variants);
        }

        // Object with properties (or explicit type: object with properties)
        if schema
            .get("properties")
            .and_then(Value::as_mapping)
            .is_some()
        {
            return self.build_struct(rust_name, schema);
        }

        // Fallback to alias (arrays, maps, primitives, empty objects)
        let target = self.resolve_field_type(rust_name, schema, true);
        IrType::Alias {
            name: rust_name.to_string(),
            target,
        }
    }

    fn build_all_of_top_level(
        &mut self,
        rust_name: &str,
        outer: &Value,
        items: &[Value],
    ) -> IrType {
        let outer_has_props = outer
            .get("properties")
            .and_then(Value::as_mapping)
            .is_some_and(|m| !m.is_empty());

        if items.len() == 1 && !outer_has_props {
            let mut ty = self.resolve_field_type(rust_name, &items[0], true);
            if is_nullable(outer) {
                ty = ty.into_option();
            }
            return IrType::Alias {
                name: rust_name.to_string(),
                target: ty,
            };
        }

        let mut merged_props: BTreeMap<String, Value> = BTreeMap::new();
        let mut merged_required: BTreeSet<String> = BTreeSet::new();
        let mut extra_val: Option<Value> = None;

        for item in items {
            self.collect_object_parts(
                item,
                &mut merged_props,
                &mut merged_required,
                &mut extra_val,
                0,
            );
        }
        self.collect_object_parts(
            outer,
            &mut merged_props,
            &mut merged_required,
            &mut extra_val,
            0,
        );

        if merged_props.is_empty() {
            let target = match extra_val {
                Some(v) => {
                    let val_ty = self.resolve_field_type(&format!("{rust_name}Value"), &v, true);
                    IrFieldType::Map(Box::new(val_ty))
                }
                None => IrFieldType::Primitive("serde_json::Value"),
            };
            return IrType::Alias {
                name: rust_name.to_string(),
                target,
            };
        }

        self.build_struct_from_parts(
            rust_name,
            &merged_props,
            &merged_required,
            extra_val.as_ref(),
        )
    }

    fn collect_object_parts(
        &self,
        schema: &Value,
        props: &mut BTreeMap<String, Value>,
        required: &mut BTreeSet<String>,
        extra: &mut Option<Value>,
        depth: usize,
    ) {
        if depth > 8 {
            return;
        }
        if let Some(ref_str) = schema.get("$ref").and_then(Value::as_str) {
            if let Some(key) = ref_str.strip_prefix("#/components/schemas/")
                && let Some(target) = self.raw_schemas.get(key)
            {
                self.collect_object_parts(target, props, required, extra, depth + 1);
            }
            return;
        }
        if let Some(all_of) = schema.get("allOf").and_then(Value::as_sequence) {
            for item in all_of {
                self.collect_object_parts(item, props, required, extra, depth + 1);
            }
        }
        if let Some(req) = schema.get("required").and_then(Value::as_sequence) {
            for r in req {
                if let Some(s) = r.as_str() {
                    required.insert(s.to_string());
                }
            }
        }
        if let Some(map) = schema.get("properties").and_then(Value::as_mapping) {
            for (k, v) in map {
                if let Some(k_str) = k.as_str() {
                    props.insert(k_str.to_string(), v.clone());
                }
            }
        }
        if let Some(ap) = schema.get("additionalProperties") {
            match ap {
                Value::Bool(true) => {
                    if extra.is_none() {
                        *extra = Some(Value::Mapping(serde_yaml::Mapping::new()));
                    }
                }
                Value::Mapping(_) => {
                    *extra = Some(ap.clone());
                }
                _ => {}
            }
        }
    }

    fn build_union_top_level(&mut self, rust_name: &str, outer: &Value, items: &[Value]) -> IrType {
        let mut non_null: Vec<&Value> = Vec::new();
        let mut saw_null = is_nullable(outer);
        for item in items {
            if item.get("type").and_then(Value::as_str) == Some("null") {
                saw_null = true;
            } else {
                non_null.push(item);
            }
        }

        if non_null.is_empty() {
            return IrType::Alias {
                name: rust_name.to_string(),
                target: IrFieldType::Primitive("serde_json::Value"),
            };
        }

        if non_null.len() == 1 {
            let mut ty = self.resolve_field_type(rust_name, non_null[0], true);
            if saw_null {
                ty = ty.into_option();
            }
            return IrType::Alias {
                name: rust_name.to_string(),
                target: ty,
            };
        }

        let mut variants = Vec::new();
        let mut used_variants = HashSet::new();
        used_variants.insert("Other".to_string());
        for (idx, item) in non_null.iter().enumerate() {
            let hint = item
                .get("$ref")
                .and_then(Value::as_str)
                .and_then(|r| r.strip_prefix("#/components/schemas/"))
                .map(to_pascal_ident)
                .unwrap_or_else(|| format!("Variant{idx}"));
            let var_name = alloc_unique_name(&hint, &mut used_variants);
            let var_ty = self.resolve_field_type(&format!("{rust_name}{var_name}"), item, true);
            variants.push((var_name, var_ty));
        }

        IrType::UntaggedEnum {
            name: rust_name.to_string(),
            variants,
        }
    }

    fn build_struct(&mut self, rust_name: &str, schema: &Value) -> IrType {
        let mut props: BTreeMap<String, Value> = BTreeMap::new();
        let mut required: BTreeSet<String> = BTreeSet::new();
        let mut extra: Option<Value> = None;
        self.collect_object_parts(schema, &mut props, &mut required, &mut extra, 0);
        self.build_struct_from_parts(rust_name, &props, &required, extra.as_ref())
    }

    fn build_struct_from_parts(
        &mut self,
        rust_name: &str,
        props: &BTreeMap<String, Value>,
        required: &BTreeSet<String>,
        extra: Option<&Value>,
    ) -> IrType {
        let mut fields = Vec::new();
        let mut used_fields = HashSet::new();

        for (json_name, prop_schema) in props {
            let base_ident = to_snake_field_ident(json_name);
            let rust_ident = alloc_unique_field_ident(&base_ident, &mut used_fields);
            let is_req = required.contains(json_name);
            let field_hint = format!("{rust_name}{}", to_pascal_ident(json_name));
            let mut ty = self.resolve_field_type(&field_hint, prop_schema, is_req);
            if !is_req || is_nullable(prop_schema) {
                ty = ty.into_option();
            }
            fields.push(IrField {
                rust_ident,
                json_name: json_name.clone(),
                ty,
                nullable: is_nullable(prop_schema) || self.ref_is_nullable(prop_schema),
            });
        }

        let extra_map_value = extra
            .map(|v| self.resolve_field_type(&format!("{rust_name}AdditionalProperty"), v, true));

        IrType::Struct {
            name: rust_name.to_string(),
            fields,
            extra_map_value,
        }
    }

    /// Whether `schema` is a `$ref` to a component that is itself nullable.
    fn ref_is_nullable(&self, schema: &Value) -> bool {
        schema
            .get("$ref")
            .and_then(Value::as_str)
            .and_then(|r| r.strip_prefix("#/components/schemas/"))
            .and_then(|key| self.raw_schemas.get(key))
            .is_some_and(|target| is_nullable(target))
    }

    fn resolve_field_type(&mut self, hint: &str, schema: &Value, _required: bool) -> IrFieldType {
        let nullable = is_nullable(schema);

        if let Some(ref_str) = schema.get("$ref").and_then(Value::as_str) {
            let ty = self
                .component_name_for_ref(ref_str)
                .map(IrFieldType::Ref)
                .unwrap_or(IrFieldType::Primitive("serde_json::Value"));
            return if nullable { ty.into_option() } else { ty };
        }

        // Inline string enum -> named StringEnum
        if let Some(variants) = extract_string_enum(schema) {
            let enum_name = self.alloc_aux_name(hint);
            self.ir_types.insert(
                enum_name.clone(),
                IrType::StringEnum {
                    name: enum_name.clone(),
                    variants,
                },
            );
            let ty = IrFieldType::Ref(enum_name);
            return if nullable { ty.into_option() } else { ty };
        }

        // allOf inline
        if let Some(all_of) = schema.get("allOf").and_then(Value::as_sequence) {
            if all_of.len() == 1
                && schema
                    .get("properties")
                    .and_then(Value::as_mapping)
                    .is_none_or(|m| m.is_empty())
            {
                let ty = self.resolve_field_type(hint, &all_of[0], true);
                return if nullable { ty.into_option() } else { ty };
            }
            let aux_name = self.alloc_aux_name(hint);
            let ir = self.build_all_of_top_level(&aux_name, schema, all_of);
            self.ir_types.insert(aux_name.clone(), ir);
            let ty = IrFieldType::Ref(aux_name);
            return if nullable { ty.into_option() } else { ty };
        }

        // oneOf / anyOf inline
        if let Some(union_items) = schema
            .get("oneOf")
            .or_else(|| schema.get("anyOf"))
            .and_then(Value::as_sequence)
        {
            let aux_name = self.alloc_aux_name(hint);
            let ir = self.build_union_top_level(&aux_name, schema, union_items);
            self.ir_types.insert(aux_name.clone(), ir);
            let ty = IrFieldType::Ref(aux_name);
            return if nullable { ty.into_option() } else { ty };
        }

        // Inline object with properties
        if schema
            .get("properties")
            .and_then(Value::as_mapping)
            .is_some_and(|m| !m.is_empty())
        {
            let aux_name = self.alloc_aux_name(hint);
            let ir = self.build_struct(&aux_name, schema);
            self.ir_types.insert(aux_name.clone(), ir);
            let ty = IrFieldType::Ref(aux_name);
            return if nullable { ty.into_option() } else { ty };
        }

        let schema_type = extract_primary_type(schema);
        let ty = match schema_type.as_deref() {
            Some("string") => IrFieldType::Primitive("String"),
            Some("integer") => IrFieldType::Primitive("i64"),
            Some("number") => IrFieldType::Primitive("f64"),
            Some("boolean") => IrFieldType::Primitive("bool"),
            Some("array") => {
                let item_ty = schema
                    .get("items")
                    .map(|it| self.resolve_field_type(&format!("{hint}Item"), it, true))
                    .unwrap_or(IrFieldType::Primitive("serde_json::Value"));
                IrFieldType::Vec(Box::new(item_ty))
            }
            Some("object") => {
                if let Some(ap) = schema.get("additionalProperties") {
                    match ap {
                        Value::Bool(true) => {
                            IrFieldType::Map(Box::new(IrFieldType::Primitive("serde_json::Value")))
                        }
                        Value::Mapping(_) => {
                            let val_ty = self.resolve_field_type(&format!("{hint}Value"), ap, true);
                            IrFieldType::Map(Box::new(val_ty))
                        }
                        _ => {
                            IrFieldType::Map(Box::new(IrFieldType::Primitive("serde_json::Value")))
                        }
                    }
                } else {
                    IrFieldType::Map(Box::new(IrFieldType::Primitive("serde_json::Value")))
                }
            }
            _ => {
                if let Some(ap) = schema.get("additionalProperties") {
                    match ap {
                        Value::Bool(true) => {
                            IrFieldType::Map(Box::new(IrFieldType::Primitive("serde_json::Value")))
                        }
                        Value::Mapping(_) => {
                            let val_ty = self.resolve_field_type(&format!("{hint}Value"), ap, true);
                            IrFieldType::Map(Box::new(val_ty))
                        }
                        _ => IrFieldType::Primitive("serde_json::Value"),
                    }
                } else {
                    IrFieldType::Primitive("serde_json::Value")
                }
            }
        };

        if nullable { ty.into_option() } else { ty }
    }

    fn break_cycles(&mut self) {
        let mut deps: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        for (name, ir) in &self.ir_types {
            let mut set = BTreeSet::new();
            match ir {
                IrType::Struct { fields, .. } => {
                    for f in fields {
                        f.ty.direct_refs(&mut set);
                    }
                }
                IrType::UntaggedEnum { variants, .. } => {
                    for (_, ty) in variants {
                        ty.direct_refs(&mut set);
                    }
                }
                IrType::Alias { target, .. } => {
                    target.direct_refs(&mut set);
                }
                IrType::StringEnum { .. } => {}
            }
            deps.insert(name.clone(), set);
        }

        let names: Vec<String> = self.ir_types.keys().cloned().collect();
        for name in names {
            let mut to_box: Vec<String> = Vec::new();
            if let Some(targets) = deps.get(&name) {
                for target in targets {
                    if target == &name || can_reach(&deps, target, &name) {
                        to_box.push(target.clone());
                    }
                }
            }
            if to_box.is_empty() {
                continue;
            }
            if let Some(ir) = self.ir_types.get_mut(&name) {
                match ir {
                    IrType::Struct { fields, .. } => {
                        for f in fields {
                            for target in &to_box {
                                f.ty.box_ref_if(target);
                            }
                        }
                    }
                    IrType::UntaggedEnum { variants, .. } => {
                        for (_, ty) in variants {
                            for target in &to_box {
                                ty.box_ref_if(target);
                            }
                        }
                    }
                    IrType::Alias { target, .. } => {
                        for t in &to_box {
                            target.box_ref_if(t);
                        }
                    }
                    IrType::StringEnum { .. } => {}
                }
            }
            if let Some(set) = deps.get_mut(&name) {
                for target in &to_box {
                    set.remove(target);
                }
            }
        }
    }

    fn render(&self) -> String {
        let mut out = String::new();
        out.push_str("// @generated by rust/vesper-client/build.rs from api/openapi.yaml\n");
        out.push_str("use serde::{Deserialize, Deserializer, Serialize, Serializer};\n\n");
        out.push_str(
            "fn deserialize_null_default<'de, D, T>(deserializer: D) -> Result<T, D::Error>\n\
             where\n\
                 T: Default + Deserialize<'de>,\n\
                 D: Deserializer<'de>,\n\
             {\n\
                 Ok(Option::<T>::deserialize(deserializer)?.unwrap_or_default())\n\
             }\n\n",
        );

        for ir in self.ir_types.values() {
            match ir {
                IrType::Struct {
                    name,
                    fields,
                    extra_map_value,
                } => {
                    let foreign = self.foreign_names.get(name);
                    if let Some(foreign) = foreign {
                        let _ = writeln!(
                            out,
                            "#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, uniffi::Record)]"
                        );
                        let _ = writeln!(out, "#[uniffi(name = \"{foreign}\")]");
                    } else {
                        let _ = writeln!(
                            out,
                            "#[derive(Debug, Clone, Default, Serialize, Deserialize)]"
                        );
                    }
                    let _ = writeln!(out, "pub struct {name} {{");
                    for f in fields {
                        let escaped_json = escape_rust_str(&f.json_name);
                        if f.ty.is_option() {
                            let _ = writeln!(
                                out,
                                "    #[serde(rename = \"{escaped_json}\", default, skip_serializing_if = \"Option::is_none\")]"
                            );
                        } else if f.ty.is_collection_defaultable() {
                            let _ = writeln!(
                                out,
                                "    #[serde(rename = \"{escaped_json}\", default, deserialize_with = \"deserialize_null_default\")]"
                            );
                        } else {
                            let _ = writeln!(out, "    #[serde(rename = \"{escaped_json}\")]");
                        }
                        if foreign.is_none() {
                            let _ = writeln!(out, "    pub {}: {},", f.rust_ident, f.ty.render());
                            continue;
                        }
                        // Swift's generated init defaulted optional members to nil.
                        if f.ty.is_option() {
                            out.push_str("    #[uniffi(default = None)]\n");
                        }
                        let _ = writeln!(
                            out,
                            "    pub {}: {},",
                            f.rust_ident,
                            render_rust_owned(&f.ty)
                        );
                    }
                    if let Some(val_ty) = extra_map_value {
                        let extra_ident = if fields
                            .iter()
                            .any(|f| f.rust_ident == "additional_properties")
                        {
                            "extra_properties"
                        } else {
                            "additional_properties"
                        };
                        let _ = writeln!(
                            out,
                            "    #[serde(flatten, default, skip_serializing_if = \"std::collections::BTreeMap::is_empty\")]"
                        );
                        let _ = writeln!(
                            out,
                            "    pub {extra_ident}: std::collections::BTreeMap<String, {}>,",
                            val_ty.render()
                        );
                    }
                    out.push_str("}\n\n");
                }
                IrType::StringEnum { name, variants } => {
                    if let Some(foreign) = self.foreign_names.get(name) {
                        let _ = writeln!(
                            out,
                            "#[derive(Debug, Clone, PartialEq, Eq, Hash, uniffi::Enum)]"
                        );
                        let _ = writeln!(out, "#[uniffi(name = \"{foreign}\")]");
                    } else {
                        let _ = writeln!(out, "#[derive(Debug, Clone, PartialEq, Eq, Hash)]");
                    }
                    let _ = writeln!(out, "pub enum {name} {{");
                    for (v_ident, _) in variants {
                        let _ = writeln!(out, "    {v_ident},");
                    }
                    out.push_str("    Unknown(String),\n}\n\n");

                    let _ = writeln!(out, "impl Default for {name} {{");
                    let _ = writeln!(out, "    fn default() -> Self {{");
                    if let Some((first_ident, _)) = variants.first() {
                        let _ = writeln!(out, "        Self::{first_ident}");
                    } else {
                        out.push_str("        Self::Unknown(String::new())\n");
                    }
                    out.push_str("    }\n}\n\n");

                    let _ = writeln!(out, "impl {name} {{");
                    let _ = writeln!(out, "    pub fn as_str(&self) -> &str {{");
                    out.push_str("        match self {\n");
                    for (v_ident, raw) in variants {
                        let _ = writeln!(
                            out,
                            "            Self::{v_ident} => \"{}\",",
                            escape_rust_str(raw)
                        );
                    }
                    out.push_str("            Self::Unknown(s) => s.as_str(),\n");
                    out.push_str("        }\n    }\n}\n\n");

                    let _ = writeln!(out, "impl Serialize for {name} {{");
                    let _ = writeln!(
                        out,
                        "    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {{"
                    );
                    out.push_str("        serializer.serialize_str(self.as_str())\n    }\n}\n\n");

                    let _ = writeln!(out, "impl<'de> Deserialize<'de> for {name} {{");
                    let _ = writeln!(
                        out,
                        "    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {{"
                    );
                    out.push_str("        let s = String::deserialize(deserializer)?;\n");
                    out.push_str("        Ok(match s.as_str() {\n");
                    for (v_ident, raw) in variants {
                        let _ = writeln!(
                            out,
                            "            \"{}\" => Self::{v_ident},",
                            escape_rust_str(raw)
                        );
                    }
                    out.push_str("            _ => Self::Unknown(s),\n");
                    out.push_str("        })\n    }\n}\n\n");
                }
                IrType::UntaggedEnum { name, variants } => {
                    let _ = writeln!(out, "#[derive(Debug, Clone, Serialize, Deserialize)]");
                    let _ = writeln!(out, "#[serde(untagged)]");
                    let _ = writeln!(out, "pub enum {name} {{");
                    for (v_ident, v_ty) in variants {
                        let _ = writeln!(out, "    {v_ident}({}),", v_ty.render());
                    }
                    out.push_str("    Other(serde_json::Value),\n}\n\n");

                    let _ = writeln!(out, "impl Default for {name} {{");
                    let _ = writeln!(out, "    fn default() -> Self {{");
                    out.push_str("        Self::Other(serde_json::Value::Null)\n    }\n}\n\n");
                }
                IrType::Alias { name, target } => {
                    let _ = writeln!(out, "pub type {name} = {};\n", target.render());
                }
            }
        }

        out
    }
}

fn generate_schemas(spec: &Value) -> (String, usize) {
    let mut raw_schemas: BTreeMap<String, &Value> = BTreeMap::new();
    if let Some(map) = spec
        .get("components")
        .and_then(|c| c.get("schemas"))
        .and_then(Value::as_mapping)
    {
        for (k, v) in map {
            if let Some(name) = k.as_str() {
                raw_schemas.insert(name.to_string(), v);
            }
        }
    }
    let count = raw_schemas.len();
    let mut generator = SchemaGenerator::new(raw_schemas);
    generator.generate_all();
    (generator.render(), count)
}

/// The vendor extension that opts a component schema into a UniFFI type (see the module docs).
const RUST_OWNED_KEY: &str = "x-vesper-rust-owned";

/// A rust-owned field type as UniFFI carries it: integers become `DomainInt`, which Swift sees as
/// `Int` like the `Swift.Int` the generated Swift struct had. Serde still reads and writes `i64`.
fn render_rust_owned(ty: &IrFieldType) -> String {
    match ty {
        IrFieldType::Primitive("i64") => "super::domain_schemas::DomainInt".to_string(),
        IrFieldType::Vec(inner) => format!("Vec<{}>", render_rust_owned(inner)),
        IrFieldType::Option(inner) => format!("Option<{}>", render_rust_owned(inner)),
        other => other.render(),
    }
}

/// `snake_case` with no empty segments, the names Rust's snake and Swift's camel case agree on.
fn is_rust_owned_snake(raw: &str) -> bool {
    let mut segments = raw.split('_');
    segments.next().is_some_and(|first| {
        first.starts_with(|c: char| c.is_ascii_lowercase())
            && first
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
    }) && segments.all(|seg| {
        !seg.is_empty()
            && seg
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
    })
}

/// UniFFI lower-camel-cases the PascalCase variant, while Swift's API generator camel-cases the
/// raw value; they agree when no one-letter word follows another word (`a_b` gives `AB`, which
/// UniFFI reads as one word). `unknown` is the open enum's catch-all, Rust renames `self`, and
/// `description` and `init` would shadow `APIStringEnum` members.
fn check_rust_owned_enum(at: &str, variants: &[(String, String)]) {
    for (_, raw) in variants {
        let one_letter_after_first = raw
            .split('_')
            .skip(1)
            .any(|seg| seg.len() == 1 && seg.starts_with(|c: char| c.is_ascii_lowercase()));
        assert!(
            is_rust_owned_snake(raw)
                && !one_letter_after_first
                && !matches!(raw.as_str(), "unknown" | "self" | "description" | "init"),
            "{at}: enum value {raw:?} can't be {RUST_OWNED_KEY}"
        );
    }
}

fn can_reach(deps: &BTreeMap<String, BTreeSet<String>>, start: &str, goal: &str) -> bool {
    let mut stack = vec![start];
    let mut visited = HashSet::new();
    while let Some(node) = stack.pop() {
        if node == goal {
            return true;
        }
        if !visited.insert(node) {
            continue;
        }
        if let Some(nexts) = deps.get(node) {
            for n in nexts {
                stack.push(n.as_str());
            }
        }
    }
    false
}

fn is_nullable(schema: &Value) -> bool {
    if schema.get("nullable").and_then(Value::as_bool) == Some(true) {
        return true;
    }
    if let Some(arr) = schema.get("type").and_then(Value::as_sequence) {
        return arr.iter().any(|v| v.as_str() == Some("null"));
    }
    false
}

fn extract_primary_type(schema: &Value) -> Option<String> {
    if let Some(s) = schema.get("type").and_then(Value::as_str) {
        return Some(s.to_string());
    }
    if let Some(arr) = schema.get("type").and_then(Value::as_sequence) {
        for v in arr {
            if let Some(s) = v.as_str()
                && s != "null"
            {
                return Some(s.to_string());
            }
        }
    }
    None
}

fn extract_string_enum(schema: &Value) -> Option<Vec<(String, String)>> {
    let values = schema.get("enum").and_then(Value::as_sequence)?;
    if values.is_empty() {
        return None;
    }
    let mut raw_strings = Vec::new();
    for v in values {
        let s = v.as_str()?;
        raw_strings.push(s.to_string());
    }
    let mut used = HashSet::new();
    used.insert("Unknown".to_string());
    let mut variants = Vec::new();
    for raw in raw_strings {
        let hint = if raw.is_empty() {
            "Empty".to_string()
        } else {
            to_pascal_ident(&raw)
        };
        let ident = alloc_unique_name(&hint, &mut used);
        variants.push((ident, raw));
    }
    Some(variants)
}

// ---------------------------------------------------------------------------
// Operations table and path builder code generation
// ---------------------------------------------------------------------------

struct OpEntry {
    id: String,
    variant: String,
    method: String,
    path_template: String,
    requires_auth: bool,
}

fn generate_operations(spec: &Value, spec_version: &str, schema_count: usize) -> String {
    let methods = ["get", "post", "put", "patch", "delete", "head", "options"];
    let mut paths_sorted: BTreeMap<String, &Value> = BTreeMap::new();
    if let Some(map) = spec.get("paths").and_then(Value::as_mapping) {
        for (k, v) in map {
            if let Some(p) = k.as_str() {
                paths_sorted.insert(p.to_string(), v);
            }
        }
    }

    let mut ops: Vec<OpEntry> = Vec::new();
    let mut used_variants = HashSet::new();

    for (path_template, item) in paths_sorted {
        for m in methods {
            let Some(op) = item.get(m) else { continue };
            let id = op
                .get("operationId")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned)
                .unwrap_or_else(|| format!("{m}_{}", to_snake_raw(&path_template)));

            let requires_auth = if let Some(sec) = op.get("security").and_then(Value::as_sequence) {
                !sec.is_empty()
            } else {
                path_template != "/health"
            };

            let variant_hint = to_pascal_ident(&id);
            let variant = alloc_unique_name(&variant_hint, &mut used_variants);

            ops.push(OpEntry {
                id,
                variant,
                method: m.to_ascii_uppercase(),
                path_template: path_template.clone(),
                requires_auth,
            });
        }
    }

    let mut out = String::new();
    out.push_str("// @generated by rust/vesper-client/build.rs from api/openapi.yaml\n\n");
    let _ = writeln!(
        out,
        "pub const OPENAPI_SPEC_VERSION: &str = \"{}\";",
        escape_rust_str(spec_version)
    );
    let _ = writeln!(out, "pub const SCHEMA_COUNT: usize = {schema_count};");
    let _ = writeln!(out, "pub const OPERATION_COUNT: usize = {};\n", ops.len());

    out.push_str(
        "#[derive(Debug, Clone, Copy, PartialEq, Eq)]\n\
         pub struct OperationSpec {\n\
             pub id: &'static str,\n\
             pub method: &'static str,\n\
             pub path_template: &'static str,\n\
             pub requires_auth: bool,\n\
         }\n\n",
    );

    out.push_str("pub const OPERATIONS: &[OperationSpec] = &[\n");
    for op in &ops {
        let _ = writeln!(
            out,
            "    OperationSpec {{ id: \"{}\", method: \"{}\", path_template: \"{}\", requires_auth: {} }},",
            escape_rust_str(&op.id),
            escape_rust_str(&op.method),
            escape_rust_str(&op.path_template),
            op.requires_auth
        );
    }
    out.push_str("];\n\n");

    out.push_str(
        "pub fn find_operation(id: &str) -> Option<&'static OperationSpec> {\n\
             OPERATIONS.iter().find(|op| op.id == id)\n\
         }\n\n",
    );

    out.push_str("#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]\n");
    out.push_str("pub enum ApiOperationId {\n");
    for op in &ops {
        let _ = writeln!(out, "    {},", op.variant);
    }
    out.push_str("}\n\n");

    out.push_str("impl ApiOperationId {\n");
    out.push_str("    pub fn as_str(self) -> &'static str {\n");
    out.push_str("        match self {\n");
    for op in &ops {
        let _ = writeln!(
            out,
            "            Self::{} => \"{}\",",
            op.variant,
            escape_rust_str(&op.id)
        );
    }
    out.push_str("        }\n    }\n\n");

    out.push_str("    pub fn spec(self) -> &'static OperationSpec {\n");
    out.push_str("        match self {\n");
    for (idx, op) in ops.iter().enumerate() {
        let _ = writeln!(
            out,
            "            Self::{} => &OPERATIONS[{idx}],",
            op.variant
        );
    }
    out.push_str("        }\n    }\n}\n\n");

    out.push_str(
        "fn percent_encode_component(input: &str) -> String {\n\
             let mut out = String::with_capacity(input.len());\n\
             for b in input.bytes() {\n\
                 if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~') {\n\
                     out.push(b as char);\n\
                 } else {\n\
                     const HEX: &[u8; 16] = b\"0123456789ABCDEF\";\n\
                     out.push('%');\n\
                     out.push(HEX[(b >> 4) as usize] as char);\n\
                     out.push(HEX[(b & 0x0f) as usize] as char);\n\
                 }\n\
             }\n\
             out\n\
         }\n\n\
         /// Builds a `/api/v1/...` path (with optional query string) from an OpenAPI path template,\n\
         /// percent-encoding every path segment and query parameter.\n\
         pub fn build_operation_path(\n\
             template: &str,\n\
             path_params: &[(&str, &str)],\n\
             query_params: &[(&str, &str)],\n\
         ) -> String {\n\
             let mut path = template.to_string();\n\
             for (name, value) in path_params {\n\
                 let placeholder = format!(\"{{{name}}}\");\n\
                 let encoded = percent_encode_component(value);\n\
                 path = path.replace(&placeholder, &encoded);\n\
             }\n\
             if !path.starts_with(\"/api/v1/\") && path != \"/api/v1\" {\n\
                 if path.starts_with('/') {\n\
                     path = format!(\"/api/v1{path}\");\n\
                 } else {\n\
                     path = format!(\"/api/v1/{path}\");\n\
                 }\n\
             }\n\
             if !query_params.is_empty() {\n\
                 path.push('?');\n\
                 for (idx, (k, v)) in query_params.iter().enumerate() {\n\
                     if idx > 0 {\n\
                         path.push('&');\n\
                     }\n\
                     path.push_str(&percent_encode_component(k));\n\
                     path.push('=');\n\
                     path.push_str(&percent_encode_component(v));\n\
                 }\n\
             }\n\
             path\n\
         }\n",
    );

    out
}

// ---------------------------------------------------------------------------
// Identifier helpers
// ---------------------------------------------------------------------------

fn to_pascal_ident(raw: &str) -> String {
    let mut out = String::new();
    let mut capitalize_next = true;
    for ch in raw.chars() {
        if ch.is_ascii_alphanumeric() {
            if capitalize_next {
                out.push(ch.to_ascii_uppercase());
                capitalize_next = false;
            } else {
                out.push(ch);
            }
        } else {
            capitalize_next = true;
        }
    }
    if out.is_empty() {
        out.push_str("Item");
    }
    if out.as_bytes()[0].is_ascii_digit() {
        out.insert(0, 'V');
    }
    if is_rust_keyword(&out) || out == "Self" {
        out.push_str("Type");
    }
    out
}

fn to_snake_raw(raw: &str) -> String {
    let mut out = String::new();
    let mut prev_is_lower_or_digit = false;
    let mut prev_is_underscore = true;
    for ch in raw.chars() {
        if ch.is_ascii_alphanumeric() {
            if ch.is_ascii_uppercase() {
                if prev_is_lower_or_digit && !prev_is_underscore {
                    out.push('_');
                }
                out.push(ch.to_ascii_lowercase());
                prev_is_lower_or_digit = false;
                prev_is_underscore = false;
            } else {
                out.push(ch);
                prev_is_lower_or_digit = true;
                prev_is_underscore = false;
            }
        } else if !prev_is_underscore {
            out.push('_');
            prev_is_underscore = true;
            prev_is_lower_or_digit = false;
        }
    }
    let trimmed = out.trim_matches('_').to_string();
    if trimmed.is_empty() {
        "field".to_string()
    } else if trimmed.as_bytes()[0].is_ascii_digit() {
        format!("f_{trimmed}")
    } else {
        trimmed
    }
}

fn to_snake_field_ident(raw: &str) -> String {
    let ident = to_snake_raw(raw);
    escape_field_ident(&ident)
}

fn escape_field_ident(ident: &str) -> String {
    match ident {
        "self" | "Self" | "super" | "crate" => format!("{ident}_"),
        s if is_rust_keyword(s) => format!("r#{s}"),
        s => s.to_string(),
    }
}

fn is_rust_keyword(s: &str) -> bool {
    matches!(
        s,
        "as" | "async"
            | "await"
            | "break"
            | "const"
            | "continue"
            | "crate"
            | "dyn"
            | "else"
            | "enum"
            | "extern"
            | "false"
            | "fn"
            | "for"
            | "gen"
            | "if"
            | "impl"
            | "in"
            | "let"
            | "loop"
            | "match"
            | "mod"
            | "move"
            | "mut"
            | "pub"
            | "ref"
            | "return"
            | "self"
            | "Self"
            | "static"
            | "struct"
            | "super"
            | "trait"
            | "true"
            | "type"
            | "unsafe"
            | "use"
            | "where"
            | "while"
            | "abstract"
            | "become"
            | "box"
            | "do"
            | "final"
            | "macro"
            | "override"
            | "priv"
            | "try"
            | "typeof"
            | "unsized"
            | "virtual"
            | "yield"
    )
}

fn alloc_unique_name(base: &str, used: &mut HashSet<String>) -> String {
    if used.insert(base.to_string()) {
        return base.to_string();
    }
    let mut n = 2usize;
    loop {
        let candidate = format!("{base}{n}");
        if used.insert(candidate.clone()) {
            return candidate;
        }
        n += 1;
    }
}

fn alloc_unique_field_ident(base: &str, used: &mut HashSet<String>) -> String {
    if used.insert(base.to_string()) {
        return base.to_string();
    }
    let raw = base.strip_prefix("r#").unwrap_or(base);
    let mut n = 2usize;
    loop {
        let candidate = escape_field_ident(&format!("{raw}_{n}"));
        if used.insert(candidate.clone()) {
            return candidate;
        }
        n += 1;
    }
}

fn escape_rust_str(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c => out.push(c),
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Domain API DTO schema codegen (`domain-api-schemas.yaml`)
// ---------------------------------------------------------------------------

#[derive(serde::Deserialize)]
struct DomainSchemaDoc {
    #[serde(default)]
    enums: Vec<DomainEnumSpec>,
    #[serde(default)]
    structs: Vec<DomainStructSpec>,
}

#[derive(serde::Deserialize)]
struct DomainEnumSpec {
    name: String,
    #[serde(default)]
    rust_owned: bool,
    #[serde(default)]
    cases: Vec<DomainEnumCase>,
}

#[derive(serde::Deserialize)]
struct DomainEnumCase {
    name: String,
    #[serde(default)]
    raw: Option<String>,
}

#[derive(serde::Deserialize)]
struct DomainStructSpec {
    name: String,
    #[serde(default)]
    rust_owned: bool,
    #[serde(default)]
    has_public_init: bool,
    #[serde(default)]
    fields: Vec<DomainFieldSpec>,
}

#[derive(serde::Deserialize)]
struct DomainFieldSpec {
    name: String,
    #[serde(rename = "type")]
    ty: String,
    #[serde(default)]
    json_key: Option<String>,
    #[serde(default)]
    init_default: Option<String>,
    #[serde(default)]
    decode_fallback: Option<String>,
}

fn generate_domain_schemas(raw_yaml: &str) -> String {
    let doc: DomainSchemaDoc =
        serde_yaml::from_str(raw_yaml).expect("failed to parse domain-api-schemas.yaml");

    let defined_enums: HashSet<String> = doc.enums.iter().map(|e| e.name.clone()).collect();
    let defined_structs: HashSet<String> = doc.structs.iter().map(|s| s.name.clone()).collect();
    let mut defined_all = defined_enums.clone();
    defined_all.extend(defined_structs.iter().cloned());

    let mut out = String::with_capacity(64 * 1024);
    out.push_str("// @generated by rust/vesper-client/build.rs from domain-api-schemas.yaml\n");
    out.push_str("use serde::{Deserialize, Serialize};\n\n");
    let _ = writeln!(
        out,
        "pub const DOMAIN_ENUM_COUNT: usize = {};",
        doc.enums.len()
    );
    let _ = writeln!(
        out,
        "pub const DOMAIN_STRUCT_COUNT: usize = {};\n",
        doc.structs.len()
    );

    out.push_str(DOMAIN_INT_DECL);
    let mut fallback_fns = String::new();

    for e in &doc.enums {
        out.push_str("#[derive(Debug, Clone, PartialEq, Eq, Hash, Default, Serialize, Deserialize");
        out.push_str(if e.rust_owned {
            ", uniffi::Enum)]\n"
        } else {
            ")]\n"
        });
        let _ = writeln!(out, "pub enum {} {{", e.name);
        let mut used_variants = HashSet::new();
        for (idx, c) in e.cases.iter().enumerate() {
            let raw = c.raw.as_deref().unwrap_or(&c.name);
            let variant = alloc_unique_name(&to_pascal_ident(&c.name), &mut used_variants);
            if idx == 0 {
                out.push_str("    #[default]\n");
            }
            let _ = writeln!(out, "    #[serde(rename = \"{}\")]", escape_rust_str(raw));
            let _ = writeln!(out, "    {variant},");
        }
        out.push_str("}\n\n");
    }

    for s in &doc.structs {
        out.push_str("#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize");
        out.push_str(if s.rust_owned {
            ", uniffi::Record)]\n"
        } else {
            ")]\n"
        });
        out.push_str("#[serde(default)]\n");
        let _ = writeln!(out, "pub struct {} {{", s.name);
        let mut used_fields = HashSet::new();
        for f in &s.fields {
            let snake = to_snake_raw(&f.name);
            let ident = alloc_unique_field_ident(&escape_field_ident(&snake), &mut used_fields);
            let wire = f.json_key.as_deref().unwrap_or(&f.name);
            let _ = writeln!(out, "    #[serde(rename = \"{}\")]", escape_rust_str(wire));
            let rust_ty = if s.rust_owned {
                swift_type_to_uniffi(&f.ty, &s.name, &defined_all)
            } else {
                swift_type_to_rust(&f.ty, &s.name, &defined_all)
            };
            if s.rust_owned {
                // Swift's `Codable` omits a nil optional rather than writing `null`, and request
                // bodies go to handlers whose non-optional fields reject `null`.
                if f.ty.trim().ends_with('?') {
                    out.push_str("    #[serde(skip_serializing_if = \"Option::is_none\")]\n");
                }
                // Swift's generated init defaulted optionals to nil unless the type declared
                // its own init; keep that so existing call sites still compile.
                let implicit_nil =
                    (!s.has_public_init && f.ty.trim().ends_with('?')).then_some("nil");
                if let Some(default) = f
                    .init_default
                    .as_deref()
                    .or(implicit_nil)
                    .and_then(|d| uniffi_default(d, &f.ty))
                {
                    let _ = writeln!(out, "    #[uniffi({default})]");
                }
                // The Swift decoder this record replaced fell back to `decode_fallback` for a
                // missing key; the container's derived `Default` only knows zero values.
                if let Some(expr) = f
                    .decode_fallback
                    .as_deref()
                    .and_then(|d| serde_fallback(d, &f.ty))
                {
                    let func = format!(
                        "domain_fallback_{}_{}",
                        to_snake_raw(&s.name),
                        ident.trim_start_matches("r#")
                    );
                    let _ = writeln!(out, "    #[serde(default = \"{func}\")]");
                    let _ = writeln!(fallback_fns, "fn {func}() -> {rust_ty} {{ {expr} }}");
                }
            }
            let _ = writeln!(out, "    pub {ident}: {rust_ty},");
        }
        out.push_str("}\n\n");
    }

    out.push_str(&fallback_fns);
    out
}

/// Translates a Swift `decode_fallback` literal into the Rust expression a rust-owned field's
/// serde default returns, or `None` when the type's zero value already matches or the fallback
/// is an expression over other fields that serde can't evaluate.
fn serde_fallback(swift: &str, ty: &str) -> Option<String> {
    let d = swift.trim();
    match ty.trim() {
        "String" if d.len() > 2 && d.starts_with('"') && d.ends_with('"') && !d.contains('\\') => {
            Some(format!("{d}.to_string()"))
        }
        "Bool" if d == "true" => Some("true".to_string()),
        "Int" => d
            .parse::<i64>()
            .ok()
            .filter(|n| *n != 0)
            .map(|n| format!("DomainInt({n})")),
        "Int64" => d
            .parse::<i64>()
            .ok()
            .filter(|n| *n != 0)
            .map(|n| n.to_string()),
        "Double" => d
            .parse::<f64>()
            .ok()
            .filter(|n| *n != 0.0)
            .map(|n| format!("{n:?}")),
        _ => None,
    }
}

/// Swift's `Int` is 64-bit on every Apple target Vesper ships, so rust-owned records carry it
/// as `i64` behind a custom type that `uniffi.toml` lifts to Swift `Int`. Without it every
/// flipped field would surface as `Int64` and break the Swift call sites.
const DOMAIN_INT_DECL: &str = r#"/// A Swift `Int` field of a rust-owned domain record (`Int` in Swift, `i64` on the wire).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct DomainInt(pub i64);

uniffi::custom_type!(DomainInt, i64, {
    lower: |v| v.0,
    try_lift: |v| Ok(DomainInt(v)),
});

"#;

/// Maps a Swift type of a rust-owned record to a type UniFFI can carry. Panics on shapes it
/// can't, so a bad `rust_owned` flag fails the build instead of producing a lossy record.
fn swift_type_to_uniffi(ty: &str, self_struct: &str, defined: &HashSet<String>) -> String {
    let t = ty.trim();
    if let Some(inner) = t.strip_suffix('?') {
        return format!(
            "Option<{}>",
            swift_type_to_uniffi(inner, self_struct, defined)
        );
    }
    if let Some(inner) = t.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
        if let Some((k, v)) = split_swift_dict(inner) {
            assert_eq!(
                k, "String",
                "{self_struct}: rust_owned maps need String keys, got {t}"
            );
            let rv = swift_type_to_uniffi(v, self_struct, defined);
            return format!("std::collections::HashMap<String, {rv}>");
        }
        return format!("Vec<{}>", swift_type_to_uniffi(inner, self_struct, defined));
    }
    match t {
        "String" => "String".to_string(),
        "Int" => "DomainInt".to_string(),
        "Int64" => "i64".to_string(),
        "Double" => "f64".to_string(),
        "Bool" => "bool".to_string(),
        other if defined.contains(other) && other != self_struct => other.to_string(),
        other => panic!("{self_struct}: type {other} can't be rust_owned"),
    }
}

/// Translates a Swift `init_default` into a `#[uniffi(...)]` default argument, or `None` when
/// UniFFI's Swift backend can't express it (enum cases, nested records, expressions).
fn uniffi_default(swift: &str, ty: &str) -> Option<String> {
    let d = swift.trim();
    let base = ty.trim();
    if d == "nil" && base.ends_with('?') {
        return Some("default = None".to_string());
    }
    if base.ends_with('?') {
        return None;
    }
    match base {
        "String" if d.starts_with('"') && d.ends_with('"') && !d.contains('\\') => {
            Some(format!("default = {d}"))
        }
        "Bool" if d == "true" || d == "false" => Some(format!("default = {d}")),
        // `uniffi-bindgen generate` fixes the `Int64(N)` UniFFI writes for DomainInt.
        "Int" | "Int64" if d.parse::<u64>().is_ok() => Some(format!("default = {d}")),
        "Double" if !d.starts_with('-') && d.parse::<f64>().is_ok() => Some(if d.contains('.') {
            format!("default = {d}")
        } else {
            format!("default = {d}.0")
        }),
        _ if base.starts_with('[') && (d == "[]" || d == "[:]") => Some("default".to_string()),
        _ => None,
    }
}

fn swift_type_to_rust(ty: &str, self_struct: &str, defined: &HashSet<String>) -> String {
    let t = ty.trim();
    if let Some(inner) = t.strip_suffix('?') {
        let mapped = swift_type_to_rust(inner, self_struct, defined);
        if mapped == self_struct {
            return format!("Option<Box<{mapped}>>");
        }
        return format!("Option<{mapped}>");
    }
    if let Some(inner) = t.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
        if let Some((k, v)) = split_swift_dict(inner) {
            let rk = swift_type_to_rust(k, self_struct, defined);
            let rv = swift_type_to_rust(v, self_struct, defined);
            return format!("std::collections::BTreeMap<{rk}, {rv}>");
        }
        let rv = swift_type_to_rust(inner, self_struct, defined);
        return format!("Vec<{rv}>");
    }
    if let Some(inner) = t.strip_prefix("Set<").and_then(|s| s.strip_suffix('>')) {
        let rv = swift_type_to_rust(inner, self_struct, defined);
        return format!("Vec<{rv}>");
    }
    match t {
        "String" | "Date" | "URL" | "UUID" => "String".to_string(),
        "Int" | "Int64" | "Int32" => "i64".to_string(),
        "UInt" | "UInt64" | "UInt32" => "u64".to_string(),
        "Double" | "Float" | "TimeInterval" => "f64".to_string(),
        "Bool" => "bool".to_string(),
        "Data" => "Vec<u8>".to_string(),
        "JSONValue" | "APIEmpty" => "serde_json::Value".to_string(),
        other => {
            if defined.contains(other) {
                if other == self_struct {
                    format!("Box<{other}>")
                } else {
                    other.to_string()
                }
            } else {
                "serde_json::Value".to_string()
            }
        }
    }
}

fn split_swift_dict(inner: &str) -> Option<(&str, &str)> {
    let mut depth = 0usize;
    for (idx, ch) in inner.char_indices() {
        match ch {
            '[' | '<' | '(' => depth += 1,
            ']' | '>' | ')' => depth = depth.saturating_sub(1),
            ':' if depth == 0 => {
                return Some((inner[..idx].trim(), inner[idx + 1..].trim()));
            }
            _ => {}
        }
    }
    None
}

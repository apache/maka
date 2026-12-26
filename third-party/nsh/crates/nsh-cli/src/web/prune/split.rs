//! Splitting the web runtime into a main module and side modules.
//!
//! [`split`] makes the main module from what the first screen needs and a
//! side module for what the gates loaded later need, which the page loads
//! (`nsh.js`'s `loadSides`) before the code that uses them runs.
//!
//! A runtime whose crates call JS through wasm-bindgen is split before
//! wasm-bindgen runs, which then runs on the main module alone
//! (`web::link`): what wasm-bindgen reads or rewrites stays in the main
//! module, so the side modules hold none of it.

use std::{collections::BTreeMap, ops::Range};

use anyhow::{Context as _, bail, ensure};
use wasmparser::{
    ExternalKind, Operator, Parser, Payload, RelocationEntry, RelocationType, TypeRef, ValType,
};

use super::{
    Module, check, dropped_custom, put_limits, put_sleb, put_uleb, put_uleb5, read_u32, read_uleb5,
};

/// The main module and the side modules [`split`] made.
pub(crate) struct Split {
    /// The main module.
    pub(crate) main: Vec<u8>,
    /// The side modules: the gates' (in the order the gates were given),
    /// then the shared ones.
    pub(crate) sides: Vec<Side>,
}

/// A side module.
pub(crate) struct Side {
    /// Its name: its gate's, or `nsh_shared_<digest of its gates>`; the
    /// module name the modules importing from it use.
    pub(crate) name: String,
    /// The gate it exports, for a gate's module.
    pub(crate) gate: Option<String>,
    /// The lazy gates whose code it holds: its gate, or the gates sharing
    /// it, in the given order.
    pub(crate) gates: Vec<String>,
    /// The side modules it imports from: loaded before it.
    pub(crate) needs: Vec<String>,
    /// The module.
    pub(crate) bytes: Vec<u8>,
}

/// Who has a function or a byte: no module ([`NONE`]), the main module
/// ([`MAIN`]), or the side module of the set of lazy gates whose bits are
/// set.
type Owner = u128;
const NONE: Owner = 0;
const MAIN: Owner = 1 << 127;
/// The main module's export of its function table, which side modules
/// import: NSH's own name, as its globals' and functions' (`__nsh_g<i>`,
/// `__nsh_f<i>`), as wasm-bindgen removes the linker's
/// (`__indirect_function_table`).
pub(crate) const TABLE: &str = "__nsh_table";
/// Lazy gates past this many are kept in the main module: the smallest
/// ([`fit_lazy`]).
const MAX_LAZY: usize = 127;
/// The fewest bytes of code and data a module of what several gates share
/// has: less goes to the main module (a request of its own, with a copy of
/// the types, costs more than the bytes).
const MIN_SHARED: usize = 32 * 1024;

/// Splits a runtime linked with `--emit-relocs` into a main module that
/// keeps `main_exports` (what [`prune`](super::prune) keeps) and side
/// modules for `lazy_gates` ([module docs](self)). With `bindgen`,
/// wasm-bindgen runs on the main module afterwards
/// ([`Module::bindgen_callers`]).
///
/// A lazy gate the main module reaches anyway stays an export of the main
/// module and gets no side module.
pub(crate) fn split(
    wasm: &[u8],
    main_exports: &[&str],
    lazy_gates: &[&str],
    bindgen: bool,
) -> anyhow::Result<Split> {
    let module = Module::parse(wasm)?;
    let extra = Extra::parse(wasm)?;
    let export = |name: &str| -> anyhow::Result<u32> {
        module
            .exports
            .iter()
            .find(|e| e.name == name && e.kind == ExternalKind::Func)
            .map(|e| e.index)
            .with_context(|| format!("the web runtime exports no `{name}`"))
    };
    let mut roots = Vec::new();
    for name in main_exports {
        if let Ok(func) = export(name) {
            roots.push(func);
        } else {
            ensure!(
                module.exports.iter().any(|e| e.name == *name),
                "the web runtime exports no `{name}`"
            );
        }
    }
    let body_relocs = module.body_relocs()?;
    if bindgen {
        roots.extend(module.bindgen_callers(&body_relocs)?);
    }
    let candidates: Vec<u32> = lazy_gates
        .iter()
        .map(|g| export(g))
        .collect::<Result<_, _>>()?;
    let fits = fit_lazy(&module, &roots, &candidates)?;
    let mut kept_main: Vec<&str> = Vec::new();
    let mut lazy: Vec<&str> = Vec::new();
    for ((gate, func), fits) in lazy_gates.iter().zip(&candidates).zip(fits) {
        if fits {
            lazy.push(gate);
        } else {
            roots.push(*func);
            kept_main.push(gate);
        }
    }
    let gates: Vec<u32> = lazy.iter().map(|g| export(g)).collect::<Result<_, _>>()?;

    // Who reaches what: the main module first, then each gate. What a set
    // of several gates shares that is too small to be worth a request of
    // its own goes to the main module, with what it reaches.
    let base = module.data_low();
    let marks: Vec<super::Live> = gates
        .iter()
        .map(|&gate| module.mark_from(vec![gate], Vec::new()))
        .collect::<Result<_, _>>()?;
    let mut data_roots = Vec::new();
    let (funcs, bytes) = loop {
        let main = module.mark_from(roots.clone(), data_roots.clone())?;
        let (funcs, bytes) = owners(&module, &main, &marks);
        let mut size: BTreeMap<Owner, usize> = BTreeMap::new();
        for (func, owner) in funcs.iter().enumerate() {
            if owner.count_ones() > 1 && *owner != MAIN {
                let defined = func - module.imported_funcs as usize;
                *size.entry(*owner).or_default() += module.bodies[defined].len();
            }
        }
        for owner in &bytes {
            if owner.count_ones() > 1 && *owner != MAIN {
                *size.entry(*owner).or_default() += 1;
            }
        }
        // Only a small set whose code and data call nothing outside it and
        // the main module: the main module then grows by it alone.
        let mut leaf: BTreeMap<Owner, bool> = size.keys().map(|o| (*o, true)).collect();
        let mut call = |owner: Owner, entry: &RelocationEntry| -> anyhow::Result<()> {
            if matches!(
                entry.ty,
                RelocationType::FunctionIndexLeb | RelocationType::FunctionIndexI32
            ) {
                let callee = funcs[module.func_of(entry)? as usize];
                if callee != owner && callee != MAIN && callee != NONE {
                    leaf.insert(owner, false);
                }
            }
            Ok(())
        };
        for (func, owner) in funcs.iter().enumerate() {
            if size.contains_key(owner) {
                let defined = func - module.imported_funcs as usize;
                for entry in &module.code_relocs[body_relocs[defined].clone()] {
                    call(*owner, entry)?;
                }
            }
        }
        for reloc in &module.data_relocs {
            let owner = bytes[(reloc.address - base) as usize];
            if size.contains_key(&owner) {
                call(owner, &reloc.entry)?;
            }
        }
        let small = |owner: Owner| {
            size.get(&owner).is_some_and(|s| *s < MIN_SHARED) && leaf.get(&owner) == Some(&true)
        };
        let mut grew = false;
        for (func, owner) in funcs.iter().enumerate() {
            if small(*owner) {
                roots.push(func as u32);
                grew = true;
            }
        }
        for mark in &marks {
            for &range @ (_, start, end, _) in &mark.data {
                if (start..end).any(|at| small(bytes[(at - base) as usize])) {
                    data_roots.push(range);
                    grew = true;
                }
            }
        }
        if !grew {
            break (funcs, bytes);
        }
    };

    // The main module's function indices: imports keep theirs.
    let mut remap = vec![u32::MAX; module.func_count()];
    let mut next = 0;
    for (func, slot) in remap.iter_mut().enumerate() {
        if func < module.imported_funcs as usize || funcs[func] == MAIN {
            *slot = next;
            next += 1;
        }
    }

    // The side modules: every set of gates something belongs to.
    let mut owners: Vec<Owner> = funcs
        .iter()
        .chain(&bytes)
        .copied()
        .filter(|o| *o != NONE && *o != MAIN)
        .collect();
    owners.sort_unstable();
    owners.dedup();
    let name_of = |owner: Owner| -> String {
        if owner.count_ones() == 1 {
            return lazy[owner.trailing_zeros() as usize].to_owned();
        }
        // Named by its gates, so a module's name (and file) stays while
        // they do.
        let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
        for (k, gate) in lazy.iter().enumerate() {
            if owner & (1 << k) != 0 {
                for byte in gate.bytes().chain([0]) {
                    hash = (hash ^ u64::from(byte)).wrapping_mul(0x100_0000_01b3);
                }
            }
        }
        format!("nsh_shared_{hash:016x}")
    };
    let mut exported = vec![false; module.func_count()];
    let mut plans = Vec::new();
    for &owner in &owners {
        plans.push(Plan::new(
            &module,
            &body_relocs,
            &funcs,
            &bytes,
            owner,
            &mut exported,
        )?);
    }
    let mut sides = Vec::new();
    for plan in &plans {
        let gate = (plan.owner.count_ones() == 1).then(|| {
            let k = plan.owner.trailing_zeros() as usize;
            (gates[k], lazy[k])
        });
        let name = name_of(plan.owner);
        let out = plan.write(
            &module,
            &extra,
            &body_relocs,
            &bytes,
            &exported,
            gate,
            &name_of,
        )?;
        wasmparser::Validator::new()
            .validate_all(&out)
            .with_context(|| format!("the side module `{name}` is not valid"))?;
        let mut needs: Vec<String> = plan.from.iter().map(|o| name_of(*o)).collect();
        needs.sort();
        let users = (0..lazy.len())
            .filter(|&k| plan.owner & (1 << k) != 0)
            .map(|k| lazy[k].to_owned())
            .collect();
        sides.push(Side {
            name,
            gate: gate.map(|(_, g)| g.to_owned()),
            gates: users,
            needs,
            bytes: out,
        });
    }
    // Gates' modules first, in the given order; then the shared ones.
    sides.sort_by_key(|side| match &side.gate {
        Some(gate) => (
            0,
            lazy.iter().position(|g| g == gate).unwrap_or(0),
            String::new(),
        ),
        None => (1, 0, side.name.clone()),
    });

    let kept: Vec<&str> = module
        .exports
        .iter()
        .filter(|e| {
            e.kind != ExternalKind::Func
                || main_exports.contains(&e.name)
                || kept_main.contains(&e.name)
                || (lazy_gates.contains(&e.name) && funcs[e.index as usize] == MAIN)
        })
        .map(|e| e.name)
        .collect();
    let out = write_main(
        &module,
        &extra,
        &body_relocs,
        &funcs,
        &bytes,
        &remap,
        &exported,
        &kept,
        bindgen,
    )?;
    wasmparser::Validator::new()
        .validate_all(&out)
        .context("the main module is not valid")?;
    Ok(Split { main: out, sides })
}

/// Checks that `processed`, what wasm-bindgen made of `main` (a main module
/// [`split`] for it), still has what the side modules import from it, as
/// they import it: the memory and the function table, at least as large,
/// the table's slots `main` fills and no other (the side modules fill the
/// others), each with a function of the same type (side modules call them
/// by it) unless wasm-bindgen put an import of its glue there, and the `__nsh_g*` globals and `__nsh_f*` functions, of the
/// same types, the globals with the same initial values (the stack
/// pointer's among them). Its data stays where `main`'s was: the side
/// modules' data is at fixed addresses next to it.
pub(crate) fn check_processed(main: &[u8], processed: &[u8]) -> anyhow::Result<()> {
    let before = SharedExports::read(main)?;
    let after = SharedExports::read(processed)?;
    for (name, item) in &before.exports {
        let Some(found) = after.exports.get(name) else {
            bail!("wasm-bindgen left out the main module's `{name}`, which side modules import");
        };
        let kept = match (item, found) {
            (Shared::Memory(was), Shared::Memory(is)) | (Shared::Table(was), Shared::Table(is)) => {
                is >= was
            }
            _ => item == found,
        };
        ensure!(
            kept,
            "wasm-bindgen changed the main module's `{name}`, which side modules import"
        );
    }
    ensure!(
        before.slots.keys().eq(after.slots.keys()),
        "wasm-bindgen changed which slots of the main module's function table it fills"
    );
    // wasm-bindgen replaces the functions describing a closure or a cast
    // with imports of the JS it makes for them, of other types, in their
    // slots too: it does so without the split, and only its glue calls
    // them, so the side modules do not.
    if let Some(slot) = before
        .slots
        .iter()
        .find(|&(slot, ty)| after.slots[slot] != *ty && !after.glue.contains(slot))
        .map(|(slot, _)| slot)
    {
        bail!(
            "wasm-bindgen changed the type of the function in slot {slot} of the main module's function table"
        );
    }
    let data = merged(before.data);
    if let Some((start, end)) = after
        .data
        .into_iter()
        .find(|&(start, end)| !data.iter().any(|&(s, e)| s <= start && end <= e))
    {
        bail!(
            "wasm-bindgen put data at {start}..{end} in the main module's memory, outside its data, where side modules' data may be"
        );
    }
    Ok(())
}

/// `ranges` sorted and with the adjacent and overlapping ones joined.
fn merged(mut ranges: Vec<(u64, u64)>) -> Vec<(u64, u64)> {
    ranges.sort_unstable();
    let mut out: Vec<(u64, u64)> = Vec::new();
    for (start, end) in ranges {
        match out.last_mut() {
            Some(last) if start <= last.1 => last.1 = last.1.max(end),
            _ => out.push((start, end)),
        }
    }
    out
}

/// What side modules import from a main module ([`check_processed`]).
#[derive(PartialEq)]
enum Shared {
    Memory(u64),
    Table(u64),
    Global(wasmparser::GlobalType, Option<i32>),
    Func(wasmparser::FuncType),
}

struct SharedExports {
    exports: BTreeMap<String, Shared>,
    /// The slots of the exported function table its element segments fill,
    /// with the type of the function in each, when it names one.
    slots: BTreeMap<u32, Option<wasmparser::FuncType>>,
    /// The slots of the exported function table filled with an imported
    /// function.
    glue: std::collections::BTreeSet<u32>,
    /// Where its active data segments are in memory 0: start, end.
    data: Vec<(u64, u64)>,
}

impl SharedExports {
    fn read(wasm: &[u8]) -> anyhow::Result<Self> {
        let mut types = Vec::new();
        let mut funcs = Vec::new();
        let mut globals = Vec::new();
        let mut memories = Vec::new();
        let mut tables = Vec::new();
        let mut exports = Vec::new();
        let mut segments = Vec::new();
        let mut imported = 0;
        let mut data = Vec::new();
        for payload in Parser::new(0).parse_all(wasm) {
            match payload? {
                Payload::TypeSection(reader) => {
                    for ty in reader.into_iter_err_on_gc_types() {
                        types.push(ty?);
                    }
                }
                Payload::ImportSection(reader) => {
                    for import in reader.into_imports() {
                        match import?.ty {
                            TypeRef::Func(ty) | TypeRef::FuncExact(ty) => {
                                funcs.push(ty);
                                imported += 1;
                            }
                            TypeRef::Memory(memory) => memories.push(memory.initial),
                            TypeRef::Table(table) => tables.push(table.initial),
                            TypeRef::Global(_) => bail!("the main module imports globals"),
                            TypeRef::Tag(_) => {}
                        }
                    }
                }
                Payload::FunctionSection(reader) => {
                    for ty in reader {
                        funcs.push(ty?);
                    }
                }
                Payload::TableSection(reader) => {
                    for table in reader {
                        tables.push(table?.ty.initial);
                    }
                }
                Payload::MemorySection(reader) => {
                    for memory in reader {
                        memories.push(memory?.initial);
                    }
                }
                Payload::GlobalSection(reader) => {
                    for global in reader {
                        let global = global?;
                        let value = match global.init_expr.get_operators_reader().read()? {
                            Operator::I32Const { value } => Some(value),
                            _ => None,
                        };
                        globals.push((global.ty, value));
                    }
                }
                Payload::ExportSection(reader) => {
                    for export in reader {
                        let export = export?;
                        exports.push((export.name.to_owned(), export.kind, export.index));
                    }
                }
                Payload::ElementSection(reader) => {
                    for element in reader {
                        let element = element?;
                        let wasmparser::ElementKind::Active {
                            table_index,
                            offset_expr,
                        } = element.kind
                        else {
                            continue;
                        };
                        // Each item: `None` for an empty slot, else the type
                        // of its function, when it names one.
                        let type_of = |func: u32| {
                            let ty = funcs
                                .get(func as usize)
                                .and_then(|&ty| types.get(ty as usize));
                            ty.cloned()
                                .context("a function of the main module has no type")
                        };
                        let mut glue = Vec::new();
                        let filled: Vec<Option<Option<wasmparser::FuncType>>> = match element.items
                        {
                            wasmparser::ElementItems::Functions(items) => items
                                .into_iter()
                                .enumerate()
                                .map(|(at, f)| {
                                    let f = f?;
                                    if f < imported {
                                        glue.push(at as u32);
                                    }
                                    anyhow::Ok(Some(Some(type_of(f)?)))
                                })
                                .collect::<Result<_, _>>()?,
                            wasmparser::ElementItems::Expressions(_, items) => items
                                .into_iter()
                                .enumerate()
                                .map(|(at, item)| {
                                    Ok(match item?.get_operators_reader().read()? {
                                        Operator::RefNull { .. } => None,
                                        Operator::RefFunc { function_index } => {
                                            if function_index < imported {
                                                glue.push(at as u32);
                                            }
                                            Some(Some(type_of(function_index)?))
                                        }
                                        _ => Some(None),
                                    })
                                })
                                .collect::<anyhow::Result<_>>()?,
                        };
                        let offset = super::i32_const(&offset_expr)? as u32;
                        segments.push((table_index.unwrap_or(0), offset, filled, glue));
                    }
                }
                Payload::DataSection(reader) => {
                    for segment in reader {
                        let segment = segment?;
                        if let wasmparser::DataKind::Active {
                            memory_index: 0,
                            offset_expr,
                        } = segment.kind
                        {
                            let start = u64::from(super::i32_const(&offset_expr)? as u32);
                            data.push((start, start + segment.data.len() as u64));
                        }
                    }
                }
                _ => {}
            }
        }
        let mut shared = SharedExports {
            exports: BTreeMap::new(),
            slots: BTreeMap::new(),
            glue: Default::default(),
            data,
        };
        for (name, kind, index) in exports {
            let index = index as usize;
            let item = match kind {
                ExternalKind::Memory if name == "memory" => Shared::Memory(memories[index]),
                ExternalKind::Table if name == TABLE => {
                    for (table, offset, filled, glue) in &segments {
                        if *table as usize == index {
                            shared.glue.extend(glue.iter().map(|at| offset + at));
                            shared.slots.extend(filled.iter().zip(*offset..).filter_map(
                                |(item, slot)| item.as_ref().map(|ty| (slot, ty.clone())),
                            ));
                        }
                    }
                    Shared::Table(tables[index])
                }
                ExternalKind::Global if name.starts_with("__nsh_g") => {
                    let (ty, value) = globals[index];
                    Shared::Global(ty, value)
                }
                ExternalKind::Func if name.starts_with("__nsh_f") => {
                    let ty = types
                        .get(funcs[index] as usize)
                        .context("a function of the main module has no type")?;
                    Shared::Func(ty.clone())
                }
                _ => continue,
            };
            shared.exports.insert(name, item);
        }
        Ok(shared)
    }
}

/// What [`Module`] does not keep: the types of the imported functions and
/// of the globals, and the table's export.
#[derive(Default)]
struct Extra {
    import_types: Vec<u32>,
    /// Each global's value type (its byte) and whether it is mutable.
    globals: Vec<(u8, bool)>,
}

impl Extra {
    fn parse(wasm: &[u8]) -> anyhow::Result<Self> {
        let mut extra = Extra::default();
        for payload in Parser::new(0).parse_all(wasm) {
            match payload? {
                Payload::ImportSection(reader) => {
                    for import in reader.into_imports() {
                        if let TypeRef::Func(ty) | TypeRef::FuncExact(ty) = import?.ty {
                            extra.import_types.push(ty);
                        }
                    }
                }
                Payload::GlobalSection(reader) => {
                    for global in reader {
                        let ty = global?.ty;
                        let byte = match ty.content_type {
                            ValType::I32 => 0x7f,
                            ValType::I64 => 0x7e,
                            ValType::F32 => 0x7d,
                            ValType::F64 => 0x7c,
                            ValType::V128 => 0x7b,
                            ValType::Ref(_) => {
                                bail!("the web runtime has a global of a reference type")
                            }
                        };
                        extra.globals.push((byte, ty.mutable));
                    }
                }
                _ => {}
            }
        }
        Ok(extra)
    }
}

impl Module<'_> {
    /// The lowest address of the data.
    fn data_low(&self) -> u32 {
        self.segments.first().map_or(0, |s| s.address)
    }

    /// The end of the data.
    fn data_high(&self) -> u32 {
        self.segments
            .last()
            .map_or(0, |s| s.address + s.bytes.len() as u32)
    }

    /// The type of function `func`.
    fn type_of(&self, extra: &Extra, func: u32) -> u32 {
        match func.checked_sub(self.imported_funcs) {
            Some(defined) => self.func_types[defined as usize],
            None => extra.import_types[func as usize],
        }
    }

    /// The table slot the linker gave each function (`u32::MAX`: none).
    fn slots(&self) -> Vec<u32> {
        let mut slots = vec![u32::MAX; self.func_count()];
        if let Some((base, funcs)) = &self.elements {
            for (index, &func) in funcs.iter().enumerate() {
                slots[func as usize] = *base as u32 + index as u32;
            }
        }
        slots
    }

    /// The functions whose code calls, or takes the table slot of, a
    /// function wasm-bindgen replaces in the module it reads: one of its
    /// imports ([`super::BINDGEN_IMPORTS`]), or the shim of a generic import
    /// (a function that calls [`super::DESCRIBE_GENERIC_IMPORT`]), whose calls it
    /// points at an import of its own. wasm-bindgen rewrites these functions
    /// and runs the descriptors they reach, so they and what they reach are
    /// roots of the main module, the one it runs on: a side module calls
    /// none of what it replaces.
    fn bindgen_callers(&self, body_relocs: &[Range<usize>]) -> anyhow::Result<Vec<u32>> {
        let refers = |defined: usize, to: &dyn Fn(u32) -> bool| -> anyhow::Result<bool> {
            for entry in &self.code_relocs[body_relocs[defined].clone()] {
                if matches!(
                    entry.ty,
                    RelocationType::FunctionIndexLeb
                        | RelocationType::FunctionIndexI32
                        | RelocationType::TableIndexSleb
                        | RelocationType::TableIndexI32
                ) && to(self.func_of(entry)?)
                {
                    return Ok(true);
                }
            }
            Ok(false)
        };
        let mut replaced = vec![false; self.func_count()];
        for &func in &self.bindgen_imports {
            replaced[func as usize] = true;
        }
        if let Some(describe) = self.describe_generic {
            for defined in 0..self.bodies.len() {
                if refers(defined, &|func| func == describe)? {
                    replaced[self.imported_funcs as usize + defined] = true;
                }
            }
        }
        let mut callers = Vec::new();
        for defined in 0..self.bodies.len() {
            if refers(defined, &|func| replaced[func as usize])? {
                callers.push(self.imported_funcs + defined as u32);
            }
        }
        Ok(callers)
    }
}

/// The runs of bytes `owner` has, as (address, bytes) with their data
/// relocations patched by `patch`.
fn runs(
    module: &Module<'_>,
    bytes: &[Owner],
    owner: Owner,
    patch: &dyn Fn(&mut [u8], &RelocationEntry) -> anyhow::Result<()>,
) -> anyhow::Result<Vec<(u32, Vec<u8>)>> {
    let base = module.data_low();
    let mut out: Vec<(u32, Vec<u8>)> = Vec::new();
    for segment in &module.segments {
        let len = segment.bytes.len() as u32;
        let mut at = 0;
        while at < len {
            let address = segment.address + at;
            if bytes[(address - base) as usize] != owner {
                at += 1;
                continue;
            }
            let start = at;
            while at < len && bytes[(segment.address + at - base) as usize] == owner {
                at += 1;
            }
            let from = segment.bytes.start + start as usize;
            let mut run = module.wasm[from..from + (at - start) as usize].to_vec();
            let (lo_addr, hi_addr) = (segment.address + start, segment.address + at);
            let lo = module.data_relocs.partition_point(|r| r.address < lo_addr);
            let hi = module.data_relocs.partition_point(|r| r.address < hi_addr);
            for reloc in &module.data_relocs[lo..hi] {
                let offset = (reloc.address - lo_addr) as usize;
                let extent = reloc.entry.ty.extent();
                ensure!(
                    offset + extent <= run.len(),
                    "a data relocation across modules"
                );
                patch(&mut run[offset..offset + extent], &reloc.entry)?;
            }
            // Memory starts zeroed: zeros need no bytes.
            if run.iter().any(|b| *b != 0) {
                out.push((lo_addr, run));
            }
        }
    }
    Ok(out)
}

/// Rewrites a function index a relocation names with `index`; table slots,
/// addresses, types and globals stay as they are.
fn patch_funcs(
    module: &Module<'_>,
    bytes: &mut [u8],
    entry: &RelocationEntry,
    index: &dyn Fn(u32) -> anyhow::Result<u32>,
) -> anyhow::Result<()> {
    match entry.ty {
        RelocationType::FunctionIndexLeb => {
            let func = module.func_of(entry)?;
            check(read_uleb5(bytes) == func, entry)?;
            put_uleb5(bytes, index(func)?);
        }
        RelocationType::FunctionIndexI32 => {
            let func = module.func_of(entry)?;
            check(read_u32(bytes) == func, entry)?;
            bytes[..4].copy_from_slice(&index(func)?.to_le_bytes());
        }
        // Addresses (`__heap_base` too: nothing moves), table slots, types
        // and globals stay.
        _ => {}
    }
    Ok(())
}

/// A function's body with its function indices patched and table zero compacted.
fn body(
    module: &Module<'_>,
    body_relocs: &[std::ops::Range<usize>],
    defined: usize,
    index: &dyn Fn(u32) -> anyhow::Result<u32>,
) -> anyhow::Result<Vec<u8>> {
    let range = &module.bodies[defined];
    let mut bytes = module.wasm[range.clone()].to_vec();
    let mut compact = Vec::new();
    let mut copied = 0;
    for entry in &module.code_relocs[body_relocs[defined].clone()] {
        let at = module.code_start + entry.offset as usize - range.start;
        let extent = entry.ty.extent();
        ensure!(
            at + extent <= bytes.len(),
            "a relocation past its function's end"
        );
        let immediate = &mut bytes[at..at + extent];
        if entry.ty == RelocationType::TableNumberLeb && immediate == [0x80, 0x80, 0x80, 0x80, 0] {
            // Engines without reference types require a single zero byte in call_indirect.
            ensure!(at >= copied, "overlapping table number relocations");
            compact.extend_from_slice(&bytes[copied..at]);
            compact.push(0);
            copied = at + extent;
        } else {
            patch_funcs(module, immediate, entry, index)?;
        }
    }
    if copied == 0 {
        return Ok(bytes);
    }
    compact.extend_from_slice(&bytes[copied..]);
    Ok(compact)
}

/// An element section of one active segment per run of consecutive slots.
fn elements(entries: &[(u32, u32)]) -> Vec<u8> {
    let mut runs: Vec<(u32, Vec<u32>)> = Vec::new();
    for &(slot, func) in entries {
        match runs.last_mut() {
            Some((start, funcs)) if *start + funcs.len() as u32 == slot => funcs.push(func),
            _ => runs.push((slot, vec![func])),
        }
    }
    let mut section = Vec::new();
    put_uleb(&mut section, runs.len() as u64);
    for (start, funcs) in runs {
        section.extend_from_slice(&[0, 0x41]);
        put_sleb(&mut section, i64::from(start as i32));
        section.push(0x0b);
        put_uleb(&mut section, funcs.len() as u64);
        for func in funcs {
            put_uleb(&mut section, func.into());
        }
    }
    section
}

fn data_section(segments: &[(u32, Vec<u8>)]) -> Vec<u8> {
    let mut section = Vec::new();
    put_uleb(&mut section, segments.len() as u64);
    for (address, bytes) in segments {
        section.extend_from_slice(&[0, 0x41]);
        put_sleb(&mut section, i64::from(*address as i32));
        section.push(0x0b);
        put_uleb(&mut section, bytes.len() as u64);
        section.extend_from_slice(bytes);
    }
    section
}

/// The `name` custom section `section` (its contents) with only its
/// globals' names (subsection 7), which the main module keeps as they are.
fn global_names(section: &[u8]) -> anyhow::Result<Vec<u8>> {
    let mut reader = wasmparser::BinaryReader::new(section, 0);
    let mut out = Vec::new();
    let name = reader.read_string()?;
    put_name(&mut out, name);
    while !reader.eof() {
        let id = reader.read_u8()?;
        let size = reader.read_var_u32()? as usize;
        let contents = reader.read_bytes(size)?;
        if id == 7 {
            out.push(id);
            put_uleb(&mut out, size as u64);
            out.extend_from_slice(contents);
        }
    }
    Ok(out)
}

fn put_name(out: &mut Vec<u8>, name: &str) {
    put_uleb(out, name.len() as u64);
    out.extend_from_slice(name.as_bytes());
}

fn put_section(out: &mut Vec<u8>, id: u8, section: &[u8]) {
    out.push(id);
    put_uleb(out, section.len() as u64);
    out.extend_from_slice(section);
}

#[allow(clippy::too_many_arguments)]
fn write_main(
    module: &Module<'_>,
    extra: &Extra,
    body_relocs: &[std::ops::Range<usize>],
    funcs: &[Owner],
    bytes: &[Owner],
    remap: &[u32],
    exported: &[bool],
    kept: &[&str],
    bindgen: bool,
) -> anyhow::Result<Vec<u8>> {
    let index = |func: u32| -> anyhow::Result<u32> {
        let new = remap[func as usize];
        ensure!(
            new != u32::MAX,
            "the main module calls function {func}, which it does not have"
        );
        Ok(new)
    };
    let slots = module.slots();
    let mut table: Vec<(u32, u32)> = (0..module.func_count())
        // Every main function the linker gave a slot: side modules take
        // their addresses too.
        .filter(|&f| funcs[f] == MAIN && slots[f] != u32::MAX)
        .map(|f| (slots[f], remap[f]))
        .collect();
    table.sort_unstable();
    let segments = runs(module, bytes, MAIN, &|b, e| {
        patch_funcs(module, b, e, &index)
    })?;

    let mut out = Vec::with_capacity(module.wasm.len() / 2);
    out.extend_from_slice(&module.wasm[..8]);
    for (id, range, name) in &module.sections {
        let mut section = Vec::new();
        match id {
            // What wasm-bindgen reads: the features the module was built
            // with (it uses externrefs when it has reference types), and
            // the globals' names (it finds the stack pointer by its name).
            // The functions' names no longer match their indices.
            0 if bindgen && *name == "target_features" => {
                section.extend_from_slice(&module.wasm[range.clone()]);
            }
            0 if bindgen && *name == "name" => {
                section = global_names(&module.wasm[range.clone()])?;
            }
            0 if dropped_custom(name) => continue,
            3 => {
                let types: Vec<u32> = (0..module.bodies.len())
                    .filter(|&d| funcs[module.imported_funcs as usize + d] == MAIN)
                    .map(|d| module.func_types[d])
                    .collect();
                put_uleb(&mut section, types.len() as u64);
                for ty in types {
                    put_uleb(&mut section, ty.into());
                }
            }
            7 => {
                let mut entries: Vec<(String, u8, u32)> = Vec::new();
                for export in &module.exports {
                    if !kept.contains(&export.name) {
                        continue;
                    }
                    let (kind, index) = match export.kind {
                        ExternalKind::Func => (0, remap[export.index as usize]),
                        ExternalKind::Table => (1, export.index),
                        ExternalKind::Memory => (2, export.index),
                        ExternalKind::Global => (3, export.index),
                        ExternalKind::Tag => (4, export.index),
                        ExternalKind::FuncExact => bail!("an exact function export"),
                    };
                    entries.push((export.name.to_owned(), kind, index));
                }
                entries.push((TABLE.into(), 1, 0));
                for g in 0..extra.globals.len() {
                    entries.push((format!("__nsh_g{g}"), 3, g as u32));
                }
                for (func, exported) in exported.iter().enumerate() {
                    if *exported && (func < module.imported_funcs as usize || funcs[func] == MAIN) {
                        entries.push((format!("__nsh_f{func}"), 0, remap[func]));
                    }
                }
                put_uleb(&mut section, entries.len() as u64);
                for (name, kind, index) in entries {
                    put_name(&mut section, &name);
                    section.push(kind);
                    put_uleb(&mut section, index.into());
                }
            }
            8 => put_uleb(&mut section, index(module.start.unwrap_or(0))?.into()),
            9 => {
                if table.is_empty() {
                    continue;
                }
                section = elements(&table);
            }
            10 => {
                let kept: Vec<usize> = (0..module.bodies.len())
                    .filter(|&d| funcs[module.imported_funcs as usize + d] == MAIN)
                    .collect();
                put_uleb(&mut section, kept.len() as u64);
                for d in kept {
                    let bytes = body(module, body_relocs, d, &index)?;
                    put_uleb(&mut section, bytes.len() as u64);
                    section.extend_from_slice(&bytes);
                }
            }
            12 => put_uleb(&mut section, segments.len() as u64),
            11 => section = data_section(&segments),
            _ => section.extend_from_slice(&module.wasm[range.clone()]),
        }
        put_section(&mut out, *id, &section);
    }
    Ok(out)
}

/// One side module's functions: those it imports, then its own.
struct Plan {
    owner: Owner,
    /// What it imports, by the module that has it ([`MAIN`] for the main
    /// module and its imports).
    imports: Vec<(Owner, u32)>,
    /// The side modules it imports from.
    from: Vec<Owner>,
    own: Vec<u32>,
    index: Vec<u32>,
}

impl Plan {
    fn new(
        module: &Module<'_>,
        body_relocs: &[std::ops::Range<usize>],
        funcs: &[Owner],
        bytes: &[Owner],
        owner: Owner,
        exported: &mut [bool],
    ) -> anyhow::Result<Plan> {
        let own: Vec<u32> = (0..module.func_count() as u32)
            .filter(|&f| funcs[f as usize] == owner)
            .collect();
        let base = module.data_low();
        let mut wanted = vec![false; module.func_count()];
        // Side modules it refers to without importing from them: the table
        // slot of one of their functions (filled when that module is
        // instantiated) or an address in their data (written then). They
        // load before it too, or the slot is null / the bytes zero (#6168).
        let mut reaches: Vec<Owner> = Vec::new();
        let mut reach = |has: Owner, what: &str| -> anyhow::Result<()> {
            if has == owner || has == MAIN || has == NONE {
                return Ok(());
            }
            ensure!(
                has & owner == owner,
                "a side module refers to {what} of a module it may not load before it"
            );
            if !reaches.contains(&has) {
                reaches.push(has);
            }
            Ok(())
        };
        let mut note = |entry: &RelocationEntry| -> anyhow::Result<()> {
            match entry.ty {
                RelocationType::FunctionIndexLeb | RelocationType::FunctionIndexI32 => {
                    let func = module.func_of(entry)?;
                    if funcs[func as usize] != owner {
                        wanted[func as usize] = true;
                    }
                }
                RelocationType::TableIndexSleb | RelocationType::TableIndexI32 => {
                    let func = module.func_of(entry)?;
                    if func >= module.imported_funcs {
                        reach(funcs[func as usize], "the table slot of a function")?;
                    }
                }
                RelocationType::MemoryAddrLeb
                | RelocationType::MemoryAddrSleb
                | RelocationType::MemoryAddrI32 => {
                    if let Some(super::Symbol::Data(data)) =
                        module.symbols.get(entry.index as usize)
                    {
                        for at in data.start..data.end {
                            if let Some(&has) = bytes.get((at - base) as usize) {
                                reach(has, "data")?;
                            }
                        }
                    }
                }
                _ => {}
            }
            Ok(())
        };
        for &func in &own {
            let defined = (func - module.imported_funcs) as usize;
            for entry in &module.code_relocs[body_relocs[defined].clone()] {
                note(entry)?;
            }
        }
        for reloc in &module.data_relocs {
            if bytes[(reloc.address - base) as usize] == owner {
                note(&reloc.entry)?;
            }
        }
        let mut imports = Vec::new();
        let mut from = reaches;
        for func in (0..module.func_count() as u32).filter(|&f| wanted[f as usize]) {
            let has = if func < module.imported_funcs {
                MAIN
            } else {
                funcs[func as usize]
            };
            // What a module reaches, its callees reach with at least the
            // same gates: never a module it is itself imported by.
            ensure!(
                has == MAIN || (has & owner == owner && has != owner),
                "a side module calls function {func}, which no module it may import from has"
            );
            exported[func as usize] = true;
            if has != MAIN && !from.contains(&has) {
                from.push(has);
            }
            imports.push((has, func));
        }
        // Grouped by module, as they are imported.
        imports.sort_by_key(|&(has, func)| (has, func));
        let mut index = vec![u32::MAX; module.func_count()];
        for (i, func) in imports
            .iter()
            .map(|(_, f)| *f)
            .chain(own.iter().copied())
            .enumerate()
        {
            index[func as usize] = i as u32;
        }
        Ok(Plan {
            owner,
            imports,
            from,
            own,
            index,
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn write(
        &self,
        module: &Module<'_>,
        extra: &Extra,
        body_relocs: &[std::ops::Range<usize>],
        bytes: &[Owner],
        exported: &[bool],
        gate: Option<(u32, &str)>,
        name_of: &dyn Fn(Owner) -> String,
    ) -> anyhow::Result<Vec<u8>> {
        let lookup = |func: u32| -> anyhow::Result<u32> {
            let i = self.index[func as usize];
            ensure!(
                i != u32::MAX,
                "a side module calls function {func}, which it does not import"
            );
            Ok(i)
        };
        let mut out = module.wasm[..8].to_vec();
        // Types: the main module's, as they are.
        let types = module
            .sections
            .iter()
            .find(|(id, ..)| *id == 1)
            .context("the web runtime has no types")?;
        put_section(&mut out, 1, &module.wasm[types.1.clone()]);

        let mut section = Vec::new();
        let count = 2 + extra.globals.len() + self.imports.len();
        put_uleb(&mut section, count as u64);
        put_name(&mut section, "main");
        put_name(&mut section, "memory");
        section.push(2);
        let memory = module
            .memory
            .as_ref()
            .context("the web runtime has no memory")?;
        put_limits(&mut section, memory.initial, None);
        put_name(&mut section, "main");
        put_name(&mut section, TABLE);
        section.push(1);
        section.push(0x70);
        let table = module
            .table
            .as_ref()
            .context("the web runtime has no table")?;
        put_limits(&mut section, table.initial, None);
        for (g, (ty, mutable)) in extra.globals.iter().enumerate() {
            put_name(&mut section, "main");
            put_name(&mut section, &format!("__nsh_g{g}"));
            section.extend_from_slice(&[3, *ty, u8::from(*mutable)]);
        }
        for &(has, func) in &self.imports {
            let from = if has == MAIN {
                "main".to_owned()
            } else {
                name_of(has)
            };
            put_name(&mut section, &from);
            put_name(&mut section, &format!("__nsh_f{func}"));
            section.push(0);
            put_uleb(&mut section, module.type_of(extra, func).into());
        }
        put_section(&mut out, 2, &section);

        let mut section = Vec::new();
        put_uleb(&mut section, self.own.len() as u64);
        for &func in &self.own {
            put_uleb(&mut section, module.type_of(extra, func).into());
        }
        put_section(&mut out, 3, &section);

        let mut entries: Vec<(String, u32)> = Vec::new();
        if let Some((func, name)) = gate {
            entries.push((name.to_owned(), lookup(func)?));
        }
        for &func in &self.own {
            if exported[func as usize] {
                entries.push((format!("__nsh_f{func}"), lookup(func)?));
            }
        }
        let mut section = Vec::new();
        put_uleb(&mut section, entries.len() as u64);
        for (name, index) in entries {
            put_name(&mut section, &name);
            section.push(0);
            put_uleb(&mut section, index.into());
        }
        put_section(&mut out, 7, &section);

        // Every own function the linker gave a slot: other modules take
        // their addresses too.
        let slots = module.slots();
        let mut table: Vec<(u32, u32)> = self
            .own
            .iter()
            .filter(|&&f| slots[f as usize] != u32::MAX)
            .map(|&f| (slots[f as usize], self.index[f as usize]))
            .collect();
        table.sort_unstable();
        if !table.is_empty() {
            put_section(&mut out, 9, &elements(&table));
        }
        let segments = runs(module, bytes, self.owner, &|b, e| {
            patch_funcs(module, b, e, &lookup)
        })?;
        let mut section = Vec::new();
        put_uleb(&mut section, segments.len() as u64);
        put_section(&mut out, 12, &section);

        let mut section = Vec::new();
        put_uleb(&mut section, self.own.len() as u64);
        for &func in &self.own {
            let bytes = body(
                module,
                body_relocs,
                (func - module.imported_funcs) as usize,
                &lookup,
            )?;
            put_uleb(&mut section, bytes.len() as u64);
            section.extend_from_slice(&bytes);
        }
        put_section(&mut out, 10, &section);
        put_section(&mut out, 11, &data_section(&segments));
        Ok(out)
    }
}

/// Which of `gates` (functions of `module`) stay lazy: all of them up to
/// [`MAX_LAZY`]; past it, the [`MAX_LAZY`] with the most code beyond what
/// `roots` (the main module's) reach, so the gates the main module takes
/// in are the smallest, never a large part only because of where its gate
/// is in the order.
fn fit_lazy(module: &Module<'_>, roots: &[u32], gates: &[u32]) -> anyhow::Result<Vec<bool>> {
    if gates.len() <= MAX_LAZY {
        return Ok(vec![true; gates.len()]);
    }
    let main = module.mark_from(roots.to_vec(), Vec::new())?;
    let mut sizes = Vec::with_capacity(gates.len());
    for &gate in gates {
        let live = module.mark_from(vec![gate], Vec::new())?;
        let size: usize = (module.imported_funcs as usize..module.func_count())
            .filter(|&func| live.funcs[func] && !main.funcs[func])
            .map(|func| module.bodies[func - module.imported_funcs as usize].len())
            .sum();
        sizes.push(size);
    }
    let mut order: Vec<usize> = (0..gates.len()).collect();
    order.sort_by_key(|&k| std::cmp::Reverse(sizes[k]));
    let mut fits = vec![false; gates.len()];
    for &k in &order[..MAX_LAZY] {
        fits[k] = true;
    }
    Ok(fits)
}

/// Who has each function and each byte: the main module what `main`
/// reaches, the set of gates of `marks` that reach it otherwise.
fn owners(
    module: &Module<'_>,
    main: &super::Live,
    marks: &[super::Live],
) -> (Vec<Owner>, Vec<Owner>) {
    let base = module.data_low();
    let mut funcs = vec![NONE; module.func_count()];
    let mut bytes = vec![NONE; (module.data_high() - base) as usize];
    let mut claim = |live: &super::Live, owner: Owner| {
        for (func, live) in live.funcs.iter().enumerate() {
            if *live && func >= module.imported_funcs as usize && funcs[func] != MAIN {
                funcs[func] |= owner;
            }
        }
        for &(_, start, end, _) in &live.data {
            for at in start..end {
                let byte = &mut bytes[(at - base) as usize];
                if *byte != MAIN {
                    *byte |= owner;
                }
            }
        }
    };
    claim(main, MAIN);
    for (k, mark) in marks.iter().enumerate() {
        claim(mark, 1 << k);
    }
    (funcs, bytes)
}

#[cfg(test)]
mod tests {
    /// A runtime as wasm-ld writes it with `--emit-relocs`, assembled by
    /// hand: function `k` is gate `g<k>`. It can include a table call
    /// before the self-call and `sizes[k]` `nop`s.
    fn gates_module(sizes: &[usize], indirect: bool) -> Vec<u8> {
        use super::{RelocationType, put_uleb, put_uleb5};
        fn section(out: &mut Vec<u8>, id: u8, contents: &[u8]) {
            out.push(id);
            put_uleb(out, contents.len() as u64);
            out.extend_from_slice(contents);
        }
        fn name(out: &mut Vec<u8>, name: &str) {
            put_uleb(out, name.len() as u64);
            out.extend_from_slice(name.as_bytes());
        }
        let count = sizes.len() as u64;
        let mut wasm = b"\0asm\x01\0\0\0".to_vec();
        section(&mut wasm, 1, &[1, 0x60, 0, 0]);
        let mut funcs = Vec::new();
        put_uleb(&mut funcs, count);
        funcs.extend(std::iter::repeat_n(0, sizes.len()));
        section(&mut wasm, 3, &funcs);
        section(&mut wasm, 4, &[1, 0x70, 0, 1]);
        section(&mut wasm, 5, &[1, 0, 1]);
        let mut exports = Vec::new();
        put_uleb(&mut exports, count + 1);
        for k in 0..sizes.len() {
            name(&mut exports, &format!("g{k}"));
            exports.push(0);
            put_uleb(&mut exports, k as u64);
        }
        name(&mut exports, "memory");
        exports.extend_from_slice(&[2, 0]);
        section(&mut wasm, 7, &exports);
        let mut code = Vec::new();
        let mut relocations = Vec::new();
        put_uleb(&mut code, count);
        for (k, &size) in sizes.iter().enumerate() {
            let mut body = vec![0];
            let table_at = if indirect {
                // i32.const 0, call_indirect with type 0, padded table 0.
                body.extend_from_slice(&[0x41, 0, 0x11, 0]);
                let at = body.len();
                body.extend_from_slice(&[0x80, 0x80, 0x80, 0x80, 0]);
                Some(at)
            } else {
                None
            };
            body.push(0x10);
            let call_at = body.len();
            body.extend_from_slice(&[0; 5]);
            put_uleb5(&mut body[call_at..], k as u32);
            body.extend(std::iter::repeat_n(0x01, size));
            body.push(0x0b);
            put_uleb(&mut code, body.len() as u64);
            if let Some(at) = table_at {
                relocations.push((RelocationType::TableNumberLeb, code.len() + at, count));
            }
            relocations.push((
                RelocationType::FunctionIndexLeb,
                code.len() + call_at,
                k as u64,
            ));
            code.extend_from_slice(&body);
        }
        section(&mut wasm, 10, &code);

        let mut linking = Vec::new();
        name(&mut linking, "linking");
        linking.push(2);
        let mut symbols = Vec::new();
        put_uleb(&mut symbols, count + u64::from(indirect));
        for k in 0..sizes.len() {
            symbols.extend_from_slice(&[0, 0]);
            put_uleb(&mut symbols, k as u64);
            name(&mut symbols, &format!("g{k}"));
        }
        if indirect {
            symbols.extend_from_slice(&[5, 0, 0]);
            name(&mut symbols, "__indirect_function_table");
        }
        linking.push(8);
        put_uleb(&mut linking, symbols.len() as u64);
        linking.extend_from_slice(&symbols);
        section(&mut wasm, 0, &linking);
        let mut reloc = Vec::new();
        name(&mut reloc, "reloc.CODE");
        reloc.push(5);
        put_uleb(&mut reloc, relocations.len() as u64);
        for (kind, at, symbol) in relocations {
            reloc.push(kind as u8);
            put_uleb(&mut reloc, at as u64);
            put_uleb(&mut reloc, symbol);
        }
        section(&mut wasm, 0, &reloc);
        wasm
    }

    #[test]
    fn table_zero_uses_one_byte_in_the_main_and_side_modules() {
        use wasmparser::{Parser, Payload, Validator};

        let wasm = gates_module(&[0, 0, 0], true);
        Validator::new().validate_all(&wasm).unwrap();
        let split = super::split(&wasm, &["g1", "memory"], &["g2"], false).unwrap();
        assert_eq!(split.sides.len(), 1);
        for wasm in [&split.main, &split.sides[0].bytes] {
            Validator::new().validate_all(wasm).unwrap();
            let bodies: Vec<_> = Parser::new(0)
                .parse_all(wasm)
                .filter_map(|payload| match payload.unwrap() {
                    Payload::CodeSectionEntry(body) => Some(body.as_bytes()),
                    _ => None,
                })
                .collect();
            // The following call's function index is still remapped to 0.
            assert_eq!(
                bodies,
                [&[
                    0, 0x41, 0, 0x11, 0, 0, 0x10, 0x80, 0x80, 0x80, 0x80, 0, 0x0b
                ][..]]
            );
        }
    }

    /// Two gates that only take the table slot of a function they share
    /// (`g0` and `g1` each `i32.const` its slot, as Rust does for a
    /// `dyn` method or a callback), large enough for a module of its own:
    /// nothing imports from that module, yet both gates' modules need it
    /// loaded first, or the slot is null when they call through it
    /// (`RuntimeError: null function`, #6168).
    #[test]
    fn a_shared_module_reached_only_by_its_table_slots_loads_first() {
        use super::{RelocationType, put_uleb, put_uleb5};
        fn section(out: &mut Vec<u8>, id: u8, contents: &[u8]) {
            out.push(id);
            put_uleb(out, contents.len() as u64);
            out.extend_from_slice(contents);
        }
        fn name(out: &mut Vec<u8>, name: &str) {
            put_uleb(out, name.len() as u64);
            out.extend_from_slice(name.as_bytes());
        }
        let mut wasm = b"\0asm\x01\0\0\0".to_vec();
        section(&mut wasm, 1, &[1, 0x60, 0, 0]);
        section(&mut wasm, 3, &[3, 0, 0, 0]);
        section(&mut wasm, 4, &[1, 0x70, 0, 2]);
        section(&mut wasm, 5, &[1, 0, 1]);
        let mut exports = Vec::new();
        put_uleb(&mut exports, 3);
        for k in 0..2 {
            name(&mut exports, &format!("g{k}"));
            exports.extend_from_slice(&[0, k]);
        }
        name(&mut exports, "memory");
        exports.extend_from_slice(&[2, 0]);
        section(&mut wasm, 7, &exports);
        // Function 2 in slot 1.
        section(&mut wasm, 9, &[1, 0, 0x41, 1, 0x0b, 1, 2]);
        let mut code = vec![3];
        let mut relocations = Vec::new();
        for _ in 0..2 {
            // i32.const <slot of function 2>, drop.
            let mut body = vec![0, 0x41];
            let at = body.len();
            body.extend_from_slice(&[0; 5]);
            put_uleb5(&mut body[at..], 1);
            body[at + 4] &= 0x7f;
            body.extend_from_slice(&[0x1a, 0x0b]);
            put_uleb(&mut code, body.len() as u64);
            relocations.push((RelocationType::TableIndexSleb, code.len() + at, 2u64));
            code.extend_from_slice(&body);
        }
        let mut body = vec![0];
        body.extend(std::iter::repeat_n(0x01, super::MIN_SHARED));
        body.push(0x0b);
        put_uleb(&mut code, body.len() as u64);
        code.extend_from_slice(&body);
        section(&mut wasm, 10, &code);

        let mut linking = Vec::new();
        name(&mut linking, "linking");
        linking.push(2);
        let mut symbols = Vec::new();
        put_uleb(&mut symbols, 3);
        for k in 0..3 {
            symbols.extend_from_slice(&[0, 0]);
            put_uleb(&mut symbols, k);
            name(&mut symbols, &format!("f{k}"));
        }
        linking.push(8);
        put_uleb(&mut linking, symbols.len() as u64);
        linking.extend_from_slice(&symbols);
        section(&mut wasm, 0, &linking);
        let mut reloc = Vec::new();
        name(&mut reloc, "reloc.CODE");
        // The code section's index.
        reloc.push(6);
        put_uleb(&mut reloc, relocations.len() as u64);
        for (kind, at, symbol) in relocations {
            reloc.push(kind as u8);
            put_uleb(&mut reloc, at as u64);
            put_uleb(&mut reloc, symbol);
        }
        section(&mut wasm, 0, &reloc);
        wasmparser::Validator::new().validate_all(&wasm).unwrap();

        let split = super::split(&wasm, &["memory"], &["g0", "g1"], false).unwrap();
        let shared = split
            .sides
            .iter()
            .find(|side| side.gate.is_none())
            .expect("a module of what g0 and g1 share");
        assert_eq!(shared.gates, ["g0", "g1"]);
        for gate in ["g0", "g1"] {
            let side = split
                .sides
                .iter()
                .find(|side| side.gate.as_deref() == Some(gate))
                .unwrap();
            assert_eq!(side.needs, std::slice::from_ref(&shared.name), "{gate}");
        }
    }

    #[test]
    fn past_max_lazy_the_smallest_gates_join_the_main_module() {
        // One gate more than fits, the smallest in the middle, the largest
        // last: the last is not linked in because of where it is.
        let mut sizes: Vec<usize> = (0..=super::MAX_LAZY).map(|k| 100 + k).collect();
        sizes[5] = 1;
        let wasm = gates_module(&sizes, false);
        wasmparser::Validator::new().validate_all(&wasm).unwrap();
        let module = super::Module::parse(&wasm).unwrap();
        let gates: Vec<u32> = (0..sizes.len() as u32).collect();
        let fits = super::fit_lazy(&module, &[], &gates).unwrap();
        assert_eq!(fits.iter().filter(|f| !**f).count(), 1);
        assert!(!fits[5]);
        // Up to the limit, every gate stays lazy.
        assert!(
            super::fit_lazy(&module, &[], &gates[1..])
                .unwrap()
                .iter()
                .all(|f| *f)
        );

        let names: Vec<String> = (0..sizes.len()).map(|k| format!("g{k}")).collect();
        let lazy: Vec<&str> = names.iter().map(String::as_str).collect();
        let split = super::split(&wasm, &["memory"], &lazy, false).unwrap();
        assert_eq!(split.sides.len(), super::MAX_LAZY);
        assert!(
            split
                .sides
                .iter()
                .all(|side| side.gate.as_deref() != Some("g5"))
        );
        let main = super::super::exports(&split.main).unwrap();
        let exported = |gate: &str| main.iter().any(|name| name == gate);
        assert!(exported("g5"));
        assert!(!exported(&format!("g{}", super::MAX_LAZY)));
    }

    /// The main module of a stock TSX page never lays out the surface in terminal cells.
    #[test]
    #[ignore = "needs target/wasm32-unknown-unknown/web/nsh-browser.wasm"]
    fn published_page_leaves_out_terminal_cell_layout() {
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../target/wasm32-unknown-unknown/web/nsh-browser.wasm"
        );
        let wasm = std::fs::read(path).expect("the linkable browser runtime");
        let module = super::Module::parse(&wasm).unwrap();
        assert!(
            module
                .exports
                .iter()
                .any(|e| e.name == "nsh_browser_initialize")
        );
        let roots = module
            .exports
            .iter()
            .filter(|e| e.kind == super::ExternalKind::Func && !crate::web::is_gate(e.name))
            .map(|e| e.index)
            .collect();
        let live = module.mark_from(roots, Vec::new()).unwrap();
        // The linking section keeps the mangled names after the debug names are stripped.
        assert!(
            !module.func_names.iter().any(|&(func, name)| {
                live.funcs[func as usize] && name.contains("terminal_layout7compute")
            }),
            "the page still reaches terminal_layout::compute"
        );
    }

    /// Browser `<WebView>`s render as `<iframe>`s and never report or stage
    /// native web view downloads, so the published web runtime leaves out the
    /// download coordinator, file staging layer, and shutdown cleanup.
    #[test]
    #[ignore = "needs target/wasm32-unknown-unknown/web/nsh-browser.wasm"]
    fn published_page_leaves_out_webview_downloads() {
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../target/wasm32-unknown-unknown/web/nsh-browser.wasm"
        );
        let wasm = std::fs::read(path).expect("the linkable browser runtime");
        let module = super::Module::parse(&wasm).unwrap();
        assert!(
            module
                .exports
                .iter()
                .any(|e| e.name == "nsh_browser_initialize")
        );
        let roots = module
            .exports
            .iter()
            .filter(|e| e.kind == super::ExternalKind::Func && !crate::web::is_gate(e.name))
            .map(|e| e.index)
            .collect();
        let live = module.mark_from(roots, Vec::new()).unwrap();
        let matchers = [
            "7webview9downloads11coordinator",
            "7webview9downloads5files",
            "7webview9downloads8shutdown",
            "7webview9downloads11parse_offer",
            "7webview9downloads9parse_end",
            "7webview9downloads21automatic_destination",
        ];
        for needle in matchers {
            let leaked: Vec<&str> = module
                .func_names
                .iter()
                .filter(|&&(func, name)| live.funcs[func as usize] && name.contains(needle))
                .map(|&(_, name)| name)
                .collect();
            assert!(
                leaked.is_empty(),
                "published page still reaches `{needle}`: {leaked:?}"
            );
        }
    }

    /// Splits the checkout's linkable runtime (built by `nsh package`) and
    /// prints the sizes: `cargo test -p nsh-cli split_the_runtime -- --ignored --nocapture`.
    #[test]
    #[ignore = "needs target/wasm32-unknown-unknown/web/nsh-browser.wasm"]
    fn split_the_runtime() {
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../target/wasm32-unknown-unknown/web/nsh-browser.wasm"
        );
        let wasm = std::fs::read(path).expect("the linkable runtime");
        let exports = super::super::exports(&wasm).unwrap();
        let lazy = [
            "nsh_feature_shader",
            "nsh_part_rich_editor",
            "nsh_part_text_view",
            "nsh_part_editor",
            "nsh_part_diff",
            "nsh_part_plot",
            "nsh_std_zlib",
            "nsh_part_data_table",
            "nsh_part_dock",
        ];
        let main: Vec<&str> = exports
            .iter()
            .map(String::as_str)
            .filter(|n| !lazy.contains(n))
            .collect();
        let split = super::split(&wasm, &main, &lazy, false).unwrap();
        let gz = |b: &[u8]| {
            use std::io::Write as _;
            let mut e = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::best());
            e.write_all(b).unwrap();
            e.finish().unwrap().len()
        };
        println!("main {} gz {}", split.main.len(), gz(&split.main));
        for side in &split.sides {
            println!(
                "{} {} gz {} needs {:?}",
                side.name,
                side.bytes.len(),
                gz(&side.bytes),
                side.needs
            );
        }
    }

    /// The main module of a blank app's runtime (only `nsh/base`'s core
    /// part's gate) without the WOFF decoder's gate, with it as a side
    /// module, and with it linked: the decoder (and brotli's dictionary)
    /// goes with its gate.
    #[test]
    #[ignore = "needs target/wasm32-unknown-unknown/web/nsh-browser.wasm"]
    fn split_the_woff_decoder_off_the_runtime() {
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../target/wasm32-unknown-unknown/web/nsh-browser.wasm"
        );
        let wasm = std::fs::read(path).expect("the linkable runtime");
        let exports = super::super::exports(&wasm).unwrap();
        let woff = "nsh_feature_woff";
        assert!(
            exports.iter().any(|e| e == woff),
            "the runtime has no {woff}"
        );
        let main: Vec<&str> = exports
            .iter()
            .map(String::as_str)
            .filter(|n| !crate::web::is_gate(n) || *n == "nsh_part_core")
            .collect();
        let brotli = |bytes: &[u8]| {
            let params = brotli::enc::BrotliEncoderParams {
                quality: 11,
                lgwin: 24,
                size_hint: bytes.len(),
                ..Default::default()
            };
            let mut out = Vec::new();
            brotli::BrotliCompress(&mut &bytes[..], &mut out, &params).unwrap();
            out.len()
        };
        let without = super::split(&wasm, &main, &[], false).unwrap();
        let lazy = super::split(&wasm, &main, &[woff], false).unwrap();
        let mut with_woff = main.clone();
        with_woff.push(woff);
        let linked = super::split(&wasm, &with_woff, &[], false).unwrap();
        let side = lazy
            .sides
            .iter()
            .find(|s| s.gate.as_deref() == Some(woff))
            .expect("the decoder's side module");
        println!(
            "main without the decoder {} (brotli {}), with it as a side module {} (brotli {}), \
             with it linked {} (brotli {}); the side module {} (brotli {})",
            without.main.len(),
            brotli(&without.main),
            lazy.main.len(),
            brotli(&lazy.main),
            linked.main.len(),
            brotli(&linked.main),
            side.bytes.len(),
            brotli(&side.bytes),
        );
        // brotli's dictionary alone is 122 KB; the main module only gains
        // the exports the side module imports.
        assert!(linked.main.len() > without.main.len() + 120_000);
        assert!(linked.main.len() > lazy.main.len() + 120_000);
    }

    /// A blank app's main module leaves `url`, `idna` and ICU's normalization
    /// tables out (`nsh-core` uses the browser's `URL` via `url-host`), while
    /// `nsh_std_url` keeps `domainToASCII`/`domainToUnicode` and IDNA when an
    /// app imports `url`.
    #[test]
    #[ignore = "needs target/wasm32-unknown-unknown/web/nsh-browser.wasm"]
    fn blank_page_leaves_out_url_and_idna() {
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../target/wasm32-unknown-unknown/web/nsh-browser.wasm"
        );
        let wasm = std::fs::read(path).expect("the linkable runtime");
        let module = super::Module::parse(&wasm).unwrap();
        let url_gate = "nsh_std_url";
        assert!(
            module.exports.iter().any(|e| e.name == url_gate),
            "the runtime has no {url_gate}"
        );
        let blank_roots = module
            .exports
            .iter()
            .filter(|e| e.kind == super::ExternalKind::Func && !crate::web::is_gate(e.name))
            .map(|e| e.index)
            .collect();
        let live = module.mark_from(blank_roots, Vec::new()).unwrap();
        // Match functions defined in `url`, `idna`, `idna_adapter` and ICU's
        // data/normalizer modules (not generic `core`/`alloc` instantiations
        // that LLVM happens to merge from those CGUs).
        let leaked: Vec<&str> = module
            .func_names
            .iter()
            .filter(|&&(func, name)| {
                live.funcs[func as usize]
                    && (name.contains("3url6parser")
                        || name.contains("3url4host")
                        || name.contains("4idna5uts465Uts46")
                        || name.contains("4idna8punycode")
                        || name.contains("12idna_adapter")
                        || name.contains("14icu_normalizer19ComposingNormalizer")
                        || name.contains("19icu_normalizer_data")
                        || name.contains("19icu_properties_data"))
            })
            .map(|&(_, name)| name)
            .collect();
        assert!(
            leaked.is_empty(),
            "blank app still reaches url/idna/icu functions: {leaked:?}"
        );
        let main: Vec<&str> = module
            .exports
            .iter()
            .filter(|e| !crate::web::is_gate(e.name))
            .map(|e| e.name)
            .collect();
        let without = super::split(&wasm, &main, &[], false).unwrap();
        let lazy = super::split(&wasm, &main, &[url_gate], false).unwrap();
        let mut with_url = main.clone();
        with_url.push(url_gate);
        let linked = super::split(&wasm, &with_url, &[], false).unwrap();
        let side = lazy
            .sides
            .iter()
            .find(|s| s.gate.as_deref() == Some(url_gate))
            .expect("the url gate's side module");
        assert!(
            linked.main.len() > without.main.len() + 100_000,
            "expected {url_gate} to carry url/idna when linked ({} vs {})",
            linked.main.len(),
            without.main.len()
        );
        assert!(
            side.bytes.len() > 100_000,
            "expected {url_gate} side module to carry url/idna ({} B)",
            side.bytes.len()
        );
    }

    /// The main module of a blank app's runtime without `nsh_feature_imagesize`
    /// leaves `imagesize` out; linking it or splitting it as a side module
    /// brings `imagesize` back.
    #[test]
    #[ignore = "needs target/wasm32-unknown-unknown/web/nsh-browser.wasm"]
    fn split_imagesize_off_the_runtime() {
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../target/wasm32-unknown-unknown/web/nsh-browser.wasm"
        );
        let wasm = std::fs::read(path).expect("the linkable runtime");
        let module = super::Module::parse(&wasm).unwrap();
        let exports = super::super::exports(&wasm).unwrap();
        let gate = "nsh_feature_imagesize";
        assert!(
            exports.iter().any(|e| e == gate),
            "the runtime has no {gate}"
        );
        let blank_roots = module
            .exports
            .iter()
            .filter(|e| {
                e.kind == super::ExternalKind::Func
                    && (!crate::web::is_gate(e.name) || e.name == "nsh_part_core")
            })
            .map(|e| e.index)
            .collect();
        let live = module.mark_from(blank_roots, Vec::new()).unwrap();
        let leaked: Vec<&str> = module
            .func_names
            .iter()
            .filter_map(|&(func, name)| {
                (live.funcs[func as usize]
                    && (name.contains("9imagesize9blob_size")
                        || name.contains("9imagesize10image_type")
                        || name.contains("9imagesize7formats")))
                .then_some(name)
            })
            .collect();
        assert!(
            leaked.is_empty(),
            "a blank page (even with nsh_part_core) still reaches imagesize: {leaked:?}"
        );

        let main: Vec<&str> = exports
            .iter()
            .map(String::as_str)
            .filter(|n| !crate::web::is_gate(n))
            .collect();
        let brotli = |bytes: &[u8]| {
            let params = brotli::enc::BrotliEncoderParams {
                quality: 11,
                lgwin: 24,
                size_hint: bytes.len(),
                ..Default::default()
            };
            let mut out = Vec::new();
            brotli::BrotliCompress(&mut &bytes[..], &mut out, &params).unwrap();
            out.len()
        };
        let without = super::split(&wasm, &main, &[], false).unwrap();
        let lazy = super::split(&wasm, &main, &[gate], false).unwrap();
        let mut with_gate = main.clone();
        with_gate.push(gate);
        let linked = super::split(&wasm, &with_gate, &[], false).unwrap();
        let side = lazy
            .sides
            .iter()
            .find(|s| s.gate.as_deref() == Some(gate))
            .expect("the imagesize side module");
        println!(
            "main without imagesize {} (brotli {}), with it as a side module {} (brotli {}), \
             with it linked {} (brotli {}); the side module {} (brotli {})",
            without.main.len(),
            brotli(&without.main),
            lazy.main.len(),
            brotli(&lazy.main),
            linked.main.len(),
            brotli(&linked.main),
            side.bytes.len(),
            brotli(&side.bytes),
        );
        assert!(linked.main.len() > without.main.len() + 20_000);
        assert!(linked.main.len() > lazy.main.len() + 20_000);
        assert!(side.bytes.len() > 20_000);
    }

    /// The `fs/promises` runtime module and browser OPFS filesystem service
    /// (`nsh_std_fs`) stay out of a blank app's main module and split cleanly
    /// into a side module when only a lazy chunk imports `fs/promises`.
    #[test]
    #[ignore = "needs target/wasm32-unknown-unknown/web/nsh-browser.wasm"]
    fn split_fs_off_the_runtime() {
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../target/wasm32-unknown-unknown/web/nsh-browser.wasm"
        );
        let wasm = std::fs::read(path).expect("the linkable runtime");
        let module = super::Module::parse(&wasm).unwrap();
        let fs_gate = "nsh_std_fs";
        assert!(
            module.exports.iter().any(|e| e.name == fs_gate),
            "the runtime has no {fs_gate}"
        );
        let mut main: Vec<&str> = module
            .exports
            .iter()
            .filter(|e| !crate::web::is_gate(e.name))
            .map(|e| e.name)
            .collect();
        main.push("nsh_part_core");
        let roots = module
            .exports
            .iter()
            .filter(|e| e.kind == super::ExternalKind::Func && main.contains(&e.name))
            .map(|e| e.index)
            .collect();
        let live = module.mark_from(roots, Vec::new()).unwrap();
        let mut linked_roots: Vec<u32> = module
            .exports
            .iter()
            .filter(|e| {
                e.kind == super::ExternalKind::Func && (main.contains(&e.name) || e.name == fs_gate)
            })
            .map(|e| e.index)
            .collect();
        linked_roots.sort_unstable();
        let linked_live = module.mark_from(linked_roots, Vec::new()).unwrap();
        // Match defining functions in `nsh_core::runtime::fs` and
        // `nsh_platform_web::filesystem` (skipping generic `ModuleSpec::of`
        // `alloc`/`core` iterator helpers that LLVM ICF merges across modules),
        // and verify each matcher actually hits in the linked graph so a stale
        // pattern cannot pass silently.
        type Matcher = (&'static str, fn(&str) -> bool);
        let matchers: &[Matcher] = &[
            ("runtime::fs::Fs", |n| {
                n.contains("7runtime2fs") && n.contains("2Fs") && !n.contains("10ModuleSpec2of")
            }),
            ("runtime::fs::VirtualGrant", |n| {
                n.contains("7runtime2fs") && n.contains("12VirtualGrant")
            }),
            ("BrowserFileSystem", |n| {
                n.starts_with("_RNvX")
                    && n.contains("16nsh_platform_web10filesystem")
                    && n.contains("17BrowserFileSystem")
            }),
            ("filesystem::open", |n| {
                n.contains("16nsh_platform_web10filesystem4open")
            }),
            ("filesystem::reply", |n| {
                n.contains("16nsh_platform_web10filesystem5reply")
            }),
        ];
        for &(label, matches) in matchers {
            let linked_hits = module
                .func_names
                .iter()
                .filter(|&&(func, name)| linked_live.funcs[func as usize] && matches(name))
                .count();
            assert!(
                linked_hits > 0,
                "expected pattern `{label}` to match at least one live function when {fs_gate} is linked"
            );
            let leaked: Vec<&str> = module
                .func_names
                .iter()
                .filter(|&&(func, name)| live.funcs[func as usize] && matches(name))
                .map(|&(_, name)| name)
                .collect();
            assert!(
                leaked.is_empty(),
                "blank runtime still reaches `{label}` functions: {leaked:?}"
            );
        }
        let brotli = |bytes: &[u8]| {
            let params = brotli::enc::BrotliEncoderParams {
                quality: 11,
                lgwin: 24,
                size_hint: bytes.len(),
                ..Default::default()
            };
            let mut out = Vec::new();
            brotli::BrotliCompress(&mut &bytes[..], &mut out, &params).unwrap();
            out.len()
        };
        let without = super::split(&wasm, &main, &[], false).unwrap();
        let lazy = super::split(&wasm, &main, &[fs_gate], false).unwrap();
        let mut with_fs = main.clone();
        with_fs.push(fs_gate);
        let linked = super::split(&wasm, &with_fs, &[], false).unwrap();
        let side = lazy
            .sides
            .iter()
            .find(|s| s.gate.as_deref() == Some(fs_gate))
            .expect("the fs gate's side module");
        println!(
            "main without fs {} (brotli {}), with it as a side module {} (brotli {}), \
             with it linked {} (brotli {}); the side module {} (brotli {})",
            without.main.len(),
            brotli(&without.main),
            lazy.main.len(),
            brotli(&lazy.main),
            linked.main.len(),
            brotli(&linked.main),
            side.bytes.len(),
            brotli(&side.bytes),
        );
        assert!(linked.main.len() > without.main.len() + 30_000);
        assert!(linked.main.len() > lazy.main.len() + 30_000);
        assert!(side.bytes.len() > 30_000);
    }

    /// The main module of a blank app's runtime leaves `runtime::audio`,
    /// `element::audio`, and the web audio command/event codecs behind
    /// `nsh_feature_audio`.
    #[test]
    #[ignore = "needs target/wasm32-unknown-unknown/web/nsh-browser.wasm"]
    fn split_audio_off_the_runtime() {
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../target/wasm32-unknown-unknown/web/nsh-browser.wasm"
        );
        let wasm = std::fs::read(path).expect("the linkable runtime");
        let module = super::Module::parse(&wasm).unwrap();
        let audio = "nsh_feature_audio";
        assert!(
            module.exports.iter().any(|e| e.name == audio),
            "the runtime has no {audio}"
        );
        let main_exports: Vec<&str> = module
            .exports
            .iter()
            .filter(|e| !crate::web::is_gate(e.name) || e.name == "nsh_part_core")
            .map(|e| e.name)
            .collect();
        let blank_roots: Vec<u32> = module
            .exports
            .iter()
            .filter(|e| {
                e.kind == super::ExternalKind::Func
                    && (!crate::web::is_gate(e.name) || e.name == "nsh_part_core")
            })
            .map(|e| e.index)
            .collect();
        let mut linked_roots = blank_roots.clone();
        let audio_func = module
            .exports
            .iter()
            .find(|e| e.kind == super::ExternalKind::Func && e.name == audio)
            .expect("the audio gate export")
            .index;
        linked_roots.push(audio_func);

        let blank_live = module.mark_from(blank_roots, Vec::new()).unwrap();
        let linked_live = module.mark_from(linked_roots, Vec::new()).unwrap();

        // Defining functions in `nsh_core::runtime::audio`,
        // `nsh_core::element::audio` (excluding generic ICF wrappers and
        // `Executor::sounds` drop glue), `nsh_platform_web::encode::encode_audio`,
        // and `nsh_platform_web::event::audio_payload`.
        let matchers = [
            "7runtime5audio6thrown",
            "7runtime5audio7granted",
            "7element5audio17audio_player_with",
            "7element5audio15audio_available",
            "12encode_audio",
            "13audio_payload",
        ];
        for needle in matchers {
            assert!(
                module
                    .func_names
                    .iter()
                    .any(|&(func, name)| linked_live.funcs[func as usize] && name.contains(needle)),
                "expected matcher `{needle}` to be reachable when {audio} is linked"
            );
            let leaked: Vec<&str> = module
                .func_names
                .iter()
                .filter(|&&(func, name)| blank_live.funcs[func as usize] && name.contains(needle))
                .map(|&(_, name)| name)
                .collect();
            assert!(
                leaked.is_empty(),
                "blank app still reaches `{needle}` functions: {leaked:?}"
            );
        }

        let without = super::split(&wasm, &main_exports, &[], false).unwrap();
        let lazy = super::split(&wasm, &main_exports, &[audio], false).unwrap();
        let mut with_audio = main_exports.clone();
        with_audio.push(audio);
        let linked = super::split(&wasm, &with_audio, &[], false).unwrap();
        let side = lazy
            .sides
            .iter()
            .find(|s| s.gate.as_deref() == Some(audio))
            .expect("the audio gate's side module");
        println!(
            "main without audio {}, with it as a side module {}, with it linked {}; \
             the side module {}",
            without.main.len(),
            lazy.main.len(),
            linked.main.len(),
            side.bytes.len(),
        );
        assert!(linked.main.len() > without.main.len() + 35_000);
        assert!(linked.main.len() > lazy.main.len() + 35_000);
        assert!(side.bytes.len() > 35_000);
    }

    /// The main module of a blank app's runtime leaves `runtime::media_session`
    /// and `encode_media_session` behind `nsh_feature_media_session`.
    #[test]
    #[ignore = "needs target/wasm32-unknown-unknown/web/nsh-browser.wasm"]
    fn split_media_session_off_the_runtime() {
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../target/wasm32-unknown-unknown/web/nsh-browser.wasm"
        );
        let wasm = std::fs::read(path).expect("the linkable runtime");
        let module = super::Module::parse(&wasm).unwrap();
        let gate = "nsh_feature_media_session";
        assert!(
            module.exports.iter().any(|e| e.name == gate),
            "the runtime has no {gate}"
        );
        let blank_roots: Vec<u32> = module
            .exports
            .iter()
            .filter(|e| {
                e.kind == super::ExternalKind::Func
                    && (!crate::web::is_gate(e.name) || e.name == "nsh_part_core")
            })
            .map(|e| e.index)
            .collect();
        let mut linked_roots = blank_roots.clone();
        let gate_func = module
            .exports
            .iter()
            .find(|e| e.kind == super::ExternalKind::Func && e.name == gate)
            .expect("the media-session gate export")
            .index;
        linked_roots.push(gate_func);

        let blank_live = module.mark_from(blank_roots, Vec::new()).unwrap();
        let linked_live = module.mark_from(linked_roots, Vec::new()).unwrap();

        for needle in [
            "7runtime13media_session7granted",
            "7runtime22media_session_registry",
            "20encode_media_session",
        ] {
            assert!(
                module
                    .func_names
                    .iter()
                    .any(|&(func, name)| linked_live.funcs[func as usize] && name.contains(needle)),
                "expected `{needle}` to be reachable when {gate} is linked"
            );
            let leaked: Vec<&str> = module
                .func_names
                .iter()
                .filter(|&&(func, name)| blank_live.funcs[func as usize] && name.contains(needle))
                .map(|&(_, name)| name)
                .collect();
            assert!(
                leaked.is_empty(),
                "blank app still reaches `{needle}` functions: {leaked:?}"
            );
        }
    }
}

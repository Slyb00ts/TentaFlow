// ============ File: fuel.rs - Insert inline fuel checks into a validated client module. ============
use anyhow::{bail, Result};
use wasm_encoder::{
    reencode::Reencode, CodeSection, ConstExpr, EntityType, ExportKind, ExportSection, Function,
    FunctionSection, GlobalSection, GlobalType, ImportSection, Instruction as I, Module,
    TypeSection, ValType,
};
use wasmparser::{Operator, Parser, Payload};

#[derive(Default)]
struct Meter {
    global: u32,
    trap: u32,
}

impl Reencode for Meter {
    type Error = std::convert::Infallible;
    // The trap follows the original imports. Remap all references, including
    // element segments and ref.func, so guest code cannot call the new helpers.
    fn function_index(
        &mut self,
        f: u32,
    ) -> Result<u32, wasm_encoder::reencode::Error<Self::Error>> {
        Ok(if f >= self.trap { f + 1 } else { f })
    }
}

impl Meter {
    fn subtract(&self, out: &mut Vec<I>) {
        out.extend([
            I::I64Sub,
            I::GlobalSet(self.global),
            I::GlobalGet(self.global),
            I::I64Const(0),
            I::I64LtS,
            I::If(wasm_encoder::BlockType::Empty),
            I::Call(self.trap),
            I::Unreachable,
            I::End,
        ]);
    }

    fn body(&mut self, body: wasmparser::FunctionBody, params: u32) -> Result<Function> {
        let mut locals = Vec::new();
        let mut tmp = params;
        for l in body.get_locals_reader()? {
            let (n, t) = l?;
            tmp += n;
            locals.push((n, self.val_type(t)?));
        }
        locals.push((1, ValType::I32));
        let mut f = Function::new(locals);
        let mut block = Vec::new();
        let mut charge = Vec::with_capacity(11);
        let mut cost = 0;
        for op in body.get_operators_reader()? {
            let op = op?;
            let shift = match op {
                Operator::MemoryCopy { .. }
                | Operator::MemoryFill { .. }
                | Operator::MemoryInit { .. }
                | Operator::TableCopy { .. }
                | Operator::TableFill { .. }
                | Operator::TableInit { .. } => Some((6, I::I64ShrU)),
                Operator::MemoryGrow { .. } => Some((10, I::I64Shl)),
                Operator::TableGrow { .. } => Some((4, I::I64Shl)),
                _ => None,
            };
            if let Some((bits, ins)) = shift {
                block.extend([
                    I::LocalSet(tmp),
                    I::GlobalGet(self.global),
                    I::LocalGet(tmp),
                    I::I64ExtendI32U,
                    I::I64Const(bits),
                    ins,
                ]);
                self.subtract(&mut block);
                block.push(I::LocalGet(tmp));
            }
            cost += if matches!(op, Operator::Call { .. } | Operator::CallIndirect { .. }) {
                10
            } else {
                1
            };
            // Taken branches can overpay for skipped instructions. Only a
            // branch target or conditional entry needs a fresh precharge.
            let boundary = matches!(
                op,
                Operator::Loop { .. } | Operator::If { .. } | Operator::Else | Operator::End
            );
            block.push(self.instruction(op)?);
            if boundary {
                charge.clear();
                charge.extend([I::GlobalGet(self.global), I::I64Const(cost)]);
                self.subtract(&mut charge);
                for ins in charge.iter().chain(&block) {
                    f.instruction(ins);
                }
                block.clear();
                cost = 0;
            }
        }
        Ok(f)
    }
}

pub(super) fn instrument(bytes: &[u8]) -> Result<Vec<u8>> {
    let mut m = Module::new();
    let mut re = Meter::default();
    let mut types = Vec::new();
    let mut params = Vec::new();
    let mut imports = ImportSection::new();
    let mut globals = GlobalSection::new();
    let mut code = CodeSection::new();
    for p in Parser::new(0).parse_all(bytes) {
        match p? {
            Payload::Version { .. } | Payload::End(_) => {}
            Payload::TypeSection(r) => {
                for ty in r.clone().into_iter_err_on_gc_types() {
                    types.push(ty?.params().len() as u32);
                }
                let mut ts = TypeSection::new();
                re.parse_type_section(&mut ts, r)?;
                ts.ty().function([], []);
                ts.ty().function([ValType::I64], []);
                ts.ty().function([], [ValType::I64]);
                m.section(&ts);
            }
            Payload::ImportSection(r) => {
                re.parse_import_section(&mut imports, r)?;
                re.trap = imports.len();
            }
            Payload::FunctionSection(r) => {
                let base = types.len() as u32;
                imports.import(
                    "tentaflow_client",
                    "fuel_exhausted",
                    EntityType::Function(base),
                );
                m.section(&imports);
                let mut fs = FunctionSection::new();
                for idx in r {
                    let idx = idx?;
                    params.push(types[idx as usize]);
                    fs.function(idx);
                }
                fs.function(base + 1).function(base + 2);
                m.section(&fs);
            }
            Payload::TableSection(r) => {
                let mut s = wasm_encoder::TableSection::new();
                re.parse_table_section(&mut s, r)?;
                m.section(&s);
            }
            Payload::MemorySection(r) => {
                let mut s = wasm_encoder::MemorySection::new();
                re.parse_memory_section(&mut s, r)?;
                m.section(&s);
            }
            Payload::GlobalSection(r) => re.parse_global_section(&mut globals, r)?,
            Payload::ExportSection(r) => {
                re.global = globals.len();
                globals.global(
                    GlobalType {
                        val_type: ValType::I64,
                        mutable: true,
                        shared: false,
                    },
                    &ConstExpr::i64_const(0),
                );
                m.section(&globals);
                let mut es = ExportSection::new();
                re.parse_export_section(&mut es, r)?;
                let set = re.trap + 1 + params.len() as u32;
                es.export("__tf_fuel_set", ExportKind::Func, set);
                es.export("__tf_fuel_get", ExportKind::Func, set + 1);
                m.section(&es);
            }
            Payload::ElementSection(r) => {
                let mut s = wasm_encoder::ElementSection::new();
                re.parse_element_section(&mut s, r)?;
                m.section(&s);
            }
            Payload::DataCountSection { count, .. } => {
                m.section(&wasm_encoder::DataCountSection { count });
            }
            Payload::CodeSectionStart { .. } => {}
            Payload::CodeSectionEntry(body) => {
                code.function(&re.body(body, params[code.len() as usize])?);
                if code.len() as usize == params.len() {
                    let mut set = Function::new([]);
                    set.instruction(&I::LocalGet(0))
                        .instruction(&I::GlobalSet(re.global))
                        .instruction(&I::End);
                    let mut get = Function::new([]);
                    get.instruction(&I::GlobalGet(re.global))
                        .instruction(&I::End);
                    code.function(&set).function(&get);
                    m.section(&code);
                }
            }
            Payload::DataSection(r) => {
                let mut s = wasm_encoder::DataSection::new();
                re.parse_data_section(&mut s, r)?;
                m.section(&s);
            }
            Payload::CustomSection(r) => {
                if r.name().starts_with("tentaflow.") {
                    re.parse_custom_section(&mut m, r)?;
                }
            }
            _ => bail!("unsupported client section"),
        }
    }
    Ok(m.finish())
}

use super::super::essl::diagnostics::{Diagnostics, Loc};
use super::super::essl::preprocess::integer_value;
use super::ast::*;
use super::builtins::{call_builtin, dot, fold_float_op, is_builtin_signature};
use super::types::*;
use super::{DynamicTerm, Op, SetCost, Stage, Value, Variable, i32_to_lane, is_float_type, lane_to_i32, lanes};
use std::collections::{HashMap, HashSet};

const MAX_ALLOC_SLOTS: usize = 65536;
const MAX_COMPILE_EXPR_DEPTH: usize = 256;

#[derive(Clone)]
struct VarSym {
    ty: BaseType,
    array_len: Option<usize>,
    precision: Option<Precision>,
    storage: Storage,
    slot: Option<usize>,
    slot_count: usize,
    const_val: Option<ConstVal>,
    invariant: bool,
}

#[derive(Clone)]
struct Scope {
    vars: HashMap<String, VarSym>,
    structs: HashMap<String, usize>,
    default_float_prec: Option<Precision>,
    default_int_prec: Precision,
    default_sampler_prec: Precision,
}

#[derive(Clone)]
struct FuncParamSig {
    ty: BaseType,
    array_len: Option<usize>,
    precision: Option<Precision>,
    is_const: bool,
    qual: ParamQual,
    slot: usize,
    slot_count: usize,
}

struct FuncEntry {
    name: String,
    ret_ty: BaseType,
    ret_prec: Option<Precision>,
    ret_slot: usize,
    ret_slot_count: usize,
    params: Vec<FuncParamSig>,
    defined: bool,
    def_order: usize,
    direct_calls: Vec<usize>,
    reachable_calls: Vec<usize>,
    direct_used_globals: HashSet<String>,
    writes_output: bool,
}

#[derive(Clone, Copy)]
struct ValExpr<'a> {
    ty: BaseType,
    array_len: Option<usize>,
    slot: usize,
    slot_count: usize,
    precision: Option<Precision>,
    is_const: bool,
    has_call: bool,
    storage: Option<Storage>,
    const_val: Option<ConstVal>,
    var: Option<(&'a str, Loc)>,
    non_const_var: Option<(&'a str, Loc)>,
    cmp_lhs: Option<(&'a str, Loc)>,
}

impl<'a> ValExpr<'a> {
    fn angle_type(&self, structs: &[StructDef]) -> String {
        if let Some(n) = self.array_len {
            let elem = self.ty.angle_name(structs);
            if self.is_const {
                return format!("const array[{n}] of {elem}");
            }
            let prec = match (self.ty, self.precision) {
                (BaseType::Bool | BaseType::BVec(_) | BaseType::Void | BaseType::Struct(_), _) | (_, None) => String::new(),
                (_, Some(p)) => format!("{} ", p.as_str()),
            };
            let base = format!("{prec}array[{n}] of {elem}");
            return match self.storage {
                Some(Storage::Uniform) => format!("uniform {base}"),
                Some(Storage::Varying) => format!("varying {base}"),
                Some(Storage::FragData) => format!("FragData {base}"),
                _ => base,
            };
        }
        format_angle_type(self.ty, self.precision, self.is_const, self.storage, structs)
    }
}

#[derive(Clone)]
struct SlotRef {
    base: usize,
    terms: Vec<DynamicTerm>,
    slot_count: usize,
}

impl SlotRef {
    fn new(base: usize, slot_count: usize) -> Self {
        Self { base, terms: Vec::new(), slot_count }
    }
}

enum LValueTarget {
    Slots(SlotRef),
    Swizzle {
        addr: SlotRef,
        components: Vec<usize>,
    },
    MatrixCol {
        addr: SlotRef,
        dim: usize,
        col_static: Option<usize>,
        col_slot: Option<usize>,
        components: Option<Vec<usize>>,
        elem_idx_slot: Option<usize>,
    },
    VectorElem {
        addr: SlotRef,
        len: usize,
        idx_slot: usize,
    },
    Dummy,
}

fn stmts_have_return(stmts: &[Stmt]) -> bool {
    stmts.iter().any(stmt_has_return)
}

fn stmt_has_return(stmt: &Stmt) -> bool {
    match stmt {
        Stmt::Return { value: Some(_), .. } => true,
        Stmt::Block(inner) => stmts_have_return(inner),
        Stmt::If { then_branch, else_branch, .. } => {
            stmt_has_return(then_branch) || else_branch.as_deref().is_some_and(stmt_has_return)
        }
        Stmt::For { body, .. } => stmt_has_return(body),
        _ => false,
    }
}

fn is_deferred_arg_read(expr: &Expr) -> bool {
    match &expr.kind {
        ExprKind::Ident(_) => true,
        ExprKind::Field { base, .. } => is_deferred_arg_read(base),
        ExprKind::Index { base, index, .. } => {
            is_deferred_arg_read(base) && matches!(index.kind, ExprKind::IntLit(_) | ExprKind::Ident(_))
        }
        _ => false,
    }
}

fn builtin_cost(name: &str, args: &[ValExpr<'_>], result_ty: BaseType) -> SetCost {
    if matches!(name, "texture2D" | "texture2DProj" | "texture2DLod" | "texture2DProjLod")
        && let Some(sampler) = args.first()
    {
        return SetCost::Texture {
            sampler_slot: sampler.slot,
            proj: matches!(name, "texture2DProj" | "texture2DProjLod"),
        };
    }
    let lanes = result_ty.components().max(1);
    let input = args.first().map_or(1, |arg| match arg.ty {
        BaseType::Struct(_) | BaseType::Void => 1,
        ty => ty.components().max(1),
    });
    let work = match name {
        "textureCube" | "textureCubeLod" => 1,
        "dot" | "length" | "distance" => input.saturating_mul(4),
        "normalize" => input.saturating_mul(8),
        "cross" => 8,
        "reflect" | "refract" | "faceforward" => input.saturating_mul(4),
        "matrixCompMult" => lanes,
        "sin" | "cos" | "tan" | "asin" | "acos" | "atan" | "exp" | "log" | "exp2" | "log2" => lanes.saturating_mul(8),
        "pow" => lanes.saturating_mul(16),
        "sqrt" | "inversesqrt" => lanes.saturating_mul(4),
        "mod" | "smoothstep" => lanes.saturating_mul(4),
        "mix" | "clamp" | "step" | "min" | "max" => lanes.saturating_mul(2),
        _ => lanes,
    };
    SetCost::fixed(work)
}

fn int_op_out_of_seam(op: BinaryOp, x: i32, y: i32) -> bool {
    use BinaryOp::*;
    match op {
        Div => y == 0 || (x == i32::MIN && y == -1),
        Mod => y == 0 || x < 0 || y < 0,
        Shl | Shr => !(0..32).contains(&y),
        _ => false,
    }
}

pub(super) struct CompileOutput {
    pub stage: Stage,
}

pub(super) struct Compiler<'a> {
    diagnostics: &'a mut Diagnostics,
    vertex: bool,
    invariant_all: bool,
    essl3: bool,
    scopes: Vec<Scope>,
    stage: Stage,
    functions: Vec<FuncEntry>,
    fn_by_name: HashMap<String, Vec<usize>>,
    current_fn: Option<usize>,
    current_ret: Option<(BaseType, Option<Precision>, usize, usize)>,
    current_used_globals: HashSet<String>,
    loop_depth: usize,
    expr_depth: usize,
    used_frag_color: bool,
    used_frag_data: bool,
    next_order: usize,
    next_def_order: usize,
    next_symbol_id: usize,
    fatal_nesting: bool,
    total_private_bytes: u64,
    const_slots: HashMap<usize, ConstVal>,
    local_consts: HashMap<usize, ConstVal>,
    fold_local_consts: bool,
    stmt_reachable: bool,
    reachable_output_write: bool,
}

impl<'a> Compiler<'a> {
    pub(super) fn compile(
        items: &'a [TopItem],
        vertex: bool,
        invariant_all: bool,
        diagnostics: &'a mut Diagnostics,
    ) -> Option<CompileOutput> {
        Self::compile_mode(items, vertex, invariant_all, diagnostics, false)
    }

    pub(super) fn compile_essl3(
        items: &'a [TopItem],
        vertex: bool,
        invariant_all: bool,
        diagnostics: &'a mut Diagnostics,
    ) -> Option<CompileOutput> {
        Self::compile_mode(items, vertex, invariant_all, diagnostics, true)
    }

    fn compile_mode(
        items: &'a [TopItem],
        vertex: bool,
        invariant_all: bool,
        diagnostics: &'a mut Diagnostics,
        essl3: bool,
    ) -> Option<CompileOutput> {
        let global_scope = Scope {
            vars: HashMap::new(),
            structs: HashMap::new(),
            default_float_prec: vertex.then_some(Precision::High),
            default_int_prec: if vertex { Precision::High } else { Precision::Medium },
            default_sampler_prec: Precision::Low,
        };
        let mut c = Self {
            diagnostics,
            vertex,
            invariant_all,
            essl3,
            scopes: vec![global_scope],
            stage: Stage {
                vars: HashMap::new(),
                structs: Vec::new(),
                used_globals: HashSet::new(),
                invariant_position: vertex && invariant_all,
                invariant_frag_coord: false,
                float_seam: essl3,
                code: Vec::new(),
                functions: Vec::new(),
                values: Vec::new(),
                initial_values: Vec::new(),
                dirty: super::Dirty::new(0),
                output: 0,
                depth_range_slot: None,
            },
            functions: Vec::new(),
            fn_by_name: HashMap::new(),
            current_fn: None,
            current_ret: None,
            current_used_globals: HashSet::new(),
            loop_depth: 0,
            expr_depth: 0,
            used_frag_color: false,
            used_frag_data: false,
            next_order: 0,
            next_def_order: 0,
            next_symbol_id: 3001,
            fatal_nesting: false,
            total_private_bytes: 0,
            const_slots: HashMap::new(),
            local_consts: HashMap::new(),
            fold_local_consts: false,
            stmt_reachable: true,
            reachable_output_write: false,
        };
        c.init_builtins();
        for item in items {
            if c.diagnostics.capped() || c.fatal_nesting {
                break;
            }
            let _ = c.compile_top_item(item);
        }
        if c.total_private_bytes > MAX_TOTAL_PRIVATE_BYTES {
            c.diagnostics.error(Loc::default(), "Total size of declared private variables exceeds implementation-defined limit", "");
        }
        if !c.diagnostics.failed() {
            c.finalize()?;
        } else {
            return None;
        }
        Some(CompileOutput {
            stage: c.stage,
        })
    }

    fn init_builtins(&mut self) {
        if self.vertex {
            self.declare_builtin("gl_Position", Storage::Output, BaseType::Vec(4), None, Some(Precision::High), None);
            self.declare_builtin("gl_PointSize", Storage::PointSize, BaseType::Float, None, Some(Precision::Medium), None);
        } else {
            self.declare_builtin("gl_FragColor", Storage::FragColor, BaseType::Vec(4), None, Some(Precision::Medium), None);
            self.declare_builtin("gl_FragData", Storage::FragData, BaseType::Vec(4), Some(1), Some(Precision::Medium), None);
            self.declare_builtin("gl_FragCoord", Storage::FragCoord, BaseType::Vec(4), None, Some(Precision::Medium), None);
            self.declare_builtin("gl_FrontFacing", Storage::FrontFacing, BaseType::Bool, None, None, None);
            self.declare_builtin("gl_PointCoord", Storage::PointCoord, BaseType::Vec(2), None, Some(Precision::Medium), None);
        }
        for (name, val) in [
            ("gl_MaxVertexAttribs", 16),
            ("gl_MaxVertexUniformVectors", 4096),
            ("gl_MaxVaryingVectors", 31),
            ("gl_MaxVertexTextureImageUnits", 32),
            ("gl_MaxCombinedTextureImageUnits", 64),
            ("gl_MaxTextureImageUnits", 32),
            ("gl_MaxFragmentUniformVectors", 4096),
            ("gl_MaxDrawBuffers", 1),
        ] {
            self.declare_builtin(name, Storage::Const, BaseType::Int, None, Some(Precision::Medium), Some(ConstVal::scalar_int(val)));
        }
        let dr_id = self.stage.structs.len();
        let dr_def = StructDef::new(
            "gl_DepthRangeParameters".to_owned(),
            0,
            vec![
                StructField { name: "near".to_owned(), ty: BaseType::Float, precision: Some(Precision::High), array_len: None },
                StructField { name: "far".to_owned(), ty: BaseType::Float, precision: Some(Precision::High), array_len: None },
                StructField { name: "diff".to_owned(), ty: BaseType::Float, precision: Some(Precision::High), array_len: None },
            ],
            false,
            false,
            1,
            &self.stage.structs,
        );
        self.stage.structs.push(dr_def);
        self.scopes[0].structs.insert("gl_DepthRangeParameters".to_owned(), dr_id);
        let dr_slot = self.alloc_slots(3).unwrap();
        self.stage.values[dr_slot][0] = 0.;
        self.stage.values[dr_slot + 1][0] = 1.;
        self.stage.values[dr_slot + 2][0] = 1.;
        self.stage.depth_range_slot = Some(dr_slot);
        self.scopes[0].vars.insert(
            "gl_DepthRange".to_owned(),
            VarSym {
                ty: BaseType::Struct(dr_id),
                array_len: None,
                precision: None,
                storage: Storage::Uniform,
                slot: Some(dr_slot),
                slot_count: 3,
                const_val: None,
                invariant: false,
            },
        );
    }

    fn declare_builtin(
        &mut self,
        name: &str,
        storage: Storage,
        ty: BaseType,
        array_len: Option<usize>,
        precision: Option<Precision>,
        const_val: Option<ConstVal>,
    ) {
        let count = array_len.unwrap_or(1);
        let slot = self.alloc_slots(count).unwrap();
        if let Some(cv) = const_val {
            self.stage.values[slot] = cv.to_value();
        } else if name == "gl_PointSize" {
            self.stage.values[slot][0] = 1.;
        }
        let order = self.next_order;
        self.next_order += 1;
        let sym = VarSym {
            ty,
            array_len,
            precision,
            storage,
            slot: Some(slot),
            slot_count: count,
            const_val,
            invariant: false,
        };
        self.scopes[0].vars.insert(name.to_owned(), sym);
        if matches!(
            storage,
            Storage::Output | Storage::FragColor | Storage::FragData | Storage::FragCoord | Storage::FrontFacing | Storage::PointCoord | Storage::PointSize
        ) {
            self.stage.vars.insert(
                name.to_owned(),
                Variable {
                    array_len,
                    storage,
                    ty,
                    precision,
                    slot: Some(slot),
                    invariant: false,
                    order,
                },
            );
        }
    }

    fn alloc_slots(&mut self, count: usize) -> Option<usize> {
        let base = self.stage.values.len();
        let end = base.checked_add(count)?;
        if end > MAX_ALLOC_SLOTS {
            self.diagnostics.global_error("Size of declared variable exceeds implementation-defined limit");
            return None;
        }
        self.stage.values.resize(end, [0.; 16]);
        Some(base)
    }

    fn alloc(&mut self) -> Option<usize> {
        self.alloc_slots(1)
    }

    fn invalidate_slot_consts(&mut self, base: usize, count: usize) {
        let end = base.saturating_add(count.max(1));
        self.local_consts.retain(|&slot, _| slot < base || slot >= end);
    }

    fn invalidate_target_consts(&mut self, target: &LValueTarget) {
        match target {
            LValueTarget::Slots(addr) if addr.terms.is_empty() => {
                self.invalidate_slot_consts(addr.base, addr.slot_count);
            }
            LValueTarget::Dummy => {}
            _ => self.local_consts.clear(),
        }
    }

    fn push_scope(&mut self) {
        let parent = self.scopes.last().unwrap();
        self.scopes.push(Scope {
            vars: HashMap::new(),
            structs: HashMap::new(),
            default_float_prec: parent.default_float_prec,
            default_int_prec: parent.default_int_prec,
            default_sampler_prec: parent.default_sampler_prec,
        });
    }

    fn pop_scope(&mut self) {
        self.scopes.pop();
    }

    fn lookup_var(&self, name: &str) -> Option<&VarSym> {
        for scope in self.scopes.iter().rev() {
            if let Some(v) = scope.vars.get(name) {
                return Some(v);
            }
        }
        None
    }

    fn lookup_struct(&self, name: &str) -> Option<usize> {
        for scope in self.scopes.iter().rev() {
            if let Some(&id) = scope.structs.get(name) {
                return Some(id);
            }
        }
        None
    }

    fn check_identifier(&mut self, name: &str, loc: Loc) -> Option<()> {
        if BaseType::parse_builtin(name).is_some() {
            self.diagnostics.error(loc, "syntax error", name);
            return None;
        }
        if matches!(
            name,
            "gl_Position"
                | "gl_PointSize"
                | "gl_FragColor"
                | "gl_FragData"
                | "gl_FragCoord"
                | "gl_FrontFacing"
                | "gl_PointCoord"
                | "gl_DepthRange"
                | "gl_DepthRangeParameters"
                | "gl_MaxVertexAttribs"
                | "gl_MaxVertexUniformVectors"
                | "gl_MaxVaryingVectors"
                | "gl_MaxVertexTextureImageUnits"
                | "gl_MaxCombinedTextureImageUnits"
                | "gl_MaxTextureImageUnits"
                | "gl_MaxFragmentUniformVectors"
                | "gl_MaxDrawBuffers"
        ) {
            self.diagnostics.error(loc, "redeclaration of built-in is not allowed", name);
            return None;
        }
        if name.starts_with("gl_") || name.starts_with("webgl_") || name.starts_with("_webgl_") {
            self.diagnostics.error(loc, "reserved built-in name", name);
            return None;
        }
        if name.contains("__") {
            self.diagnostics.error(
                loc,
                "identifiers containing two consecutive underscores (__) are reserved as possible future keywords",
                name,
            );
            return None;
        }
        Some(())
    }

    fn resolve_precision(&mut self, loc: Loc, ty: BaseType, explicit: Option<Precision>) -> Option<Option<Precision>> {
        match ty {
            BaseType::Void => {
                if explicit.is_some() {
                    self.diagnostics.error(loc, "illegal type for precision qualifier", "void");
                }
                Some(None)
            }
            BaseType::Bool | BaseType::BVec(_) => {
                if explicit.is_some() {
                    let tok = match ty {
                        BaseType::Bool => "bool",
                        BaseType::BVec(2) => "bvec2",
                        BaseType::BVec(3) => "bvec3",
                        BaseType::BVec(4) => "bvec4",
                        _ => unreachable!(),
                    };
                    self.diagnostics.error(loc, "illegal type for precision qualifier", tok);
                }
                Some(None)
            }
            BaseType::Struct(_) => {
                if explicit.is_some() {
                    self.diagnostics.error(loc, "illegal type for precision qualifier", "structure");
                    return None;
                }
                Some(None)
            }
            BaseType::Int | BaseType::IVec(_) => {
                Some(Some(explicit.unwrap_or(self.scopes.last().unwrap().default_int_prec)))
            }
            BaseType::Sampler2D | BaseType::SamplerCube => {
                Some(Some(explicit.unwrap_or(self.scopes.last().unwrap().default_sampler_prec)))
            }
            BaseType::Float | BaseType::Vec(_) | BaseType::Mat(_) => {
                match explicit.or(self.scopes.last().unwrap().default_float_prec) {
                    Some(p) => Some(Some(p)),
                    None => {
                        self.diagnostics.error(loc, "No precision specified for (float)", "");
                        Some(Some(Precision::High))
                    }
                }
            }
        }
    }

    fn resolve_type_spec(&mut self, spec: &'a TypeSpec) -> Option<(BaseType, Option<Precision>)> {
        let ty = match &spec.kind {
            TypeSpecKind::Named(name) => {
                if let Some(bt) = BaseType::parse_builtin(name) {
                    bt
                } else if let Some(id) = self.lookup_struct(name) {
                    if name.starts_with("gl_") || name.starts_with("webgl_") || name.starts_with("_webgl_") {
                        self.diagnostics.error(spec.loc, "reserved built-in name", name);
                    }
                    BaseType::Struct(id)
                } else {
                    self.diagnostics.error(spec.loc, "syntax error", name);
                    return None;
                }
            }
            TypeSpecKind::StructDef(decl) => {
                let id = self.define_struct(decl)?;
                BaseType::Struct(id)
            }
        };
        let prec = self.resolve_precision(spec.loc, ty, spec.precision)?;
        Some((ty, prec))
    }

    fn define_struct(&mut self, decl: &'a StructDecl) -> Option<usize> {
        if let Some((ref name, loc)) = decl.name {
            let _ = self.check_identifier(name, loc);
            let is_global = self.scopes.len() == 1;
            let scope = self.scopes.last().unwrap();
            if scope.structs.contains_key(name)
                || scope.vars.contains_key(name)
                || (is_global && self.fn_by_name.contains_key(name))
            {
                self.diagnostics.error(loc, "redefinition of a struct", name);
                return None;
            }
        }
        let mut fields = Vec::new();
        let mut seen_fields = HashSet::new();
        let mut contains_sampler = false;
        let mut contains_array = false;
        let mut max_child_depth = 0usize;
        for fdecl in &decl.fields {
            let (fty, fprec) = self.resolve_type_spec(&fdecl.ty)?;
            if fty == BaseType::Void {
                for fd in &fdecl.declarators {
                    self.diagnostics.error(fd.loc, "illegal use of type 'void'", &fd.name);
                }
                return None;
            }
            if fty.is_sampler() {
                contains_sampler = true;
            }
            if let BaseType::Struct(sid) = fty {
                let child = &self.stage.structs[sid];
                if child.contains_sampler {
                    contains_sampler = true;
                }
                if child.contains_array {
                    contains_array = true;
                }
                max_child_depth = max_child_depth.max(child.nesting_depth);
            }
            for fd in &fdecl.declarators {
                let _ = self.check_identifier(&fd.name, fd.loc);
                if !seen_fields.insert(fd.name.clone()) {
                    self.diagnostics.error(fd.loc, "Duplicate field name in structure", &fd.name);
                    return None;
                }
                if let BaseType::Struct(sid) = fty && self.stage.structs[sid].nesting_depth >= 4 {
                    let sname = self.stage.structs[sid].name.clone();
                    self.diagnostics.error(
                        fd.loc,
                        &format!("Reference of struct type {sname} exceeds maximum allowed nesting level of 4"),
                        &fd.name,
                    );
                    self.fatal_nesting = true;
                    return None;
                }
                let array_len = if let Some((ref expr, bloc)) = fd.array_size {
                    contains_array = true;
                    Some(self.eval_array_size(expr, bloc)?)
                } else {
                    None
                };
                fields.push(StructField {
                    name: fd.name.clone(),
                    ty: fty,
                    precision: fprec,
                    array_len,
                });
            }
        }
        let id = self.stage.structs.len();
        let symbol_id = self.next_symbol_id;
        self.next_symbol_id += 1;
        let name = decl.name.as_ref().map_or_else(String::new, |(n, _)| n.clone());
        let def = StructDef::new(
            name.clone(),
            symbol_id,
            fields,
            contains_sampler,
            contains_array,
            1 + max_child_depth,
            &self.stage.structs,
        );
        self.stage.structs.push(def);
        if !name.is_empty() {
            self.scopes.last_mut().unwrap().structs.insert(name, id);
        }
        Some(id)
    }

    fn eval_array_size(&mut self, expr: &'a Expr, loc: Loc) -> Option<usize> {
        let mut dummy_code = Vec::new();
        let val = self.compile_expr(expr, &mut dummy_code)?;
        if val.ty != BaseType::Int {
            self.diagnostics.error(loc, "array size must be a constant integer expression", "");
            return Some(1);
        }
        let Some(n) = val.const_val.and_then(ConstVal::as_int) else {
            self.diagnostics.error(loc, "constant expression required", "");
            self.diagnostics.error(loc, "array size must be a constant integer expression", "");
            return Some(1);
        };
        if n < 0 {
            self.diagnostics.error(loc, "array size must be non-negative", "");
            return Some(1);
        }
        if n == 0 {
            self.diagnostics.error(loc, "array size must be greater than zero", "");
            return Some(1);
        }
        Some(n as usize)
    }

    fn check_variable_size(&mut self, name: &str, loc: Loc, storage: Storage, ty: BaseType, array_len: Option<usize>) -> bool {
        let variable_size = if storage == Storage::Uniform {
            checked_uniform_bytes(ty, array_len, &self.stage.structs)
        } else {
            checked_private_bytes(ty, array_len, &self.stage.structs)
        }
        .unwrap_or(u64::MAX);
        if variable_size >= MAX_VARIABLE_BYTES {
            self.diagnostics.error(loc, "Size of declared variable exceeds implementation-defined limit", name);
            return false;
        }
        if matches!(storage, Storage::Varying | Storage::Local | Storage::Global | Storage::Const) {
            if variable_size >= MAX_PRIVATE_BYTES {
                self.diagnostics.error(loc, "Size of declared private variable exceeds implementation-defined limit", name);
                return false;
            }
            self.total_private_bytes = self.total_private_bytes.saturating_add(variable_size);
        }
        true
    }

    fn handle_precision_stmt(&mut self, prec: Precision, ty_name: &str, ty_loc: Loc) -> Option<()> {
        let is_struct = self.lookup_struct(ty_name).is_some();
        let scope = self.scopes.last_mut().unwrap();
        match ty_name {
            "float" => scope.default_float_prec = Some(prec),
            "int" => scope.default_int_prec = prec,
            "sampler2D" | "samplerCube" => scope.default_sampler_prec = prec,
            _ => {
                let tok = if is_struct {
                    "structure"
                } else {
                    match BaseType::parse_builtin(ty_name).and_then(BaseType::scalar_base) {
                        Some(BaseType::Float) => "float",
                        Some(BaseType::Int) => "int",
                        Some(BaseType::Bool) => "bool",
                        _ => ty_name,
                    }
                };
                self.diagnostics.error(ty_loc, "illegal type argument for default precision qualifier", tok);
                return None;
            }
        }
        Some(())
    }

    fn compile_top_item(&mut self, item: &'a TopItem) -> Option<()> {
        match item {
            TopItem::Precision { prec, ty_name, ty_loc, .. } => {
                self.handle_precision_stmt(*prec, ty_name, *ty_loc)
            }
            TopItem::Invariant { loc, name, name_loc } => {
                if name == "gl_Position" && self.vertex {
                    self.stage.invariant_position = true;
                    return Some(());
                }
                if name == "gl_PointSize" && self.vertex {
                    return Some(());
                }
                if name == "gl_FragCoord" && !self.vertex {
                    self.stage.invariant_frag_coord = true;
                    return Some(());
                }
                if matches!(name.as_str(), "gl_PointCoord" | "gl_FragColor" | "gl_FragData") && !self.vertex {
                    return Some(());
                }
                let Some(var) = self.scopes[0].vars.get_mut(name) else {
                    self.diagnostics.error(*name_loc, "undeclared identifier declared as invariant or precise", name);
                    return None;
                };
                if var.storage != Storage::Varying {
                    self.diagnostics.error(*loc, "Cannot be qualified as invariant.", "invariant");
                    return None;
                }
                var.invariant = true;
                if let Some(sv) = self.stage.vars.get_mut(name) {
                    sv.invariant = true;
                }
                Some(())
            }
            TopItem::Var(decl) => {
                let mut init_code = Vec::new();
                let res = self.compile_var_decl(decl, true, &mut init_code);
                self.stage.code.extend(init_code);
                res
            }
            TopItem::Func(func) => self.compile_func(func),
        }
    }

    fn compile_var_decl(&mut self, decl: &'a VarDecl, is_global: bool, code: &mut Vec<Op>) -> Option<()> {
        let (ty, prec) = self.resolve_type_spec(&decl.ty)?;
        if decl.declarators.is_empty() {
            return Some(());
        }
        if ty == BaseType::Void {
            for d in &decl.declarators {
                self.diagnostics.error(d.loc, "illegal use of type 'void'", &d.name);
            }
            return None;
        }
        let storage = match decl.qualifier {
            Qualifier::None => if is_global { Storage::Global } else { Storage::Local },
            Qualifier::Const => Storage::Const,
            Qualifier::Attribute => {
                if !self.vertex {
                    self.diagnostics.error(decl.qual_loc, " supported in vertex shaders only", "attribute");
                }
                Storage::Attribute
            }
            Qualifier::Uniform => Storage::Uniform,
            Qualifier::Varying => Storage::Varying,
        };

        if storage == Storage::Attribute {
            if matches!(ty, BaseType::Bool | BaseType::BVec(_) | BaseType::Int | BaseType::IVec(_)) {
                self.diagnostics.error(decl.qual_loc, "cannot be bool or int", "attribute");
            }
            if matches!(ty, BaseType::Struct(_)) {
                self.diagnostics.error(decl.qual_loc, "cannot be used with a structure", "attribute");
            }
            if ty.is_sampler() {
                self.diagnostics.error(decl.ty.loc, &format!("{}s must be uniform", ty.angle_name(&self.stage.structs)), &ty.angle_name(&self.stage.structs));
                return None;
            }
        }
        if storage == Storage::Varying {
            if matches!(ty, BaseType::Bool | BaseType::BVec(_) | BaseType::Int | BaseType::IVec(_)) {
                self.diagnostics.error(decl.qual_loc, "cannot be bool or int", "varying");
            }
            if matches!(ty, BaseType::Struct(_)) {
                self.diagnostics.error(decl.qual_loc, "cannot be used with a structure", "varying");
            }
            if ty.is_sampler() {
                self.diagnostics.error(decl.ty.loc, &format!("{}s must be uniform", ty.angle_name(&self.stage.structs)), &ty.angle_name(&self.stage.structs));
                return None;
            }
        }
        if storage != Storage::Uniform
            && let BaseType::Struct(id) = ty
            && self.stage.structs[id].contains_sampler
        {
            self.diagnostics.error(decl.ty.loc, "structures must be uniform (structure contains a sampler)", "structure");
            return None;
        }

        for d in &decl.declarators {
            self.check_identifier(&d.name, d.loc)?;
            let is_top = self.scopes.len() == 1;
            {
                let cur = self.scopes.last().unwrap();
                if cur.vars.contains_key(&d.name)
                    || cur.structs.contains_key(&d.name)
                    || (is_top && self.fn_by_name.contains_key(&d.name))
                {
                    self.diagnostics.error(d.loc, "redefinition", &d.name);
                    return None;
                }
            }
            let array_len = if let Some((ref expr, bloc)) = d.array_size {
                if storage == Storage::Attribute {
                    self.diagnostics.error(decl.qual_loc, "cannot declare arrays of this qualifier", "attribute");
                } else if storage == Storage::Const {
                    self.diagnostics.error(decl.qual_loc, "cannot declare arrays of this qualifier", "const");
                }
                Some(self.eval_array_size(expr, bloc)?)
            } else {
                None
            };
            let size_ok = self.check_variable_size(&d.name, d.loc, storage, ty, array_len);

            let full_slot_count = checked_slot_count(ty, array_len, &self.stage.structs).unwrap_or(1).max(1);
            let fits = self.stage.values.len().checked_add(full_slot_count).is_some_and(|end| end <= MAX_ALLOC_SLOTS);
            let slot_count = if size_ok && fits && !(storage == Storage::Uniform && full_slot_count > 4096) {
                full_slot_count
            } else {
                1
            };
            let slot = self.alloc_slots(slot_count)?;

            let mut const_val = None;
            let mut local_const = None;
            if let Some((ref init_expr, eq_loc)) = d.init {
                if matches!(storage, Storage::Attribute | Storage::Uniform | Storage::Varying) {
                    let qtok = match storage {
                        Storage::Attribute => "attribute",
                        Storage::Uniform => "uniform",
                        Storage::Varying => "varying",
                        _ => unreachable!(),
                    };
                    self.diagnostics.error(eq_loc, " cannot initialize this type of qualifier ", qtok);
                } else {
                    let rhs_opt = self.compile_expr(init_expr, code);
                    if let Some((_, bracket_loc)) = &d.array_size {
                        self.diagnostics.error(
                            *bracket_loc,
                            "first-class arrays (array initializer) supported in GLSL ES 3.00 and above only",
                            "[]",
                        );
                    }
                    if storage != Storage::Uniform && ty.is_sampler() {
                        let sname = ty.angle_name(&self.stage.structs);
                        self.diagnostics.error(decl.ty.loc, &format!("{sname}s must be uniform"), &sname);
                    }
                    if let Some(rhs) = rhs_opt {
                        let target_str = if let Some(n) = array_len {
                            let elem = ty.angle_name(&self.stage.structs);
                            let p = prec.map_or(String::new(), |p| format!("{} ", p.as_str()));
                            format!("{p}array[{n}] of {elem}")
                        } else {
                            format_angle_type(ty, prec, storage == Storage::Const, Some(storage), &self.stage.structs)
                        };
                        if ty.is_sampler() || rhs.ty.is_sampler() {
                            self.diagnostics.error(eq_loc, "Invalid operation for variables with an opaque type", "=");
                            self.diagnostics.error(
                                eq_loc,
                                &format!("cannot convert from '{}' to '{target_str}'", rhs.angle_type(&self.stage.structs)),
                                "=",
                            );
                        } else if array_len.is_some() || rhs.array_len.is_some() {
                            self.diagnostics.error(eq_loc, "Invalid operation for arrays", "=");
                            self.diagnostics.error(
                                eq_loc,
                                &format!("cannot convert from '{}' to '{target_str}'", rhs.angle_type(&self.stage.structs)),
                                "=",
                            );
                        } else if rhs.ty != ty {
                            if rhs.ty == BaseType::Void {
                                self.diagnostics.error(eq_loc, "operation with void operands", "=");
                            } else if rhs.ty.components() != ty.components() && !matches!(ty, BaseType::Struct(_)) {
                                self.diagnostics.error(eq_loc, "dimension mismatch", "=");
                            }
                            self.diagnostics.error(
                                eq_loc,
                                &format!("cannot convert from '{}' to '{target_str}'", rhs.angle_type(&self.stage.structs)),
                                "=",
                            );
                        } else if storage == Storage::Const {
                            if let BaseType::Struct(id) = ty && self.stage.structs[id].contains_array {
                                self.diagnostics.error(eq_loc, "undefined operation for structs containing arrays", "=");
                                self.diagnostics.error(
                                    eq_loc,
                                    &format!("cannot convert from '{}' to '{target_str}'", rhs.angle_type(&self.stage.structs)),
                                    "=",
                                );
                            } else if !rhs.is_const {
                                self.diagnostics.error(eq_loc, &format!("assigning non-constant to '{target_str}'"), "=");
                            } else {
                                const_val = rhs.const_val;
                                if let Some(cv) = const_val {
                                    self.stage.values[slot] = cv.to_value();
                                    self.const_slots.insert(slot, cv);
                                } else {
                                    for i in 0..slot_count {
                                        if slot + i < self.stage.values.len() && rhs.slot + i < self.stage.values.len() {
                                            self.stage.values[slot + i] = self.stage.values[rhs.slot + i];
                                        }
                                        if let Some(&cv) = self.const_slots.get(&(rhs.slot + i)) {
                                            self.const_slots.insert(slot + i, cv);
                                        }
                                    }
                                }
                            }
                        } else if let BaseType::Struct(id) = ty && self.stage.structs[id].contains_array {
                            self.diagnostics.error(eq_loc, "undefined operation for structs containing arrays", "=");
                            self.diagnostics.error(
                                eq_loc,
                                &format!("cannot convert from '{}' to '{target_str}'", rhs.angle_type(&self.stage.structs)),
                                "=",
                            );
                        } else {
                            if is_global && !rhs.is_const {
                                if rhs.has_call {
                                    self.diagnostics.error(eq_loc, "global variable initializers must be constant expressions", "=");
                                } else {
                                    self.diagnostics.warning(
                                        eq_loc,
                                        "global variable initializers should be constant expressions (uniforms and globals are allowed in global initializers for legacy compatibility)",
                                        "=",
                                    );
                                }
                            }
                            if storage == Storage::Local {
                                local_const = rhs.const_val;
                            }
                            code.push(Op::Copy { dst: slot, src: rhs.slot, count: slot_count });
                        }
                    }
                }
            } else {
                if storage != Storage::Uniform && ty.is_sampler() {
                    let sname = ty.angle_name(&self.stage.structs);
                    self.diagnostics.error(decl.ty.loc, &format!("{sname}s must be uniform"), &sname);
                }
                if storage == Storage::Const {
                    if let BaseType::Struct(id) = ty && self.stage.structs[id].contains_array {
                        self.diagnostics.error(
                            d.loc,
                            "structures containing arrays may not be declared constant since they cannot be initialized",
                            &d.name,
                        );
                    } else {
                        self.diagnostics.error(d.loc, "variables with qualifier 'const' must be initialized", &d.name);
                    }
                } else if storage == Storage::Local {
                    code.push(Op::Zero { dst: slot, count: slot_count });
                }
            }

            let is_invariant = decl.invariant || (self.vertex && self.invariant_all && storage == Storage::Varying);
            let order = self.next_order;
            self.next_order += 1;
            let sym = VarSym {
                ty,
                array_len,
                precision: prec,
                storage,
                slot: Some(slot),
                slot_count,
                const_val,
                invariant: is_invariant,
            };
            self.scopes.last_mut().unwrap().vars.insert(d.name.clone(), sym);
            if storage == Storage::Local {
                if let Some(cv) = local_const {
                    self.local_consts.insert(slot, cv);
                } else {
                    self.invalidate_slot_consts(slot, slot_count);
                }
            }
            if is_global && matches!(storage, Storage::Attribute | Storage::Uniform | Storage::Varying) {
                self.stage.vars.insert(
                    d.name.clone(),
                    Variable {
                        array_len,
                        storage,
                        ty,
                        precision: prec,
                        slot: Some(slot),
                        invariant: is_invariant,
                        order,
                    },
                );
            }
        }
        Some(())
    }

    fn compile_func(&mut self, func: &'a FuncDecl) -> Option<()> {
        let _ = self.check_identifier(&func.name, func.name_loc);
        if self.scopes[0].vars.contains_key(&func.name) || self.scopes[0].structs.contains_key(&func.name) {
            self.diagnostics.error(func.name_loc, "redefinition of a function", &func.name);
            return None;
        }
        let (ret_ty, ret_prec) = self.resolve_type_spec(&func.ret_ty)?;
        if func.name == "main" && ret_ty != BaseType::Void {
            let rtok = ret_ty.angle_name(&self.stage.structs);
            self.diagnostics.error(func.ret_ty.loc, "main function cannot return a value", &rtok);
            return None;
        }
        if ret_ty.is_sampler() {
            let rtok = ret_ty.angle_name(&self.stage.structs);
            self.diagnostics.error(func.ret_ty.loc, &format!("{rtok}s can't be function return values"), &rtok);
        }
        if let BaseType::Struct(sid) = ret_ty && self.stage.structs[sid].contains_array {
            let rtok = ret_ty.angle_name(&self.stage.structs);
            self.diagnostics.error(func.ret_ty.loc, "structures containing arrays can't be function return values", &rtok);
        }
        let mut param_sigs = Vec::new();
        let mut param_names: Vec<Option<(String, Loc)>> = Vec::new();
        for p in &func.params {
            if p.is_const && matches!(p.qual, ParamQual::Out | ParamQual::InOut) {
                let qtok = if p.qual == ParamQual::Out { "out" } else { "inout" };
                self.diagnostics.error(p.qual_loc, "invalid parameter qualifier", qtok);
            }
            if matches!(p.ty.kind, TypeSpecKind::StructDef(_)) {
                let ptok = p.name.as_ref().map_or("", |(n, _)| n.as_str());
                self.diagnostics.error(p.ty.loc, "Function parameter type cannot be a structure definition", ptok);
                return None;
            }
            let (pty, pprec) = self.resolve_type_spec(&p.ty)?;
            if pty == BaseType::Void {
                if let Some((ref pname, ploc)) = p.name {
                    self.diagnostics.error(ploc, "illegal use of type 'void'", pname);
                } else {
                    self.diagnostics.error(p.ty.loc, "syntax error", "void");
                }
                return None;
            }
            if matches!(p.qual, ParamQual::Out | ParamQual::InOut) {
                let is_opaque = pty.is_sampler()
                    || matches!(pty, BaseType::Struct(id) if self.stage.structs[id].contains_sampler);
                if is_opaque {
                    let tok = pty.angle_name(&self.stage.structs);
                    self.diagnostics.error(p.ty.loc, "opaque types cannot be output parameters", &tok);
                }
            }
            let array_len = if let Some((ref expr, bloc)) = p.array_size {
                Some(self.eval_array_size(expr, bloc)?)
            } else {
                None
            };
            let (pname, ploc) = p.name.as_ref().map_or(("", p.ty.loc), |(n, l)| (n.as_str(), *l));
            let size_ok = self.check_variable_size(pname, ploc, Storage::Local, pty, array_len);
            let sc = checked_slot_count(pty, array_len, &self.stage.structs).unwrap_or(1).max(1);
            let slot_count = if size_ok { sc } else { 1 };
            let slot = self.alloc_slots(slot_count)?;
            param_sigs.push(FuncParamSig {
                ty: pty,
                array_len,
                precision: pprec,
                is_const: p.is_const,
                qual: p.qual,
                slot,
                slot_count,
            });
            param_names.push(p.name.clone());
        }

        if func.name == "main" && !param_sigs.is_empty() {
            self.diagnostics.error(func.name_loc, "function cannot take any parameter(s)", "main");
            return None;
        }

        let param_base_types: Vec<BaseType> = param_sigs.iter().map(|p| p.ty).collect();
        if !(self.essl3 && func.name == "texture")
            && param_sigs.iter().all(|p| p.array_len.is_none())
            && is_builtin_signature(&func.name, &param_base_types, self.essl3)
        {
            self.diagnostics.error(func.name_loc, "built-in functions cannot be redefined", &func.name);
            return None;
        }

        let existing_id = self.fn_by_name.get(&func.name).and_then(|ids| {
            ids.iter().copied().find(|&id| {
                let f = &self.functions[id];
                f.params.len() == param_sigs.len()
                    && f.params.iter().zip(&param_sigs).all(|(a, b)| a.ty == b.ty && a.array_len == b.array_len)
            })
        });

        let func_id = if let Some(id) = existing_id {
            let prev = &self.functions[id];
            if prev.ret_ty != ret_ty {
                let new_tok = match ret_ty.scalar_base() {
                    Some(BaseType::Float) => "float".to_owned(),
                    Some(BaseType::Int) => "int".to_owned(),
                    Some(BaseType::Bool) => "bool".to_owned(),
                    _ => ret_ty.angle_name(&self.stage.structs),
                };
                self.diagnostics.error(func.name_loc, "function must have the same return type in all of its declarations", &new_tok);
            }
            for (i, (a, b)) in prev.params.iter().zip(&param_sigs).enumerate() {
                if a.qual != b.qual || a.is_const != b.is_const {
                    let qtok = if b.is_const && !a.is_const {
                        "const"
                    } else {
                        match b.qual {
                            ParamQual::In => "in",
                            ParamQual::Out => "out",
                            ParamQual::InOut => "inout",
                        }
                    };
                    self.diagnostics.error(func.params[i].qual_loc, "function must have the same parameter qualifiers in all of its declarations", qtok);
                    return None;
                }
            }
            if func.body.is_some() && prev.defined {
                self.diagnostics.error(func.name_loc, "function already has a body", &func.name);
            }
            id
        } else {
            let id = self.functions.len();
            let ret_slot_count = checked_slot_count(ret_ty, None, &self.stage.structs).unwrap_or(0);
            let ret_slot = if ret_slot_count > 0 { self.alloc_slots(ret_slot_count)? } else { 0 };
            self.functions.push(FuncEntry {
                name: func.name.clone(),
                ret_ty,
                ret_prec,
                ret_slot,
                ret_slot_count,
                params: param_sigs.clone(),
                defined: false,
                def_order: usize::MAX,
                direct_calls: Vec::new(),
                reachable_calls: Vec::new(),
                direct_used_globals: HashSet::new(),
                writes_output: false,
            });
            self.stage.functions.push(Vec::new());
            self.fn_by_name.entry(func.name.clone()).or_default().push(id);
            id
        };

        let Some(ref stmts) = func.body else {
            return Some(());
        };

        self.functions[func_id].defined = true;
        self.functions[func_id].def_order = self.next_def_order;
        self.next_def_order += 1;
        let canonical_params = self.functions[func_id].params.clone();
        let canonical_ret_ty = self.functions[func_id].ret_ty;
        let canonical_ret_prec = self.functions[func_id].ret_prec;
        let ret_slot = self.functions[func_id].ret_slot;
        let ret_slot_count = self.functions[func_id].ret_slot_count;

        self.push_scope();
        for (sig, pname) in canonical_params.iter().zip(&param_names) {
            if let Some((name, loc)) = pname {
                self.check_identifier(name, *loc)?;
                if self.scopes.last().unwrap().vars.contains_key(name) {
                    self.diagnostics.error(*loc, "redefinition", name);
                    return None;
                }
                let storage = if sig.is_const { Storage::Const } else { Storage::Local };
                self.scopes.last_mut().unwrap().vars.insert(
                    name.clone(),
                    VarSym {
                        ty: sig.ty,
                        array_len: sig.array_len,
                        precision: sig.precision,
                        storage,
                        slot: Some(sig.slot),
                        slot_count: sig.slot_count,
                        const_val: None,
                        invariant: false,
                    },
                );
            }
        }

        let prev_fn = self.current_fn.replace(func_id);
        let prev_ret = self.current_ret.replace((canonical_ret_ty, canonical_ret_prec, ret_slot, ret_slot_count));
        let prev_used = std::mem::take(&mut self.current_used_globals);

        let prev_stmt_reachable = self.stmt_reachable;
        let prev_reachable_output = self.reachable_output_write;
        self.stmt_reachable = true;
        self.reachable_output_write = false;
        self.local_consts.clear();
        let mut body_code = Vec::new();
        for stmt in stmts {
            let falls = self.compile_stmt(stmt, &mut body_code).unwrap_or(false);
            self.stmt_reachable = falls;
        }
        let writes_output = self.reachable_output_write;
        self.stmt_reachable = prev_stmt_reachable;
        self.reachable_output_write = prev_reachable_output;
        self.functions[func_id].writes_output = writes_output;
        if canonical_ret_ty != BaseType::Void && !stmts_have_return(stmts) {
            self.diagnostics.error(func.name_loc, "Function does not return a value", &func.name);
        }

        let used = std::mem::replace(&mut self.current_used_globals, prev_used);
        self.current_fn = prev_fn;
        self.current_ret = prev_ret;
        self.pop_scope();
        self.local_consts.clear();

        self.functions[func_id].direct_used_globals = used;
        self.stage.functions[func_id] = body_code;
        Some(())
    }

    fn finalize(&mut self) -> Option<()> {
        let main_id = self.fn_by_name.get("main")
            .and_then(|ids| ids.iter().copied().find(|&id| self.functions[id].defined && self.functions[id].params.is_empty()));
        let Some(main_id) = main_id else {
            self.diagnostics.error(Loc { file: -1, line: -1 }, "Missing main()", "");
            return None;
        };

        let mut def_ids: Vec<usize> = (0..self.functions.len())
            .filter(|&id| self.functions[id].defined)
            .collect();
        def_ids.sort_by_key(|&id| self.functions[id].def_order);
        let mut visited = vec![false; self.functions.len()];
        let mut depths = vec![0u32; self.functions.len()];
        for id in def_ids {
            if !visited[id] {
                self.check_call_graph(id, &mut visited, &mut depths)?;
            }
        }

        if !self.vertex && self.used_frag_color && self.used_frag_data {
            self.diagnostics.global_error("cannot use both gl_FragData and gl_FragColor");
            return None;
        }

        let mut reachable = vec![false; self.functions.len()];
        let mut work = vec![main_id];
        reachable[main_id] = true;
        while let Some(id) = work.pop() {
            self.stage.used_globals.extend(self.functions[id].direct_used_globals.iter().cloned());
            for &callee in &self.functions[id].direct_calls {
                if !reachable[callee] {
                    reachable[callee] = true;
                    work.push(callee);
                }
            }
        }
        self.stage.used_globals.extend(self.current_used_globals.iter().cloned());

        self.stage.code.push(Op::Call(main_id));

        if !self.vertex && self.essl3 {
            let mut writes: Vec<bool> = self.functions.iter().map(|f| f.writes_output).collect();
            loop {
                let mut changed = false;
                for id in 0..self.functions.len() {
                    if !writes[id]
                        && self.functions[id].reachable_calls.iter().any(|&callee| writes.get(callee).copied().unwrap_or(false))
                    {
                        writes[id] = true;
                        changed = true;
                    }
                }
                if !changed {
                    break;
                }
            }
            if !writes.get(main_id).copied().unwrap_or(false) {
                self.diagnostics.global_error("Active draw buffers with missing fragment shader outputs");
                return None;
            }
        }

        let output_name = if self.vertex {
            "gl_Position"
        } else if self.used_frag_data {
            "gl_FragData"
        } else {
            "gl_FragColor"
        };
        self.stage.output = self.stage.vars[output_name].slot?;
        self.stage.initial_values = self.stage.values.clone();
        self.stage.dirty = super::Dirty::new(self.stage.values.len());
        Some(())
    }

    fn check_call_graph(&mut self, start: usize, visited: &mut [bool], depths: &mut [u32]) -> Option<()> {
        struct Frame {
            id: usize,
            calls: Vec<usize>,
            next: usize,
            max_depth: u32,
        }
        let mut frames = vec![Frame {
            id: start,
            calls: self.functions[start].direct_calls.clone(),
            next: 0,
            max_depth: 0,
        }];
        let mut stack = vec![start];
        while let Some(frame) = frames.last_mut() {
            let id = frame.id;
            if frame.next < frame.calls.len() {
                let callee = frame.calls[frame.next];
                frame.next += 1;
                if !self.functions[callee].defined {
                    let caller_name = &self.functions[id].name;
                    let callee_name = &self.functions[callee].name;
                    self.diagnostics.global_error(&format!("Function {callee_name}() called by {caller_name}() is undefined"));
                    return None;
                }
                if let Some(pos) = stack.iter().position(|&x| x == callee) {
                    let cycle = &stack[pos..];
                    if cycle.len() == 1 {
                        let name = &self.functions[callee].name;
                        self.diagnostics.global_error(&format!("Recursive function call in the following call chain: {name}"));
                    } else {
                        let mut chain: Vec<&str> = cycle.iter().rev().map(|&fid| self.functions[fid].name.as_str()).collect();
                        chain.insert(0, self.functions[callee].name.as_str());
                        self.diagnostics.global_error(&format!("Recursive function call in the following call chain: {}", chain.join(" <- ")));
                    }
                    return None;
                }
                if !visited[callee] {
                    stack.push(callee);
                    frames.push(Frame {
                        id: callee,
                        calls: self.functions[callee].direct_calls.clone(),
                        next: 0,
                        max_depth: 0,
                    });
                } else {
                    frame.max_depth = frame.max_depth.max(depths[callee]);
                }
            } else {
                let depth = frame.max_depth + 1;
                frames.pop();
                stack.pop();
                depths[id] = depth;
                if depth > 256 {
                    let name = &self.functions[id].name;
                    self.diagnostics.global_error(&format!("Call stack too deep (larger than 256) in function: {name}"));
                    return None;
                }
                visited[id] = true;
                if let Some(parent) = frames.last_mut() {
                    parent.max_depth = parent.max_depth.max(depth);
                }
            }
        }
        Some(())
    }

    fn mark_used(&mut self, name: &str) {
        if self.stage.vars.contains_key(name) {
            self.current_used_globals.insert(name.to_owned());
        }
    }

    fn compile_stmt(&mut self, stmt: &'a Stmt, code: &mut Vec<Op>) -> Option<bool> {
        let incoming = self.stmt_reachable;
        match stmt {
            Stmt::Empty => Some(incoming),
            Stmt::Block(stmts) => {
                self.push_scope();
                let mut can_fall = incoming;
                for s in stmts {
                    self.stmt_reachable = can_fall;
                    can_fall = self.compile_stmt(s, code).unwrap_or(false);
                }
                self.stmt_reachable = incoming;
                self.pop_scope();
                Some(can_fall)
            }
            Stmt::Precision { prec, ty_name, ty_loc, .. } => {
                self.handle_precision_stmt(*prec, ty_name, *ty_loc)?;
                Some(incoming)
            }
            Stmt::Var(decl) => {
                self.compile_var_decl(decl, false, code)?;
                Some(incoming)
            }
            Stmt::Expr(expr) => {
                self.compile_expr(expr, code)?;
                Some(incoming)
            }
            Stmt::If { cond, close_loc, then_branch, else_branch } => {
                self.compile_if(cond, *close_loc, then_branch, else_branch.as_deref(), code)
            }
            Stmt::While { loc, cond, .. } => {
                self.diagnostics.error(*loc, "This type of loop is not allowed", "while");
                self.diagnostics.error(*loc, "Missing init declaration", "for");
                let mut dummy = Vec::new();
                let cv = self.compile_expr(cond, &mut dummy)?;
                if let Some((lhs_name, lhs_loc)) = cv.cmp_lhs {
                    self.diagnostics.error(lhs_loc, "Expected loop index", lhs_name);
                } else {
                    self.diagnostics.error(*loc, "Invalid condition", "for");
                    if cv.const_val.and_then(ConstVal::as_bool) == Some(true) {
                        self.diagnostics.error(*loc, "Infinite loop detected in the shader", "");
                    }
                }
                None
            }
            Stmt::DoWhile { loc, .. } => {
                self.diagnostics.error(*loc, "This type of loop is not allowed", "do");
                None
            }
            Stmt::For { loc, init, cond, step, body } => {
                self.compile_for(*loc, init.as_deref(), cond.as_ref(), step.as_ref(), body, code)?;
                Some(incoming)
            }
            Stmt::Return { loc, value } => {
                let (ret_ty, _, ret_slot, ret_count) = self.current_ret?;
                match (ret_ty, value) {
                    (BaseType::Void, None) => {
                        code.push(Op::Return);
                        Some(false)
                    }
                    (BaseType::Void, Some(_)) => {
                        self.diagnostics.error(*loc, "void function cannot return a value", "return");
                        None
                    }
                    (_, None) => {
                        self.diagnostics.error(*loc, "non-void function must return a value", "return");
                        None
                    }
                    (_, Some(expr)) => {
                        let val = self.compile_expr(expr, code)?;
                        if val.ty != ret_ty || val.array_len.is_some() {
                            self.diagnostics.error(*loc, "function return is not matching type:", "return");
                            return None;
                        }
                        code.push(Op::Copy { dst: ret_slot, src: val.slot, count: ret_count });
                        code.push(Op::Return);
                        Some(false)
                    }
                }
            }
            Stmt::Break(loc) => {
                if self.loop_depth == 0 {
                    self.diagnostics.error(*loc, "break statement only allowed in loops and switch statements", "");
                    return None;
                }
                code.push(Op::Break);
                Some(false)
            }
            Stmt::Continue(loc) => {
                if self.loop_depth == 0 {
                    self.diagnostics.error(*loc, "continue statement only allowed in loops", "");
                    return None;
                }
                code.push(Op::Continue);
                Some(false)
            }
            Stmt::Discard(loc) => {
                if self.vertex {
                    self.diagnostics.error(*loc, "discard supported in fragment shaders only", "discard");
                    return None;
                }
                code.push(Op::Discard);
                Some(false)
            }
        }
    }

    #[inline(never)]
    fn compile_if(
        &mut self,
        cond: &'a Expr,
        close_loc: Loc,
        then_branch: &'a Stmt,
        else_branch: Option<&'a Stmt>,
        code: &mut Vec<Op>,
    ) -> Option<bool> {
        let incoming = self.stmt_reachable;
        self.stmt_reachable = incoming;
        let cv = self.compile_expr(cond, code)?;
        if cv.ty != BaseType::Bool {
            self.diagnostics.error(close_loc, "boolean expression expected", "");
            self.diagnostics.error(close_loc, "boolean expression expected", "");
            return None;
        }
        let const_cond = cv.const_val.and_then(ConstVal::as_bool);
        let then_reach = incoming && const_cond != Some(false);
        let else_reach = incoming && const_cond != Some(true);
        let saved_used = self.current_used_globals.clone();
        let base_consts = self.local_consts.clone();
        self.local_consts = base_consts.clone();
        self.stmt_reachable = then_reach;
        let mut then_code = Vec::new();
        let then_fall = self.compile_stmt(then_branch, &mut then_code)?;
        let then_consts = std::mem::replace(&mut self.local_consts, base_consts.clone());
        let then_used = std::mem::replace(&mut self.current_used_globals, saved_used.clone());

        let mut else_code = Vec::new();
        let else_fall = if let Some(eb) = else_branch {
            self.stmt_reachable = else_reach;
            self.compile_stmt(eb, &mut else_code)?
        } else {
            else_reach
        };
        let else_consts = std::mem::replace(&mut self.local_consts, HashMap::new());
        self.local_consts = match const_cond {
            Some(true) => then_consts,
            Some(false) => else_consts,
            None => {
                let mut merged = HashMap::new();
                for (slot, val) in then_consts {
                    if else_consts.get(&slot) == Some(&val) {
                        merged.insert(slot, val);
                    }
                }
                merged
            }
        };
        let else_used = std::mem::replace(&mut self.current_used_globals, saved_used);

        match const_cond {
            Some(false) => {
                for name in then_used {
                    if self.stage.vars.get(&name).is_some_and(|v| v.storage == Storage::Varying) {
                        self.current_used_globals.insert(name);
                    }
                }
                self.current_used_globals.extend(else_used);
            }
            Some(true) => {
                self.current_used_globals.extend(then_used);
                for name in else_used {
                    if self.stage.vars.get(&name).is_some_and(|v| v.storage == Storage::Varying) {
                        self.current_used_globals.insert(name);
                    }
                }
            }
            None => {
                self.current_used_globals.extend(then_used);
                self.current_used_globals.extend(else_used);
            }
        }
        code.push(Op::Branch(cv.slot, then_code, else_code));
        self.stmt_reachable = incoming;
        Some(match const_cond {
            Some(true) => then_fall,
            Some(false) => else_fall,
            None => then_fall || else_fall,
        })
    }

    fn compile_for(
        &mut self,
        for_loc: Loc,
        init: Option<&'a ForInit>,
        cond: Option<&'a Expr>,
        step: Option<&'a Expr>,
        body: &'a Stmt,
        code: &mut Vec<Op>,
    ) -> Option<()> {
        self.local_consts.clear();
        let result = self.compile_for_inner(for_loc, init, cond, step, body, code);
        self.local_consts.clear();
        result
    }

    fn compile_for_inner(
        &mut self,
        for_loc: Loc,
        init: Option<&'a ForInit>,
        cond: Option<&'a Expr>,
        step: Option<&'a Expr>,
        body: &'a Stmt,
        code: &mut Vec<Op>,
    ) -> Option<()> {
        let Some(ForInit::Decl(decl)) = init else {
            self.diagnostics.error(for_loc, "Invalid init declaration", "for");
            if let Some(Expr { kind: ExprKind::Binary { lhs, .. }, .. }) = cond
                && let ExprKind::Ident(n) = &lhs.kind
            {
                self.diagnostics.error(lhs.loc, "Expected loop index", n);
                self.diagnostics.error(lhs.loc, "Expected loop index", n);
            }
            return None;
        };
        if decl.qualifier != Qualifier::None || decl.declarators.len() != 1 {
            self.diagnostics.error(for_loc, "Invalid init declaration", "for");
            return None;
        }
        let (idx_ty, idx_prec) = self.resolve_type_spec(&decl.ty)?;
        if !matches!(idx_ty, BaseType::Int | BaseType::Float) {
            let tok = match idx_ty.scalar_base() {
                Some(BaseType::Float) => "float".to_owned(),
                Some(BaseType::Int) => "int".to_owned(),
                Some(BaseType::Bool) => "bool".to_owned(),
                _ => idx_ty.angle_name(&self.stage.structs),
            };
            self.diagnostics.error(decl.ty.loc, "Invalid type for loop index", &tok);
            let d = &decl.declarators[0];
            let slot_count = checked_slot_count(idx_ty, None, &self.stage.structs).unwrap_or(1).max(1);
            let slot = self.alloc_slots(slot_count).unwrap_or(0);
            self.push_scope();
            self.scopes.last_mut().unwrap().vars.insert(
                d.name.clone(),
                VarSym {
                    ty: idx_ty,
                    array_len: None,
                    precision: idx_prec,
                    storage: Storage::Local,
                    slot: Some(slot),
                    slot_count,
                    const_val: None,
                    invariant: false,
                },
            );
            let mut dummy = Vec::new();
            if let Some(c) = cond {
                let _ = self.compile_expr(c, &mut dummy);
            }
            self.diagnostics.error(for_loc, "Invalid condition", "for");
            if let Some(s) = step {
                let _ = self.compile_expr(s, &mut dummy);
            }
            self.diagnostics.error(for_loc, "Invalid expression", "for");
            self.pop_scope();
            return None;
        }
        let d = &decl.declarators[0];
        self.check_identifier(&d.name, d.loc)?;
        if d.array_size.is_some() {
            self.diagnostics.error(for_loc, "Invalid init declaration", "for");
            return None;
        }
        let Some((ref init_expr, eq_loc)) = d.init else {
            self.diagnostics.error(for_loc, "Invalid init declaration", "for");
            return None;
        };

        let mut init_ops = Vec::new();
        let init_val = self.compile_expr(init_expr, &mut init_ops)?;
        if init_val.ty != idx_ty {
            let target_str = format_angle_type(idx_ty, idx_prec, false, None, &self.stage.structs);
            self.diagnostics.error(
                eq_loc,
                &format!("cannot convert from '{}' to '{target_str}'", init_val.angle_type(&self.stage.structs)),
                "=",
            );
            self.diagnostics.error(for_loc, "Invalid init declaration", "for");
            self.diagnostics.error(d.loc, "Expected loop index", &d.name);
            self.diagnostics.error(d.loc, "Expected loop index", &d.name);
            return None;
        }
        if init_val.const_val.is_none() {
            self.diagnostics.error(d.loc, "Loop index cannot be initialized with non-constant expression", &d.name);
            self.diagnostics.error(d.loc, "Expected loop index", &d.name);
            self.diagnostics.error(d.loc, "Expected loop index", &d.name);
            return None;
        }
        let init_const = init_val.const_val;

        let idx_slot = self.alloc()?;
        init_ops.push(Op::Copy { dst: idx_slot, src: init_val.slot, count: 1 });

        self.push_scope();
        self.scopes.last_mut().unwrap().vars.insert(
            d.name.clone(),
            VarSym {
                ty: idx_ty,
                array_len: None,
                precision: idx_prec,
                storage: Storage::Index,
                slot: Some(idx_slot),
                slot_count: 1,
                const_val: None,
                invariant: false,
            },
        );

        let Some(cond_expr) = cond else {
            self.diagnostics.error(for_loc, "Missing condition", "for");
            self.diagnostics.error(for_loc, "Infinite loop detected in the shader", "");
            self.pop_scope();
            return None;
        };
        let ExprKind::Binary { op: cmp_op, op_loc: cmp_loc, lhs: cmp_lhs, rhs: cmp_rhs } = &cond_expr.kind else {
            self.diagnostics.error(for_loc, "Invalid condition", "for");
            self.pop_scope();
            return None;
        };
        if !matches!(cmp_op, BinaryOp::Lt | BinaryOp::Le | BinaryOp::Gt | BinaryOp::Ge | BinaryOp::Eq | BinaryOp::Ne) {
            self.diagnostics.error(for_loc, "Invalid condition", "for");
            self.pop_scope();
            return None;
        }
        let lhs_is_index = matches!(&cmp_lhs.kind, ExprKind::Ident(n) if n == &d.name);
        if !lhs_is_index {
            if let ExprKind::Ident(n) = &cmp_lhs.kind {
                self.diagnostics.error(cmp_lhs.loc, "Expected loop index", n);
            } else {
                self.diagnostics.error(for_loc, "Invalid condition", "for");
            }
            self.pop_scope();
            return None;
        }
        let mut cond_ops = Vec::new();
        let rhs_val = self.compile_expr(cmp_rhs, &mut cond_ops)?;
        if rhs_val.ty != idx_ty {
            let lhs_str = format_angle_type(idx_ty, idx_prec, false, None, &self.stage.structs);
            self.diagnostics.error(
                *cmp_loc,
                &format!(
                    "wrong operand types - no operation '{}' exists that takes a left-hand operand of type '{lhs_str}' and a right operand of type '{}' (or there is no acceptable conversion)",
                    cmp_op.as_str(),
                    rhs_val.angle_type(&self.stage.structs),
                ),
                cmp_op.as_str(),
            );
            self.diagnostics.error(for_loc, "Invalid condition", "for");
            self.pop_scope();
            return None;
        }
        if rhs_val.const_val.is_none() {
            self.diagnostics.error(d.loc, "Loop index cannot be compared with non-constant expression", &d.name);
            self.pop_scope();
            return None;
        }
        let bound_const = rhs_val.const_val;
        let cond_slot = self.alloc()?;
        let rhs_slot = rhs_val.slot;
        let cmp_op_copy = *cmp_op;
        let is_int_loop = idx_ty == BaseType::Int;
        cond_ops.push(Op::Set(cond_slot, Box::new(move |v, _| {
            let ok = if is_int_loop {
                let a = lane_to_i32(v[idx_slot][0]);
                let b = lane_to_i32(v[rhs_slot][0]);
                match cmp_op_copy {
                    BinaryOp::Lt => a < b,
                    BinaryOp::Le => a <= b,
                    BinaryOp::Gt => a > b,
                    BinaryOp::Ge => a >= b,
                    BinaryOp::Eq => a == b,
                    BinaryOp::Ne => a != b,
                    _ => unreachable!(),
                }
            } else {
                let a = v[idx_slot][0];
                let b = v[rhs_slot][0];
                match cmp_op_copy {
                    BinaryOp::Lt => a < b,
                    BinaryOp::Le => a <= b,
                    BinaryOp::Gt => a > b,
                    BinaryOp::Ge => a >= b,
                    BinaryOp::Eq => a == b,
                    BinaryOp::Ne => a != b,
                    _ => unreachable!(),
                }
            };
            lanes(1, |_| if ok { 1. } else { 0. })
        }), SetCost::fixed(1)));

        let Some(step_expr) = step else {
            self.diagnostics.error(for_loc, "Missing expression", "for");
            self.pop_scope();
            return None;
        };
        let mut step_ops = Vec::new();
        let mut delta_int = 0i32;
        let mut delta_float = 0f32;
        match &step_expr.kind {
            ExprKind::PostIncDec { expr, .. } | ExprKind::Unary { op: UnaryOp::PreInc | UnaryOp::PreDec, expr, .. } => {
                let inc = match &step_expr.kind {
                    ExprKind::PostIncDec { inc, .. } => *inc,
                    ExprKind::Unary { op, .. } => *op == UnaryOp::PreInc,
                    _ => unreachable!(),
                };
                if let ExprKind::Ident(n) = &expr.kind && n == &d.name {
                    if is_int_loop {
                        let di: i32 = if inc { 1 } else { -1 };
                        delta_int = di;
                        step_ops.push(Op::Set(idx_slot, Box::new(move |v, _| {
                            lanes(1, |_| i32_to_lane(lane_to_i32(v[idx_slot][0]).wrapping_add(di)))
                        }), SetCost::fixed(1)));
                    } else {
                        let delta = if inc { 1. } else { -1. };
                        delta_float = delta;
                        step_ops.push(Op::SetFloat(idx_slot, Box::new(move |v, _| lanes(1, |_| v[idx_slot][0] + delta)), SetCost::fixed(1)));
                    }
                } else {
                    let bad_name = match &expr.kind { ExprKind::Ident(n) => n.as_str(), _ => "" };
                    if self.lookup_var(bad_name).is_some_and(|v| v.storage == Storage::Index) {
                        self.diagnostics.error(expr.loc, "Loop index cannot be statically assigned to within the body of the loop", bad_name);
                    }
                    self.diagnostics.error(expr.loc, "Expected loop index", bad_name);
                    self.pop_scope();
                    return None;
                }
            }
            ExprKind::Assign { op, op_loc, lhs, rhs } => {
                if !matches!(op, AssignOp::Add | AssignOp::Sub) {
                    self.diagnostics.error(*op_loc, "Invalid operator", op.as_str());
                    self.pop_scope();
                    return None;
                }
                if !matches!(&lhs.kind, ExprKind::Ident(n) if n == &d.name) {
                    self.diagnostics.error(lhs.loc, "Loop index cannot be statically assigned to within the body of the loop", match &lhs.kind { ExprKind::Ident(n) => n, _ => "" });
                    self.pop_scope();
                    return None;
                }
                let sv = self.compile_expr(rhs, &mut step_ops)?;
                if sv.ty != idx_ty {
                    let target_str = format_angle_type(idx_ty, idx_prec, false, None, &self.stage.structs);
                    self.diagnostics.error(
                        *op_loc,
                        &format!("cannot convert from '{}' to '{target_str}'", sv.angle_type(&self.stage.structs)),
                        "assign",
                    );
                    self.diagnostics.error(for_loc, "Invalid expression", "for");
                    self.pop_scope();
                    return None;
                }
                let Some(sc) = sv.const_val else {
                    self.diagnostics.error(d.loc, "Loop index cannot be modified by non-constant expression", &d.name);
                    self.pop_scope();
                    return None;
                };
                if is_int_loop {
                    let raw = sc.as_int().unwrap_or(0);
                    let di = if *op == AssignOp::Add { raw } else { raw.wrapping_neg() };
                    delta_int = di;
                    step_ops.push(Op::Set(idx_slot, Box::new(move |v, _| {
                        lanes(1, |_| i32_to_lane(lane_to_i32(v[idx_slot][0]).wrapping_add(di)))
                    }), SetCost::fixed(1)));
                } else {
                    let raw = match sc { ConstVal::Float(a, _) => a[0], _ => 0. };
                    let delta = if *op == AssignOp::Add { raw } else { -raw };
                    delta_float = delta;
                    step_ops.push(Op::SetFloat(idx_slot, Box::new(move |v, _| lanes(1, |_| v[idx_slot][0] + delta)), SetCost::fixed(1)));
                }
            }
            _ => {
                self.diagnostics.error(step_expr.loc, "Invalid expression", "for");
                self.pop_scope();
                return None;
            }
        }

        let mut body_ops = Vec::new();
        let incoming = self.stmt_reachable;
        self.loop_depth += 1;
        let res = match body {
            Stmt::Block(stmts) => {
                let mut ok = Some(());
                let mut can_fall = incoming;
                for s in stmts {
                    self.stmt_reachable = can_fall;
                    match self.compile_stmt(s, &mut body_ops) {
                        Some(falls) => can_fall = falls,
                        None => {
                            ok = None;
                            break;
                        }
                    }
                }
                ok
            }
            other => {
                self.stmt_reachable = incoming;
                self.compile_stmt(other, &mut body_ops).map(|_| ())
            }
        };
        self.stmt_reachable = incoming;
        self.loop_depth -= 1;
        self.pop_scope();
        res?;

        let iterations = match (init_const, bound_const) {
            (Some(init_const), Some(bound_const)) => {
                match loop_iterations(idx_ty, init_const, cmp_op_copy, bound_const, delta_int, delta_float, self.essl3) {
                    Ok(iterations) => iterations,
                    Err(()) => {
                        self.diagnostics.error(for_loc, "float operand outside the ESSL 3.00 seam", "for");
                        return None;
                    }
                }
            }
            _ => None,
        };
        code.push(Op::Loop {
            init: init_ops,
            cond_slot,
            cond_ops,
            step: step_ops,
            body: body_ops,
            iterations,
        });
        Some(())
    }

    fn emit(&mut self, code: &mut Vec<Op>, ty: BaseType, work: usize, eval: impl Fn(&[Value], &super::Units) -> Value
        + Send + Sync + std::panic::UnwindSafe + std::panic::RefUnwindSafe + 'static) -> Option<ValExpr<'a>>
    {
        let slot = self.alloc()?;
        let op = if is_float_type(ty) {
            Op::SetFloat(slot, Box::new(eval), SetCost::fixed(work))
        } else {
            Op::Set(slot, Box::new(eval), SetCost::fixed(work))
        };
        code.push(op);
        Some(ValExpr {
            ty,
            array_len: None,
            slot,
            slot_count: 1,
            precision: None,
            is_const: false,
            has_call: false,
            storage: None,
            const_val: None,
            var: None,
            non_const_var: None,
            cmp_lhs: None,
        })
    }

    fn emit_checked(&mut self, code: &mut Vec<Op>, ty: BaseType, work: usize, eval: impl Fn(&[Value], &super::Units) -> Option<Value>
        + Send + Sync + std::panic::UnwindSafe + std::panic::RefUnwindSafe + 'static) -> Option<ValExpr<'a>>
    {
        let slot = self.alloc()?;
        code.push(Op::CheckedSet(slot, Box::new(eval), SetCost::fixed(work)));
        Some(ValExpr {
            ty,
            array_len: None,
            slot,
            slot_count: 1,
            precision: None,
            is_const: false,
            has_call: false,
            storage: None,
            const_val: None,
            var: None,
            non_const_var: None,
            cmp_lhs: None,
        })
    }

    fn compile_expr(&mut self, expr: &'a Expr, code: &mut Vec<Op>) -> Option<ValExpr<'a>> {
        if self.expr_depth >= MAX_COMPILE_EXPR_DEPTH {
            self.diagnostics.global_error("Expression too complex.");
            return None;
        }
        self.expr_depth += 1;
        let res = self.compile_expr_inner(expr, code);
        self.expr_depth -= 1;
        if self.essl3
            && let Some(out) = &res
            && let Some(ConstVal::Float(a, n)) = out.const_val
            && a[..n.min(16)].iter().any(|v| v.is_subnormal())
        {
            self.diagnostics.error(expr.loc, "float operand outside the ESSL 3.00 seam", "float");
            return None;
        }
        res
    }

    fn compile_expr_inner(&mut self, expr: &'a Expr, code: &mut Vec<Op>) -> Option<ValExpr<'a>> {
        match &expr.kind {
            ExprKind::BoolLit(b) => {
                let slot = self.alloc()?;
                self.stage.values[slot][0] = if *b { 1. } else { 0. };
                Some(ValExpr {
                    ty: BaseType::Bool,
                    array_len: None,
                    slot,
                    slot_count: 1,
                    precision: None,
                    is_const: true,
                    has_call: false,
                    storage: None,
                    const_val: Some(ConstVal::scalar_bool(*b)),
                    var: None,
                    non_const_var: None,
                    cmp_lhs: None,
                })
            }
            ExprKind::IntLit(lit) => {
                if lit.ends_with(['u', 'U']) {
                    self.diagnostics.error(expr.loc, "syntax error", lit);
                    return None;
                }
                let signed = match integer_value(lit) {
                    Some(raw) => raw.cast_signed(),
                    None => {
                        self.diagnostics.warning(expr.loc, "Integer overflow", lit);
                        -1i32
                    }
                };
                let slot = self.alloc()?;
                self.stage.values[slot][0] = i32_to_lane(signed);
                Some(ValExpr {
                    ty: BaseType::Int,
                    array_len: None,
                    slot,
                    slot_count: 1,
                    precision: None,
                    is_const: true,
                    has_call: false,
                    storage: None,
                    const_val: Some(ConstVal::scalar_int(signed)),
                    var: None,
                    non_const_var: None,
                    cmp_lhs: None,
                })
            }
            ExprKind::FloatLit(lit) => {
                let f = lit.parse::<f32>().ok()?;
                if !f.is_finite() {
                    self.diagnostics.warning(expr.loc, "Float overflow", lit);
                }
                let slot = self.alloc()?;
                self.stage.values[slot][0] = f;
                Some(ValExpr {
                    ty: BaseType::Float,
                    array_len: None,
                    slot,
                    slot_count: 1,
                    precision: None,
                    is_const: true,
                    has_call: false,
                    storage: None,
                    const_val: Some(ConstVal::scalar_float(f)),
                    var: None,
                    non_const_var: None,
                    cmp_lhs: None,
                })
            }
            ExprKind::Ident(name) => {
                let Some(var) = self.lookup_var(name).cloned() else {
                    if self.lookup_struct(name).is_some() {
                        self.diagnostics.error(expr.loc, "syntax error", ")");
                        return None;
                    }
                    if self.fn_by_name.contains_key(name) {
                        self.diagnostics.error(expr.loc, "variable expected", name);
                        return None;
                    }
                    self.diagnostics.error(expr.loc, "undeclared identifier", name);
                    return Some(ValExpr {
                        ty: BaseType::Float,
                        array_len: None,
                        slot: 0,
                        slot_count: 1,
                        precision: Some(Precision::High),
                        is_const: true,
                        has_call: false,
                        storage: None,
                        const_val: None,
                        var: None,
                        non_const_var: None,
                        cmp_lhs: None,
                    });
                };
                self.mark_used(name);
                let is_const = var.storage == Storage::Const;
                let non_const_var = if is_const || var.storage == Storage::Index {
                    None
                } else {
                    Some((name.as_str(), expr.loc))
                };
                let slot = var.slot.unwrap_or(0);
                let const_val = var.const_val.or_else(|| {
                    if self.fold_local_consts && var.storage == Storage::Local {
                        self.local_consts.get(&slot).copied()
                    } else {
                        None
                    }
                });
                Some(ValExpr {
                    ty: var.ty,
                    array_len: var.array_len,
                    slot,
                    slot_count: var.slot_count,
                    precision: var.precision,
                    is_const,
                    has_call: false,
                    storage: Some(var.storage),
                    const_val,
                    var: Some((name.as_str(), expr.loc)),
                    non_const_var,
                    cmp_lhs: None,
                })
            }
            ExprKind::Unary { op, op_loc, expr: inner } => self.compile_unary(*op, *op_loc, inner, code),
            ExprKind::PostIncDec { inc, op_loc, expr: inner } => self.compile_post_incdec(*inc, *op_loc, inner, code),
            ExprKind::Assign { op, op_loc, lhs, rhs } => self.compile_assign(*op, *op_loc, lhs, rhs, code),
            ExprKind::Binary { op, op_loc, lhs, rhs } => {
                let l = self.compile_expr(lhs, code)?;
                if matches!(op, BinaryOp::And | BinaryOp::Or) {
                    let base_consts = self.local_consts.clone();
                    let start = code.len();
                    let r = self.compile_expr(rhs, code)?;
                    let rhs_consts = std::mem::replace(&mut self.local_consts, base_consts.clone());
                    let mut merged = HashMap::new();
                    for (slot, val) in base_consts {
                        if rhs_consts.get(&slot) == Some(&val) {
                            merged.insert(slot, val);
                        }
                    }
                    self.local_consts = merged;
                    let rhs_code = code.split_off(start);
                    let (yes, no) = if *op == BinaryOp::And { (rhs_code, Vec::new()) } else { (Vec::new(), rhs_code) };
                    code.push(Op::Branch(l.slot, yes, no));
                    return self.compile_binary(*op, *op_loc, l, r, code);
                }
                let r = self.compile_expr(rhs, code)?;
                self.compile_binary(*op, *op_loc, l, r, code)
            }
            ExprKind::Ternary { cond, q_loc, yes, no } => self.compile_ternary(cond, *q_loc, yes, no, code),
            ExprKind::Comma(lhs, rhs) => {
                let l = self.compile_expr(lhs, code)?;
                let mut r = self.compile_expr(rhs, code)?;
                r.is_const = false;
                r.const_val = None;
                r.has_call = l.has_call || r.has_call;
                r.storage = None;
                r.var = None;
                Some(r)
            }
            ExprKind::Index { base, bracket_loc, index } => self.compile_index(base, *bracket_loc, index, code),
            ExprKind::Field { base, field, field_loc } => self.compile_field(base, field, *field_loc, code),
            ExprKind::Call { name, name_loc, args } => self.compile_call(name, *name_loc, args, code),
            ExprKind::ArrayCtor { ty_name, size, size_loc, args, .. } => {
                self.diagnostics.error(*size_loc, "array constructor supported in GLSL ES 3.00 and above only", "[]");
                let ty = BaseType::parse_builtin(ty_name)
                    .or_else(|| self.lookup_struct(ty_name).map(BaseType::Struct))
                    .unwrap_or(BaseType::Float);
                let n = self.eval_array_size(size, *size_loc).unwrap_or_else(|| args.len().max(1));
                self.check_variable_size("", *size_loc, Storage::Local, ty, Some(n));
                if n != args.len() {
                    self.diagnostics.error(expr.loc, "array constructor needs one argument per array element", "constructor");
                }
                Some(ValExpr {
                    ty,
                    array_len: Some(n),
                    slot: 0,
                    slot_count: 1,
                    precision: None,
                    is_const: true,
                    has_call: false,
                    storage: None,
                    const_val: None,
                    var: None,
                    non_const_var: None,
                    cmp_lhs: None,
                })
            }
        }
    }

    #[inline(never)]
    fn compile_unary(&mut self, op: UnaryOp, op_loc: Loc, inner: &'a Expr, code: &mut Vec<Op>) -> Option<ValExpr<'a>> {
                match op {
                    UnaryOp::PreInc | UnaryOp::PreDec => {
                        let mut chain = vec![(op, op_loc)];
                        let mut cur = inner;
                        while let ExprKind::Unary { op: u @ (UnaryOp::PreInc | UnaryOp::PreDec), op_loc: uloc, expr: next } = &cur.kind {
                            chain.push((*u, *uloc));
                            cur = next;
                        }
                        if chain.len() > 1 {
                            let (inner_op, inner_loc) = chain.pop().unwrap();
                            let _ = self.compile_unary(inner_op, inner_loc, cur, code);
                            for (u, uloc) in chain.into_iter().rev() {
                                let tok = if u == UnaryOp::PreInc { "++" } else { "--" };
                                self.diagnostics.error(uloc, "l-value required", tok);
                            }
                            return None;
                        }
                        let inc = op == UnaryOp::PreInc;
                        let op_tok = if inc { "++" } else { "--" };
                        let (target, info) = self.resolve_lvalue(inner, op_loc, op_tok, None, code)?;
                        if !matches!(info.ty, BaseType::Int | BaseType::Float | BaseType::Vec(_) | BaseType::IVec(_) | BaseType::Mat(_)) {
                            self.diagnostics.error(
                                op_loc,
                                &format!(
                                    "wrong operand type - no operation '{op_tok}' exists that takes an operand of type {} (or there is no acceptable conversion)",
                                    info.angle_type(&self.stage.structs),
                                ),
                                op_tok,
                            );
                            return None;
                        }
                        let old_slot = self.read_lvalue(&target, info.ty, code)?;
                        let n = info.ty.components();
                        let is_int = matches!(info.ty, BaseType::Int | BaseType::IVec(_));
                        let new_expr = if is_int {
                            let di: i32 = if inc { 1 } else { -1 };
                            self.emit(code, info.ty, n, move |v, _| {
                                lanes(n, |i| i32_to_lane(lane_to_i32(v[old_slot][i]).wrapping_add(di)))
                            })?
                        } else {
                            let delta = if inc { 1. } else { -1. };
                            self.emit(code, info.ty, n, move |v, _| lanes(n, |i| v[old_slot][i] + delta))?
                        };
                        self.write_lvalue(&target, info.ty, new_expr.slot, code)?;
                        let mut out = new_expr;
                        out.precision = info.precision;
                        out.non_const_var = info.non_const_var;
                        Some(out)
                    }
                    UnaryOp::BitNot => {
                        let arg = self.compile_expr(inner, code)?;
                        if !matches!(arg.ty, BaseType::Int | BaseType::IVec(_)) || arg.array_len.is_some() {
                            self.diagnostics.error(
                                op_loc,
                                &format!(
                                    "wrong operand type - no operation '~' exists that takes an operand of type {} (or there is no acceptable conversion)",
                                    arg.angle_type(&self.stage.structs),
                                ),
                                "~",
                            );
                            return None;
                        }
                        let n = arg.ty.components();
                        let mut out = self.emit(code, arg.ty, n, move |v, _| {
                            lanes(n, |i| i32_to_lane(!lane_to_i32(v[arg.slot][i])))
                        })?;
                        out.precision = arg.precision;
                        out.is_const = arg.is_const;
                        out.has_call = arg.has_call;
                        out.non_const_var = arg.non_const_var;
                        out.const_val = match arg.const_val {
                            Some(ConstVal::Int(mut a, len)) => {
                                for x in &mut a[..len] { *x = !*x; }
                                Some(ConstVal::Int(a, len))
                            }
                            _ => None,
                        };
                        Some(out)
                    }
                    UnaryOp::Not => {
                        let arg = self.compile_expr(inner, code)?;
                        if arg.ty != BaseType::Bool || arg.array_len.is_some() {
                            self.diagnostics.error(
                                op_loc,
                                &format!(
                                    "wrong operand type - no operation '!' exists that takes an operand of type {} (or there is no acceptable conversion)",
                                    arg.angle_type(&self.stage.structs),
                                ),
                                "!",
                            );
                            return None;
                        }
                        let mut out = self.emit(code, BaseType::Bool, 1, move |v, _| {
                            lanes(1, |_| if v[arg.slot][0] == 0. { 1. } else { 0. })
                        })?;
                        out.is_const = arg.is_const;
                        out.has_call = arg.has_call;
                        out.non_const_var = arg.non_const_var;
                        if let Some(b) = arg.const_val.and_then(ConstVal::as_bool) {
                            out.const_val = Some(ConstVal::scalar_bool(!b));
                        }
                        Some(out)
                    }
                    UnaryOp::Neg | UnaryOp::Pos => {
                        let mut chain = vec![(op, op_loc)];
                        let mut cur = inner;
                        while let ExprKind::Unary { op: u @ (UnaryOp::Neg | UnaryOp::Pos), op_loc: uloc, expr: next } = &cur.kind {
                            chain.push((*u, *uloc));
                            cur = next;
                        }
                        let mut arg = self.compile_expr(cur, code)?;
                        for (u, uloc) in chain.into_iter().rev() {
                            let tok = if u == UnaryOp::Neg { "-" } else { "+" };
                            if !matches!(arg.ty, BaseType::Int | BaseType::Float | BaseType::Vec(_) | BaseType::IVec(_) | BaseType::Mat(_))
                                || arg.array_len.is_some()
                            {
                                self.diagnostics.error(
                                    uloc,
                                    &format!(
                                        "wrong operand type - no operation '{tok}' exists that takes an operand of type {} (or there is no acceptable conversion)",
                                        arg.angle_type(&self.stage.structs),
                                    ),
                                    tok,
                                );
                                return None;
                            }
                            if u == UnaryOp::Pos {
                                arg.var = None;
                                arg.storage = None;
                                arg.cmp_lhs = None;
                            } else {
                                let n = arg.ty.components();
                                let prev = arg;
                                let is_int = matches!(prev.ty, BaseType::Int | BaseType::IVec(_));
                                let mut out = if is_int {
                                    self.emit(code, prev.ty, n, move |v, _| {
                                        lanes(n, |i| i32_to_lane(lane_to_i32(v[prev.slot][i]).wrapping_neg()))
                                    })?
                                } else {
                                    self.emit(code, prev.ty, n, move |v, _| lanes(n, |i| -v[prev.slot][i]))?
                                };
                                out.precision = prev.precision;
                                out.is_const = prev.is_const;
                                out.has_call = prev.has_call;
                                out.non_const_var = prev.non_const_var;
                                out.const_val = match prev.const_val {
                                    Some(ConstVal::Int(mut a, len)) => {
                                        for x in &mut a[..len] { *x = x.wrapping_neg(); }
                                        Some(ConstVal::Int(a, len))
                                    }
                                    Some(ConstVal::Float(mut a, len)) => {
                                        for x in &mut a[..len] { *x = -*x; }
                                        Some(ConstVal::Float(a, len))
                                    }
                                    _ => None,
                                };
                                arg = out;
                            }
                        }
                        Some(arg)
                    }
                }
    }

    #[inline(never)]
    fn compile_post_incdec(&mut self, inc: bool, op_loc: Loc, inner: &'a Expr, code: &mut Vec<Op>) -> Option<ValExpr<'a>> {
                let op_tok = if inc { "++" } else { "--" };
                let (target, info) = self.resolve_lvalue(inner, op_loc, op_tok, None, code)?;
                if !matches!(info.ty, BaseType::Int | BaseType::Float | BaseType::Vec(_) | BaseType::IVec(_) | BaseType::Mat(_)) {
                    self.diagnostics.error(
                        op_loc,
                        &format!(
                            "wrong operand type - no operation '{op_tok}' exists that takes an operand of type {} (or there is no acceptable conversion)",
                            info.angle_type(&self.stage.structs),
                        ),
                        op_tok,
                    );
                    return None;
                }
                let old_slot = self.read_lvalue(&target, info.ty, code)?;
                let saved = self.alloc()?;
                code.push(Op::Copy { dst: saved, src: old_slot, count: 1 });
                let n = info.ty.components();
                let is_int = matches!(info.ty, BaseType::Int | BaseType::IVec(_));
                let new_expr = if is_int {
                    let di: i32 = if inc { 1 } else { -1 };
                    self.emit(code, info.ty, n, move |v, _| {
                        lanes(n, |i| i32_to_lane(lane_to_i32(v[saved][i]).wrapping_add(di)))
                    })?
                } else {
                    let delta = if inc { 1. } else { -1. };
                    self.emit(code, info.ty, n, move |v, _| lanes(n, |i| v[saved][i] + delta))?
                };
                self.write_lvalue(&target, info.ty, new_expr.slot, code)?;
                Some(ValExpr {
                    ty: info.ty,
                    array_len: None,
                    slot: saved,
                    slot_count: 1,
                    precision: info.precision,
                    is_const: false,
                    has_call: false,
                    storage: None,
                    const_val: None,
                    var: None,
                    non_const_var: info.non_const_var,
                    cmp_lhs: None,
                })
    }

    #[inline(never)]
    fn compile_assign(&mut self, op: AssignOp, op_loc: Loc, lhs: &'a Expr, rhs: &'a Expr, code: &mut Vec<Op>) -> Option<ValExpr<'a>> {
                if op == AssignOp::Mod && !self.essl3 {
                    self.diagnostics.error(op_loc, "integer modulus operator supported in GLSL ES 3.00 and above only", "%=");
                    return None;
                }
                let Some((target, linfo)) = self.resolve_lvalue(lhs, op_loc, "assign", None, code) else {
                    if let ExprKind::Ident(name) = &lhs.kind
                        && let Some(var) = self.lookup_var(name).cloned()
                        && var.ty.is_sampler()
                    {
                        let rval = self.compile_expr(rhs, code)?;
                        let lstr = format_angle_type(var.ty, var.precision, false, Some(var.storage), &self.stage.structs);
                        self.diagnostics.error(op_loc, "Invalid operation for variables with an opaque type", op.as_str());
                        self.diagnostics.error(
                            op_loc,
                            &format!("cannot convert from '{}' to '{lstr}'", rval.angle_type(&self.stage.structs)),
                            "assign",
                        );
                    }
                    return None;
                };
                let rval = self.compile_expr(rhs, code)?;
                if linfo.ty.is_sampler() || rval.ty.is_sampler() {
                    let lstr = linfo.angle_type(&self.stage.structs);
                    self.diagnostics.error(op_loc, "Invalid operation for variables with an opaque type", op.as_str());
                    self.diagnostics.error(
                        op_loc,
                        &format!("cannot convert from '{}' to '{lstr}'", rval.angle_type(&self.stage.structs)),
                        "assign",
                    );
                    return None;
                }
                if let BaseType::Struct(id) = linfo.ty && self.stage.structs[id].contains_array {
                    let lstr = linfo.angle_type(&self.stage.structs);
                    self.diagnostics.error(op_loc, "undefined operation for structs containing arrays", "=");
                    self.diagnostics.error(
                        op_loc,
                        &format!("cannot convert from '{}' to '{lstr}'", rval.angle_type(&self.stage.structs)),
                        "assign",
                    );
                    return None;
                }
                if linfo.array_len.is_some() || rval.array_len.is_some() {
                    let lstr = linfo.angle_type(&self.stage.structs);
                    self.diagnostics.error(op_loc, "Invalid operation for arrays", op.as_str());
                    self.diagnostics.error(
                        op_loc,
                        &format!("cannot convert from '{}' to '{lstr}'", rval.angle_type(&self.stage.structs)),
                        "assign",
                    );
                    return None;
                }
                if op == AssignOp::Assign {
                    if rval.ty != linfo.ty || rval.array_len != linfo.array_len {
                        let lstr = linfo.angle_type(&self.stage.structs);
                        if rval.ty.components() != linfo.ty.components() && !matches!(linfo.ty, BaseType::Struct(_)) {
                            self.diagnostics.error(op_loc, "dimension mismatch", "=");
                        }
                        self.diagnostics.error(
                            op_loc,
                            &format!("cannot convert from '{}' to '{lstr}'", rval.angle_type(&self.stage.structs)),
                            "assign",
                        );
                        return None;
                    }
                    let local_const = if linfo.storage == Some(Storage::Local) {
                        rval.const_val
                    } else {
                        None
                    };
                    self.write_lvalue(&target, linfo.ty, rval.slot, code)?;
                    if let Some(cv) = local_const {
                        if matches!(target, LValueTarget::Slots(ref addr) if addr.terms.is_empty()) {
                            self.local_consts.insert(linfo.slot, cv);
                        }
                    }
                    let mut out = rval;
                    out.is_const = false;
                    out.storage = None;
                    out.var = None;
                    return Some(out);
                }
                let bin_op = match op {
                    AssignOp::Add => BinaryOp::Add,
                    AssignOp::Sub => BinaryOp::Sub,
                    AssignOp::Mul => BinaryOp::Mul,
                    AssignOp::Div => BinaryOp::Div,
                    AssignOp::Mod => BinaryOp::Mod,
                    AssignOp::Shl => BinaryOp::Shl,
                    AssignOp::Shr => BinaryOp::Shr,
                    AssignOp::BitAnd => BinaryOp::BitAnd,
                    AssignOp::BitOr => BinaryOp::BitOr,
                    AssignOp::BitXor => BinaryOp::BitXor,
                    _ => unreachable!(),
                };
                let old_slot = self.read_lvalue(&target, linfo.ty, code)?;
                let old_const = if linfo.storage == Some(Storage::Local) {
                    self.local_consts.get(&linfo.slot).copied()
                } else {
                    None
                };
                let old_expr = ValExpr {
                    ty: linfo.ty,
                    array_len: None,
                    slot: old_slot,
                    slot_count: 1,
                    precision: linfo.precision,
                    is_const: false,
                    has_call: false,
                    storage: None,
                    const_val: old_const,
                    var: linfo.var,
                    non_const_var: linfo.non_const_var,
                    cmp_lhs: None,
                };
                let compatible = linfo.ty == rval.ty
                    || (matches!(linfo.ty, BaseType::Vec(_) | BaseType::Mat(_)) && rval.ty == BaseType::Float)
                    || (matches!(linfo.ty, BaseType::IVec(_)) && rval.ty == BaseType::Int)
                    || (bin_op == BinaryOp::Mul && matches!((linfo.ty, rval.ty), (BaseType::Vec(n), BaseType::Mat(m)) if n == m));
                if !compatible {
                    let lstr = linfo.angle_type(&self.stage.structs);
                    if rval.ty.components() != linfo.ty.components() && rval.ty.components() != 1 {
                        self.diagnostics.error(op_loc, "dimension mismatch", "=");
                    }
                    self.diagnostics.error(
                        op_loc,
                        &format!("cannot convert from '{}' to '{lstr}'", rval.angle_type(&self.stage.structs)),
                        "assign",
                    );
                    return None;
                }
                let computed = self.compile_binary(bin_op, op_loc, old_expr, rval, code)?;
                let new_const = if linfo.storage == Some(Storage::Local) {
                    computed.const_val
                } else {
                    None
                };
                self.write_lvalue(&target, linfo.ty, computed.slot, code)?;
                if let Some(cv) = new_const {
                    if matches!(target, LValueTarget::Slots(ref addr) if addr.terms.is_empty()) {
                        self.local_consts.insert(linfo.slot, cv);
                    }
                }
                Some(computed)
    }

    #[inline(never)]
    fn compile_ternary(&mut self, cond: &'a Expr, q_loc: Loc, yes: &'a Expr, no: &'a Expr, code: &mut Vec<Op>) -> Option<ValExpr<'a>> {
                let c = self.compile_expr(cond, code)?;
                if c.ty != BaseType::Bool || c.array_len.is_some() {
                    self.diagnostics.error(q_loc, "boolean expression expected", "");
                    self.diagnostics.error(q_loc, "boolean expression expected", "");
                    return None;
                }
                let saved_used = self.current_used_globals.clone();
                let base_consts = self.local_consts.clone();
                self.local_consts = base_consts.clone();
                let mut yes_code = Vec::new();
                let y = self.compile_expr(yes, &mut yes_code)?;
                let yes_consts = std::mem::replace(&mut self.local_consts, base_consts.clone());
                let yes_used = std::mem::replace(&mut self.current_used_globals, saved_used.clone());

                let mut no_code = Vec::new();
                let n = self.compile_expr(no, &mut no_code)?;
                let no_consts = std::mem::replace(&mut self.local_consts, HashMap::new());
                self.local_consts = match c.const_val.and_then(ConstVal::as_bool) {
                    Some(true) => yes_consts,
                    Some(false) => no_consts,
                    None => {
                        let mut merged = HashMap::new();
                        for (slot, val) in yes_consts {
                            if no_consts.get(&slot) == Some(&val) {
                                merged.insert(slot, val);
                            }
                        }
                        merged
                    }
                };
                let no_used = std::mem::replace(&mut self.current_used_globals, saved_used);

                match c.const_val.and_then(ConstVal::as_bool) {
                    Some(true) => {
                        self.current_used_globals.extend(yes_used);
                        for name in no_used {
                            if self.stage.vars.get(&name).is_some_and(|v| v.storage == Storage::Varying) {
                                self.current_used_globals.insert(name);
                            }
                        }
                    }
                    Some(false) => {
                        for name in yes_used {
                            if self.stage.vars.get(&name).is_some_and(|v| v.storage == Storage::Varying) {
                                self.current_used_globals.insert(name);
                            }
                        }
                        self.current_used_globals.extend(no_used);
                    }
                    None => {
                        self.current_used_globals.extend(yes_used);
                        self.current_used_globals.extend(no_used);
                    }
                }

                if matches!(y.ty, BaseType::Struct(_)) || matches!(n.ty, BaseType::Struct(_)) {
                    self.diagnostics.error(q_loc, "ternary operator is not allowed for structures in ESSL 1.0 and webgl", "?:");
                    return None;
                }
                if y.ty.is_sampler() || n.ty.is_sampler() {
                    self.diagnostics.error(q_loc, "ternary operator is not allowed for opaque types", "?:");
                    return None;
                }
                if y.ty != n.ty || y.array_len != n.array_len {
                    self.diagnostics.error(
                        q_loc,
                        &format!(
                            "mismatching ternary operator operand types '{} and '{}'",
                            y.angle_type(&self.stage.structs),
                            n.angle_type(&self.stage.structs),
                        ),
                        "?:",
                    );
                    return Some(n);
                }
                let out_slot = self.alloc_slots(y.slot_count.max(1))?;
                yes_code.push(Op::Copy { dst: out_slot, src: y.slot, count: y.slot_count.max(1) });
                no_code.push(Op::Copy { dst: out_slot, src: n.slot, count: n.slot_count.max(1) });
                code.push(Op::Branch(c.slot, yes_code, no_code));
                let mut out = ValExpr {
                    ty: y.ty,
                    array_len: y.array_len,
                    slot: out_slot,
                    slot_count: y.slot_count,
                    precision: Precision::max(y.precision, n.precision),
                    is_const: c.is_const && y.is_const && n.is_const,
                    has_call: c.has_call || y.has_call || n.has_call,
                    storage: None,
                    const_val: None,
                    var: None,
                    non_const_var: c.non_const_var.or(y.non_const_var).or(n.non_const_var),
                    cmp_lhs: None,
                };
                if let Some(b) = c.const_val.and_then(ConstVal::as_bool) {
                    let chosen = if b { y } else { n };
                    out.const_val = chosen.const_val;
                    if out.is_const && matches!(y.ty, BaseType::Struct(_)) {
                        for i in 0..y.slot_count {
                            if out_slot + i < self.stage.values.len() && chosen.slot + i < self.stage.values.len() {
                                self.stage.values[out_slot + i] = self.stage.values[chosen.slot + i];
                            }
                            if let Some(&cv) = self.const_slots.get(&(chosen.slot + i)) {
                                self.const_slots.insert(out_slot + i, cv);
                            }
                        }
                    }
                }
                Some(out)
    }

    #[inline(never)]
    fn compile_index(&mut self, base: &'a Expr, bracket_loc: Loc, index: &'a Expr, code: &mut Vec<Op>) -> Option<ValExpr<'a>> {
                let b = self.compile_expr(base, code)?;
                let idx = self.compile_expr(index, code)?;
                if idx.ty != BaseType::Int || idx.array_len.is_some() {
                    self.diagnostics.error(bracket_loc, "integer expression required", "[]");
                    return None;
                }
                if let Some(len) = b.array_len {
                    let elem_slots = checked_slot_count(b.ty, None, &self.stage.structs).unwrap_or(1).max(1);
                    let dynamic_vs_uniform = self.vertex && b.storage == Some(Storage::Uniform);
                    if let Some(val) = idx.const_val.and_then(ConstVal::as_int) {
                        if val < 0 {
                            self.diagnostics.error(bracket_loc, "index expression is negative", "[]");
                            return None;
                        }
                        let i = val as usize;
                        if i >= len {
                            if b.storage == Some(Storage::FragData) {
                                self.diagnostics.error(bracket_loc, "array index for gl_FragData must be zero when GL_EXT_draw_buffers is disabled", "[]");
                            } else {
                                self.diagnostics.error(bracket_loc, "array index out of range", "[]");
                            }
                            return None;
                        }
                        let slot = i
                            .checked_mul(elem_slots)
                            .and_then(|off| b.slot.checked_add(off))
                            .filter(|&s| s.checked_add(elem_slots).is_some_and(|e| e <= self.stage.values.len()))
                            .unwrap_or(b.slot);
                        return Some(ValExpr {
                            ty: b.ty,
                            array_len: None,
                            slot,
                            slot_count: elem_slots,
                            precision: b.precision,
                            is_const: false,
                            has_call: b.has_call || idx.has_call,
                            storage: None,
                            const_val: None,
                            var: None,
                            non_const_var: b.non_const_var.or(idx.non_const_var),
                            cmp_lhs: None,
                        });
                    }
                    if !dynamic_vs_uniform
                        && let Some((vname, vloc)) = idx.non_const_var
                    {
                        self.diagnostics.error(vloc, "Index expression can only contain const or loop symbols", vname);
                        return None;
                    }
                    let dst = self.alloc_slots(elem_slots)?;
                    code.push(Op::LoadIndexed {
                        dst,
                        base: b.slot,
                        elem_slots,
                        len,
                        idx_slot: idx.slot,
                    });
                    return Some(ValExpr {
                        ty: b.ty,
                        array_len: None,
                        slot: dst,
                        slot_count: elem_slots,
                        precision: b.precision,
                        is_const: false,
                        has_call: b.has_call || idx.has_call,
                        storage: None,
                        const_val: None,
                        var: None,
                        non_const_var: b.non_const_var.or(idx.non_const_var),
                        cmp_lhs: None,
                    });
                }
                if let BaseType::Mat(n) = b.ty {
                    if let Some(val) = idx.const_val.and_then(ConstVal::as_int) {
                        if val < 0 {
                            self.diagnostics.error(bracket_loc, "index expression is negative", "[]");
                            return None;
                        }
                        let col = val as usize;
                        if col >= n {
                            self.diagnostics.error(bracket_loc, "matrix field selection out of range", "[]");
                            return None;
                        }
                        let mut out = self.emit(code, BaseType::Vec(n), n, move |v, _| lanes(n, |i| v[b.slot][col * n + i]))?;
                        out.precision = b.precision;
                        out.is_const = b.is_const;
                        out.has_call = b.has_call || idx.has_call;
                        out.non_const_var = b.non_const_var;
                        if let Some(ConstVal::Float(a, _)) = b.const_val {
                            let mut cv = [0.; 16];
                            for i in 0..n { cv[i] = a[col * n + i]; }
                            out.const_val = Some(ConstVal::Float(cv, n));
                        }
                        return Some(out);
                    }
                    if let Some((vname, vloc)) = idx.non_const_var {
                        self.diagnostics.error(vloc, "Index expression can only contain const or loop symbols", vname);
                        return None;
                    }
                    let mut out = self.emit(code, BaseType::Vec(n), n, move |v, _| {
                        let col = lane_to_i32(v[idx.slot][0]).clamp(0, (n - 1) as i32) as usize;
                        lanes(n, |i| v[b.slot][col * n + i])
                    })?;
                    out.precision = b.precision;
                    out.has_call = b.has_call || idx.has_call;
                    out.non_const_var = b.non_const_var;
                    return Some(out);
                }
                if let Some(n) = b.ty.vector_len() {
                    let elem_ty = b.ty.scalar_base().unwrap();
                    if let Some(val) = idx.const_val.and_then(ConstVal::as_int) {
                        if val < 0 {
                            self.diagnostics.error(bracket_loc, "index expression is negative", "[]");
                            return None;
                        }
                        let i = val as usize;
                        if i >= n {
                            self.diagnostics.error(bracket_loc, "vector field selection out of range", "[]");
                            return None;
                        }
                        let mut out = self.emit(code, elem_ty, 1, move |v, _| lanes(1, |_| v[b.slot][i]))?;
                        out.precision = b.precision;
                        out.is_const = b.is_const;
                        out.has_call = b.has_call || idx.has_call;
                        out.non_const_var = b.non_const_var;
                        out.const_val = match b.const_val {
                            Some(ConstVal::Float(a, _)) => Some(ConstVal::scalar_float(a[i])),
                            Some(ConstVal::Int(a, _)) => Some(ConstVal::scalar_int(a[i])),
                            Some(ConstVal::Bool(a, _)) => Some(ConstVal::scalar_bool(a[i])),
                            None => None,
                        };
                        return Some(out);
                    }
                    if let Some((vname, vloc)) = idx.non_const_var {
                        self.diagnostics.error(vloc, "Index expression can only contain const or loop symbols", vname);
                        return None;
                    }
                    let mut out = self.emit(code, elem_ty, 1, move |v, _| {
                        let i = lane_to_i32(v[idx.slot][0]).clamp(0, (n - 1) as i32) as usize;
                        lanes(1, |_| v[b.slot][i])
                    })?;
                    out.precision = b.precision;
                    out.has_call = b.has_call || idx.has_call;
                    out.non_const_var = b.non_const_var;
                    return Some(out);
                }
                let tok = b.var.map_or("[]", |(n, _)| n);
                self.diagnostics.error(bracket_loc, " left of '[' is not of type array, matrix, or vector ", tok);
                None
    }

    #[inline(never)]
    fn compile_field(&mut self, base: &'a Expr, field: &str, field_loc: Loc, code: &mut Vec<Op>) -> Option<ValExpr<'a>> {
                let b = self.compile_expr(base, code)?;
                if b.array_len.is_some() {
                    self.diagnostics.error(field_loc, " field selection requires structure or vector on left hand side", field);
                    return Some(b);
                }
                if let BaseType::Struct(id) = b.ty {
                    let Some((offset, f)) = self.find_struct_field(id, field, field_loc) else {
                        return Some(b);
                    };
                    let sc = checked_slot_count(f.ty, f.array_len, &self.stage.structs).unwrap_or(1).max(1);
                    let slot = b
                        .slot
                        .checked_add(offset)
                        .filter(|&s| s.checked_add(sc).is_some_and(|e| e <= self.stage.values.len()))
                        .unwrap_or(b.slot);
                    return Some(ValExpr {
                        ty: f.ty,
                        array_len: f.array_len,
                        slot,
                        slot_count: sc,
                        precision: f.precision,
                        is_const: b.is_const,
                        has_call: b.has_call,
                        storage: None,
                        const_val: if b.is_const { self.const_slots.get(&slot).copied() } else { None },
                        var: None,
                        non_const_var: b.non_const_var,
                        cmp_lhs: None,
                    });
                }
                let Some(n) = b.ty.vector_len() else {
                    self.diagnostics.error(field_loc, " field selection requires structure or vector on left hand side", field);
                    return Some(b);
                };
                let Some(indices) = self.parse_swizzle(field, n, field_loc) else {
                    let scalar = b.ty.scalar_base().unwrap();
                    return Some(ValExpr {
                        ty: scalar,
                        array_len: None,
                        slot: b.slot,
                        slot_count: 1,
                        precision: b.precision,
                        is_const: false,
                        has_call: b.has_call,
                        storage: None,
                        const_val: None,
                        var: None,
                        non_const_var: b.non_const_var,
                        cmp_lhs: None,
                    });
                };
                let scalar = b.ty.scalar_base().unwrap();
                let res_ty = BaseType::make_vec(scalar, indices.len());
                let idx_clone = indices.clone();
                let mut out = self.emit(code, res_ty, idx_clone.len(), move |v, _| {
                    lanes(idx_clone.len(), |i| v[b.slot][idx_clone[i]])
                })?;
                out.precision = b.precision;
                out.is_const = b.is_const;
                out.has_call = b.has_call;
                out.non_const_var = b.non_const_var;
                out.const_val = match b.const_val {
                    Some(ConstVal::Float(a, _)) => {
                        let mut cv = [0.; 16];
                        for (i, &k) in indices.iter().enumerate() { cv[i] = a[k]; }
                        Some(ConstVal::Float(cv, indices.len()))
                    }
                    Some(ConstVal::Int(a, _)) => {
                        let mut cv = [0; 4];
                        for (i, &k) in indices.iter().enumerate() { cv[i] = a[k]; }
                        Some(ConstVal::Int(cv, indices.len()))
                    }
                    Some(ConstVal::Bool(a, _)) => {
                        let mut cv = [false; 4];
                        for (i, &k) in indices.iter().enumerate() { cv[i] = a[k]; }
                        Some(ConstVal::Bool(cv, indices.len()))
                    }
                    None => None,
                };
                Some(out)
    }

    fn find_struct_field(&mut self, struct_id: usize, name: &str, loc: Loc) -> Option<(usize, StructField)> {
        let mut offset = 0usize;
        for f in &self.stage.structs[struct_id].fields {
            if f.name == name {
                return Some((offset, f.clone()));
            }
            let fslots = checked_slot_count(f.ty, f.array_len, &self.stage.structs).unwrap_or(1);
            offset = offset.checked_add(fslots)?;
        }
        self.diagnostics.error(loc, " no such field in structure", name);
        None
    }

    fn parse_swizzle(&mut self, mask: &str, vec_len: usize, loc: Loc) -> Option<Vec<usize>> {
        if mask.is_empty() || mask.len() > 4 {
            self.diagnostics.error(loc, "illegal vector field selection", mask);
            return None;
        }
        let sets = ["xyzw", "rgba", "stpq"];
        let Some(alphabet) = sets.into_iter().find(|s| mask.chars().all(|c| s.contains(c))) else {
            let reason = if mask.chars().all(|c| "xyzwrgbastpq".contains(c)) {
                "illegal - vector component fields not from the same set"
            } else {
                "illegal vector field selection"
            };
            self.diagnostics.error(loc, reason, mask);
            return None;
        };
        if !mask.chars().all(|c| alphabet[..vec_len].contains(c)) {
            self.diagnostics.error(loc, "vector field selection out of range", mask);
            return None;
        }
        Some(mask.chars().map(|c| alphabet.find(c).unwrap()).collect())
    }

    fn binary_type_error(&mut self, op: BinaryOp, op_loc: Loc, a: ValExpr<'a>, b: ValExpr<'a>) {
        self.diagnostics.error(
            op_loc,
            &format!(
                "wrong operand types - no operation '{}' exists that takes a left-hand operand of type '{}' and a right operand of type '{}' (or there is no acceptable conversion)",
                op.as_str(),
                a.angle_type(&self.stage.structs),
                b.angle_type(&self.stage.structs),
            ),
            op.as_str(),
        );
    }

    fn compile_binary(&mut self, op: BinaryOp, op_loc: Loc, a: ValExpr<'a>, b: ValExpr<'a>, code: &mut Vec<Op>) -> Option<ValExpr<'a>> {
        use BinaryOp::*;
        if op == Mod && !self.essl3 {
            self.diagnostics.error(op_loc, "integer modulus operator supported in GLSL ES 3.00 and above only", "%");
            return None;
        }
        let int_only = matches!(op, Mod | BitAnd | BitOr | BitXor | Shl | Shr);
        if int_only {
            let left_ok = matches!(a.ty, BaseType::Int | BaseType::IVec(_)) && a.array_len.is_none();
            let right_ok = matches!(b.ty, BaseType::Int | BaseType::IVec(_)) && b.array_len.is_none();
            let sizes_ok = match (a.ty.vector_len(), b.ty.vector_len()) {
                (Some(x), Some(y)) => x == y,
                _ => true,
            };
            let shift_ok = !matches!(op, Shl | Shr) || !(a.ty == BaseType::Int && b.ty.vector_len().is_some());
            if !left_ok || !right_ok || !sizes_ok || !shift_ok {
                if a.array_len.is_some() || b.array_len.is_some() {
                    self.diagnostics.error(op_loc, "Invalid operation for arrays", op.as_str());
                }
                self.binary_type_error(op, op_loc, a, b);
                return None;
            }
        }
        if a.ty == BaseType::Void || b.ty == BaseType::Void {
            self.diagnostics.error(op_loc, "operation with void operands", op.as_str());
            self.binary_type_error(op, op_loc, a, b);
            return Some(ValExpr {
                ty: BaseType::Void,
                array_len: None,
                slot: 0,
                slot_count: 0,
                precision: None,
                is_const: false,
                has_call: false,
                storage: None,
                const_val: None,
                var: None,
                non_const_var: None,
                cmp_lhs: None,
            });
        }
        if a.ty.is_sampler() || b.ty.is_sampler() {
            self.diagnostics.error(op_loc, "Invalid operation for variables with an opaque type", op.as_str());
            self.binary_type_error(op, op_loc, a, b);
            return None;
        }
        if matches!(op, Eq | Ne) {
            if a.array_len.is_some() || b.array_len.is_some() {
                self.diagnostics.error(op_loc, "Invalid operation for arrays", op.as_str());
                self.binary_type_error(op, op_loc, a, b);
                return None;
            }
            if a.ty != b.ty {
                if a.ty.vector_len().is_some() && b.ty.vector_len().is_some() && a.ty.components() != b.ty.components() {
                    self.diagnostics.error(op_loc, "dimension mismatch", op.as_str());
                }
                self.binary_type_error(op, op_loc, a, b);
                return None;
            }
            if let BaseType::Struct(id) = a.ty {
                if self.stage.structs[id].contains_sampler {
                    self.diagnostics.error(op_loc, "undefined operation for structs containing samplers", op.as_str());
                    self.binary_type_error(op, op_loc, a, b);
                    return None;
                }
                if self.stage.structs[id].contains_array {
                    self.diagnostics.error(op_loc, "undefined operation for structs containing arrays", op.as_str());
                    self.binary_type_error(op, op_loc, a, b);
                    return None;
                }
                let mut leaves = Vec::new();
                collect_struct_leaf_slots(a.ty, None, 0, &self.stage.structs, &mut leaves)?;
                let is_eq = op == Eq;
                let components: usize = leaves.iter().map(|&(_, fty)| fty.components()).sum();
                code.push(Op::Charge(components));
                let mut out = self.emit(code, BaseType::Bool, 1, move |v, _| {
                    let eq = leaves.iter().all(|&(off, fty)| {
                        let comps = fty.components();
                        let va = &v[a.slot + off];
                        let vb = &v[b.slot + off];
                        match fty {
                            BaseType::Int | BaseType::IVec(_) => {
                                (0..comps).all(|i| lane_to_i32(va[i]) == lane_to_i32(vb[i]))
                            }
                            BaseType::Bool | BaseType::BVec(_) => {
                                (0..comps).all(|i| (va[i] != 0.) == (vb[i] != 0.))
                            }
                            _ => (0..comps).all(|i| va[i] == vb[i]),
                        }
                    });
                    lanes(1, |_| if eq == is_eq { 1. } else { 0. })
                })?;
                out.is_const = a.is_const && b.is_const;
                out.has_call = a.has_call || b.has_call;
                out.non_const_var = a.non_const_var.or(b.non_const_var);
                out.cmp_lhs = a.var;
                return Some(out);
            }
            let comps = a.ty.components();
            let is_eq = op == Eq;
            let is_int = matches!(a.ty, BaseType::Int | BaseType::IVec(_));
            let mut out = self.emit(code, BaseType::Bool, comps, move |v, _| {
                let eq = if is_int {
                    (0..comps).all(|i| lane_to_i32(v[a.slot][i]) == lane_to_i32(v[b.slot][i]))
                } else {
                    (0..comps).all(|i| v[a.slot][i] == v[b.slot][i])
                };
                lanes(1, |_| if eq == is_eq { 1. } else { 0. })
            })?;
            out.is_const = a.is_const && b.is_const;
            out.has_call = a.has_call || b.has_call;
            out.non_const_var = a.non_const_var.or(b.non_const_var);
            out.cmp_lhs = a.var;
            if let (Some(ca), Some(cb)) = (a.const_val, b.const_val) {
                let eq = match (ca, cb) {
                    (ConstVal::Int(av, _), ConstVal::Int(bv, _)) => (0..comps).all(|i| av[i] == bv[i]),
                    _ => {
                        let av = ca.to_value();
                        let bv = cb.to_value();
                        (0..comps).all(|i| av[i] == bv[i])
                    }
                };
                out.const_val = Some(ConstVal::scalar_bool(eq == is_eq));
            }
            return Some(out);
        }

        if matches!(op, And | Or | Xor) {
            if a.ty != BaseType::Bool || b.ty != BaseType::Bool || a.array_len.is_some() || b.array_len.is_some() {
                if a.ty != BaseType::Bool || a.array_len.is_some() {
                    self.diagnostics.error(op_loc, &format!("Left hand side of {} must be a scalar bool", op.as_str()), op.as_str());
                }
                self.binary_type_error(op, op_loc, a, b);
                return None;
            }
            let mut out = self.emit(code, BaseType::Bool, 1, move |v, _| {
                let x = v[a.slot][0] != 0.;
                let y = v[b.slot][0] != 0.;
                let r = match op { And => x && y, Or => x || y, Xor => x ^ y, _ => unreachable!() };
                lanes(1, |_| if r { 1. } else { 0. })
            })?;
            out.is_const = a.is_const && b.is_const;
            out.has_call = a.has_call || b.has_call;
            out.non_const_var = a.non_const_var.or(b.non_const_var);
            if let (Some(x), Some(y)) = (a.const_val.and_then(ConstVal::as_bool), b.const_val.and_then(ConstVal::as_bool)) {
                let r = match op { And => x && y, Or => x || y, Xor => x ^ y, _ => unreachable!() };
                out.const_val = Some(ConstVal::scalar_bool(r));
            }
            return Some(out);
        }

        if matches!(op, Lt | Le | Gt | Ge) {
            if a.ty != b.ty || !matches!(a.ty, BaseType::Int | BaseType::Float) || a.array_len.is_some() || b.array_len.is_some() {
                if a.array_len.is_some() || b.array_len.is_some() {
                    self.diagnostics.error(op_loc, "Invalid operation for arrays", op.as_str());
                } else if matches!(a.ty, BaseType::Struct(_)) || matches!(b.ty, BaseType::Struct(_)) {
                    self.diagnostics.error(op_loc, "Invalid operation for structs", op.as_str());
                } else if a.ty == BaseType::Bool || b.ty == BaseType::Bool {
                    self.diagnostics.error(op_loc, "comparison operator not defined for booleans", op.as_str());
                } else if !matches!(a.ty, BaseType::Int | BaseType::Float) || !matches!(b.ty, BaseType::Int | BaseType::Float) {
                    self.diagnostics.error(op_loc, "comparison operator only defined for scalars", op.as_str());
                }
                self.binary_type_error(op, op_loc, a, b);
                return None;
            }
            let is_int = a.ty == BaseType::Int;
            let mut out = self.emit(code, BaseType::Bool, 1, move |v, _| {
                let r = if is_int {
                    let x = lane_to_i32(v[a.slot][0]);
                    let y = lane_to_i32(v[b.slot][0]);
                    match op { Lt => x < y, Le => x <= y, Gt => x > y, Ge => x >= y, _ => unreachable!() }
                } else {
                    let x = v[a.slot][0];
                    let y = v[b.slot][0];
                    match op { Lt => x < y, Le => x <= y, Gt => x > y, Ge => x >= y, _ => unreachable!() }
                };
                lanes(1, |_| if r { 1. } else { 0. })
            })?;
            out.is_const = a.is_const && b.is_const;
            out.has_call = a.has_call || b.has_call;
            out.non_const_var = a.non_const_var.or(b.non_const_var);
            out.cmp_lhs = a.var;
            out.const_val = match (a.const_val, b.const_val) {
                (Some(ConstVal::Int(x, 1)), Some(ConstVal::Int(y, 1))) => Some(ConstVal::scalar_bool(match op {
                    Lt => x[0] < y[0], Le => x[0] <= y[0], Gt => x[0] > y[0], Ge => x[0] >= y[0], _ => unreachable!()
                })),
                (Some(ConstVal::Float(x, 1)), Some(ConstVal::Float(y, 1))) => Some(ConstVal::scalar_bool(match op {
                    Lt => x[0] < y[0], Le => x[0] <= y[0], Gt => x[0] > y[0], Ge => x[0] >= y[0], _ => unreachable!()
                })),
                _ => None,
            };
            return Some(out);
        }

        if matches!(a.ty, BaseType::Struct(_)) || matches!(b.ty, BaseType::Struct(_)) {
            self.diagnostics.error(op_loc, "Invalid operation for structs", op.as_str());
            self.binary_type_error(op, op_loc, a, b);
            return None;
        }
        if a.array_len.is_some() || b.array_len.is_some()
            || matches!(a.ty, BaseType::Bool | BaseType::BVec(_) | BaseType::Void)
            || matches!(b.ty, BaseType::Bool | BaseType::BVec(_) | BaseType::Void)
        {
            self.binary_type_error(op, op_loc, a, b);
            return None;
        }

        let precision = Precision::max(a.precision, b.precision);
        let is_const = a.is_const && b.is_const;
        let non_const_var = a.non_const_var.or(b.non_const_var);

        if op == Mul {
            let mat_prod = match (a.ty, b.ty) {
                (BaseType::Mat(n), BaseType::Vec(m)) | (BaseType::Vec(n), BaseType::Mat(m)) if n == m => Some((BaseType::Vec(n), n)),
                (BaseType::Mat(n), BaseType::Mat(m)) if n == m => Some((BaseType::Mat(n), n)),
                _ => None,
            };
            if let Some((ty, n)) = mat_prod {
                let len = ty.components();
                let work = match (a.ty, b.ty) {
                    (BaseType::Mat(_), BaseType::Mat(_)) => n.saturating_mul(n).saturating_mul(n),
                    _ => n.saturating_mul(n),
                };
                let mut out = self.emit(code, ty, work, move |v, _| {
                    lanes(len, |i| {
                        dot(n, |k| {
                            let row = if a.ty == BaseType::Mat(n) { k * n + i % n } else { k };
                            let col = if b.ty == BaseType::Vec(n) { k } else if a.ty == BaseType::Vec(n) { i * n + k } else { i / n * n + k };
                            (v[a.slot][row], v[b.slot][col])
                        })
                    })
                })?;
                out.precision = precision;
                out.is_const = is_const;
                out.has_call = a.has_call || b.has_call;
                out.non_const_var = non_const_var;
                if let (Some(ConstVal::Float(av, _)), Some(ConstVal::Float(bv, _))) = (a.const_val, b.const_val) {
                    let mut cv = [0.; 16];
                    for (i, slot) in cv.iter_mut().take(len).enumerate() {
                        *slot = dot(n, |k| {
                            let row = if a.ty == BaseType::Mat(n) { k * n + i % n } else { k };
                            let col = if b.ty == BaseType::Vec(n) { k } else if a.ty == BaseType::Vec(n) { i * n + k } else { i / n * n + k };
                            (av[row], bv[col])
                        });
                    }
                    out.const_val = Some(ConstVal::Float(cv, len));
                }
                return Some(out);
            }
        }

        let res_ty = match (a.ty, b.ty) {
            (BaseType::Float, t) | (t, BaseType::Float) if matches!(t, BaseType::Float | BaseType::Vec(_) | BaseType::Mat(_)) => t,
            (BaseType::Int, t) | (t, BaseType::Int) if matches!(t, BaseType::Int | BaseType::IVec(_)) => t,
            (x, y) if x == y => x,
            _ => {
                self.binary_type_error(op, op_loc, a, b);
                return None;
            }
        };
        let is_int = matches!(res_ty, BaseType::Int | BaseType::IVec(_));
        let len = res_ty.components();
        let a_scalar = a.ty.components() == 1;
        let b_scalar = b.ty.components() == 1;

        if self.essl3
            && is_int
            && matches!(op, Div | Mod | Shl | Shr)
            && let (Some(ConstVal::Int(av, al)), Some(ConstVal::Int(bv, bl))) = (a.const_val, b.const_val)
        {
            for i in 0..len {
                let x = av[if al == 1 { 0 } else { i }];
                let y = bv[if bl == 1 { 0 } else { i }];
                if int_op_out_of_seam(op, x, y) {
                    self.diagnostics.error(op_loc, "integer operand outside the ESSL 3.00 seam", op.as_str());
                    return None;
                }
            }
        }
        let mut out = if is_int {
            if self.essl3 {
                self.emit_checked(code, res_ty, len, move |v, _| {
                    let mut result = [0f32; 16];
                    for i in 0..len {
                        let x = lane_to_i32(v[a.slot][if a_scalar { 0 } else { i }]);
                        let y = lane_to_i32(v[b.slot][if b_scalar { 0 } else { i }]);
                        if int_op_out_of_seam(op, x, y) {
                            return None;
                        }
                        let r = match op {
                            Add => x.wrapping_add(y),
                            Sub => x.wrapping_sub(y),
                            Mul => x.wrapping_mul(y),
                            Div => x.wrapping_div(y),
                            Mod => x.wrapping_rem(y),
                            BitAnd => x & y,
                            BitOr => x | y,
                            BitXor => x ^ y,
                            Shl => x.wrapping_shl(y as u32),
                            Shr => x.wrapping_shr(y as u32),
                            _ => unreachable!(),
                        };
                        result[i] = i32_to_lane(r);
                    }
                    Some(result)
                })?
            } else {
                self.emit(code, res_ty, len, move |v, _| {
                    lanes(len, |i| {
                        let x = lane_to_i32(v[a.slot][if a_scalar { 0 } else { i }]);
                        let y = lane_to_i32(v[b.slot][if b_scalar { 0 } else { i }]);
                        let r = match op {
                            Add => x.wrapping_add(y),
                            Sub => x.wrapping_sub(y),
                            Mul => x.wrapping_mul(y),
                            Div => if y == 0 { 0 } else { x.wrapping_div(y) },
                            Mod => if y == 0 { 0 } else { x.wrapping_rem(y) },
                            BitAnd => x & y,
                            BitOr => x | y,
                            BitXor => x ^ y,
                            Shl => x.wrapping_shl(y as u32),
                            Shr => x.wrapping_shr(y as u32),
                            _ => unreachable!(),
                        };
                        i32_to_lane(r)
                    })
                })?
            }
        } else {
            let mat_div_scalar = op == Div && matches!(a.ty, BaseType::Mat(_)) && b.ty == BaseType::Float;
            let reciprocal = if op == Div
                && !mat_div_scalar
                && !(a.const_val.is_some() && b.const_val.is_some())
            {
                b.const_val.and_then(|value| {
                    let ConstVal::Float(values, _) = value else { return None; };
                    let mut out = [0f32; 16];
                    for i in 0..len {
                        let divisor = values[if b_scalar { 0 } else { i }];
                        if divisor == 0. {
                            return None;
                        }
                        let reciprocal = 1.0f32 / divisor;
                        if !reciprocal.is_finite()
                            || (reciprocal != 0. && reciprocal.abs() < f32::MIN_POSITIVE)
                        {
                            return None;
                        }
                        out[i] = reciprocal;
                    }
                    Some(out)
                })
            } else {
                None
            };
            self.emit(code, res_ty, len, move |v, _| {
                lanes(len, |i| {
                    let x = v[a.slot][if a_scalar { 0 } else { i }];
                    let y = v[b.slot][if b_scalar { 0 } else { i }];
                    match op {
                        Add => x + y,
                        Sub => x - y,
                        Mul => x * y,
                        Div if mat_div_scalar => {
                            let inv = 1.0 / y;
                            x * inv
                        }
                        Div => match reciprocal {
                            Some(reciprocal) => x * reciprocal[if b_scalar { 0 } else { i }],
                            None => x / y,
                        },
                        _ => unreachable!(),
                    }
                })
            })?
        };
        out.precision = precision;
        out.is_const = is_const;
        out.has_call = a.has_call || b.has_call;
        out.non_const_var = non_const_var;

        out.const_val = match (a.const_val, b.const_val) {
            (Some(ConstVal::Int(av, al)), Some(ConstVal::Int(bv, bl))) => {
                let mut cv = [0i32; 4];
                for i in 0..len {
                    let x = av[if al == 1 { 0 } else { i }];
                    let y = bv[if bl == 1 { 0 } else { i }];
                    cv[i] = match op {
                        Add => x.wrapping_add(y),
                        Sub => x.wrapping_sub(y),
                        Mul => x.wrapping_mul(y),
                        Div if self.essl3 => x.wrapping_div(y),
                        Div if y == 0 => {
                            self.diagnostics.warning(op_loc, "Divide by zero error during constant folding", "/");
                            i32::MAX
                        }
                        Div => x.wrapping_div(y),
                        Mod if self.essl3 => x.wrapping_rem(y),
                        Mod if y == 0 => 0,
                        Mod => x.wrapping_rem(y),
                        BitAnd => x & y,
                        BitOr => x | y,
                        BitXor => x ^ y,
                        Shl => x.wrapping_shl(y as u32),
                        Shr => x.wrapping_shr(y as u32),
                        _ => unreachable!(),
                    };
                }
                Some(ConstVal::Int(cv, len))
            }
            (Some(ConstVal::Float(av, al)), Some(ConstVal::Float(bv, bl))) => {
                let mut cv = [0f32; 16];
                for i in 0..len {
                    let x = av[if al == 1 { 0 } else { i }];
                    let y = bv[if bl == 1 { 0 } else { i }];
                    cv[i] = fold_float_op(op, op_loc, x, y, self.diagnostics);
                }
                Some(ConstVal::Float(cv, len))
            }
            _ => None,
        };
        Some(out)
    }

    fn compile_call(&mut self, name: &'a str, name_loc: Loc, arg_exprs: &'a [Expr], code: &mut Vec<Op>) -> Option<ValExpr<'a>> {
        if self.lookup_var(name).is_some() {
            self.diagnostics.error(name_loc, "function name expected", name);
            return None;
        }

        if let Some(ids) = self.fn_by_name.get(name).cloned() {
            let mut compiled_args = Vec::with_capacity(arg_exprs.len());
            let mut arg_codes = Vec::with_capacity(arg_exprs.len());
            for ae in arg_exprs {
                let mut ac = Vec::new();
                compiled_args.push(self.compile_expr(ae, &mut ac)?);
                arg_codes.push(ac);
            }
            let matched = ids.into_iter().find(|&id| {
                let f = &self.functions[id];
                f.params.len() == compiled_args.len()
                    && f.params.iter().zip(&compiled_args).all(|(p, a)| p.ty == a.ty && p.array_len == a.array_len)
            });
            if let Some(fid) = matched {
                let params = self.functions[fid].params.clone();
                let ret_ty = self.functions[fid].ret_ty;
                let ret_prec = self.functions[fid].ret_prec;
                let ret_slot = self.functions[fid].ret_slot;
                let ret_slot_count = self.functions[fid].ret_slot_count;

                let mut in_copies: Vec<(Vec<Op>, usize, usize, usize)> = Vec::new();
                let mut inout_targets: Vec<(LValueTarget, BaseType, usize, usize, ParamQual)> = Vec::new();
                for (((param, arg), arg_code), arg_expr) in params.iter().zip(&compiled_args).zip(arg_codes).zip(arg_exprs) {
                    if matches!(param.qual, ParamQual::Out | ParamQual::InOut) {
                        let (target, _) = self.resolve_lvalue(arg_expr, name_loc, "assign", Some(name), code)?;
                        inout_targets.push((target, param.ty, param.slot, param.slot_count, param.qual));
                    } else if is_deferred_arg_read(arg_expr) {
                        in_copies.push((arg_code, param.slot, arg.slot, param.slot_count));
                    } else {
                        code.extend(arg_code);
                        let tmp = self.alloc_slots(param.slot_count)?;
                        code.push(Op::Copy { dst: tmp, src: arg.slot, count: param.slot_count });
                        in_copies.push((Vec::new(), param.slot, tmp, param.slot_count));
                    }
                }
                for (deferred_ops, dst, src, count) in in_copies {
                    code.extend(deferred_ops);
                    code.push(Op::Copy { dst, src, count });
                }
                for (target, param_ty, param_slot, param_count, qual) in &inout_targets {
                    if *qual == ParamQual::InOut {
                        let old_slot = self.read_lvalue(target, *param_ty, code)?;
                        code.push(Op::Copy { dst: *param_slot, src: old_slot, count: *param_count });
                    }
                }
                if let Some(cur_fn) = self.current_fn {
                    self.functions[cur_fn].direct_calls.push(fid);
                    if self.stmt_reachable {
                        self.functions[cur_fn].reachable_calls.push(fid);
                    }
                }
                code.push(Op::Call(fid));
                for (target, param_ty, param_slot, _, _) in inout_targets {
                    self.write_lvalue(&target, param_ty, param_slot, code)?;
                }
                let out_slot = if ret_slot_count > 0 {
                    let s = self.alloc_slots(ret_slot_count)?;
                    code.push(Op::Copy { dst: s, src: ret_slot, count: ret_slot_count });
                    s
                } else {
                    0
                };
                return Some(ValExpr {
                    ty: ret_ty,
                    array_len: None,
                    slot: out_slot,
                    slot_count: ret_slot_count,
                    precision: ret_prec,
                    is_const: false,
                    has_call: true,
                    storage: None,
                    const_val: None,
                    var: None,
                    non_const_var: Some((name, name_loc)),
                    cmp_lhs: None,
                });
            }
            for ac in arg_codes {
                code.extend(ac);
            }
            return self.compile_builtin_or_ctor(name, name_loc, &compiled_args, code);
        }

        let mut compiled_args = Vec::with_capacity(arg_exprs.len());
        let prev_fold = self.fold_local_consts;
        if BaseType::parse_builtin(name).is_none() && self.lookup_struct(name).is_none() {
            self.fold_local_consts = true;
        }
        for ae in arg_exprs {
            let Some(arg) = self.compile_expr(ae, code) else {
                self.fold_local_consts = prev_fold;
                return None;
            };
            compiled_args.push(arg);
        }
        self.fold_local_consts = prev_fold;
        self.compile_builtin_or_ctor(name, name_loc, &compiled_args, code)
    }

    fn compile_builtin_or_ctor(
        &mut self,
        name: &str,
        name_loc: Loc,
        args: &[ValExpr<'a>],
        code: &mut Vec<Op>,
    ) -> Option<ValExpr<'a>> {
        let is_const = args.iter().all(|a| a.is_const);
        let non_const_var = args.iter().find_map(|a| a.non_const_var);

        if let Some(id) = self.lookup_struct(name) {
            let size_ok = self.check_variable_size("", name_loc, Storage::Local, BaseType::Struct(id), None);
            let fields = self.stage.structs[id].fields.clone();
            for a in args {
                if a.ty.is_sampler() {
                    self.diagnostics.error(name_loc, &format!("cannot convert a variable with type {}", a.ty.angle_name(&self.stage.structs)), "constructor");
                    return None;
                }
            }
            if fields.len() != args.len() {
                self.diagnostics.error(name_loc, "Number of constructor parameters does not match the number of structure fields", "constructor");
                return Some(ValExpr {
                    ty: BaseType::Struct(id),
                    array_len: None,
                    slot: 0,
                    slot_count: 1,
                    precision: None,
                    is_const,
                    has_call: args.iter().any(|a| a.has_call),
                    storage: None,
                    const_val: None,
                    var: None,
                    non_const_var,
                    cmp_lhs: None,
                });
            }
            if fields.iter().zip(args).any(|(f, a)| f.ty != a.ty || f.array_len != a.array_len) {
                self.diagnostics.error(name_loc, "Structure constructor arguments do not match structure fields", "constructor");
                return Some(ValExpr {
                    ty: BaseType::Struct(id),
                    array_len: None,
                    slot: 0,
                    slot_count: 1,
                    precision: None,
                    is_const,
                    has_call: args.iter().any(|a| a.has_call),
                    storage: None,
                    const_val: None,
                    var: None,
                    non_const_var,
                    cmp_lhs: None,
                });
            }
            let total_slots = checked_slot_count(BaseType::Struct(id), None, &self.stage.structs).unwrap_or(1).max(1);
            let slot_count = if size_ok { total_slots } else { 1 };
            let base_slot = self.alloc_slots(slot_count)?;
            let mut off = 0usize;
            for (f, a) in fields.iter().zip(args) {
                let sc = checked_slot_count(f.ty, f.array_len, &self.stage.structs).unwrap_or(1).max(1);
                if size_ok {
                    let dst = base_slot.checked_add(off)?;
                    if is_const {
                        if let Some(cv) = a.const_val {
                            self.stage.values[dst] = cv.to_value();
                            self.const_slots.insert(dst, cv);
                        } else {
                            for i in 0..sc {
                                if let (Some(d), Some(s)) = (dst.checked_add(i), a.slot.checked_add(i))
                                    && d < self.stage.values.len()
                                    && s < self.stage.values.len()
                                {
                                    self.stage.values[d] = self.stage.values[s];
                                }
                                if let Some(&cv) = a.slot.checked_add(i).and_then(|s| self.const_slots.get(&s)) {
                                    self.const_slots.insert(dst.checked_add(i)?, cv);
                                }
                            }
                        }
                    }
                    code.push(Op::Copy { dst, src: a.slot, count: sc });
                    off = off.checked_add(sc)?;
                }
            }
            return Some(ValExpr {
                ty: BaseType::Struct(id),
                array_len: None,
                slot: base_slot,
                slot_count,
                precision: None,
                is_const,
                has_call: args.iter().any(|a| a.has_call),
                storage: None,
                const_val: None,
                var: None,
                non_const_var,
                cmp_lhs: None,
            });
        }

        if let Some(ty) = BaseType::parse_builtin(name) {
            if ty == BaseType::Void || ty.is_sampler() {
                self.diagnostics.error(name_loc, "cannot construct this type", name);
                if args.is_empty() {
                    self.diagnostics.error(name_loc, "constructor does not have any arguments", "constructor");
                }
                return Some(ValExpr {
                    ty: BaseType::Float,
                    array_len: None,
                    slot: 0,
                    slot_count: 1,
                    precision: None,
                    is_const: true,
                    has_call: false,
                    storage: None,
                    const_val: None,
                    var: None,
                    non_const_var: None,
                    cmp_lhs: None,
                });
            }
            self.check_variable_size("", name_loc, Storage::Local, ty, None);
            return self.compile_type_ctor(ty, name_loc, args, code);
        }

        if args.iter().any(|a| a.array_len.is_some()) {
            self.diagnostics.error(name_loc, "no matching overloaded function found", name);
            return None;
        }
        let b_args: Vec<_> = args.iter().map(|a| (a.ty, a.slot, a.precision, a.const_val)).collect();
        if let Some(res) = call_builtin(name, name_loc, self.vertex, &b_args, self.diagnostics, self.essl3) {
            let slot = self.alloc()?;
            let cost = builtin_cost(name, args, res.ty);
            let eval = match res.const_val {
                Some(value) => Box::new(move |_: &[Value], _: &super::Units| value.to_value()) as super::Eval,
                None => res.eval,
            };
            let op = if is_float_type(res.ty) {
                Op::SetFloat(slot, eval, cost)
            } else {
                Op::Set(slot, eval, cost)
            };
            code.push(op);
            return Some(ValExpr {
                ty: res.ty,
                array_len: None,
                slot,
                slot_count: 1,
                precision: res.precision,
                is_const: is_const && res.const_val.is_some(),
                has_call: args.iter().any(|a| a.has_call),
                storage: None,
                const_val: res.const_val,
                var: None,
                non_const_var,
                cmp_lhs: None,
            });
        }

        self.diagnostics.error(name_loc, "no matching overloaded function found", name);
        let fallback_prec = if self.vertex { None } else { self.scopes.last().unwrap().default_float_prec };
        Some(ValExpr {
            ty: BaseType::Float,
            array_len: None,
            slot: 0,
            slot_count: 1,
            precision: fallback_prec,
            is_const: true,
            has_call: false,
            storage: None,
            const_val: None,
            var: None,
            non_const_var: None,
            cmp_lhs: None,
        })
    }

    fn compile_type_ctor(&mut self, ty: BaseType, loc: Loc, args: &[ValExpr<'a>], code: &mut Vec<Op>) -> Option<ValExpr<'a>> {
        if args.is_empty() {
            self.diagnostics.error(loc, "constructor does not have any arguments", "constructor");
            return None;
        }
        for a in args {
            if a.array_len.is_some() {
                self.diagnostics.error(loc, "constructing from a non-dereferenced array", "constructor");
                return None;
            }
            if matches!(a.ty, BaseType::Struct(_)) {
                self.diagnostics.error(loc, "a struct cannot be used as a constructor argument for this type", "constructor");
                return None;
            }
            if a.ty.is_sampler() || a.ty == BaseType::Void {
                self.diagnostics.error(loc, &format!("cannot convert a variable with type {}", a.ty.angle_name(&self.stage.structs)), "constructor");
                return None;
            }
        }
        if matches!(ty, BaseType::Mat(_)) && args.len() > 1 && args.iter().any(|a| matches!(a.ty, BaseType::Mat(_))) {
            self.diagnostics.error(loc, "constructing matrix from matrix can only take one argument", "constructor");
            return None;
        }
        let precision = args.iter().fold(None, |acc, a| Precision::max(acc, a.precision));
        let is_const = args.iter().all(|a| a.is_const);
        let has_call = args.iter().any(|a| a.has_call);
        let non_const_var = args.iter().find_map(|a| a.non_const_var);

        if let BaseType::Mat(n) = ty && args.len() == 1 && let BaseType::Mat(src_n) = args[0].ty {
            let m = args[0];
            let mut out = self.emit(code, ty, n * n, move |v, _| {
                lanes(n * n, |i| {
                    let (col, row) = (i / n, i % n);
                    if col < src_n && row < src_n {
                        v[m.slot][col * src_n + row]
                    } else if col == row {
                        1.
                    } else {
                        0.
                    }
                })
            })?;
            out.precision = precision;
            out.is_const = is_const;
            out.has_call = has_call;
            out.non_const_var = non_const_var;
            if let Some(ConstVal::Float(a, _)) = m.const_val {
                let mut cv = [0.; 16];
                for (i, slot) in cv.iter_mut().take(n * n).enumerate() {
                    let (col, row) = (i / n, i % n);
                    *slot = if col < src_n && row < src_n { a[col * src_n + row] } else if col == row { 1. } else { 0. };
                }
                out.const_val = Some(ConstVal::Float(cv, n * n));
            }
            return Some(out);
        }

        let target_scalar = ty.scalar_base().unwrap();
        let target_len = ty.components();

        if args.len() == 1 && args[0].ty.components() == 1 {
            let s = args[0];
            let src_scalar = s.ty.scalar_base().unwrap();
            let mut out = self.emit(code, ty, target_len, move |v, _| {
                let raw = v[s.slot][0];
                let converted = convert_lane(raw, src_scalar, target_scalar);
                lanes(target_len, |i| match ty {
                    BaseType::Mat(n) if i % n != i / n => 0.,
                    _ => converted,
                })
            })?;
            out.precision = precision;
            out.is_const = is_const;
            out.has_call = has_call;
            out.non_const_var = non_const_var;
            if let Some(cv) = s.const_val {
                let raw = cv.to_value()[0];
                let conv = convert_lane(raw, src_scalar, target_scalar);
                out.const_val = Some(match target_scalar {
                    BaseType::Float => {
                        let mut a = [0.; 16];
                        for (i, slot) in a.iter_mut().take(target_len).enumerate() {
                            *slot = match ty { BaseType::Mat(n) if i % n != i / n => 0., _ => conv };
                        }
                        ConstVal::Float(a, target_len)
                    }
                    BaseType::Int => ConstVal::Int([lane_to_i32(conv); 4], target_len),
                    BaseType::Bool => ConstVal::Bool([conv != 0.; 4], target_len),
                    _ => unreachable!(),
                });
            }
            return Some(out);
        }

        let mut sources: Vec<(usize, usize, BaseType)> = Vec::new();
        for a in args {
            if sources.len() >= target_len {
                self.diagnostics.error(loc, "too many arguments", "constructor");
                return None;
            }
            let src_scalar = a.ty.scalar_base().unwrap();
            for i in 0..a.ty.components() {
                sources.push((a.slot, i, src_scalar));
            }
        }
        if sources.len() < target_len {
            self.diagnostics.error(loc, "not enough data provided for construction", "constructor");
            return None;
        }
        sources.truncate(target_len);
        let src_clone = sources.clone();
        let mut out = self.emit(code, ty, target_len, move |v, _| {
            lanes(target_len, |i| {
                let (slot, idx, src_scalar) = src_clone[i];
                convert_lane(v[slot][idx], src_scalar, target_scalar)
            })
        })?;
        out.precision = precision;
        out.is_const = is_const;
        out.has_call = has_call;
        out.non_const_var = non_const_var;

        if args.iter().all(|a| a.const_val.is_some()) {
            let mut flat = Vec::new();
            for a in args {
                let vals = a.const_val.unwrap().to_value();
                let src_scalar = a.ty.scalar_base().unwrap();
                for &val in vals.iter().take(a.ty.components()) {
                    flat.push(convert_lane(val, src_scalar, target_scalar));
                }
            }
            out.const_val = Some(match target_scalar {
                BaseType::Float => {
                    let mut a = [0.; 16];
                    a[..target_len].copy_from_slice(&flat[..target_len]);
                    ConstVal::Float(a, target_len)
                }
                BaseType::Int => {
                    let mut a = [0i32; 4];
                    for i in 0..target_len { a[i] = lane_to_i32(flat[i]); }
                    ConstVal::Int(a, target_len)
                }
                BaseType::Bool => {
                    let mut a = [false; 4];
                    for i in 0..target_len { a[i] = flat[i] != 0.; }
                    ConstVal::Bool(a, target_len)
                }
                _ => unreachable!(),
            });
        }
        Some(out)
    }

    /// Unified l-value resolution for `=`, compound assignment, prefix/postfix `++/--`, and `out`/`inout` args.
    fn resolve_lvalue(
        &mut self,
        expr: &'a Expr,
        op_loc: Loc,
        op_tok: &str,
        out_fn_name: Option<&str>,
        code: &mut Vec<Op>,
    ) -> Option<(LValueTarget, ValExpr<'a>)> {
        let mut is_loop_idx = false;
        let res = self.resolve_lvalue_inner(expr, op_loc, op_tok, &mut is_loop_idx, code);
        if res.is_none()
            && !is_loop_idx
            && let Some(fn_name) = out_fn_name
        {
            self.diagnostics.error(op_loc, "Constant value cannot be passed for 'out' or 'inout' parameters.", fn_name);
        }
        res
    }

    fn resolve_lvalue_inner(
        &mut self,
        expr: &'a Expr,
        op_loc: Loc,
        op_tok: &str,
        is_loop_idx: &mut bool,
        code: &mut Vec<Op>,
    ) -> Option<(LValueTarget, ValExpr<'a>)> {
        match &expr.kind {
            ExprKind::Ident(name) => {
                let Some(var) = self.lookup_var(name).cloned() else {
                    self.diagnostics.error(expr.loc, "undeclared identifier", name);
                    self.diagnostics.error(op_loc, "l-value required (can't modify a const)", op_tok);
                    let info = ValExpr {
                        ty: BaseType::Float,
                        array_len: None,
                        slot: 0,
                        slot_count: 1,
                        precision: Some(Precision::High),
                        is_const: true,
                        has_call: false,
                        storage: None,
                        const_val: None,
                        var: None,
                        non_const_var: None,
                        cmp_lhs: None,
                    };
                    return Some((LValueTarget::Dummy, info));
                };
                match var.storage {
                    Storage::Index => {
                        *is_loop_idx = true;
                        self.diagnostics.error(expr.loc, "Loop index cannot be statically assigned to within the body of the loop", name);
                        return None;
                    }
                    Storage::Const => {
                        if var.const_val.is_none() {
                            self.diagnostics.error(op_loc, &format!("l-value required (can't modify a const \"{name}\")"), op_tok);
                        } else {
                            self.diagnostics.error(op_loc, "l-value required (can't modify a const)", op_tok);
                        }
                        return None;
                    }
                    Storage::Uniform => {
                        if name == "gl_DepthRange" {
                            self.diagnostics.error(op_loc, "l-value required (can't modify gl_DepthRange \"gl_DepthRange\")", op_tok);
                        } else {
                            self.diagnostics.error(op_loc, &format!("l-value required (can't modify a uniform \"{name}\")"), op_tok);
                        }
                        return None;
                    }
                    Storage::Attribute => {
                        self.diagnostics.error(op_loc, &format!("l-value required (can't modify an attribute \"{name}\")"), op_tok);
                        return None;
                    }
                    Storage::Varying if !self.vertex => {
                        self.diagnostics.error(op_loc, &format!("l-value required (can't modify a varying \"{name}\")"), op_tok);
                        return None;
                    }
                    Storage::FragCoord => {
                        self.diagnostics.error(op_loc, "l-value required (can't modify gl_FragCoord \"gl_FragCoord\")", op_tok);
                        return None;
                    }
                    Storage::FrontFacing => {
                        self.diagnostics.error(op_loc, "l-value required (can't modify gl_FrontFacing \"gl_FrontFacing\")", op_tok);
                        return None;
                    }
                    Storage::PointCoord => {
                        self.diagnostics.error(op_loc, "l-value required (can't modify gl_PointCoord \"gl_PointCoord\")", op_tok);
                        return None;
                    }
                    Storage::FragColor => {
                        self.used_frag_color = true;
                        if self.stmt_reachable {
                            self.reachable_output_write = true;
                        }
                    }
                    Storage::FragData => {
                        self.used_frag_data = true;
                        if self.stmt_reachable {
                            self.reachable_output_write = true;
                        }
                    }
                    _ => {}
                }
                self.mark_used(name);
                let slot = var.slot.unwrap_or(0);
                let info = ValExpr {
                    ty: var.ty,
                    array_len: var.array_len,
                    slot,
                    slot_count: var.slot_count,
                    precision: var.precision,
                    is_const: false,
                    has_call: false,
                    storage: Some(var.storage),
                    const_val: None,
                    var: Some((name.as_str(), expr.loc)),
                    non_const_var: Some((name.as_str(), expr.loc)),
                    cmp_lhs: None,
                };
                Some((LValueTarget::Slots(SlotRef::new(slot, var.slot_count)), info))
            }
            ExprKind::Field { base, field, field_loc } => {
                let (base_target, base_info) = self.resolve_lvalue_inner(base, op_loc, op_tok, is_loop_idx, code)?;
                if base_info.array_len.is_some() {
                    self.diagnostics.error(*field_loc, "field selection requires structure, vector, or matrix on left hand side", field);
                    return None;
                }
                if let BaseType::Struct(id) = base_info.ty {
                    let (offset, f) = self.find_struct_field(id, field, *field_loc)?;
                    let sc = checked_slot_count(f.ty, f.array_len, &self.stage.structs).unwrap_or(1).max(1);
                    let LValueTarget::Slots(mut addr) = base_target else {
                        self.diagnostics.error(*field_loc, "unsupported nested dynamic l-value", field);
                        return None;
                    };
                    addr.base = addr.base.checked_add(offset)?;
                    addr.slot_count = sc;
                    let info = ValExpr {
                        ty: f.ty,
                        array_len: f.array_len,
                        slot: addr.base,
                        slot_count: sc,
                        precision: f.precision,
                        is_const: false,
                        has_call: false,
                        storage: None,
                        const_val: None,
                        var: None,
                        non_const_var: base_info.non_const_var,
                        cmp_lhs: None,
                    };
                    return Some((LValueTarget::Slots(addr), info));
                }
                let Some(vec_len) = base_info.ty.vector_len() else {
                    self.diagnostics.error(*field_loc, "field selection requires structure, vector, or matrix on left hand side", field);
                    return None;
                };
                let indices = self.parse_swizzle(field, vec_len, *field_loc)?;
                for i in 0..indices.len() {
                    if indices[i + 1..].contains(&indices[i]) {
                        self.diagnostics.error(op_loc, " l-value of swizzle cannot have duplicate components", op_tok);
                        return None;
                    }
                }
                let scalar = base_info.ty.scalar_base().unwrap();
                let res_ty = BaseType::make_vec(scalar, indices.len());
                let target = match base_target {
                    LValueTarget::Slots(addr) => LValueTarget::Swizzle { addr, components: indices },
                    LValueTarget::Swizzle { addr, components: prev } => {
                        let composed: Vec<usize> = indices.iter().map(|&i| prev[i]).collect();
                        LValueTarget::Swizzle { addr, components: composed }
                    }
                    LValueTarget::MatrixCol { addr, dim, col_static, col_slot, components: None, elem_idx_slot: None } => {
                        LValueTarget::MatrixCol {
                            addr,
                            dim,
                            col_static,
                            col_slot,
                            components: Some(indices),
                            elem_idx_slot: None,
                        }
                    }
                    _ => {
                        self.diagnostics.error(*field_loc, "unsupported nested dynamic l-value", field);
                        return None;
                    }
                };
                let info = ValExpr {
                    ty: res_ty,
                    array_len: None,
                    slot: 0,
                    slot_count: 1,
                    precision: base_info.precision,
                    is_const: false,
                    has_call: false,
                    storage: None,
                    const_val: None,
                    var: None,
                    non_const_var: base_info.non_const_var,
                    cmp_lhs: None,
                };
                Some((target, info))
            }
            ExprKind::Index { base, bracket_loc, index } => {
                let (base_target, base_info) = self.resolve_lvalue_inner(base, op_loc, op_tok, is_loop_idx, code)?;
                let idx = self.compile_expr(index, code)?;
                if idx.ty != BaseType::Int || idx.array_len.is_some() {
                    self.diagnostics.error(*bracket_loc, "integer expression required", "[]");
                    return None;
                }
                if let Some(len) = base_info.array_len {
                    let elem_slots = checked_slot_count(base_info.ty, None, &self.stage.structs).unwrap_or(1).max(1);
                    let LValueTarget::Slots(mut addr) = base_target else {
                        self.diagnostics.error(*bracket_loc, "unsupported nested dynamic l-value", "[]");
                        return None;
                    };
                    if let Some(val) = idx.const_val.and_then(ConstVal::as_int) {
                        if val < 0 {
                            self.diagnostics.error(*bracket_loc, "index expression is negative", "[]");
                            return None;
                        }
                        let i = val as usize;
                        if i >= len {
                            if base_info.storage == Some(Storage::FragData) {
                                self.diagnostics.error(*bracket_loc, "array index for gl_FragData must be zero when GL_EXT_draw_buffers is disabled", "[]");
                            } else {
                                self.diagnostics.error(*bracket_loc, "array index out of range", "[]");
                            }
                            return None;
                        }
                        let off = i.checked_mul(elem_slots)?;
                        addr.base = addr.base.checked_add(off)?;
                        addr.slot_count = elem_slots;
                        let info = ValExpr {
                            ty: base_info.ty,
                            array_len: None,
                            slot: addr.base,
                            slot_count: elem_slots,
                            precision: base_info.precision,
                            is_const: false,
                            has_call: false,
                            storage: None,
                            const_val: None,
                            var: None,
                            non_const_var: base_info.non_const_var,
                            cmp_lhs: None,
                        };
                        return Some((LValueTarget::Slots(addr), info));
                    }
                    if let Some((vname, vloc)) = idx.non_const_var {
                        self.diagnostics.error(vloc, "Index expression can only contain const or loop symbols", vname);
                        return None;
                    }
                    addr.terms.push(DynamicTerm { idx_slot: idx.slot, len, stride: elem_slots });
                    addr.slot_count = elem_slots;
                    let info = ValExpr {
                        ty: base_info.ty,
                        array_len: None,
                        slot: 0,
                        slot_count: elem_slots,
                        precision: base_info.precision,
                        is_const: false,
                        has_call: false,
                        storage: None,
                        const_val: None,
                        var: None,
                        non_const_var: base_info.non_const_var,
                        cmp_lhs: None,
                    };
                    return Some((LValueTarget::Slots(addr), info));
                }
                if let BaseType::Mat(dim) = base_info.ty {
                    let LValueTarget::Slots(addr) = base_target else {
                        self.diagnostics.error(*bracket_loc, "unsupported nested dynamic l-value", "[]");
                        return None;
                    };
                    let (col_static, col_slot) = if let Some(val) = idx.const_val.and_then(ConstVal::as_int) {
                        if val < 0 {
                            self.diagnostics.error(*bracket_loc, "index expression is negative", "[]");
                            return None;
                        }
                        let c = val as usize;
                        if c >= dim {
                            self.diagnostics.error(*bracket_loc, "matrix field selection out of range", "[]");
                            return None;
                        }
                        (Some(c), None)
                    } else {
                        if let Some((vname, vloc)) = idx.non_const_var {
                            self.diagnostics.error(vloc, "Index expression can only contain const or loop symbols", vname);
                            return None;
                        }
                        (None, Some(idx.slot))
                    };
                    let info = ValExpr {
                        ty: BaseType::Vec(dim),
                        array_len: None,
                        slot: 0,
                        slot_count: 1,
                        precision: base_info.precision,
                        is_const: false,
                        has_call: false,
                        storage: None,
                        const_val: None,
                        var: None,
                        non_const_var: base_info.non_const_var,
                        cmp_lhs: None,
                    };
                    return Some((
                        LValueTarget::MatrixCol {
                            addr,
                            dim,
                            col_static,
                            col_slot,
                            components: None,
                            elem_idx_slot: None,
                        },
                        info,
                    ));
                }
                if let Some(vec_len) = base_info.ty.vector_len() {
                    let elem_ty = base_info.ty.scalar_base().unwrap();
                    let info = ValExpr {
                        ty: elem_ty,
                        array_len: None,
                        slot: 0,
                        slot_count: 1,
                        precision: base_info.precision,
                        is_const: false,
                        has_call: false,
                        storage: None,
                        const_val: None,
                        var: None,
                        non_const_var: base_info.non_const_var,
                        cmp_lhs: None,
                    };
                    if let Some(val) = idx.const_val.and_then(ConstVal::as_int) {
                        if val < 0 {
                            self.diagnostics.error(*bracket_loc, "index expression is negative", "[]");
                            return None;
                        }
                        let i = val as usize;
                        if i >= vec_len {
                            self.diagnostics.error(*bracket_loc, "vector field selection out of range", "[]");
                            return None;
                        }
                        let target = match base_target {
                            LValueTarget::Slots(addr) => LValueTarget::Swizzle { addr, components: vec![i] },
                            LValueTarget::MatrixCol { addr, dim, col_static, col_slot, components: None, elem_idx_slot: None } => {
                                LValueTarget::MatrixCol { addr, dim, col_static, col_slot, components: Some(vec![i]), elem_idx_slot: None }
                            }
                            LValueTarget::Swizzle { addr, components: prev } => {
                                LValueTarget::Swizzle { addr, components: vec![prev[i]] }
                            }
                            _ => {
                                self.diagnostics.error(*bracket_loc, "unsupported nested dynamic l-value", "[]");
                                return None;
                            }
                        };
                        return Some((target, info));
                    }
                    if let Some((vname, vloc)) = idx.non_const_var {
                        self.diagnostics.error(vloc, "Index expression can only contain const or loop symbols", vname);
                        return None;
                    }
                    let target = match base_target {
                        LValueTarget::Slots(addr) => LValueTarget::VectorElem { addr, len: vec_len, idx_slot: idx.slot },
                        LValueTarget::MatrixCol { addr, dim, col_static, col_slot, components: None, elem_idx_slot: None } => {
                            LValueTarget::MatrixCol { addr, dim, col_static, col_slot, components: None, elem_idx_slot: Some(idx.slot) }
                        }
                        _ => {
                            self.diagnostics.error(*bracket_loc, "unsupported nested dynamic l-value", "[]");
                            return None;
                        }
                    };
                    return Some((target, info));
                }
                self.diagnostics.error(*bracket_loc, "left of '[' is not of type array, matrix, or vector", "[]");
                None
            }
            ExprKind::Ternary { cond, yes, no, .. } => {
                let c = self.compile_expr(cond, code)?;
                if c.ty == BaseType::Bool
                    && c.array_len.is_none()
                    && let Some(b) = c.const_val.and_then(ConstVal::as_bool)
                {
                    let chosen = if b { yes } else { no };
                    return self.resolve_lvalue_inner(chosen, op_loc, op_tok, is_loop_idx, code);
                }
                self.diagnostics.error(op_loc, "l-value required", op_tok);
                None
            }
            ExprKind::Call { .. } => {
                self.diagnostics.error(op_loc, "l-value required", op_tok);
                None
            }
            _ => {
                let mut dummy = Vec::new();
                let is_const_expr = self.compile_expr(expr, &mut dummy).is_some_and(|v| v.is_const);
                if is_const_expr {
                    self.diagnostics.error(op_loc, "l-value required (can't modify a const)", op_tok);
                } else {
                    self.diagnostics.error(op_loc, " l-value required", op_tok);
                }
                None
            }
        }
    }

    fn load_lvalue_slot(&mut self, addr: &SlotRef, code: &mut Vec<Op>) -> Option<usize> {
        if addr.terms.is_empty() && addr.base < self.stage.values.len() {
            Some(addr.base)
        } else {
            let tmp = self.alloc()?;
            code.push(Op::LoadSlots { dst: tmp, base: addr.base, terms: addr.terms.clone(), count: 1 });
            Some(tmp)
        }
    }

    fn prepare_lvalue_slot(&mut self, addr: &SlotRef, code: &mut Vec<Op>) -> Option<(usize, Option<SlotRef>)> {
        if addr.terms.is_empty() && addr.base < self.stage.values.len() {
            Some((addr.base, None))
        } else {
            let tmp = self.alloc()?;
            code.push(Op::LoadSlots { dst: tmp, base: addr.base, terms: addr.terms.clone(), count: 1 });
            Some((tmp, Some(addr.clone())))
        }
    }

    fn read_lvalue(&mut self, target: &LValueTarget, ty: BaseType, code: &mut Vec<Op>) -> Option<usize> {
        Some(match target {
            LValueTarget::Slots(addr) => {
                let count = addr.slot_count.max(1);
                if addr.terms.is_empty()
                    && addr.base.checked_add(count).is_some_and(|end| end <= self.stage.values.len())
                {
                    addr.base
                } else {
                    let dst = self.alloc_slots(count)?;
                    code.push(Op::LoadSlots { dst, base: addr.base, terms: addr.terms.clone(), count });
                    dst
                }
            }
            LValueTarget::Swizzle { addr, components } => {
                let src = self.load_lvalue_slot(addr, code)?;
                let comps = components.clone();
                let work = comps.len();
                let dst = self.alloc()?;
                let op = if is_float_type(ty) {
                    Op::SetFloat(dst, Box::new(move |v, _| lanes(comps.len(), |i| v[src][comps[i]])), SetCost::fixed(work))
                } else {
                    Op::Set(dst, Box::new(move |v, _| lanes(comps.len(), |i| v[src][comps[i]])), SetCost::fixed(work))
                };
                code.push(op);
                dst
            }
            LValueTarget::MatrixCol { addr, dim, col_static, col_slot, components, elem_idx_slot } => {
                let src = self.load_lvalue_slot(addr, code)?;
                let (dim, col_static, col_slot, elem_idx_slot) = (*dim, *col_static, *col_slot, *elem_idx_slot);
                let comps = components.clone();
                let work = if let Some(ref c) = comps {
                    c.len()
                } else if elem_idx_slot.is_some() {
                    1
                } else {
                    dim
                };
                let dst = self.alloc()?;
                let eval = Box::new(move |v: &[Value], _: &super::Units| {
                    let col = col_static.unwrap_or_else(|| {
                        lane_to_i32(v[col_slot.unwrap()][0]).clamp(0, (dim - 1) as i32) as usize
                    });
                    if let Some(ref c) = comps {
                        lanes(c.len(), |i| v[src][col * dim + c[i]])
                    } else if let Some(ei) = elem_idx_slot {
                        let r = lane_to_i32(v[ei][0]).clamp(0, (dim - 1) as i32) as usize;
                        lanes(1, |_| v[src][col * dim + r])
                    } else {
                        lanes(dim, |i| v[src][col * dim + i])
                    }
                });
                let op = if is_float_type(ty) {
                    Op::SetFloat(dst, eval, SetCost::fixed(work))
                } else {
                    Op::Set(dst, eval, SetCost::fixed(work))
                };
                code.push(op);
                dst
            }
            LValueTarget::VectorElem { addr, len, idx_slot } => {
                let src = self.load_lvalue_slot(addr, code)?;
                let (len, idx_slot) = (*len, *idx_slot);
                let dst = self.alloc()?;
                let eval = Box::new(move |v: &[Value], _: &super::Units| {
                    let i = lane_to_i32(v[idx_slot][0]).clamp(0, (len - 1) as i32) as usize;
                    lanes(1, |_| v[src][i])
                });
                let op = if is_float_type(ty) {
                    Op::SetFloat(dst, eval, SetCost::fixed(1))
                } else {
                    Op::Set(dst, eval, SetCost::fixed(1))
                };
                code.push(op);
                dst
            }
            LValueTarget::Dummy => 0,
        })
    }

    fn write_lvalue(&mut self, target: &LValueTarget, ty: BaseType, src_slot: usize, code: &mut Vec<Op>) -> Option<()> {
        self.invalidate_target_consts(target);
        match target {
            LValueTarget::Slots(addr) => {
                let count = addr.slot_count.max(1);
                if addr.terms.is_empty() {
                    code.push(Op::Copy { dst: addr.base, src: src_slot, count });
                } else {
                    code.push(Op::StoreSlots { base: addr.base, terms: addr.terms.clone(), src: src_slot, count });
                }
            }
            LValueTarget::Dummy => {}
            LValueTarget::Swizzle { addr, components } => {
                let (slot, back) = self.prepare_lvalue_slot(addr, code)?;
                let comps = components.clone();
                let work = 1usize.saturating_add(comps.len());
                let eval = Box::new(move |v: &[Value], _: &super::Units| {
                    let mut out = v[slot];
                    for (src_i, &dst_i) in comps.iter().enumerate() {
                        out[dst_i] = v[src_slot][src_i];
                    }
                    out
                });
                let op = if is_float_type(ty) {
                    Op::SetFloat(slot, eval, SetCost::fixed(work))
                } else {
                    Op::Set(slot, eval, SetCost::fixed(work))
                };
                code.push(op);
                if let Some(addr) = back {
                    code.push(Op::StoreSlots { base: addr.base, terms: addr.terms, src: slot, count: 1 });
                }
            }
            LValueTarget::MatrixCol { addr, dim, col_static, col_slot, components, elem_idx_slot } => {
                let (slot, back) = self.prepare_lvalue_slot(addr, code)?;
                let (dim, col_static, col_slot, elem_idx_slot) = (*dim, *col_static, *col_slot, *elem_idx_slot);
                let comps = components.clone();
                let work = 1usize.saturating_add(if let Some(ref c) = comps {
                    c.len()
                } else if elem_idx_slot.is_some() {
                    1
                } else {
                    dim
                });
                let eval = Box::new(move |v: &[Value], _: &super::Units| {
                    let mut out = v[slot];
                    let col = col_static.unwrap_or_else(|| {
                        lane_to_i32(v[col_slot.unwrap()][0]).clamp(0, (dim - 1) as i32) as usize
                    });
                    if let Some(ref c) = comps {
                        for (src_i, &dst_i) in c.iter().enumerate() {
                            out[col * dim + dst_i] = v[src_slot][src_i];
                        }
                    } else if let Some(ei) = elem_idx_slot {
                        let r = lane_to_i32(v[ei][0]).clamp(0, (dim - 1) as i32) as usize;
                        out[col * dim + r] = v[src_slot][0];
                    } else {
                        for i in 0..dim {
                            out[col * dim + i] = v[src_slot][i];
                        }
                    }
                    out
                });
                let op = if is_float_type(ty) {
                    Op::SetFloat(slot, eval, SetCost::fixed(work))
                } else {
                    Op::Set(slot, eval, SetCost::fixed(work))
                };
                code.push(op);
                if let Some(addr) = back {
                    code.push(Op::StoreSlots { base: addr.base, terms: addr.terms, src: slot, count: 1 });
                }
            }
            LValueTarget::VectorElem { addr, len, idx_slot } => {
                let (slot, back) = self.prepare_lvalue_slot(addr, code)?;
                let (len, idx_slot) = (*len, *idx_slot);
                let eval = Box::new(move |v: &[Value], _: &super::Units| {
                    let mut out = v[slot];
                    let i = lane_to_i32(v[idx_slot][0]).clamp(0, (len - 1) as i32) as usize;
                    out[i] = v[src_slot][0];
                    out
                });
                let op = if is_float_type(ty) {
                    Op::SetFloat(slot, eval, SetCost::fixed(2))
                } else {
                    Op::Set(slot, eval, SetCost::fixed(2))
                };
                code.push(op);
                if let Some(addr) = back {
                    code.push(Op::StoreSlots { base: addr.base, terms: addr.terms, src: slot, count: 1 });
                }
            }
        }
        Some(())
    }
}

const MAX_FLOAT_LOOP_ITERATIONS: usize = 4096;

fn modular_inverse_power_of_two(odd: u64, modulus: u64) -> u64 {
    let mut inverse = 1u64;
    for _ in 0..6 {
        inverse = inverse.wrapping_mul(2u64.wrapping_sub(odd.wrapping_mul(inverse)));
    }
    inverse & (modulus - 1)
}

fn loop_iterations(ty: BaseType, init: ConstVal, op: BinaryOp, bound: ConstVal, delta_int: i32, delta_float: f32, float_seam: bool) -> Result<Option<usize>, ()> {
    if ty == BaseType::Int {
        let start = init.as_int().ok_or(())?;
        let limit = bound.as_int().ok_or(())?;
        let condition = |cur: i32| match op {
            BinaryOp::Lt => cur < limit,
            BinaryOp::Le => cur <= limit,
            BinaryOp::Gt => cur > limit,
            BinaryOp::Ge => cur >= limit,
            BinaryOp::Eq => cur == limit,
            BinaryOp::Ne => cur != limit,
            _ => false,
        };
        if !condition(start) {
            return Ok(Some(0));
        }
        return Ok(match op {
            BinaryOp::Eq => (delta_int != 0).then_some(1),
            BinaryOp::Ne => {
                if delta_int == 0 {
                    return Ok(None);
                }
                let modulus = 1u64 << 32;
                let diff = (i64::from(limit) - i64::from(start)).rem_euclid(modulus as i64) as u64;
                let step = u64::from(delta_int as u32);
                let shift = step.trailing_zeros();
                let gcd = 1u64 << shift;
                if diff % gcd != 0 {
                    return Ok(None);
                }
                let reduced_mod = modulus >> shift;
                let reduced_step = step >> shift;
                let reduced_diff = diff >> shift;
                let inverse = modular_inverse_power_of_two(reduced_step, reduced_mod);
                let mut count = (reduced_diff.wrapping_mul(inverse)) & (reduced_mod - 1);
                if count == 0 {
                    count = reduced_mod;
                }
                usize::try_from(count).ok()
            }
            BinaryOp::Lt | BinaryOp::Le | BinaryOp::Gt | BinaryOp::Ge => {
                let (a, b, d) = (i128::from(start), i128::from(limit), i128::from(delta_int));
                let count = match op {
                    BinaryOp::Lt if delta_int > 0 => ((b - a - 1) / d + 1) as u128,
                    BinaryOp::Le if delta_int > 0 => ((b - a) / d + 1) as u128,
                    BinaryOp::Gt if delta_int < 0 => ((a - b - 1) / (-d) + 1) as u128,
                    BinaryOp::Ge if delta_int < 0 => ((a - b) / (-d) + 1) as u128,
                    _ => return Ok(None),
                };
                usize::try_from(count).ok()
            }
            _ => None,
        });
    }
    let (ConstVal::Float(init, _), ConstVal::Float(bound, _)) = (init, bound) else { return Ok(None) };
    let mut cur = init[0];
    let limit = bound[0];
    let step = delta_float;
    if !cur.is_finite() || !limit.is_finite() || !step.is_finite() || step == 0.0 {
        return Ok(None);
    }
    if float_seam && (cur.is_subnormal() || limit.is_subnormal() || step.is_subnormal()) {
        return Err(());
    }
    let condition = |cur: f32| match op {
        BinaryOp::Lt => cur < limit,
        BinaryOp::Le => cur <= limit,
        BinaryOp::Gt => cur > limit,
        BinaryOp::Ge => cur >= limit,
        BinaryOp::Eq => cur == limit,
        BinaryOp::Ne => cur != limit,
        _ => false,
    };
    if !condition(cur) {
        return Ok(Some(0));
    }
    for count in 0..MAX_FLOAT_LOOP_ITERATIONS {
        cur += step;
        if float_seam && cur.is_subnormal() {
            return Err(());
        }
        if !condition(cur) {
            return Ok(Some(count + 1));
        }
    }
    Ok(None)
}

fn collect_struct_leaf_slots(
    ty: BaseType,
    array_len: Option<usize>,
    base_offset: usize,
    structs: &[StructDef],
    out: &mut Vec<(usize, BaseType)>,
) -> Option<()> {
    let count = array_len.unwrap_or(1);
    let elem_slots = checked_slot_count(ty, None, structs)?;
    for idx in 0..count {
        let elem_off = base_offset.checked_add(idx.checked_mul(elem_slots)?)?;
        match ty {
            BaseType::Struct(sid) => {
                let mut foff = elem_off;
                for f in &structs[sid].fields {
                    collect_struct_leaf_slots(f.ty, f.array_len, foff, structs, out)?;
                    foff = foff.checked_add(checked_slot_count(f.ty, f.array_len, structs)?)?;
                }
            }
            _ => out.push((elem_off, ty)),
        }
    }
    Some(())
}

fn convert_lane(raw: f32, src: BaseType, dst: BaseType) -> f32 {
    if src == dst {
        return raw;
    }
    match (src, dst) {
        (BaseType::Int, BaseType::Float) => lane_to_i32(raw) as f32,
        (BaseType::Int, BaseType::Bool) => if lane_to_i32(raw) != 0 { 1. } else { 0. },
        (BaseType::Float, BaseType::Int) => i32_to_lane(raw.trunc() as i32),
        (BaseType::Float, BaseType::Bool) => if raw != 0. { 1. } else { 0. },
        (BaseType::Bool, BaseType::Float) => if raw != 0. { 1. } else { 0. },
        (BaseType::Bool, BaseType::Int) => i32_to_lane(if raw != 0. { 1 } else { 0 }),
        _ => raw,
    }
}

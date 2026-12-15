use super::super::essl::preprocess::{Kind, Token, integer_value};
use super::{Bool, ConstVal, Expr, Int, Matrix, Op, Parser, Storage, Vector, Void, lanes};
use std::sync::Arc;

pub(super) struct Function<'a> {
    params: Vec<Expr<'a>>,
    result: Expr<'a>,
    code: Arc<[Op]>,
    cost: usize,
    used_globals: Vec<String>,
}

impl<'a> Parser<'a> {
    pub(super) fn function(&mut self) -> Option<()> {
        let explicit_ret = self.precision();
        let result_type = self.next_token()?;
        let ty = if result_type.text == "void" { Void } else { self.parse_type(&result_type.text)? };
        let result_prec = self.resolve_precision(result_type, ty, explicit_ret)?;
        let function = self.next_token()?;
        self.check_name(function)?;
        let name = function.text.as_str();
        if name == "main" || self.functions.len() >= 32 { return None; }
        let globals = self.stage.vars.clone();
        let saved_used = std::mem::take(&mut self.stage.used_globals);
        let start = self.stage.code.len();
        let budget = self.budget;
        self.expect("(")?;
        let mut params = Vec::new();
        if !self.eat(")") {
            loop {
                self.eat("in");
                let explicit = self.precision();
                let token = self.next_token()?;
                let param = self.parse_type(&token.text)?;
                let param_prec = self.resolve_precision(token, param, explicit)?;
                let id = self.declare_named(Storage::Local, param, param_prec)?;
                let slot = self.alloc();
                self.stage.vars.get_mut(id)?.slot = Some(slot);
                params.push(Expr {
                    ty: param,
                    slot,
                    precision: param_prec,
                    is_const: false,
                    is_uniform: false,
                    const_val: None,
                    loop_val: None,
                    var: None,
                    non_const_var: None,
                    cmp_lhs: None,
                });
                if self.eat(")") { break; }
                self.expect(",")?;
            }
        }
        self.expect("{")?;
        let result = if ty == Void {
            while !self.eat("}") {
                if self.eat("return") {
                    self.expect(";")?;
                } else {
                    self.statement(0)?;
                }
            }
            Expr {
                ty: Void,
                slot: 0,
                precision: None,
                is_const: false,
                is_uniform: false,
                const_val: None,
                loop_val: None,
                var: None,
                non_const_var: None,
                cmp_lhs: None,
            }
        } else {
            let return_loc = loop {
                if let Some(tok) = self.peek() && tok.text == "return" {
                    let loc = tok.loc;
                    self.next_token()?;
                    break loc;
                }
                self.statement(0)?;
            };
            let mut result = self.expression(0, 0)?;
            if result.ty != ty {
                self.diagnostics.error(return_loc, "function return is not matching type:", "return");
                return None;
            }
            result.precision = result_prec;
            result.is_const = false;
            self.expect(";")?;
            self.expect("}")?;
            result
        };
        let code = self.stage.code.split_off(start).into();
        let used_globals = std::mem::replace(&mut self.stage.used_globals, saved_used).into_iter().collect();
        self.stage.vars = globals;
        self.functions.insert(name, Function { params, result, code, cost: budget-self.budget, used_globals });
        Some(())
    }

    pub(super) fn invoke(&mut self, name: &str, args: &[Expr<'a>]) -> Option<Expr<'a>> {
        let function = self.functions.get(name)?;
        if function.params.len() != args.len() { return None; }
        self.budget = self.budget.checked_sub(function.cost)?;
        for (param, &arg) in function.params.iter().zip(args) {
            if param.ty != arg.ty { return None; }
            self.stage.code.push(Op::Set(param.slot, Box::new(move |v, _| v[arg.slot])));
        }
        self.stage.used_globals.extend(function.used_globals.iter().cloned());
        self.stage.code.push(Op::Call(function.code.clone()));
        let result = function.result;
        if result.ty == Void {
            return Some(result);
        }
        let mut out = self.emit(result.ty, move |v, _| v[result.slot]);
        out.precision = result.precision;
        Some(out)
    }

    pub(super) fn compare(&mut self, op_token: &Token, a: Expr<'a>, b: Expr<'a>) -> Option<Expr<'a>> {
        let op = op_token.text.as_str();
        if a.ty != b.ty {
            self.binary_type_error(op_token, a, b);
            return None;
        }
        let predicate: fn(f32, f32) -> bool = match (op, a.ty) {
            ("&&", Bool) => |x,y| x != 0. && y != 0.,
            ("||", Bool) => |x,y| x != 0. || y != 0.,
            ("==", Bool | Int | Vector(1)) => |x,y| x == y,
            ("!=", Bool | Int | Vector(1)) => |x,y| x != y,
            ("<", Int | Vector(1)) => |x,y| x < y,
            ("<=", Int | Vector(1)) => |x,y| x <= y,
            (">", Int | Vector(1)) => |x,y| x > y,
            (">=", Int | Vector(1)) => |x,y| x >= y,
            _ => {
                self.binary_type_error(op_token, a, b);
                return None;
            }
        };
        let mut out = self.emit(Bool, move |v, _| lanes(1, |_| {
            if predicate(v[a.slot][0], v[b.slot][0]) { 1. } else { 0. }
        }));
        out.is_const = a.is_const && b.is_const;
        out.non_const_var = a.non_const_var.or(b.non_const_var);
        out.const_val = match (op, a.const_val, b.const_val) {
            ("&&", Some(ConstVal::Bool(x)), Some(ConstVal::Bool(y))) => Some(ConstVal::Bool(x && y)),
            ("||", Some(ConstVal::Bool(x)), Some(ConstVal::Bool(y))) => Some(ConstVal::Bool(x || y)),
            ("==", Some(ConstVal::Bool(x)), Some(ConstVal::Bool(y))) => Some(ConstVal::Bool(x == y)),
            ("!=", Some(ConstVal::Bool(x)), Some(ConstVal::Bool(y))) => Some(ConstVal::Bool(x != y)),
            ("==", Some(ConstVal::Int(x)), Some(ConstVal::Int(y))) => Some(ConstVal::Bool(x == y)),
            ("!=", Some(ConstVal::Int(x)), Some(ConstVal::Int(y))) => Some(ConstVal::Bool(x != y)),
            ("<", Some(ConstVal::Int(x)), Some(ConstVal::Int(y))) => Some(ConstVal::Bool(x < y)),
            ("<=", Some(ConstVal::Int(x)), Some(ConstVal::Int(y))) => Some(ConstVal::Bool(x <= y)),
            (">", Some(ConstVal::Int(x)), Some(ConstVal::Int(y))) => Some(ConstVal::Bool(x > y)),
            (">=", Some(ConstVal::Int(x)), Some(ConstVal::Int(y))) => Some(ConstVal::Bool(x >= y)),
            ("==", Some(ConstVal::Float(x)), Some(ConstVal::Float(y))) => Some(ConstVal::Bool(x == y)),
            ("!=", Some(ConstVal::Float(x)), Some(ConstVal::Float(y))) => Some(ConstVal::Bool(x != y)),
            ("<", Some(ConstVal::Float(x)), Some(ConstVal::Float(y))) => Some(ConstVal::Bool(x < y)),
            ("<=", Some(ConstVal::Float(x)), Some(ConstVal::Float(y))) => Some(ConstVal::Bool(x <= y)),
            (">", Some(ConstVal::Float(x)), Some(ConstVal::Float(y))) => Some(ConstVal::Bool(x > y)),
            (">=", Some(ConstVal::Float(x)), Some(ConstVal::Float(y))) => Some(ConstVal::Bool(x >= y)),
            _ => None,
        };
        if !matches!(op, "&&" | "||") {
            out.cmp_lhs = a.var;
        }
        Some(out)
    }

    pub(super) fn element(&mut self, name: &str) -> Option<Option<usize>> {
        let var = self.stage.vars.get(name)?;
        let size = if !var.elements.is_empty() {
            var.elements.len()
        } else if let Some(len) = var.array_len {
            len
        } else if let Matrix(n) = var.ty && self.peek().is_some_and(|t| t.text == "[") {
            n
        } else {
            return Some(None);
        };
        let bracket = self.next_token()?;
        if bracket.text != "[" {
            self.diagnostics.error(bracket.loc, "syntax error", &bracket.text);
            return None;
        }
        let idx = self.expression(0, 0)?;
        self.expect("]")?;
        if idx.ty != Int {
            self.diagnostics.error(bracket.loc, "integer expression required", "[]");
            return None;
        }
        if let Some((vname, vloc)) = idx.non_const_var {
            self.diagnostics.error(vloc, "Index expression can only contain const or loop symbols", vname);
            return None;
        }
        if let Some(ConstVal::Int(val)) = idx.const_val {
            if val < 0 {
                self.diagnostics.error(bracket.loc, "index expression is negative", "[]");
                return None;
            }
            let i = usize::try_from(val).ok()?;
            if i >= size {
                self.diagnostics.error(bracket.loc, "array index out of range", "[]");
                return None;
            }
            return Some(Some(i));
        }
        let Some(raw) = idx.loop_val else {
            self.diagnostics.error(bracket.loc, "Index expression can only contain const or loop symbols", "[]");
            return None;
        };
        let clamped = raw.clamp(0, (size - 1) as i32) as usize;
        Some(Some(clamped))
    }

    pub(super) fn statement(&mut self, depth: usize) -> Option<()> {
        if depth > 32 { return None; }
        self.budget = self.budget.checked_sub(1)?;
        if self.eat("{") {
            let outer = self.stage.vars.clone();
            while !self.eat("}") { self.statement(depth+1)?; }
            self.stage.vars.retain(|name, _| outer.contains_key(name));
            return Some(());
        }
        if self.eat("if") { return self.branch(depth+1); }
        if self.eat("for") { return self.for_loop(depth+1); }
        if self.peek().is_some_and(|t| t.text == "while") {
            let tok = self.next_token()?;
            self.diagnostics.error(tok.loc, "This type of loop is not allowed", "while");
            self.diagnostics.error(tok.loc, "Missing init declaration", "for");
            self.expect("(")?;
            let cond = self.expression(0, 0)?;
            self.expect(")")?;
            if let Some((lhs_name, lhs_loc)) = cond.cmp_lhs {
                self.diagnostics.error(lhs_loc, "Expected loop index", lhs_name);
            } else {
                self.diagnostics.error(tok.loc, "Invalid condition", "for");
                if cond.const_val == Some(ConstVal::Bool(true)) {
                    self.diagnostics.error(tok.loc, "Infinite loop detected in the shader", "");
                }
            }
            return None;
        }
        if self.peek().is_some_and(|t| t.text == "do") {
            let tok = self.next_token()?;
            self.diagnostics.error(tok.loc, "This type of loop is not allowed", "do");
            return None;
        }
        if self.peek().is_some_and(|t| t.text == "discard") {
            let tok = self.next_token()?;
            if self.vertex {
                self.diagnostics.error(tok.loc, "discard supported in fragment shaders only", "discard");
                return None;
            }
            self.stage.code.push(Op::Discard);
            return self.expect(";");
        }
        if self.eat(";") { return Some(()); }
        if self.peek().is_some_and(|t| t.text == "invariant") {
            let tok = self.next_token()?;
            self.diagnostics.error(tok.loc, "only allowed at global scope", "invariant");
            self.diagnostics.error(tok.loc, "Cannot be qualified as invariant.", "invariant");
            return None;
        }
        let saved_rest = self.rest;
        let explicit = self.precision();
        let first = self.next_token()?;
        let (name, name_loc, is_init) = if let Some(ty) = self.parse_type(&first.text) {
            if ty.is_sampler() {
                self.diagnostics.error(first.loc, &format!("{}s must be uniform", first.text), &first.text);
                return None;
            }
            let prec = self.resolve_precision(first, ty, explicit)?;
            let name_loc = self.peek().unwrap_or(self.eof).loc;
            let name = self.declare_named(Storage::Local, ty, prec)?;
            if self.eat("[") {
                let size = self.next()?.parse::<usize>().ok()?;
                if !(1..=256).contains(&size) { return None; }
                self.budget = self.budget.checked_sub(size)?;
                self.stage.vars.get_mut(name)?.elements.resize(size, None);
                self.expect("]")?;
                return self.expect(";");
            }
            if self.eat(";") { return Some(()); }
            (name, name_loc, true)
        } else {
            let is_assign = self.stage.vars.contains_key(&first.text) && {
                let after_ident = self.rest;
                let mut probe = after_ident;
                if probe.first().is_some_and(|t| t.text == "[") {
                    let mut depth = 0usize;
                    while let Some((head, tail)) = probe.split_first() {
                        probe = tail;
                        if head.text == "[" { depth += 1; }
                        else if head.text == "]" {
                            depth -= 1;
                            if depth == 0 { break; }
                        }
                    }
                }
                probe.first().is_some_and(|t| matches!(t.text.as_str(), "=" | "+=" | "-=" | "*=" | "/="))
            };
            if !is_assign && explicit.is_none() {
                self.rest = saved_rest;
                self.expression(0, 0)?;
                return self.expect(";");
            }
            (&first.text[..], first.loc, false)
        };
        if !self.stage.vars.contains_key(name) {
            let reason = if first.kind == Kind::Identifier {
                "undeclared identifier"
            } else {
                "syntax error"
            };
            self.diagnostics.error(name_loc, reason, name);
            return None;
        }
        let element = self.element(name)?;
        let op_token = self.next_token()?;
        let op = op_token.text.as_str();
        let mut rhs = self.expression(0, 0)?;
        let var = self.stage.vars.get(name)?;
        match var.storage {
            Storage::Index => {
                self.diagnostics.error(name_loc, "Loop index cannot be statically assigned to within the body of the loop", name);
                return None;
            }
            Storage::FragCoord => {
                self.diagnostics.error(op_token.loc, "l-value required (can't modify gl_FragCoord \"gl_FragCoord\")", "assign");
                return None;
            }
            Storage::Uniform => {
                self.diagnostics.error(op_token.loc, &format!("l-value required (can't modify a uniform \"{name}\")"), "assign");
                if var.ty.is_sampler() {
                    let lhs_ty = var.angle_type();
                    self.diagnostics.error(op_token.loc, "Invalid operation for variables with an opaque type", "=");
                    self.diagnostics.error(op_token.loc, &format!("cannot convert from '{}' to '{lhs_ty}'", rhs.angle_type()), "assign");
                }
                return None;
            }
            Storage::Attribute => {
                self.diagnostics.error(op_token.loc, &format!("l-value required (can't modify an attribute \"{name}\")"), "assign");
                return None;
            }
            Storage::Varying if !self.vertex => {
                self.diagnostics.error(op_token.loc, &format!("l-value required (can't modify a varying \"{name}\")"), "assign");
                return None;
            }
            Storage::Output | Storage::Local | Storage::Varying => {}
        }
        if op != "=" {
            if !matches!(op, "+=" | "-=" | "*=" | "/=") { return None; }
            let var_ty = var.ty;
            let var_prec = var.precision;
            let var_angle = var.angle_type();
            let compatible = var_ty == rhs.ty
                || (matches!(var_ty, Vector(_) | Matrix(_)) && rhs.ty == Vector(1))
                || (op == "*=" && matches!((var_ty, rhs.ty), (Vector(n), Matrix(m)) if n == m));
            if !compatible {
                if rhs.ty.len() != var_ty.len() {
                    self.diagnostics.error(op_token.loc, "dimension mismatch", "=");
                }
                self.diagnostics.error(op_token.loc, &format!("cannot convert from '{}' to '{var_angle}'", rhs.angle_type()), "assign");
                return None;
            }
            let slot = match element {
                Some(i) if !var.elements.is_empty() => var.elements[i]?,
                _ => var.slot?,
            };
            rhs = self.binary(op_token, Expr {
                ty: var_ty,
                slot,
                precision: var_prec,
                is_const: false,
                is_uniform: false,
                const_val: None,
                loop_val: None,
                var: None,
                non_const_var: None,
                cmp_lhs: None,
            }, rhs)?;
        }
        let var = self.stage.vars.get_mut(name)?;
        if rhs.ty != var.ty {
            let target_ty = var.angle_type();
            let target_len = var.ty.len();
            if rhs.ty.len() != target_len {
                self.diagnostics.error(op_token.loc, "dimension mismatch", "=");
            }
            let tok = if is_init { "=" } else { "assign" };
            self.diagnostics.error(op_token.loc, &format!("cannot convert from '{}' to '{target_ty}'", rhs.angle_type()), tok);
            return None;
        }
        self.mark_used(name);
        let var = self.stage.vars.get_mut(name)?;
        match element {
            Some(i) if !var.elements.is_empty() => var.elements[i] = Some(rhs.slot),
            _ => var.slot = Some(rhs.slot),
        }
        self.expect(";")
    }

    fn branch(&mut self, depth: usize) -> Option<()> {
        self.expect("(")?;
        let condition = self.expression(0, 0)?;
        let close = self.peek().unwrap_or(self.eof).loc;
        self.expect(")")?;
        if condition.ty != Bool {
            self.diagnostics.error(close, "boolean expression expected", "");
            self.diagnostics.error(close, "boolean expression expected", "");
            return None;
        }
        let start = self.stage.code.len();
        let outer = self.stage.vars.clone();
        let used_before = self.stage.used_globals.clone();
        self.statement(depth)?;
        let yes = self.stage.code.split_off(start);
        let then_vars = std::mem::replace(&mut self.stage.vars, outer.clone());
        let then_used = std::mem::replace(&mut self.stage.used_globals, used_before.clone());
        if self.eat("else") { self.statement(depth)?; }
        let no = self.stage.code.split_off(start);
        let else_vars = std::mem::replace(&mut self.stage.vars, outer);
        let else_used = std::mem::replace(&mut self.stage.used_globals, used_before);
        match condition.const_val {
            Some(ConstVal::Bool(false)) => {
                for name in then_used {
                    if self.stage.vars.get(&name).is_some_and(|v| v.storage == Storage::Varying) {
                        self.stage.used_globals.insert(name);
                    }
                }
                self.stage.used_globals.extend(else_used);
            }
            Some(ConstVal::Bool(true)) => {
                self.stage.used_globals.extend(then_used);
                for name in else_used {
                    if self.stage.vars.get(&name).is_some_and(|v| v.storage == Storage::Varying) {
                        self.stage.used_globals.insert(name);
                    }
                }
            }
            _ => {
                self.stage.used_globals.extend(then_used);
                self.stage.used_globals.extend(else_used);
            }
        }
        self.stage.code.push(Op::Branch(condition.slot, yes, no));
        for (name, var) in &then_vars {
            let Some(other) = else_vars.get(name) else { continue };
            if !self.stage.vars.contains_key(name) { continue; }
            let mut merge = |a: Option<usize>, b: Option<usize>| {
                if a == b { return a; }
                let (a, b) = (a?, b?);
                Some(self.emit(var.ty, move |v, _| {
                    v[if v[condition.slot][0] != 0. { a } else { b }]
                }).slot)
            };
            let slot = merge(var.slot, other.slot);
            let elements = var.elements.iter().zip(&other.elements).map(|(&a,&b)| merge(a,b)).collect();
            let target = self.stage.vars.get_mut(name)?;
            target.slot = slot;
            target.elements = elements;
        }
        Some(())
    }

    fn integer(&mut self) -> Option<i32> {
        let sign = if self.eat("-") { -1 } else { 1 };
        let token = self.next_token()?;
        let value = integer_value(&token.text).and_then(|v| i32::try_from(v).ok())?;
        value.checked_mul(sign)
    }

    fn for_loop(&mut self, depth: usize) -> Option<()> {
        self.expect("(")?;
        self.expect("int")?;
        let name_loc = self.peek().unwrap_or(self.eof).loc;
        let name = self.declare_named(Storage::Index, Int, Some(self.default_int_precision))?;
        self.expect("=")?;
        let Some(mut i) = self.integer() else {
            self.diagnostics.error(name_loc, "Loop index cannot be initialized with non-constant expression", name);
            self.diagnostics.error(name_loc, "Expected loop index", name);
            self.diagnostics.error(name_loc, "Expected loop index", name);
            return None;
        };
        self.expect(";")?;
        self.expect(name)?;
        let comparison = self.next()?;
        let Some(end) = self.integer() else {
            self.diagnostics.error(name_loc, "Loop index cannot be compared with non-constant expression", name);
            return None;
        };
        self.expect(";")?;
        self.expect(name)?;
        let step_op = self.next_token()?;
        let step = match step_op.text.as_str() {
            "++" => 1,
            "--" => -1,
            "+=" => match self.integer() {
                Some(v) => v,
                None => {
                    self.diagnostics.error(name_loc, "Loop index cannot be modified by non-constant expression", name);
                    return None;
                }
            },
            "-=" => match self.integer().and_then(i32::checked_neg) {
                Some(v) => v,
                None => {
                    self.diagnostics.error(name_loc, "Loop index cannot be modified by non-constant expression", name);
                    return None;
                }
            },
            "=" => {
                self.diagnostics.error(step_op.loc, "Invalid operator", "=");
                return None;
            }
            _ => return None,
        };
        self.expect(")")?;
        let body = self.rest;
        for iteration in 0..=256 {
            let active = match comparison {
                "<" => i < end, "<=" => i <= end, ">" => i > end, ">=" => i >= end,
                "==" => i == end, "!=" => i != end, _ => return None,
            };
            if !active && iteration > 0 { break; }
            if iteration == 256 { return None; }
            let start = self.stage.code.len();
            let saved = (!active).then(|| self.stage.vars.clone());
            let slot = self.alloc();
            self.stage.values[slot][0] = i as f32;
            self.stage.vars.get_mut(name)?.slot = Some(slot);
            self.rest = body;
            self.statement(depth)?;
            if let Some(vars) = saved {
                self.stage.vars = vars;
                self.stage.code.truncate(start);
                break;
            }
            i = i.checked_add(step)?;
        }
        self.stage.vars.remove(name);
        Some(())
    }
}

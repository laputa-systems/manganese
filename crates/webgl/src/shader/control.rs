use super::{Bool, Expr, Int, Op, Parser, Sampler, Storage, Type, Vector, lanes};
use std::sync::Arc;

pub(super) struct Function {
    params: Vec<Expr>,
    result: Expr,
    code: Arc<[Op]>,
    cost: usize,
}

impl<'a> Parser<'a> {
    pub(super) fn function(&mut self) -> Option<()> {
        let ty = Type::parse(self.next()?)?;
        let name = self.next()?;
        if name == "main" || name.starts_with("gl_") || self.functions.len() >= 32
            || self.functions.contains_key(name) || self.stage.vars.contains_key(name) { return None; }
        let globals = self.stage.vars.clone();
        let start = self.stage.code.len();
        let budget = self.budget;
        self.expect("(")?;
        let mut params = Vec::new();
        if !self.eat(")") {
            loop {
                self.eat("in");
                self.precision();
                let param = Type::parse(self.next()?)?;
                let id = self.next()?;
                self.declare(id, Storage::Local, param)?;
                let slot = self.alloc();
                self.stage.vars.get_mut(id)?.slot = Some(slot);
                params.push(Expr { ty: param, slot });
                if self.eat(")") { break; }
                self.expect(",")?;
            }
        }
        self.expect("{")?;
        while !self.eat("return") { self.statement(0)?; }
        let result = self.expression(0, 0)?;
        if result.ty != ty { return None; }
        self.expect(";")?;
        self.expect("}")?;
        let code = self.stage.code.split_off(start).into();
        self.stage.vars = globals;
        self.functions.insert(name, Function { params, result, code, cost: budget-self.budget });
        Some(())
    }

    pub(super) fn invoke(&mut self, name: &str, args: &[Expr]) -> Option<Expr> {
        let function = self.functions.get(name)?;
        if function.params.len() != args.len() { return None; }
        self.budget = self.budget.checked_sub(function.cost)?;
        for (param, &arg) in function.params.iter().zip(args) {
            if param.ty != arg.ty { return None; }
            self.stage.code.push(Op::Set(param.slot, Box::new(move |v, _| v[arg.slot])));
        }
        self.stage.code.push(Op::Call(function.code.clone()));
        let result = function.result;
        Some(self.emit(result.ty, move |v, _| v[result.slot]))
    }

    pub(super) fn compare(&mut self, op: &str, a: Expr, b: Expr) -> Option<Expr> {
        if a.ty != b.ty { return None; }
        let predicate: fn(f32, f32) -> bool = match (op, a.ty) {
            ("&&", Bool) => |x,y| x != 0. && y != 0.,
            ("||", Bool) => |x,y| x != 0. || y != 0.,
            ("==", Bool | Int | Vector(1)) => |x,y| x == y,
            ("!=", Bool | Int | Vector(1)) => |x,y| x != y,
            ("<", Int | Vector(1)) => |x,y| x < y,
            ("<=", Int | Vector(1)) => |x,y| x <= y,
            (">", Int | Vector(1)) => |x,y| x > y,
            (">=", Int | Vector(1)) => |x,y| x >= y,
            _ => return None,
        };
        Some(self.emit(Bool, move |v, _| lanes(1, |_| {
            if predicate(v[a.slot][0], v[b.slot][0]) { 1. } else { 0. }
        })))
    }

    pub(super) fn element(&mut self, name: &str) -> Option<Option<usize>> {
        let size = self.stage.vars.get(name)?.elements.len();
        if size == 0 { return Some(None); }
        self.expect("[")?;
        let index = self.next()?;
        let i = if let Some(var) = self.stage.vars.get(index) {
            if var.storage != Storage::Index { return None; }
            usize::try_from(self.stage.values[var.slot?][0] as i32).ok()?
        } else { index.parse().ok()? };
        self.expect("]")?;
        (i < size).then_some(Some(i))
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
        if self.eat("discard") {
            if self.vertex { return None; }
            self.stage.code.push(Op::Discard);
            return self.expect(";");
        }
        self.precision();
        let first = self.next()?;
        let name = if let Some(ty) = Type::parse(first) {
            if ty == Sampler { return None; }
            let name = self.next()?;
            self.declare(name, Storage::Local, ty)?;
            if self.eat("[") {
                let size = self.next()?.parse::<usize>().ok()?;
                if !(1..=256).contains(&size) { return None; }
                self.budget = self.budget.checked_sub(size)?;
                self.stage.vars.get_mut(name)?.elements.resize(size, None);
                self.expect("]")?;
                return self.expect(";");
            }
            if self.eat(";") { return Some(()); }
            name
        } else { first };
        let element = self.element(name)?;
        let op = self.next()?;
        let mut rhs = self.expression(0, 0)?;
        let var = self.stage.vars.get(name)?;
        if !matches!(var.storage, Storage::Output | Storage::Local)
            && !(self.vertex && var.storage == Storage::Varying) { return None; }
        if op != "=" {
            if !matches!(op, "+=" | "-=" | "*=" | "/=") { return None; }
            let slot = match element { Some(i) => var.elements[i]?, None => var.slot? };
            rhs = self.binary(op.chars().next()?, Expr { ty: var.ty, slot }, rhs)?;
        }
        let var = self.stage.vars.get_mut(name)?;
        if rhs.ty != var.ty { return None; }
        match element {
            Some(i) => var.elements[i] = Some(rhs.slot),
            None => var.slot = Some(rhs.slot),
        }
        self.expect(";")
    }

    fn branch(&mut self, depth: usize) -> Option<()> {
        self.expect("(")?;
        let condition = self.expression(0, 0)?;
        if condition.ty != Bool { return None; }
        self.expect(")")?;
        let start = self.stage.code.len();
        let outer = self.stage.vars.clone();
        self.statement(depth)?;
        let yes = self.stage.code.split_off(start);
        let then_vars = std::mem::replace(&mut self.stage.vars, outer.clone());
        if self.eat("else") { self.statement(depth)?; }
        let no = self.stage.code.split_off(start);
        let else_vars = std::mem::replace(&mut self.stage.vars, outer);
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
        self.next()?.parse::<i32>().ok()?.checked_mul(sign)
    }

    fn for_loop(&mut self, depth: usize) -> Option<()> {
        self.expect("(")?;
        self.expect("int")?;
        let name = self.next()?;
        self.declare(name, Storage::Index, Int)?;
        self.expect("=")?;
        let mut i = self.integer()?;
        self.expect(";")?;
        self.expect(name)?;
        let comparison = self.next()?;
        let end = self.integer()?;
        self.expect(";")?;
        self.expect(name)?;
        let step = match self.next()? {
            "++" => 1, "--" => -1,
            "+=" => self.integer()?, "-=" => self.integer()?.checked_neg()?,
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

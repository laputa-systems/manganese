use super::super::essl::diagnostics::{Diagnostics, Loc};
use super::super::essl::preprocess::{Kind, Token};
use super::ast::*;
use super::types::{BaseType, Precision};
use std::collections::HashMap;

const MAX_STMT_DEPTH: usize = 208;
const MAX_EXPR_DEPTH: usize = 256;
const MAX_PAREN_DEPTH: usize = 2048;

fn is_future_reserved(word: &str) -> bool {
    matches!(
        word,
        "asm" | "class" | "union" | "enum" | "typedef" | "template" | "this" | "packed"
        | "goto" | "switch" | "default" | "inline" | "noinline" | "volatile" | "public"
        | "static" | "extern" | "external" | "interface" | "flat" | "long" | "short"
        | "double" | "half" | "fixed" | "unsigned" | "superp" | "input" | "output"
        | "hvec2" | "hvec3" | "hvec4" | "dvec2" | "dvec3" | "dvec4" | "fvec2" | "fvec3" | "fvec4"
        | "sampler1D" | "sampler3D" | "sampler1DShadow" | "sampler2DShadow"
        | "sampler2DRect" | "sampler3DRect" | "sampler2DRectShadow"
        | "sizeof" | "cast" | "namespace" | "using"
    )
}

fn is_keyword(word: &str) -> bool {
    BaseType::parse_builtin(word).is_some()
        || matches!(
            word,
            "attribute" | "const" | "uniform" | "varying" | "break" | "continue" | "do"
            | "for" | "while" | "if" | "else" | "in" | "out" | "inout" | "true" | "false"
            | "lowp" | "mediump" | "highp" | "precision" | "invariant" | "discard"
            | "return" | "struct"
        )
}

pub(super) struct Parser<'a> {
    rest: &'a [Token],
    eof: &'a Token,
    diagnostics: &'a mut Diagnostics,
    type_scopes: Vec<HashMap<String, bool>>,
    essl3: bool,
}

impl<'a> Parser<'a> {
    pub(super) fn parse(tokens: &'a [Token], eof: &'a Token, diagnostics: &'a mut Diagnostics) -> Option<Vec<TopItem>> {
        Self::parse_mode(tokens, eof, diagnostics, false)
    }

    pub(super) fn parse_essl3(tokens: &'a [Token], eof: &'a Token, diagnostics: &'a mut Diagnostics) -> Option<Vec<TopItem>> {
        Self::parse_mode(tokens, eof, diagnostics, true)
    }

    fn parse_mode(
        tokens: &'a [Token],
        eof: &'a Token,
        diagnostics: &'a mut Diagnostics,
        essl3: bool,
    ) -> Option<Vec<TopItem>> {
        let mut p = Self {
            rest: tokens,
            eof,
            diagnostics,
            type_scopes: vec![HashMap::new()],
            essl3,
        };
        let mut items = Vec::new();
        while !p.rest.is_empty() {
            items.push(p.parse_top_item()?);
        }
        if items.is_empty() {
            return p.syntax();
        }
        Some(items)
    }

    fn peek(&self) -> Option<&'a Token> {
        self.rest.first()
    }

    fn peek_n(&self, n: usize) -> Option<&'a Token> {
        self.rest.get(n)
    }

    fn next_token(&mut self) -> Option<&'a Token> {
        match self.rest.split_off_first() {
            Some(tok) => Some(tok),
            None => self.syntax(),
        }
    }

    fn eat(&mut self, text: &str) -> bool {
        if self.peek().is_some_and(|t| t.text == text) {
            self.rest = &self.rest[1..];
            true
        } else {
            false
        }
    }

    fn expect(&mut self, text: &str) -> Option<&'a Token> {
        if self.peek().is_some_and(|t| t.text == text) {
            self.next_token()
        } else {
            self.syntax()
        }
    }

    fn syntax<T>(&mut self) -> Option<T> {
        let tok = self.peek().unwrap_or(self.eof);
        self.diagnostics.error(tok.loc, "syntax error", &tok.text);
        None
    }

    fn check_decl_ident(&mut self, tok: &Token) -> Option<()> {
        if tok.kind != Kind::Identifier {
            self.diagnostics.error(tok.loc, "syntax error", &tok.text);
            return None;
        }
        if is_future_reserved(&tok.text) {
            self.diagnostics.error(tok.loc, "Illegal use of reserved word", &tok.text);
            self.diagnostics.error(tok.loc, "syntax error", &tok.text);
            return None;
        }
        if is_keyword(&tok.text) {
            self.diagnostics.error(tok.loc, "syntax error", &tok.text);
            return None;
        }
        Some(())
    }

    fn expr_too_complex<T>(&mut self) -> Option<T> {
        self.diagnostics.global_error("Expression too complex.");
        None
    }

    fn is_type_name(&self, name: &str) -> bool {
        if BaseType::parse_builtin(name).is_some() {
            return true;
        }
        for scope in self.type_scopes.iter().rev() {
            if let Some(&is_ty) = scope.get(name) {
                return is_ty;
            }
        }
        false
    }

    fn is_declared_var(&self, name: &str) -> bool {
        if name.starts_with("gl_") {
            return true;
        }
        for scope in self.type_scopes.iter().rev() {
            if let Some(&is_ty) = scope.get(name) {
                return !is_ty;
            }
        }
        false
    }

    fn define_type(&mut self, name: String) {
        if let Some(scope) = self.type_scopes.last_mut() {
            scope.insert(name, true);
        }
    }

    fn define_var(&mut self, name: String) {
        if let Some(scope) = self.type_scopes.last_mut() {
            scope.insert(name, false);
        }
    }

    fn push_scope(&mut self) {
        self.type_scopes.push(HashMap::new());
    }

    fn pop_scope(&mut self) {
        self.type_scopes.pop();
    }

    fn parse_precision_opt(&mut self) -> Option<Precision> {
        let p = Precision::parse(&self.peek()?.text)?;
        self.rest = &self.rest[1..];
        Some(p)
    }

    fn parse_top_item(&mut self) -> Option<TopItem> {
        if self.peek().is_some_and(|t| t.text == "precision") {
            self.next_token()?;
            let Some(prec) = self.parse_precision_opt() else {
                if let Some(t) = self.peek() && is_future_reserved(&t.text) {
                    self.diagnostics.error(t.loc, "Illegal use of reserved word", &t.text);
                }
                return self.syntax();
            };
            if self.peek().is_some_and(|t| t.text == ";") {
                return self.syntax();
            }
            let ty_tok = self.next_token()?;
            self.expect(";")?;
            return Some(TopItem::Precision {
                prec,
                ty_name: ty_tok.text.clone(),
                ty_loc: ty_tok.loc,
            });
        }

        let start_loc = self.peek()?.loc;
        if self.peek().is_some_and(|t| matches!(t.text.as_str(), "in" | "out")) {
            let tok = self.next_token()?;
            self.diagnostics.error(tok.loc, "storage qualifier supported in GLSL ES 3.00 and above only", &tok.text);
            return None;
        }
        if self.peek().is_some_and(|t| t.text == "invariant")
            && self.peek_n(1).is_some_and(|t| !matches!(t.text.as_str(), "varying" | "attribute" | "uniform" | "const") && t.kind == Kind::Identifier)
            && self.peek_n(2).is_some_and(|t| t.text == ";")
        {
            let inv_tok = self.next_token()?;
            let name_tok = self.next_token()?;
            self.expect(";")?;
            return Some(TopItem::Invariant {
                loc: inv_tok.loc,
                name: name_tok.text.clone(),
                name_loc: name_tok.loc,
            });
        }

        let (invariant, qualifier, qual_loc, pre_prec) = self.parse_qualifier_seq(true)?;
        if invariant && qualifier != Qualifier::Varying {
            self.diagnostics.error(start_loc, "Cannot be qualified as invariant.", "invariant");
            return None;
        }

        if matches!(qualifier, Qualifier::Uniform | Qualifier::Attribute | Qualifier::Varying)
            && self.peek().is_some_and(|t| t.kind == Kind::Identifier)
            && self.peek_n(1).is_some_and(|t| t.text == "{")
        {
            let tok = self.next_token()?;
            self.diagnostics.error(tok.loc, "interface blocks supported in GLSL ES 3.00 and above only", &tok.text);
            return None;
        }

        let ty = self.parse_type_spec_with_prec(false, pre_prec)?;

        if !invariant && qualifier == Qualifier::None && self.peek().is_some_and(|t| t.text == "[") {
            let b_loc = self.next_token()?.loc;
            let _ = self.parse_expr(0)?;
            self.expect("]")?;
            self.diagnostics.error(b_loc, "not supported", "first-class array");
        }

        if self.eat(";") {
            return Some(TopItem::Var(VarDecl {
                invariant,
                qualifier,
                qual_loc,
                ty,
                declarators: Vec::new(),
            }));
        }

        if !invariant && qualifier == Qualifier::None
            && self.peek().is_some_and(|t| t.kind == Kind::Identifier)
            && self.peek_n(1).is_some_and(|t| t.text == "(")
        {
            let name_tok = self.next_token()?;
            self.check_decl_ident(name_tok)?;
            let func = self.parse_func_tail(ty, name_tok.text.clone(), name_tok.loc)?;
            return Some(TopItem::Func(func));
        }

        let declarators = self.parse_declarators()?;
        self.expect(";")?;
        Some(TopItem::Var(VarDecl {
            invariant,
            qualifier,
            qual_loc,
            ty,
            declarators,
        }))
    }

    fn parse_qualifier_seq(&mut self, is_global: bool) -> Option<(bool, Qualifier, Loc, Option<Precision>)> {
        let mut invariant = false;
        let mut qualifier = Qualifier::None;
        let mut qual_loc = self.peek().map_or(self.eof.loc, |t| t.loc);
        let mut prec: Option<Precision> = None;
        while let Some(tok) = self.peek() {
            match tok.text.as_str() {
                "invariant" => {
                    let t = self.next_token()?;
                    if qualifier != Qualifier::None || prec.is_some() {
                        self.diagnostics.error(
                            t.loc,
                            "The invariant qualifier has to be first in the expression.",
                            "qualifier sequence",
                        );
                        return None;
                    }
                    if invariant {
                        self.diagnostics.error(t.loc, "invalid qualifier combination", "invariant");
                        return None;
                    }
                    invariant = true;
                }
                "const" | "attribute" | "uniform" | "varying" => {
                    let t = self.next_token()?;
                    let q = match t.text.as_str() {
                        "const" => Qualifier::Const,
                        "attribute" => Qualifier::Attribute,
                        "uniform" => Qualifier::Uniform,
                        "varying" => Qualifier::Varying,
                        _ => unreachable!(),
                    };
                    if prec.is_some() {
                        self.diagnostics.error(
                            t.loc,
                            "Precision qualifiers have to be after storage qualifiers.",
                            "qualifier sequence",
                        );
                        return None;
                    }
                    if qualifier != Qualifier::None {
                        self.diagnostics.error(t.loc, "invalid qualifier combination", &t.text);
                        return None;
                    }
                    if !is_global && q != Qualifier::Const {
                        self.diagnostics.error(t.loc, "only allowed at global scope", &t.text);
                        self.diagnostics.error(t.loc, "Local variables can only use the const storage qualifier.", &t.text);
                        self.diagnostics.error(t.loc, "invalid qualifier combination", &t.text);
                    } else {
                        qualifier = q;
                        qual_loc = t.loc;
                    }
                }
                "lowp" | "mediump" | "highp" => {
                    let t = self.next_token()?;
                    let p = Precision::parse(&t.text).unwrap();
                    if prec.is_some() {
                        self.diagnostics.error(
                            t.loc,
                            "The precision qualifier specified multiple times.",
                            "qualifier sequence",
                        );
                        return None;
                    }
                    prec = Some(p);
                }
                _ => break,
            }
        }
        Some((invariant, qualifier, qual_loc, prec))
    }

    fn parse_type_spec(&mut self, inside_struct: bool) -> Option<TypeSpec> {
        let prec = self.parse_precision_opt();
        self.parse_type_spec_with_prec(inside_struct, prec)
    }

    fn parse_type_spec_with_prec(&mut self, inside_struct: bool, prec: Option<Precision>) -> Option<TypeSpec> {
        let Some(tok) = self.peek() else { return self.syntax(); };
        if tok.text == "struct" {
            let struct_tok = self.next_token()?;
            if inside_struct {
                self.diagnostics.error(struct_tok.loc, "Embedded struct definitions are not allowed", "struct");
                return None;
            }
            let decl = self.parse_struct_decl()?;
            if let Some((ref name, _)) = decl.name {
                self.define_type(name.clone());
            }
            return Some(TypeSpec {
                loc: struct_tok.loc,
                precision: prec,
                kind: TypeSpecKind::StructDef(decl),
            });
        }
        let tok = self.next_token()?;
        if tok.kind == Kind::Identifier && is_future_reserved(&tok.text) {
            self.diagnostics.error(tok.loc, "Illegal use of reserved word", &tok.text);
            self.diagnostics.error(tok.loc, "syntax error", &tok.text);
            return None;
        }
        if tok.kind != Kind::Identifier || !self.is_type_name(&tok.text) {
            self.diagnostics.error(tok.loc, "syntax error", &tok.text);
            return None;
        }
        Some(TypeSpec {
            loc: tok.loc,
            precision: prec,
            kind: TypeSpecKind::Named(tok.text.clone()),
        })
    }

    fn parse_struct_decl(&mut self) -> Option<StructDecl> {
        let name = if self.peek().is_some_and(|t| t.text != "{") {
            let n = self.next_token()?;
            self.check_decl_ident(n)?;
            Some((n.text.clone(), n.loc))
        } else {
            None
        };
        self.expect("{")?;
        if self.peek().is_some_and(|t| t.text == "}") {
            return self.syntax();
        }
        let mut fields = Vec::new();
        while !self.eat("}") {
            if self.peek().is_some_and(|t| matches!(t.text.as_str(), "const" | "uniform" | "attribute" | "varying")) {
                let q = self.next_token()?;
                self.diagnostics.error(q.loc, "invalid qualifier on struct member", &q.text);
                return None;
            }
            let f_ty = self.parse_type_spec(true)?;
            let mut declarators = Vec::new();
            loop {
                let f_tok = self.next_token()?;
                self.check_decl_ident(f_tok)?;
                let array_size = if self.peek().is_some_and(|t| t.text == "[") {
                    let b_loc = self.next_token()?.loc;
                    if self.eat("]") {
                        self.diagnostics.error(b_loc, "implicitly sized array supported in GLSL ES 3.00 and above only", "[]");
                        self.diagnostics.error(f_tok.loc, "implicitly sized arrays only allowed for tessellation shaders or geometry shader inputs", &f_tok.text);
                        return None;
                    }
                    let expr = self.parse_expr(0)?;
                    self.expect("]")?;
                    if self.peek().is_some_and(|t| t.text == "[") {
                        let b2 = self.next_token()?.loc;
                        self.diagnostics.error(b2, "arrays of arrays supported in GLSL ES 3.10 and above only", "[]");
                        return None;
                    }
                    Some((expr, b_loc))
                } else {
                    None
                };
                declarators.push(FieldDeclarator {
                    name: f_tok.text.clone(),
                    loc: f_tok.loc,
                    array_size,
                });
                if !self.eat(",") {
                    break;
                }
            }
            self.expect(";")?;
            fields.push(StructFieldDecl { ty: f_ty, declarators });
        }
        Some(StructDecl { name, fields })
    }

    fn parse_declarators(&mut self) -> Option<Vec<Declarator>> {
        let mut decls = Vec::new();
        loop {
            let tok = self.next_token()?;
            self.check_decl_ident(tok)?;
            let array_size = if self.peek().is_some_and(|t| t.text == "[") {
                let b_loc = self.next_token()?.loc;
                if self.eat("]") {
                    self.diagnostics.error(b_loc, "implicitly sized array supported in GLSL ES 3.00 and above only", "[]");
                    self.diagnostics.error(tok.loc, "implicitly sized arrays only allowed for tessellation shaders or geometry shader inputs", &tok.text);
                    return None;
                }
                let expr = self.parse_expr(0)?;
                self.expect("]")?;
                if self.peek().is_some_and(|t| t.text == "[") {
                    let b2 = self.next_token()?.loc;
                    self.diagnostics.error(b2, "arrays of arrays supported in GLSL ES 3.10 and above only", "[]");
                    return None;
                }
                Some((expr, b_loc))
            } else {
                None
            };
            let init = if self.peek().is_some_and(|t| t.text == "=") {
                let eq_loc = self.next_token()?.loc;
                let expr = self.parse_assign(0)?;
                if !self.peek().is_some_and(|t| matches!(t.text.as_str(), "," | ";"))
                    && let ExprKind::Ident(ref name) = expr.kind
                    && !self.is_declared_var(name)
                {
                    self.diagnostics.error(expr.loc, "undeclared identifier", name);
                }
                Some((expr, eq_loc))
            } else {
                None
            };
            self.define_var(tok.text.clone());
            decls.push(Declarator {
                name: tok.text.clone(),
                loc: tok.loc,
                array_size,
                init,
            });
            if !self.eat(",") {
                break;
            }
        }
        Some(decls)
    }

    fn parse_func_tail(&mut self, ret_ty: TypeSpec, name: String, name_loc: Loc) -> Option<FuncDecl> {
        self.expect("(")?;
        let mut params = Vec::new();
        if !self.eat(")") {
            if self.peek().is_some_and(|t| t.text == "void") && self.peek_n(1).is_some_and(|t| t.text == ")") {
                self.next_token()?;
                self.expect(")")?;
            } else {
                loop {
                    let is_const = self.eat("const");
                    let qual_loc = self.peek().map_or(self.eof.loc, |t| t.loc);
                    let qual = if self.eat("inout") {
                        ParamQual::InOut
                    } else if self.eat("out") {
                        ParamQual::Out
                    } else {
                        self.eat("in");
                        ParamQual::In
                    };
                    let ty = self.parse_type_spec(false)?;
                    let p_name = if self.peek().is_some_and(|t| t.text != "," && t.text != ")") {
                        let t = self.next_token()?;
                        self.check_decl_ident(t)?;
                        Some((t.text.clone(), t.loc))
                    } else {
                        None
                    };
                    let array_size = if self.peek().is_some_and(|t| t.text == "[") {
                        let b_loc = self.next_token()?.loc;
                        if self.eat("]") {
                            self.diagnostics.error(b_loc, "implicitly sized array supported in GLSL ES 3.00 and above only", "[]");
                            let pname = p_name.as_ref().map_or("", |(n, _)| n.as_str());
                            let ploc = p_name.as_ref().map_or(b_loc, |(_, l)| *l);
                            self.diagnostics.error(ploc, "function parameter array must specify a size", pname);
                            return None;
                        }
                        let expr = self.parse_expr(0)?;
                        self.expect("]")?;
                        if self.peek().is_some_and(|t| t.text == "[") {
                            let b2 = self.next_token()?.loc;
                            self.diagnostics.error(b2, "arrays of arrays supported in GLSL ES 3.10 and above only", "[]");
                            return None;
                        }
                        Some((expr, b_loc))
                    } else {
                        None
                    };
                    params.push(ParamDecl {
                        is_const,
                        qual,
                        qual_loc,
                        ty,
                        name: p_name,
                        array_size,
                    });
                    if self.eat(")") {
                        break;
                    }
                    self.expect(",")?;
                }
            }
        }
        let body = if self.eat(";") {
            None
        } else {
            self.expect("{")?;
            self.push_scope();
            for p in &params {
                if let Some((ref pname, _)) = p.name {
                    self.define_var(pname.clone());
                }
            }
            let mut stmts = Vec::new();
            while !self.eat("}") {
                stmts.push(self.parse_stmt(0)?);
            }
            self.pop_scope();
            Some(stmts)
        };
        Some(FuncDecl {
            ret_ty,
            name,
            name_loc,
            params,
            body,
        })
    }

    fn starts_local_decl(&self) -> bool {
        let Some(tok) = self.peek() else { return false };
        match tok.text.as_str() {
            "const" | "uniform" | "attribute" | "varying" | "struct" | "lowp" | "mediump" | "highp" => true,
            _ if self.is_type_name(&tok.text) => {
                if self.peek_n(1).is_some_and(|t| t.text == "(") {
                    return false;
                }
                if self.peek_n(1).is_some_and(|t| t.text == "[") {
                    let mut depth = 0usize;
                    for (i, t) in self.rest.iter().enumerate().skip(1) {
                        match t.text.as_str() {
                            "[" => depth += 1,
                            "]" => {
                                depth = depth.saturating_sub(1);
                                if depth == 0 {
                                    return !self.rest.get(i + 1).is_some_and(|n| n.text == "(");
                                }
                            }
                            _ => {}
                        }
                    }
                    return true;
                }
                true
            }
            _ => false,
        }
    }

    fn parse_stmt(&mut self, depth: usize) -> Option<Stmt> {
        if depth > MAX_STMT_DEPTH {
            return None;
        }
        let Some(tok) = self.peek() else { return self.syntax(); };
        match tok.text.as_str() {
            ";" => {
                self.next_token()?;
                Some(Stmt::Empty)
            }
            "{" => {
                self.next_token()?;
                self.push_scope();
                let mut stmts = Vec::new();
                while !self.eat("}") {
                    stmts.push(self.parse_stmt(depth + 1)?);
                }
                self.pop_scope();
                Some(Stmt::Block(stmts))
            }
            "precision" => {
                self.next_token()?;
                let Some(prec) = self.parse_precision_opt() else {
                    if let Some(t) = self.peek() && is_future_reserved(&t.text) {
                        self.diagnostics.error(t.loc, "Illegal use of reserved word", &t.text);
                    }
                    return self.syntax();
                };
                if self.peek().is_some_and(|t| t.text == ";") {
                    return self.syntax();
                }
                let ty_tok = self.next_token()?;
                self.expect(";")?;
                Some(Stmt::Precision {
                    prec,
                    ty_name: ty_tok.text.clone(),
                    ty_loc: ty_tok.loc,
                })
            }
            "else" => self.syntax(),
            "invariant" => {
                let t = self.next_token()?;
                self.diagnostics.error(t.loc, "only allowed at global scope", "invariant");
                self.diagnostics.error(t.loc, "Cannot be qualified as invariant.", "invariant");
                None
            }
            "if" => self.parse_if_stmt(depth),
            "for" => self.parse_for_stmt(depth),
            "while" => {
                let loc = self.next_token()?.loc;
                self.expect("(")?;
                let cond = self.parse_expr(0)?;
                self.expect(")")?;
                let _ = self.parse_stmt(depth + 1)?;
                Some(Stmt::While { loc, cond })
            }
            "do" => {
                let loc = self.next_token()?.loc;
                let _ = self.parse_stmt(depth + 1)?;
                self.expect("while")?;
                self.expect("(")?;
                let _ = self.parse_expr(0)?;
                self.expect(")")?;
                self.expect(";")?;
                Some(Stmt::DoWhile { loc })
            }
            "return" => {
                let loc = self.next_token()?.loc;
                let value = if self.eat(";") {
                    None
                } else {
                    let e = self.parse_expr(0)?;
                    self.expect(";")?;
                    Some(e)
                };
                Some(Stmt::Return { loc, value })
            }
            "break" => {
                let loc = self.next_token()?.loc;
                self.expect(";")?;
                Some(Stmt::Break(loc))
            }
            "continue" => {
                let loc = self.next_token()?.loc;
                self.expect(";")?;
                Some(Stmt::Continue(loc))
            }
            "discard" => {
                let loc = self.next_token()?.loc;
                self.expect(";")?;
                Some(Stmt::Discard(loc))
            }
            _ if self.starts_local_decl() => {
                let decl = self.parse_local_var_decl()?;
                Some(Stmt::Var(decl))
            }
            _ => {
                let expr = self.parse_expr(0)?;
                if !self.peek().is_some_and(|t| t.text == ";")
                    && let ExprKind::Ident(ref name) = expr.kind
                    && !self.is_declared_var(name)
                {
                    self.diagnostics.error(expr.loc, "undeclared identifier", name);
                }
                self.expect(";")?;
                Some(Stmt::Expr(expr))
            }
        }
    }

    #[inline(never)]
    fn parse_if_stmt(&mut self, depth: usize) -> Option<Stmt> {
        self.next_token()?;
        self.expect("(")?;
        let cond = self.parse_expr(0)?;
        let close_loc = self.peek().map_or(self.eof.loc, |t| t.loc);
        self.expect(")")?;
        let then_branch = Box::new(self.parse_stmt(depth + 1)?);
        let else_branch = if self.eat("else") {
            Some(Box::new(self.parse_stmt(depth + 1)?))
        } else {
            None
        };
        Some(Stmt::If {
            cond,
            close_loc,
            then_branch,
            else_branch,
        })
    }

    #[inline(never)]
    fn parse_for_stmt(&mut self, depth: usize) -> Option<Stmt> {
        let loc = self.next_token()?.loc;
        self.expect("(")?;
        self.push_scope();
        let init = if self.eat(";") {
            None
        } else if self.starts_local_decl() {
            let decl = self.parse_local_var_decl()?;
            Some(Box::new(ForInit::Decl(decl)))
        } else {
            let _ = self.parse_expr(0)?;
            self.expect(";")?;
            Some(Box::new(ForInit::Expr))
        };
        let cond = if self.eat(";") {
            None
        } else {
            let e = self.parse_expr(0)?;
            self.expect(";")?;
            Some(e)
        };
        let step = if self.eat(")") {
            None
        } else {
            let e = self.parse_expr(0)?;
            self.expect(")")?;
            Some(e)
        };
        let body = Box::new(self.parse_stmt(depth + 1)?);
        self.pop_scope();
        Some(Stmt::For { loc, init, cond, step, body })
    }

    fn parse_local_var_decl(&mut self) -> Option<VarDecl> {
        let (_, qualifier, qual_loc, pre_prec) = self.parse_qualifier_seq(false)?;
        let ty = self.parse_type_spec_with_prec(false, pre_prec)?;
        if qualifier == Qualifier::None && self.peek().is_some_and(|t| t.text == "[") {
            let b_loc = self.next_token()?.loc;
            let _ = self.parse_expr(0)?;
            self.expect("]")?;
            self.diagnostics.error(b_loc, "not supported", "first-class array");
        }
        if qualifier == Qualifier::None
            && self.peek().is_some_and(|t| t.kind == Kind::Identifier)
            && self.peek_n(1).is_some_and(|t| t.text == "(")
        {
            let name_tok = self.next_token()?;
            self.check_decl_ident(name_tok)?;
            self.expect("(")?;
            if !self.eat(")") {
                let mut depth = 1usize;
                while depth > 0 {
                    let t = self.next_token()?;
                    if t.text == "(" {
                        depth += 1;
                    } else if t.text == ")" {
                        depth -= 1;
                    }
                }
            }
            self.expect(";")?;
            self.diagnostics.error(name_tok.loc, "local function prototype declarations are not allowed", "function");
            return Some(VarDecl {
                invariant: false,
                qualifier,
                qual_loc,
                ty,
                declarators: Vec::new(),
            });
        }
        if self.eat(";") {
            return Some(VarDecl {
                invariant: false,
                qualifier,
                qual_loc,
                ty,
                declarators: Vec::new(),
            });
        }
        let declarators = self.parse_declarators()?;
        self.expect(";")?;
        Some(VarDecl {
            invariant: false,
            qualifier,
            qual_loc,
            ty,
            declarators,
        })
    }

    fn parse_expr(&mut self, depth: usize) -> Option<Expr> {
        let lhs = self.parse_assign(depth)?;
        self.parse_comma_tail(lhs, depth)
    }

    fn parse_comma_tail(&mut self, mut lhs: Expr, depth: usize) -> Option<Expr> {
        let mut chain = depth;
        while self.eat(",") {
            chain += 1;
            if chain >= MAX_EXPR_DEPTH {
                return self.expr_too_complex();
            }
            let rhs = self.parse_assign(chain)?;
            lhs = Expr {
                loc: lhs.loc,
                kind: ExprKind::Comma(Box::new(lhs), Box::new(rhs)),
            };
        }
        Some(lhs)
    }

    fn parse_expr_tail(&mut self, lhs: Expr, depth: usize) -> Option<Expr> {
        let lhs = self.parse_postfix_tail(lhs, depth)?;
        let lhs = self.parse_binary_tail(lhs, 1, depth)?;
        let lhs = self.parse_ternary_tail(lhs, depth)?;
        let lhs = self.parse_assign_tail(lhs, depth)?;
        self.parse_comma_tail(lhs, depth)
    }

    fn parse_assign(&mut self, depth: usize) -> Option<Expr> {
        if depth >= MAX_EXPR_DEPTH {
            return self.expr_too_complex();
        }
        let lhs = self.parse_ternary(depth)?;
        self.parse_assign_tail(lhs, depth)
    }

    fn parse_assign_tail(&mut self, lhs: Expr, depth: usize) -> Option<Expr> {
        let Some(tok) = self.peek() else { return Some(lhs) };
        let op = match tok.text.as_str() {
            "=" => AssignOp::Assign,
            "+=" => AssignOp::Add,
            "-=" => AssignOp::Sub,
            "*=" => AssignOp::Mul,
            "/=" => AssignOp::Div,
            "%=" => AssignOp::Mod,
            "&=" if self.essl3 => AssignOp::BitAnd,
            "|=" if self.essl3 => AssignOp::BitOr,
            "^=" if self.essl3 => AssignOp::BitXor,
            "<<=" if self.essl3 => AssignOp::Shl,
            ">>=" if self.essl3 => AssignOp::Shr,
            "&=" | "|=" | "^=" | "<<=" | ">>=" => {
                self.diagnostics.error(tok.loc, "bit-wise operator supported in GLSL ES 3.00 and above only", &tok.text);
                return None;
            }
            _ => return Some(lhs),
        };
        let op_loc = self.next_token()?.loc;
        let rhs = self.parse_assign(depth + 1)?;
        Some(Expr {
            loc: lhs.loc,
            kind: ExprKind::Assign {
                op,
                op_loc,
                lhs: Box::new(lhs),
                rhs: Box::new(rhs),
            },
        })
    }

    fn parse_ternary(&mut self, depth: usize) -> Option<Expr> {
        let cond = self.parse_binary(1, depth)?;
        self.parse_ternary_tail(cond, depth)
    }

    fn parse_ternary_tail(&mut self, cond: Expr, depth: usize) -> Option<Expr> {
        if self.peek().is_some_and(|t| t.text == "?") {
            if depth + 1 >= MAX_EXPR_DEPTH {
                return self.expr_too_complex();
            }
            let q_loc = self.next_token()?.loc;
            let yes = self.parse_expr(depth + 1)?;
            self.expect(":")?;
            let no = self.parse_assign(depth + 1)?;
            return Some(Expr {
                loc: cond.loc,
                kind: ExprKind::Ternary {
                    cond: Box::new(cond),
                    q_loc,
                    yes: Box::new(yes),
                    no: Box::new(no),
                },
            });
        }
        Some(cond)
    }

    fn parse_binary(&mut self, min_prec: u8, depth: usize) -> Option<Expr> {
        if depth >= MAX_EXPR_DEPTH {
            return self.expr_too_complex();
        }
        let lhs = self.parse_unary(depth)?;
        self.parse_binary_tail(lhs, min_prec, depth)
    }

    fn parse_binary_tail(&mut self, mut lhs: Expr, min_prec: u8, depth: usize) -> Option<Expr> {
        let mut chain = depth;
        while let Some(tok) = self.peek() {
            let (prec, op) = match tok.text.as_str() {
                "||" => (1, BinaryOp::Or),
                "^^" => (2, BinaryOp::Xor),
                "&&" => (3, BinaryOp::And),
                "|" if self.essl3 => (4, BinaryOp::BitOr),
                "^" if self.essl3 => (5, BinaryOp::BitXor),
                "&" if self.essl3 => (6, BinaryOp::BitAnd),
                "==" => (if self.essl3 { 7 } else { 4 }, BinaryOp::Eq),
                "!=" => (if self.essl3 { 7 } else { 4 }, BinaryOp::Ne),
                "<" => (if self.essl3 { 8 } else { 5 }, BinaryOp::Lt),
                "<=" => (if self.essl3 { 8 } else { 5 }, BinaryOp::Le),
                ">" => (if self.essl3 { 8 } else { 5 }, BinaryOp::Gt),
                ">=" => (if self.essl3 { 8 } else { 5 }, BinaryOp::Ge),
                "<<" if self.essl3 => (9, BinaryOp::Shl),
                ">>" if self.essl3 => (9, BinaryOp::Shr),
                "+" => (if self.essl3 { 10 } else { 6 }, BinaryOp::Add),
                "-" => (if self.essl3 { 10 } else { 6 }, BinaryOp::Sub),
                "*" => (if self.essl3 { 11 } else { 7 }, BinaryOp::Mul),
                "/" => (if self.essl3 { 11 } else { 7 }, BinaryOp::Div),
                "%" => (if self.essl3 { 11 } else { 7 }, BinaryOp::Mod),
                "&" | "|" | "^" | "<<" | ">>" => {
                    self.diagnostics.error(tok.loc, "bit-wise operator supported in GLSL ES 3.00 and above only", &tok.text);
                    return None;
                }
                _ => break,
            };
            if prec < min_prec {
                break;
            }
            chain += 1;
            if chain >= MAX_EXPR_DEPTH {
                return self.expr_too_complex();
            }
            let op_loc = self.next_token()?.loc;
            let rhs = self.parse_binary(prec + 1, chain)?;
            lhs = Expr {
                loc: lhs.loc,
                kind: ExprKind::Binary {
                    op,
                    op_loc,
                    lhs: Box::new(lhs),
                    rhs: Box::new(rhs),
                },
            };
        }
        Some(lhs)
    }

    fn parse_unary(&mut self, depth: usize) -> Option<Expr> {
        if depth >= MAX_EXPR_DEPTH {
            return self.expr_too_complex();
        }
        let mut ops = Vec::new();
        while let Some(tok) = self.peek() {
            let op = match tok.text.as_str() {
                "-" => Some(UnaryOp::Neg),
                "+" => Some(UnaryOp::Pos),
                "!" => Some(UnaryOp::Not),
                "++" => Some(UnaryOp::PreInc),
                "--" => Some(UnaryOp::PreDec),
                "~" if self.essl3 => Some(UnaryOp::BitNot),
                "~" => {
                    self.diagnostics.error(tok.loc, "bit-wise operator supported in GLSL ES 3.00 and above only", "~");
                    return None;
                }
                _ => None,
            };
            let Some(op) = op else { break };
            if depth + ops.len() >= MAX_EXPR_DEPTH {
                return self.expr_too_complex();
            }
            let op_loc = self.next_token()?.loc;
            ops.push((op, op_loc));
        }
        let mut expr = self.parse_postfix(depth + ops.len())?;
        for (op, op_loc) in ops.into_iter().rev() {
            expr = Expr {
                loc: op_loc,
                kind: ExprKind::Unary { op, op_loc, expr: Box::new(expr) },
            };
        }
        Some(expr)
    }

    fn parse_postfix(&mut self, depth: usize) -> Option<Expr> {
        let expr = self.parse_primary(depth)?;
        self.parse_postfix_tail(expr, depth)
    }

    fn parse_postfix_tail(&mut self, mut expr: Expr, depth: usize) -> Option<Expr> {
        let mut chain = depth;
        while let Some(tok) = self.peek() {
            match tok.text.as_str() {
                "[" => {
                    chain += 1;
                    if chain >= MAX_EXPR_DEPTH {
                        return self.expr_too_complex();
                    }
                    let bracket_loc = self.next_token()?.loc;
                    let index = self.parse_expr(chain)?;
                    self.expect("]")?;
                    expr = Expr {
                        loc: expr.loc,
                        kind: ExprKind::Index {
                            base: Box::new(expr),
                            bracket_loc,
                            index: Box::new(index),
                        },
                    };
                }
                "." => {
                    chain += 1;
                    if chain >= MAX_EXPR_DEPTH {
                        return self.expr_too_complex();
                    }
                    self.next_token()?;
                    let field_tok = self.next_token()?;
                    if field_tok.kind != Kind::Identifier {
                        self.diagnostics.error(field_tok.loc, "syntax error", &field_tok.text);
                        return None;
                    }
                    if self.peek().is_some_and(|t| t.text == "(") {
                        self.diagnostics.error(field_tok.loc, "methods supported in GLSL ES 3.00 and above only", "");
                        return None;
                    }
                    expr = Expr {
                        loc: expr.loc,
                        kind: ExprKind::Field {
                            base: Box::new(expr),
                            field: field_tok.text.clone(),
                            field_loc: field_tok.loc,
                        },
                    };
                }
                "++" | "--" => {
                    chain += 1;
                    if chain >= MAX_EXPR_DEPTH {
                        return self.expr_too_complex();
                    }
                    let op_tok = self.next_token()?;
                    let inc = op_tok.text == "++";
                    expr = Expr {
                        loc: expr.loc,
                        kind: ExprKind::PostIncDec {
                            inc,
                            op_loc: op_tok.loc,
                            expr: Box::new(expr),
                        },
                    };
                }
                _ => break,
            }
        }
        Some(expr)
    }

    fn parse_primary(&mut self, depth: usize) -> Option<Expr> {
        if depth >= MAX_EXPR_DEPTH {
            return self.expr_too_complex();
        }
        let tok = self.next_token()?;
        match tok.kind {
            Kind::Int => {
                if tok.text.ends_with('u') || tok.text.ends_with('U') {
                    self.diagnostics.error(tok.loc, "Unsigned integers are unsupported prior to GLSL ES 3.00", &tok.text);
                    self.diagnostics.error(tok.loc, "syntax error", &tok.text);
                    return None;
                }
                Some(Expr { loc: tok.loc, kind: ExprKind::IntLit(tok.text.clone()) })
            }
            Kind::Float => {
                if tok.text.ends_with('f') || tok.text.ends_with('F') {
                    self.diagnostics.error(tok.loc, "Floating-point suffix unsupported prior to GLSL ES 3.00", &tok.text);
                    self.diagnostics.error(tok.loc, "syntax error", &tok.text);
                    return None;
                }
                Some(Expr { loc: tok.loc, kind: ExprKind::FloatLit(tok.text.clone()) })
            }
            Kind::Identifier => {
                if is_future_reserved(&tok.text) {
                    self.diagnostics.error(tok.loc, "Illegal use of reserved word", &tok.text);
                    self.diagnostics.error(tok.loc, "syntax error", &tok.text);
                    return None;
                }
                if tok.text == "true" {
                    return Some(Expr { loc: tok.loc, kind: ExprKind::BoolLit(true) });
                }
                if tok.text == "false" {
                    return Some(Expr { loc: tok.loc, kind: ExprKind::BoolLit(false) });
                }
                if self.is_type_name(&tok.text) && self.peek().is_some_and(|t| t.text == "[") {
                    let b_loc = self.next_token()?.loc;
                    let size = self.parse_expr(depth + 1)?;
                    self.expect("]")?;
                    if self.eat("(") {
                        let mut args = Vec::new();
                        if !self.eat(")") {
                            loop {
                                args.push(self.parse_assign(depth + 1)?);
                                if self.eat(")") {
                                    break;
                                }
                                self.expect(",")?;
                            }
                        }
                        return Some(Expr {
                            loc: tok.loc,
                            kind: ExprKind::ArrayCtor {
                                ty_name: tok.text.clone(),
                                size: Box::new(size),
                                size_loc: b_loc,
                                args,
                            },
                        });
                    }
                    return self.syntax();
                }
                if self.eat("(") {
                    let mut args = Vec::new();
                    if !self.eat(")") {
                        loop {
                            args.push(self.parse_assign(depth + 1)?);
                            if self.eat(")") {
                                break;
                            }
                            self.expect(",")?;
                        }
                    }
                    return Some(Expr {
                        loc: tok.loc,
                        kind: ExprKind::Call {
                            name: tok.text.clone(),
                            name_loc: tok.loc,
                            args,
                        },
                    });
                }
                if BaseType::parse_builtin(&tok.text).is_some() {
                    return self.syntax();
                }
                if is_keyword(&tok.text) {
                    self.diagnostics.error(tok.loc, "syntax error", &tok.text);
                    return None;
                }
                Some(Expr { loc: tok.loc, kind: ExprKind::Ident(tok.text.clone()) })
            }
            _ if tok.text == "(" => {
                let mut parens = 1usize;
                while self.peek().is_some_and(|t| t.text == "(") {
                    self.next_token()?;
                    parens += 1;
                    if parens > MAX_PAREN_DEPTH {
                        return self.expr_too_complex();
                    }
                }
                let mut expr = self.parse_expr(depth + 1)?;
                while parens > 0 {
                    self.expect(")")?;
                    parens -= 1;
                    if parens > 0 && !self.peek().is_some_and(|t| t.text == ")") {
                        expr = self.parse_expr_tail(expr, depth + 1)?;
                    }
                }
                Some(expr)
            }
            _ => {
                self.diagnostics.error(tok.loc, "syntax error", &tok.text);
                None
            }
        }
    }
}

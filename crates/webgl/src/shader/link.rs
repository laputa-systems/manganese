use super::types::{
    BaseType, Precision, Storage, StructDef,
    checked_sampler_count, checked_uniform_vectors,
};
use super::{Program, Stage, Variable};

const MAX_VERTEX_ATTRIBS: usize = 16;
const MAX_VERTEX_UNIFORM_VECTORS: u64 = 4096;
const MAX_FRAGMENT_UNIFORM_VECTORS: u64 = 4096;
const MAX_VERTEX_TEXTURE_IMAGE_UNITS: u64 = 32;
const MAX_TEXTURE_IMAGE_UNITS: u64 = 32;
const MAX_VARYING_VECTORS: usize = 31;

#[derive(Clone, Copy)]
struct VarDesc<'a> {
    ty: BaseType,
    array_len: Option<usize>,
    precision: Option<Precision>,
    structs: &'a [StructDef],
}

use std::collections::HashSet;

fn format_target(kind: &str, root_name: &str, path: &[&str]) -> String {
    if path.is_empty() {
        format!("{kind} '{root_name}'")
    } else {
        format!("{kind} '{root_name}' member '{root_name}.{}'", path.join("."))
    }
}

fn check_interface_match(
    kind: &str,
    root_name: &str,
    vs: VarDesc<'_>,
    fs: VarDesc<'_>,
    check_precision: bool,
) -> Result<(), String> {
    let mut path = Vec::new();
    let mut memo = HashSet::new();
    check_interface_match_inner(kind, root_name, &mut path, vs, fs, check_precision, false, &mut memo)
}

#[allow(clippy::too_many_arguments)]
fn check_interface_match_inner<'a>(
    kind: &str,
    root_name: &str,
    path: &mut Vec<&'a str>,
    vs: VarDesc<'a>,
    fs: VarDesc<'a>,
    check_precision: bool,
    field_name_mismatch: bool,
    memo: &mut HashSet<(usize, usize)>,
) -> Result<(), String> {
    if vs.array_len.is_some() != fs.array_len.is_some() {
        let target = format_target(kind, root_name, path);
        return Err(format!("Array-nesss of {target} differ between VERTEX and FRAGMENT shaders.\n"));
    }

    let both_struct = matches!((vs.ty, fs.ty), (BaseType::Struct(_), BaseType::Struct(_)));
    if !both_struct && vs.ty != fs.ty {
        let target = format_target(kind, root_name, path);
        return Err(format!("Types of {target} differ between VERTEX and FRAGMENT shaders.\n"));
    }

    if vs.array_len != fs.array_len {
        let target = format_target(kind, root_name, path);
        return Err(format!("Array sizes of {target} differ between VERTEX and FRAGMENT shaders.\n"));
    }

    if field_name_mismatch {
        let parent = &path[..path.len().saturating_sub(1)];
        let parent_target = format_target(kind, root_name, parent);
        return Err(format!("Field names of {parent_target} differ between VERTEX and FRAGMENT shaders.\n"));
    }

    if check_precision
        && !both_struct
        && !matches!(vs.ty, BaseType::Bool | BaseType::BVec(_) | BaseType::Sampler2D | BaseType::SamplerCube)
        && vs.precision != fs.precision
    {
        let target = format_target(kind, root_name, path);
        return Err(format!("Precisions of {target} differ between VERTEX and FRAGMENT shaders.\n"));
    }

    if let (BaseType::Struct(v_id), BaseType::Struct(f_id)) = (vs.ty, fs.ty) {
        if memo.contains(&(v_id, f_id)) {
            return Ok(());
        }
        let v_def = &vs.structs[v_id];
        let f_def = &fs.structs[f_id];
        if v_def.name != f_def.name {
            let target = format_target(kind, root_name, path);
            return Err(format!("Structure names of {target} differ between VERTEX and FRAGMENT shaders.\n"));
        }
        if v_def.fields.len() != f_def.fields.len() {
            let target = format_target(kind, root_name, path);
            return Err(format!("Field numbers of {target} differ between VERTEX and FRAGMENT shaders.\n"));
        }
        for (vf, ff) in v_def.fields.iter().zip(&f_def.fields) {
            path.push(vf.name.as_str());
            let res = check_interface_match_inner(
                kind,
                root_name,
                path,
                VarDesc {
                    ty: vf.ty,
                    array_len: vf.array_len,
                    precision: vf.precision,
                    structs: vs.structs,
                },
                VarDesc {
                    ty: ff.ty,
                    array_len: ff.array_len,
                    precision: ff.precision,
                    structs: fs.structs,
                },
                check_precision,
                vf.name != ff.name,
                memo,
            );
            path.pop();
            res?;
        }
        memo.insert((v_id, f_id));
    }

    Ok(())
}

pub(super) fn link_stages(vertex: Stage, fragment: Stage) -> (Result<Program, String>, String) {
    let mut info_log = String::new();
    let mut varyings = Vec::new();

    let mut fs_names: Vec<&String> = fragment.vars.keys().collect();
    fs_names.sort_unstable();
    for name in &fs_names {
        let fvar = &fragment.vars[*name];
        if fvar.storage != Storage::Uniform {
            continue;
        }
        if let Some(vvar) = vertex.vars.get(*name)
            && vvar.storage == Storage::Uniform
        {
            let both_used = vertex.used_globals.contains(name.as_str()) && fragment.used_globals.contains(name.as_str());
            if let Err(err) = check_interface_match(
                "uniform",
                name,
                VarDesc { ty: vvar.ty, array_len: vvar.array_len, precision: vvar.precision, structs: &vertex.structs },
                VarDesc { ty: fvar.ty, array_len: fvar.array_len, precision: fvar.precision, structs: &fragment.structs },
                both_used,
            ) {
                return (Err(err), info_log);
            }
        }
    }

    for name in &fs_names {
        let fvar = &fragment.vars[*name];
        if fvar.storage != Storage::Varying {
            continue;
        }
        let fs_used = fragment.used_globals.contains(name.as_str());
        let vs_var = vertex.vars.get(*name).filter(|v| v.storage == Storage::Varying);
        let Some(vvar) = vs_var else {
            if fs_used {
                return (Err(format!("FRAGMENT varying {name} does not match any VERTEX varying\n")), info_log);
            }
            continue;
        };
        let match_res = check_interface_match(
            "varying",
            name,
            VarDesc { ty: vvar.ty, array_len: vvar.array_len, precision: vvar.precision, structs: &vertex.structs },
            VarDesc { ty: fvar.ty, array_len: fvar.array_len, precision: fvar.precision, structs: &fragment.structs },
            false,
        );
        if let Err(err) = match_res {
            if fs_used {
                return (Err(format!("{err}FRAGMENT varying {name} does not match any VERTEX varying\n")), info_log);
            }
            info_log.push_str(&err);
            continue;
        }
        if vvar.invariant != fvar.invariant {
            let msg = format!("Invariances of varying '{name}' differ between VERTEX and FRAGMENT shaders.\n");
            if fs_used {
                return (Err(format!("{msg}FRAGMENT varying {name} does not match any VERTEX varying\n")), info_log);
            }
            info_log.push_str(&msg);
            continue;
        }
        if fs_used
            && let (Some(v_slot), Some(f_slot)) = (vvar.slot, fvar.slot)
        {
            let count = fvar.array_len.unwrap_or(1);
            let comps = fvar.ty.components();
            for i in 0..count {
                if v_slot + i < vertex.values.len() && f_slot + i < fragment.values.len() {
                    varyings.push((v_slot + i, f_slot + i, comps, matches!(fvar.ty, BaseType::Float | BaseType::Vec(_) | BaseType::Mat(_))));
                }
            }
        }
    }

    let mut attributes: Vec<(&String, &Variable)> = vertex.vars.iter()
        .filter(|(name, var)| var.storage == Storage::Attribute && vertex.used_globals.contains(name.as_str()))
        .collect();
    attributes.sort_by_key(|(_, var)| var.order);
    let mut attrib_slots = 0usize;
    for (name, var) in attributes {
        attrib_slots = attrib_slots.saturating_add(var.ty.attribute_slots());
        if attrib_slots > MAX_VERTEX_ATTRIBS {
            return (Err(format!("Too many attributes ({name})\n")), info_log);
        }
    }

    let sum_uniforms = |stage: &Stage| -> Option<u64> {
        let mut total = 0u64;
        for (name, var) in &stage.vars {
            if var.storage == Storage::Uniform && stage.used_globals.contains(name.as_str()) {
                let n = checked_uniform_vectors(var.ty, var.array_len, &stage.structs)?;
                total = total.checked_add(n)?;
            }
        }
        Some(total)
    };
    let vs_uniforms = sum_uniforms(&vertex).unwrap_or(u64::MAX);
    if vs_uniforms > MAX_VERTEX_UNIFORM_VECTORS {
        return (
            Err(format!("VERTEX shader uniforms count exceeds MAX_VERTEX_UNIFORM_VECTORS({MAX_VERTEX_UNIFORM_VECTORS})\n")),
            info_log,
        );
    }
    let fs_uniforms = sum_uniforms(&fragment).unwrap_or(u64::MAX);
    if fs_uniforms > MAX_FRAGMENT_UNIFORM_VECTORS {
        return (
            Err(format!("FRAGMENT shader uniforms count exceeds MAX_FRAGMENT_UNIFORM_VECTORS({MAX_FRAGMENT_UNIFORM_VECTORS})\n")),
            info_log,
        );
    }

    let sum_samplers = |stage: &Stage| -> Option<u64> {
        let mut total = 0u64;
        for (name, var) in &stage.vars {
            if var.storage == Storage::Uniform && stage.used_globals.contains(name.as_str()) {
                let n = checked_sampler_count(var.ty, var.array_len, &stage.structs)?;
                total = total.checked_add(n)?;
            }
        }
        Some(total)
    };
    let vs_samplers = sum_samplers(&vertex).unwrap_or(u64::MAX);
    if vs_samplers > MAX_VERTEX_TEXTURE_IMAGE_UNITS {
        return (
            Err(format!("VERTEX shader texture image units count exceeds MAX_VERTEX_TEXTURE_IMAGE_UNITS({MAX_VERTEX_TEXTURE_IMAGE_UNITS})\n")),
            info_log,
        );
    }
    let fs_samplers = sum_samplers(&fragment).unwrap_or(u64::MAX);
    if fs_samplers > MAX_TEXTURE_IMAGE_UNITS {
        return (
            Err(format!("FRAGMENT shader texture image units count exceeds MAX_TEXTURE_IMAGE_UNITS({MAX_TEXTURE_IMAGE_UNITS})\n")),
            info_log,
        );
    }
    if vs_samplers.saturating_add(fs_samplers) > super::MAX_COMBINED_TEXTURE_IMAGE_UNITS as u64 {
        return (
            Err(format!("Program texture image units count exceeds MAX_COMBINED_TEXTURE_IMAGE_UNITS({})\n", super::MAX_COMBINED_TEXTURE_IMAGE_UNITS)),
            info_log,
        );
    }

    if fragment.invariant_frag_coord && !vertex.invariant_position {
        return (
            Err("gl_FragCoord can only be declared invariant if and only if gl_Position is declared invariant.\n".to_owned()),
            info_log,
        );
    }

    if let Err(err) = pack_varyings(&fragment) {
        return (Err(err), info_log);
    }

    let active_attributes = super::compute_active_attributes(&vertex);
    let vertex_point_size_slot = vertex.vars.get("gl_PointSize").and_then(|v| v.slot);
    let fragment_frag_coord_slot = fragment.vars.get("gl_FragCoord").and_then(|v| v.slot);
    let fragment_front_facing_slot = fragment.vars.get("gl_FrontFacing").and_then(|v| v.slot);
    let fragment_point_coord_slot = fragment.vars.get("gl_PointCoord").and_then(|v| v.slot);
    let vertex_work_bound = super::static_work_bound(&vertex);
    let fragment_work_bound = super::static_work_bound(&fragment);
    let fragment_input_dependent = !varyings.is_empty()
        || ["gl_FragCoord", "gl_FrontFacing", "gl_PointCoord"]
            .iter()
            .any(|name| fragment.used_globals.contains(*name));
    let mut program = Program {
        vertex,
        fragment,
        active_attributes,
        varyings,
        attrib_locations: std::array::from_fn(|_| None),
        vertex_attributes: None,
        vertex_point_size_slot,
        fragment_frag_coord_slot,
        fragment_front_facing_slot,
        fragment_point_coord_slot,
        vertex_work_bound,
        fragment_work_bound,
        fragment_input_dependent,
        draw_budget: super::MAX_DRAW_WORK,
        draw_budget_cap: super::MAX_DRAW_WORK,
        draw_exhausted: false,
        cached_fragment: None,
    };
    program.vertex_attributes = program.compute_vertex_attributes();
    (Ok(program), info_log)
}

#[derive(Clone, Copy)]
struct PackItem<'a> {
    name: &'a str,
    rows: usize,
    cols: usize,
    /// ES 1.00 Appendix A sort priority: 4-col (0), mat2 (1), 3-col (2), 2-col (3), 1-col (4)
    class: u8,
    order: usize,
}

fn varying_pack_dims(ty: BaseType, array_len: Option<usize>) -> (usize, usize, u8) {
    let count = array_len.unwrap_or(1);
    match ty {
        BaseType::Mat(4) => (4usize.saturating_mul(count), 4, 0),
        BaseType::Vec(4) => (count, 4, 0),
        BaseType::Mat(2) => (2usize.saturating_mul(count), 4, 1),
        BaseType::Mat(3) => (3usize.saturating_mul(count), 3, 2),
        BaseType::Vec(3) => (count, 3, 2),
        BaseType::Vec(2) => (count, 2, 3),
        _ => (count, 1, 4),
    }
}

fn pack_varyings(fragment: &Stage) -> Result<(), String> {
    let mut items = Vec::new();
    for (name, var) in &fragment.vars {
        if !fragment.used_globals.contains(name.as_str()) {
            continue;
        }
        match var.storage {
            Storage::Varying => {
                let (rows, cols, class) = varying_pack_dims(var.ty, var.array_len);
                items.push(PackItem { name: name.as_str(), rows, cols, class, order: var.order });
            }
            Storage::FragCoord | Storage::PointCoord => {
                items.push(PackItem { name: name.as_str(), rows: 1, cols: 4, class: 0, order: usize::MAX });
            }
            _ => {}
        }
    }

    items.sort_by(|a, b| {
        a.class.cmp(&b.class)
            .then_with(|| b.rows.cmp(&a.rows))
            .then_with(|| a.order.cmp(&b.order))
    });

    let mut grid = [[false; 4]; MAX_VARYING_VECTORS];

    for item in items {
        if item.rows > MAX_VARYING_VECTORS {
            return Err(format!("Could not pack varying {}\n", item.name));
        }
        let placed = match item.cols {
            4 | 3 => place_top_down(&mut grid, 0, item.rows, item.cols),
            2 => {
                place_top_down(&mut grid, 0, item.rows, 2)
                    || place_bottom_up(&mut grid, 2, item.rows, 2)
            }
            1 => place_float_best_fit(&mut grid, item.rows),
            _ => false,
        };
        if !placed {
            return Err(format!("Could not pack varying {}\n", item.name));
        }
    }
    Ok(())
}

fn can_place(grid: &[[bool; 4]; MAX_VARYING_VECTORS], start_row: usize, col: usize, rows: usize, cols: usize) -> bool {
    (start_row..start_row + rows).all(|r| (col..col + cols).all(|c| !grid[r][c]))
}

fn mark(grid: &mut [[bool; 4]; MAX_VARYING_VECTORS], start_row: usize, col: usize, rows: usize, cols: usize) {
    for row in &mut grid[start_row..start_row + rows] {
        for cell in &mut row[col..col + cols] {
            *cell = true;
        }
    }
}

fn place_top_down(grid: &mut [[bool; 4]; MAX_VARYING_VECTORS], col: usize, rows: usize, cols: usize) -> bool {
    for start in 0..=(MAX_VARYING_VECTORS - rows) {
        if can_place(grid, start, col, rows, cols) {
            mark(grid, start, col, rows, cols);
            return true;
        }
    }
    false
}

fn place_bottom_up(grid: &mut [[bool; 4]; MAX_VARYING_VECTORS], col: usize, rows: usize, cols: usize) -> bool {
    for start in (0..=(MAX_VARYING_VECTORS - rows)).rev() {
        if can_place(grid, start, col, rows, cols) {
            mark(grid, start, col, rows, cols);
            return true;
        }
    }
    false
}

fn place_float_best_fit(grid: &mut [[bool; 4]; MAX_VARYING_VECTORS], rows: usize) -> bool {
    let mut best: Option<(usize, usize, usize)> = None;
    for col in (0..4).rev() {
        let mut r = 0;
        while r < MAX_VARYING_VECTORS {
            if grid[r][col] {
                r += 1;
                continue;
            }
            let start = r;
            while r < MAX_VARYING_VECTORS && !grid[r][col] {
                r += 1;
            }
            let run_len = r - start;
            if run_len >= rows {
                let better = match best {
                    None => true,
                    Some((best_len, _, _)) => run_len < best_len,
                };
                if better {
                    best = Some((run_len, start, col));
                }
            }
        }
    }
    if let Some((_, start, col)) = best {
        mark(grid, start, col, rows, 1);
        true
    } else {
        false
    }
}

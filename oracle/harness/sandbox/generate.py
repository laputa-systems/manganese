import subprocess
from pathlib import Path

def extract() -> list[list[str]]:
    result = subprocess.run([".work/tmp/sandbox/export"], check=True,
                            stdout=subprocess.PIPE, text=True, timeout=30)
    return [line.split() for line in result.stdout.splitlines()]

def generate() -> str:
    nodes: dict[str, int] = {}
    indices: list[int] = []
    tables: list[list[int]] = []
    invalid: list[int] = []
    pids = ("", "")
    for first, second in zip(extract(), extract(), strict=True):
        if first[0] == "pid":
            pids = (first[1], second[1])
            if pids[0] == pids[1]:
                raise ValueError("process IDs must differ")
            tables.append([])
            continue
        if first != second:
            if first[0] != "match" or (first[4], second[4]) != pids:
                raise ValueError("unexpected variable policy operand")
            first[4] = second[4] = "Pid"
            if first != second:
                raise ValueError("inconsistent process comparison")
        kind, *fields = first
        if kind == "root":
            number, index = map(int, fields)
            if number != len(tables[-1]):
                raise ValueError("noncontiguous x86-64 syscall table")
            tables[-1].append(indices[index])
            continue
        if kind == "invalid":
            invalid.append(indices[int(fields[0])])
            continue
        if kind == "leaf":
            action = int(fields[0])
            if action >> 16 == 3 and action != 0x30001:
                action = 0x30000
            expression = f"Leaf({action})"
        elif kind == "match":
            arg, width, mask, value, yes, no = fields
            operand = value if value == "Pid" else f"Literal({value})"
            expression = f"Match({arg}, {width}, {mask}, {operand}, {indices[int(yes)]}, {indices[int(no)]})"
        else:
            raise ValueError("unexpected policy expression")
        indices.append(nodes.setdefault(expression, len(nodes)))
    if len(tables) != 4 or len(invalid) != 4 or len(set(map(len, tables))) != 1:
        raise ValueError("incomplete role export")
    lines = ["use super::{Operand::{Literal, Pid}, Rule::{Leaf, Match}};", "",
             "pub(super) const RULES: &[super::Rule] = &["]
    lines.extend(f"    {expr}," for expr in nodes)
    lines.extend(["];", f"pub(super) const INVALID: [u16; 4] = {invalid};",
                  f"pub(super) const ROOTS: [[u16; {len(tables[0])}]; 4] = ["])
    for table in tables:
        lines.append("    [")
        for i in range(0, len(table), 24):
            lines.append("        " + ", ".join(map(str, table[i:i+24])) + ",")
        lines.append("    ],")
    return "\n".join([*lines, "];", ""])

if __name__ == "__main__":
    Path("crates/sandbox/src/rules.rs").write_text(generate())

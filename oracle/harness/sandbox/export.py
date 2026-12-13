from pathlib import Path

def instrument(source: Path, output: Path) -> None:
    text = source.read_text()
    for name, body in (
        ("Return", "return Leaf(ret);"),
        ("Trap", "return Leaf(SECCOMP_RET_TRAP + registry_->Add(handler));"),
        ("MaskedEqual", "return Match(argno, width, mask, value, passed, failed);"),
    ):
        start = text.index("{", text.index(f"CodeGen::Node PolicyCompiler::{name}("))
        text = text[:start + 1] + "\n  if (exporting_rules) " + body + text[start + 1:]
    output.write_text('#include "/lane/oracle/harness/sandbox/export.h"\n' + text)

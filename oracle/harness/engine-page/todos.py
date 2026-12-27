"""Stage the upstream TodoMVC scripts without the benchmark's synthetic DOM or driver."""

import hashlib
from pathlib import Path
import re

VANILLA = """<section class="todoapp">
    <header class="header"><h1>todos</h1><input class="new-todo"></header>
    <main class="main"><input type="checkbox" class="toggle-all" id="toggle-all">
        <label for="toggle-all" class="toggle-all-label">Mark all</label><ul class="todo-list"></ul></main>
    <footer class="footer"><span class="todo-count"></span>
        <ul class="filters"><li><a href="#/" class="selected">All</a></li>
            <li><a href="#/active">Active</a></li><li><a href="#/completed">Completed</a></li></ul>
        <button class="clear-completed">Clear completed</button></footer>
</section>"""
ROOT = '<div id="root"></div>'
MOUNT = '<section class="todoapp"></section>'
APPLICATIONS = {
    'vanilla-es6': ('9f1b0530209008e57dfd0d71d7762f9cd7627b646c121b5ba9d4e8ce493febe3', VANILLA, 1),
    'svelte': ('7d055eaceb9dba31f1b43937eb068fb6bf662f49bc78b6e527d2ea75d1ab4ea3', MOUNT, 1),
    'vue3': ('be8cb37c3c10b4576f7d5f44cf349e0b836cad6b89d621f16caa6bdb6f7a58ba', MOUNT, 2),
    'react17': ('fa54debb69c1d60ac962ffeccac1b426085f19d3fbe1e0b5153320f071c06b05', ROOT, 1),
}
BUNDLE = re.compile(rb'^// ---- begin verbatim copy of Speedometer (SP3:[^\n]+) ----\n'
                    rb'(.+?)^// ---- end verbatim copy of \1 ----$', re.MULTILINE | re.DOTALL)
HEAD = """<!doctype html><meta charset="utf-8">
<style>
body { font: 18px sans-serif; margin: 30px; }
.todo-list .edit { display: none }
.todo-list li.completed label { color: #777; text-decoration: line-through }
</style>
<script>
window.errors=[];
window.addEventListener('error',event=>errors.push(event.message));
window.addEventListener('unhandledrejection',event=>errors.push(String(event.reason)));
window.trustedEdit=false;
window.trustedEnter=false;
document.addEventListener('input',event=>{
    if (event.target.matches('input.new-todo') && event.target.value==='Buy tea')
        window.trustedEdit=event.isTrusted;
},true);
document.addEventListener('keydown',event=>{
    if (event.target.matches('input.new-todo') && event.key==='Enter') window.trustedEnter=event.isTrusted;
},true);
window.trustedToggle=false;
window.trustedClear=false;
document.addEventListener('click',event=>{
    if (event.target.matches('input.toggle')) window.trustedToggle=event.isTrusted;
    if (event.target.closest('button.clear-completed')) window.trustedClear=event.isTrusted;
},true);
</script>"""


def stage(source: Path, tree: Path) -> None:
    for name, (expected, markup, count) in APPLICATIONS.items():
        path = source / (name + '-todomvc.js')
        content = path.read_bytes()
        if hashlib.sha256(content).hexdigest() != expected:
            raise ValueError(f'unexpected application source {path}')
        bundles = BUNDLE.findall(content)
        if len(bundles) != count:
            raise ValueError(f'expected {count} distribution scripts in {path}')
        page = HEAD + markup
        for index, (_, script) in enumerate(bundles):
            filename = f'{name}-{index}.js'
            (tree / filename).write_bytes(script)
            page += f'<script src="/{filename}"></script>'
        (tree / (name + '.html')).write_text(page, encoding='utf-8')

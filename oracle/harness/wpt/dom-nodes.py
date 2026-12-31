"""Compare processing instructions, form moves and preferred styles with the pinned engines."""

from dom_replay import Case, run


if __name__ == '__main__':
    cases = [
        Case('radio-style', """(() => {
            const style = document.head.appendChild(document.createElement('style'));
            style.textContent = 'input { opacity: 1 } input:indeterminate { opacity: 0.5 }';
            const a = document.createElement('input');
            a.type = 'radio';
            a.name = 'group';
            const b = a.cloneNode();
            document.body.append(a, b);
            const read = () => [a.matches(':indeterminate'), getComputedStyle(a).opacity].join(',');
            const log = [read()];
            b.checked = true;
            log.push(read());
            b.name = 'other';
            log.push(read());
            b.name = 'group';
            log.push(read());
            b.checked = false;
            return [...log, read()].join('|');
        })()""", 'true,0.5|false,1|true,0.5|false,1|true,0.5'),
        Case('interface', "typeof ProcessingInstruction.prototype.getAttribute", 'function'),
        Case('parse', """(() => {
            const pi = document.createProcessingInstruction('t', "A='&amp;' a='&#x1F331;'");
            return [pi.getAttributeNames(), pi.getAttribute('A'), pi.getAttribute('a')].join('|');
        })()""", 'A,a|&|🌱'),
        Case('duplicate', """(() => {
            const pi = document.createProcessingInstruction('t', 'a="a" a="b"');
            return pi.hasAttributes();
        })()""", 'false'),
        Case('mutate', """(() => {
            const pi = document.createProcessingInstruction('t', "a='x'");
            const observer = new MutationObserver(() => {});
            observer.observe(pi, {characterData:true});
            pi.toggleAttribute('a', true);
            const before = pi.data;
            pi.setAttribute('a', '<&>');
            const clone = pi.cloneNode();
            pi.data = 'a="next"';
            return [before, clone.data, pi.getAttribute('a'), observer.takeRecords().length].join('|');
        })()""", """a='x'|a="&lt;&amp;&gt;"|next|2"""),
        Case('radio-move', """(() => {
            const host = document.body.appendChild(document.createElement('div'));
            const shadow = host.attachShadow({mode:'open'});
            const a = document.createElement('input');
            a.type = 'radio';
            a.name = 'group';
            const b = a.cloneNode();
            document.body.append(a, b);
            b.checked = true;
            const read = () => [a.matches(':indeterminate'), b.matches(':indeterminate')].join(',');
            const before = read();
            shadow.moveBefore(b, null);
            const moved = read();
            document.body.moveBefore(b, a);
            return [before, moved, read()].join('|');
        })()""", 'false,false|true,false|false,false'),
        Case('option-move', """(() => {
            const select = document.body.appendChild(document.createElement('select'));
            select.innerHTML = '<option selected>A<option>C';
            const [a, c] = select.options;
            document.body.moveBefore(a, null);
            const outside = [a.selected, c.selected];
            select.moveBefore(a, c);
            return [outside, [a.selected, c.selected], select.value].join('|');
        })()""", 'true,true|true,false|A'),
        Case('default-style', """(() => {
            const meta = document.createElement('meta');
            meta.httpEquiv = 'default-style';
            meta.content = 'second';
            const before = getComputedStyle(document.body).display;
            document.head.append(meta);
            return [before, getComputedStyle(document.body).display].join('|');
        })()""", 'block|none',
             '<link rel="alternate stylesheet" title="second" href="data:text/css,body{display:none}">'),
        Case('default-style-case', """(() => {
            const meta = document.createElement('meta');
            meta.httpEquiv = 'default-style';
            meta.content = 'Second';
            document.head.append(meta);
            return getComputedStyle(document.body).display;
        })()""", 'block',
             '<link rel="alternate stylesheet" title="second" href="data:text/css,body{display:none}">'),
    ]
    run(__doc__, cases)

"""Compare mouse coordinates and form event propagation with the pinned engines."""

from dom_replay import Case, run


if __name__ == '__main__':
    cases = [
        Case('fractional-offset', """(() => {
            const node = document.createElement('div');
            node.style.cssText = 'position:absolute;left:0;top:0;width:10px;height:10px';
            const values = [];
            node.addEventListener('pointermove', e => values.push(e.offsetX, e.offsetY));
            node.addEventListener('mousemove', e => values.push(e.offsetX, e.offsetY));
            const fire = () => {
                node.dispatchEvent(new PointerEvent('pointermove', {clientX:0.001, clientY:-0.001}));
                node.dispatchEvent(new MouseEvent('mousemove', {clientX:0.999, clientY:-0.001}));
            };
            fire();
            document.body.append(node);
            fire();
            return values.join(',');
        })()""", '0.001,-0.001,0,-1,0.001,-0.001,0,-1'),
        Case('event-offset', """(() => {
            document.body.style.margin = '0';
            const event = new MouseEvent('click', {clientX:50, clientY:60, bubbles:true});
            const read = () => [event.offsetX, event.offsetY].join(',');
            const log = [read()];
            const parent = document.body.appendChild(document.createElement('div'));
            parent.addEventListener('click', () => log.push(read()));
            for (const left of [8, 32]) {
                const child = parent.appendChild(document.createElement('div'));
                child.style.cssText = 'position:absolute;top:20px;left:' + left + 'px;border:2px solid;padding:6px';
                child.dispatchEvent(event);
            }
            return [...log, read()].join('|');
        })()""", '50,60|40,38|16,38|50,60'),
        Case('event-offset-detached', """(() => {
            const event = new MouseEvent('mousemove', {clientX:17, clientY:24});
            const node = document.createElement('div');
            let value;
            node.onmousemove = e => value = [e.offsetX, e.offsetY].join(',');
            node.dispatchEvent(event);
            return value;
        })()""", '17,24'),
        Case('nested-forms', """(() => {
            const calls = [];
            for (const type of ['submit','reset']) {
                const outer = document.body.appendChild(document.createElement('form'));
                const button = outer.appendChild(document.createElement('button'));
                button.type = type;
                const inner = button.appendChild(document.createElement('form'));
                const input = inner.appendChild(document.createElement('input'));
                input.type = type;
                inner.addEventListener(type, e => { calls.push('inner'); e.preventDefault(); });
                outer.addEventListener(type, e => { calls.push(e.target === inner ? 'bubble' : 'outer'); e.preventDefault(); });
                input.click();
            }
            return calls.join('|');
        })()""", 'inner|inner'),
        Case('form-boundary', """(() => {
            const host = document.body.appendChild(document.createElement('div'));
            host.innerHTML = '<form><div></div></form>';
            const outer = host.firstChild, box = outer.firstChild;
            const form = box.appendChild(document.createElement('form'));
            const button = form.appendChild(document.createElement('button'));
            const log = [];
            for (const type of ['submit','reset','change']) {
                for (const [node, name] of [[host,'h'],[outer,'o'],[box,'b'],[form,'f']]) {
                    node.addEventListener(type, () => log.push(name.toUpperCase()), true);
                    node.addEventListener(type, () => log.push(name));
                }
                for (const target of [form,button,outer]) {
                    target.dispatchEvent(new Event(type, {bubbles:true}));
                    log.push('|');
                }
            }
            return log.join('');
        })()""", 'HOBFfb|HOBF|HOoh|HOBFfb|HOBF|HOoh|HOBFfboh|HOBFfboh|HOoh|'),
    ]
    run(__doc__, cases)

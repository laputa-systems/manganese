(() => {
    const box = document.body.appendChild(document.createElement('div'));
    box.innerHTML = '<div style="height:20px;margin:10px 0 7px"></div>' +
        '<div style="height:20px;margin:5px 0 11px"></div>';
    const property = 'margin-trim';
    const style = box.style;
    style.border = '1px solid';
    const edges = value => {
        style.setProperty(property, value);
        const outer = box.getBoundingClientRect();
        const first = box.firstChild.getBoundingClientRect();
        const last = box.lastChild.getBoundingClientRect();
        return [
            style.getPropertyValue(property),
            getComputedStyle(box).getPropertyValue(property),
            first.top - outer.top - 1,
            last.top - first.bottom,
            outer.bottom - last.bottom - 1
        ];
    };
    const samples = ['none', 'block-start', 'block-end', 'block', 'block-start block-end',
        'block-end block-start', 'none'].map(edges);
    const invalid = ['block block', 'block block-start', 'block-start block-start', 'auto', 'none block',
        'inline', 'inline-start', 'block-end inline-end', 'block 10px'].filter(value => CSS.supports(property, value));

    box.style.cssText = 'display:flow-root';
    box.innerHTML = '<div style="height:4px"></div>' +
        '<section style="margin:9px 0 12px;margin-trim:block">' +
        '<div style="height:0;margin:33px 0"></div>' +
        '<div><div style="height:15px;margin:24px 0"></div></div>' +
        '<div style="height:0;margin:42px 0"></div>' +
        '</section><div style="height:4px"></div>';
    const section = box.querySelector('section');
    const child = section.children[1].firstChild;
    const gaps = () => {
        const center = child.getBoundingClientRect();
        return [center.top - box.firstChild.getBoundingClientRect().bottom,
            box.lastChild.getBoundingClientRect().top - center.bottom];
    };
    const collapsed = [gaps()];
    section.style.setProperty(property, 'none');
    collapsed.push(gaps());
    section.style.setProperty(property, 'block');
    collapsed.push(gaps());
    return JSON.stringify({samples, invalid, collapsed});
})()

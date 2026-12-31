"""Compare XML scalar conversion and namespace serialization with the pinned engines."""

from dom_replay import Case, run


if __name__ == '__main__':
    cases = [
        Case('xml-surrogate', """(() => {
            const parser = new DOMParser();
            const parse = units => parser.parseFromString('<r>' + String.fromCharCode(...units) + '</r>', 'text/xml');
            const read = doc => [doc.documentElement.localName, doc.documentElement.textContent].join(':');
            return [read(parse([0xd83c])), read(parse([0xdc00])), read(parse([0xd83c, 0xdf31]))].join('|');
        })()""", 'r:�|r:�|r:🌱'),
        # https://w3c.github.io/DOM-Parsing/#dfn-xml-serialization-of-the-attributes
        # An unused explicit prefix survives. The frozen WPT still expects ns1.
        Case('xml-namespace', """(() => {
            const root = new DOMParser().parseFromString('<r xmlns:xx="uri"></r>', 'text/xml').documentElement;
            root.setAttributeNS('uri2', 'p:name', 'value');
            return new XMLSerializer().serializeToString(root);
        })()""", '<r xmlns:xx="uri" xmlns:p="uri2" p:name="value"/>'),
    ]
    run(__doc__, cases)

"""Sidecar that drives the frozen browser's profile through CDP."""

from __future__ import annotations

import base64
import json
import sys
import time
import urllib.error

sys.path.insert(0, '/launch')
from cdp import Cdp

ORIGIN = 'https://profile.test/'


def connect_when_ready(deadline_seconds: float = 60.0) -> Cdp:
    deadline = time.monotonic() + deadline_seconds
    while True:
        try:
            return Cdp.connect()
        except urllib.error.URLError as error:
            if not isinstance(error.reason, ConnectionRefusedError) or time.monotonic() >= deadline:
                raise
        time.sleep(0.05)


def page_at(client: Cdp, set_cookies: tuple[str, ...] = ()) -> str:
    page = client.page()
    client.send('Fetch.enable', {'patterns': [{'urlPattern': 'https://profile.test/*'}]}, session=page)
    try:
        client.evaluate(page, f"location.href='{ORIGIN}'; 'navigating'")
        event = client.wait_event('Fetch.requestPaused', session=page)
        headers = [{'name': 'Content-Type', 'value': 'text/html'}]
        headers += [{'name': 'Set-Cookie', 'value': line} for line in set_cookies]
        client.send('Fetch.fulfillRequest', {
            'requestId': event['requestId'], 'responseCode': 200, 'responseHeaders': headers,
            'body': base64.b64encode(b'<!doctype html><title>profile handoff</title>').decode(),
        }, session=page)
    finally:
        primary = sys.exc_info()[0]
        try:
            client.send('Fetch.disable', session=page)
        except Exception as error:
            if primary is None:
                raise
            print(f'Fetch.disable cleanup: {type(error).__name__}: {error}', file=sys.stderr)
    return page


WRITE_SCRIPT = '''(async () => {
    localStorage.setItem('alpha', 'hydrogen-alpha');
    localStorage.setItem('beta', 'hydrogen-beta');
    localStorage.removeItem('removed');
    const db = await new Promise((resolve, reject) => {
      const request = indexedDB.open('handoff', 1);
      request.onupgradeneeded = () => request.result.createObjectStore('records');
      request.onsuccess = () => resolve(request.result);
      request.onerror = () => reject(request.error);
    });
    await new Promise((resolve, reject) => {
      const tx = db.transaction('records', 'readwrite');
      tx.objectStore('records').put('hydrogen-record', 'id');
      tx.oncomplete = resolve;
      tx.onerror = () => reject(tx.error);
      tx.onabort = () => reject(tx.error);
    });
    db.close();
    return {local: localStorage.length, alpha: localStorage.getItem('alpha'),
            beta: localStorage.getItem('beta'), indexed: 'hydrogen-record'};
})()'''

READ_SCRIPT = '''(async () => {
    const db = await new Promise((resolve, reject) => {
      const request = indexedDB.open('handoff', 1);
      request.onsuccess = () => resolve(request.result);
      request.onerror = () => reject(request.error);
    });
    const record = await new Promise((resolve, reject) => {
      const request = db.transaction('records', 'readonly').objectStore('records').get('id');
      request.onsuccess = () => resolve(request.result);
      request.onerror = () => reject(request.error);
    });
    db.close();
    return {local: localStorage.length, alpha: localStorage.getItem('alpha'),
            beta: localStorage.getItem('beta'), gamma: localStorage.getItem('gamma'),
            removed: localStorage.getItem('removed'), indexed: record};
})()'''

IDB_COMMON = r"""
const idbRequest = (request) => new Promise((resolve, reject) => {
  request.onsuccess = () => resolve(request.result);
  request.onerror = () => reject(request.error);
});
const idbDone = (tx) => new Promise((resolve, reject) => {
  tx.oncomplete = () => resolve();
  tx.onerror = () => reject(tx.error);
  tx.onabort = () => reject(tx.error);
});
const quote = (text) => {
  let out = '"';
  for (let i = 0; i < text.length; i++) {
    const unit = text.charCodeAt(i);
    if (unit === 0x22) out += '\\"';
    else if (unit === 0x5c) out += '\\\\';
    else if (unit < 0x20 || unit > 0x7e) out += '\\u' + unit.toString(16).padStart(4, '0');
    else out += text[i];
  }
  return out + '"';
};
const bits = (number) => {
  const view = new DataView(new ArrayBuffer(8));
  view.setFloat64(0, number);
  let out = '';
  for (let i = 0; i < 8; i++) out += view.getUint8(i).toString(16).padStart(2, '0');
  return out;
};
const describeKey = (key) => {
  if (typeof key === 'number') return 'n' + bits(key);
  if (typeof key === 'string') return 's' + quote(key);
  if (key instanceof Date) return 'd' + bits(key.getTime());
  if (key instanceof ArrayBuffer) return 'b' + Array.from(new Uint8Array(key), (b) => b.toString(16).padStart(2, '0')).join('');
  if (Array.isArray(key)) return '[' + key.map(describeKey).join(',') + ']';
  throw new Error('unexpected key ' + String(key));
};
const describeValue = (value) => {
  if (value === undefined) return 'undefined';
  if (value === null) return 'null';
  if (typeof value === 'boolean') return String(value);
  if (typeof value === 'number') return 'n' + bits(value);
  if (typeof value === 'string') return 's' + quote(value);
  if (value instanceof Date) return 'd' + bits(value.getTime());
  if (Array.isArray(value)) return '[' + value.map(describeValue).join(',') + ']';
  if (Object.getPrototypeOf(value) === Object.prototype) {
    return '{' + Object.keys(value).map((name) => quote(name) + ':' + describeValue(value[name])).join(',') + '}';
  }
  throw new Error('unexpected value ' + Object.prototype.toString.call(value));
};
const describeKeyPath = (path) => path === null ? 'null' : Array.isArray(path) ? '[' + path.map(quote).join(',') + ']' : quote(path);
const cursorLines = (request, line) => new Promise((resolve, reject) => {
  const lines = [];
  request.onsuccess = () => {
    const cursor = request.result;
    if (!cursor) {
      resolve(lines);
      return;
    }
    lines.push(line(cursor));
    cursor.continue();
  };
  request.onerror = () => reject(request.error);
});
const dumpIndexedDB = async () => {
  const lines = [];
  const names = (await indexedDB.databases()).map((database) => database.name).sort();
  for (const name of names) {
    const db = await idbRequest(indexedDB.open(name));
    lines.push(`database ${quote(name)} version ${db.version}`);
    for (const storeName of Array.from(db.objectStoreNames)) {
      const store = db.transaction(storeName, 'readonly').objectStore(storeName);
      const indexNames = Array.from(store.indexNames);
      lines.push(`store ${quote(storeName)} keypath ${describeKeyPath(store.keyPath)} autoincrement ${store.autoIncrement ? 1 : 0}`);
      for (const indexName of indexNames) {
        const index = store.index(indexName);
        lines.push(`index ${quote(storeName)} ${quote(indexName)} keypath ${describeKeyPath(index.keyPath)} unique ${index.unique ? 1 : 0} multientry ${index.multiEntry ? 1 : 0}`);
      }
      lines.push(...await cursorLines(store.openCursor(), (cursor) => `record ${quote(storeName)} ${describeKey(cursor.key)} ${describeValue(cursor.value)}`));
      for (const indexName of indexNames) {
        lines.push(...await cursorLines(store.index(indexName).openKeyCursor(),
          (cursor) => `entry ${quote(storeName)} ${quote(indexName)} ${describeKey(cursor.key)} ${describeKey(cursor.primaryKey)}`));
      }
    }
    db.close();
  }
  return lines;
};
"""

IDB_WRITE_SCRIPT = IDB_COMMON + r"""(async () => {
  const db = await new Promise((resolve, reject) => {
    const request = indexedDB.open('handoff-records', 1);
    request.onupgradeneeded = () => {
      const upgrading = request.result;
      const notes = upgrading.createObjectStore('notes', {keyPath: 'id'});
      notes.createIndex('by_title', 'title');
      notes.createIndex('by_slug', 'slug', {unique: true});
      notes.createIndex('by_tag', 'tags', {multiEntry: true});
      upgrading.createObjectStore('mixed');
      upgrading.createObjectStore('counter', {autoIncrement: true});
    };
    request.onsuccess = () => resolve(request.result);
    request.onerror = () => reject(request.error);
  });
  const tx = db.transaction(['notes', 'mixed', 'counter'], 'readwrite');
  const notes = tx.objectStore('notes');
  notes.put({id: 'n1', title: 'alpha', slug: 'first', tags: ['red', 'blue'], body: 'hydrogen note one'});
  notes.put({id: 'n2', title: 'beta', slug: 'second', tags: ['blue'], body: 'hüdrogen λ note'});
  notes.put({id: 'n3', title: 'alpha', slug: 'third', tags: [], body: null});
  const mixed = tx.objectStore('mixed');
  mixed.put('one-byte é', 3);
  mixed.put(-1.5, -1.5);
  mixed.put({nested: {list: [1, 'two', true, null], when: new Date(1700000000000)}, empty: {}, none: undefined}, 10);
  mixed.put([2.5, -7, 2147483648], new Date(86400000));
  mixed.put('two-byte λ string', 'alpha');
  mixed.put(true, 'Ωmega');
  mixed.put(null, new Uint8Array([1, 2, 3]));
  mixed.put(false, [1, 'a']);
  mixed.put(-0, [1, ['nested']]);
  const counter = tx.objectStore('counter');
  counter.add('first generated');
  counter.add({generated: 2});
  await idbDone(tx);
  db.close();
  return {idb: await dumpIndexedDB()};
})()"""

IDB_READ_SCRIPT = IDB_COMMON + r"""(async () => ({idb: await dumpIndexedDB()}))()"""

IDB_APPEND_SCRIPT = IDB_COMMON + r"""(async () => {
  const before = await dumpIndexedDB();
  const db = await idbRequest(indexedDB.open('handoff-records'));
  const tx = db.transaction('counter', 'readwrite');
  const key = await idbRequest(tx.objectStore('counter').add('hydrogen appended'));
  await idbDone(tx);
  db.close();
  return {idb: before, generated: describeKey(key)};
})()"""

IDB_SCRIPTS = {'idb-write': IDB_WRITE_SCRIPT, 'idb-read': IDB_READ_SCRIPT, 'idb-recover': IDB_READ_SCRIPT, 'idb-append': IDB_APPEND_SCRIPT}

MAX_AGE = 30 * 86400

HTTP_COOKIES = (
    f'hydrogen_http=http-value; Path=/; Secure; HttpOnly; SameSite=Strict; Max-Age={MAX_AGE}',
    f'hydrogen_lax=lax-value; Path=/; SameSite=Lax; Max-Age={MAX_AGE}',
)

SCRIPT_COOKIE = f'hydrogen_script=script-value; Path=/; Secure; SameSite=None; Max-Age={MAX_AGE}'


def cdp_cookies(expires: int) -> list[dict[str, object]]:
    return [
        {'name': 'hydrogen_low', 'value': 'low-value', 'url': 'https://profile.test:8443/app', 'path': '/app',
         'secure': True, 'sameSite': 'Lax', 'priority': 'Low', 'expires': expires},
        {'name': 'hydrogen_domain', 'value': 'domain-value', 'domain': '.profile.test', 'path': '/',
         'secure': False, 'priority': 'High', 'sourceScheme': 'NonSecure', 'sourcePort': 80, 'expires': expires},
        {'name': 'hydrogen_partitioned', 'value': 'partitioned-value', 'url': 'https://profile.test/',
         'secure': True, 'sameSite': 'None', 'expires': expires,
         'partitionKey': {'topLevelSite': 'https://top.test', 'hasCrossSiteAncestor': True}},
        {'name': 'hydrogen_session', 'value': 'session-value', 'url': 'https://profile.test/', 'secure': True},
        {'name': 'elsewhere', 'value': 'other-value', 'url': 'https://other.test/', 'secure': True,
         'expires': expires},
    ]


def cookie_line(cookie: dict[str, object]) -> str:
    key = cookie.get('partitionKey')
    fields = {
        'name': cookie['name'], 'value': cookie['value'], 'domain': cookie['domain'], 'path': cookie['path'],
        'expires': 'session' if cookie['session'] else round(cookie['expires'] * 1_000_000),
        'secure': int(cookie['secure']), 'httponly': int(cookie['httpOnly']),
        'samesite': cookie.get('sameSite', 'Unspecified'), 'priority': cookie['priority'],
        'scheme': cookie['sourceScheme'], 'port': cookie['sourcePort'],
        'partition': f"{key['topLevelSite']},{int(key['hasCrossSiteAncestor'])}" if key else 'none',
    }
    return ' '.join(f'{name}={value}' for name, value in fields.items())


def observed_cookies(client: Cdp, page: str) -> dict[str, object]:
    cookies = client.send('Storage.getCookies')['cookies']
    return {'cookies': sorted(cookie_line(cookie) for cookie in cookies),
            'document': client.evaluate(page, 'document.cookie')}


def write_cookies(client: Cdp) -> dict[str, object]:
    page = page_at(client, HTTP_COOKIES)
    client.evaluate(page, f'document.cookie = {json.dumps(SCRIPT_COOKIE)}; document.cookie')
    client.send('Storage.setCookies', {'cookies': cdp_cookies(int(time.time()) + MAX_AGE)})
    return observed_cookies(client, page)


def observe_login(client: Cdp, write: bool) -> object:
    page = client.page('chrome://password-manager/passwords')
    deadline = time.monotonic() + 10
    while client.evaluate(page, 'typeof globalThis.chrome?.passwordsPrivate?.addPassword') != 'function':
        if time.monotonic() >= deadline:
            raise RuntimeError('Hydrogen did not expose the password manager WebUI')
        time.sleep(0.05)
    script = '''(async (write) => {
      const api = chrome.passwordsPrivate;
      const url = 'https://profile.test/';
      const username = 'profile-handoff-fixture';
      const password = 'Hydrogen-fixture-λ';
      if (write) await api.addPassword({url, username, password, note: '', useAccountStore: false});
      const entries = await new Promise(resolve => api.getSavedPasswordList(resolve));
      const entry = entries.find(entry => entry.username === username);
      if (!entry) return {found: false};
      const value = await api.requestPlaintextPassword(entry.id, 'VIEW');
      return {found: true, initial: value === password, updated: value === 'Manganese-fixture-π'};
    })'''
    observed = client.evaluate(page, f'{script}({json.dumps(write)})')
    deadline = time.monotonic() + 10
    while isinstance(observed, dict) and observed.get('found') is False and time.monotonic() < deadline:
        time.sleep(0.05)
        observed = client.evaluate(page, f'{script}(false)')
    return observed


def main() -> int:
    mode = sys.argv[1]
    client = connect_when_ready()
    try:
        if mode == 'cookie-write':
            print(json.dumps(write_cookies(client)))
            return 0
        if mode == 'cookie-read':
            print(json.dumps(observed_cookies(client, page_at(client))))
            return 0
        if mode in ('login-write', 'login-read'):
            print(json.dumps(observe_login(client, mode == 'login-write')))
            return 0
        if mode == 'preferences':
            page = page_at(client)
            print(json.dumps({'url': client.evaluate(page, 'location.href')}))
            return 0
        page = page_at(client)
        if mode in IDB_SCRIPTS:
            print(json.dumps(client.evaluate(page, IDB_SCRIPTS[mode], timeout=120)))
            return 0
        if mode == 'write':
            result = client.evaluate(page, WRITE_SCRIPT, timeout=90)
        elif mode == 'read':
            result = client.evaluate(page, READ_SCRIPT, timeout=90)
        else:
            raise RuntimeError(f'unknown mode {mode}')
        print(json.dumps(result))
        if not isinstance(result, dict):
            raise RuntimeError(f'{mode} returned {type(result).__name__}, want an object')
        if len(sys.argv) == 4 and result.get(sys.argv[2]) != sys.argv[3]:
            raise RuntimeError(f'{sys.argv[2]}: expected {sys.argv[3]!r}, observed {result.get(sys.argv[2])!r}')
    finally:
        client.close()
    return 0


if __name__ == '__main__':
    raise SystemExit(main())

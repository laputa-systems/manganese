(async () => {
 const out = {}, subtle = crypto.subtle;
 const hex = bytes => Array.from(new Uint8Array(bytes), b => b.toString(16).padStart(2, '0')).join('');
 for (const format of ['raw', 'jwk']) {
  for (const [name, bytes, length] of [
   ['omitted', [0xa5, 0xff], null], ['equal', [0xa5, 0xff], 16],
   ...[15, 14, 13, 12, 11, 10, 9, 8, 17, 0].map(n => ['length' + n, [0xa5, 0xff], n]),
   ['empty-omitted', [], null], ['empty-zero', [], 0], ['empty-one', [], 1],
   ['one-byte', [0xff], 1],
  ]) {
   const keyData = format === 'raw' ? new Uint8Array(bytes) :
    {kty: 'oct', k: btoa(String.fromCharCode(...bytes)).replace(/=/g, '').replace(/\+/g, '-').replace(/\//g, '_')};
   const algorithm = {name: 'HMAC', hash: 'SHA-256'};
   if (length !== null) algorithm.length = length;
   try {
    const key = await subtle.importKey(format, keyData, algorithm, true, ['sign']);
    const raw = hex(await subtle.exportKey('raw', key));
    const jwk = await subtle.exportKey('jwk', key);
    const signature = hex(await subtle.sign('HMAC', key, new TextEncoder().encode('message')));
    out[format + '-' + name] = [key.algorithm.length, raw, jwk.k, signature].join('|');
   } catch (error) { out[format + '-' + name] = error.name; }
  }
 }
 return out;
})()

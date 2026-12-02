(async () => {
 const s = crypto.subtle, out = {};
 const cases = {
  aes128: [{name:'AES-GCM',length:128},true,['encrypt','decrypt']],
  aes256: [{name:'AES-GCM',length:256},false,['encrypt']],
  aes192: [{name:'AES-GCM',length:192},true,['encrypt']],
  aes_bad: [{name:'AES-GCM',length:127},true,['encrypt']],
  aes_bad_usage: [{name:'AES-GCM',length:127},true,['sign']],
  aes_empty: [{name:'AES-GCM',length:128},true,[]],
  aes_empty_bad: [{name:'AES-GCM',length:127},true,[]],
  aes_order: [{name:'AES-GCM',length:128},true,['decrypt','encrypt','decrypt']],
  hmac256: [{name:'HMAC',hash:'SHA-256'},true,['sign','verify']],
  hmac384: [{name:'HMAC',hash:'SHA-384'},true,['sign']],
  hmac512: [{name:'HMAC',hash:'SHA-512'},false,['verify']],
  hmac8: [{name:'HMAC',hash:'SHA-256',length:8},true,['sign']],
  hmac9: [{name:'HMAC',hash:'SHA-256',length:9},true,['sign']],
  hmac0: [{name:'HMAC',hash:'SHA-256',length:0},true,['sign']],
  hmac_bad_usage: [{name:'HMAC',hash:'SHA-256',length:0},true,['encrypt']],
  hmac_empty: [{name:'HMAC',hash:'SHA-256'},true,[]],
  hmac_empty_bad: [{name:'HMAC',hash:'SHA-256',length:0},true,[]],
  hmac_order: [{name:'HMAC',hash:'SHA-256'},true,['verify','sign','verify']],
 };
 for (const [name,args] of Object.entries(cases)) try {
  const key = await s.generateKey(...args);
  let bytes; try {bytes = (await s.exportKey('raw',key)).byteLength;} catch(e) {bytes=e.name;}
  if (name === 'hmac9') out.hmac9_mask = String((new Uint8Array(await s.exportKey('raw',key))[1] & 127) === 0);
  out[name] = [key.type,key.algorithm.name,key.algorithm.length,key.algorithm.hash?.name || '',key.extractable,key.usages.join(','),bytes].join('|');
 } catch(e) {out[name]=e.name;}
 for (const n of [0,65536,65537]) try {crypto.getRandomValues(new Uint8Array(n));out['random'+n]='ok';}catch(e){out['random'+n]=e.name;}
 return out;
})()

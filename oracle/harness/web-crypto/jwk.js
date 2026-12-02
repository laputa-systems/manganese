(async () => {
 const s=crypto.subtle, out={};
 const k='AAAAAAAAAAAAAAAAAAAAAA';
 const cases={
 aes_ok:[{kty:'oct',k,alg:'A128GCM',use:'enc',key_ops:['encrypt'],ext:true},'AES-GCM',true,['encrypt']],
 aes_missing:[{},'AES-GCM',true,['encrypt']],
 aes_bad_kty:[{kty:'RSA',k},'AES-GCM',true,['encrypt']],
 aes_bad_alg:[{kty:'oct',k,alg:'A256GCM'},'AES-GCM',true,['encrypt']],
 aes_bad_use:[{kty:'oct',k,use:'sig'},'AES-GCM',true,['encrypt']],
 aes_use_empty:[{kty:'oct',k,use:'sig'},'AES-GCM',true,[]],
 aes_bad_ops:[{kty:'oct',k,key_ops:['decrypt']},'AES-GCM',true,['encrypt']],
 aes_ops_extra:[{kty:'oct',k,key_ops:['encrypt','sign']},'AES-GCM',true,['encrypt']],
 aes_ops_duplicate:[{kty:'oct',k,key_ops:['encrypt','encrypt']},'AES-GCM',true,['encrypt']],
 aes_ext:[{kty:'oct',k,ext:false},'AES-GCM',true,['encrypt']],
 aes_invalid_usage:[{kty:'wrong'},'AES-GCM',true,['sign']],
 aes_empty_usage:[{kty:'wrong'},'AES-GCM',true,[]],
 aes_padding:[{kty:'oct',k:k+'=='},'AES-GCM',true,['encrypt']],
 aes_plus:[{kty:'oct',k:'+++++++++++++++++++++w'},'AES-GCM',true,['encrypt']],
 aes_noncanonical:[{kty:'oct',k:'AAAAAAAAAAAAAAAAAAAAAB'},'AES-GCM',true,['encrypt']],
 hmac_ok:[{kty:'oct',k,alg:'HS256',use:'sig',key_ops:['sign'],ext:true},{name:'HMAC',hash:'SHA-256'},true,['sign']],
 hmac_bad_alg:[{kty:'oct',k,alg:'HS384'},{name:'HMAC',hash:'SHA-256'},true,['sign']],
 hmac_bad_use:[{kty:'oct',k,use:'enc'},{name:'HMAC',hash:'SHA-256'},true,['sign']],
 hmac_empty:[{kty:'oct',k:''},{name:'HMAC',hash:'SHA-256'},true,['sign']],
 };
 for (const [name,args] of Object.entries(cases)) try {const key=await s.importKey('jwk',...args);out[name]=JSON.stringify(await s.exportKey('jwk',key));}catch(e){out[name]=e.name;}
 return out;
})()
